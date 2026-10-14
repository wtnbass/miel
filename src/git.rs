use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use git2::{Delta, DiffFindOptions, DiffOptions, Oid, Repository, Status, StatusOptions};
use sha2::{Digest, Sha256};

#[derive(Clone)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub stage: StageState,
    pub is_binary: bool,
    pub hunks: Vec<Hunk>,
}

pub fn open() -> Result<Repository> {
    Repository::discover(".").context("not in a git repository")
}

pub fn head_id(repo: &Repository) -> Option<String> {
    Some(repo.head().ok()?.target()?.to_string())
}

// レビューする差分の指定。rev は reload のたびに解決し直し、HEAD の移動に追従する。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffTarget {
    // HEAD と working tree の未コミット差分
    Uncommitted,
    // merge-base(base, HEAD) と working tree の差分
    WorkTree {
        base: String,
    },
    // base と head の commit 間差分。merge_base なら merge-base(base, head) を起点にする
    Commits {
        base: String,
        head: String,
        merge_base: bool,
    },
}

// DiffTarget を解決した比較の両端。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    // old 側の commit。unborn HEAD の未コミット差分では None
    pub base: Option<Oid>,
    // new 側の commit。None なら working tree と比べる
    pub head: Option<Oid>,
}

pub fn resolve(repo: &Repository, target: &DiffTarget) -> Result<Resolved> {
    match target {
        DiffTarget::Uncommitted => Ok(Resolved {
            base: repo.head().ok().and_then(|head| head.target()),
            head: None,
        }),
        DiffTarget::WorkTree { base } => {
            let base = commit_id(repo, base)?;
            let head = commit_id(repo, "HEAD")?;
            Ok(Resolved {
                base: Some(merge_base(repo, base, head)?),
                head: None,
            })
        }
        DiffTarget::Commits {
            base,
            head,
            merge_base: use_merge_base,
        } => {
            let base = commit_id(repo, base)?;
            let head = commit_id(repo, head)?;
            let base = if *use_merge_base {
                merge_base(repo, base, head)?
            } else {
                base
            };
            Ok(Resolved {
                base: Some(base),
                head: Some(head),
            })
        }
    }
}

fn commit_id(repo: &Repository, spec: &str) -> Result<Oid> {
    let commit = repo
        .revparse_single(spec)
        .and_then(|object| object.peel_to_commit())
        .with_context(|| format!("unknown revision: {spec}"))?;
    Ok(commit.id())
}

fn merge_base(repo: &Repository, one: Oid, two: Oid) -> Result<Oid> {
    repo.merge_base(one, two)
        .with_context(|| format!("no merge base between {one} and {two}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageState {
    Unstaged,
    Partial,
    Staged,
    // working tree に未コミットの変更がない、または commit 間で比べている file
    Committed,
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

// base と new 側の差分を集める。new 側が working tree なら untracked も含める。
// unborn HEAD の未コミット差分は base がなく、全ファイルが untracked 扱いになる。
pub fn collect_diff(repo: &Repository, resolved: &Resolved) -> Result<Vec<FileDiff>> {
    let base_tree = resolved
        .base
        .map(|id| repo.find_commit(id).and_then(|commit| commit.tree()))
        .transpose()?;

    let mut diff = match resolved.head {
        None => {
            let mut opts = DiffOptions::new();
            opts.include_untracked(true)
                .recurse_untracked_dirs(true)
                .show_untracked_content(true);
            repo.diff_tree_to_workdir_with_index(base_tree.as_ref(), Some(&mut opts))?
        }
        Some(head) => {
            let head_tree = repo.find_commit(head)?.tree()?;
            repo.diff_tree_to_tree(base_tree.as_ref(), Some(&head_tree), None)?
        }
    };
    let mut find = DiffFindOptions::new();
    find.renames(true).for_untracked(true);
    // workdir 側の rename は「削除 + untracked」として現れる。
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
                stage: StageState::Committed,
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
                        // CRLF / CR / LF いずれの改行も末尾から除いておく。
                        // 残ると diff 行末に生の \r が残って画面に化けて出る。
                        .trim_end_matches(['\n', '\r'])
                        .replace('\t', "    "),
                });
            }
            true
        }),
    )?;

    let mut files = files.into_inner();
    // index の状態は working tree と比べるときだけ意味を持つ
    if resolved.head.is_none() {
        annotate_stage_state(repo, &mut files)?;
    }
    Ok(files)
}

// base に対する現在の差分内容を識別する。index の状態は意図的に含めない。
pub fn diff_hash(repo: &Repository, resolved: &Resolved, files: &[FileDiff]) -> Result<String> {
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

        // UI 用の diff 行は tab などを正規化するため、new 側の実バイト列も
        // 入れて内容の異なる差分が同じ hash にならないようにする。
        match resolved.head {
            None => {
                let path = workdir.join(&file.path);
                if path.is_file() {
                    hash_field(&mut hasher, &std::fs::read(path)?);
                }
            }
            Some(head) => {
                if let Some(content) = blob_content(repo, Some(head), &file.path) {
                    hash_field(&mut hasher, &content);
                }
            }
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

// worktree にある現在のファイル全体を index へ追加する。
// 削除と rename は、対応する古い path を index から除去する。
pub fn stage_file(repo: &Repository, file: &FileDiff) -> Result<()> {
    let mut index = repo.index()?;
    let workdir = repo.workdir().context("bare repository")?;
    if std::fs::symlink_metadata(workdir.join(&file.path)).is_ok() {
        index.add_path(Path::new(&file.path))?;
    } else {
        remove_index_path(&mut index, &file.path)?;
    }
    if let Some(old_path) = &file.old_path {
        remove_index_path(&mut index, old_path)?;
    }
    index.write()?;
    Ok(())
}

// HEAD の内容で対象 path の index entry を置き換える。
// unborn HEAD では target を None にして、staged された新規 entry を取り除く。
pub fn unstage_file(repo: &Repository, file: &FileDiff) -> Result<()> {
    let target = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
    let mut paths = vec![file.path.as_str()];
    if let Some(old_path) = &file.old_path {
        paths.push(old_path);
    }
    repo.reset_default(target.as_ref().map(|commit| commit.as_object()), paths)?;
    Ok(())
}

// diff の `-` 側 / context 側の line number が指すファイル本体 (base の blob) を取り出す。
// 追加・untracked や unborn HEAD ではその path の blob が無く、Some を返せない。
pub fn old_side_content(repo: &Repository, resolved: &Resolved, path: &str) -> Option<Vec<u8>> {
    blob_content(repo, resolved.base, path)
}

// diff の `+` 側 / context 側の line number が指すファイル本体 (working tree または head の blob) を取り出す。
// 削除ずみや symlink・非通常ファイルでは Some を返せない。
pub fn new_side_content(repo: &Repository, resolved: &Resolved, path: &str) -> Option<Vec<u8>> {
    match resolved.head {
        None => std::fs::read(repo.workdir()?.join(path)).ok(),
        Some(head) => blob_content(repo, Some(head), path),
    }
}

fn blob_content(repo: &Repository, commit: Option<Oid>, path: &str) -> Option<Vec<u8>> {
    let tree = repo.find_commit(commit?).ok()?.tree().ok()?;
    let entry = tree.get_path(Path::new(path)).ok()?;
    let object = entry.to_object(repo).ok()?;
    let blob = object.as_blob()?;
    Some(blob.content().to_vec())
}

fn remove_index_path(index: &mut git2::Index, path: &str) -> Result<()> {
    let path = Path::new(path);
    if index.get_path(path, 0).is_some() {
        index.remove_path(path)?;
    }
    Ok(())
}

fn annotate_stage_state(repo: &Repository, files: &mut [FileDiff]) -> Result<()> {
    const INDEX: Status = Status::INDEX_NEW
        .union(Status::INDEX_MODIFIED)
        .union(Status::INDEX_DELETED)
        .union(Status::INDEX_RENAMED)
        .union(Status::INDEX_TYPECHANGE);
    const WORKTREE: Status = Status::WT_MODIFIED
        .union(Status::WT_NEW)
        .union(Status::WT_DELETED)
        .union(Status::WT_RENAMED)
        .union(Status::WT_TYPECHANGE);

    let statuses = repo.statuses(Some(
        StatusOptions::new()
            .include_untracked(true)
            .recurse_untracked_dirs(true),
    ))?;
    let by_path: HashMap<String, Status> = statuses
        .iter()
        .filter_map(|entry| Some((entry.path().ok()?.to_string(), entry.status())))
        .collect();

    for file in files {
        let Some(status) = by_path.get(&file.path) else {
            continue;
        };
        file.stage = match (status.intersects(INDEX), status.intersects(WORKTREE)) {
            (true, true) => StageState::Partial,
            (true, false) => StageState::Staged,
            (false, _) => StageState::Unstaged,
        };
    }
    Ok(())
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

    fn uncommitted(repo: &Repository) -> Vec<FileDiff> {
        collect_diff(repo, &resolve(repo, &DiffTarget::Uncommitted).unwrap()).unwrap()
    }

    fn uncommitted_hash(repo: &Repository) -> String {
        let resolved = resolve(repo, &DiffTarget::Uncommitted).unwrap();
        diff_hash(repo, &resolved, &collect_diff(repo, &resolved).unwrap()).unwrap()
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

        let files = uncommitted(&repo);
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
    fn collects_all_changes_and_annotates_partial_state() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "base\n");
        commit_all(&repo);

        write(&repo, "a.txt", "staged\n");
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.write().unwrap();
        write(&repo, "a.txt", "unstaged\n");
        write(&repo, "new.txt", "untracked\n");

        let all = uncommitted(&repo);
        assert_eq!(all.len(), 2);
        let a = all.iter().find(|file| file.path == "a.txt").unwrap();
        assert_eq!(a.stage, StageState::Partial);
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
        let new = all.iter().find(|file| file.path == "new.txt").unwrap();
        assert_eq!(new.status, FileStatus::Untracked);
        assert_eq!(new.stage, StageState::Unstaged);
    }

    #[test]
    fn stages_modified_and_untracked_files() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "base\n");
        commit_all(&repo);
        write(&repo, "a.txt", "modified\n");
        write(&repo, "new.txt", "new\n");

        let files = uncommitted(&repo);
        stage_file(
            &repo,
            files.iter().find(|file| file.path == "a.txt").unwrap(),
        )
        .unwrap();
        stage_file(
            &repo,
            files.iter().find(|file| file.path == "new.txt").unwrap(),
        )
        .unwrap();

        let staged = uncommitted(&repo);
        assert_eq!(staged.len(), 2);
        assert!(staged.iter().all(|file| file.stage == StageState::Staged));
        assert!(
            staged
                .iter()
                .any(|file| file.path == "new.txt" && file.status == FileStatus::Added)
        );
    }

    #[test]
    fn stages_deleted_and_renamed_files() {
        let (_dir, repo) = temp_repo();
        write(&repo, "deleted.txt", "delete me\n");
        write(&repo, "old.txt", "rename me with enough content\n");
        commit_all(&repo);
        let workdir = repo.workdir().unwrap();
        fs::remove_file(workdir.join("deleted.txt")).unwrap();
        fs::rename(workdir.join("old.txt"), workdir.join("new.txt")).unwrap();

        let files = uncommitted(&repo);
        for file in &files {
            stage_file(&repo, file).unwrap();
        }

        let staged = uncommitted(&repo);
        assert!(staged.iter().all(|file| file.stage == StageState::Staged));
        assert!(
            staged
                .iter()
                .any(|file| file.path == "deleted.txt" && file.status == FileStatus::Deleted)
        );
        assert!(staged.iter().any(|file| {
            file.path == "new.txt"
                && file.old_path.as_deref() == Some("old.txt")
                && file.status == FileStatus::Renamed
        }));
    }

    #[test]
    fn unstages_modified_added_deleted_and_renamed_files() {
        let (_dir, repo) = temp_repo();
        write(&repo, "modified.txt", "base\n");
        write(&repo, "deleted.txt", "delete me\n");
        write(&repo, "old.txt", "rename me with enough content\n");
        commit_all(&repo);

        write(&repo, "modified.txt", "changed\n");
        write(&repo, "added.txt", "new\n");
        let workdir = repo.workdir().unwrap();
        fs::remove_file(workdir.join("deleted.txt")).unwrap();
        fs::rename(workdir.join("old.txt"), workdir.join("new.txt")).unwrap();

        for file in &uncommitted(&repo) {
            stage_file(&repo, file).unwrap();
        }
        let staged = uncommitted(&repo);
        assert!(staged.iter().all(|file| file.stage == StageState::Staged));

        for file in &staged {
            unstage_file(&repo, file).unwrap();
        }
        let unstaged = uncommitted(&repo);
        assert_eq!(unstaged.len(), 4);
        assert!(
            unstaged
                .iter()
                .all(|file| file.stage == StageState::Unstaged)
        );
    }

    #[test]
    fn diff_hash_ignores_index_state_but_tracks_content() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        write(&repo, "a.txt", "two\n");

        let before_index_change = uncommitted_hash(&repo);
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let after_index_change = uncommitted_hash(&repo);
        assert_eq!(after_index_change, before_index_change);

        write(&repo, "a.txt", "three\n");
        let changed = uncommitted_hash(&repo);
        assert_ne!(changed, before_index_change);
    }

    #[test]
    fn diff_hash_distinguishes_add_delete_and_rename() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        let workdir = repo.workdir().unwrap();

        fs::remove_file(workdir.join("a.txt")).unwrap();
        let deleted = uncommitted_hash(&repo);

        write(&repo, "a.txt", "one\n");
        write(&repo, "new.txt", "new\n");
        let added = uncommitted_hash(&repo);

        fs::remove_file(workdir.join("new.txt")).unwrap();
        fs::rename(workdir.join("a.txt"), workdir.join("renamed.txt")).unwrap();
        let renamed = uncommitted_hash(&repo);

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

        let files = uncommitted(&repo);
        assert_eq!(files.len(), 1);
        assert!(matches!(files[0].status, FileStatus::Renamed));
        assert_eq!(files[0].old_path.as_deref(), Some("old.txt"));
        assert_eq!(files[0].path, "new.txt");
    }

    fn checkout_new_branch(repo: &Repository, name: &str) {
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        repo.branch(name, &head, false).unwrap();
        repo.set_head(&format!("refs/heads/{name}")).unwrap();
    }

    fn paths(files: &[FileDiff]) -> Vec<&str> {
        let mut paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        paths.sort();
        paths
    }

    #[test]
    fn work_tree_target_includes_commits_since_merge_base_and_uncommitted_changes() {
        let (_dir, repo) = temp_repo();
        write(&repo, "base.txt", "base\n");
        commit_all(&repo);
        let base_branch = repo.head().unwrap().shorthand().unwrap().to_string();
        checkout_new_branch(&repo, "feature");
        write(&repo, "committed.txt", "committed\n");
        commit_all(&repo);
        write(&repo, "base.txt", "edited\n");
        write(&repo, "untracked.txt", "new\n");

        let target = DiffTarget::WorkTree { base: base_branch };
        let resolved = resolve(&repo, &target).unwrap();
        assert!(resolved.head.is_none());
        let files = collect_diff(&repo, &resolved).unwrap();
        assert_eq!(
            paths(&files),
            vec!["base.txt", "committed.txt", "untracked.txt"]
        );
        let committed = files.iter().find(|f| f.path == "committed.txt").unwrap();
        assert_eq!(committed.stage, StageState::Committed);
        let edited = files.iter().find(|f| f.path == "base.txt").unwrap();
        assert_eq!(edited.stage, StageState::Unstaged);

        // 新しい commit は再解決で同じ範囲に入り、merge-base は動かない
        commit_all(&repo);
        let after_commit = resolve(&repo, &target).unwrap();
        assert_eq!(after_commit.base, resolved.base);
        let files = collect_diff(&repo, &after_commit).unwrap();
        assert_eq!(
            paths(&files),
            vec!["base.txt", "committed.txt", "untracked.txt"]
        );
        assert!(files.iter().all(|f| f.stage == StageState::Committed));
    }

    #[test]
    fn commit_targets_compare_trees_with_and_without_merge_base() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        let main = repo.head().unwrap().shorthand().unwrap().to_string();
        checkout_new_branch(&repo, "feature");
        write(&repo, "feature.txt", "feature\n");
        commit_all(&repo);
        // main を先へ進め、two-dot と three-dot で結果が分かれるようにする
        repo.set_head(&format!("refs/heads/{main}")).unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write(&repo, "main.txt", "main\n");
        commit_all(&repo);
        // working tree の変更は commit 間比較に含めない
        write(&repo, "dirty.txt", "dirty\n");

        let three_dot = resolve(
            &repo,
            &DiffTarget::Commits {
                base: main.clone(),
                head: "feature".into(),
                merge_base: true,
            },
        )
        .unwrap();
        let files = collect_diff(&repo, &three_dot).unwrap();
        assert_eq!(paths(&files), vec!["feature.txt"]);
        assert!(files.iter().all(|f| f.stage == StageState::Committed));

        let two_dot = resolve(
            &repo,
            &DiffTarget::Commits {
                base: main,
                head: "feature".into(),
                merge_base: false,
            },
        )
        .unwrap();
        let files = collect_diff(&repo, &two_dot).unwrap();
        assert_eq!(paths(&files), vec!["feature.txt", "main.txt"]);
        let removed = files.iter().find(|f| f.path == "main.txt").unwrap();
        assert_eq!(removed.status, FileStatus::Deleted);

        // new 側は working tree ではなく head commit の blob を読む
        assert_eq!(
            new_side_content(&repo, &three_dot, "feature.txt").as_deref(),
            Some(b"feature\n".as_slice())
        );
        assert_eq!(new_side_content(&repo, &three_dot, "dirty.txt"), None);
        assert_eq!(
            old_side_content(&repo, &two_dot, "main.txt").as_deref(),
            Some(b"main\n".as_slice())
        );
    }

    #[test]
    fn commit_target_hash_uses_head_blobs_instead_of_working_tree() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        write(&repo, "a.txt", "two\n");
        commit_all(&repo);
        let target = DiffTarget::Commits {
            base: "HEAD~1".into(),
            head: "HEAD".into(),
            merge_base: false,
        };
        let resolved = resolve(&repo, &target).unwrap();
        let files = collect_diff(&repo, &resolved).unwrap();
        let before = diff_hash(&repo, &resolved, &files).unwrap();
        write(&repo, "a.txt", "dirty\n");
        assert_eq!(diff_hash(&repo, &resolved, &files).unwrap(), before);
    }

    #[test]
    fn resolve_reports_unknown_revisions() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        let err = resolve(
            &repo,
            &DiffTarget::WorkTree {
                base: "no-such-branch".into(),
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("no-such-branch"));
    }
}
