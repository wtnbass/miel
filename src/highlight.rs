use std::collections::HashMap;
use std::path::Path;

use ratatui::style::{Color, Style};
use ratatui::text::Span;
use syntect::easy::HighlightLines;
use syntect::highlighting::Theme;
use syntect::parsing::{SyntaxReference, SyntaxSet};

use crate::git::{FileDiff, Hunk};
use crate::theme;

// これ以上の行数のファイルはハイライトしない(初回描画の引っかかり防止)
const MAX_LINES: usize = 5000;

// 1 行分のシンタックス色付きスパン (fg 色, テキスト)
pub type StyledLine = Vec<(Color, String)>;

pub struct FileHighlight {
    // hunk → 行 → スパン列。None はハイライト対象外(プレーン表示)
    pub lines: Option<Vec<Vec<StyledLine>>>,
    // hunk → 行 index → word-level diff の強調バイト範囲
    pub emphasis: Vec<HashMap<usize, (usize, usize)>>,
}

pub struct Highlighter {
    syntaxes: SyntaxSet,
    theme: Theme,
}

impl Highlighter {
    pub fn new() -> Self {
        Self {
            syntaxes: two_face::syntax::extra_newlines(),
            theme: theme::syntax_theme(),
        }
    }

    // Dockerfile や Makefile など拡張子を持たない名前を先に照合し、
    // 通常のファイルは拡張子で照合する。
    fn syntax_for_path(&self, path: &str) -> Option<&SyntaxReference> {
        let path = Path::new(path);
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| self.syntaxes.find_syntax_by_extension(name))
            .or_else(|| {
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .and_then(|extension| self.syntaxes.find_syntax_by_extension(extension))
            })
    }

    pub fn highlight_file(&self, file: &FileDiff) -> FileHighlight {
        let emphasis = file.hunks.iter().map(emphasis_ranges).collect();
        let total: usize = file.hunks.iter().map(|h| h.lines.len()).sum();
        let syntax = self.syntax_for_path(&file.path);
        let Some(syntax) = syntax.filter(|_| total <= MAX_LINES) else {
            return FileHighlight {
                lines: None,
                emphasis,
            };
        };

        // diff の行を古い順に流し込む。厳密なソース全体ではないが実用上十分色付く
        let mut highlighter = HighlightLines::new(syntax, &self.theme);
        let lines = file
            .hunks
            .iter()
            .map(|hunk| {
                hunk.lines
                    .iter()
                    .map(|line| {
                        let text = format!("{}\n", line.content);
                        match highlighter.highlight_line(&text, &self.syntaxes) {
                            Ok(ranges) => ranges
                                .iter()
                                .map(|(style, text)| {
                                    let fg = style.foreground;
                                    (
                                        Color::Rgb(fg.r, fg.g, fg.b),
                                        text.trim_end_matches('\n').to_string(),
                                    )
                                })
                                .filter(|(_, text)| !text.is_empty())
                                .collect(),
                            Err(_) => vec![(Color::Reset, line.content.clone())],
                        }
                    })
                    .collect()
            })
            .collect();
        FileHighlight {
            lines: Some(lines),
            emphasis,
        }
    }
}

// スパン列に diff の背景色と word-level 強調を重ねて ratatui スパンにする
pub fn decorate(
    spans: &StyledLine,
    emph: Option<(usize, usize)>,
    base_bg: Option<Color>,
    emph_bg: Option<Color>,
) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for (fg, text) in spans {
        let len = text.len();
        let segments: Vec<(usize, usize, bool)> = match emph {
            Some((start, end)) => {
                let mut cuts = vec![offset, offset + len];
                for p in [start, end] {
                    if p > offset && p < offset + len {
                        cuts.push(p);
                    }
                }
                cuts.sort_unstable();
                cuts.dedup();
                cuts.windows(2)
                    .map(|w| (w[0], w[1], w[0] >= start && w[1] <= end))
                    .collect()
            }
            None => vec![(offset, offset + len, false)],
        };
        for (start, end, in_emph) in segments {
            let slice = &text[start - offset..end - offset];
            if slice.is_empty() {
                continue;
            }
            let mut style = Style::default().fg(*fg);
            let bg = if in_emph {
                emph_bg.or(base_bg)
            } else {
                base_bg
            };
            if let Some(bg) = bg {
                style = style.bg(bg);
            }
            out.push(Span::styled(slice.to_string(), style));
        }
        offset += len;
    }
    out
}

// hunk 内の連続する -/+ ブロックを行ペアにし、共通 prefix/suffix を除いた
// 差分域を強調範囲として返す (word-level diff)
fn emphasis_ranges(hunk: &Hunk) -> HashMap<usize, (usize, usize)> {
    let mut map = HashMap::new();
    let lines = &hunk.lines;
    let mut i = 0;
    while i < lines.len() {
        if lines[i].origin != '-' {
            i += 1;
            continue;
        }
        let minus_start = i;
        while i < lines.len() && lines[i].origin == '-' {
            i += 1;
        }
        let plus_start = i;
        while i < lines.len() && lines[i].origin == '+' {
            i += 1;
        }
        let pairs = (i - plus_start).min(plus_start - minus_start);
        for k in 0..pairs {
            let (a_idx, b_idx) = (minus_start + k, plus_start + k);
            if let Some((range_a, range_b)) =
                diff_range(&lines[a_idx].content, &lines[b_idx].content)
            {
                map.insert(a_idx, range_a);
                map.insert(b_idx, range_b);
            }
        }
    }
    map
}

// 共通 prefix / suffix を除いた差分のバイト範囲 (char 境界)
fn diff_range(a: &str, b: &str) -> Option<((usize, usize), (usize, usize))> {
    if a == b {
        return None;
    }
    let prefix = a
        .char_indices()
        .zip(b.char_indices())
        .take_while(|((_, ca), (_, cb))| ca == cb)
        .last()
        .map(|((i, c), _)| i + c.len_utf8())
        .unwrap_or(0);
    let suffix = a[prefix..]
        .chars()
        .rev()
        .zip(b[prefix..].chars().rev())
        .take_while(|(ca, cb)| ca == cb)
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    Some(((prefix, a.len() - suffix), (prefix, b.len() - suffix)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::DiffLine;

    fn line(origin: char, content: &str) -> DiffLine {
        DiffLine {
            origin,
            old_lineno: None,
            new_lineno: None,
            content: content.into(),
        }
    }

    #[test]
    fn diff_range_finds_middle_change() {
        let (a, b) = diff_range("let x = one;", "let x = two;").unwrap();
        assert_eq!(a, (8, 11));
        assert_eq!(b, (8, 11));
    }

    #[test]
    fn default_theme_uses_the_github_dark_palette() {
        let theme = Highlighter::new().theme;
        let foreground = theme.settings.foreground.unwrap();

        assert_eq!(
            (foreground.r, foreground.g, foreground.b),
            (0xc9, 0xd1, 0xd9)
        );
        assert_eq!(theme.name.as_deref(), Some("GitHub Dark"));
    }

    #[test]
    fn syntax_set_covers_major_languages_and_special_file_names() {
        let highlighter = Highlighter::new();
        for (path, expected) in [
            ("src/main.rs", "Rust"),
            ("web/app.ts", "TypeScript"),
            ("web/app.tsx", "TypeScriptReact"),
            ("Cargo.toml", "TOML"),
            ("Dockerfile", "Dockerfile"),
            ("flake.nix", "Nix"),
            ("infra/main.tf", "Terraform"),
            ("Makefile", "Makefile"),
            ("CMakeLists.txt", "CMake"),
        ] {
            assert_eq!(
                highlighter
                    .syntax_for_path(path)
                    .map(|syntax| syntax.name.as_str()),
                Some(expected),
                "{path}"
            );
        }
    }

    #[test]
    fn diff_range_handles_insertion() {
        let (a, b) = diff_range("abc", "abXc").unwrap();
        assert_eq!(a, (2, 2));
        assert_eq!(b, (2, 3));
    }

    #[test]
    fn emphasis_pairs_minus_plus_blocks() {
        let hunk = Hunk {
            header: "@@".into(),
            lines: vec![
                line(' ', "ctx"),
                line('-', "old value"),
                line('+', "new value"),
                line('+', "extra"),
            ],
        };
        let map = emphasis_ranges(&hunk);
        assert_eq!(map.get(&1), Some(&(0, 3)));
        assert_eq!(map.get(&2), Some(&(0, 3)));
        assert!(!map.contains_key(&3));
    }

    #[test]
    fn decorate_splits_spans_at_emphasis() {
        let spans: StyledLine = vec![(Color::Reset, "old value".into())];
        let out = decorate(
            &spans,
            Some((0, 3)),
            Some(Color::Rgb(70, 0, 0)),
            Some(Color::Rgb(135, 0, 10)),
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].content, "old");
        assert_eq!(out[0].style.bg, Some(Color::Rgb(135, 0, 10)));
        assert_eq!(out[1].content, " value");
        assert_eq!(out[1].style.bg, Some(Color::Rgb(70, 0, 0)));
    }
}
