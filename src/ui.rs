use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::app::{App, Confirm, Row};
use crate::git::{FileDiff, FileStatus, StageState};
use crate::state::{Comment, CommentStatus};

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [main_area, status_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());

    if app.rows.is_empty() {
        frame.render_widget(
            Paragraph::new("no uncommitted changes").centered().dim(),
            main_area,
        );
    } else {
        draw_diff(frame, app, main_area);
    }
    draw_status_line(frame, app, status_area);

    if let Some(buffer) = &app.commit_input {
        draw_commit_input(frame, buffer);
    }
    if app.show_help {
        draw_help(frame);
    }
}

fn draw_commit_input(frame: &mut Frame, buffer: &str) {
    let body: Vec<&str> = buffer.split('\n').collect();
    let width: u16 = 64;
    let height = body.len() as u16 + 3;
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);

    let mut lines: Vec<Line> = body
        .iter()
        .map(|text| Line::from(text.to_string()))
        .collect();
    lines.push(Line::from("Enter commit · Shift+Enter newline · Esc cancel").dim());
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" commit message ")),
        area,
    );

    // IME のプリエディットが入力位置に出るよう端末カーソルを置く
    let last_width = Line::from(body[body.len() - 1]).width() as u16;
    frame.set_cursor_position((
        area.x + 1 + last_width.min(width.saturating_sub(2)),
        area.y + 1 + body.len() as u16 - 1,
    ));
}

fn draw_diff(frame: &mut Frame, app: &mut App, area: Rect) {
    let height = area.height as usize;
    app.viewport_height = height;
    if app.cursor < app.scroll {
        app.scroll = app.cursor;
    }
    if app.cursor >= app.scroll + height {
        app.scroll = app.cursor + 1 - height;
    }

    // 現在ファイルのヘッダが画面外に出ていたら最上行に固定表示する
    let sticky = !matches!(app.rows[app.scroll], Row::File(_));
    if sticky && app.cursor >= app.scroll + height - 1 {
        app.scroll += 1;
    }
    let content_height = height - usize::from(sticky);

    let selection = app.selection_range();
    let mut lines: Vec<Line> = Vec::with_capacity(height);
    if sticky {
        let file = app.rows[app.scroll].file_index();
        lines.push(file_header(&app.files[file]));
    }
    lines.extend(
        app.rows
            .iter()
            .enumerate()
            .skip(app.scroll)
            .take(content_height)
            .map(|(idx, row)| {
                let mut line = render_row(app, row);
                let selected = selection.is_some_and(|(start, end)| idx >= start && idx <= end)
                    && matches!(row, Row::Line(..));
                if selected {
                    line = line.on_dark_gray();
                }
                if idx == app.cursor {
                    line = line.reversed();
                }
                line
            }),
    );

    // コメント入力欄はカーソル行の直下にインライン展開する (design doc 決定 12)
    if let Some(input) = &app.input {
        let at = (app.cursor - app.scroll + usize::from(sticky) + 1).min(lines.len());
        let body: Vec<&str> = input.buffer.split('\n').collect();
        let mut input_lines: Vec<Line> = Vec::with_capacity(body.len() + 2);
        // 編集時は既存のコメントヘッダ行が残っているので、新規のときだけ擬似ヘッダを出す
        let header = usize::from(input.editing.is_none());
        if header == 1 {
            input_lines.push(Line::from(vec![
                "  ● ".cyan(),
                "comment (new)".cyan().bold(),
            ]));
        }
        input_lines.extend(
            body.iter()
                .map(|text| Line::from(vec!["  ┃ ".cyan(), Span::from(text.to_string())])),
        );
        input_lines.push(Line::from(
            "    Enter save · Shift+Enter newline · Esc cancel".dim(),
        ));

        // 端末カーソルを入力末尾に置く。IME のプリエディットはカーソル位置に
        // 描かれるため、これがないと変換中の文字列が画面外に出る
        let cursor_row = at + header + body.len() - 1;
        if cursor_row < area.height as usize {
            let cursor_col = 4 + Line::from(body[body.len() - 1]).width();
            frame.set_cursor_position((
                area.x + (cursor_col as u16).min(area.width.saturating_sub(1)),
                area.y + cursor_row as u16,
            ));
        }

        lines.splice(at..at, input_lines);
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_row(app: &App, row: &Row) -> Line<'static> {
    match *row {
        Row::File(f) => file_header(&app.files[f]),
        Row::Hunk(f, h) => Line::from(app.files[f].hunks[h].header.clone().cyan().dim()),
        Row::CommentHeader {
            comment, matched, ..
        } => comment_header(&app.store.comments[comment], matched),
        Row::CommentBody { comment, line, .. } => {
            let body = app.store.comments[comment]
                .body
                .lines()
                .nth(line)
                .unwrap_or_default()
                .to_string();
            Line::from(vec!["  ┃ ".blue(), Span::from(body)])
        }
        Row::Line(f, h, l) => {
            let line = &app.files[f].hunks[h].lines[l];
            let lineno = |n: Option<u32>| match n {
                Some(n) => format!("{n:>4}"),
                None => "    ".into(),
            };
            let gutter = format!("{} {} ", lineno(line.old_lineno), lineno(line.new_lineno));
            let body = format!("{}{}", line.origin, line.content);
            let spans = match line.origin {
                '+' => vec![gutter.dim(), body.green()],
                '-' => vec![gutter.dim(), body.red()],
                _ => vec![gutter.dim(), Span::from(body)],
            };
            Line::from(spans)
        }
    }
}

fn file_header(file: &FileDiff) -> Line<'static> {
    let (label, styled_path) = match file.status {
        FileStatus::Added => ("A", file.path.clone().green()),
        FileStatus::Untracked => ("A", format!("{} (untracked)", file.path).green()),
        FileStatus::Deleted => ("D", file.path.clone().red()),
        FileStatus::Renamed => (
            "R",
            format!(
                "{} → {}",
                file.old_path.as_deref().unwrap_or_default(),
                file.path
            )
            .magenta(),
        ),
        FileStatus::Modified => ("M", file.path.clone().yellow()),
    };
    let mut spans = vec![Span::from(format!("{label} ")).bold(), styled_path.bold()];
    if file.is_binary {
        spans.push(" (binary)".dim());
    }
    match file.stage {
        StageState::Staged => spans.push("  ✓ staged".green().bold()),
        StageState::Partial => spans.push("  ± partially staged".yellow()),
        StageState::Unstaged => {}
    }
    Line::from(spans)
}

fn comment_header(comment: &Comment, matched: bool) -> Line<'static> {
    let status = match comment.status {
        CommentStatus::Draft => "draft",
        CommentStatus::Open => "open",
        CommentStatus::Outdated => "outdated",
        CommentStatus::Resolved => "resolved",
    };
    let label = match comment.round {
        Some(round) => format!("comment ({status} · round {round})"),
        None => format!("comment ({status})"),
    };
    let mut spans = vec!["  ● ".blue(), label.blue().bold()];
    if !matched {
        spans.push(" · original line not found".yellow().dim());
    }
    if comment.status == CommentStatus::Resolved {
        return Line::from(spans).dim();
    }
    Line::from(spans)
}

fn draw_status_line(frame: &mut Frame, app: &App, area: Rect) {
    let left = if let Some(confirm) = &app.confirm {
        let prompt = match confirm {
            Confirm::StageWithComments { .. } => {
                " file has unresolved comments — stage anyway? (y/n) "
            }
            Confirm::CommitWithComments => " unresolved comments remain — commit anyway? (y/n) ",
        };
        Line::from(prompt.yellow())
    } else if app.commit_input.is_some() {
        Line::from(" Enter commit · Shift+Enter newline · Esc cancel ").dim()
    } else if let Some(message) = &app.status_message {
        Line::from(format!(" {message} ").yellow())
    } else if app.input.is_some() {
        Line::from(" Enter save · Shift+Enter newline · Esc cancel ").dim()
    } else if app.select_anchor.is_some() {
        Line::from(" j/k extend · c comment · Esc cancel ").dim()
    } else if app.on_comment_header() {
        Line::from(" Enter edit · x resolve · d delete · Alt+j/k comments ").dim()
    } else {
        Line::from(" q quit · ? help · a stage · v select · c comment · S submit · r reload ").dim()
    };

    let mut right: Vec<Span> = Vec::new();
    if let Some((current, total)) = app.file_position() {
        right.push(format!("file {current}/{total} ").dim());
    }
    right.push(if app.kitty_protocol {
        "kitty ok".green()
    } else {
        "kitty unsupported".red()
    });
    if let Some(key) = &app.last_key {
        right.push(" key: ".dim());
        right.push(key.clone().bold());
    }
    right.push(" ".into());

    frame.render_widget(Paragraph::new(left), area);
    frame.render_widget(Paragraph::new(Line::from(right)).right_aligned(), area);
}

fn draw_help(frame: &mut Frame) {
    let lines = vec![
        Line::from("j / k          next / prev line"),
        Line::from("J / K          next / prev hunk"),
        Line::from("Ctrl+j / k     next / prev file"),
        Line::from("gg / G         top / bottom"),
        Line::from("Ctrl+d / u     half page down / up"),
        Line::from("Space          page down"),
        Line::from("a              stage / unstage file"),
        Line::from("v              start line selection"),
        Line::from("c              comment (on a comment: edit)"),
        Line::from("Enter          edit comment (on a comment)"),
        Line::from("C              file-level comment"),
        Line::from("x              resolve / unresolve comment"),
        Line::from("d              delete comment"),
        Line::from("Alt+j / k      next / prev comment"),
        Line::from("S              submit review"),
        Line::from("A              commit staged (Approve)"),
        Line::from("r              reload"),
        Line::from("q              quit"),
        Line::from("? / Esc        toggle / close help"),
    ];
    let width = 44;
    let height = lines.len() as u16 + 2;
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" help ")),
        area,
    );
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [area] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(area);
    let [area] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    area
}
