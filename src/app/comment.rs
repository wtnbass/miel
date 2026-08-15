use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

use crate::comment_inbox::CommentInbox;
use crate::git::FileDiff;
use crate::state::{Anchor, Comment, CommentStatus};

use super::{App, EditorRequest, Pane, Row};

pub struct InputState {
    pub target_path: String,
    pub target_anchor: Anchor,
    pub buffer: String,
    // UTF-8 byte offset。常にchar境界を指す。
    pub cursor: usize,
    pub editing: Option<u64>,
}

impl InputState {
    pub(super) fn new(
        target_path: String,
        target_anchor: Anchor,
        buffer: String,
        editing: Option<u64>,
    ) -> Self {
        let cursor = buffer.len();
        Self {
            target_path,
            target_anchor,
            buffer,
            cursor,
            editing,
        }
    }

    fn insert(&mut self, text: &str) {
        self.buffer.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    fn move_left(&mut self) {
        if let Some((index, _)) = self.buffer[..self.cursor].char_indices().next_back() {
            self.cursor = index;
        }
    }

    fn move_right(&mut self) {
        if let Some(ch) = self.buffer[self.cursor..].chars().next() {
            self.cursor += ch.len_utf8();
        }
    }

    fn move_home(&mut self) {
        self.cursor = self.buffer[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1);
    }

    pub(super) fn move_end(&mut self) {
        self.cursor = self.buffer[self.cursor..]
            .find('\n')
            .map_or(self.buffer.len(), |index| self.cursor + index);
    }

    pub(super) fn move_up(&mut self) {
        let current_start = self.buffer[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        if current_start == 0 {
            return;
        }
        let column = self.buffer[current_start..self.cursor].chars().count();
        let previous_end = current_start - 1;
        let previous_start = self.buffer[..previous_end]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        self.cursor = byte_at_char_column(&self.buffer, previous_start, previous_end, column);
    }

    pub(super) fn move_down(&mut self) {
        let current_start = self.buffer[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        let Some(relative_end) = self.buffer[self.cursor..].find('\n') else {
            return;
        };
        let column = self.buffer[current_start..self.cursor].chars().count();
        let next_start = self.cursor + relative_end + 1;
        let next_end = self.buffer[next_start..]
            .find('\n')
            .map_or(self.buffer.len(), |index| next_start + index);
        self.cursor = byte_at_char_column(&self.buffer, next_start, next_end, column);
    }

    fn delete_previous(&mut self) {
        let end = self.cursor;
        self.move_left();
        if self.cursor < end {
            self.buffer.drain(self.cursor..end);
        }
    }

    fn delete_next(&mut self) {
        let start = self.cursor;
        self.move_right();
        if self.cursor > start {
            self.buffer.drain(start..self.cursor);
            self.cursor = start;
        }
    }
}

fn byte_at_char_column(text: &str, start: usize, end: usize, column: usize) -> usize {
    text[start..end]
        .char_indices()
        .nth(column)
        .map_or(end, |(index, _)| start + index)
}

impl App {
    pub(super) fn handle_input_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc => {
                self.input = None;
                self.refresh_rows();
                return;
            }
            // Ctrl+Enter の区別は kitty protocol 前提。
            KeyCode::Enter if !ctrl && !shift && !alt => {
                self.save_comment();
                return;
            }
            KeyCode::Char('e') if alt && !ctrl => {
                self.open_comment_in_editor();
                return;
            }
            _ => {}
        }
        let Some(input) = self.input.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Char('j') if ctrl => input.insert("\n"),
            KeyCode::Char('h') if ctrl => input.delete_previous(),
            KeyCode::Char('b') if ctrl => input.move_left(),
            KeyCode::Char('f') if ctrl => input.move_right(),
            KeyCode::Char('a') if ctrl => input.move_home(),
            KeyCode::Char('e') if ctrl => input.move_end(),
            KeyCode::Enter if ctrl && !shift && !alt => input.insert("\n"),
            KeyCode::Left => input.move_left(),
            KeyCode::Right => input.move_right(),
            KeyCode::Up => input.move_up(),
            KeyCode::Down => input.move_down(),
            KeyCode::Home => input.move_home(),
            KeyCode::End => input.move_end(),
            KeyCode::Backspace => input.delete_previous(),
            KeyCode::Delete => input.delete_next(),
            KeyCode::Tab => input.insert("    "),
            KeyCode::Char(c) if !ctrl && !alt => input.insert(&c.to_string()),
            _ => {}
        }
    }

    pub(super) fn handle_comment_inbox_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('O') | KeyCode::Esc => self.comment_inbox.visible = false,
            KeyCode::Char('q') if key.modifiers.is_empty() => self.should_quit = true,
            KeyCode::Char('?') => {
                self.show_help = true;
                self.help_scroll = 0;
            }
            KeyCode::Char('j') | KeyCode::Down => self.move_comment_inbox_cursor(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_comment_inbox_cursor(-1),
            KeyCode::Char('G') => self.move_comment_inbox_cursor(isize::MAX),
            KeyCode::Enter => self.jump_from_comment_inbox(),
            KeyCode::Char('c') => self.edit_comment_from_inbox(),
            KeyCode::Char('x') => self.resolve_comment_from_inbox(),
            KeyCode::Char('d') => self.delete_comment_from_inbox(),
            _ => {}
        }
    }

    pub(super) fn open_comment_inbox(&mut self) {
        self.comment_inbox.visible = true;
        let current_id = match self.rows.get(self.cursor) {
            Some(Row::CommentHeader { comment, .. }) => {
                self.store.comments.get(*comment).map(|comment| comment.id)
            }
            _ => None,
        };
        if current_id.is_some_and(|id| self.inbox_comment_ids().contains(&id)) {
            self.comment_inbox.cursor_id = current_id;
        }
        self.ensure_comment_inbox_cursor();
    }

    pub fn inbox_comment_ids(&self) -> Vec<u64> {
        self.comment_inbox
            .active_comment_ids(&self.files, &self.all_files, &self.store.comments)
    }

    pub fn inbox_comment(&self, id: u64) -> Option<&Comment> {
        self.store.comments.iter().find(|comment| comment.id == id)
    }

    pub fn inbox_comment_is_detached(&self, id: u64) -> bool {
        self.inbox_comment(id)
            .is_some_and(|comment| CommentInbox::is_detached(comment, &self.all_files))
    }

    pub(super) fn ensure_comment_inbox_cursor(&mut self) {
        let ids = self.inbox_comment_ids();
        self.comment_inbox.ensure_cursor(&ids);
    }

    pub(super) fn move_comment_inbox_cursor(&mut self, delta: isize) {
        let ids = self.inbox_comment_ids();
        self.comment_inbox.move_cursor(&ids, delta);
    }

    fn jump_from_comment_inbox(&mut self) {
        let Some(id) = self.comment_inbox.cursor_id else {
            return;
        };
        let position = self.rows.iter().position(|row| match row {
            Row::CommentHeader { comment, .. } => self
                .store
                .comments
                .get(*comment)
                .is_some_and(|comment| comment.id == id),
            _ => false,
        });
        if let Some(position) = position {
            self.cursor = position;
            self.comment_inbox.visible = false;
            self.focus = Pane::Diff;
        } else {
            self.status_message = Some("comment target is not in the current diff".into());
        }
    }

    fn edit_comment_from_inbox(&mut self) {
        let Some(comment) = self
            .comment_inbox
            .cursor_id
            .and_then(|id| self.inbox_comment(id))
            .cloned()
        else {
            return;
        };
        self.input = Some(InputState::new(
            comment.path,
            comment.anchor,
            comment.body,
            Some(comment.id),
        ));
    }

    fn resolve_comment_from_inbox(&mut self) {
        let Some(id) = self.comment_inbox.cursor_id else {
            return;
        };
        let ids = self.inbox_comment_ids();
        let index = ids
            .iter()
            .position(|candidate| *candidate == id)
            .unwrap_or(0);
        match self.store.toggle_resolved(id) {
            Ok(()) => {
                self.refresh_rows();
                self.select_comment_inbox_after(index);
            }
            Err(err) => self.status_message = Some(format!("state save failed: {err}")),
        }
    }

    fn delete_comment_from_inbox(&mut self) {
        let Some(id) = self.comment_inbox.cursor_id else {
            return;
        };
        let ids = self.inbox_comment_ids();
        let index = ids
            .iter()
            .position(|candidate| *candidate == id)
            .unwrap_or(0);
        match self.store.delete(id) {
            Ok(()) => {
                self.refresh_rows();
                self.select_comment_inbox_after(index);
            }
            Err(err) => self.status_message = Some(format!("state save failed: {err}")),
        }
    }

    fn select_comment_inbox_after(&mut self, previous_index: usize) {
        let ids = self.inbox_comment_ids();
        self.comment_inbox.select_after(&ids, previous_index);
    }

    pub fn on_comment_header(&self) -> bool {
        self.rows
            .get(self.cursor)
            .is_some_and(Row::is_comment_header)
    }

    // c: コメント上では編集、選択中は範囲コメント、行の上では単一行コメント、
    // ファイルヘッダ上ではファイル単位コメント
    pub(super) fn open_comment_input(&mut self) {
        match self.rows.get(self.cursor) {
            Some(&Row::CommentHeader { comment, .. }) => {
                let c = &self.store.comments[comment];
                // resolved は閉じた状態。編集したければ x で reopen してから
                if c.status == CommentStatus::Resolved {
                    self.status_message = Some("resolved — press x to reopen".into());
                    return;
                }
                self.input = Some(InputState::new(
                    c.path.clone(),
                    c.anchor.clone(),
                    c.body.clone(),
                    Some(c.id),
                ));
                // 編集中は元のコメント行を隠し、入力欄だけを見せる
                self.refresh_rows();
            }
            Some(&Row::File(f)) => self.open_input_for_file(f),
            Some(&Row::Line(..)) => {
                let (start, end) = match self.select_anchor {
                    Some(anchor) => (anchor.min(self.cursor), anchor.max(self.cursor)),
                    None => (self.cursor, self.cursor),
                };
                if let Some((path, snippet, line)) = self.snippet_for_range(start, end) {
                    self.input = Some(InputState::new(
                        path,
                        Anchor::Lines { snippet, line },
                        String::new(),
                        None,
                    ));
                }
            }
            _ => {}
        }
    }

    pub(super) fn open_file_comment_input(&mut self) {
        if let Some(row) = self.rows.get(self.cursor) {
            self.open_input_for_file(row.file_index());
        }
    }

    fn open_input_for_file(&mut self, file: usize) {
        // 入力欄はカーソル直下に出るので、アンカーであるファイルヘッダへ移動する
        if let Some(pos) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::File(f) if *f == file))
        {
            self.cursor = pos;
        }
        self.input = Some(InputState::new(
            self.files[file].path.clone(),
            Anchor::File,
            String::new(),
            None,
        ));
    }

    // 範囲内の diff 行のうち、カーソル行と同じファイルのものだけをスニペットにする
    pub(super) fn snippet_for_range(
        &self,
        start: usize,
        end: usize,
    ) -> Option<(String, Vec<String>, Option<u32>)> {
        let file = self.rows.get(self.cursor)?.file_index();
        let selected: Vec<&crate::git::DiffLine> = self.rows[start..=end]
            .iter()
            .filter_map(|row| match row {
                Row::Line(f, h, l) if *f == file => Some(&self.files[*f].hunks[*h].lines[*l]),
                _ => None,
            })
            .collect();
        if selected.is_empty() {
            return None;
        }
        let snippet = selected
            .iter()
            .map(|line| format!("{}{}", line.origin, line.content))
            .collect();
        let line = selected
            .last()
            .and_then(|line| line.new_lineno.or(line.old_lineno));
        Some((self.files[file].path.clone(), snippet, line))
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
            }
            Err(err) => self.status_message = Some(format!("comment save failed: {err}")),
        }
    }

    pub(super) fn toggle_resolved_at_cursor(&mut self) {
        if let Some(&Row::CommentHeader { comment, .. }) = self.rows.get(self.cursor) {
            let id = self.store.comments[comment].id;
            if let Err(err) = self.store.toggle_resolved(id) {
                self.status_message = Some(format!("state save failed: {err}"));
            }
            self.refresh_rows();
        }
    }

    pub(super) fn delete_at_cursor(&mut self) {
        if let Some(&Row::CommentHeader { comment, .. }) = self.rows.get(self.cursor) {
            let id = self.store.comments[comment].id;
            if let Err(err) = self.store.delete(id) {
                self.status_message = Some(format!("state save failed: {err}"));
            }
            self.refresh_rows();
        }
    }

    pub(super) fn any_unresolved_comments(&self) -> bool {
        self.store
            .comments
            .iter()
            .any(|c| c.status != CommentStatus::Resolved)
    }

    pub fn unresolved_comment_count(&self, path: &str) -> usize {
        self.store
            .comments
            .iter()
            .filter(|comment| comment.path == path && comment.status != CommentStatus::Resolved)
            .count()
    }

    // open コメントのうち、対象行 (またはファイル) が diff から消えたものを outdated にする。
    // 一方通行とし、スニペットが再び現れても自動では open に戻さない。
    pub(super) fn mark_outdated_comments(&mut self) {
        let ids: Vec<u64> = self
            .store
            .comments
            .iter()
            .filter(|c| c.status == CommentStatus::Open)
            .filter(|c| {
                let file = self.all_files.iter().find(|f| f.path == c.path);
                match (&c.anchor, file) {
                    (_, None) => true,
                    (Anchor::File, Some(_)) => false,
                    (Anchor::Lines { snippet, .. }, Some(file)) => {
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

    pub(super) fn open_comment_in_editor(&mut self) {
        let Some(input) = self.input.as_ref() else {
            return;
        };
        let Ok(editor) = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")) else {
            self.status_message = Some("$VISUAL / $EDITOR is not set".into());
            return;
        };
        let mut file = match tempfile::Builder::new()
            .prefix("miel-comment-")
            .suffix(".md")
            .tempfile()
        {
            Ok(file) => file,
            Err(err) => {
                self.status_message = Some(format!("temporary comment file failed: {err}"));
                return;
            }
        };
        if let Err(err) = file.write_all(input.buffer.as_bytes()) {
            self.status_message = Some(format!("temporary comment file failed: {err}"));
            return;
        }
        self.pending_editor = Some(EditorRequest::Comment { editor, file });
    }

    pub fn apply_comment_editor(&mut self, buffer: String) {
        if let Some(input) = self.input.as_mut() {
            input.buffer = buffer;
            input.cursor = input.buffer.len();
        }
    }

    // e: カーソル位置を $VISUAL / $EDITOR で開く (実行は main のイベントループ側)
    pub(super) fn open_in_editor(&mut self) {
        let Some(row) = self.rows.get(self.cursor) else {
            return;
        };
        let Ok(editor) = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")) else {
            self.status_message = Some("$VISUAL / $EDITOR is not set".into());
            return;
        };
        let file = &self.files[row.file_index()];
        let line = match *row {
            Row::Line(f, h, l) => {
                let line = &self.files[f].hunks[h].lines[l];
                line.new_lineno.or(line.old_lineno).unwrap_or(1)
            }
            _ => 1,
        };
        self.pending_editor = Some(EditorRequest::File {
            editor,
            path: PathBuf::from(self.workdir()).join(&file.path),
            line,
        });
    }
}

pub(super) fn build_rows(
    files: &[FileDiff],
    comments: &[Comment],
    hidden: Option<u64>,
    viewed_files: &HashMap<String, String>,
    comment_lines: &[Vec<String>],
) -> Vec<Row> {
    let mut rows = Vec::new();
    for (f, file) in files.iter().enumerate() {
        rows.push(Row::File(f));
        if viewed_files.contains_key(&file.path) {
            continue;
        }

        // このファイルのコメントを、行にアタッチできるものとできないものに分類する
        let mut after_header: Vec<(usize, bool)> = Vec::new();
        let mut at_line: HashMap<(usize, usize), Vec<(usize, bool)>> = HashMap::new();
        for (ci, comment) in comments
            .iter()
            .enumerate()
            .filter(|(_, c)| c.path == file.path)
        {
            match anchor_placement(file, &comment.anchor) {
                AnchorPlacement::Header => {
                    after_header.push((ci, matches!(comment.anchor, Anchor::File)));
                }
                AnchorPlacement::Nearby { hunk, line } => {
                    at_line.entry((hunk, line)).or_default().push((ci, false));
                }
                AnchorPlacement::Matched { hunk, end, .. } => {
                    at_line.entry((hunk, end)).or_default().push((ci, true));
                }
            }
        }

        for (ci, matched) in &after_header {
            push_comment_rows(&mut rows, f, *ci, *matched, comments, hidden, comment_lines);
        }
        for (h, hunk) in file.hunks.iter().enumerate() {
            rows.push(Row::Hunk(f, h));
            for l in 0..hunk.lines.len() {
                rows.push(Row::Line(f, h, l));
                if let Some(cis) = at_line.get(&(h, l)) {
                    for (ci, matched) in cis {
                        push_comment_rows(
                            &mut rows,
                            f,
                            *ci,
                            *matched,
                            comments,
                            hidden,
                            comment_lines,
                        );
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
    comment_lines: &[Vec<String>],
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
    for li in 0..comment_lines[ci].len() {
        rows.push(Row::CommentBody {
            file,
            comment: ci,
            line: li,
        });
    }
}

pub const COMMENT_PREFIX_WIDTH: usize = 4;

pub fn comment_content_width(viewport_width: usize) -> usize {
    if viewport_width == 0 {
        usize::MAX
    } else {
        viewport_width.saturating_sub(COMMENT_PREFIX_WIDTH).max(1)
    }
}

// 明示改行を保ちつつ、空白を優先した表示幅単位の soft wrap を行う。
// 幅より長い単語や日本語の連続文字列は、収まる文字位置で分割する。
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    text.split('\n')
        .flat_map(|logical_line| wrap_logical_line(logical_line, width))
        .collect()
}

fn wrap_logical_line(line: &str, width: usize) -> Vec<String> {
    if line.is_empty() {
        return vec![String::new()];
    }

    let mut remaining: Vec<char> = line.chars().collect();
    let mut wrapped = Vec::new();
    while !remaining.is_empty() {
        let mut used: usize = 0;
        let mut fit = 0;
        for ch in &remaining {
            let char_width = ch.width().unwrap_or(0);
            if fit > 0 && used.saturating_add(char_width) > width {
                break;
            }
            used = used.saturating_add(char_width);
            fit += 1;
            if used >= width {
                break;
            }
        }
        fit = fit.max(1);
        if fit == remaining.len() {
            wrapped.push(remaining.into_iter().collect());
            break;
        }

        let split = remaining[..fit]
            .iter()
            .rposition(|ch| ch.is_whitespace())
            .map(|index| index + 1)
            .filter(|split| *split > 1)
            .unwrap_or(fit);
        wrapped.push(remaining.drain(..split).collect());
    }
    wrapped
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum AnchorPlacement {
    Header,
    Nearby {
        hunk: usize,
        line: usize,
    },
    Matched {
        hunk: usize,
        start: usize,
        end: usize,
    },
}

pub(super) fn anchor_placement(file: &FileDiff, anchor: &Anchor) -> AnchorPlacement {
    let Anchor::Lines { snippet, line } = anchor else {
        return AnchorPlacement::Header;
    };
    if let Some((hunk, start, end)) = find_snippet(file, snippet) {
        return AnchorPlacement::Matched { hunk, start, end };
    }
    line.and_then(|hint| nearest_line_in_containing_hunk(file, hint))
        .map_or(AnchorPlacement::Header, |(hunk, line)| {
            AnchorPlacement::Nearby { hunk, line }
        })
}

// ヒント行を行番号範囲に含む hunk だけを、元の hunk が残っている候補とする。
// 遠くの別 hunk へ誤配置せず、候補内では行番号が最も近い diff 行を選ぶ。
fn nearest_line_in_containing_hunk(file: &FileDiff, hint: u32) -> Option<(usize, usize)> {
    file.hunks
        .iter()
        .enumerate()
        .filter_map(|(hunk_index, hunk)| {
            let numbered: Vec<(usize, u32)> = hunk
                .lines
                .iter()
                .enumerate()
                .filter_map(|(line_index, line)| {
                    line.new_lineno
                        .or(line.old_lineno)
                        .map(|number| (line_index, number))
                })
                .collect();
            let min = numbered.iter().map(|(_, number)| *number).min()?;
            let max = numbered.iter().map(|(_, number)| *number).max()?;
            (min <= hint && hint <= max).then(|| {
                numbered
                    .into_iter()
                    .min_by_key(|(_, number)| number.abs_diff(hint))
                    .map(|(line_index, number)| (number.abs_diff(hint), hunk_index, line_index))
            })?
        })
        .min_by_key(|(distance, hunk_index, line_index)| (*distance, *hunk_index, *line_index))
        .map(|(_, hunk_index, line_index)| (hunk_index, line_index))
}
