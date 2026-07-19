use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::app::{App, Confirm, Row};
use crate::git::{FileDiff, FileStatus, StageState};
use crate::highlight;
use crate::state::{Comment, CommentStatus};

const ADD_BG: Color = Color::Rgb(0, 45, 0);
const ADD_EMPH_BG: Color = Color::Rgb(0, 95, 0);
const DEL_BG: Color = Color::Rgb(70, 0, 0);
const DEL_EMPH_BG: Color = Color::Rgb(135, 0, 10);
const FILE_HEADER_BG: Color = Color::Rgb(40, 46, 58);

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

    if app.show_help {
        draw_help(frame);
    }
}

// カーソルの上下に保つ余白行数 (vim / helix の scrolloff 相当)
const SCROLL_OFF: usize = 5;

fn draw_diff(frame: &mut Frame, app: &mut App, area: Rect) {
    let height = area.height as usize;
    app.viewport_height = height;
    let off = SCROLL_OFF.min(height.saturating_sub(1) / 2);
    if app.cursor < app.scroll + off {
        app.scroll = app.cursor.saturating_sub(off);
    }
    if app.cursor + off >= app.scroll + height {
        app.scroll = app.cursor + off + 1 - height;
    }
    // バッファ末尾を超えてスクロールしない (画面を埋められる範囲に収める)
    app.scroll = app.scroll.min(app.rows.len().saturating_sub(height));

    // 現在ファイルのヘッダが画面外に出ていたら最上行に固定表示する
    let sticky = !matches!(app.rows[app.scroll], Row::File(_));
    if sticky && app.cursor >= app.scroll + height - 1 {
        app.scroll += 1;
    }
    app.last_sticky = sticky;
    let content_height = height - usize::from(sticky);

    // 可視範囲のファイルだけ遅延ハイライトする(巨大 diff の起動を軽く保つ)
    let visible_end = (app.scroll + content_height).min(app.rows.len());
    let visible_files: Vec<usize> = app.rows[app.scroll..visible_end]
        .iter()
        .map(Row::file_index)
        .collect();
    for file in visible_files {
        app.ensure_highlight(file);
    }

    let selection = app.selection_range();
    let mut lines: Vec<Line> = Vec::with_capacity(height);
    if sticky {
        let file = app.rows[app.scroll].file_index();
        lines.push(file_header(&app.files[file], area.width));
    }
    let rows_snapshot: Vec<(usize, Row)> = app
        .rows
        .iter()
        .enumerate()
        .skip(app.scroll)
        .take(content_height)
        .map(|(idx, row)| (idx, *row))
        .collect();
    lines.extend(rows_snapshot.into_iter().map(|(idx, row)| {
        let selected = selection.is_some_and(|(start, end)| idx >= start && idx <= end)
            && matches!(row, Row::Line(..));
        // 選択中はシンタックス背景をやめて選択色を優先する
        let mut line = render_row(app, &row, selected, area.width);
        // カーソル・選択のハイライトも全幅で塗る
        if selected || idx == app.cursor {
            line = pad_line(line, area.width);
        }
        if selected {
            line = line.on_dark_gray();
        }
        if idx == app.cursor {
            line = line.reversed();
        }
        line
    }));

    // コメント入力欄はカーソル行の直下にインライン展開する。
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

fn pad_line(mut line: Line<'static>, width: u16) -> Line<'static> {
    let used = line.width();
    if used < width as usize {
        line.push_span(Span::from(" ".repeat(width as usize - used)));
    }
    line
}

fn render_row(app: &App, row: &Row, plain: bool, width: u16) -> Line<'static> {
    match *row {
        Row::File(f) => file_header(&app.files[f], width),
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
        Row::Line(f, h, l) => diff_line(app, f, h, l, plain, width),
    }
}

fn diff_line(app: &App, f: usize, h: usize, l: usize, plain: bool, width: u16) -> Line<'static> {
    let line = &app.files[f].hunks[h].lines[l];
    let lineno = |n: Option<u32>| match n {
        Some(n) => format!("{n:>4}"),
        None => "    ".into(),
    };
    let gutter = format!("{} {} ", lineno(line.old_lineno), lineno(line.new_lineno));
    let highlight = (!plain).then(|| app.highlights.get(&f)).flatten();
    // 背景色は行番号ガターから行末まで全幅で塗る
    let (base_bg, emph_bg) = match line.origin {
        '+' if highlight.is_some() => (Some(ADD_BG), Some(ADD_EMPH_BG)),
        '-' if highlight.is_some() => (Some(DEL_BG), Some(DEL_EMPH_BG)),
        _ => (None, None),
    };
    let with_bg = |span: Span<'static>| match base_bg {
        Some(bg) => span.bg(bg),
        None => span,
    };
    let origin = match line.origin {
        '+' => "+".green(),
        '-' => "-".red(),
        _ => " ".into(),
    };

    let mut spans = vec![with_bg(gutter.dim()), with_bg(origin)];
    let fill_bg = base_bg;
    match highlight {
        Some(file_highlight) => {
            let emph = file_highlight.emphasis[h].get(&l).copied();
            let plain_spans;
            let styled = match &file_highlight.lines {
                Some(lines) => &lines[h][l],
                None => {
                    plain_spans = vec![(Color::Reset, line.content.clone())];
                    &plain_spans
                }
            };
            spans.extend(highlight::decorate(styled, emph, base_bg, emph_bg));
        }
        None => spans.push(match line.origin {
            '+' => line.content.clone().green(),
            '-' => line.content.clone().red(),
            _ => Span::from(line.content.clone()),
        }),
    }

    let mut rendered = Line::from(spans);
    // 追加/削除の背景色は行末まで全幅で塗る
    if let Some(bg) = fill_bg {
        let used = rendered.width();
        if used < width as usize {
            rendered.push_span(Span::styled(
                " ".repeat(width as usize - used),
                Style::default().bg(bg),
            ));
        }
    }
    rendered
}

fn file_header(file: &FileDiff, width: u16) -> Line<'static> {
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
    let mut spans = vec![Span::from(format!(" {label} ")).bold(), styled_path.bold()];
    if file.is_binary {
        spans.push(" (binary)".dim());
    }
    match file.stage {
        StageState::Staged => spans.push("  ✓ staged".green().bold()),
        StageState::Partial => spans.push("  ± partially staged".yellow()),
        StageState::Unstaged => {}
    }
    // 全幅のバーとして描く (ファイルの区切りを視覚的に立てる)
    pad_line(Line::from(spans), width).style(Style::default().bg(FILE_HEADER_BG))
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
            Confirm::ApproveWithComments => " unresolved comments remain — approve anyway? (y/n) ",
        };
        Line::from(prompt.yellow())
    } else if let Some(message) = &app.status_message {
        Line::from(format!(" {message} ").yellow())
    } else if app.fs_changed && app.input.is_none() {
        Line::from(" changes detected — press r to reload ".yellow())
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
    if app.store.approved_diff_hash().is_some() {
        right.push("approved ".green().bold());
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
        Line::from("j / k / ↓ / ↑  next / prev line"),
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
        Line::from("A              approve current changes"),
        Line::from("e              open in $EDITOR"),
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
