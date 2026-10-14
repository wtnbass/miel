use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use git2::Repository;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use unicode_width::UnicodeWidthStr;

use crate::comment_inbox::CommentInbox;
use crate::file_tree::FileTree;
use crate::git::{self, FileDiff, Resolved};
use crate::highlight::{FileHighlight, HighlightService};
use crate::runtime::{CompletionReport, Runtime};
use crate::state::Store;
use crate::target::ReviewTarget;

mod comment;
mod session;

pub use comment::{COMMENT_PREFIX_WIDTH, InputState, comment_content_width, wrap_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

    // file だけを差し替えたコピーを返す。reload 後の行単位カーソル復元に使う
    // (同じファイルの diff 内容が変わっていなければ、この Row がそのまま rows 内に残る)
    fn with_file_index(self, file: usize) -> Row {
        match self {
            Row::File(_) => Row::File(file),
            Row::Hunk(_, h) => Row::Hunk(file, h),
            Row::Line(_, h, l) => Row::Line(file, h, l),
            Row::CommentHeader {
                comment, matched, ..
            } => Row::CommentHeader {
                file,
                comment,
                matched,
            },
            Row::CommentBody { comment, line, .. } => Row::CommentBody {
                file,
                comment,
                line,
            },
        }
    }
}

pub enum EditorRequest {
    File {
        editor: String,
        path: PathBuf,
        line: u32,
    },
    Comment {
        editor: String,
        file: tempfile::NamedTempFile,
    },
}

// y/n を待つ確認。未解決コメントを残したままの Approve は確認する。
pub enum Confirm {
    ApproveWithComments,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Tree,
    Diff,
}

pub struct App {
    repo: Repository,
    workdir: PathBuf,
    runtime: Runtime,
    pub target: ReviewTarget,
    // 最後に reload したときの比較の両端。reload のたびに target から解決し直す
    resolved: Resolved,
    pub store: Store,
    pub should_quit: bool,
    pub show_help: bool,
    pub help_scroll: usize,
    pub show_agent_report: bool,
    pub agent_report_scroll: usize,
    pub kitty_protocol: bool,
    // Approve と outdated 判定の対象。
    all_files: Vec<FileDiff>,
    pub files: Vec<FileDiff>,
    pub rows: Vec<Row>,
    pub comment_lines: Vec<Vec<String>>,
    pub cursor: usize,
    pub scroll: usize,
    pub horizontal_scroll: u16,
    pub viewport_height: usize,
    pub viewport_width: usize,
    pub status_message: Option<String>,
    pub select_anchor: Option<usize>,
    pub input: Option<InputState>,
    pub confirm: Option<Confirm>,
    pub fs_changed: bool,
    pub agent_done: bool,
    pub agent_report: Option<CompletionReport>,
    pub pending_editor: Option<EditorRequest>,
    pub sidebar_visible: bool,
    pub sidebar_width: u16,
    pub tree_viewport_height: usize,
    pub focus: Pane,
    pub file_tree: FileTree,
    pub comment_inbox: CommentInbox,
    // 直近の描画で sticky ヘッダが出ていたか (クリック位置 → 行の変換に必要)
    pub last_sticky: bool,
    last_click: Option<(Instant, usize)>,
    drag_origin: Option<usize>,
    pub highlights: HashMap<usize, FileHighlight>,
    highlight_service: HighlightService,
    // path -> viewed にした時点の All file diff hash。
    viewed_files: HashMap<String, String>,
    pending_g: bool,
    pending_window: bool,
}

impl App {
    pub fn new(
        kitty_protocol: bool,
        repo: Repository,
        runtime: Runtime,
        target: ReviewTarget,
        files: Vec<FileDiff>,
        store: Store,
    ) -> Self {
        let workdir = repo.workdir().map(PathBuf::from).unwrap_or_default();
        let resolved = git::resolve(&repo, &target.diff).unwrap_or_default();
        let mut app = Self {
            repo,
            workdir,
            runtime,
            target,
            resolved,
            store,
            should_quit: false,
            show_help: false,
            help_scroll: 0,
            show_agent_report: false,
            agent_report_scroll: 0,
            kitty_protocol,
            all_files: Vec::new(),
            files: Vec::new(),
            rows: Vec::new(),
            comment_lines: Vec::new(),
            cursor: 0,
            scroll: 0,
            horizontal_scroll: 0,
            viewport_height: 0,
            viewport_width: 0,
            status_message: None,
            select_anchor: None,
            input: None,
            confirm: None,
            fs_changed: false,
            agent_done: false,
            agent_report: None,
            pending_editor: None,
            sidebar_visible: false,
            sidebar_width: 0,
            tree_viewport_height: 0,
            focus: Pane::Diff,
            file_tree: FileTree::default(),
            comment_inbox: CommentInbox::default(),
            last_sticky: false,
            last_click: None,
            drag_origin: None,
            highlights: HashMap::new(),
            highlight_service: HighlightService::spawn(),
            viewed_files: HashMap::new(),
            pending_g: false,
            pending_window: false,
        };
        app.sync_session();
        app.set_all_files(files);
        app
    }

    // diff カーソルが変わりうる入力処理のあとに、tree の選択位置を追従させる。
    // (描画に紛れ込ませると headless な利用で不変条件が壊れるため、ここで維持する)
    pub fn handle_key(&mut self, key: KeyEvent) {
        let previous_file = self.current_file_path().map(str::to_string);
        self.handle_key_inner(key);
        self.sync_tree_to_current_file(previous_file.as_deref());
    }

    fn handle_key_inner(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        self.status_message = None;

        if self.input.is_some() {
            self.handle_input_key(key);
            return;
        }
        if self.confirm.is_some() {
            self.handle_confirm_key(key);
            return;
        }
        if self.show_help {
            self.handle_help_key(key);
            return;
        }
        if self.show_agent_report {
            self.handle_agent_report_key(key);
            return;
        }
        if self.comment_inbox.visible {
            self.handle_comment_inbox_key(key);
            return;
        }
        if self.pending_window {
            self.pending_window = false;
            match key.code {
                KeyCode::Char('h') if self.sidebar_visible => self.focus_tree(),
                KeyCode::Char('l') => self.focus = Pane::Diff,
                _ => {}
            }
            return;
        }
        if self.pending_g {
            self.pending_g = false;
            if key.code == KeyCode::Char('g') {
                if self.focus == Pane::Tree {
                    self.file_tree.set_cursor(0);
                } else {
                    self.cursor = 0;
                }
            }
            return;
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Char('b') && ctrl {
            self.toggle_sidebar();
            return;
        }
        if key.code == KeyCode::Char('w') && ctrl {
            self.pending_window = true;
            return;
        }
        if key.code == KeyCode::Char('Z') {
            self.mark_staged_files_viewed();
            return;
        }
        if key.code == KeyCode::Char('m') && self.agent_report.is_some() {
            self.show_agent_report = true;
            self.agent_report_scroll = 0;
            return;
        }
        if key.code == KeyCode::Char('O') {
            self.open_comment_inbox();
            return;
        }
        if self.focus == Pane::Tree {
            self.handle_tree_key(key);
            return;
        }

        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Char('q') if key.modifiers.is_empty() => self.should_quit = true,
            KeyCode::Char('?') => {
                self.show_help = true;
                self.help_scroll = 0;
            }
            KeyCode::Esc => {
                if self.select_anchor.is_some() {
                    self.select_anchor = None;
                }
            }
            // 上下矢印は j/k の完全なエイリアス (modifier も同じ対応、Shift+矢印 = J/K)
            KeyCode::Char('j') | KeyCode::Down if alt => self.jump(1, Row::is_comment_header),
            KeyCode::Char('k') | KeyCode::Up if alt => self.jump(-1, Row::is_comment_header),
            KeyCode::Char('j') | KeyCode::Down if ctrl => self.jump(1, Row::is_file),
            KeyCode::Char('k') | KeyCode::Up if ctrl => self.jump(-1, Row::is_file),
            KeyCode::Down if shift => self.jump(1, Row::is_hunk_start),
            KeyCode::Up if shift => self.jump(-1, Row::is_hunk_start),
            KeyCode::Char('d') if ctrl => self.page_move(self.half_page()),
            KeyCode::Char('u') if ctrl => self.page_move(-self.half_page()),
            KeyCode::Char('j') | KeyCode::Down => self.move_cursor(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_cursor(-1),
            KeyCode::Char('h') | KeyCode::Left if key.modifiers.is_empty() => {
                self.scroll_horizontal(-1)
            }
            KeyCode::Char('l') | KeyCode::Right if key.modifiers.is_empty() => {
                self.scroll_horizontal(1)
            }
            KeyCode::Char('J') => self.jump(1, Row::is_hunk_start),
            KeyCode::Char('K') => self.jump(-1, Row::is_hunk_start),
            KeyCode::Char(' ') => self.page_move(self.half_page() * 2),
            KeyCode::Char('a') => self.toggle_current_file_staged(),
            KeyCode::Char('z') => self.toggle_file_viewed(),
            KeyCode::Char('v') => self.toggle_select(),
            KeyCode::Char('c') | KeyCode::Enter => self.open_comment_input(),
            KeyCode::Char('C') => self.open_file_comment_input(),
            KeyCode::Char('x') => self.toggle_resolved_at_cursor(),
            KeyCode::Char('d') => self.delete_at_cursor(),
            KeyCode::Char('S') => self.submit(),
            KeyCode::Char('A') => self.approve(),
            KeyCode::Char('e') => self.open_in_editor(),
            KeyCode::Char('g') => self.pending_g = true,
            KeyCode::Char('G') => {
                self.cursor = self.rows.len().saturating_sub(1);
                self.snap_to_selectable();
            }
            KeyCode::Char('r') => self.reload(),
            _ => {}
        }
    }

    fn handle_tree_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') if key.modifiers.is_empty() => self.should_quit = true,
            KeyCode::Char('?') => {
                self.show_help = true;
                self.help_scroll = 0;
            }
            KeyCode::Esc => self.focus = Pane::Diff,
            KeyCode::Char('j') | KeyCode::Down if key.modifiers.is_empty() => {
                self.file_tree.move_cursor(1)
            }
            KeyCode::Char('k') | KeyCode::Up if key.modifiers.is_empty() => {
                self.file_tree.move_cursor(-1)
            }
            KeyCode::Char('h') | KeyCode::Left if key.modifiers.is_empty() => {
                self.file_tree.collapse_or_parent()
            }
            KeyCode::Char('l') | KeyCode::Right if key.modifiers.is_empty() => {
                if let Some(file) = self.file_tree.expand_or_open() {
                    self.open_tree_file(file);
                }
            }
            KeyCode::Enter => {
                if let Some(file) = self.file_tree.selected_file() {
                    self.open_tree_file(file);
                } else {
                    self.file_tree.toggle_directory();
                }
            }
            KeyCode::Char('a') => {
                if let Some(file) = self.file_tree.selected_file() {
                    self.toggle_file_staged(file);
                }
            }
            KeyCode::Char('g') => self.pending_g = true,
            KeyCode::Char('G') => self.file_tree.move_cursor(isize::MAX),
            _ => {}
        }
    }

    fn toggle_sidebar(&mut self) {
        self.sidebar_visible = !self.sidebar_visible;
        if self.sidebar_visible {
            self.focus_tree();
        } else {
            self.focus = Pane::Diff;
            self.sidebar_width = 0;
        }
    }

    // tree カーソルは diff にフォーカスがある間ずっと sync_tree_to_current_file で
    // 追従しているため、ここでは pane を切り替えるだけでよい。
    fn focus_tree(&mut self) {
        self.focus = Pane::Tree;
    }

    fn open_tree_file(&mut self, file: usize) {
        if let Some(header) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::File(index) if *index == file))
        {
            self.cursor = header;
            self.scroll = self.scroll.min(header);
            self.select_anchor = None;
            self.focus = Pane::Diff;
        }
    }

    fn handle_help_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('?') | KeyCode::Esc => {
                self.show_help = false;
                self.help_scroll = 0;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.help_scroll = self.help_scroll.saturating_add(1);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.help_scroll = self.help_scroll.saturating_sub(1);
            }
            _ => {}
        }
    }

    fn handle_agent_report_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('m') | KeyCode::Esc => {
                self.show_agent_report = false;
                self.agent_report_scroll = 0;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.agent_report_scroll = self.agent_report_scroll.saturating_add(1);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.agent_report_scroll = self.agent_report_scroll.saturating_sub(1);
            }
            _ => {}
        }
    }

    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.viewport_height = height as usize;
        let width = width as usize;
        if self.viewport_width != width {
            self.viewport_width = width;
            self.refresh_rows();
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        let previous_file = self.current_file_path().map(str::to_string);
        self.handle_mouse_inner(mouse);
        self.sync_tree_to_current_file(previous_file.as_deref());
    }

    // ホイール = カーソル移動 (スクロールはカーソル追従で追いつく)、左クリック = 行選択。
    // 入力・確認中は入力欄の位置がカーソル行に紐付いているため無視する
    fn handle_mouse_inner(&mut self, mouse: MouseEvent) {
        if self.input.is_some() || self.confirm.is_some() {
            return;
        }
        // g-g、Ctrl+w-h/l の 2 キーチョードはキーボード入力の連続を前提にしており、
        // マウス操作を挟んだら待機状態を持ち越さない
        self.pending_g = false;
        self.pending_window = false;
        if !matches!(mouse.kind, MouseEventKind::Moved) {
            self.status_message = None;
        }
        if self.show_help {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    self.help_scroll = self.help_scroll.saturating_add(3);
                }
                MouseEventKind::ScrollUp => {
                    self.help_scroll = self.help_scroll.saturating_sub(3);
                }
                _ => {}
            }
            return;
        }
        if self.show_agent_report {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    self.agent_report_scroll = self.agent_report_scroll.saturating_add(3);
                }
                MouseEventKind::ScrollUp => {
                    self.agent_report_scroll = self.agent_report_scroll.saturating_sub(3);
                }
                _ => {}
            }
            return;
        }
        if self.comment_inbox.visible {
            match mouse.kind {
                MouseEventKind::ScrollDown => self.move_comment_inbox_cursor(3),
                MouseEventKind::ScrollUp => self.move_comment_inbox_cursor(-3),
                _ => {}
            }
            return;
        }
        let in_sidebar = self.sidebar_visible && mouse.column < self.sidebar_width;
        if in_sidebar {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    self.focus = Pane::Tree;
                    self.file_tree.move_cursor(3);
                }
                MouseEventKind::ScrollUp => {
                    self.focus = Pane::Tree;
                    self.file_tree.move_cursor(-3);
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    self.tree_mouse_down(mouse.column, mouse.row)
                }
                _ => {}
            }
            return;
        }
        // 純粋なホバー (Moved) はフォーカスを奪わない。実際の操作があったときだけ Diff へ移す
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                self.focus = Pane::Diff;
                self.page_move(3);
            }
            MouseEventKind::ScrollUp => {
                self.focus = Pane::Diff;
                self.page_move(-3);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.focus = Pane::Diff;
                self.mouse_down(mouse.row);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                self.focus = Pane::Diff;
                self.mouse_drag(mouse.row);
            }
            _ => {}
        }
    }

    fn tree_mouse_down(&mut self, screen_column: u16, screen_row: u16) {
        // ボーダー付き sidebar はコンテンツの上下に 1 行ずつ枠がある
        if screen_column == 0
            || screen_column >= self.sidebar_width.saturating_sub(1)
            || screen_row == 0
            || screen_row as usize > self.tree_viewport_height
        {
            return;
        }
        let cursor = self.file_tree.scroll + screen_row as usize - 1;
        if cursor >= self.file_tree.visible_len() {
            return;
        }
        self.file_tree.set_cursor(cursor);
        self.focus = Pane::Tree;
        if let Some(file) = self.file_tree.selected_file() {
            self.open_tree_file(file);
        } else {
            self.file_tree.toggle_directory();
        }
    }

    fn mouse_down(&mut self, screen_row: u16) {
        let Some(target) = self.screen_to_row(screen_row) else {
            return;
        };
        // file header は行全体を viewed の専用操作にする。
        if matches!(self.rows.get(target), Some(Row::File(_))) {
            self.cursor = target;
            self.select_anchor = None;
            self.drag_origin = None;
            self.last_click = None;
            self.toggle_file_viewed();
            return;
        }
        // 選択範囲の内側へのクリックは選択を保持する。これがないと
        // ドラッグ選択 → ダブルクリックの 1 打目で選択が消えてしまう
        let inside_selection = self
            .selection_range()
            .is_some_and(|(start, end)| target >= start && target <= end);
        if !inside_selection {
            self.select_anchor = None;
            self.cursor = target;
            self.snap_to_selectable();
        }
        self.drag_origin = Some(self.cursor);

        // ダブルクリック (同一行を 400ms 以内) でコメント開始
        let now = Instant::now();
        let double = self.last_click.take().is_some_and(|(at, row)| {
            row == target && now.duration_since(at) < Duration::from_millis(400)
        });
        if double {
            self.open_comment_input();
        } else {
            self.last_click = Some((now, target));
        }
    }

    // ドラッグで範囲選択。押下位置が diff 行のときだけ選択になり、
    // それ以外はカーソル移動として振る舞う
    fn mouse_drag(&mut self, screen_row: u16) {
        let Some(target) = self.screen_to_row(screen_row) else {
            return;
        };
        if self.select_anchor.is_none()
            && let Some(origin) = self.drag_origin
            && matches!(self.rows.get(origin), Some(Row::Line(..)))
        {
            self.select_anchor = Some(origin);
        }
        self.cursor = target;
        self.snap_to_selectable();
    }

    // ビューとカーソルを同量動かし、カーソルの画面内相対位置を保つ
    // (vim / helix の Ctrl+d/u やホイールスクロールと同じ挙動)
    fn page_move(&mut self, delta: isize) {
        let max_scroll = self.rows.len().saturating_sub(self.viewport_height.max(1)) as isize;
        self.scroll = (self.scroll as isize + delta).clamp(0, max_scroll.max(0)) as usize;
        self.move_cursor(delta);
    }

    fn scroll_horizontal(&mut self, delta: isize) {
        let max = self
            .files
            .iter()
            .flat_map(|file| &file.hunks)
            .flat_map(|hunk| &hunk.lines)
            .map(|line| line.content.width())
            .max()
            .unwrap_or(0)
            .saturating_sub(1)
            .min(u16::MAX as usize) as u16;
        self.horizontal_scroll =
            (self.horizontal_scroll as isize + delta).clamp(0, max as isize) as u16;
    }

    // 画面上の行位置をバッファ上の行 index に変換する
    fn screen_to_row(&self, screen_row: u16) -> Option<usize> {
        let screen_row = screen_row as usize;
        // 最下行はステータスライン
        if screen_row >= self.viewport_height {
            return None;
        }
        let target = if self.last_sticky {
            if screen_row == 0 {
                // sticky ヘッダのクリックは実体のファイルヘッダ行へ
                let file = self.rows.get(self.scroll)?.file_index();
                return self
                    .rows
                    .iter()
                    .position(|row| matches!(row, Row::File(f) if *f == file));
            }
            self.scroll + screen_row - 1
        } else {
            self.scroll + screen_row
        };
        (target < self.rows.len()).then_some(target)
    }

    // fs watch の通知。.git / .miel / gitignore 対象は無関係な変更として無視する
    pub fn handle_fs_change(&mut self, paths: &[PathBuf]) {
        if self.fs_changed {
            return;
        }
        let relevant = paths.iter().any(|path| {
            let Ok(rel) = path.strip_prefix(&self.workdir) else {
                return false;
            };
            let first = rel.components().next().and_then(|c| c.as_os_str().to_str());
            match first {
                // commit や checkout は ref だけを動かし、比較の端を変える
                Some(".git") => {
                    let rest = rel.strip_prefix(".git").unwrap_or(rel);
                    rest == Path::new("HEAD")
                        || rest == Path::new("packed-refs")
                        || rest.starts_with("refs")
                }
                Some(".miel") => false,
                _ => !self.repo.is_path_ignored(rel).unwrap_or(false),
            }
        });
        if relevant {
            self.fs_changed = true;
        }
    }

    // 描画時に呼ばれる。既にキャッシュにあれば何もせず、無ければ bg worker に投げて
    // 未完了状態のまま return する。完了は poll_highlights で回収される。
    pub fn ensure_highlight(&mut self, file: usize) {
        if self.highlights.contains_key(&file) {
            return;
        }
        let Some(diff) = self.files.get(file) else {
            return;
        };
        let path = diff.path.clone();
        let old_path = diff.old_path.clone().unwrap_or_else(|| diff.path.clone());
        // old side は base の blob、new side は workdir か head の blob。追加/削除で片方欠けるのは想定内。
        let old_content = if matches!(
            diff.status,
            git::FileStatus::Added | git::FileStatus::Untracked
        ) {
            None
        } else {
            git::old_side_content(&self.repo, &self.resolved, &old_path)
        };
        let new_content = if matches!(diff.status, git::FileStatus::Deleted) {
            None
        } else {
            git::new_side_content(&self.repo, &self.resolved, &diff.path)
        };
        let diff = diff.clone();
        self.highlight_service
            .request(file, path, diff, old_content, new_content);
    }

    // main loop の tick で呼ぶ。完了ぶんを highlights に流し込む。
    // 返り値は「何か 1 つでも入った」フラグ (現状の event loop は毎 tick 描画するので
    // 使っていないが、将来 event-driven 描画へ移行するときの目印として返す)。
    pub fn poll_highlights(&mut self) -> bool {
        let results = self.highlight_service.drain_results();
        let mut changed = false;
        for result in results {
            let Some(current) = self.files.get(result.file_index) else {
                continue;
            };
            if current.path != result.path {
                continue;
            }
            self.highlights.insert(result.file_index, result.highlight);
            changed = true;
        }
        changed
    }

    fn toggle_select(&mut self) {
        if self.select_anchor.is_some() {
            self.select_anchor = None;
        } else if matches!(self.rows.get(self.cursor), Some(Row::Line(..))) {
            self.select_anchor = Some(self.cursor);
        }
    }

    // カーソル行が属するファイルの (index, 総数)
    pub fn file_position(&self) -> Option<(usize, usize)> {
        Some((
            self.rows.get(self.cursor)?.file_index() + 1,
            self.files.len(),
        ))
    }

    pub fn current_file_path(&self) -> Option<&str> {
        let file = self.rows.get(self.cursor)?.file_index();
        self.files.get(file).map(|file| file.path.as_str())
    }

    // diff カーソルが指すファイルが変わったときだけ tree の選択を追従させる。
    // 変わっていなければ、tree 側で独立に行った移動 (Ctrl+w h/l の往復など) を保持する
    fn sync_tree_to_current_file(&mut self, previous_file: Option<&str>) {
        if self.focus != Pane::Diff {
            return;
        }
        let Some(path) = self.current_file_path() else {
            return;
        };
        if previous_file == Some(path) {
            return;
        }
        let path = path.to_string();
        self.file_tree.focus_file_path(&path);
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.select_anchor?;
        Some((anchor.min(self.cursor), anchor.max(self.cursor)))
    }

    fn refresh_rows(&mut self) {
        // 編集中のコメントは行を隠し、入力欄だけを見せる
        let hidden = self.input.as_ref().and_then(|input| input.editing);
        let current = self.rows.get(self.cursor).copied();
        let content_width = comment_content_width(self.viewport_width);
        self.comment_lines = self
            .store
            .comments
            .iter()
            .map(|comment| wrap_text(&comment.body, content_width))
            .collect();
        self.rows = comment::build_rows(
            &self.files,
            &self.store.comments,
            hidden,
            &self.viewed_files,
            &self.comment_lines,
        );
        self.cursor = current
            .and_then(|current| self.rows.iter().position(|row| *row == current))
            .unwrap_or_else(|| self.cursor.min(self.rows.len().saturating_sub(1)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventKind;
    use crate::git::{self, DiffLine, FileStatus, Hunk, StageState};
    use crate::state::{Anchor, CommentStatus};
    use git2::Signature;

    fn line(origin: char, content: &str) -> DiffLine {
        DiffLine {
            origin,
            old_lineno: None,
            new_lineno: None,
            content: content.into(),
        }
    }

    fn numbered_line(origin: char, content: &str, number: u32) -> DiffLine {
        DiffLine {
            origin,
            old_lineno: (origin != '+').then_some(number),
            new_lineno: (origin != '-').then_some(number),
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

    fn uncommitted(repo: &Repository) -> Vec<FileDiff> {
        let resolved = git::resolve(repo, &git::DiffTarget::Uncommitted).unwrap();
        git::collect_diff(repo, &resolved).unwrap()
    }

    fn app_with(files: Vec<FileDiff>) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let runtime = Runtime::for_workdir(dir.path(), &dir.path().join("state-home")).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(
            false,
            repo,
            runtime,
            ReviewTarget::uncommitted(),
            files,
            store,
        );
        (dir, app)
    }

    // 現アクティブ session の round-NN/review.md path を組み立てるテスト用ヘルパ。
    fn round_review_path(app: &App, round: u32) -> PathBuf {
        let session_id = app.store.session_id().expect("session materialized");
        let scope = app.store.scope();
        app.runtime
            .round_dir(scope, session_id, round)
            .join("review.md")
    }

    fn commit_file(repo: &Repository, path: &str, message: &str) {
        let mut index = repo.index().unwrap();
        index.add_path(Path::new(path)).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = Signature::now("test", "test@example.com").unwrap();
        let parent = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
        let parents: Vec<_> = parent.iter().collect();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .unwrap();
    }

    fn committed_app() -> (tempfile::TempDir, tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("a"), "one\n").unwrap();
        commit_file(&repo, "a", "initial");
        std::fs::write(dir.path().join("a"), "two\n").unwrap();
        let files = uncommitted(&repo);
        let runtime = Runtime::for_workdir(dir.path(), state.path()).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(
            false,
            repo,
            runtime,
            ReviewTarget::uncommitted(),
            files,
            store,
        );
        (dir, state, app)
    }

    // "a" だけが変更されており、"b" は無変更 (reload で無関係な変更を混ぜるためのベース)
    fn committed_app_with_second_file() -> (tempfile::TempDir, tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("a"), "one\n").unwrap();
        commit_file(&repo, "a", "add a");
        std::fs::write(dir.path().join("b"), "one\n").unwrap();
        commit_file(&repo, "b", "add b");
        std::fs::write(dir.path().join("a"), "two\n").unwrap();
        let files = uncommitted(&repo);
        let runtime = Runtime::for_workdir(dir.path(), state.path()).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(
            false,
            repo,
            runtime,
            ReviewTarget::uncommitted(),
            files,
            store,
        );
        (dir, state, app)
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
    fn wrap_text_uses_terminal_width_and_preserves_newlines() {
        assert_eq!(wrap_text("abcdef", 4), vec!["abcd", "ef"]);
        assert_eq!(wrap_text("alpha beta", 6), vec!["alpha ", "beta"]);
        assert_eq!(wrap_text("あいう", 4), vec!["あい", "う"]);
        assert_eq!(wrap_text("ab\n\ncd\n", 4), vec!["ab", "", "cd", ""]);
    }

    #[test]
    fn resize_rebuilds_comment_rows_for_the_new_width() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "abcdefghij".into())
            .unwrap();
        app.refresh_rows();

        app.resize(8, 20);
        assert_eq!(app.comment_lines[0], vec!["abcd", "efgh", "ij"]);
        assert_eq!(
            app.rows
                .iter()
                .filter(|row| matches!(row, Row::CommentBody { .. }))
                .count(),
            3
        );

        app.resize(14, 20);
        assert_eq!(app.comment_lines[0], vec!["abcdefghij"]);
        assert_eq!(
            app.rows
                .iter()
                .filter(|row| matches!(row, Row::CommentBody { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn resize_keeps_cursor_on_the_same_diff_row() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "abcdefghij".into())
            .unwrap();
        app.refresh_rows();
        app.cursor = app
            .rows
            .iter()
            .position(|row| matches!(row, Row::Line(0, 1, 0)))
            .unwrap();

        app.resize(8, 20);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
        app.resize(14, 20);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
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
    fn sidebar_starts_hidden_and_ctrl_b_toggles_visibility_and_focus() {
        let (_dir, mut app) = app();
        assert!(!app.sidebar_visible);
        assert_eq!(app.focus, Pane::Diff);

        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert!(app.sidebar_visible);
        assert_eq!(app.focus, Pane::Tree);

        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert!(!app.sidebar_visible);
        assert_eq!(app.focus, Pane::Diff);
    }

    #[test]
    fn tree_cursor_does_not_move_diff_until_file_is_opened() {
        let (_dir, mut app) = app();
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert_eq!(app.current_file_path(), Some("a"));

        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.file_tree.selected().unwrap().path, "b");
        assert_eq!(app.current_file_path(), Some("a"));

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.focus, Pane::Diff);
        assert_eq!(app.current_file_path(), Some("b"));
    }

    #[test]
    fn tree_enter_opens_file_even_with_modifiers() {
        let (_dir, mut app) = app();
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert_eq!(app.focus, Pane::Tree);

        // kitty keyboard protocol 環境では Ctrl+Enter / Alt+Enter が確定キーになりうる。
        // メインの Enter アームに modifier ガードがない以上、tree 側も同じに合わせる
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL));
        assert_eq!(app.focus, Pane::Diff);
        assert_eq!(app.current_file_path(), Some("a"));
    }

    #[test]
    fn diff_files_follow_tree_directory_first_order() {
        let (_dir, app) = app_with(vec![
            file("README.md", Vec::new()),
            file("src/ui.rs", Vec::new()),
            file("docs/adr/0001.md", Vec::new()),
            file("docs/design.md", Vec::new()),
            file("Cargo.toml", Vec::new()),
            file("src/app.rs", Vec::new()),
        ]);

        let paths: Vec<&str> = app.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "docs/adr/0001.md",
                "docs/design.md",
                "src/app.rs",
                "src/ui.rs",
                "Cargo.toml",
                "README.md",
            ]
        );
    }

    #[test]
    fn ctrl_w_h_and_l_move_between_visible_panes() {
        let (_dir, mut app) = app();
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert_eq!(app.focus, Pane::Diff);
        assert!(app.sidebar_visible);

        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        assert_eq!(app.focus, Pane::Tree);
    }

    #[test]
    fn ctrl_w_h_keeps_tree_cursor_moved_while_tree_was_focused() {
        let (_dir, mut app) = app();
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert_eq!(app.file_tree.selected().unwrap().path, "a");

        // ファイルは開かず、tree 上だけカーソルを進める
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.file_tree.selected().unwrap().path, "b");

        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert_eq!(app.focus, Pane::Diff);

        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        assert_eq!(app.focus, Pane::Tree);
        assert_eq!(app.file_tree.selected().unwrap().path, "b");
    }

    #[test]
    fn file_can_be_marked_viewed_and_unviewed() {
        let (_dir, mut app) = app();
        let expanded_rows = app.rows.len();

        app.toggle_file_viewed();
        assert!(app.is_file_viewed(0));
        assert!(matches!(app.rows[app.cursor], Row::File(0)));
        assert!(app.rows.len() < expanded_rows);

        app.toggle_file_viewed();
        assert!(!app.is_file_viewed(0));
        assert_eq!(app.rows.len(), expanded_rows);
    }

    #[test]
    fn reload_keeps_unchanged_file_viewed_and_resets_changed_file() {
        let (dir, _state, mut app) = committed_app();
        app.toggle_file_viewed();
        app.reload();
        assert!(app.is_file_viewed(0));

        std::fs::write(dir.path().join("a"), "three\n").unwrap();
        app.reload();
        assert!(!app.is_file_viewed(0));
    }

    #[test]
    fn reload_of_unrelated_file_keeps_cursor_on_the_same_diff_line() {
        let (dir, _state, mut app) = committed_app_with_second_file();
        app.move_cursor(1);
        let before = app.rows[app.cursor];
        assert!(matches!(before, Row::Line(..)));

        std::fs::write(dir.path().join("b"), "two\n").unwrap();
        app.reload();

        assert_eq!(app.rows[app.cursor], before);
    }

    #[test]
    fn tab_does_not_change_the_diff() {
        let (_dir, _state, mut app) = committed_app_with_second_file();
        app.move_cursor(1);
        let before = app.rows[app.cursor];
        assert!(matches!(before, Row::Line(..)));

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));

        assert_eq!(app.rows[app.cursor], before);
    }

    #[test]
    fn viewed_file_is_restored_after_restart() {
        let (dir, state, mut app) = committed_app();
        app.toggle_file_viewed();
        assert!(app.is_file_viewed(0));
        drop(app);

        let repo = Repository::open(dir.path()).unwrap();
        let files = uncommitted(&repo);
        let runtime = Runtime::for_workdir(dir.path(), state.path()).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(
            false,
            repo,
            runtime,
            ReviewTarget::uncommitted(),
            files,
            store,
        );

        assert!(app.is_file_viewed(0));
        assert_eq!(app.rows.len(), 1);
    }

    #[test]
    fn a_toggles_current_file_between_staged_and_unstaged() {
        let (_dir, _state, mut app) = committed_app();

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert_eq!(app.files[0].stage, StageState::Staged);
        assert_eq!(app.status_message.as_deref(), Some("staged a"));

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert_eq!(app.files[0].stage, StageState::Unstaged);
        assert_eq!(app.status_message.as_deref(), Some("unstaged a"));
    }

    #[test]
    fn a_stages_remaining_changes_in_a_partially_staged_file() {
        let (dir, _state, mut app) = committed_app();
        let mut index = app.repo.index().unwrap();
        index.add_path(Path::new("a")).unwrap();
        index.write().unwrap();
        std::fs::write(dir.path().join("a"), "three\n").unwrap();
        app.reload();
        assert_eq!(app.files[0].stage, StageState::Partial);

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));

        assert_eq!(app.files[0].stage, StageState::Staged);
        assert!(
            app.files[0].hunks[0]
                .lines
                .iter()
                .any(|line| line.origin == '+' && line.content == "three")
        );
    }

    #[test]
    fn uppercase_z_marks_only_fully_staged_files_viewed() {
        let (dir, _state, mut app) = committed_app_with_second_file();

        // a は partial。
        let mut index = app.repo.index().unwrap();
        index.add_path(Path::new("a")).unwrap();
        index.write().unwrap();
        std::fs::write(dir.path().join("a"), "three\n").unwrap();

        // b は fully staged、c は unstaged。
        std::fs::write(dir.path().join("b"), "two\n").unwrap();
        let mut index = app.repo.index().unwrap();
        index.add_path(Path::new("b")).unwrap();
        index.write().unwrap();
        std::fs::write(dir.path().join("c"), "new\n").unwrap();
        app.reload();

        app.handle_key(KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::SHIFT));

        assert!(!app.store.viewed_files().contains_key("a"));
        assert!(app.store.viewed_files().contains_key("b"));
        assert!(!app.store.viewed_files().contains_key("c"));
        assert_eq!(
            app.status_message.as_deref(),
            Some("marked 1 staged file(s) viewed")
        );
    }

    #[test]
    fn horizontal_navigation_scrolls_one_column() {
        let (_dir, mut app) = app_with(vec![file("a", vec![hunk(vec![line('+', "long")])])]);
        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.horizontal_scroll, 2);

        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.horizontal_scroll, 0);
    }

    #[test]
    fn help_captures_navigation_until_closed() {
        let (_dir, mut app) = app();
        let cursor = app.cursor;

        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.show_help);
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.help_scroll, 1);
        assert_eq!(app.cursor, cursor);

        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(!app.should_quit);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.show_help);
        assert_eq!(app.help_scroll, 0);
    }

    #[test]
    fn transient_message_clears_on_next_key_or_mouse_operation() {
        let (_dir, mut app) = app();
        app.status_message = Some("notice".into());
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert!(app.status_message.is_none());

        app.status_message = Some("notice".into());
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert!(app.status_message.is_none());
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
                    line: None,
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
                    line: None,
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
        let (path, snippet, line) = app
            .snippet_for_range(app.selection_range().unwrap().0, app.cursor)
            .unwrap();
        assert_eq!(path, "a");
        assert_eq!(snippet, vec![" x0".to_string(), "+x1".to_string()]);
        assert_eq!(line, None);
    }

    #[test]
    fn comment_anchor_keeps_last_selected_line_as_placement_hint() {
        let (_dir, mut app) = app_with(vec![file(
            "a",
            vec![hunk(vec![
                numbered_line(' ', "before", 9),
                numbered_line('+', "target", 10),
            ])],
        )]);
        app.move_cursor(2);
        app.open_comment_input();

        assert!(matches!(
            app.input.as_ref().map(|input| &input.target_anchor),
            Some(Anchor::Lines { line: Some(10), .. })
        ));
    }

    #[test]
    fn outdated_comment_is_placed_near_its_original_line() {
        let (_dir, mut app) = app_with(vec![file(
            "a",
            vec![hunk(vec![
                numbered_line(' ', "before", 9),
                numbered_line('+', "rewritten", 10),
                numbered_line(' ', "after", 11),
            ])],
        )]);
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+gone".into()],
                    line: Some(10),
                },
                "stale".into(),
            )
            .unwrap();
        app.refresh_rows();

        let pos = app
            .rows
            .iter()
            .position(|row| row.is_comment_header())
            .unwrap();
        assert!(matches!(app.rows[pos - 1], Row::Line(0, 0, 1)));
        assert!(matches!(
            app.rows[pos],
            Row::CommentHeader { matched: false, .. }
        ));
    }

    #[test]
    fn outdated_comment_falls_back_when_original_hunk_disappears() {
        let (_dir, mut app) = app_with(vec![file(
            "a",
            vec![hunk(vec![numbered_line('+', "distant", 100)])],
        )]);
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+gone".into()],
                    line: Some(10),
                },
                "stale".into(),
            )
            .unwrap();
        app.refresh_rows();

        let pos = app
            .rows
            .iter()
            .position(|row| row.is_comment_header())
            .unwrap();
        assert!(matches!(app.rows[pos - 1], Row::File(0)));
    }

    #[test]
    fn review_entries_use_the_same_nearby_placement_order() {
        let (_dir, mut app) = app_with(vec![file(
            "a",
            vec![hunk(vec![
                numbered_line('+', "first rewritten", 10),
                numbered_line('+', "exact", 20),
            ])],
        )]);
        app.store
            .add("a".into(), Anchor::File, "file".into())
            .unwrap();
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+gone".into()],
                    line: Some(10),
                },
                "nearby".into(),
            )
            .unwrap();
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+exact".into()],
                    line: Some(20),
                },
                "matched".into(),
            )
            .unwrap();
        let round = app.store.begin_round().unwrap();

        let entries = app.build_review_entries(round);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.body.as_str())
                .collect::<Vec<_>>(),
            vec!["file", "nearby", "matched"]
        );
        assert_eq!(entries[1].lines, None);
        assert_eq!(entries[2].lines, Some((20, 20)));
    }

    #[test]
    fn enter_saves_comment() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        assert!(app.input.is_none());
        assert_eq!(app.store.comments[0].body, "h");
        assert!(app.store.is_materialized());
    }

    #[test]
    fn shift_and_alt_enter_do_not_change_input() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));

        assert_eq!(app.input.as_ref().unwrap().buffer, "hi");
    }

    #[test]
    fn ctrl_enter_inserts_newline_with_enhanced_keyboard() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));

        assert_eq!(app.input.as_ref().unwrap().buffer, "h\ni");
    }

    #[test]
    fn ctrl_j_inserts_newline_without_enhanced_keyboard() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));

        assert_eq!(app.input.as_ref().unwrap().buffer, "h\ni");
    }

    #[test]
    fn ctrl_h_deletes_the_previous_character() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        app.handle_key(KeyEvent::new(KeyCode::Char('あ'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('い'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL));

        assert_eq!(app.input.as_ref().unwrap().buffer, "あ");
    }

    #[test]
    fn comment_input_edits_at_cursor_without_breaking_utf8() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        for character in ['a', 'あ', 'c'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
        }

        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('い'), KeyModifiers::NONE));

        let input = app.input.as_ref().unwrap();
        assert_eq!(input.buffer, "aいc");
        assert_eq!(input.cursor, "aい".len());

        app.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(app.input.as_ref().unwrap().buffer, "ac");
    }

    #[test]
    fn comment_input_moves_between_logical_lines() {
        let mut input = InputState::new("a".into(), Anchor::File, "abc\nあい\nxy".into(), None);
        input.move_up();
        assert_eq!(input.cursor, "abc\nあい".len());
        input.move_up();
        assert_eq!(input.cursor, 2);
        input.move_down();
        assert_eq!(input.cursor, "abc\nあい".len());
        input.move_end();
        assert_eq!(input.cursor, "abc\nあい".len());
    }

    #[test]
    fn comment_editor_result_replaces_input_and_moves_cursor_to_end() {
        let (_dir, mut app) = app();
        app.move_cursor(1);
        app.open_comment_input();
        app.apply_comment_editor("外部\neditor".into());

        let input = app.input.as_ref().unwrap();
        assert_eq!(input.buffer, "外部\neditor");
        assert_eq!(input.cursor, input.buffer.len());
    }

    #[test]
    fn enter_starts_a_new_comment_on_a_diff_line() {
        let (_dir, mut app) = app();
        app.move_cursor(1);

        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        let input = app.input.as_ref().unwrap();
        assert_eq!(input.target_path, "a");
        assert!(matches!(&input.target_anchor, Anchor::Lines { .. }));
        assert!(input.editing.is_none());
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
                    line: None,
                },
                "fix this".into(),
            )
            .unwrap();
        app.submit();

        assert_eq!(app.store.comments[0].status, CommentStatus::Open);
        assert_eq!(app.store.comments[0].round, Some(1));
        let round1 = round_review_path(&app, 1);
        let text = std::fs::read_to_string(&round1).unwrap();
        assert!(text.contains("# Review (round 1)"));
        assert!(text.contains("## a"));
        assert!(text.contains("```diff\n+x1\n```"));
        assert!(text.contains("> fix this"));

        // 2 巡目: open が持ち越しとして含まれる。round-01 は残ったまま。
        app.store
            .add("a".into(), Anchor::File, "second".into())
            .unwrap();
        app.submit();
        let round2 = round_review_path(&app, 2);
        let text = std::fs::read_to_string(&round2).unwrap();
        assert!(text.contains("# Review (round 2)"));
        assert!(text.contains("carried over from round 1"));
        assert!(text.contains("> second"));
        assert!(round1.exists());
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
        // materialize はしていても、submit 未達で round dir は存在しない。
        assert!(app.store.round() == 0);
    }

    #[test]
    fn open_comment_becomes_outdated_when_snippet_disappears() {
        let (_dir, mut app) = app();
        app.store
            .add(
                "a".into(),
                Anchor::Lines {
                    snippet: vec!["+x1".into()],
                    line: None,
                },
                "note".into(),
            )
            .unwrap();
        app.submit();
        assert_eq!(app.store.comments[0].status, CommentStatus::Open);

        // 対象行が消えた diff に入れ替える → outdated へ
        app.set_all_files(vec![file("a", vec![hunk(vec![line('+', "rewritten")])])]);
        assert_eq!(app.store.comments[0].status, CommentStatus::Outdated);

        // outdated も次の submit に含まれる
        app.submit();
        let round = app.store.round();
        let text = std::fs::read_to_string(round_review_path(&app, round)).unwrap();
        assert!(text.contains("outdated (target lines not found in current diff)"));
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
        let text = std::fs::read_to_string(round_review_path(&app, 1)).unwrap();
        assert!(text.contains("> keep"));
        assert!(!text.contains("> done"));
    }

    #[test]
    fn done_marker_notifies_until_reload_then_is_cleared() {
        let (_dir, mut app) = app();
        std::fs::create_dir_all(app.runtime.done_path().parent().unwrap()).unwrap();
        std::fs::write(app.runtime.done_path(), "1").unwrap();
        app.poll_agent_done();
        assert!(app.fs_changed);
        assert!(app.agent_done);
        assert_eq!(app.agent_report.as_ref().unwrap().generation, 1);
        app.status_message = Some("notice".into());
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert!(app.status_message.is_none());
        assert!(app.agent_done);

        app.reload();
        assert!(app.runtime.read_completion().unwrap().is_none());
        assert!(!app.fs_changed);
        assert!(!app.agent_done);
        assert_eq!(app.agent_report.as_ref().unwrap().generation, 1);
    }

    #[test]
    fn m_opens_and_closes_latest_agent_report() {
        let (_dir, mut app) = app();
        std::fs::create_dir_all(app.runtime.done_path().parent().unwrap()).unwrap();
        std::fs::write(app.runtime.done_path(), "1").unwrap();
        app.poll_agent_done();

        app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(app.show_agent_report);
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.agent_report_scroll, 1);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.show_agent_report);
        assert_eq!(app.agent_report_scroll, 0);
    }

    #[test]
    fn approve_does_not_change_head_or_index() {
        let (dir, mut app) = app();
        std::fs::write(dir.path().join("a"), "content\n").unwrap();
        app.cursor = 0;
        let head = git::head_id(&app.repo);
        let index_len = app.repo.index().unwrap().len();

        app.approve();
        assert_eq!(git::head_id(&app.repo), head);
        assert_eq!(app.repo.index().unwrap().len(), index_len);
        assert_eq!(
            app.status_message.as_deref(),
            Some("approved current changes")
        );
        // approve は真の終端。store は unmaterialized に戻り、次の add で
        // 新 session が始まる。
        assert!(!app.store.is_materialized());
        let (event, body) = app.runtime.read_event().unwrap();
        assert_eq!(event.kind, EventKind::Approved);
        assert!(body.contains("miel-event: approved"));
    }

    #[test]
    fn approve_with_unresolved_comments_asks_first() {
        let (dir, mut app) = app();
        std::fs::write(dir.path().join("a"), "content\n").unwrap();
        app.store
            .add("a".into(), Anchor::File, "note".into())
            .unwrap();

        app.approve();
        assert!(matches!(app.confirm, Some(Confirm::ApproveWithComments)));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.confirm.is_none());
        assert_eq!(
            app.status_message.as_deref(),
            Some("approved current changes")
        );
    }

    #[test]
    fn approve_without_uncommitted_changes_is_rejected() {
        let (_dir, mut app) = app_with(Vec::new());
        app.approve();
        assert_eq!(
            app.status_message.as_deref(),
            Some("no uncommitted changes to approve")
        );
    }

    #[test]
    fn head_change_before_approve_detaches_session_and_fires_cancelled_event() {
        let (_dir, _state, mut app) = committed_app();
        app.store
            .add("a".into(), Anchor::File, "review this".into())
            .unwrap();
        let session_dir = app.store.session_dir().unwrap();
        app.submit();
        commit_file(&app.repo, "a", "external commit");

        app.reload();

        // Store は fresh HEAD で auto-resume 候補が無いので空
        assert!(app.store.comments.is_empty());
        // 旧 session dir は残り続け、round-01/review.md も残る
        assert!(session_dir.join("state.json").exists());
        assert!(session_dir.join("round-01").join("review.md").exists());
        // approved.md は付かない (detached は Approve と別)
        assert!(!session_dir.join("approved.md").exists());
        let (event, body) = app.runtime.read_event().unwrap();
        assert_eq!(event.kind, EventKind::Cancelled);
        assert!(body.contains("これは Approve ではない"));
    }

    // 初回 commit を base にし、その先の commit と未コミット変更を range でレビューする
    fn range_app() -> (tempfile::TempDir, tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("a"), "one\n").unwrap();
        commit_file(&repo, "a", "initial");
        let base = git::head_id(&repo).unwrap();
        std::fs::write(dir.path().join("a"), "two\n").unwrap();
        commit_file(&repo, "a", "agent commit");
        let target = ReviewTarget::parse(&base).unwrap();
        let files = git::collect_diff(&repo, &git::resolve(&repo, &target.diff).unwrap()).unwrap();
        let runtime = Runtime::for_workdir(dir.path(), state.path()).unwrap();
        let store = Store::load(&runtime, target.session_scope(&repo).as_deref()).unwrap();
        let app = App::new(false, repo, runtime, target, files, store);
        (dir, state, app)
    }

    #[test]
    fn range_review_keeps_session_across_agent_commits() {
        let (dir, _state, mut app) = range_app();
        assert_eq!(app.files.len(), 1);
        assert_eq!(app.files[0].stage, StageState::Committed);
        app.store
            .add("a".into(), Anchor::File, "review this".into())
            .unwrap();
        let session_dir = app.store.session_dir().unwrap();
        assert!(
            session_dir
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("range-")
        );
        app.submit();
        let (_, body) = app.runtime.read_event().unwrap();
        assert!(body.contains("You may commit while addressing this review"));

        std::fs::write(dir.path().join("a"), "three\n").unwrap();
        commit_file(&app.repo, "a", "agent fix");
        app.reload();

        // HEAD が動いても cancel せず、同じ session に新しい commit が反映される
        assert_eq!(app.runtime.read_event().unwrap().0.kind, EventKind::Review);
        assert_eq!(app.store.session_dir(), Some(session_dir));
        assert_eq!(app.store.comments.len(), 1);
        assert!(
            app.files[0].hunks[0]
                .lines
                .iter()
                .any(|line| line.origin == '+' && line.content == "three")
        );
    }

    #[test]
    fn range_approve_records_target_and_both_ends() {
        let (_dir, _state, mut app) = range_app();
        app.approve();
        assert_eq!(
            app.status_message.as_deref(),
            Some("approved current changes")
        );
        let session = std::fs::read_dir(app.runtime.sessions_dir())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let approved = std::fs::read_to_string(session.join("approved.md")).unwrap();
        let label = app.target.label.clone().unwrap();
        assert!(approved.contains(&format!("target: {label}\n")));
        assert!(approved.contains(&format!("base: {label}\n")));
        let head = git::head_id(&app.repo).unwrap();
        assert!(approved.contains(&format!("head: {head}\n")));
    }

    #[test]
    fn stage_toggle_skips_files_without_uncommitted_changes() {
        let (_dir, _state, mut app) = range_app();
        let index_len = app.repo.index().unwrap().len();
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert_eq!(
            app.status_message.as_deref(),
            Some("a has no uncommitted changes")
        );
        assert_eq!(app.repo.index().unwrap().len(), index_len);
    }

    #[test]
    fn ref_updates_under_git_dir_count_as_changes() {
        let (_dir, _state, mut app) = range_app();
        let git_dir = app.workdir().join(".git");
        app.handle_fs_change(&[git_dir.join("index"), git_dir.join("logs/HEAD")]);
        assert!(!app.fs_changed);
        app.handle_fs_change(&[git_dir.join("refs/heads/main")]);
        assert!(app.fs_changed);
        app.fs_changed = false;
        app.handle_fs_change(&[git_dir.join("HEAD")]);
        assert!(app.fs_changed);
    }

    #[test]
    fn head_change_after_approve_does_not_fire_cancelled_event() {
        let (_dir, _state, mut app) = committed_app();
        app.store
            .add("a".into(), Anchor::File, "review this".into())
            .unwrap();
        let approved_session_dir = app.store.session_dir().unwrap();
        app.submit();
        app.approve();
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        // approve は真の終端 — store は unmaterialized、approved.md は付いている
        assert!(!app.store.is_materialized());
        assert!(approved_session_dir.join("approved.md").exists());
        let approve_generation = app.runtime.read_event().unwrap().0.generation;

        commit_file(&app.repo, "a", "approved commit");
        app.reload();

        // HEAD 変更で cancelled は発火しない (store は既に空)
        assert!(app.store.comments.is_empty());
        assert_eq!(
            app.runtime.read_event().unwrap().0.generation,
            approve_generation
        );
        assert!(approved_session_dir.join("approved.md").exists());
    }

    #[test]
    fn file_comment_moves_cursor_to_file_header() {
        let (_dir, mut app) = app();
        // ファイル 0 の diff 行にカーソルを置いてから C 相当を実行
        app.move_cursor(2);
        assert!(matches!(app.rows[app.cursor], Row::Line(0, ..)));

        app.open_file_comment_input();
        assert!(matches!(app.rows[app.cursor], Row::File(0)));
        let input = app.input.as_ref().unwrap();
        assert_eq!(input.target_anchor, Anchor::File);
        assert_eq!(input.target_path, "a");
    }

    #[test]
    fn mouse_scroll_and_click_move_cursor() {
        let (_dir, mut app) = app();
        app.viewport_height = 20;
        let mouse = |kind| MouseEvent {
            kind,
            column: 0,
            row: 2,
            modifiers: KeyModifiers::NONE,
        };

        app.handle_mouse(mouse(MouseEventKind::ScrollDown));
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
        app.handle_mouse(mouse(MouseEventKind::ScrollUp));
        assert!(matches!(app.rows[app.cursor], Row::File(0)));

        // 画面 2 行目 (@@ 行) のクリックは近くの selectable 行へスナップ
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left)));
        assert!(app.rows[app.cursor].is_selectable());

        // 入力中は無視される
        app.open_file_comment_input();
        let before = app.cursor;
        app.handle_mouse(mouse(MouseEventKind::ScrollDown));
        assert_eq!(app.cursor, before);
    }

    #[test]
    fn mouse_hover_over_diff_does_not_steal_tree_focus() {
        let (_dir, mut app) = app();
        app.viewport_height = 20;
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert_eq!(app.focus, Pane::Tree);
        app.sidebar_width = 32;

        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 40,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.focus, Pane::Tree);

        // クリックなど実際の操作は引き続き Diff へフォーカスを移す
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 40,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.focus, Pane::Diff);
    }

    #[test]
    fn mouse_event_between_g_g_breaks_the_chord() {
        let (_dir, mut app) = app();
        app.viewport_height = 20;
        app.move_cursor(2);
        let cursor_before = app.cursor;
        assert_ne!(cursor_before, 0);

        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 0,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));

        // マウスイベントを挟んだので gg は完成せず、先頭へジャンプしない
        assert_eq!(app.cursor, cursor_before);
    }

    #[test]
    fn clicking_anywhere_on_file_header_toggles_viewed() {
        let (_dir, mut app) = app();
        app.viewport_height = 20;
        let click = |app: &mut App, column, row| {
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            });
        };

        click(&mut app, 1, 0);
        assert!(app.is_file_viewed(0));
        assert!(app.input.is_none());

        click(&mut app, 40, 0);
        assert!(!app.is_file_viewed(0));

        // file name より右側の余白も header の当たり判定に含む。
        click(&mut app, 5, 0);
        assert!(app.is_file_viewed(0));
        click(&mut app, 90, 0);
        assert!(!app.is_file_viewed(0));

        // 画面上端へ固定された sticky header でも同じ操作ができる。
        app.scroll = 1;
        app.last_sticky = true;
        click(&mut app, 70, 0);
        assert!(app.is_file_viewed(0));
    }

    #[test]
    fn arrow_keys_alias_jk() {
        let (_dir, mut app) = app();
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 0, 0)));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL));
        assert!(matches!(app.rows[app.cursor], Row::File(1)));
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert!(matches!(app.rows[app.cursor], Row::Line(0, 1, 0)));
    }

    #[test]
    fn double_click_opens_comment_input() {
        let (_dir, mut app) = app();
        app.viewport_height = 20;
        let click = |app: &mut App| {
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row: 2,
                modifiers: KeyModifiers::NONE,
            })
        };
        click(&mut app);
        assert!(app.input.is_none());
        click(&mut app);
        let input = app.input.as_ref().unwrap();
        assert!(matches!(input.target_anchor, Anchor::Lines { .. }));
    }

    #[test]
    fn drag_selects_line_range() {
        let (_dir, mut app) = app();
        app.viewport_height = 20;
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        assert!(app.select_anchor.is_none());
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 0,
            row: 3,
            modifiers: KeyModifiers::NONE,
        });
        let (start, end) = app.selection_range().unwrap();
        assert!(matches!(app.rows[start], Row::Line(0, 0, 0)));
        assert!(matches!(app.rows[end], Row::Line(0, 0, 1)));

        // 選択範囲内をダブルクリック → 選択を保持したまま範囲コメントが開く
        let click = |app: &mut App, row: u16| {
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row,
                modifiers: KeyModifiers::NONE,
            })
        };
        click(&mut app, 2);
        assert!(app.selection_range().is_some(), "1 打目で選択が消えない");
        click(&mut app, 2);
        let input = app.input.as_ref().unwrap();
        match &input.target_anchor {
            Anchor::Lines { snippet, .. } => assert_eq!(snippet.len(), 2),
            other => panic!("unexpected anchor: {other:?}"),
        }
    }

    #[test]
    fn page_move_keeps_relative_cursor_position() {
        let lines = (0..100).map(|i| line(' ', &format!("l{i}"))).collect();
        let (_dir, mut app) = app_with(vec![file("a", vec![hunk(lines)])]);
        app.viewport_height = 20;
        app.move_cursor(10);
        let rel = app.cursor - app.scroll;

        app.page_move(10);
        assert_eq!(app.scroll, 10);
        assert_eq!(app.cursor - app.scroll, rel);

        // 先頭側はクランプされ、カーソルは動ける分だけ動く
        app.page_move(-100);
        assert_eq!(app.scroll, 0);
        assert!(matches!(app.rows[app.cursor], Row::File(0)));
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

    #[test]
    fn comment_inbox_orders_diff_comments_before_detached_comments() {
        let (_dir, mut app) = app();
        app.store
            .add("z-gone".into(), Anchor::File, "missing".into())
            .unwrap();
        app.store
            .add("a".into(), Anchor::File, "attached".into())
            .unwrap();
        app.store
            .add("c-gone".into(), Anchor::File, "also missing".into())
            .unwrap();
        app.refresh_rows();

        assert_eq!(app.inbox_comment_ids(), vec![2, 3, 1]);
        assert!(!app.inbox_comment_is_detached(2));
        assert!(app.inbox_comment_is_detached(1));
    }

    #[test]
    fn comment_inbox_jumps_to_attached_comment_and_keeps_detached_selected() {
        let (_dir, mut app) = app();
        app.store
            .add("a".into(), Anchor::File, "attached".into())
            .unwrap();
        app.store
            .add("gone".into(), Anchor::File, "missing".into())
            .unwrap();
        app.refresh_rows();

        app.handle_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
        assert!(app.comment_inbox.visible);
        assert_eq!(app.comment_inbox.cursor_id, Some(1));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.comment_inbox.visible);
        assert!(matches!(app.rows[app.cursor], Row::CommentHeader { .. }));

        app.handle_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.comment_inbox.cursor_id, Some(2));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.comment_inbox.visible);
        assert_eq!(
            app.status_message.as_deref(),
            Some("comment target is not in the current diff")
        );
    }

    #[test]
    fn comment_inbox_edits_resolves_and_deletes_detached_comments() {
        let (_dir, mut app) = app();
        app.store
            .add("gone-a".into(), Anchor::File, "first".into())
            .unwrap();
        app.store
            .add("gone-b".into(), Anchor::File, "second".into())
            .unwrap();
        app.open_comment_inbox();

        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.input.as_ref().unwrap().editing, Some(1));
        app.handle_key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.store.comments[0].body, "first!");

        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.store.comments[0].status, CommentStatus::Resolved);
        assert_eq!(app.comment_inbox.cursor_id, Some(2));

        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert_eq!(app.store.comments.len(), 1);
        assert_eq!(app.comment_inbox.cursor_id, None);
    }
}
