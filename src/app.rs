use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use git2::Repository;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::comment_inbox::CommentInbox;
use crate::event::{EventKind, EventMetadata, render_approved, render_cancelled};
use crate::file_tree::{FileTree, compare_paths};
use crate::git::{self, FileDiff, StageState};
use crate::highlight::{FileHighlight, HighlightService};
use crate::review::{self, Entry};
use crate::runtime::{CompletionReport, Runtime};
use crate::state::{Anchor, Comment, CommentStatus, Store};
use crate::util::{atomic_write, now_iso8601_utc};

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

pub struct InputState {
    pub target_path: String,
    pub target_anchor: Anchor,
    pub buffer: String,
    // UTF-8 byte offset。常にchar境界を指す。
    pub cursor: usize,
    pub editing: Option<u64>,
}

impl InputState {
    fn new(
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

    fn move_end(&mut self) {
        self.cursor = self.buffer[self.cursor..]
            .find('\n')
            .map_or(self.buffer.len(), |index| self.cursor + index);
    }

    fn move_up(&mut self) {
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

    fn move_down(&mut self) {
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
        files: Vec<FileDiff>,
        store: Store,
    ) -> Self {
        let workdir = repo.workdir().map(PathBuf::from).unwrap_or_default();
        let mut app = Self {
            repo,
            workdir,
            runtime,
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

    // 現 HEAD が Store の head_at_load と同じなら何もしない。
    // 違っていたら現 session を detach (cancelled event を発火して session dir はそのまま残す)、
    // 新 HEAD に紐付いた session が存在すれば auto-resume する。
    fn sync_session(&mut self) {
        let head = git::head_id(&self.repo);
        if self.store.head_hash() == head.as_deref() && self.store.is_materialized() {
            return;
        }
        // HEAD が (少なくとも Store 視点では) 変わったので detach する
        let detached_message = if self.store.has_active_data() {
            let session_id = self.store.detach();
            if let Some(session_id) = session_id {
                let result = (|| -> anyhow::Result<()> {
                    let generation = self.runtime.next_generation()?;
                    let body = render_cancelled(generation, &session_id, head.as_deref());
                    let metadata = EventMetadata::new(
                        generation,
                        EventKind::Cancelled,
                        &body,
                        Some(session_id),
                        None,
                    );
                    self.runtime.publish_event(&metadata, &body)?;
                    Ok(())
                })();
                if let Err(err) = result {
                    self.status_message = Some(format!("HEAD change publish failed: {err}"));
                    return;
                }
                Some("HEAD changed — previous session detached")
            } else {
                None
            }
        } else {
            None
        };
        // 新 HEAD で auto-resume を試す
        match Store::load(&self.runtime, head.as_deref()) {
            Ok(store) => {
                self.store = store;
                if let Some(msg) = detached_message {
                    self.status_message = Some(msg.into());
                }
            }
            Err(err) => self.status_message = Some(format!("session reload failed: {err}")),
        }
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

    fn open_comment_inbox(&mut self) {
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

    fn ensure_comment_inbox_cursor(&mut self) {
        let ids = self.inbox_comment_ids();
        self.comment_inbox.ensure_cursor(&ids);
    }

    fn move_comment_inbox_cursor(&mut self, delta: isize) {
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

    fn handle_comment_inbox_key(&mut self, key: KeyEvent) {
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
            if matches!(first, Some(".git") | Some(".miel")) {
                return false;
            }
            !self.repo.is_path_ignored(rel).unwrap_or(false)
        });
        if relevant {
            self.fs_changed = true;
        }
    }

    // e: カーソル位置を $VISUAL / $EDITOR で開く (実行は main のイベントループ側)
    fn open_in_editor(&mut self) {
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
            path: self.workdir.join(&file.path),
            line,
        });
    }

    fn open_comment_in_editor(&mut self) {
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
        // old side は HEAD blob、new side は workdir。追加/削除で片方欠けるのは想定内。
        let old_content = if matches!(
            diff.status,
            crate::git::FileStatus::Added | crate::git::FileStatus::Untracked
        ) {
            None
        } else {
            git::head_blob_content(&self.repo, &old_path)
        };
        let new_content = if matches!(diff.status, crate::git::FileStatus::Deleted) {
            None
        } else {
            git::workdir_content(&self.repo, &diff.path)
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

    fn open_file_comment_input(&mut self) {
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
    fn snippet_for_range(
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

    fn toggle_file_viewed(&mut self) {
        let Some(row) = self.rows.get(self.cursor) else {
            return;
        };
        let file = row.file_index();
        let path = self.files[file].path.clone();
        let result = if self.store.viewed_files().contains_key(&path) {
            self.store.clear_viewed(&path)
        } else {
            let Some(all_file) = self.all_files.iter().find(|file| file.path == path) else {
                self.status_message =
                    Some("viewed state failed: file not found in all changes".into());
                return;
            };
            let hash = match git::diff_hash(&self.repo, std::slice::from_ref(all_file)) {
                Ok(hash) => hash,
                Err(err) => {
                    self.status_message = Some(format!("viewed state failed: {err}"));
                    return;
                }
            };
            self.store.set_viewed(path, hash)
        };
        if let Err(err) = result {
            self.status_message = Some(format!("state save failed: {err}"));
            return;
        }
        self.viewed_files = self.store.viewed_files().clone();
        self.select_anchor = None;
        self.refresh_rows();
        if let Some(header) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::File(f) if *f == file))
        {
            self.cursor = header;
        }
    }

    fn toggle_current_file_staged(&mut self) {
        let Some(file) = self.rows.get(self.cursor).map(Row::file_index) else {
            return;
        };
        self.toggle_file_staged(file);
    }

    fn toggle_file_staged(&mut self, file: usize) {
        let Some(diff) = self.files.get(file) else {
            return;
        };
        let path = diff.path.clone();
        let was_staged = diff.stage == StageState::Staged;
        let result = if was_staged {
            git::unstage_file(&self.repo, diff)
        } else {
            git::stage_file(&self.repo, diff)
        };
        match result {
            Ok(()) => {
                self.reload();
                if self.status_message.is_none() {
                    self.status_message = Some(if was_staged {
                        format!("unstaged {path}")
                    } else {
                        format!("staged {path}")
                    });
                }
            }
            Err(err) => self.status_message = Some(format!("stage toggle failed: {err}")),
        }
    }

    fn mark_staged_files_viewed(&mut self) {
        let viewed: anyhow::Result<Vec<(String, String)>> = self
            .all_files
            .iter()
            .filter(|file| file.stage == StageState::Staged)
            .filter(|file| !self.viewed_files.contains_key(&file.path))
            .map(|file| {
                Ok((
                    file.path.clone(),
                    git::diff_hash(&self.repo, std::slice::from_ref(file))?,
                ))
            })
            .collect();
        let viewed = match viewed {
            Ok(viewed) => viewed,
            Err(err) => {
                self.status_message = Some(format!("viewed state failed: {err}"));
                return;
            }
        };
        if viewed.is_empty() {
            self.status_message = Some("no unviewed staged files".into());
            return;
        }
        let count = viewed.len();
        if let Err(err) = self.store.set_viewed_many(viewed) {
            self.status_message = Some(format!("state save failed: {err}"));
            return;
        }
        self.viewed_files = self.store.viewed_files().clone();
        self.select_anchor = None;
        self.refresh_rows();
        self.status_message = Some(format!("marked {count} staged file(s) viewed"));
    }

    pub fn is_file_viewed(&self, file: usize) -> bool {
        self.files
            .get(file)
            .is_some_and(|file| self.viewed_files.contains_key(&file.path))
    }

    fn any_unresolved_comments(&self) -> bool {
        self.store
            .comments
            .iter()
            .any(|c| c.status != CommentStatus::Resolved)
    }

    // A: 現在の未コミット差分を Approve し、レビューループを完了する。
    fn approve(&mut self) {
        if self.all_files.is_empty() {
            self.status_message = Some("no uncommitted changes to approve".into());
        } else if self.any_unresolved_comments() {
            self.confirm = Some(Confirm::ApproveWithComments);
        } else {
            self.do_approve();
        }
    }

    fn handle_confirm_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') => match self.confirm.take() {
                Some(Confirm::ApproveWithComments) => self.do_approve(),
                None => {}
            },
            KeyCode::Char('n') | KeyCode::Esc => self.confirm = None,
            _ => {}
        }
    }

    fn do_approve(&mut self) {
        let result = (|| -> anyhow::Result<()> {
            let diff_hash = git::diff_hash(&self.repo, &self.all_files)?;
            let generation = self.runtime.next_generation()?;
            // submit を挟まず approve するケース (指摘なしで「良し」) を含むため、
            // session dir が無ければ強制的に materialize する。
            self.store.ensure_materialized()?;
            let session_dir = self
                .store
                .session_dir()
                .expect("session materialized above");
            let session_id = self.store.session_id().map(str::to_string);
            let head = self.store.head_hash().map(str::to_string);
            let body = render_approved(generation, session_id.as_deref());
            // approved.md は event body の echo + audit 用 frontmatter augment
            let approved_body =
                render_approved_marker(&body, head.as_deref(), &diff_hash, now_iso8601_utc());
            atomic_write(&session_dir.join("approved.md"), approved_body.as_bytes())?;
            let metadata = EventMetadata::new(
                generation,
                EventKind::Approved,
                &body,
                session_id.clone(),
                None,
            );
            self.runtime.publish_event(&metadata, &body)?;
            self.store.approve()?;
            Ok(())
        })();
        match result {
            Ok(()) => self.status_message = Some("approved current changes".into()),
            Err(err) => self.status_message = Some(format!("approve failed: {err}")),
        }
    }

    pub fn reload(&mut self) {
        match git::collect_diff(&self.repo) {
            Ok(files) => {
                self.status_message = None;
                self.fs_changed = false;
                self.agent_done = false;
                self.show_agent_report = false;
                self.sync_session();
                self.set_all_files(files);
                let _ = self.runtime.clear_done();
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

    pub fn current_file_path(&self) -> Option<&str> {
        let file = self.rows.get(self.cursor)?.file_index();
        self.files.get(file).map(|file| file.path.as_str())
    }

    pub fn unresolved_comment_count(&self, path: &str) -> usize {
        self.store
            .comments
            .iter()
            .filter(|comment| comment.path == path && comment.status != CommentStatus::Resolved)
            .count()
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

    fn set_all_files(&mut self, files: Vec<FileDiff>) {
        let display_files = files.clone();
        self.all_files = files;
        let current_hashes: anyhow::Result<HashMap<String, String>> = self
            .all_files
            .iter()
            .map(|file| {
                Ok((
                    file.path.clone(),
                    git::diff_hash(&self.repo, std::slice::from_ref(file))?,
                ))
            })
            .collect();
        if let Err(err) =
            current_hashes.and_then(|hashes| self.store.sync_viewed(&hashes).map(|_| ()))
        {
            self.status_message = Some(format!("state save failed: {err}"));
        }
        self.viewed_files = self.store.viewed_files().clone();
        self.mark_outdated_comments();
        self.set_display_files(display_files);
        self.ensure_comment_inbox_cursor();
    }

    fn set_display_files(&mut self, mut files: Vec<FileDiff>) {
        let current_path = self.current_file_path().map(str::to_string);
        let current_row = self.rows.get(self.cursor).copied();
        let tree_selection = self
            .file_tree
            .selected()
            .map(|node| (node.path.clone(), std::mem::discriminant(&node.kind)));
        files.sort_by(|left, right| compare_paths(&left.path, &right.path));
        self.files = files;
        self.scroll_horizontal(0);
        self.highlights.clear();
        // in-flight のリクエストは古い FileDiff / 古い index を参照している。
        // ここで generation を上げると drain_results 側で自動的に捨てられる。
        self.highlight_service.bump_generation();
        self.refresh_rows();
        if let Some(path) = current_path.as_deref()
            && let Some(file) = self.files.iter().position(|file| file.path == path)
        {
            // 対象ファイルの diff 内容が変わっていなければ同じ行へ戻す。
            // hunk/line がずれて一致しなくなっていたらファイルヘッダへフォールバックする
            let position = current_row
                .map(|row| row.with_file_index(file))
                .and_then(|row| self.rows.iter().position(|r| *r == row))
                .or_else(|| {
                    self.rows
                        .iter()
                        .position(|row| matches!(row, Row::File(index) if *index == file))
                });
            if let Some(position) = position {
                self.cursor = position;
            }
        }
        self.file_tree.rebuild(
            self.files
                .iter()
                .enumerate()
                .map(|(index, file)| (file.path.clone(), index)),
        );
        // 同じ leaf path を持つファイルとディレクトリを混同しないよう、kind も含めて
        // 保持判定する。File の file_index は rebuild で変動するため discriminant で比較する
        let tree_selection_retained = tree_selection.is_some_and(|(path, kind)| {
            self.file_tree
                .selected()
                .is_some_and(|node| node.path == path && std::mem::discriminant(&node.kind) == kind)
        });
        if (self.focus == Pane::Diff || !tree_selection_retained)
            && let Some(path) = self.current_file_path().map(str::to_string)
        {
            self.file_tree.focus_file_path(&path);
        }
    }

    // open コメントのうち、対象行 (またはファイル) が diff から消えたものを outdated にする。
    // 一方通行とし、スニペットが再び現れても自動では open に戻さない。
    fn mark_outdated_comments(&mut self) {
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
        let generation = match self.runtime.next_generation() {
            Ok(generation) => generation,
            Err(err) => {
                self.status_message = Some(format!("state save failed: {err}"));
                return;
            }
        };
        let session_id = self
            .store
            .session_id()
            .expect("begin_round materializes a session")
            .to_string();
        let head = self.store.head_hash().map(str::to_string);
        let result = (|| -> anyhow::Result<()> {
            let body = review::render_review(generation, &session_id, round, &entries);
            // session dir / round-NN/review.md へ echo。TUI が single writer
            // なので atomic write のみで tear-detection は不要。
            let round_dir = self.runtime.round_dir(head.as_deref(), &session_id, round);
            std::fs::create_dir_all(&round_dir)?;
            atomic_write(&round_dir.join("review.md"), body.as_bytes())?;
            let metadata = EventMetadata::new(
                generation,
                EventKind::Review,
                &body,
                Some(session_id),
                Some(round),
            );
            self.runtime.publish_event(&metadata, &body)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.status_message = Some(format!(
                    "submitted review (round {round}, {} comments)",
                    entries.len()
                ));
            }
            Err(err) => self.status_message = Some(format!("submit failed: {err}")),
        }
        self.refresh_rows();
    }

    pub fn poll_agent_done(&mut self) {
        match self.runtime.read_completion() {
            Ok(Some(report)) => {
                // agent が指した round の done.md へ echo。session/round が
                // 不明 (旧 agent など) または現 session と一致しない場合は skip。
                self.echo_done_marker(&report);
                self.fs_changed = true;
                self.agent_done = true;
                self.agent_report = Some(report);
            }
            Ok(None) => {}
            Err(err) => {
                self.status_message = Some(format!("agent report read failed: {err}"));
            }
        }
    }

    fn echo_done_marker(&mut self, report: &CompletionReport) {
        let Some(round) = report.round else {
            return;
        };
        let Some(session_id) = self.store.session_id().map(str::to_string) else {
            return;
        };
        if report.session_id.as_deref() != Some(session_id.as_str()) {
            return;
        }
        let head = self.store.head_hash().map(str::to_string);
        let round_dir = self.runtime.round_dir(head.as_deref(), &session_id, round);
        let body = render_done_marker(report, &now_iso8601_utc());
        let result = std::fs::create_dir_all(&round_dir)
            .map_err(anyhow::Error::from)
            .and_then(|()| atomic_write(&round_dir.join("done.md"), body.as_bytes()));
        if let Err(err) = result {
            self.status_message = Some(format!("done.md write failed: {err}"));
        }
    }

    // レビューファイルの並び: diff のファイル順 → ファイル内はファイル単位・
    // 未マッチ・マッチ位置順。diff に無いファイルのコメントは末尾
    fn build_review_entries(&self, round: u32) -> Vec<Entry> {
        let submittable =
            |c: &&Comment| matches!(c.status, CommentStatus::Open | CommentStatus::Outdated);
        let to_entry = |c: &Comment, lines: Option<(u32, u32)>| Entry {
            id: c.id,
            path: c.path.clone(),
            lines,
            snippet: match &c.anchor {
                Anchor::Lines { snippet, .. } => Some(snippet.clone()),
                Anchor::File => None,
            },
            body: c.body.clone(),
            carried_from: c.round.filter(|&r| r != round),
            outdated: c.status == CommentStatus::Outdated,
        };

        let mut entries = Vec::new();
        for file in &self.all_files {
            let mut after_header = Vec::new();
            let mut positioned: Vec<((usize, usize), Entry)> = Vec::new();
            for c in self
                .store
                .comments
                .iter()
                .filter(submittable)
                .filter(|c| c.path == file.path)
            {
                match anchor_placement(file, &c.anchor) {
                    AnchorPlacement::Header => after_header.push(to_entry(c, None)),
                    AnchorPlacement::Nearby { hunk, line } => {
                        positioned.push(((hunk, line), to_entry(c, None)));
                    }
                    AnchorPlacement::Matched { hunk, start, end } => {
                        let lineno = |l: usize| {
                            let line = &file.hunks[hunk].lines[l];
                            line.new_lineno.or(line.old_lineno).unwrap_or_default()
                        };
                        positioned.push((
                            (hunk, start),
                            to_entry(c, Some((lineno(start), lineno(end)))),
                        ));
                    }
                }
            }
            entries.extend(after_header);
            positioned.sort_by_key(|(pos, _)| *pos);
            entries.extend(positioned.into_iter().map(|(_, e)| e));
        }

        // diff に無いファイルのコメント (outdated) は末尾にまとめる
        for c in self.store.comments.iter().filter(submittable) {
            if !self.all_files.iter().any(|f| f.path == c.path) {
                entries.push(to_entry(c, None));
            }
        }
        entries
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
        self.rows = build_rows(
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

fn build_rows(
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
enum AnchorPlacement {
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

fn anchor_placement(file: &FileDiff, anchor: &Anchor) -> AnchorPlacement {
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

// approve event 本文の echo に、audit 用の frontmatter を augment する。
// event 側の本文 (---miel-event: approved... ここが本体--- 見出し + 本文) の
// 先頭 frontmatter を差し替えて head_hash / approved_at / approved_diff_hash を刻む。
fn render_approved_marker(
    approved_body: &str,
    head: Option<&str>,
    approved_diff_hash: &str,
    approved_at: String,
) -> String {
    // event body: "---\n<frontmatter>\n---\n\n# Approved\n..."
    // frontmatter 本文を parse せず、単純に区切り "---\n" ... "\n---\n" の中身
    // を書き換える。event 側で確実にこの形式で吐かれる前提。
    let mut out = String::from("---\n");
    if let Some(rest) = approved_body.strip_prefix("---\n")
        && let Some((frontmatter, tail)) = rest.split_once("\n---\n")
    {
        out.push_str(frontmatter);
        out.push('\n');
        if let Some(head) = head {
            out.push_str(&format!("head: {head}\n"));
        }
        out.push_str(&format!("approved_at: {approved_at}\n"));
        out.push_str(&format!("approved_diff_hash: {approved_diff_hash}\n"));
        out.push_str("---\n");
        out.push_str(tail);
        return out;
    }
    // 想定外の形式は event body をそのまま返す (frontmatter augment 諦め)
    approved_body.to_string()
}

fn render_done_marker(report: &CompletionReport, done_at: &str) -> String {
    let mut out = String::from("---\nmiel-event: done\n");
    if let Some(session_id) = &report.session_id {
        out.push_str(&format!("session: {session_id}\n"));
    }
    out.push_str(&format!("generation: {}\n", report.generation));
    if let Some(round) = report.round {
        out.push_str(&format!("round: {round}\n"));
    }
    out.push_str(&format!("done_at: {done_at}\n"));
    out.push_str("---\n\n# Done\n\n");
    if let Some(message) = &report.message {
        out.push_str(message);
        if !message.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{DiffLine, FileStatus, Hunk, StageState};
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

    fn app_with(files: Vec<FileDiff>) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let runtime = Runtime::for_workdir(dir.path(), &dir.path().join("state-home")).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(false, repo, runtime, files, store);
        (dir, app)
    }

    // 現アクティブ session の round-NN/review.md path を組み立てるテスト用ヘルパ。
    fn round_review_path(app: &App, round: u32) -> PathBuf {
        let session_id = app.store.session_id().expect("session materialized");
        let head = app.store.head_hash();
        app.runtime
            .round_dir(head, session_id, round)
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
        let files = git::collect_diff(&repo).unwrap();
        let runtime = Runtime::for_workdir(dir.path(), state.path()).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(false, repo, runtime, files, store);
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
        let files = git::collect_diff(&repo).unwrap();
        let runtime = Runtime::for_workdir(dir.path(), state.path()).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(false, repo, runtime, files, store);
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
        let files = git::collect_diff(&repo).unwrap();
        let runtime = Runtime::for_workdir(dir.path(), state.path()).unwrap();
        let store = Store::load(&runtime, None).unwrap();
        let app = App::new(false, repo, runtime, files, store);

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
