// review event 本文を組み立てる。session dir への書き出しは呼び出し側が担う。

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

// 未コミット差分以外をレビューしているときの比較対象。
pub struct Target<'a> {
    // CLI で指定した rev、range、または `#<PR 番号>`
    pub label: &'a str,
    // new 側が working tree なら true、commit なら false
    pub work_tree: bool,
}

pub fn render_review(
    generation: u64,
    session_id: &str,
    round: u32,
    target: Option<&Target>,
    entries: &[Entry],
) -> String {
    let has_previous = round > 1;
    let mut out =
        format!("---\nmiel-event: review\nsession: {session_id}\ngeneration: {generation}\n");
    if let Some(target) = target {
        out.push_str(&format!("target: {}\n", target.label));
    }
    out.push_str(&format!(
        "round: {round}\n---\n\n# Review (round {round})\n"
    ));
    if let Some(target) = target {
        let scope = if target.work_tree {
            "commits since the merge base and uncommitted changes"
        } else {
            "commits only; uncommitted changes are not shown"
        };
        out.push_str(&format!("\nTarget: `{}` ({scope})\n", target.label));
    }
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
        out.push_str("\nPrevious review rounds are preserved in the session directory.\n");
    }
    out.push_str(match target {
        None => "\nDo not stage or commit changes while addressing this review.\n",
        Some(Target {
            work_tree: true, ..
        }) => "\nYou may commit while addressing this review; new commits stay in the reviewed range.\n",
        Some(Target {
            work_tree: false, ..
        }) => "\nOnly committed changes are reviewed. Commit your fixes so they appear in the reviewed range.\n",
    });
    out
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
        let text = render_review(9, "session-1", 2, None, &entries);
        assert!(text.starts_with(
            "---\nmiel-event: review\nsession: session-1\ngeneration: 9\nround: 2\n---\n\n# Review (round 2)\n"
        ));
        assert!(text.contains("\n## src/a.rs\n"));
        assert!(text.contains("\n### src/a.rs:42-43 {#comment-7}\n"));
        assert!(text.contains("```diff\n+foo\n+bar\n```"));
        assert!(text.contains("> fix this\n> and that\n"));
        assert!(text.contains("Previous review rounds"));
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
        let text = render_review(9, "session-1", 2, None, &entries);
        assert!(text.contains("### src/a.rs (whole file) — carried over from round 1"));
        assert!(text.contains("> このファイルを分割する"));
        assert!(text.contains("Previous review rounds are preserved in the session directory."));
    }

    #[test]
    fn round_1_does_not_reference_previous() {
        let entries = vec![entry("a", "one")];
        let text = render_review(1, "session-1", 1, None, &entries);
        assert!(!text.contains("Previous review rounds"));
    }

    #[test]
    fn range_target_is_recorded_and_allows_commits() {
        let entries = vec![entry("a", "one")];
        let target = Target {
            label: "main",
            work_tree: true,
        };
        let text = render_review(3, "session-1", 1, Some(&target), &entries);
        assert!(text.starts_with(
            "---\nmiel-event: review\nsession: session-1\ngeneration: 3\ntarget: main\nround: 1\n---\n"
        ));
        assert!(text.contains("Target: `main` (commits since the merge base"));
        assert!(text.contains("You may commit while addressing this review"));
        assert!(!text.contains("Do not stage or commit"));

        let commits = Target {
            label: "main...feature",
            work_tree: false,
        };
        let text = render_review(3, "session-1", 1, Some(&commits), &entries);
        assert!(text.contains("Commit your fixes so they appear in the reviewed range."));
    }

    #[test]
    fn uncommitted_review_keeps_the_no_commit_instruction() {
        let entries = vec![entry("a", "one")];
        let text = render_review(1, "session-1", 1, None, &entries);
        assert!(!text.contains("target:"));
        assert!(text.contains("Do not stage or commit changes while addressing this review."));
    }
}
