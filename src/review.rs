use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

// レビューファイルの 1 コメント分。並び順は呼び出し側 (app) が決める
pub struct Entry {
    pub path: String,
    // マッチした行範囲 (new 側優先の行番号)。ファイル単位コメントや outdated では None
    pub lines: Option<(u32, u32)>,
    // 引用スニペット (origin + 内容)。ファイル単位コメントでは None
    pub snippet: Option<Vec<String>>,
    pub body: String,
    // 過去ラウンドからの持ち越しならそのラウンド番号
    pub carried_from: Option<u32>,
    pub outdated: bool,
}

// review.md をローテーションして最新レビューを書き出す (design doc 決定 10, 11)
pub fn write_review(mieru_dir: &Path, round: u32, entries: &[Entry]) -> Result<PathBuf> {
    fs::create_dir_all(mieru_dir)?;
    rotate(mieru_dir)?;
    let has_previous = mieru_dir.join("review.1.md").exists();
    let path = mieru_dir.join("review.md");
    fs::write(&path, render(round, entries, has_previous))?;
    Ok(path)
}

fn render(round: u32, entries: &[Entry], has_previous: bool) -> String {
    let mut out = format!("# Review (round {round})\n");
    let mut current_path: Option<&str> = None;
    for entry in entries {
        if current_path != Some(entry.path.as_str()) {
            out.push_str(&format!("\n## {}\n", entry.path));
            current_path = Some(entry.path.as_str());
        }

        let mut heading = match (&entry.snippet, entry.lines) {
            (Some(_), Some((start, end))) if start == end => {
                format!("### {}:{}", entry.path, start)
            }
            (Some(_), Some((start, end))) => format!("### {}:{}-{}", entry.path, start, end),
            (Some(_), None) => format!("### {}", entry.path),
            (None, _) => format!("### {} (ファイル全体)", entry.path),
        };
        if entry.outdated {
            heading.push_str(" — outdated(対象行が現在の diff に見つからない)");
        }
        if let Some(from) = entry.carried_from {
            heading.push_str(&format!(" — ラウンド {from} からの持ち越し"));
        }
        out.push_str(&format!("\n{heading}\n"));

        if let Some(snippet) = &entry.snippet {
            out.push_str("\n```diff\n");
            for line in snippet {
                out.push_str(line);
                out.push('\n');
            }
            out.push_str("```\n");
        }
        out.push('\n');
        for line in entry.body.lines() {
            out.push_str(&format!("> {line}\n"));
        }
    }

    out.push_str("\n---\n");
    if has_previous {
        out.push_str("\n過去のレビュー: @.mieru/review.1.md\n");
    }
    out.push_str("\n対応後もコミット・ステージはしないこと。レビューと承認は人間が行う。\n");
    out
}

// review.md → review.1.md → review.2.md → … (数字が大きいほど古い)
fn rotate(dir: &Path) -> Result<()> {
    if !dir.join("review.md").exists() {
        return Ok(());
    }
    let mut n = 1;
    while dir.join(format!("review.{n}.md")).exists() {
        n += 1;
    }
    while n > 1 {
        fs::rename(
            dir.join(format!("review.{}.md", n - 1)),
            dir.join(format!("review.{n}.md")),
        )?;
        n -= 1;
    }
    fs::rename(dir.join("review.md"), dir.join("review.1.md"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, body: &str) -> Entry {
        Entry {
            path: path.into(),
            lines: Some((42, 43)),
            snippet: Some(vec!["+foo".into(), "+bar".into()]),
            body: body.into(),
            carried_from: None,
            outdated: false,
        }
    }

    #[test]
    fn renders_sections_and_quotes() {
        let entries = vec![entry("src/a.rs", "fix this\nand that")];
        let text = render(2, &entries, false);
        assert!(text.starts_with("# Review (round 2)\n"));
        assert!(text.contains("\n## src/a.rs\n"));
        assert!(text.contains("\n### src/a.rs:42-43\n"));
        assert!(text.contains("```diff\n+foo\n+bar\n```"));
        assert!(text.contains("> fix this\n> and that\n"));
        assert!(!text.contains("過去のレビュー"));
        assert!(text.contains("対応後もコミット・ステージはしないこと"));
    }

    #[test]
    fn renders_file_comment_and_markers() {
        let entries = vec![Entry {
            path: "src/a.rs".into(),
            lines: None,
            snippet: None,
            body: "split this file".into(),
            carried_from: Some(1),
            outdated: false,
        }];
        let text = render(2, &entries, true);
        assert!(text.contains("### src/a.rs (ファイル全体) — ラウンド 1 からの持ち越し"));
        assert!(text.contains("過去のレビュー: @.mieru/review.1.md"));
    }

    #[test]
    fn rotation_shifts_old_reviews() {
        let dir = tempfile::tempdir().unwrap();
        write_review(dir.path(), 1, &[entry("a", "one")]).unwrap();
        write_review(dir.path(), 2, &[entry("a", "two")]).unwrap();
        write_review(dir.path(), 3, &[entry("a", "three")]).unwrap();

        let latest = fs::read_to_string(dir.path().join("review.md")).unwrap();
        let one = fs::read_to_string(dir.path().join("review.1.md")).unwrap();
        let two = fs::read_to_string(dir.path().join("review.2.md")).unwrap();
        assert!(latest.contains("round 3"));
        assert!(one.contains("round 2"));
        assert!(two.contains("round 1"));
        assert!(latest.contains("過去のレビュー"));
    }
}
