use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, mpsc};
use std::thread;

use ratatui::style::{Color, Style};
use ratatui::text::Span;
use regex::Regex;
use syntect::easy::HighlightLines;
use syntect::highlighting::Theme;
use syntect::parsing::{SyntaxReference, SyntaxSet};

use crate::git::{FileDiff, Hunk};
use crate::theme;

// CRLF / CR / LF のいずれも 1 つの改行境界として扱う。
// `str::lines` は CR 単独を認識しないので、明示的に regex で splitting する。
static LINE_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\r\n|\r|\n").expect("valid line-ending regex"));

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
    // 通常のファイルは拡張子で照合する。両方外れたときだけ alias 表を通す。
    // two-face が将来 native 対応した場合に直接照合が優先されるよう、alias は最後にする。
    fn syntax_for_path(&self, path: &str) -> Option<&SyntaxReference> {
        let path = Path::new(path);
        let file_name = path.file_name().and_then(|name| name.to_str());
        let extension = path.extension().and_then(|ext| ext.to_str());
        file_name
            .and_then(|name| self.syntaxes.find_syntax_by_extension(name))
            .or_else(|| extension.and_then(|ext| self.syntaxes.find_syntax_by_extension(ext)))
            .or_else(|| {
                extension
                    .and_then(alias_extension)
                    .and_then(|ext| self.syntaxes.find_syntax_by_extension(ext))
            })
    }

    // old_content / new_content が渡された側は、hunk 直前まで parse を回して
    // 「そのファイルの中で今どの構文状態にいるか」を反映した状態で hunk 内を
    // ハイライトする。渡されなかった側 (追加ファイルの old 側や、ファイル読取に
    // 失敗した側) は hunk 単位に new/old 独立のハイライタを走らせる分離モードへ
    // フォールバックする。
    pub fn highlight_file(
        &self,
        file: &FileDiff,
        old_content: Option<&str>,
        new_content: Option<&str>,
    ) -> FileHighlight {
        let emphasis: Vec<_> = file.hunks.iter().map(emphasis_ranges).collect();
        let total: usize = file.hunks.iter().map(|h| h.lines.len()).sum();
        let syntax = self.syntax_for_path(&file.path);
        let Some(syntax) = syntax.filter(|_| total <= MAX_LINES) else {
            return FileHighlight {
                lines: None,
                emphasis,
            };
        };

        let old_cache = old_content
            .map(|c| self.build_line_cache(c, syntax, max_lineno(file, |l| l.old_lineno)));
        let new_cache = new_content
            .map(|c| self.build_line_cache(c, syntax, max_lineno(file, |l| l.new_lineno)));

        let lines = file
            .hunks
            .iter()
            .map(|hunk| {
                self.highlight_hunk(hunk, syntax, old_cache.as_deref(), new_cache.as_deref())
            })
            .collect();
        FileHighlight {
            lines: Some(lines),
            emphasis,
        }
    }

    // hunk 直前までパースした状態を反映した cache が両側揃っていれば line number で
    // 直接引く。片側でも欠けた hunk は、その hunk だけ per-hunk の isolated stream で
    // 塗り、少なくとも -/+ の相互汚染は起こさない。
    fn highlight_hunk(
        &self,
        hunk: &Hunk,
        syntax: &SyntaxReference,
        old_cache: Option<&[Option<StyledLine>]>,
        new_cache: Option<&[Option<StyledLine>]>,
    ) -> Vec<StyledLine> {
        let can_use_cache = old_cache.is_some() && new_cache.is_some();
        let mut fallback_old = HighlightLines::new(syntax, &self.theme);
        let mut fallback_new = HighlightLines::new(syntax, &self.theme);
        hunk.lines
            .iter()
            .map(|line| {
                if can_use_cache && let Some(styled) = cache_lookup(line, old_cache, new_cache) {
                    return styled;
                }
                let text = format!("{}\n", line.content);
                let ranges = match line.origin {
                    '-' => fallback_old.highlight_line(&text, &self.syntaxes),
                    '+' => fallback_new.highlight_line(&text, &self.syntaxes),
                    _ => {
                        let _ = fallback_old.highlight_line(&text, &self.syntaxes);
                        fallback_new.highlight_line(&text, &self.syntaxes)
                    }
                };
                match ranges {
                    Ok(ranges) => ranges_to_styled(&ranges),
                    Err(_) => vec![(Color::Reset, line.content.clone())],
                }
            })
            .collect()
    }

    // content の先頭から max_line 行までを parse し、`Vec<Option<StyledLine>>` を
    // 返す。index i (0-origin) が i+1 行目に対応。max_line を超えた行は入れない。
    // ファイルが max_line より短ければ Vec も短くなり、はみ出した lookup は None。
    fn build_line_cache(
        &self,
        content: &str,
        syntax: &SyntaxReference,
        max_line: u32,
    ) -> Vec<Option<StyledLine>> {
        if max_line == 0 {
            return Vec::new();
        }
        // diff line の content は tab を 4 空白に正規化ずみなので合わせる。
        // これで file 側 styled line の byte 位置が hunk 行と一致する。
        let normalized = content.replace('\t', "    ");
        let mut hl = HighlightLines::new(syntax, &self.theme);
        let mut cache = Vec::with_capacity(max_line as usize);
        // LINE_END で split すると terminator は落ち、行本文だけが取れる。
        // syntect は extra_newlines 前提で `\n` 終端を期待するので、こちらで
        // 明示的に付け直す。CRLF / CR / LF の違いは syntax highlight には
        // 影響しないため LF に統一する。
        for (idx, body) in LINE_END.split(&normalized).enumerate() {
            if idx as u32 >= max_line {
                break;
            }
            let text = format!("{body}\n");
            let ranges = match hl.highlight_line(&text, &self.syntaxes) {
                Ok(r) => r,
                Err(_) => break,
            };
            cache.push(Some(ranges_to_styled(&ranges)));
        }
        cache
    }
}

// 拡張子 → 代替 syntax の extension key を返す。
// two-face の SyntaxSet に直接載っていないが、実質的に既存 syntax で読める形式を吸収する。
// JSON 変種 (jsonc / json5 / jsonl / ndjson) に JavaScript を選ぶのは、`//` / `/* */`
// コメント、trailing comma、単一引用符を許し、相性が最も良いため。
// jsx を TypeScriptReact へ寄せるのは、JavaScript syntax が JSX を解さず、閉じタグの
// `/` を正規表現の開始と読んで以降の行まで色を崩すため。TSX は JSX の上位集合である。
fn alias_extension(extension: &str) -> Option<&'static str> {
    match extension {
        "mjs" | "cjs" | "jsonc" | "json5" | "jsonl" | "ndjson" => Some("js"),
        "jsx" => Some("tsx"),
        _ => None,
    }
}

fn ranges_to_styled(ranges: &[(syntect::highlighting::Style, &str)]) -> StyledLine {
    ranges
        .iter()
        .map(|(style, text)| {
            let fg = style.foreground;
            (
                Color::Rgb(fg.r, fg.g, fg.b),
                // 元入力に CRLF 由来の \r が残っていても display に漏らさない。
                text.trim_end_matches(['\n', '\r']).to_string(),
            )
        })
        .filter(|(_, text)| !text.is_empty())
        .collect()
}

fn cache_lookup(
    line: &crate::git::DiffLine,
    old_cache: Option<&[Option<StyledLine>]>,
    new_cache: Option<&[Option<StyledLine>]>,
) -> Option<StyledLine> {
    let pick = |cache: Option<&[Option<StyledLine>]>, lineno: Option<u32>| {
        let cache = cache?;
        let idx = (lineno? as usize).checked_sub(1)?;
        cache.get(idx)?.clone()
    };
    match line.origin {
        '-' => pick(old_cache, line.old_lineno),
        '+' => pick(new_cache, line.new_lineno),
        _ => pick(new_cache, line.new_lineno).or_else(|| pick(old_cache, line.old_lineno)),
    }
}

fn max_lineno(file: &FileDiff, pick: fn(&crate::git::DiffLine) -> Option<u32>) -> u32 {
    file.hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter_map(pick)
        .max()
        .unwrap_or(0)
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

// Highlighter を bg thread に持ち出して非同期にハイライトするサービス。
// - request_tx にリクエストを積むと、worker thread が結果を result_rx に返す
// - reload 発生時は `bump_generation` で世代を上げ、古い generation の response
//   は破棄する (回線に残った stale な結果が新しい画面を上書きしないため)
// - `poll` は non-blocking で回収する。UI の tick と組み合わせて使う。
pub struct HighlightService {
    request_tx: mpsc::Sender<HighlightRequest>,
    result_rx: mpsc::Receiver<HighlightResult>,
    _worker: Option<thread::JoinHandle<()>>,
    in_flight: HashSet<usize>,
    generation: u64,
}

pub struct HighlightRequest {
    generation: u64,
    file_index: usize,
    path: String,
    diff: FileDiff,
    old_content: Option<Vec<u8>>,
    new_content: Option<Vec<u8>>,
}

pub struct HighlightResult {
    pub file_index: usize,
    pub path: String,
    pub highlight: FileHighlight,
    generation: u64,
}

impl HighlightService {
    pub fn spawn() -> Self {
        let highlighter = Arc::new(Highlighter::new());
        let (request_tx, request_rx) = mpsc::channel::<HighlightRequest>();
        let (result_tx, result_rx) = mpsc::channel::<HighlightResult>();
        let worker = thread::Builder::new()
            .name("miel-highlight".into())
            .spawn(move || {
                while let Ok(req) = request_rx.recv() {
                    let old_str = req
                        .old_content
                        .as_ref()
                        .map(|b| String::from_utf8_lossy(b).into_owned());
                    let new_str = req
                        .new_content
                        .as_ref()
                        .map(|b| String::from_utf8_lossy(b).into_owned());
                    let highlight = highlighter.highlight_file(
                        &req.diff,
                        old_str.as_deref(),
                        new_str.as_deref(),
                    );
                    let _ = result_tx.send(HighlightResult {
                        file_index: req.file_index,
                        path: req.path,
                        highlight,
                        generation: req.generation,
                    });
                }
            })
            .expect("spawn highlight worker");
        Self {
            request_tx,
            result_rx,
            _worker: Some(worker),
            in_flight: HashSet::new(),
            generation: 0,
        }
    }

    // 既発注 (in_flight) はスキップ。それ以外は worker へ投げる。
    pub fn request(
        &mut self,
        file_index: usize,
        path: String,
        diff: FileDiff,
        old_content: Option<Vec<u8>>,
        new_content: Option<Vec<u8>>,
    ) {
        if !self.in_flight.insert(file_index) {
            return;
        }
        let _ = self.request_tx.send(HighlightRequest {
            generation: self.generation,
            file_index,
            path,
            diff,
            old_content,
            new_content,
        });
    }

    // main loop で drain して溜まっている結果をすべて返す。
    // 現在の generation と一致しないものは stale として捨てる。
    pub fn drain_results(&mut self) -> Vec<HighlightResult> {
        let mut out = Vec::new();
        while let Ok(result) = self.result_rx.try_recv() {
            if result.generation != self.generation {
                continue;
            }
            self.in_flight.remove(&result.file_index);
            out.push(result);
        }
        out
    }

    // reload 時に呼ぶ。以後に届く古い結果は drain_results で捨てられる。
    pub fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight.clear();
    }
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
            ("web/app.mts", "TypeScript"),
            ("web/app.cts", "TypeScript"),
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

    // JSON 変種は two-face の SyntaxSet に直接無いため JavaScript へ alias する。
    // 一方 `.json` は Native の JSON syntax を優先する (alias に落ちない) こと。
    #[test]
    fn json_variants_alias_to_javascript_and_json_stays_native() {
        let highlighter = Highlighter::new();
        for path in [
            "tsconfig.jsonc",
            ".vscode/settings.jsonc",
            "config.json5",
            "logs/events.jsonl",
            "data/records.ndjson",
        ] {
            assert_eq!(
                highlighter
                    .syntax_for_path(path)
                    .map(|syntax| syntax.name.as_str()),
                Some("JavaScript"),
                "{path}"
            );
        }
        assert_eq!(
            highlighter
                .syntax_for_path("package.json")
                .map(|syntax| syntax.name.as_str()),
            Some("JSON"),
        );
    }

    // ES module / CommonJS を明示する拡張子は JavaScript、JSX は TypeScriptReact へ alias する。
    #[test]
    fn javascript_variants_alias_to_javascript_and_jsx_to_typescript_react() {
        let highlighter = Highlighter::new();
        for (path, expected) in [
            ("web/app.mjs", "JavaScript"),
            ("web/app.cjs", "JavaScript"),
            ("web/App.jsx", "TypeScriptReact"),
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

    // - 側で開いた壊れた state (未閉じ template literal) が + 側の
    // ハイライトに漏れ、直後のキーワードが string 色になる回帰を防ぐ。
    #[test]
    fn minus_side_state_does_not_leak_into_plus_side() {
        use crate::git::{FileDiff, FileStatus, Hunk, StageState};
        let file = FileDiff {
            path: "sample.ts".into(),
            old_path: None,
            status: FileStatus::Modified,
            stage: StageState::Unstaged,
            is_binary: false,
            hunks: vec![Hunk {
                header: "@@ -1,3 +1,3 @@".into(),
                lines: vec![
                    // - 行だけで backtick が閉じないので、そのままだと state が
                    // template literal のまま + 行へ流れ込む。
                    line('-', "const a = `unterminated"),
                    line('+', "interface Foo {}"),
                ],
            }],
        };
        let highlight = Highlighter::new().highlight_file(&file, None, None);
        let plus_spans = &highlight.lines.as_ref().unwrap()[0][1];
        let keyword_color = Color::Rgb(255, 123, 114);
        assert_eq!(
            plus_spans[0].0, keyword_color,
            "+ 側の `interface` が keyword 色でハイライトされること (spans={plus_spans:?})"
        );
    }

    // hunk がファイルの multi-line block comment の途中で始まっている場合、
    // 前置き parse なしでは hunk 行を「code」として色付けてしまう。
    // old/new content を渡した経路では、prefix を parse することで
    // 「今はコメントの中」という parser state を継承する。
    #[test]
    fn hunk_inside_a_multiline_comment_gets_comment_color_with_prefix() {
        use crate::git::{DiffLine, FileDiff, FileStatus, Hunk, StageState};
        // 1: /*
        // 2: const inside_comment = 1;   <- ここは comment のテキスト
        // 3: */
        // 4: const real_code = 2;
        // hunk は line 2 を書き換える。prefix parse ありなら `const` は
        // comment 色 (128 系のグレー)、無しなら keyword 色 (赤) になる。
        let old = "/*\nconst inside_comment = 1;\n*/\nconst real_code = 2;\n";
        let new = "/*\nconst inside_comment = 9;\n*/\nconst real_code = 2;\n";
        let file = FileDiff {
            path: "sample.ts".into(),
            old_path: None,
            status: FileStatus::Modified,
            stage: StageState::Unstaged,
            is_binary: false,
            hunks: vec![Hunk {
                header: "@@ -2,1 +2,1 @@".into(),
                lines: vec![
                    DiffLine {
                        origin: '-',
                        old_lineno: Some(2),
                        new_lineno: None,
                        content: "const inside_comment = 1;".into(),
                    },
                    DiffLine {
                        origin: '+',
                        old_lineno: None,
                        new_lineno: Some(2),
                        content: "const inside_comment = 9;".into(),
                    },
                ],
            }],
        };
        let hl = Highlighter::new();
        let keyword_color = Color::Rgb(255, 123, 114);
        let comment_color = Color::Rgb(139, 148, 158);

        let with_prefix = hl.highlight_file(&file, Some(old), Some(new));
        let plus_line = &with_prefix.lines.as_ref().unwrap()[0][1];
        assert_eq!(
            plus_line[0].0, comment_color,
            "prefix parse ありなら comment のテキストとして塗られる (spans={plus_line:?})"
        );

        let without_prefix = hl.highlight_file(&file, None, None);
        let plus_line = &without_prefix.lines.as_ref().unwrap()[0][1];
        assert_eq!(
            plus_line[0].0, keyword_color,
            "prefix parse 無しなら fresh state から始まり `const` は keyword 色 (spans={plus_line:?})"
        );
    }

    // CRLF や単独 CR を改行として扱えないと、prefix parse の行数がズレて
    // hunk 行が本来のファイル位置とは違う styled line に紐付いてしまう。
    // ここでは block comment を CRLF で組み、内側の hunk 行が comment 色で
    // 塗られることを確認する。
    #[test]
    fn crlf_and_cr_line_endings_are_recognised_by_prefix_parse() {
        use crate::git::{DiffLine, FileDiff, FileStatus, Hunk, StageState};
        // 1: /*  2: const inside_comment = 1;  3: */  4: const real = 2;
        // 1 行目は CRLF、2 行目は CR 単独、3 行目は LF で終える。
        let old = "/*\r\nconst inside_comment = 1;\r*/\nconst real = 2;\n";
        let new = "/*\r\nconst inside_comment = 9;\r*/\nconst real = 2;\n";
        let file = FileDiff {
            path: "sample.ts".into(),
            old_path: None,
            status: FileStatus::Modified,
            stage: StageState::Unstaged,
            is_binary: false,
            hunks: vec![Hunk {
                header: "@@ -2,1 +2,1 @@".into(),
                lines: vec![
                    DiffLine {
                        origin: '-',
                        old_lineno: Some(2),
                        new_lineno: None,
                        content: "const inside_comment = 1;".into(),
                    },
                    DiffLine {
                        origin: '+',
                        old_lineno: None,
                        new_lineno: Some(2),
                        content: "const inside_comment = 9;".into(),
                    },
                ],
            }],
        };
        let hl = Highlighter::new();
        let comment_color = Color::Rgb(139, 148, 158);
        let with_prefix = hl.highlight_file(&file, Some(old), Some(new));
        let plus_line = &with_prefix.lines.as_ref().unwrap()[0][1];
        assert_eq!(
            plus_line[0].0, comment_color,
            "CRLF / CR が改行として認識されないと lineno が 1 個ずれ、comment 色にならない (spans={plus_line:?})"
        );
        // 副検証: styled span の末尾に \r が残っていないこと。
        for (_, text) in plus_line {
            assert!(
                !text.contains('\r') && !text.contains('\n'),
                "styled span に生の改行が残っている: {text:?}"
            );
        }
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
