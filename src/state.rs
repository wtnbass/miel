use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::runtime::Runtime;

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
    // 引用スニペット (origin + 内容) で再アタッチする。
    // line は照合失敗時の表示位置だけに使い、既存 state では None になる。
    Lines {
        snippet: Vec<String>,
        #[serde(default)]
        line: Option<u32>,
    },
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
    #[serde(default)]
    next_id: u64,
    // セッション境界の検知用。
    // コミットまたは branch 切替で HEAD が変わったらセッション終了とみなす。
    #[serde(default)]
    head: Option<String>,
    #[serde(default)]
    round: u32,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    next_session_id: u64,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    approved_diff_hash: Option<String>,
    #[serde(default)]
    viewed_files: HashMap<String, String>,
    #[serde(default)]
    comments: Vec<Comment>,
}

// review state の永続ストア。
// すべての変更を XDG state の state.json へ即時に書く。
pub struct Store {
    path: PathBuf,
    pub comments: Vec<Comment>,
    next_id: u64,
    head: Option<String>,
    round: u32,
    generation: u64,
    next_session_id: u64,
    session_id: Option<String>,
    approved_diff_hash: Option<String>,
    viewed_files: HashMap<String, String>,
}

#[derive(Debug, PartialEq)]
pub enum HeadStatus {
    Unchanged,
    Uninitialized,
    Changed {
        approved: bool,
        has_active_data: bool,
        session_id: Option<String>,
    },
}

impl Store {
    pub fn load(runtime: &Runtime) -> Result<Store> {
        Ok(Self::load_from(runtime.state_path()))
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
            head: file.head,
            round: file.round,
            generation: file.generation,
            next_session_id: file.next_session_id.max(1),
            session_id: file.session_id,
            approved_diff_hash: file.approved_diff_hash,
            viewed_files: file.viewed_files,
        }
    }

    // submit でラウンドを進め、draft を open に昇格させる。
    // resolved は役目を終えているので削除する (履歴は review.N.md に残る)
    pub fn begin_round(&mut self) -> Result<u32> {
        if self.session_id.is_none() {
            self.session_id = Some(format!("session-{:016x}", self.next_session_id));
            self.next_session_id += 1;
        }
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

    pub fn next_generation(&mut self) -> Result<u64> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("event generation exhausted"))?;
        self.save()?;
        Ok(self.generation)
    }

    #[allow(dead_code)] // M10 の mailbox を実装するセクション 3 から使用する
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn approved_diff_hash(&self) -> Option<&str> {
        self.approved_diff_hash.as_deref()
    }

    pub fn viewed_files(&self) -> &HashMap<String, String> {
        &self.viewed_files
    }

    pub fn set_viewed(&mut self, path: String, hash: String) -> Result<()> {
        self.viewed_files.insert(path, hash);
        self.save()
    }

    pub fn set_viewed_many(
        &mut self,
        files: impl IntoIterator<Item = (String, String)>,
    ) -> Result<()> {
        self.viewed_files.extend(files);
        self.save()
    }

    pub fn clear_viewed(&mut self, path: &str) -> Result<()> {
        self.viewed_files.remove(path);
        self.save()
    }

    pub fn sync_viewed(&mut self, current: &HashMap<String, String>) -> Result<bool> {
        let before = self.viewed_files.len();
        self.viewed_files
            .retain(|path, hash| current.get(path) == Some(hash));
        let changed = self.viewed_files.len() != before;
        if changed {
            self.save()?;
        }
        Ok(changed)
    }

    pub fn approve(&mut self, diff_hash: String) -> Result<Option<String>> {
        self.approved_diff_hash = Some(diff_hash);
        let session_id = self.session_id.take();
        self.save()?;
        Ok(session_id)
    }

    pub fn sync_approval(&mut self, diff_hash: &str) -> Result<bool> {
        if self
            .approved_diff_hash
            .as_deref()
            .is_some_and(|approved| approved != diff_hash)
        {
            self.approved_diff_hash = None;
            self.save()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn head_status(&self, current: &Option<String>) -> HeadStatus {
        if &self.head == current {
            return HeadStatus::Unchanged;
        }
        if self.head.is_none() {
            return HeadStatus::Uninitialized;
        }
        HeadStatus::Changed {
            approved: self.approved_diff_hash.is_some(),
            has_active_data: !self.comments.is_empty()
                || self.round > 0
                || self.session_id.is_some()
                || self.approved_diff_hash.is_some(),
            session_id: self.session_id.clone(),
        }
    }

    pub fn adopt_head(&mut self, current: Option<String>) -> Result<()> {
        self.head = current;
        if self.path.exists() {
            self.save()?;
        }
        Ok(())
    }

    pub fn clear_for_head(&mut self, current: Option<String>) -> Result<()> {
        self.comments.clear();
        self.next_id = 1;
        self.round = 0;
        self.session_id = None;
        self.approved_diff_hash = None;
        self.viewed_files.clear();
        self.head = current;
        self.save()
    }

    pub fn mark_outdated(&mut self, ids: &[u64]) -> Result<()> {
        for comment in &mut self.comments {
            if ids.contains(&comment.id) {
                comment.status = CommentStatus::Outdated;
            }
        }
        self.save()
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

    fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = StateFile {
            next_id: self.next_id,
            head: self.head.clone(),
            round: self.round,
            generation: self.generation,
            next_session_id: self.next_session_id,
            session_id: self.session_id.clone(),
            approved_diff_hash: self.approved_diff_hash.clone(),
            viewed_files: self.viewed_files.clone(),
            comments: self.comments.clone(),
        };
        fs::write(&self.path, serde_json::to_string_pretty(&file)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load_from(dir.path().join(".miel").join("state.json"));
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
                    line: Some(2),
                },
                "fix this".into(),
            )
            .unwrap();

        let reloaded = Store::load_from(store.path.clone());
        assert_eq!(reloaded.comments.len(), 1);
        assert_eq!(reloaded.comments[0].id, 1);
        assert_eq!(reloaded.comments[0].body, "fix this");
        assert_eq!(reloaded.comments[0].status, CommentStatus::Draft);
        assert!(matches!(
            reloaded.comments[0].anchor,
            Anchor::Lines { line: Some(2), .. }
        ));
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
    fn head_clear_restarts_comment_ids() {
        let (_dir, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        store.add("a".into(), Anchor::File, "two".into()).unwrap();

        store.clear_for_head(Some("new-head".into())).unwrap();
        store
            .add("b".into(), Anchor::File, "new lifecycle".into())
            .unwrap();

        assert_eq!(store.comments[0].id, 1);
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
    fn round_starts_session_and_reuses_it() {
        let (_dir, mut store) = store();
        assert_eq!(store.session_id(), None);

        assert_eq!(store.begin_round().unwrap(), 1);
        let session = store.session_id().unwrap().to_string();
        assert_eq!(store.begin_round().unwrap(), 2);
        assert_eq!(store.session_id(), Some(session.as_str()));

        let reloaded = Store::load_from(store.path.clone());
        assert_eq!(reloaded.session_id(), Some(session.as_str()));
        assert_eq!(reloaded.round, 2);
    }

    #[test]
    fn approve_keeps_round_and_next_submit_starts_new_session() {
        let (_dir, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        store.begin_round().unwrap();
        let first_session = store.session_id().unwrap().to_string();
        store.approve("hash".into()).unwrap();

        assert_eq!(store.round, 1);
        assert_eq!(store.comments.len(), 1);
        assert_eq!(store.session_id(), None);
        assert_eq!(store.begin_round().unwrap(), 2);
        assert_ne!(store.session_id(), Some(first_session.as_str()));
    }

    #[test]
    fn changed_diff_invalidates_approval_without_starting_session() {
        let (_dir, mut store) = store();
        store.approve("hash-1".into()).unwrap();
        assert!(!store.sync_approval("hash-1").unwrap());
        assert!(store.sync_approval("hash-2").unwrap());
        assert_eq!(store.approved_diff_hash(), None);
        assert_eq!(store.session_id(), None);
    }

    #[test]
    fn generation_is_monotonic_across_reload() {
        let (_dir, mut store) = store();
        assert_eq!(store.next_generation().unwrap(), 1);
        assert_eq!(store.next_generation().unwrap(), 2);

        let mut reloaded = Store::load_from(store.path.clone());
        assert_eq!(reloaded.generation(), 2);
        assert_eq!(reloaded.next_generation().unwrap(), 3);
    }

    #[test]
    fn approved_diff_hash_persists() {
        let (_dir, mut store) = store();
        store.approve("abc123".into()).unwrap();

        let reloaded = Store::load_from(store.path.clone());
        assert_eq!(reloaded.approved_diff_hash(), Some("abc123"));
    }

    #[test]
    fn viewed_files_persist_and_changed_hashes_are_removed() {
        let (_dir, mut store) = store();
        store.set_viewed("a".into(), "hash-a".into()).unwrap();
        store.set_viewed("b".into(), "hash-b".into()).unwrap();

        let mut reloaded = Store::load_from(store.path.clone());
        assert_eq!(
            reloaded.viewed_files().get("a").map(String::as_str),
            Some("hash-a")
        );

        let current = HashMap::from([
            ("a".to_string(), "changed".to_string()),
            ("b".to_string(), "hash-b".to_string()),
        ]);
        assert!(reloaded.sync_viewed(&current).unwrap());
        assert!(!reloaded.viewed_files().contains_key("a"));
        assert!(reloaded.viewed_files().contains_key("b"));

        reloaded.clear_viewed("b").unwrap();
        assert!(
            Store::load_from(reloaded.path.clone())
                .viewed_files()
                .is_empty()
        );
    }

    #[test]
    fn legacy_state_gets_defaults_without_losing_review_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            r#"{
  "next_id": 2,
  "head": "abc",
  "round": 4,
  "comments": [{
    "id": 1,
    "path": "a.txt",
    "anchor": {"lines": {"snippet": ["+old"]}},
    "body": "keep this",
    "status": "open",
    "round": 4
  }]
}"#,
        )
        .unwrap();

        let store = Store::load_from(path);
        assert_eq!(store.comments.len(), 1);
        assert_eq!(store.comments[0].body, "keep this");
        assert!(matches!(
            store.comments[0].anchor,
            Anchor::Lines { line: None, .. }
        ));
        assert_eq!(store.round, 4);
        assert_eq!(store.head.as_deref(), Some("abc"));
        assert_eq!(store.generation(), 0);
        assert_eq!(store.session_id(), None);
        assert_eq!(store.approved_diff_hash(), None);
        assert!(store.viewed_files().is_empty());
    }

    #[test]
    fn first_head_is_adopted_without_clearing() {
        let (_dir, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        // head 未記録 (旧フォーマットや初回) では消さない
        let head = Some("abc".into());
        assert_eq!(store.head_status(&head), HeadStatus::Uninitialized);
        store.adopt_head(head).unwrap();
        assert_eq!(store.comments.len(), 1);
    }

    #[test]
    fn changed_head_reports_state_and_can_be_cleared() {
        let (_dir, mut store) = store();
        store.adopt_head(Some("abc".into())).unwrap();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        store.set_viewed("a".into(), "hash-a".into()).unwrap();
        store.begin_round().unwrap();
        store.next_generation().unwrap();

        let next = Some("def".into());
        assert_eq!(
            store.head_status(&next),
            HeadStatus::Changed {
                approved: false,
                has_active_data: true,
                session_id: Some("session-0000000000000001".into()),
            }
        );
        store.clear_for_head(next).unwrap();
        assert!(store.comments.is_empty());
        assert_eq!(store.round, 0);
        assert_eq!(store.session_id(), None);
        assert_eq!(store.approved_diff_hash(), None);
        assert!(store.viewed_files().is_empty());
        assert_eq!(store.generation(), 1);

        // 再読込しても消えたまま
        let reloaded = Store::load_from(store.path.clone());
        assert!(reloaded.comments.is_empty());
    }

    #[test]
    fn same_head_is_unchanged() {
        let (_dir, mut store) = store();
        store.adopt_head(Some("abc".into())).unwrap();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        assert_eq!(
            store.head_status(&Some("abc".into())),
            HeadStatus::Unchanged
        );
        assert_eq!(store.comments.len(), 1);
    }

    #[test]
    fn corrupt_state_is_preserved_as_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".miel").join("state.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not json").unwrap();

        let store = Store::load_from(path.clone());
        assert!(store.comments.is_empty());
        assert!(path.with_extension("json.corrupt").exists());
    }
}
