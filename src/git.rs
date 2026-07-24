use std::cell::RefCell;

use anyhow::{Context, Result};
use git2::{Delta, DiffFindOptions, DiffOptions, Repository};
use sha2::{Digest, Sha256};

#[derive(Clone)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub is_binary: bool,
    pub hunks: Vec<Hunk>,
}

pub fn open() -> Result<Repository> {
    Repository::discover(".").context("not in a git repository")
}

pub fn head_id(repo: &Repository) -> Option<String> {
    Some(repo.head().ok()?.target()?.to_string())
}

#[derive(Clone, Copy, PartialEq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Clone)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone)]
pub struct DiffLine {
    pub origin: char,
    pub old_lineno: Option<u32>,
    pub new_lineno: Option<u32>,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffView {
    All,
    Unstaged,
    Staged,
}

impl DiffView {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Unstaged,
            Self::Unstaged => Self::Staged,
            Self::Staged => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Unstaged => "unstaged",
            Self::Staged => "staged",
        }
    }

    pub fn empty_message(self) -> &'static str {
        match self {
            Self::All => "no uncommitted changes",
            Self::Unstaged => "no unstaged changes",
            Self::Staged => "no staged changes",
        }
    }
}

// 未コミットの全変更 (HEAD vs working tree + untracked) を集める。
pub fn collect_diff(repo: &Repository) -> Result<Vec<FileDiff>> {
    collect_diff_for(repo, DiffView::All)
}

pub fn collect_diff_for(repo: &Repository, view: DiffView) -> Result<Vec<FileDiff>> {
    let head_tree = match repo.head() {
        Ok(head) => Some(head.peel_to_tree()?),
        // unborn HEAD (コミットがまだない) は全ファイルが untracked 扱いになる
        Err(_) => None,
    };

    let mut opts = DiffOptions::new();
    if view != DiffView::Staged {
        opts.include_untracked(true)
            .recurse_untracked_dirs(true)
            .show_untracked_content(true);
    }
    let mut diff = match view {
        DiffView::All => {
            repo.diff_tree_to_workdir_with_index(head_tree.as_ref(), Some(&mut opts))?
        }
        DiffView::Unstaged => repo.diff_index_to_workdir(None, Some(&mut opts))?,
        DiffView::Staged => repo.diff_tree_to_index(head_tree.as_ref(), None, Some(&mut opts))?,
    };
    let mut find = DiffFindOptions::new();
    find.renames(true);
    // workdir 側の rename は「削除 + untracked」として現れる。
    if view != DiffView::Staged {
        find.for_untracked(true);
    }
    diff.find_similar(Some(&mut find))?;

    let files = RefCell::new(Vec::<FileDiff>::new());
    diff.foreach(
        &mut |delta, _| {
            files.borrow_mut().push(FileDiff {
                path: delta
                    .new_file()
                    .path()
                    .or_else(|| delta.old_file().path())
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                old_path: (delta.status() == Delta::Renamed)
                    .then(|| delta.old_file().path())
                    .flatten()
                    .map(|p| p.display().to_string()),
                status: file_status(delta.status()),
                is_binary: false,
                hunks: Vec::new(),
            });
            true
        },
        Some(&mut |_, _| {
            if let Some(file) = files.borrow_mut().last_mut() {
                file.is_binary = true;
            }
            true
        }),
        Some(&mut |_, hunk| {
            if let Some(file) = files.borrow_mut().last_mut() {
                file.hunks.push(Hunk {
                    header: String::from_utf8_lossy(hunk.header())
                        .trim_end()
                        .to_string(),
                    lines: Vec::new(),
                });
            }
            true
        }),
        Some(&mut |_, _, line| {
            let origin = line.origin();
            if matches!(origin, '+' | '-' | ' ')
                && let Some(file) = files.borrow_mut().last_mut()
                && let Some(hunk) = file.hunks.last_mut()
            {
                hunk.lines.push(DiffLine {
                    origin,
                    old_lineno: line.old_lineno(),
                    new_lineno: line.new_lineno(),
                    content: String::from_utf8_lossy(line.content())
                        .trim_end_matches('\n')
                        .replace('\t', "    "),
                });
            }
            true
        }),
    )?;

    Ok(files.into_inner())
}

// HEAD に対する現在の差分内容を識別する。index の状態は意図的に含めない。
#[allow(dead_code)] // M10 の Approve を実装するセクション 4・5 から使用する
pub fn diff_hash(repo: &Repository, files: &[FileDiff]) -> Result<String> {
    let mut files: Vec<&FileDiff> = files.iter().collect();
    files.sort_by(|a, b| (&a.path, a.old_path.as_deref()).cmp(&(&b.path, b.old_path.as_deref())));

    let workdir = repo.workdir().context("bare repository")?;
    let mut hasher = Sha256::new();
    for file in files {
        hash_field(&mut hasher, status_name(file.status).as_bytes());
        hash_field(&mut hasher, file.path.as_bytes());
        hash_field(
            &mut hasher,
            file.old_path.as_deref().unwrap_or_default().as_bytes(),
        );
        hash_field(&mut hasher, &[u8::from(file.is_binary)]);
        for hunk in &file.hunks {
            hash_field(&mut hasher, hunk.header.as_bytes());
            for line in &hunk.lines {
                hash_field(&mut hasher, &[line.origin as u8]);
                hash_field(
                    &mut hasher,
                    &line.old_lineno.unwrap_or_default().to_le_bytes(),
                );
                hash_field(
                    &mut hasher,
                    &line.new_lineno.unwrap_or_default().to_le_bytes(),
                );
                hash_field(&mut hasher, line.content.as_bytes());
            }
        }

        // UI 用の diff 行は tab などを正規化するため、worktree の実バイト列も
        // 入れて内容の異なる差分が同じ hash にならないようにする。
        let path = workdir.join(&file.path);
        if path.is_file() {
            hash_field(&mut hasher, &std::fs::read(path)?);
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn hash_field(hasher: &mut Sha256, value: &[u8]) {
    hasher.update(value.len().to_le_bytes());
    hasher.update(value);
}

fn status_name(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "added",
        FileStatus::Modified => "modified",
        FileStatus::Deleted => "deleted",
        FileStatus::Renamed => "renamed",
        FileStatus::Untracked => "untracked",
    }
}

fn file_status(delta: Delta) -> FileStatus {
    match delta {
        Delta::Added => FileStatus::Added,
        Delta::Deleted => FileStatus::Deleted,
        Delta::Renamed => FileStatus::Renamed,
        Delta::Untracked => FileStatus::Untracked,
        _ => FileStatus::Modified,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use git2::Signature;
    use tempfile::TempDir;

    use super::*;

    fn temp_repo() -> (TempDir, Repository) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        (dir, repo)
    }

    fn write(repo: &Repository, name: &str, content: &str) {
        fs::write(repo.workdir().unwrap().join(name), content).unwrap();
    }

    fn commit_all(repo: &Repository) {
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = Signature::now("test", "test@example.com").unwrap();
        let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
        let parents: Vec<_> = parent.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, "commit", &tree, &parents)
            .unwrap();
    }

    #[test]
    fn detects_modified_and_untracked() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        write(&repo, "a.txt", "two\n");
        write(&repo, "new.txt", "hi\n");

        let files = collect_diff(&repo).unwrap();
        assert_eq!(files.len(), 2);

        let a = files.iter().find(|f| f.path == "a.txt").unwrap();
        assert!(matches!(a.status, FileStatus::Modified));
        let origins: Vec<char> = a.hunks[0].lines.iter().map(|l| l.origin).collect();
        assert_eq!(origins, vec!['-', '+']);

        let new = files.iter().find(|f| f.path == "new.txt").unwrap();
        assert!(matches!(new.status, FileStatus::Untracked));
        assert_eq!(new.hunks[0].lines[0].content, "hi");
    }

    #[test]
    fn filters_staged_and_unstaged_changes() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "base\n");
        commit_all(&repo);

        write(&repo, "a.txt", "staged\n");
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.write().unwrap();
        write(&repo, "a.txt", "unstaged\n");
        write(&repo, "new.txt", "untracked\n");

        let staged = collect_diff_for(&repo, DiffView::Staged).unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].path, "a.txt");
        assert!(
            staged[0].hunks[0]
                .lines
                .iter()
                .any(|line| line.origin == '+' && line.content == "staged")
        );

        let unstaged = collect_diff_for(&repo, DiffView::Unstaged).unwrap();
        assert_eq!(unstaged.len(), 2);
        let a = unstaged.iter().find(|file| file.path == "a.txt").unwrap();
        assert!(
            a.hunks[0]
                .lines
                .iter()
                .any(|line| line.origin == '-' && line.content == "staged")
        );
        assert!(
            a.hunks[0]
                .lines
                .iter()
                .any(|line| line.origin == '+' && line.content == "unstaged")
        );
        assert!(
            unstaged
                .iter()
                .any(|file| file.path == "new.txt" && matches!(file.status, FileStatus::Untracked))
        );

        let all = collect_diff_for(&repo, DiffView::All).unwrap();
        let a = all.iter().find(|file| file.path == "a.txt").unwrap();
        assert!(
            a.hunks[0]
                .lines
                .iter()
                .any(|line| line.origin == '-' && line.content == "base")
        );
        assert!(
            a.hunks[0]
                .lines
                .iter()
                .any(|line| line.origin == '+' && line.content == "unstaged")
        );
    }

    #[test]
    fn diff_hash_ignores_index_state_but_tracks_content() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        write(&repo, "a.txt", "two\n");

        let files = collect_diff(&repo).unwrap();
        let before_index_change = diff_hash(&repo, &files).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let after_index_change = diff_hash(&repo, &collect_diff(&repo).unwrap()).unwrap();
        assert_eq!(after_index_change, before_index_change);

        write(&repo, "a.txt", "three\n");
        let changed = diff_hash(&repo, &collect_diff(&repo).unwrap()).unwrap();
        assert_ne!(changed, before_index_change);
    }

    #[test]
    fn diff_hash_distinguishes_add_delete_and_rename() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        let workdir = repo.workdir().unwrap();

        fs::remove_file(workdir.join("a.txt")).unwrap();
        let deleted = diff_hash(&repo, &collect_diff(&repo).unwrap()).unwrap();

        write(&repo, "a.txt", "one\n");
        write(&repo, "new.txt", "new\n");
        let added = diff_hash(&repo, &collect_diff(&repo).unwrap()).unwrap();

        fs::remove_file(workdir.join("new.txt")).unwrap();
        fs::rename(workdir.join("a.txt"), workdir.join("renamed.txt")).unwrap();
        let renamed = diff_hash(&repo, &collect_diff(&repo).unwrap()).unwrap();

        assert_ne!(deleted, added);
        assert_ne!(added, renamed);
        assert_ne!(renamed, deleted);
    }

    #[test]
    fn detects_rename() {
        let (_dir, repo) = temp_repo();
        write(&repo, "old.txt", "same content here\nacross lines\n");
        commit_all(&repo);
        let workdir = repo.workdir().unwrap();
        fs::rename(workdir.join("old.txt"), workdir.join("new.txt")).unwrap();

        let files = collect_diff(&repo).unwrap();
        assert_eq!(files.len(), 1);
        assert!(matches!(files[0].status, FileStatus::Renamed));
        assert_eq!(files[0].old_path.as_deref(), Some("old.txt"));
        assert_eq!(files[0].path, "new.txt");
    }
}
