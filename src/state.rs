use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::runtime::Runtime;
use crate::util::{atomic_write, now_unix_nanos, now_unix_secs};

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

// session 単位で永続化される state file の schema。
// session dir (`sessions/<scope>-<id>/state.json`) にひとつだけ置かれる。
#[derive(Serialize, Deserialize, Default)]
struct StateFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    // 未コミット差分では HEAD hash、range 指定では `range-<hash>`。
    // 旧形式の `head_hash` も読み取る。
    #[serde(default, alias = "head_hash", skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_at: Option<u64>,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    round: u32,
    #[serde(default)]
    viewed_files: HashMap<String, String>,
    #[serde(default)]
    comments: Vec<Comment>,
}

// review state の永続ストア。
// - active session が現 scope に存在すれば load で復帰
// - 存在しなければ「未 materialize」の空 Store を返し、最初の書き込みで
//   session dir + state.json を生成する
pub struct Store {
    runtime: Runtime,
    // load 時点の session scope (未コミット差分なら git HEAD)。materialize する際の
    // scope はこの値を使う。scope が変わったら App 側で load し直す。
    scope_at_load: Option<String>,
    // session identity — Some iff materialize 済み
    id: Option<String>,
    scope: Option<String>,
    started_at: Option<u64>,
    // Working state
    pub comments: Vec<Comment>,
    next_id: u64,
    round: u32,
    viewed_files: HashMap<String, String>,
}

impl Store {
    // 現 scope に紐付いた active session を探して復帰する。
    // 該当なしなら「未 materialize」の空 Store。
    pub fn load(runtime: &Runtime, scope: Option<&str>) -> Result<Store> {
        let session_path = runtime.find_active_session(scope)?;
        let store = match session_path {
            Some(dir) => Self::load_from_session_dir(runtime, scope, dir)?,
            None => Self::empty(runtime, scope),
        };
        Ok(store)
    }

    fn load_from_session_dir(
        runtime: &Runtime,
        scope_at_load: Option<&str>,
        dir: PathBuf,
    ) -> Result<Store> {
        let state_path = dir.join("state.json");
        let file: StateFile = match fs::read_to_string(&state_path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| {
                // 壊れた state は黙って消さず退避して空から始める
                let _ = fs::rename(&state_path, state_path.with_extension("json.corrupt"));
                StateFile::default()
            }),
            Err(_) => StateFile::default(),
        };
        Ok(Store {
            runtime: runtime.clone(),
            scope_at_load: scope_at_load.map(str::to_string),
            id: file.id,
            scope: file.scope,
            started_at: file.started_at,
            comments: file.comments,
            next_id: file.next_id.max(1),
            round: file.round,
            viewed_files: file.viewed_files,
        })
    }

    fn empty(runtime: &Runtime, scope_at_load: Option<&str>) -> Store {
        Store {
            runtime: runtime.clone(),
            scope_at_load: scope_at_load.map(str::to_string),
            id: None,
            scope: None,
            started_at: None,
            comments: Vec::new(),
            next_id: 1,
            round: 0,
            viewed_files: HashMap::new(),
        }
    }

    pub fn is_materialized(&self) -> bool {
        self.id.is_some()
    }

    pub fn session_id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }

    // materialize 済みなら session dir を返す。まだ未 materialize なら None。
    pub fn session_dir(&self) -> Option<PathBuf> {
        let id = self.id.as_deref()?;
        Some(self.runtime.session_dir(self.scope.as_deref(), id))
    }

    // approve のように「まだコメント無しでも session dir が必要」なパスから呼ぶ。
    // 未 materialize なら id を発番して dir を切り、state.json も書き出す。
    pub fn ensure_materialized(&mut self) -> Result<()> {
        if self.is_materialized() {
            return Ok(());
        }
        self.save()
    }

    #[cfg(test)]
    pub fn round(&self) -> u32 {
        self.round
    }

    // submit でラウンドを進め、draft を open に昇格させる。
    // resolved は役目を終えているので削除する (履歴は round-NN/review.md に残る)
    pub fn begin_round(&mut self) -> Result<u32> {
        self.materialize()?;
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

    // approve は真の終端。呼び出し側は approved.md を書いてから本メソッドを呼ぶ。
    // in-memory の session identity を落とし、以降の書き込みは新 session を切る。
    pub fn approve(&mut self) -> Result<Option<String>> {
        let session_id = self.id.take();
        self.scope = None;
        self.started_at = None;
        self.comments.clear();
        self.next_id = 1;
        self.round = 0;
        self.viewed_files.clear();
        // Store は空に戻すだけで、既存 session dir と approved.md は残す
        Ok(session_id)
    }

    // HEAD 変更で cancel を発火するときに session id を返す。
    // detach 後の Store は空に戻り、次の add / submit で新 session を切る。
    // session dir はそのまま残るので同じ HEAD へ戻ってきたら auto-resume される。
    pub fn detach(&mut self) -> Option<String> {
        let session_id = self.id.take();
        self.scope = None;
        self.started_at = None;
        self.comments.clear();
        self.next_id = 1;
        self.round = 0;
        self.viewed_files.clear();
        session_id
    }

    // Store は現在の in-memory scope (scope_at_load) を新しい値に差し替える。
    // 本番 code は HEAD 変更時に `Store::load(runtime, new_head)` を作り直すのでこれを使わない。
    // テストでの detach + 再 load 動作の検証にのみ利用する。
    #[cfg(test)]
    pub fn set_scope_at_load(&mut self, scope: Option<String>) {
        self.scope_at_load = scope;
    }

    pub fn has_active_data(&self) -> bool {
        !self.comments.is_empty() || self.round > 0 || self.id.is_some()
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

    // 未 materialize なら id / scope / started_at を新規発番して session dir を切る。
    fn materialize(&mut self) -> Result<()> {
        if self.is_materialized() {
            return Ok(());
        }
        let id = generate_session_id();
        let dir = self.runtime.session_dir(self.scope_at_load.as_deref(), &id);
        fs::create_dir_all(&dir).context("create session dir")?;
        self.id = Some(id);
        self.scope = self.scope_at_load.clone();
        self.started_at = Some(now_unix_secs());
        Ok(())
    }

    fn save(&mut self) -> Result<()> {
        self.materialize()?;
        let dir = self
            .session_dir()
            .expect("session dir set after materialize");
        let state_path = dir.join("state.json");
        let file = StateFile {
            id: self.id.clone(),
            scope: self.scope.clone(),
            started_at: self.started_at,
            next_id: self.next_id,
            round: self.round,
            viewed_files: self.viewed_files.clone(),
            comments: self.comments.clone(),
        };
        atomic_write(&state_path, serde_json::to_string_pretty(&file)?.as_bytes())?;
        Ok(())
    }
}

// session id を生成する。sha256(unix_nanos + pid) の先頭 8 バイト = 16 hex。
// 衝突確率は 2^-64、実運用のスケールで問題にならない。
fn generate_session_id() -> String {
    let mut hasher = Sha256::new();
    hasher.update(now_unix_nanos().to_le_bytes());
    hasher.update(u64::from(std::process::id()).to_le_bytes());
    let hash = hasher.finalize();
    let mut id = String::with_capacity(16);
    for byte in hash.iter().take(8) {
        write!(&mut id, "{byte:02x}").expect("write hex to String");
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn store() -> (TempDir, TempDir, Store) {
        let state = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let runtime = Runtime::for_workdir(repo.path(), state.path()).unwrap();
        let store = Store::load(&runtime, Some("head-a")).unwrap();
        (state, repo, store)
    }

    #[test]
    fn add_materializes_session_and_persists() {
        let (_state, _repo, mut store) = store();
        assert!(!store.is_materialized());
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
        assert!(store.is_materialized());
        assert!(store.session_dir().unwrap().join("state.json").exists());

        let runtime = store.runtime.clone();
        let reloaded = Store::load(&runtime, Some("head-a")).unwrap();
        assert_eq!(reloaded.comments.len(), 1);
        assert_eq!(reloaded.comments[0].body, "fix this");
        assert_eq!(reloaded.session_id(), store.session_id());
    }

    #[test]
    fn ids_stay_unique_after_delete() {
        let (_state, _repo, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        store.add("a".into(), Anchor::File, "two".into()).unwrap();
        store.delete(1).unwrap();
        store.add("a".into(), Anchor::File, "three".into()).unwrap();
        let ids: Vec<u64> = store.comments.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn begin_round_materializes_and_advances_round() {
        let (_state, _repo, mut store) = store();
        assert_eq!(store.begin_round().unwrap(), 1);
        let session_id = store.session_id().unwrap().to_string();
        assert_eq!(store.begin_round().unwrap(), 2);
        assert_eq!(store.session_id(), Some(session_id.as_str()));
    }

    #[test]
    fn approve_resets_in_memory_and_next_add_starts_new_session() {
        let (_state, _repo, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        store.begin_round().unwrap();
        let first_id = store.session_id().unwrap().to_string();
        let first_dir = store.session_dir().unwrap();

        store.approve().unwrap();
        assert!(!store.is_materialized());
        // approve 前の session dir と state.json はそのまま残る
        assert!(first_dir.join("state.json").exists());

        store
            .add("a".into(), Anchor::File, "next round comment".into())
            .unwrap();
        assert!(store.is_materialized());
        assert_ne!(store.session_id(), Some(first_id.as_str()));
    }

    #[test]
    fn viewed_files_persist_and_changed_hashes_are_removed() {
        let (_state, _repo, mut store) = store();
        store.set_viewed("a".into(), "hash-a".into()).unwrap();
        store.set_viewed("b".into(), "hash-b".into()).unwrap();

        let runtime = store.runtime.clone();
        let mut reloaded = Store::load(&runtime, Some("head-a")).unwrap();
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
    }

    #[test]
    fn detach_leaves_session_dir_but_clears_in_memory() {
        let (_state, _repo, mut store) = store();
        store.add("a".into(), Anchor::File, "one".into()).unwrap();
        let dir = store.session_dir().unwrap();
        let id = store.detach();
        assert!(id.is_some());
        assert!(!store.is_materialized());
        assert!(dir.join("state.json").exists());
    }

    #[test]
    fn corrupt_state_is_preserved_as_backup() {
        let state = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let runtime = Runtime::for_workdir(repo.path(), state.path()).unwrap();
        let bogus_dir = runtime.session_dir(Some("head-a"), "deadbeefdeadbeef");
        fs::create_dir_all(&bogus_dir).unwrap();
        fs::write(bogus_dir.join("state.json"), "not json").unwrap();

        let store = Store::load(&runtime, Some("head-a")).unwrap();
        assert!(store.comments.is_empty());
        assert!(bogus_dir.join("state.json.corrupt").exists());
    }

    #[test]
    fn head_change_detach_and_return_resumes_previous_session() {
        let state = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let runtime = Runtime::for_workdir(repo.path(), state.path()).unwrap();

        // HEAD_a に session を作る
        let mut store = Store::load(&runtime, Some("head-a")).unwrap();
        store
            .add("a".into(), Anchor::File, "on branch a".into())
            .unwrap();
        let id_a = store.session_id().unwrap().to_string();

        // HEAD 変更を検知して detach
        store.detach();
        store.set_scope_at_load(Some("head-b".into()));

        // HEAD_b では新 session が (materialize されるまで) 存在しない
        assert!(!store.is_materialized());
        let store_b = Store::load(&runtime, Some("head-b")).unwrap();
        assert!(!store_b.is_materialized());

        // HEAD_a に戻ってくると id_a の session が resume される
        let store_back = Store::load(&runtime, Some("head-a")).unwrap();
        assert_eq!(store_back.session_id(), Some(id_a.as_str()));
        assert_eq!(store_back.comments.len(), 1);
    }
}
