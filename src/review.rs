use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

// レビューファイルの 1 コメント分。並び順は呼び出し側 (app) が決める
pub struct Entry {
    pub id: u64,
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

// review.md をローテーションして最新レビューを書き出す。
pub fn write_review(
    miel_dir: &Path,
    generation: u64,
    session_id: &str,
    round: u32,
    entries: &[Entry],
) -> Result<PathBuf> {
    fs::create_dir_all(miel_dir)?;
    rotate(miel_dir)?;
    let has_previous = miel_dir.join("review.1.md").exists();
    let path = miel_dir.join("review.md");
    fs::write(
        &path,
        render(generation, session_id, round, entries, has_previous),
    )?;
    Ok(path)
}

fn render(
    generation: u64,
    session_id: &str,
    round: u32,
    entries: &[Entry],
    has_previous: bool,
) -> String {
    let mut out = format!(
        "---\nmiel-event: review\nsession: {session_id}\ngeneration: {generation}\nround: {round}\n---\n\n# Review (round {round})\n"
    );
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
            (None, _) => format!("### {} (whole file)", entry.path),
        };
        if entry.outdated {
            heading.push_str(" — outdated (target lines not found in current diff)");
        }
        if let Some(from) = entry.carried_from {
            heading.push_str(&format!(" — carried over from round {from}"));
        }
        heading.push_str(&format!(" {{#comment-{}}}", entry.id));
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
        out.push_str("\nPrevious review rounds are preserved in the review history.\n");
    }
    out.push_str("\nDo not stage or commit changes while addressing this review.\n");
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
            id: 7,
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
        let text = render(9, "session-1", 2, &entries, false);
        assert!(text.starts_with(
            "---\nmiel-event: review\nsession: session-1\ngeneration: 9\nround: 2\n---\n\n# Review (round 2)\n"
        ));
        assert!(text.contains("\n## src/a.rs\n"));
        assert!(text.contains("\n### src/a.rs:42-43 {#comment-7}\n"));
        assert!(text.contains("```diff\n+foo\n+bar\n```"));
        assert!(text.contains("> fix this\n> and that\n"));
        assert!(!text.contains("Previous review rounds"));
        assert!(text.contains("Do not stage or commit changes while addressing this review."));
    }

    #[test]
    fn renders_file_comment_and_markers() {
        let entries = vec![Entry {
            id: 8,
            path: "src/a.rs".into(),
            lines: None,
            snippet: None,
            body: "このファイルを分割する".into(),
            carried_from: Some(1),
            outdated: false,
        }];
        let text = render(9, "session-1", 2, &entries, true);
        assert!(text.contains("### src/a.rs (whole file) — carried over from round 1"));
        assert!(text.contains("> このファイルを分割する"));
        assert!(text.contains("Previous review rounds are preserved in the review history."));
    }

    #[test]
    fn rotation_shifts_old_reviews() {
        let dir = tempfile::tempdir().unwrap();
        write_review(dir.path(), 1, "session-1", 1, &[entry("a", "one")]).unwrap();
        write_review(dir.path(), 2, "session-1", 2, &[entry("a", "two")]).unwrap();
        write_review(dir.path(), 3, "session-1", 3, &[entry("a", "three")]).unwrap();

        let latest = fs::read_to_string(dir.path().join("review.md")).unwrap();
        let one = fs::read_to_string(dir.path().join("review.1.md")).unwrap();
        let two = fs::read_to_string(dir.path().join("review.2.md")).unwrap();
        assert!(latest.contains("round 3"));
        assert!(one.contains("round 2"));
        assert!(two.contains("round 1"));
        assert!(latest.contains("Previous review rounds"));
    }
}
