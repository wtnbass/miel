use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{
    App, COMMENT_PREFIX_WIDTH, Confirm, InputState, Pane, Row, comment_content_width, wrap_text,
};
use crate::file_tree::{Node, NodeKind};
use crate::git::{FileDiff, FileStatus, StageState};
use crate::highlight;
use crate::state::{Anchor, Comment, CommentStatus};
use crate::theme;

const SIDEBAR_WIDTH: u16 = 32;

// file_header と tree_line で同じ status 表示にするための単一の対応表
fn status_label_color(status: FileStatus, stage: StageState) -> (&'static str, Color) {
    let label = match status {
        FileStatus::Added => "A",
        FileStatus::Modified => "M",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
        FileStatus::Untracked => "?",
    };
    let color = match stage {
        StageState::Unstaged => theme::deleted(),
        StageState::Partial => theme::modified(),
        StageState::Staged => theme::added(),
        StageState::Committed => theme::accent(),
    };
    (label, color)
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [main_area, status_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());
    if app.comment_inbox.visible {
        app.sidebar_width = 0;
        app.resize(main_area.width, main_area.height);
        draw_comment_inbox(frame, app, main_area);
    } else {
        let (sidebar_area, diff_area) = if app.sidebar_visible {
            let width = SIDEBAR_WIDTH.min(main_area.width.saturating_sub(1));
            let [sidebar, diff] =
                Layout::horizontal([Constraint::Length(width), Constraint::Fill(1)])
                    .areas(main_area);
            app.sidebar_width = width;
            (Some(sidebar), diff)
        } else {
            app.sidebar_width = 0;
            (None, main_area)
        };
        app.resize(diff_area.width, diff_area.height);

        if app.rows.is_empty() {
            frame.render_widget(
                Paragraph::new("no uncommitted changes").centered().dim(),
                diff_area,
            );
        } else {
            draw_diff(frame, app, diff_area);
        }
        if let Some(area) = sidebar_area {
            draw_sidebar(frame, app, area);
        }
    }
    draw_status_line(frame, app, status_area);

    if app.comment_inbox.visible && app.input.is_some() {
        draw_inbox_input(frame, app);
    }
    if app.show_help {
        draw_help(frame, app);
    }
    if app.show_agent_report {
        draw_agent_report(frame, app);
    }
}

fn draw_comment_inbox(frame: &mut Frame, app: &mut App, area: Rect) {
    let ids = app.inbox_comment_ids();
    let block = Block::bordered().title(format!(" Comments · {} active ", ids.len()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if ids.is_empty() {
        frame.render_widget(Paragraph::new("no active comments").centered().dim(), inner);
        app.comment_inbox.scroll = 0;
        return;
    }

    let content_width = inner.width.saturating_sub(6) as usize;
    let mut rows: Vec<(Line<'static>, Option<u64>)> = Vec::new();
    let mut previous_path: Option<String> = None;
    let mut detached_section = false;
    for id in ids {
        let Some(comment) = app.inbox_comment(id) else {
            continue;
        };
        let detached = app.inbox_comment_is_detached(id);
        if detached && !detached_section {
            if !rows.is_empty() {
                rows.push((Line::default(), None));
            }
            rows.push((
                Line::from("Files no longer in diff")
                    .fg(theme::modified())
                    .bold(),
                None,
            ));
            previous_path = None;
            detached_section = true;
        }
        if previous_path.as_deref() != Some(comment.path.as_str()) {
            if previous_path.is_some() {
                rows.push((Line::default(), None));
            }
            rows.push((Line::from(comment.path.clone()).bold(), None));
            previous_path = Some(comment.path.clone());
        }

        let status = match comment.status {
            CommentStatus::Draft => "draft",
            CommentStatus::Open => "open",
            CommentStatus::Outdated => "outdated",
            CommentStatus::Resolved => "resolved",
        };
        let mut label = format!("  #{}  {status}", comment.id);
        if let Some(round) = comment.round {
            label.push_str(&format!(" · round {round}"));
        }
        if let Anchor::Lines {
            line: Some(line), ..
        } = &comment.anchor
        {
            label.push_str(&format!(" · line {line}"));
        }
        if detached {
            label.push_str(" · target not in diff");
        }
        let mut header = Line::from(label).fg(theme::accent()).bold();
        if app.comment_inbox.cursor_id == Some(id) {
            header = paint_line_background(header, inner.width, theme::cursor_bg());
        }
        rows.push((header, Some(id)));

        if let Anchor::Lines { snippet, .. } = &comment.anchor {
            for snippet_line in snippet {
                rows.push((
                    Line::from(vec![
                        "    ┊ ".fg(theme::modified()).dim(),
                        snippet_line.clone().dim(),
                    ]),
                    None,
                ));
            }
        }
        rows.extend(
            wrap_text(&comment.body, content_width)
                .into_iter()
                .map(|body| {
                    (
                        Line::from(vec!["    ┃ ".fg(theme::accent()), Span::from(body)]),
                        None,
                    )
                }),
        );
    }

    let selected_line = rows
        .iter()
        .position(|(_, id)| *id == app.comment_inbox.cursor_id)
        .unwrap_or_default();
    let height = inner.height.max(1) as usize;
    if selected_line < app.comment_inbox.scroll {
        app.comment_inbox.scroll = selected_line;
    } else if selected_line >= app.comment_inbox.scroll + height {
        app.comment_inbox.scroll = selected_line + 1 - height;
    }
    let max_scroll = rows.len().saturating_sub(height);
    app.comment_inbox.scroll = app.comment_inbox.scroll.min(max_scroll);
    let lines = rows
        .into_iter()
        .skip(app.comment_inbox.scroll)
        .take(height)
        .map(|(line, _)| line)
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_inbox_input(frame: &mut Frame, app: &App) {
    let Some(input) = &app.input else {
        return;
    };
    let outer = frame.area();
    let width = 72.min(outer.width.saturating_sub(2));
    let (mut lines, mut cursor_row, cursor_col) =
        input_visual(input, width.saturating_sub(2), app.kitty_protocol);
    let max_content_height = outer.height.saturating_sub(4).max(1) as usize;
    if lines.len() > max_content_height {
        let start = lines.len() - max_content_height;
        lines = lines.drain(start..).collect();
        cursor_row = cursor_row.saturating_sub(start);
    }
    let height = (lines.len() as u16 + 2).min(outer.height.saturating_sub(2));
    let area = centered(outer, width, height);
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" edit comment ")),
        area,
    );
    frame.set_cursor_position((
        area.x + 1 + (cursor_col as u16).min(width.saturating_sub(3)),
        area.y + 1 + (cursor_row as u16).min(height.saturating_sub(3)),
    ));
}

fn draw_sidebar(frame: &mut Frame, app: &mut App, area: Rect) {
    let border_style = if app.focus == Pane::Tree {
        Style::default()
            .fg(theme::accent())
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().dim()
    };
    let block = Block::bordered()
        .title(" Files ")
        .border_style(border_style);
    let inner = block.inner(area);
    app.tree_viewport_height = inner.height as usize;
    app.file_tree
        .ensure_cursor_visible(app.tree_viewport_height);

    // path 文字列ではなく file_index で比較する。同じ leaf path を持つ
    // ディレクトリが存在しても、実ファイルの行だけを current として扱える
    let current_file = app.rows.get(app.cursor).map(Row::file_index);
    let cursor = app.file_tree.cursor;
    let scroll = app.file_tree.scroll;
    let nodes: Vec<Node> = app
        .file_tree
        .visible_nodes()
        .skip(scroll)
        .take(inner.height as usize)
        .cloned()
        .collect();
    let lines = nodes
        .iter()
        .enumerate()
        .map(|(row, node)| {
            let current =
                matches!(node.kind, NodeKind::File { file_index } if Some(file_index) == current_file);
            tree_line(
                app,
                node,
                inner.width as usize,
                app.focus == Pane::Tree && scroll + row == cursor,
                current,
            )
        })
        .collect::<Vec<_>>();

    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

fn tree_line(app: &App, node: &Node, width: usize, selected: bool, current: bool) -> Line<'static> {
    let indent = "  ".repeat(node.depth);
    let (label, badges, color) = match node.kind {
        NodeKind::Directory => {
            let disclosure = if app.file_tree.is_expanded(&node.path) {
                "▾"
            } else {
                "▸"
            };
            (
                format!("{indent}{disclosure} {}/", node.name),
                String::new(),
                None,
            )
        }
        NodeKind::File { file_index } => {
            let Some(file) = app.files.get(file_index) else {
                return Line::default();
            };
            let (status, color) = status_label_color(file.status, file.stage);
            let mut badges = String::new();
            if app.is_file_viewed(file_index) {
                badges.push_str(" ✓");
            }
            let comments = app.unresolved_comment_count(&file.path);
            if comments > 0 {
                badges.push_str(&format!(" ●{comments}"));
            }
            (
                format!("{indent}  {status} {}", node.name),
                badges,
                Some(color),
            )
        }
    };

    let badge_width = badges.width().min(width);
    let label_width = width.saturating_sub(badge_width);
    let label = truncate_with_ellipsis(&label, label_width);
    let padding = width.saturating_sub(label.width() + badge_width);
    let mut style = Style::default();
    if current {
        style = style
            .bg(theme::current_file_bg())
            .add_modifier(Modifier::BOLD);
    }
    if selected {
        style = style.bg(theme::cursor_bg()).add_modifier(Modifier::BOLD);
    }
    let mut spans = match color {
        Some(color) => {
            let status_start = indent.len() + 2;
            if label.len() > status_start {
                vec![
                    Span::from(label[..status_start].to_string()),
                    Span::from(label[status_start..=status_start].to_string())
                        .fg(color)
                        .bold(),
                    Span::from(label[status_start + 1..].to_string()),
                ]
            } else {
                vec![Span::from(label)]
            }
        }
        None => vec![Span::from(label)],
    };
    spans.push(Span::from(format!("{}{badges}", " ".repeat(padding))));
    Line::from(spans).style(style)
}

fn truncate_with_ellipsis(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let target = width - 1;
    let mut result = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let char_width = ch.width().unwrap_or(0);
        if used + char_width > target {
            break;
        }
        used += char_width;
        result.push(ch);
    }
    result.push('…');
    result
}

// カーソルの上下に保つ余白行数 (vim / helix の scrolloff 相当)
const SCROLL_OFF: usize = 5;

fn draw_diff(frame: &mut Frame, app: &mut App, area: Rect) {
    let height = area.height as usize;
    if height == 0 {
        return;
    }
    let input_height = app
        .input
        .as_ref()
        .map(|input| input_visual(input, area.width, app.kitty_protocol).0.len())
        .unwrap_or(0);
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
    let mut sticky = height > 1 && !matches!(app.rows[app.scroll], Row::File(_));
    // 入力欄を仮想的な後続行として扱い、収まる範囲では末尾まで画面内へ入れる。
    if input_height < height {
        // scroll の変化で sticky header の有無も変わり得るため、2回で収束させる。
        for _ in 0..2 {
            let required_scroll = app
                .cursor
                .saturating_add(usize::from(sticky))
                .saturating_add(input_height)
                .saturating_add(1)
                .saturating_sub(height);
            app.scroll = app.scroll.max(required_scroll.min(app.cursor));
            sticky = height > 1 && !matches!(app.rows[app.scroll], Row::File(_));
        }
    } else if app.input.is_some() {
        // 全体が収まらないときはアンカーを上端へ寄せ、描画時に入力末尾を切り出す。
        app.scroll = app.cursor;
        sticky = height > 1 && !matches!(app.rows[app.scroll], Row::File(_));
    }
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
        lines.push(file_header(app, file, area.width));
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
        let mut line = render_row(app, &row, area.width);
        // foreground は保ったまま、選択とカーソルの背景だけを静かに重ねる。
        // REVERSED は syntax の色ごとに強い色面を作るため使わない。
        if idx == app.cursor {
            line = paint_line_background(line, area.width, theme::cursor_bg());
        } else if selected {
            line = paint_line_background(line, area.width, theme::selection_bg());
        }
        line
    }));

    // コメント入力欄はカーソル行の直下にインライン展開する。
    if let Some(input) = &app.input {
        let at = (app.cursor - app.scroll + usize::from(sticky) + 1).min(lines.len());
        let (mut input_lines, mut cursor_offset, cursor_col) =
            input_visual(input, area.width, app.kitty_protocol);
        let available = height.saturating_sub(at);
        if input_lines.len() > available && available > 0 {
            // 入力が画面より長い場合は末尾側を表示し、実カーソルを必ず残す。
            let include_footer = usize::from(available >= 2);
            let end = (cursor_offset + 1 + include_footer).min(input_lines.len());
            let start = end.saturating_sub(available).min(cursor_offset);
            let end = (start + available).min(input_lines.len());
            input_lines = input_lines.drain(start..end).collect();
            cursor_offset -= start;
        }

        // 端末カーソルを入力末尾に置く。IME のプリエディットはカーソル位置に
        // 描かれるため、これがないと変換中の文字列が画面外に出る
        let cursor_row = at + cursor_offset;
        if cursor_row < area.height as usize {
            frame.set_cursor_position((
                area.x + (cursor_col as u16).min(area.width.saturating_sub(1)),
                area.y + cursor_row as u16,
            ));
        }

        lines.splice(at..at, input_lines);
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn input_visual(
    input: &InputState,
    width: u16,
    enhanced_keyboard: bool,
) -> (Vec<Line<'static>>, usize, usize) {
    let content_width = comment_content_width(width as usize);
    let body = wrap_text(&input.buffer, content_width);
    let before_cursor = wrap_text(&input.buffer[..input.cursor], content_width);
    let mut lines = Vec::with_capacity(body.len() + 2);
    let header = usize::from(input.editing.is_none());
    if header == 1 {
        lines.push(Line::from(vec![
            "  ● ".fg(theme::accent()),
            "comment (new)".fg(theme::accent()).bold(),
        ]));
    }
    lines.extend(
        body.iter()
            .map(|text| Line::from(vec!["  ┃ ".fg(theme::accent()), Span::from(text.clone())])),
    );
    lines.push(
        Line::from(format!(
            "    Enter save · {} newline · Alt+e $EDITOR · Esc cancel",
            newline_key_hint(enhanced_keyboard)
        ))
        .dim(),
    );

    let cursor_row = header + before_cursor.len() - 1;
    let cursor_col =
        COMMENT_PREFIX_WIDTH + Line::from(before_cursor.last().unwrap().as_str()).width();
    (lines, cursor_row, cursor_col)
}

fn newline_key_hint(enhanced_keyboard: bool) -> &'static str {
    if enhanced_keyboard {
        "Ctrl+j or Ctrl+Enter"
    } else {
        "Ctrl+j"
    }
}

fn pad_line(mut line: Line<'static>, width: u16) -> Line<'static> {
    let used = line.width();
    if used < width as usize {
        line.push_span(Span::from(" ".repeat(width as usize - used)));
    }
    line
}

fn paint_line_background(mut line: Line<'static>, width: u16, bg: Color) -> Line<'static> {
    line = pad_line(line, width);
    line.style = line.style.bg(bg);
    for span in &mut line.spans {
        span.style = span.style.bg(bg);
    }
    line
}

fn render_row(app: &App, row: &Row, width: u16) -> Line<'static> {
    match *row {
        Row::File(f) => file_header(app, f, width),
        Row::Hunk(f, h) => Line::from(
            app.files[f].hunks[h]
                .header
                .clone()
                .fg(theme::accent())
                .dim(),
        ),
        Row::CommentHeader {
            comment, matched, ..
        } => comment_header(&app.store.comments[comment], matched),
        Row::CommentBody { comment, line, .. } => {
            let body = app
                .comment_lines
                .get(comment)
                .and_then(|lines| lines.get(line))
                .cloned()
                .unwrap_or_default();
            Line::from(vec!["  ┃ ".fg(theme::accent()), Span::from(body)])
        }
        Row::Line(f, h, l) => diff_line(app, f, h, l, width),
    }
}

fn diff_line(app: &App, f: usize, h: usize, l: usize, width: u16) -> Line<'static> {
    let line = &app.files[f].hunks[h].lines[l];
    let lineno = |n: Option<u32>| match n {
        Some(n) => format!("{n:>4}"),
        None => "    ".into(),
    };
    let gutter = format!("{} {} ", lineno(line.old_lineno), lineno(line.new_lineno));
    let highlight = app.highlights.get(&f);
    // 背景色は行番号ガターから行末まで全幅で塗る
    let (base_bg, emph_bg) = match line.origin {
        '+' if highlight.is_some() => (Some(theme::add_bg()), Some(theme::add_emph_bg())),
        '-' if highlight.is_some() => (Some(theme::del_bg()), Some(theme::del_emph_bg())),
        _ => (None, None),
    };
    let with_bg = |span: Span<'static>| match base_bg {
        Some(bg) => span.bg(bg),
        None => span,
    };
    let origin = match line.origin {
        '+' => "+".fg(theme::added()),
        '-' => "-".fg(theme::deleted()),
        _ => " ".into(),
    };

    let mut spans = vec![with_bg(gutter.dim()), with_bg(origin)];
    let mut content_spans = Vec::new();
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
            content_spans.extend(highlight::decorate(styled, emph, base_bg, emph_bg));
        }
        None => content_spans.push(match line.origin {
            '+' => line.content.clone().fg(theme::added()),
            '-' => line.content.clone().fg(theme::deleted()),
            _ => Span::from(line.content.clone()),
        }),
    }
    spans.extend(scroll_spans(content_spans, app.horizontal_scroll as usize));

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

fn scroll_spans(spans: Vec<Span<'static>>, mut offset: usize) -> Vec<Span<'static>> {
    let mut scrolled = Vec::new();
    for span in spans {
        if offset == 0 {
            scrolled.push(span);
            continue;
        }

        let text = span.content.as_ref();
        let mut start = text.len();
        let mut partial_padding = 0;
        for (byte, ch) in text.char_indices() {
            if offset == 0 {
                start = byte;
                break;
            }
            let width = ch.width().unwrap_or(0);
            if width <= offset {
                offset -= width;
                start = byte + ch.len_utf8();
                continue;
            }
            partial_padding = width - offset;
            offset = 0;
            start = byte + ch.len_utf8();
            break;
        }
        if offset > 0 {
            continue;
        }
        if partial_padding > 0 {
            scrolled.push(Span::styled(" ".repeat(partial_padding), span.style));
        }
        if start < text.len() {
            scrolled.push(Span::styled(text[start..].to_string(), span.style));
        }
    }
    scrolled
}

fn file_header(app: &App, file_index: usize, width: u16) -> Line<'static> {
    let file: &FileDiff = &app.files[file_index];
    let viewed = app.is_file_viewed(file_index);
    let (label, color) = status_label_color(file.status, file.stage);
    let path_text = match file.status {
        FileStatus::Renamed => format!(
            "{} → {}",
            file.old_path.as_deref().unwrap_or_default(),
            file.path
        ),
        _ => file.path.clone(),
    };
    let disclosure = if viewed { "▸" } else { "▾" };
    let mut spans = vec![
        Span::from(format!(" {disclosure} ")),
        Span::from(format!("{label} ")).fg(color).bold(),
        Span::from(path_text).bold(),
    ];
    if file.is_binary {
        spans.push(" (binary)".dim());
    }
    if viewed {
        let unresolved = app
            .store
            .comments
            .iter()
            .filter(|comment| {
                comment.path == file.path && comment.status != CommentStatus::Resolved
            })
            .count();
        spans.push("  viewed".dim());
        if unresolved > 0 {
            spans.push(format!(" · {unresolved} unresolved").fg(theme::modified()));
        }
    }
    // 全幅のバーとして描く (ファイルの区切りを視覚的に立てる)
    pad_line(Line::from(spans), width).style(Style::default().bg(theme::file_header_bg()))
}

fn comment_header(comment: &Comment, matched: bool) -> Line<'static> {
    let status = match comment.status {
        CommentStatus::Draft => "draft",
        CommentStatus::Open => "open",
        CommentStatus::Outdated => "outdated",
        CommentStatus::Resolved => "resolved",
    };
    let label = match comment.round {
        Some(round) => format!("comment #{} ({status} · round {round})", comment.id),
        None => format!("comment #{} ({status})", comment.id),
    };
    let mut spans = vec!["  ● ".fg(theme::accent()), label.fg(theme::accent()).bold()];
    if !matched {
        spans.push(" · original line not found".fg(theme::modified()).dim());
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
        Line::from(prompt.fg(theme::modified()))
    } else if app.agent_done {
        Line::from(" agent done — m report · r reload ".fg(theme::modified()))
    } else if app.fs_changed {
        Line::from(" changes detected — press r to reload ".fg(theme::modified()))
    } else if let Some(message) = &app.status_message {
        Line::from(format!(" {message} ").fg(theme::modified()))
    } else if app.input.is_some() {
        Line::from(format!(
            " Enter save · {} newline · Alt+e editor · Esc cancel ",
            newline_key_hint(app.kitty_protocol)
        ))
        .dim()
    } else if app.comment_inbox.visible {
        Line::from(
            " j/k comments · Enter jump · c edit · x resolve · d delete · O/Esc diff · ? help ",
        )
        .dim()
    } else if app.focus == Pane::Tree {
        Line::from(
            " j/k move · h/l collapse/open · Enter select · a stage toggle · Z staged viewed · Ctrl+w l diff · Ctrl+b hide ",
        )
        .dim()
    } else if app.select_anchor.is_some() {
        Line::from(" j/k extend · c comment · Esc cancel ").dim()
    } else if app.on_comment_header() {
        Line::from(" Enter edit · x resolve · d delete · Alt+j/k comments ").dim()
    } else {
        Line::from(
            " Ctrl+b files · a stage toggle · z viewed · Z staged viewed · v select · c comment · S submit · r reload · A approve · ? help · q quit ",
        )
        .dim()
    };

    let mut right: Vec<Span> = Vec::new();
    if let Some(label) = &app.target.label {
        right.push(format!("{label} ").fg(theme::accent()));
    }
    if !app.comment_inbox.visible
        && let Some((current, total)) = app.file_position()
    {
        right.push(format!("file {current}/{total} ").dim());
    }
    frame.render_widget(Paragraph::new(left), area);
    frame.render_widget(Paragraph::new(Line::from(right)).right_aligned(), area);
}

fn help_entry(key: &'static str, action: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::from(format!("{key:<18}")).bold(),
        Span::from(action),
    ])
}

fn help_lines() -> Vec<Line<'static>> {
    vec![
        Line::from("Navigation").fg(theme::accent()).bold(),
        help_entry("j / Down", "next line"),
        help_entry("k / Up", "previous line"),
        help_entry("J / Shift+Down", "next hunk"),
        help_entry("K / Shift+Up", "previous hunk"),
        help_entry("Ctrl+j", "next file"),
        help_entry("Ctrl+k", "previous file"),
        help_entry("Alt+j", "next comment"),
        help_entry("Alt+k", "previous comment"),
        help_entry("gg", "top"),
        help_entry("G", "bottom"),
        help_entry("Ctrl+d", "half page down"),
        help_entry("Ctrl+u", "half page up"),
        help_entry("Space", "page down"),
        help_entry("h / Left", "scroll left"),
        help_entry("l / Right", "scroll right"),
        help_entry("Ctrl+b", "show or hide file tree"),
        help_entry("Ctrl+w h", "focus file tree"),
        help_entry("Ctrl+w l", "focus diff"),
        Line::default(),
        Line::from("File tree").fg(theme::accent()).bold(),
        help_entry("j / Down", "next node"),
        help_entry("k / Up", "previous node"),
        help_entry("h / Left", "collapse directory or move to parent"),
        help_entry("l / Right", "expand directory or open file"),
        help_entry("Enter", "toggle directory or open file"),
        help_entry("gg", "first node"),
        help_entry("G", "last node"),
        Line::default(),
        Line::from("Review").fg(theme::accent()).bold(),
        help_entry("a", "toggle current file staged or unstaged"),
        help_entry("z", "mark current file viewed or unviewed"),
        help_entry("Z", "mark all staged files viewed"),
        help_entry("v", "start line selection"),
        help_entry("c / Enter", "comment or edit comment"),
        help_entry("C", "file-level comment"),
        help_entry("x", "resolve or reopen comment"),
        help_entry("d", "delete comment"),
        help_entry("Alt+e", "edit active comment in $EDITOR"),
        help_entry("S", "submit review"),
        help_entry("A", "approve current changes"),
        help_entry("O", "open comment inbox"),
        help_entry("m", "show latest agent report"),
        Line::default(),
        Line::from("Files").fg(theme::accent()).bold(),
        help_entry("e", "open in $EDITOR"),
        help_entry("r", "reload diff"),
        Line::default(),
        Line::from("Application").fg(theme::accent()).bold(),
        help_entry("q", "quit"),
        help_entry("?", "toggle help"),
        help_entry("Esc", "close help"),
    ]
}

fn draw_help(frame: &mut Frame, app: &mut App) {
    let lines = help_lines();
    let outer = frame.area();
    let width = 54.min(outer.width.saturating_sub(2));
    let height = (lines.len() as u16 + 2).min(outer.height.saturating_sub(2));
    let area = centered(outer, width, height);
    let content_height = height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(content_height);
    app.help_scroll = app.help_scroll.min(max_scroll);

    let block = Block::bordered()
        .title(" help ")
        .title_bottom(" j scroll down · k scroll up · Esc close ");
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((app.help_scroll as u16, 0))
            .block(block),
        area,
    );
}

fn draw_agent_report(frame: &mut Frame, app: &mut App) {
    let Some(report) = &app.agent_report else {
        return;
    };
    let outer = frame.area();
    let width = 72.min(outer.width.saturating_sub(2));
    let wrap_width = width.saturating_sub(4) as usize;
    let mut lines = vec![
        Line::from(vec![
            "Generation ".dim(),
            report.generation.to_string().bold(),
        ]),
        Line::from(vec![
            "Session ".dim(),
            report.session_id.as_deref().unwrap_or("unknown").into(),
        ]),
        Line::from(vec![
            "Round ".dim(),
            report
                .round
                .map(|round| round.to_string())
                .unwrap_or_else(|| "unknown".into())
                .into(),
        ]),
        Line::default(),
        Line::from("Message").fg(theme::accent()).bold(),
    ];
    let message = report.message.as_deref().unwrap_or("No message provided.");
    lines.extend(wrap_text(message, wrap_width).into_iter().map(Line::from));

    let height = (lines.len() as u16 + 2).min(outer.height.saturating_sub(2));
    let area = centered(outer, width, height);
    let content_height = height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(content_height);
    app.agent_report_scroll = app.agent_report_scroll.min(max_scroll);
    let block = Block::bordered()
        .title(" agent report ")
        .title_bottom(" j scroll down · k scroll up · Esc close ");
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((app.agent_report_scroll as u16, 0))
            .block(block),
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

#[cfg(test)]
mod tests {
    use git2::Repository;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Position;

    use super::*;
    use crate::git::{DiffLine, Hunk};
    use crate::runtime::{CompletionReport, Runtime};
    use crate::state::{Anchor, Store};

    fn text(spans: &[Span<'_>]) -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
    }

    fn line_text(line: &Line<'_>) -> String {
        text(&line.spans)
    }

    fn rendering_app(comment: Option<&str>) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let runtime = Runtime::for_workdir(dir.path(), &dir.path().join("state-home")).unwrap();
        let mut store = Store::load(&runtime, None).unwrap();
        if let Some(body) = comment {
            store
                .add("a.txt".into(), Anchor::File, body.into())
                .unwrap();
        }
        let files = vec![FileDiff {
            path: "a.txt".into(),
            old_path: None,
            status: FileStatus::Modified,
            stage: StageState::Unstaged,
            is_binary: false,
            hunks: vec![Hunk {
                header: "@@ -1 +1 @@".into(),
                lines: vec![DiffLine {
                    origin: '+',
                    old_lineno: None,
                    new_lineno: Some(1),
                    content: "changed".into(),
                }],
            }],
        }];
        let app = App::new(
            false,
            repo,
            runtime,
            crate::target::ReviewTarget::uncommitted(),
            files,
            store,
        );
        (dir, app)
    }

    fn buffer_lines(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        let width = buffer.area.width as usize;
        buffer
            .content()
            .chunks(width)
            .map(|line| {
                line.iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn horizontal_scroll_preserves_remaining_text_across_spans() {
        let spans = vec!["ab".red(), "cdef".green()];
        assert_eq!(text(&scroll_spans(spans, 2)), "cdef");
    }

    #[test]
    fn horizontal_scroll_handles_wide_characters_by_terminal_width() {
        let spans = vec![Span::from("aあb")];
        assert_eq!(text(&scroll_spans(spans.clone(), 1)), "あb");
        assert_eq!(text(&scroll_spans(spans.clone(), 2)), " b");
        assert_eq!(text(&scroll_spans(spans, 3)), "b");
    }

    #[test]
    fn input_visual_wraps_and_places_cursor_at_the_visual_end() {
        let input = InputState {
            target_path: "a".into(),
            target_anchor: crate::state::Anchor::File,
            buffer: "abcdefghij".into(),
            cursor: 10,
            editing: None,
        };
        let (lines, cursor_row, cursor_col) = input_visual(&input, 8, true);

        assert_eq!(lines.len(), 5);
        assert_eq!(line_text(&lines[1]), "  ┃ abcd");
        assert_eq!(line_text(&lines[2]), "  ┃ efgh");
        assert_eq!(line_text(&lines[3]), "  ┃ ij");
        assert_eq!(cursor_row, 3);
        assert_eq!(cursor_col, 6);
    }

    #[test]
    fn input_visual_counts_wide_characters_by_terminal_cells() {
        let input = InputState {
            target_path: "a".into(),
            target_anchor: crate::state::Anchor::File,
            buffer: "あいう".into(),
            cursor: 9,
            editing: Some(1),
        };
        let (lines, cursor_row, cursor_col) = input_visual(&input, 8, true);

        assert_eq!(line_text(&lines[0]), "  ┃ あい");
        assert_eq!(line_text(&lines[1]), "  ┃ う");
        assert_eq!(cursor_row, 1);
        assert_eq!(cursor_col, 6);
    }

    #[test]
    fn input_visual_places_cursor_in_the_middle_of_wrapped_text() {
        let input = InputState {
            target_path: "a".into(),
            target_anchor: crate::state::Anchor::File,
            buffer: "abcdefghij".into(),
            cursor: 6,
            editing: Some(1),
        };
        let (_, cursor_row, cursor_col) = input_visual(&input, 8, true);

        assert_eq!(cursor_row, 1);
        assert_eq!(cursor_col, 6);
    }

    #[test]
    fn draw_wraps_saved_comment_at_30_and_20_columns() {
        let (_dir, mut app) = rendering_app(Some("abcdefghijklmnopqrstuvwxyz0123456789"));
        let backend = TestBackend::new(30, 12);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let wide = buffer_lines(&terminal);
        assert!(
            wide.iter()
                .any(|line| line == "  ┃ abcdefghijklmnopqrstuvwxyz")
        );
        assert!(wide.iter().any(|line| line == "  ┃ 0123456789"));

        terminal.backend_mut().resize(20, 12);
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let narrow = buffer_lines(&terminal);
        assert!(narrow.iter().any(|line| line == "  ┃ abcdefghijklmnop"));
        assert!(narrow.iter().any(|line| line == "  ┃ qrstuvwxyz012345"));
        assert!(narrow.iter().any(|line| line == "  ┃ 6789"));
    }

    #[test]
    fn draw_after_approve_with_comments_does_not_render_stale_comment_rows() {
        let (_dir, mut app) = rendering_app(Some("comment to clear"));
        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(
            buffer_lines(&terminal)
                .iter()
                .any(|line| line.contains("comment to clear"))
        );

        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('A'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('y'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));

        assert!(app.store.comments.is_empty());
        assert!(
            !app.rows
                .iter()
                .any(|row| matches!(row, Row::CommentHeader { .. } | Row::CommentBody { .. }))
        );
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(
            buffer_lines(&terminal)
                .iter()
                .all(|line| !line.contains("comment to clear"))
        );
    }

    #[test]
    fn draw_resize_keeps_selected_row_and_moves_input_cursor_to_visual_end() {
        let (_dir, mut app) = rendering_app(None);
        app.input = Some(InputState {
            target_path: "a.txt".into(),
            target_anchor: Anchor::File,
            buffer: "abcdefghijklmnopqrstuvwxyz".into(),
            cursor: 26,
            editing: None,
        });
        let selected = app.rows[app.cursor];
        let backend = TestBackend::new(30, 12);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(app.rows[app.cursor] == selected);
        assert!(terminal.backend().cursor_visible());
        assert_eq!(terminal.backend().cursor_position(), Position::new(29, 2));

        terminal.backend_mut().resize(20, 12);
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(app.rows[app.cursor] == selected);
        assert_eq!(terminal.backend().cursor_position(), Position::new(14, 3));
        let narrow = buffer_lines(&terminal);
        assert!(narrow.iter().any(|line| line == "  ┃ abcdefghijklmnop"));
        assert!(narrow.iter().any(|line| line == "  ┃ qrstuvwxyz"));
    }

    #[test]
    fn newline_hint_only_offers_enhanced_modifiers_when_available() {
        assert_eq!(newline_key_hint(true), "Ctrl+j or Ctrl+Enter");
        assert_eq!(newline_key_hint(false), "Ctrl+j");
    }

    #[test]
    fn sidebar_is_hidden_initially_and_renders_at_fixed_width_when_opened() {
        let (_dir, mut app) = rendering_app(Some("review this"));
        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(
            !buffer_lines(&terminal)
                .iter()
                .any(|line| line.contains("Files"))
        );

        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('b'),
            ratatui::crossterm::event::KeyModifiers::CONTROL,
        ));
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let lines = buffer_lines(&terminal);
        assert!(lines[0].starts_with("┌ Files "));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("M a.txt") && line.contains("●1"))
        );
        assert_eq!(app.sidebar_width, 32);
        assert_eq!(app.viewport_width, 48);
    }

    #[test]
    fn open_sidebar_keeps_a_diff_column_on_narrow_terminals() {
        let (_dir, mut app) = rendering_app(None);
        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('b'),
            ratatui::crossterm::event::KeyModifiers::CONTROL,
        ));
        let backend = TestBackend::new(20, 8);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();

        assert_eq!(app.sidebar_width, 19);
        assert_eq!(app.viewport_width, 1);
    }

    #[test]
    fn tree_labels_truncate_by_terminal_width() {
        assert_eq!(truncate_with_ellipsis("abcdef", 4), "abc…");
        assert_eq!(truncate_with_ellipsis("あいう", 5), "あい…");
        assert_eq!(truncate_with_ellipsis("abc", 0), "");
    }

    #[test]
    fn current_tree_file_uses_bold_text_and_background() {
        let (_dir, app) = rendering_app(None);
        let node = Node {
            path: "a.txt".into(),
            name: "a.txt".into(),
            depth: 0,
            kind: NodeKind::File { file_index: 0 },
        };

        let line = tree_line(&app, &node, 30, false, true);

        assert_eq!(line.style.bg, Some(theme::current_file_bg()));
        assert!(line.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn file_names_keep_the_terminal_foreground() {
        let (_dir, app) = rendering_app(None);
        let node = Node {
            path: "a.txt".into(),
            name: "a.txt".into(),
            depth: 0,
            kind: NodeKind::File { file_index: 0 },
        };

        let tree = tree_line(&app, &node, 30, false, false);
        assert_eq!(tree.spans[1].content, "M");
        assert_eq!(tree.spans[1].style.fg, Some(theme::deleted()));
        assert_eq!(tree.spans[2].content, " a.txt");
        assert_eq!(tree.spans[2].style.fg, None);

        let header = file_header(&app, 0, 30);
        assert_eq!(header.spans[1].content, "M ");
        assert_eq!(header.spans[1].style.fg, Some(theme::deleted()));
        assert_eq!(header.spans[2].content, "a.txt");
        assert_eq!(header.spans[2].style.fg, None);
    }

    #[test]
    fn tree_cursor_uses_a_quiet_background_instead_of_reverse_video() {
        let (_dir, app) = rendering_app(None);
        let node = Node {
            path: "a.txt".into(),
            name: "a.txt".into(),
            depth: 0,
            kind: NodeKind::File { file_index: 0 },
        };

        let line = tree_line(&app, &node, 30, true, false);

        assert_eq!(line.style.bg, Some(theme::cursor_bg()));
        assert!(!line.style.add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn line_highlight_keeps_foreground_and_overrides_every_background() {
        let line = Line::from(vec![
            "old".fg(theme::deleted()).bg(theme::del_bg()),
            "new".fg(theme::added()).bg(theme::add_bg()),
        ]);

        let line = paint_line_background(line, 10, theme::selection_bg());

        assert_eq!(line.width(), 10);
        assert_eq!(line.spans[0].style.fg, Some(theme::deleted()));
        assert_eq!(line.spans[1].style.fg, Some(theme::added()));
        assert!(
            line.spans
                .iter()
                .all(|span| span.style.bg == Some(theme::selection_bg()))
        );
        assert!(!line.style.add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn status_line_shows_tree_hints_even_when_diff_cursor_is_on_a_comment_header() {
        let (_dir, mut app) = rendering_app(Some("review this"));
        app.cursor = app
            .rows
            .iter()
            .position(|row| matches!(row, Row::CommentHeader { .. }))
            .unwrap();
        assert!(app.on_comment_header());
        app.focus = Pane::Tree;

        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();

        let lines = buffer_lines(&terminal);
        assert!(lines.iter().any(|line| line.contains("j/k move")));
        assert!(!lines.iter().any(|line| line.contains("Enter edit")));
    }

    #[test]
    fn untracked_uses_a_single_red_question_mark() {
        assert_eq!(
            status_label_color(FileStatus::Untracked, StageState::Unstaged),
            ("?", theme::deleted())
        );

        let (_dir, mut app) = rendering_app(None);
        app.files[0].status = FileStatus::Untracked;
        let header = file_header(&app, 0, 30);
        let rendered = line_text(&header);
        assert_eq!(rendered.trim_end(), " ▾ ? a.txt");
        assert!(!rendered.contains("untracked"));
    }

    #[test]
    fn status_color_represents_index_state_regardless_of_change_kind() {
        for status in [
            FileStatus::Added,
            FileStatus::Modified,
            FileStatus::Deleted,
            FileStatus::Renamed,
        ] {
            assert_eq!(
                status_label_color(status, StageState::Unstaged).1,
                theme::deleted()
            );
            assert_eq!(
                status_label_color(status, StageState::Partial).1,
                theme::modified()
            );
            assert_eq!(
                status_label_color(status, StageState::Staged).1,
                theme::added()
            );
        }
    }

    #[test]
    fn help_groups_only_commands_with_the_same_action() {
        let lines = help_lines();
        let rendered: Vec<String> = lines.iter().map(line_text).collect();

        for category in ["Navigation", "Review", "Files", "Application"] {
            assert!(rendered.iter().any(|line| line == category));
        }
        assert!(
            rendered
                .iter()
                .any(|line| line.starts_with("j / Down") && line.ends_with("next line"))
        );
        assert!(
            rendered
                .iter()
                .any(|line| line.starts_with("k / Up") && line.ends_with("previous line"))
        );
        assert!(
            rendered
                .iter()
                .any(|line| line.starts_with("c / Enter")
                    && line.ends_with("comment or edit comment"))
        );
        assert!(!rendered.iter().any(|line| line.contains("Ctrl+j /")));
        assert!(rendered.iter().any(|line| line.starts_with("Ctrl+j ")));
        assert!(rendered.iter().any(|line| line.starts_with("Ctrl+k ")));
    }

    #[test]
    fn agent_report_modal_shows_context_and_message() {
        let (_dir, mut app) = rendering_app(None);
        app.agent_report = Some(CompletionReport {
            generation: 4,
            session_id: Some("session-1".into()),
            round: Some(2),
            message: Some("Fixed comment #7.\ncargo test passed.".into()),
        });
        app.show_agent_report = true;
        let backend = TestBackend::new(80, 14);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();

        let rendered = buffer_lines(&terminal).join("\n");
        assert!(rendered.contains("agent report"));
        assert!(rendered.contains("Generation 4"));
        assert!(rendered.contains("Session session-1"));
        assert!(rendered.contains("Round 2"));
        assert!(rendered.contains("Fixed comment #7."));
        assert!(rendered.contains("cargo test passed."));
    }

    #[test]
    fn comment_inbox_renders_detached_outdated_comments() {
        let (_dir, mut app) = rendering_app(None);
        app.store
            .add(
                "a.txt".into(),
                Anchor::Lines {
                    snippet: vec!["+changed".into()],
                    line: Some(1),
                },
                "attached comment".into(),
            )
            .unwrap();
        app.store
            .add(
                "src/gone.rs".into(),
                Anchor::Lines {
                    snippet: vec!["-removed();".into()],
                    line: Some(42),
                },
                "verify why this disappeared".into(),
            )
            .unwrap();
        app.store.mark_outdated(&[2]).unwrap();
        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('O'),
            ratatui::crossterm::event::KeyModifiers::SHIFT,
        ));
        let backend = TestBackend::new(80, 18);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();

        let rendered = buffer_lines(&terminal).join("\n");
        assert!(rendered.contains("Comments · 2 active"));
        assert!(rendered.contains("+changed"));
        assert!(rendered.contains("attached comment"));
        assert!(rendered.contains("Files no longer in diff"));
        assert!(rendered.contains("src/gone.rs"));
        assert!(rendered.contains("#2  outdated · line 42 · target not in diff"));
        assert!(rendered.contains("-removed();"));
        assert!(rendered.contains("verify why this disappeared"));
    }
}
