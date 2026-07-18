use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use git2::{Delta, DiffFindOptions, DiffOptions, ObjectType, Repository, Status, StatusOptions};

pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub stage: StageState,
    pub is_binary: bool,
    pub hunks: Vec<Hunk>,
}

// ファイル単位の承認状態。git index が台帳 (design doc 決定 4)
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StageState {
    Unstaged,
    Partial,
    Staged,
}

pub fn open() -> Result<Repository> {
    Repository::discover(".").context("not in a git repository")
}

pub fn head_id(repo: &Repository) -> Option<String> {
    Some(repo.head().ok()?.target()?.to_string())
}

pub fn has_staged_changes(repo: &Repository) -> Result<bool> {
    let head_tree = match repo.head() {
        Ok(head) => Some(head.peel_to_tree()?),
        Err(_) => None,
    };
    let diff = repo.diff_tree_to_index(head_tree.as_ref(), None, None)?;
    Ok(diff.deltas().len() > 0)
}

// staged な変更をコミットし、短縮ハッシュを返す (Approve = commit, design doc 決定 5)
pub fn commit(repo: &Repository, message: &str) -> Result<String> {
    let sig = repo
        .signature()
        .context("git user.name / user.email is not configured")?;
    let mut index = repo.index()?;
    let tree = repo.find_tree(index.write_tree()?)?;
    let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let oid = repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)?;
    Ok(oid.to_string().chars().take(7).collect())
}

#[derive(Clone, Copy, PartialEq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

pub struct Hunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

pub struct DiffLine {
    pub origin: char,
    pub old_lineno: Option<u32>,
    pub new_lineno: Option<u32>,
    pub content: String,
}

// 未コミットの全変更 (HEAD vs working tree + untracked) を集める (design doc 決定 3)。
pub fn collect_diff(repo: &Repository) -> Result<Vec<FileDiff>> {
    let head_tree = match repo.head() {
        Ok(head) => Some(head.peel_to_tree()?),
        // unborn HEAD (コミットがまだない) は全ファイルが untracked 扱いになる
        Err(_) => None,
    };

    let mut opts = DiffOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true);
    let mut diff = repo.diff_tree_to_workdir_with_index(head_tree.as_ref(), Some(&mut opts))?;
    // for_untracked: workdir 側の rename は「削除 + untracked」として現れるため
    diff.find_similar(Some(
        DiffFindOptions::new().renames(true).for_untracked(true),
    ))?;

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
                stage: StageState::Unstaged,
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

    let mut files = files.into_inner();
    annotate_stage_state(repo, &mut files)?;
    Ok(files)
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

// a キーのトグル: 完全に staged なら unstage、それ以外は全体を stage する
pub fn toggle_stage(repo: &Repository, file: &FileDiff) -> Result<()> {
    if file.stage == StageState::Staged {
        unstage(repo, file)
    } else {
        stage(repo, file)
    }
}

fn stage(repo: &Repository, file: &FileDiff) -> Result<()> {
    let mut index = repo.index()?;
    let workdir = repo.workdir().context("bare repository")?;
    if workdir.join(&file.path).exists() {
        index.add_path(Path::new(&file.path))?;
    } else {
        index.remove_path(Path::new(&file.path))?;
    }
    if let Some(old_path) = &file.old_path {
        index.remove_path(Path::new(old_path))?;
    }
    index.write()?;
    Ok(())
}

fn unstage(repo: &Repository, file: &FileDiff) -> Result<()> {
    let mut paths = vec![file.path.clone()];
    if let Some(old_path) = &file.old_path {
        paths.push(old_path.clone());
    }
    match repo.head() {
        Ok(head) => {
            let commit = head.peel(ObjectType::Commit)?;
            repo.reset_default(Some(&commit), paths)?;
        }
        // unborn HEAD では index から外すことが unstage に相当する
        Err(_) => {
            let mut index = repo.index()?;
            for path in paths {
                index.remove_path(Path::new(&path))?;
            }
            index.write()?;
        }
    }
    Ok(())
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
        assert_eq!(a.stage, StageState::Unstaged);
        let origins: Vec<char> = a.hunks[0].lines.iter().map(|l| l.origin).collect();
        assert_eq!(origins, vec!['-', '+']);

        let new = files.iter().find(|f| f.path == "new.txt").unwrap();
        assert!(matches!(new.status, FileStatus::Untracked));
        assert_eq!(new.hunks[0].lines[0].content, "hi");
    }

    #[test]
    fn stage_unstage_round_trip() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        write(&repo, "a.txt", "two\n");

        let files = collect_diff(&repo).unwrap();
        toggle_stage(&repo, &files[0]).unwrap();
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Staged);

        toggle_stage(&repo, &files[0]).unwrap();
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Unstaged);
    }

    #[test]
    fn partial_stage_detected_and_toggle_stages_rest() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        write(&repo, "a.txt", "two\n");

        let files = collect_diff(&repo).unwrap();
        toggle_stage(&repo, &files[0]).unwrap();
        // stage 後にさらに編集 → partial
        write(&repo, "a.txt", "two\nthree\n");
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Partial);

        // partial への toggle は残りを stage する
        toggle_stage(&repo, &files[0]).unwrap();
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Staged);
    }

    #[test]
    fn stage_deleted_file() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        fs::remove_file(repo.workdir().unwrap().join("a.txt")).unwrap();

        let files = collect_diff(&repo).unwrap();
        assert!(matches!(files[0].status, FileStatus::Deleted));

        toggle_stage(&repo, &files[0]).unwrap();
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Staged);
    }

    #[test]
    fn unborn_head_stage_unstage() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");

        let files = collect_diff(&repo).unwrap();
        assert!(matches!(files[0].status, FileStatus::Untracked));

        toggle_stage(&repo, &files[0]).unwrap();
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Staged);

        toggle_stage(&repo, &files[0]).unwrap();
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Unstaged);
        assert!(matches!(files[0].status, FileStatus::Untracked));
    }

    #[test]
    fn commit_staged_changes() {
        let (_dir, repo) = temp_repo();
        write(&repo, "a.txt", "one\n");
        commit_all(&repo);
        write(&repo, "a.txt", "two\n");
        assert!(!has_staged_changes(&repo).unwrap());

        let files = collect_diff(&repo).unwrap();
        toggle_stage(&repo, &files[0]).unwrap();
        assert!(has_staged_changes(&repo).unwrap());

        let head_before = head_id(&repo).unwrap();
        // libgit2 の signature はテスト環境の git config に依存するため明示設定する
        repo.config().unwrap().set_str("user.name", "t").unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "t@example.com")
            .unwrap();
        let short = commit(&repo, "update a.txt").unwrap();
        assert_eq!(short.len(), 7);
        assert_ne!(head_id(&repo).unwrap(), head_before);
        assert!(!has_staged_changes(&repo).unwrap());
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.message().unwrap(), "update a.txt");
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

        // rename の stage は新パスの add と旧パスの除去の両方が必要
        toggle_stage(&repo, &files[0]).unwrap();
        let files = collect_diff(&repo).unwrap();
        assert_eq!(files[0].stage, StageState::Staged);
    }
}
