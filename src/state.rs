use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use git2::Repository;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    Draft,
    Open,
    Outdated,
    Resolved,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    File,
    // 引用スニペット (origin + 内容)。行番号ではなく内容照合で再アタッチする
    Lines { snippet: Vec<String> },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Comment {
    pub id: u64,
    pub path: String,
    pub anchor: Anchor,
    pub body: String,
    pub status: CommentStatus,
    #[serde(default)]
    pub round: Option<u32>,
}

#[derive(Serialize, Deserialize, Default)]
struct StateFile {
    next_id: u64,
    #[serde(default)]
    gitignore_prompted: bool,
    // セッション境界の検知用。コミット(または branch 切替)で HEAD が変わったら
    // セッション終了とみなす (design doc 決定 5)
    #[serde(default)]
    head: Option<String>,
    #[serde(default)]
    round: u32,
    comments: Vec<Comment>,
}

// コメントの永続ストア。すべての変更を即時に .mieru/state.json へ書く (design doc 決定 7, 9)
pub struct Store {
    path: PathBuf,
    pub comments: Vec<Comment>,
    next_id: u64,
    pub gitignore_prompted: bool,
    head: Option<String>,
    round: u32,
}

impl Store {
    pub fn load(repo: &Repository) -> Result<Store> {
        let workdir = repo.workdir().context("bare repository")?;
        Ok(Self::load_from(workdir.join(".mieru").join("state.json")))
    }

    fn load_from(path: PathBuf) -> Store {
        let file: StateFile = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| {
                // 壊れた state は黙って消さず退避して空から始める
                let _ = fs::rename(&path, path.with_extension("json.corrupt"));
                StateFile::default()
            }),
            Err(_) => StateFile::default(),
        };
        Store {
            path,
            comments: file.comments,
            next_id: file.next_id.max(1),
            gitignore_prompted: file.gitignore_prompted,
            head: file.head,
            round: file.round,
        }
    }

    // submit: ラウンドを進め、draft を open に昇格させる (design doc 決定 11)。
    // resolved は役目を終えているので削除する (履歴は review.N.md に残る)
    pub fn begin_round(&mut self) -> Result<u32> {
        self.round += 1;
        self.comments
            .retain(|c| c.status != CommentStatus::Resolved);
        for comment in &mut self.comments {
            if comment.status == CommentStatus::Draft {
                comment.status = CommentStatus::Open;
                comment.round = Some(self.round);
            }
        }
        self.save()?;
        Ok(self.round)
    }

    pub fn mark_outdated(&mut self, ids: &[u64]) -> Result<()> {
        for comment in &mut self.comments {
            if ids.contains(&comment.id) {
                comment.status = CommentStatus::Outdated;
            }
        }
        self.save()
    }

    // HEAD が変わっていたらセッション終了とみなしてコメントをクリアする。
    // クリアした場合 true。旧コメントは state.json.prev に退避する(黙って捨てない)
    pub fn sync_head(&mut self, current: Option<String>) -> Result<bool> {
        if self.head == current {
            return Ok(false);
        }
        let ending_session = self.head.is_some() && !self.comments.is_empty();
        if ending_session {
            let _ = fs::copy(&self.path, self.path.with_extension("json.prev"));
            self.comments.clear();
            self.round = 0;
        }
        self.head = current;
        // まだ state ファイルがない(= 一度もコメントしていない)なら書かない
        if self.path.exists() {
            self.save()?;
        }
        Ok(ending_session)
    }

    pub fn add(&mut self, path: String, anchor: Anchor, body: String) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;
        self.comments.push(Comment {
            id,
            path,
            anchor,
            body,
            status: CommentStatus::Draft,
            round: None,
        });
        self.save()
    }

    pub fn edit(&mut self, id: u64, body: String) -> Result<()> {
        if let Some(comment) = self.comments.iter_mut().find(|c| c.id == id) {
            comment.body = body;
        }
        self.save()
    }

    pub fn delete(&mut self, id: u64) -> Result<()> {
        self.comments.retain(|c| c.id != id);
        self.save()
    }

    pub fn toggle_resolved(&mut self, id: u64) -> Result<()> {
        if let Some(comment) = self.comments.iter_mut().find(|c| c.id == id) {
            comment.status = match comment.status {
                // resolve 解除: submit 済みなら open へ、未提出なら draft へ戻す
                CommentStatus::Resolved if comment.round.is_some() => CommentStatus::Open,
                CommentStatus::Resolved => CommentStatus::Draft,
                _ => CommentStatus::Resolved,
            };
        }
        self.save()
    }

    pub fn mark_gitignore_prompted(&mut self) -> Result<()> {
        self.gitignore_prompted = true;
        self.save()
    }

    fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = StateFile {
            next_id: self.next_id,
            gitignore_prompted: self.gitignore_prompted,
            head: self.head.clone(),
            round: self.round,
            comments: self.comments.clone(),
        };
        fs::write(&self.path, serde_json::to_string_pretty(&file)?)?;
        Ok(())
    }
}

pub fn gitignore_has_mieru(workdir: &Path) -> bool {
    fs::read_to_string(workdir.join(".gitignore"))
        .map(|text| {
            text.lines()
                .any(|l| l.trim() == ".mieru/" || l.trim() == ".mieru")
        })
        .unwrap_or(false)
}

pub fn append_mieru_to_gitignore(workdir: &Path) -> Result<()> {
    let path = workdir.join(".gitignore");
    let mut text = fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(".mieru/\n");
    fs::write(&path, text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load_from(dir.path().join(".mieru").join("state.json"));
        (dir, store)
    }

    #[test]
    fn add_persists_and_reloads() {
        let (_dir, mut store) = store();
        store
            .add(
                "a.txt".into(),
                Anchor::Lines {
                    snippet: vec!["+two".into()],
                },
                "fix this".into(),
            )
            .unwrap();

        let reloaded = Store::load_from(store.path.clone());
        assert_eq!(reloaded.comments.len(), 1);
        assert_eq!(reloaded.comments[0].id, 1);
        assert_eq!(reloaded.comments[0].body, "fix this");
        assert_eq!(reloaded.comments[0].status, CommentStatus::Draft);
    }

    #[test]
    fn ids_stay_unique_after_delete() {
        let (_dir, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        store.add("a".into(), Anchor::File, "two".into()).unwrap();
        store.delete(1).unwrap();
        store.add("a".into(), Anchor::File, "three".into()).unwrap();
        let ids: Vec<u64> = store.comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn toggle_resolved_round_trip() {
        let (_dir, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        store.toggle_resolved(1).unwrap();
        assert_eq!(store.comments[0].status, CommentStatus::Resolved);
        store.toggle_resolved(1).unwrap();
        assert_eq!(store.comments[0].status, CommentStatus::Draft);
    }

    #[test]
    fn sync_head_first_time_adopts_without_clearing() {
        let (_dir, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        // head 未記録 (旧フォーマットや初回) では消さない
        let cleared = store.sync_head(Some("abc".into())).unwrap();
        assert!(!cleared);
        assert_eq!(store.comments.len(), 1);
    }

    #[test]
    fn sync_head_change_clears_and_backs_up() {
        let (_dir, mut store) = store();
        store.sync_head(Some("abc".into())).unwrap();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();

        let cleared = store.sync_head(Some("def".into())).unwrap();
        assert!(cleared);
        assert!(store.comments.is_empty());
        assert!(store.path.with_extension("json.prev").exists());

        // 再読込しても消えたまま
        let reloaded = Store::load_from(store.path.clone());
        assert!(reloaded.comments.is_empty());
    }

    #[test]
    fn sync_head_same_is_noop() {
        let (_dir, mut store) = store();
        store.sync_head(Some("abc".into())).unwrap();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        let cleared = store.sync_head(Some("abc".into())).unwrap();
        assert!(!cleared);
        assert_eq!(store.comments.len(), 1);
    }

    #[test]
    fn corrupt_state_is_preserved_as_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".mieru").join("state.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not json").unwrap();

        let store = Store::load_from(path.clone());
        assert!(store.comments.is_empty());
        assert!(path.with_extension("json.corrupt").exists());
    }

    #[test]
    fn gitignore_append_and_detect() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!gitignore_has_mieru(dir.path()));
        std::fs::write(dir.path().join(".gitignore"), "/target").unwrap();
        append_mieru_to_gitignore(dir.path()).unwrap();
        assert!(gitignore_has_mieru(dir.path()));
        let text = fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert_eq!(text, "/target\n.mieru/\n");
    }
}
