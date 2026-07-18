use std::collections::HashMap;
use std::path::PathBuf;

use git2::Repository;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::git::{self, FileDiff, StageState};
use crate::review::{self, Entry};
use crate::state::{self, Anchor, Comment, CommentStatus, Store};

#[derive(Clone, Copy)]
pub enum Row {
    File(usize),
    Hunk(usize, usize),
    Line(usize, usize, usize),
    CommentHeader {
        file: usize,
        comment: usize,
        matched: bool,
    },
    CommentBody {
        file: usize,
        comment: usize,
        line: usize,
    },
}

impl Row {
    fn is_file(&self) -> bool {
        matches!(self, Row::File(_))
    }

    // hunk の先頭行。J/K のジャンプ先(@@ 行はカーソル対象外のため)
    fn is_hunk_start(&self) -> bool {
        matches!(self, Row::Line(_, _, 0))
    }

    fn is_comment_header(&self) -> bool {
        matches!(self, Row::CommentHeader { .. })
    }

    // @@ 行はコメント対象になりえず、コメント本文は操作単位でないためカーソルを止めない
    pub fn is_selectable(&self) -> bool {
        !matches!(self, Row::Hunk(..) | Row::CommentBody { .. })
    }

    pub fn file_index(&self) -> usize {
        match self {
            Row::File(f)
            | Row::Hunk(f, _)
            | Row::Line(f, _, _)
            | Row::CommentHeader { file: f, .. }
            | Row::CommentBody { file: f, .. } => *f,
        }
    }
}

pub struct InputState {
    pub target_path: String,
    pub target_anchor: Anchor,
    pub buffer: String,
    pub editing: Option<u64>,
}

// y/n を待つ確認。未解決コメントを残したままの stage / commit はミスの可能性が高い
pub enum Confirm {
    StageWithComments { file: usize },
    CommitWithComments,
}

pub struct App {
    repo: Repository,
    workdir: PathBuf,
    pub store: Store,
    pub should_quit: bool,
    pub show_help: bool,
    pub kitty_protocol: bool,
    pub last_key: Option<String>,
    pub files: Vec<FileDiff>,
    pub rows: Vec<Row>,
    pub cursor: usize,
    pub scroll: usize,
    pub viewport_height: usize,
    pub status_message: Option<String>,
    pub select_anchor: Option<usize>,
    pub input: Option<InputState>,
    pub confirm: Option<Confirm>,
    pub commit_input: Option<String>,
    pending_g: bool,
}

impl App {
    pub fn new(kitty_protocol: bool, repo: Repository, files: Vec<FileDiff>, store: Store) -> Self {
        let workdir = repo.workdir().map(PathBuf::from).unwrap_or_default();
        let mut app = Self {
            repo,
            workdir,
            store,
            should_quit: false,
            show_help: false,
            kitty_protocol,
            last_key: None,
            files: Vec::new(),
            rows: Vec::new(),
            cursor: 0,
            scroll: 0,
            viewport_height: 0,
            status_message: None,
            select_anchor: None,
            input: None,
            confirm: None,
            commit_input: None,
            pending_g: false,
        };
        app.sync_session();
        app.set_files(files);
        app
    }

    // HEAD が変わっていたら前セッションのコメントをクリアする
    fn sync_session(&mut self) {
        let head = git::head_id(&self.repo);
        match self.store.sync_head(head) {
            Ok(true) => {
                self.status_message =
                    Some("HEAD changed — previous comments moved to state.json.prev".into());
            }
            Ok(false) => {}
            Err(err) => self.status_message = Some(format!("state save failed: {err}")),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        self.last_key = Some(format_key(key));

        if self.input.is_some() {
            self.handle_input_key(key);
            return;
        }
        if self.commit_input.is_some() {
            self.handle_commit_input_key(key);
            return;
        }
        if self.confirm.is_some() {
            self.handle_confirm_key(key);
            return;
        }
        if self.pending_g {
            self.pending_g = false;
            if key.code == KeyCode::Char('g') {
                self.cursor = 0;
            }
            return;
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('q') if key.modifiers.is_empty() => self.should_quit = true,
            KeyCode::Char('?') => self.show_help = !self.show_help,
            KeyCode::Esc => {
                if self.show_help {
                    self.show_help = false;
                } else if self.select_anchor.is_some() {
                    self.select_anchor = None;
                }
            }
            KeyCode::Char('j') if alt => self.jump(1, Row::is_comment_header),
            KeyCode::Char('k') if alt => self.jump(-1, Row::is_comment_header),
            KeyCode::Char('j') if ctrl => self.jump(1, Row::is_file),
            KeyCode::Char('k') if ctrl => self.jump(-1, Row::is_file),
            KeyCode::Char('d') if ctrl => self.move_cursor(self.half_page()),
            KeyCode::Char('u') if ctrl => self.move_cursor(-self.half_page()),
            KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Char('J') => self.jump(1, Row::is_hunk_start),
            KeyCode::Char('K') => self.jump(-1, Row::is_hunk_start),
            KeyCode::Char(' ') => self.move_cursor(self.half_page() * 2),
            KeyCode::Char('a') => self.toggle_stage(),
            KeyCode::Char('v') => self.toggle_select(),
            KeyCode::Char('c') => self.open_comment_input(),
            // コメント行の上では Enter でも編集に入れる
            KeyCode::Enter if self.on_comment_header() => self.open_comment_input(),
            KeyCode::Char('C') => self.open_file_comment_input(),
            KeyCode::Char('x') => self.toggle_resolved_at_cursor(),
            KeyCode::Char('d') => self.delete_at_cursor(),
            KeyCode::Char('S') => self.submit(),
            KeyCode::Char('A') => self.approve(),
            KeyCode::Char('g') => self.pending_g = true,
            KeyCode::Char('G') => {
                self.cursor = self.rows.len().saturating_sub(1);
                self.snap_to_selectable();
            }
            KeyCode::Char('r') => self.reload(),
            _ => {}
        }
    }

    fn handle_input_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc => {
                self.input = None;
                self.refresh_rows();
                return;
            }
            // Shift+Enter の区別は kitty protocol 前提。Alt+Enter はレガシー端末用の別名
            KeyCode::Enter if !shift && !alt => {
                self.save_comment();
                return;
            }
            _ => {}
        }
        let Some(input) = self.input.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Enter => input.buffer.push('\n'),
            KeyCode::Backspace => {
                input.buffer.pop();
            }
            KeyCode::Tab => input.buffer.push_str("    "),
            KeyCode::Char(c) if !ctrl && !alt => input.buffer.push(c),
            _ => {}
        }
    }

    pub fn on_comment_header(&self) -> bool {
        self.rows
            .get(self.cursor)
            .is_some_and(Row::is_comment_header)
    }

    fn toggle_select(&mut self) {
        if self.select_anchor.is_some() {
            self.select_anchor = None;
        } else if matches!(self.rows.get(self.cursor), Some(Row::Line(..))) {
            self.select_anchor = Some(self.cursor);
        }
    }

    // c: コメント上では編集、選択中は範囲コメント、行の上では単一行コメント、
    // ファイルヘッダ上ではファイル単位コメント
    fn open_comment_input(&mut self) {
        match self.rows.get(self.cursor) {
            Some(&Row::CommentHeader { comment, .. }) => {
                let c = &self.store.comments[comment];
                // resolved は閉じた状態。編集したければ x で reopen してから
                if c.status == CommentStatus::Resolved {
                    self.status_message = Some("resolved — press x to reopen".into());
                    return;
                }
                self.input = Some(InputState {
                    target_path: c.path.clone(),
                    target_anchor: c.anchor.clone(),
                    buffer: c.body.clone(),
                    editing: Some(c.id),
                });
                // 編集中は元のコメント行を隠し、入力欄だけを見せる
                self.refresh_rows();
            }
            Some(&Row::File(f)) => self.open_input_for_file(f),
            Some(&Row::Line(..)) => {
                let (start, end) = match self.select_anchor {
                    Some(anchor) => (anchor.min(self.cursor), anchor.max(self.cursor)),
                    None => (self.cursor, self.cursor),
                };
                if let Some((path, snippet)) = self.snippet_for_range(start, end) {
                    self.input = Some(InputState {
                        target_path: path,
                        target_anchor: Anchor::Lines { snippet },
                        buffer: String::new(),
                        editing: None,
                    });
                }
            }
            _ => {}
        }
    }

    fn open_file_comment_input(&mut self) {
        if let Some(row) = self.rows.get(self.cursor) {
            self.open_input_for_file(row.file_index());
        }
    }

    fn open_input_for_file(&mut self, file: usize) {
        self.input = Some(InputState {
            target_path: self.files[file].path.clone(),
            target_anchor: Anchor::File,
            buffer: String::new(),
            editing: None,
        });
    }

    // 範囲内の diff 行のうち、カーソル行と同じファイルのものだけをスニペットにする
    fn snippet_for_range(&self, start: usize, end: usize) -> Option<(String, Vec<String>)> {
        let file = self.rows.get(self.cursor)?.file_index();
        let snippet: Vec<String> = self.rows[start..=end]
            .iter()
            .filter_map(|row| match row {
                Row::Line(f, h, l) if *f == file => {
                    let line = &self.files[*f].hunks[*h].lines[*l];
                    Some(format!("{}{}", line.origin, line.content))
                }
                _ => None,
            })
            .collect();
        if snippet.is_empty() {
            return None;
        }
        Some((self.files[file].path.clone(), snippet))
    }

    fn save_comment(&mut self) {
        let Some(input) = self.input.take() else {
            return;
        };
        if input.buffer.trim().is_empty() {
            self.status_message = Some("empty comment discarded".into());
            return;
        }
        let result = match input.editing {
            Some(id) => self.store.edit(id, input.buffer),
            None => self
                .store
                .add(input.target_path, input.target_anchor, input.buffer),
        };
        match result {
            Ok(()) => {
                self.select_anchor = None;
                self.status_message = None;
                self.refresh_rows();
                self.ensure_gitignore();
            }
            Err(err) => self.status_message = Some(format!("comment save failed: {err}")),
        }
    }

    // .mieru/ は mieru 管轄のランタイムディレクトリなので、確認なしで
    // .gitignore に追記し、通知だけ出す
    fn ensure_gitignore(&mut self) {
        if self.store.gitignore_prompted {
            return;
        }
        if !state::gitignore_has_mieru(&self.workdir) {
            match state::append_mieru_to_gitignore(&self.workdir) {
                Ok(()) => self.status_message = Some("added .mieru/ to .gitignore".into()),
                Err(err) => {
                    self.status_message = Some(format!("gitignore update failed: {err}"));
                    return;
                }
            }
        }
        let _ = self.store.mark_gitignore_prompted();
    }

    fn toggle_resolved_at_cursor(&mut self) {
        if let Some(&Row::CommentHeader { comment, .. }) = self.rows.get(self.cursor) {
            let id = self.store.comments[comment].id;
            if let Err(err) = self.store.toggle_resolved(id) {
                self.status_message = Some(format!("state save failed: {err}"));
            }
            self.refresh_rows();
        }
    }

    fn delete_at_cursor(&mut self) {
        if let Some(&Row::CommentHeader { comment, .. }) = self.rows.get(self.cursor) {
            let id = self.store.comments[comment].id;
            if let Err(err) = self.store.delete(id) {
                self.status_message = Some(format!("state save failed: {err}"));
            }
            self.refresh_rows();
        }
    }

    pub fn toggle_stage(&mut self) {
        let Some(row) = self.rows.get(self.cursor) else {
            return;
        };
        let file = row.file_index();
        // 指摘を残したまま承認するのは大抵ミスなので確認を挟む。unstage 方向は確認なし
        if self.files[file].stage != StageState::Staged
            && self.file_has_unresolved_comments(&self.files[file].path)
        {
            self.confirm = Some(Confirm::StageWithComments { file });
            return;
        }
        self.do_toggle_stage(file);
    }

    fn do_toggle_stage(&mut self, file: usize) {
        match git::toggle_stage(&self.repo, &self.files[file]) {
            Ok(()) => self.reload(),
            Err(err) => self.status_message = Some(format!("stage failed: {err}")),
        }
    }

    fn file_has_unresolved_comments(&self, path: &str) -> bool {
        self.store
            .comments
            .iter()
            .any(|c| c.path == path && c.status != CommentStatus::Resolved)
    }

    fn any_unresolved_comments(&self) -> bool {
        self.store
            .comments
            .iter()
            .any(|c| c.status != CommentStatus::Resolved)
    }

    // A: staged な変更をコミットしてセッションを完了する (Approve = commit)
    fn approve(&mut self) {
        match git::has_staged_changes(&self.repo) {
            Ok(false) => self.status_message = Some("nothing staged to commit".into()),
            Ok(true) => {
                if self.any_unresolved_comments() {
                    self.confirm = Some(Confirm::CommitWithComments);
                } else {
                    self.commit_input = Some(String::new());
                }
            }
            Err(err) => self.status_message = Some(format!("commit check failed: {err}")),
        }
    }

    fn handle_confirm_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') => match self.confirm.take() {
                Some(Confirm::StageWithComments { file }) => self.do_toggle_stage(file),
                Some(Confirm::CommitWithComments) => self.commit_input = Some(String::new()),
                None => {}
            },
            KeyCode::Char('n') | KeyCode::Esc => self.confirm = None,
            _ => {}
        }
    }

    fn handle_commit_input_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc => {
                self.commit_input = None;
                return;
            }
            KeyCode::Enter if !shift && !alt => {
                self.do_commit();
                return;
            }
            _ => {}
        }
        let Some(buffer) = self.commit_input.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Enter => buffer.push('\n'),
            KeyCode::Backspace => {
                buffer.pop();
            }
            KeyCode::Tab => buffer.push_str("    "),
            KeyCode::Char(c) if !ctrl && !alt => buffer.push(c),
            _ => {}
        }
    }

    fn do_commit(&mut self) {
        let Some(message) = self.commit_input.clone() else {
            return;
        };
        if message.trim().is_empty() {
            self.status_message = Some("empty commit message".into());
            return;
        }
        match git::commit(&self.repo, message.trim_end()) {
            Ok(short) => {
                self.commit_input = None;
                // reload 内の sync_session が HEAD 変化を検知してコメントをクリアする
                self.reload();
                self.status_message = Some(format!("committed {short} — session complete"));
            }
            // 失敗時は入力を保持し、メッセージを書き直せるようにする
            Err(err) => self.status_message = Some(format!("commit failed: {err}")),
        }
    }

    pub fn reload(&mut self) {
        match git::collect_diff(&self.repo) {
            Ok(files) => {
                self.status_message = None;
                self.sync_session();
                self.set_files(files);
            }
            Err(err) => self.status_message = Some(format!("reload failed: {err}")),
        }
    }

    // カーソル行が属するファイルの (index, 総数)
    pub fn file_position(&self) -> Option<(usize, usize)> {
        Some((
            self.rows.get(self.cursor)?.file_index() + 1,
            self.files.len(),
        ))
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.select_anchor?;
        Some((anchor.min(self.cursor), anchor.max(self.cursor)))
    }

    fn set_files(&mut self, files: Vec<FileDiff>) {
        self.files = files;
        self.mark_outdated_comments();
        self.refresh_rows();
    }

    // open コメントのうち、対象行 (またはファイル) が diff から消えたものを outdated にする。
    // 一方通行: スニペットが再び現れても自動では open に戻さない (design doc 決定 8)
    fn mark_outdated_comments(&mut self) {
        let ids: Vec<u64> = self
            .store
            .comments
            .iter()
            .filter(|c| c.status == CommentStatus::Open)
            .filter(|c| {
                let file = self.files.iter().find(|f| f.path == c.path);
                match (&c.anchor, file) {
                    (_, None) => true,
                    (Anchor::File, Some(_)) => false,
                    (Anchor::Lines { snippet }, Some(file)) => {
                        find_snippet(file, snippet).is_none()
                    }
                }
            })
            .map(|c| c.id)
            .collect();
        if !ids.is_empty()
            && let Err(err) = self.store.mark_outdated(&ids)
        {
            self.status_message = Some(format!("state save failed: {err}"));
        }
    }

    fn submit(&mut self) {
        let has_content = self.store.comments.iter().any(|c| {
            matches!(
                c.status,
                CommentStatus::Draft | CommentStatus::Open | CommentStatus::Outdated
            )
        });
        if !has_content {
            self.status_message = Some("no comments to submit".into());
            return;
        }
        let round = match self.store.begin_round() {
            Ok(round) => round,
            Err(err) => {
                self.status_message = Some(format!("state save failed: {err}"));
                return;
            }
        };
        let entries = self.build_review_entries(round);
        match review::write_review(&self.workdir.join(".mieru"), round, &entries) {
            Ok(_) => {
                self.status_message = Some(format!(
                    "wrote .mieru/review.md (round {round}, {} comments)",
                    entries.len()
                ));
            }
            Err(err) => self.status_message = Some(format!("submit failed: {err}")),
        }
        self.refresh_rows();
    }

    // レビューファイルの並び: diff のファイル順 → ファイル内はファイル単位・
    // 未マッチ・マッチ位置順。diff に無いファイルのコメントは末尾
    fn build_review_entries(&self, round: u32) -> Vec<Entry> {
        let submittable =
            |c: &&Comment| matches!(c.status, CommentStatus::Open | CommentStatus::Outdated);
        let to_entry = |c: &Comment, lines: Option<(u32, u32)>| Entry {
            path: c.path.clone(),
            lines,
            snippet: match &c.anchor {
                Anchor::Lines { snippet } => Some(snippet.clone()),
                Anchor::File => None,
            },
            body: c.body.clone(),
            carried_from: c.round.filter(|&r| r != round),
            outdated: c.status == CommentStatus::Outdated,
        };

        let mut entries = Vec::new();
        for file in &self.files {
            let mut unmatched = Vec::new();
            let mut matched: Vec<((usize, usize), Entry)> = Vec::new();
            for c in self
                .store
                .comments
                .iter()
                .filter(submittable)
                .filter(|c| c.path == file.path)
            {
                match &c.anchor {
                    Anchor::File => entries.push(to_entry(c, None)),
                    Anchor::Lines { snippet } => match find_snippet(file, snippet) {
                        Some((h, start, end)) => {
                            let lineno = |l: usize| {
                                let line = &file.hunks[h].lines[l];
                                line.new_lineno.or(line.old_lineno).unwrap_or_default()
                            };
                            matched.push((
                                (h, start),
                                to_entry(c, Some((lineno(start), lineno(end)))),
                            ));
                        }
                        None => unmatched.push(to_entry(c, None)),
                    },
                }
            }
            entries.extend(unmatched);
            matched.sort_by_key(|(pos, _)| *pos);
            entries.extend(matched.into_iter().map(|(_, e)| e));
        }

        // diff に無いファイルのコメント (outdated) は末尾にまとめる
        for c in self.store.comments.iter().filter(submittable) {
            if !self.files.iter().any(|f| f.path == c.path) {
                entries.push(to_entry(c, None));
            }
        }
        entries
    }

    fn refresh_rows(&mut self) {
        // 編集中のコメントは行を隠し、入力欄だけを見せる
        let hidden = self.input.as_ref().and_then(|input| input.editing);
        self.rows = build_rows(&self.files, &self.store.comments, hidden);
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
        self.snap_to_selectable();
    }

    fn move_cursor(&mut self, delta: isize) {
        for _ in 0..delta.unsigned_abs() {
            if !self.step(delta.signum()) {
                break;
            }
        }
    }

    // dir 方向の次の selectable 行へ。なければ動かず false
    fn step(&mut self, dir: isize) -> bool {
        let mut i = self.cursor as isize;
        loop {
            i += dir;
            if i < 0 || i >= self.rows.len() as isize {
                return false;
            }
            if self.rows[i as usize].is_selectable() {
                self.cursor = i as usize;
                return true;
            }
        }
    }

    fn snap_to_selectable(&mut self) {
        if self
            .rows
            .get(self.cursor)
            .is_some_and(|row| !row.is_selectable())
            && !self.step(-1)
        {
            self.step(1);
        }
    }

    fn jump(&mut self, dir: isize, pred: fn(&Row) -> bool) {
        let found = if dir > 0 {
            self.rows
                .iter()
                .enumerate()
                .skip(self.cursor + 1)
                .find(|(_, row)| pred(row))
        } else {
            self.rows[..self.cursor]
                .iter()
                .enumerate()
                .rev()
                .find(|(_, row)| pred(row))
        };
        if let Some((idx, _)) = found {
            self.cursor = idx;
        }
    }

    fn half_page(&self) -> isize {
        (self.viewport_height / 2).max(1) as isize
    }
}

fn build_rows(files: &[FileDiff], comments: &[Comment], hidden: Option<u64>) -> Vec<Row> {
    let mut rows = Vec::new();
    for (f, file) in files.iter().enumerate() {
        rows.push(Row::File(f));

        // このファイルのコメントを、行にアタッチできるものとできないものに分類する
        let mut after_header: Vec<(usize, bool)> = Vec::new();
        let mut at_line: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (ci, comment) in comments
            .iter()
            .enumerate()
            .filter(|(_, c)| c.path == file.path)
        {
            match &comment.anchor {
                Anchor::File => after_header.push((ci, true)),
                Anchor::Lines { snippet } => match find_snippet(file, snippet) {
                    Some((h, _, end)) => at_line.entry((h, end)).or_default().push(ci),
                    None => after_header.push((ci, false)),
                },
            }
        }

        for (ci, matched) in &after_header {
            push_comment_rows(&mut rows, f, *ci, *matched, comments, hidden);
        }
        for (h, hunk) in file.hunks.iter().enumerate() {
            rows.push(Row::Hunk(f, h));
            for l in 0..hunk.lines.len() {
                rows.push(Row::Line(f, h, l));
                if let Some(cis) = at_line.get(&(h, l)) {
                    for ci in cis {
                        push_comment_rows(&mut rows, f, *ci, true, comments, hidden);
                    }
                }
            }
        }
    }
    rows
}

// hidden (編集中) のコメントはヘッダだけ残して本文を隠す。
// ヘッダまで消すと編集開始時に 1 行ずれて見えるため
fn push_comment_rows(
    rows: &mut Vec<Row>,
    file: usize,
    ci: usize,
    matched: bool,
    comments: &[Comment],
    hidden: Option<u64>,
) {
    rows.push(Row::CommentHeader {
        file,
        comment: ci,
        matched,
    });
    // 編集中は本文を入力欄に譲る。resolved はヘッダ 1 行に折りたたむ
    if hidden == Some(comments[ci].id) || comments[ci].status == CommentStatus::Resolved {
        return;
    }
    for li in 0..comments[ci].body.lines().count() {
        rows.push(Row::CommentBody {
            file,
            comment: ci,
            line: li,
        });
    }
}

// スニペット (origin + 内容) の連続一致を探し、(hunk, 開始行, 終了行) を返す
fn find_snippet(file: &FileDiff, snippet: &[String]) -> Option<(usize, usize, usize)> {
    for (h, hunk) in file.hunks.iter().enumerate() {
        if snippet.len() > hunk.lines.len() {
            continue;
        }
        for start in 0..=hunk.lines.len() - snippet.len() {
            let matches = snippet.iter().enumerate().all(|(i, want)| {
                let line = &hunk.lines[start + i];
                line.origin.to_string() + &line.content == *want
            });
            if matches {
                return Some((h, start, start + snippet.len() - 1));
            }
        }
    }
    None
}

fn format_key(key: KeyEvent) -> String {
    let mut parts: Vec<String> = Vec::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        parts.push("Ctrl".into());
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        parts.push("Alt".into());
    }
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        parts.push("Shift".into());
    }
    parts.push(match key.code {
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char(c) => c.to_string(),
        other => format!("{other:?}"),
    });
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{DiffLine, FileStatus, Hunk, StageState};

    fn line(origin: char, content: &str) -> DiffLine {
        DiffLine {
            origin,
            old_lineno: None,
            new_lineno: None,
            content: content.into(),
        }
    }

    fn hunk(lines: Vec<DiffLine>) -> Hunk {
        Hunk {
            header: "@@".into(),
            lines,
        }
    }

    fn file(path: &str, hunks: Vec<Hunk>) -> FileDiff {
        FileDiff {
            path: path.into(),
            old_path: None,
            status: FileStatus::Modified,
            stage: StageState::Unstaged,
            is_binary: false,
            hunks,
        }
    }

    fn app_with(files: Vec<FileDiff>) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let store = Store::load(&repo).unwrap();
        let app = App::new(false, repo, files, store);
        (dir, app)
    }

    // rows: [File, Hunk, L0, L1, Hunk, L0, File(binary)]
    fn app() -> (tempfile::TempDir, App) {
        app_with(vec![
            file(
                "a",
                vec![
                    hunk(vec![line(' ', "x0"), line('+', "x1")]),
                    hunk(vec![line('-', "y0")]),
                ],
            ),
            file("b", Vec::new()),
        ])
    }

    #[test]
    fn cursor_skips_hunk_headers() {
        let (_dir, mut app) = app();
        assert!(matches!(app.rows[app.cursor], Row::File(0)));
        app.move_cursor(1);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 0, 0)));
        app.move_cursor(2);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
        app.move_cursor(1);
        // binary ファイルにはヘッダ行しかないが、そこに止まれる
        assert!(matches!(app.rows[app.cursor], Row::File(1)));
        app.move_cursor(-1);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
    }

    #[test]
    fn hunk_jump_lands_on_first_line() {
        let (_dir, mut app) = app();
        app.jump(1, Row::is_hunk_start);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 0, 0)));
        app.jump(1, Row::is_hunk_start);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
        app.jump(-1, Row::is_hunk_start);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 0, 0)));
    }

    #[test]
    fn bottom_snaps_to_selectable() {
        let (_dir, mut app) = app();
        app.cursor = app.rows.len() - 1;
        app.snap_to_selectable();
        assert!(app.rows[app.cursor].is_selectable());
    }

    #[test]
    fn comment_attaches_after_matched_line() {
        let (_dir, mut app) = app();
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+x1".into()],
                },
                "note".into(),
            )
            .unwrap();
        app.refresh_rows();

        let pos = app.rows.iter().position(|r| r.is_comment_header()).unwrap();
        assert!(matches!(app.rows[pos - 1], Row::Line(0, 0, 1)));
        assert!(matches!(
            app.rows[pos],
            Row::CommentHeader { matched: true, .. }
        ));
        assert!(matches!(
            app.rows[pos + 1],
            Row::CommentBody { line: 0, .. }
        ));
    }

    #[test]
    fn unmatched_comment_falls_back_to_file_header() {
        let (_dir, mut app) = app();
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+gone".into()],
                },
                "stale".into(),
            )
            .unwrap();
        app.refresh_rows();

        let pos = app.rows.iter().position(|r| r.is_comment_header()).unwrap();
        assert!(matches!(app.rows[pos - 1], Row::File(0)));
        assert!(matches!(
            app.rows[pos],
            Row::CommentHeader { matched: false, .. }
        ));
    }

    #[test]
    fn multiline_selection_snippet() {
        let (_dir, mut app) = app();
        // L(0,0,0) から L(0,0,1) を選択
        app.move_cursor(1);
        app.toggle_select();
        app.move_cursor(1);
        let (path, snippet) = app
            .snippet_for_range(app.selection_range().unwrap().0, app.cursor)
            .unwrap();
        assert_eq!(path, "a");
        assert_eq!(snippet, vec![" x0".to_string(), "+x1".to_string()]);
    }

    #[test]
    fn enter_saves_and_shift_enter_newlines() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert!(app.input.is_none());
        assert_eq!(app.store.comments[0].body, "h\ni");
        // .gitignore は確認なしで追記される
        assert!(state::gitignore_has_mieru(&app.workdir));
    }

    #[test]
    fn editing_keeps_header_but_hides_body() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "note".into())
            .unwrap();
        app.refresh_rows();
        let header_pos = app.rows.iter().position(|r| r.is_comment_header()).unwrap();
        app.cursor = header_pos;

        app.open_comment_input();
        assert!(app.input.is_some());
        // ヘッダは残る(消すと 1 行ずれる)。本文だけ隠れる
        assert_eq!(app.cursor, header_pos);
        assert!(app.rows.iter().any(|r| r.is_comment_header()));
        assert!(
            !app.rows
                .iter()
                .any(|r| matches!(r, Row::CommentBody { .. }))
        );

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.input.is_none());
        assert!(
            app.rows
                .iter()
                .any(|r| matches!(r, Row::CommentBody { .. }))
        );
    }

    #[test]
    fn enter_on_comment_header_opens_edit() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "note".into())
            .unwrap();
        app.refresh_rows();
        app.cursor = app.rows.iter().position(|r| r.is_comment_header()).unwrap();

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let input = app.input.as_ref().unwrap();
        assert_eq!(input.editing, Some(1));
        assert_eq!(input.buffer, "note");
    }

    #[test]
    fn submit_promotes_drafts_and_writes_review() {
        let (_dir, mut app) = app();
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+x1".into()],
                },
                "fix this".into(),
            )
            .unwrap();
        app.submit();

        assert_eq!(app.store.comments[0].status, CommentStatus::Open);
        assert_eq!(app.store.comments[0].round, Some(1));
        let text = std::fs::read_to_string(app.workdir.join(".mieru").join("review.md")).unwrap();
        assert!(text.contains("# Review (round 1)"));
        assert!(text.contains("## a"));
        assert!(text.contains("```diff\n+x1\n```"));
        assert!(text.contains("> fix this"));

        // 2 巡目: open が持ち越しとして含まれ、旧版がローテーションされる
        app.store
            .add("a".into(), Anchor::File, "second".into())
            .unwrap();
        app.submit();
        let text = std::fs::read_to_string(app.workdir.join(".mieru").join("review.md")).unwrap();
        assert!(text.contains("# Review (round 2)"));
        assert!(text.contains("ラウンド 1 からの持ち越し"));
        assert!(text.contains("> second"));
        assert!(app.workdir.join(".mieru").join("review.1.md").exists());
    }

    #[test]
    fn resolved_comments_are_not_submitted() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "done".into())
            .unwrap();
        app.store.toggle_resolved(1).unwrap();
        app.submit();
        assert!(app.status_message.as_deref() == Some("no comments to submit"));
        assert!(!app.workdir.join(".mieru").join("review.md").exists());
    }

    #[test]
    fn open_comment_becomes_outdated_when_snippet_disappears() {
        let (_dir, mut app) = app();
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+x1".into()],
                },
                "note".into(),
            )
            .unwrap();
        app.submit();
        assert_eq!(app.store.comments[0].status, CommentStatus::Open);

        // 対象行が消えた diff に入れ替える → outdated へ
        app.set_files(vec![file("a", vec![hunk(vec![line('+', "rewritten")])])]);
        assert_eq!(app.store.comments[0].status, CommentStatus::Outdated);

        // outdated も次の submit に含まれる
        app.submit();
        let text = std::fs::read_to_string(app.workdir.join(".mieru").join("review.md")).unwrap();
        assert!(text.contains("outdated(対象行が現在の diff に見つからない)"));
    }

    #[test]
    fn resolved_comment_is_readonly_and_collapsed() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "note".into())
            .unwrap();
        app.store.toggle_resolved(1).unwrap();
        app.refresh_rows();

        // ヘッダ 1 行に折りたたまれ、本文行は出ない
        assert!(app.rows.iter().any(|r| r.is_comment_header()));
        assert!(
            !app.rows
                .iter()
                .any(|r| matches!(r, Row::CommentBody { .. }))
        );

        // 編集は不可
        app.cursor = app.rows.iter().position(|r| r.is_comment_header()).unwrap();
        app.open_comment_input();
        assert!(app.input.is_none());
        assert_eq!(
            app.status_message.as_deref(),
            Some("resolved — press x to reopen")
        );
    }

    #[test]
    fn submit_purges_resolved_comments() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "keep".into())
            .unwrap();
        app.store
            .add("a".into(), Anchor::File, "done".into())
            .unwrap();
        app.store.toggle_resolved(2).unwrap();
        app.submit();

        assert_eq!(app.store.comments.len(), 1);
        assert_eq!(app.store.comments[0].body, "keep");
        let text = std::fs::read_to_string(app.workdir.join(".mieru").join("review.md")).unwrap();
        assert!(text.contains("> keep"));
        assert!(!text.contains("> done"));
    }

    #[test]
    fn stage_with_unresolved_comments_requires_confirmation() {
        let (dir, mut app) = app();
        std::fs::write(dir.path().join("a"), "content\n").unwrap();
        app.store
            .add("a".into(), Anchor::File, "note".into())
            .unwrap();
        app.refresh_rows();

        app.cursor = 0; // File(0) = "a"
        app.toggle_stage();
        assert!(matches!(
            app.confirm,
            Some(Confirm::StageWithComments { file: 0 })
        ));

        // n でキャンセル → stage されない
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.confirm.is_none());

        // y で実行 → index に入る
        app.toggle_stage();
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.confirm.is_none());
        assert!(git::has_staged_changes(&app.repo).unwrap());
    }

    #[test]
    fn approve_commits_and_ends_session() {
        let (dir, mut app) = app();
        app.repo
            .config()
            .unwrap()
            .set_str("user.name", "t")
            .unwrap();
        app.repo
            .config()
            .unwrap()
            .set_str("user.email", "t@example.com")
            .unwrap();
        std::fs::write(dir.path().join("a"), "content\n").unwrap();
        app.cursor = 0;
        app.toggle_stage();

        // コメントなし → 確認なしでメッセージ入力へ
        app.approve();
        assert!(app.commit_input.is_some());
        for c in "add a".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert!(app.commit_input.is_none());
        assert!(git::head_id(&app.repo).is_some());
        assert!(!git::has_staged_changes(&app.repo).unwrap());
        assert!(
            app.status_message
                .as_deref()
                .unwrap()
                .contains("session complete")
        );
    }

    #[test]
    fn approve_with_unresolved_comments_asks_first() {
        let (dir, mut app) = app();
        std::fs::write(dir.path().join("a"), "content\n").unwrap();
        app.cursor = 0;
        app.toggle_stage();
        app.store
            .add("a".into(), Anchor::File, "note".into())
            .unwrap();

        app.approve();
        assert!(matches!(app.confirm, Some(Confirm::CommitWithComments)));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.commit_input.is_some());
    }

    #[test]
    fn approve_without_staged_changes_is_rejected() {
        let (_dir, mut app) = app();
        app.approve();
        assert!(app.commit_input.is_none());
        assert_eq!(
            app.status_message.as_deref(),
            Some("nothing staged to commit")
        );
    }

    #[test]
    fn delete_comment_rebuilds_rows() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "note".into())
            .unwrap();
        app.refresh_rows();
        let pos = app.rows.iter().position(|r| r.is_comment_header()).unwrap();
        app.cursor = pos;
        app.delete_at_cursor();
        assert!(app.store.comments.is_empty());
        assert!(!app.rows.iter().any(|r| r.is_comment_header()));
        assert!(app.rows[app.cursor].is_selectable());
    }
}
