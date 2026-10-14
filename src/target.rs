// CLI で指定したレビュー対象を DiffTarget と session の識別子へ変換する。
use std::process::Command;

use anyhow::{Context, Result, bail};
use git2::{Oid, Repository};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::git::{self, DiffTarget};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewTarget {
    pub diff: DiffTarget,
    // TUI と review event に表示する指定。未コミット差分では None
    pub label: Option<String>,
    // session directory の prefix。未コミット差分では None とし、HEAD で識別する
    scope: Option<String>,
}

impl ReviewTarget {
    pub fn uncommitted() -> Self {
        Self {
            diff: DiffTarget::Uncommitted,
            label: None,
            scope: None,
        }
    }

    // `<rev>`、`<a>..<b>`、`<a>...<b>` を解釈する。省略した側は HEAD とする。
    pub fn parse(spec: &str) -> Result<Self> {
        if spec.trim().is_empty() {
            bail!("empty revision");
        }
        let or_head = |rev: &str| {
            if rev.is_empty() {
                "HEAD".to_string()
            } else {
                rev.to_string()
            }
        };
        let diff = if let Some((base, head)) = spec.split_once("...") {
            DiffTarget::Commits {
                base: or_head(base),
                head: or_head(head),
                merge_base: true,
            }
        } else if let Some((base, head)) = spec.split_once("..") {
            DiffTarget::Commits {
                base: or_head(base),
                head: or_head(head),
                merge_base: false,
            }
        } else {
            DiffTarget::WorkTree {
                base: spec.to_string(),
            }
        };
        Ok(Self {
            diff,
            label: Some(spec.to_string()),
            scope: Some(scope_key(&format!("rev:{spec}"))),
        })
    }

    // `gh pr view` で PR の base と head を取得する。miel 自身は fetch しない。
    pub fn pull_request(repo: &Repository, number: u64) -> Result<Self> {
        let workdir = repo.workdir().context("bare repository")?;
        let output = Command::new("gh")
            .args([
                "pr",
                "view",
                &number.to_string(),
                "--json",
                "baseRefOid,headRefOid",
            ])
            .current_dir(workdir)
            .output()
            .context("failed to run `gh`; install GitHub CLI to use --pr")?;
        if !output.status.success() {
            bail!(
                "gh pr view {number} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let refs: PullRequestRefs =
            serde_json::from_slice(&output.stdout).context("parse gh pr view output")?;
        Self::from_pull_request_refs(repo, number, &refs)
    }

    fn from_pull_request_refs(
        repo: &Repository,
        number: u64,
        refs: &PullRequestRefs,
    ) -> Result<Self> {
        let base = Oid::from_str(&refs.base_ref_oid).context("invalid PR base commit")?;
        let head = Oid::from_str(&refs.head_ref_oid).context("invalid PR head commit")?;
        if repo.find_commit(head).is_err() {
            bail!(
                "PR #{number} head {} is not in this repository; run `gh pr checkout {number}` first",
                short(head)
            );
        }
        if repo.find_commit(base).is_err() {
            bail!(
                "PR #{number} base {} is not in this repository; run `git fetch` first",
                short(base)
            );
        }
        // PR の head を checkout している (その先へ commit を積んでいる場合も含む) なら、
        // working tree まで含めてエージェントの修正を追えるようにする
        let checked_out = git::head_id(repo)
            .and_then(|id| Oid::from_str(&id).ok())
            .is_some_and(|current| {
                current == head || repo.graph_descendant_of(current, head).unwrap_or(false)
            });
        let diff = if checked_out {
            DiffTarget::WorkTree {
                base: base.to_string(),
            }
        } else {
            DiffTarget::Commits {
                base: base.to_string(),
                head: head.to_string(),
                merge_base: true,
            }
        };
        Ok(Self {
            diff,
            label: Some(format!("#{number}")),
            scope: Some(scope_key(&format!("pr:{number}"))),
        })
    }

    // session directory の prefix。未コミット差分では現在の HEAD を使う。
    pub fn session_scope(&self, repo: &Repository) -> Option<String> {
        match &self.scope {
            Some(scope) => Some(scope.clone()),
            None => git::head_id(repo),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestRefs {
    base_ref_oid: String,
    head_ref_oid: String,
}

// 40 桁の commit hash と衝突しないよう `range-` を付ける。
fn scope_key(source: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(source.as_bytes()));
    format!("range-{}", &digest[..16])
}

fn short(id: Oid) -> String {
    id.to_string()[..7].to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use git2::Signature;

    use super::*;

    fn commit(repo: &Repository, name: &str) -> Oid {
        fs::write(repo.workdir().unwrap().join(name), name).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new(name)).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = Signature::now("test", "test@example.com").unwrap();
        let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
        let parents: Vec<_> = parent.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, name, &tree, &parents)
            .unwrap()
    }

    fn refs(base: Oid, head: Oid) -> PullRequestRefs {
        PullRequestRefs {
            base_ref_oid: base.to_string(),
            head_ref_oid: head.to_string(),
        }
    }

    #[test]
    fn parse_distinguishes_single_rev_two_dot_and_three_dot() {
        assert_eq!(
            ReviewTarget::parse("main").unwrap().diff,
            DiffTarget::WorkTree {
                base: "main".into()
            }
        );
        assert_eq!(
            ReviewTarget::parse("main..feature").unwrap().diff,
            DiffTarget::Commits {
                base: "main".into(),
                head: "feature".into(),
                merge_base: false,
            }
        );
        assert_eq!(
            ReviewTarget::parse("main...").unwrap().diff,
            DiffTarget::Commits {
                base: "main".into(),
                head: "HEAD".into(),
                merge_base: true,
            }
        );
        assert_eq!(
            ReviewTarget::parse("..feature").unwrap().diff,
            DiffTarget::Commits {
                base: "HEAD".into(),
                head: "feature".into(),
                merge_base: false,
            }
        );
        assert!(ReviewTarget::parse("").is_err());
    }

    #[test]
    fn scope_follows_the_spec_text_and_never_looks_like_a_commit() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let main = ReviewTarget::parse("main").unwrap();
        let scope = main.session_scope(&repo).unwrap();
        assert!(scope.starts_with("range-"));
        assert_eq!(
            ReviewTarget::parse("main").unwrap().session_scope(&repo),
            Some(scope.clone())
        );
        assert_ne!(
            ReviewTarget::parse("main...").unwrap().session_scope(&repo),
            Some(scope)
        );
        assert_eq!(ReviewTarget::uncommitted().session_scope(&repo), None);
    }

    #[test]
    fn checked_out_pull_request_includes_the_working_tree() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let base = commit(&repo, "base.txt");
        let head = commit(&repo, "pr.txt");
        // PR head の先にエージェントが commit を積んでも checkout 中とみなす
        commit(&repo, "fix.txt");

        let target = ReviewTarget::from_pull_request_refs(&repo, 12, &refs(base, head)).unwrap();
        assert_eq!(
            target.diff,
            DiffTarget::WorkTree {
                base: base.to_string()
            }
        );
        assert_eq!(target.label.as_deref(), Some("#12"));
    }

    #[test]
    fn pull_request_not_checked_out_compares_commits() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let base = commit(&repo, "base.txt");
        let head = commit(&repo, "pr.txt");
        // HEAD を base へ戻し、PR head は別 branch 扱いにする
        repo.set_head_detached(base).unwrap();

        let target = ReviewTarget::from_pull_request_refs(&repo, 12, &refs(base, head)).unwrap();
        assert_eq!(
            target.diff,
            DiffTarget::Commits {
                base: base.to_string(),
                head: head.to_string(),
                merge_base: true,
            }
        );
    }

    #[test]
    fn pull_request_with_missing_head_suggests_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let base = commit(&repo, "base.txt");
        let missing = Oid::from_str("1234567890123456789012345678901234567890").unwrap();
        let err = ReviewTarget::from_pull_request_refs(&repo, 7, &refs(base, missing)).unwrap_err();
        assert!(err.to_string().contains("gh pr checkout 7"));
    }
}
