use std::env;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use git2::Repository;
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};

use crate::event::{EventKind, EventMetadata, content_hash};
use crate::util::atomic_write;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct StoredEvent {
    metadata: EventMetadata,
    body: String,
}

// repo-wide の manifest。event の単調増加 generation はここに置く。
// version は将来 layout を変えたときの識別子。
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub version: u32,
    #[serde(default)]
    pub generation: u64,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            version: 1,
            generation: 0,
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct AgentCursor {
    #[serde(default)]
    active: Option<StoredEvent>,
    #[serde(default)]
    completed_generation: Option<u64>,
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CompletionReport {
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

struct WaiterGuard {
    path: PathBuf,
    _file: File,
}

struct EventWatcher {
    _watcher: notify::RecommendedWatcher,
    receiver: mpsc::Receiver<()>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Clone, Debug)]
pub struct Runtime {
    dir: PathBuf,
    signal_dir: PathBuf,
}

impl Runtime {
    pub fn discover(repo: &Repository) -> Result<Self> {
        let workdir = repo.workdir().context("bare repository")?;
        let state_home = match env::var_os("XDG_STATE_HOME") {
            Some(path) if !path.is_empty() => PathBuf::from(path),
            _ => {
                PathBuf::from(env::var_os("HOME").context("HOME is not set")?).join(".local/state")
            }
        };
        Self::for_workdir(workdir, &state_home)
    }

    pub fn for_workdir(workdir: &Path, state_home: &Path) -> Result<Self> {
        let canonical = workdir
            .canonicalize()
            .context("canonicalize repository path")?;
        let name = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");
        let key = format!(
            "{}-{:016x}",
            sanitize(name),
            fnv1a(canonical.as_os_str().as_encoded_bytes())
        );
        Ok(Self {
            dir: state_home.join("miel").join(&key),
            signal_dir: env::temp_dir().join("miel").join(key),
        })
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn manifest_path(&self) -> PathBuf {
        self.dir.join("manifest.json")
    }
    pub fn sessions_dir(&self) -> PathBuf {
        self.dir.join("sessions")
    }
    // scope は未コミット差分なら HEAD hash、range 指定なら `range-<hash>` である。
    // unborn HEAD の None は "unborn" として扱い、フォルダ名が常に
    // "<scope-or-unborn>-<id>" 形式に揃うようにする。
    pub fn session_dir(&self, scope: Option<&str>, id: &str) -> PathBuf {
        let scope_part = scope.unwrap_or("unborn");
        self.sessions_dir().join(format!("{scope_part}-{id}"))
    }
    pub fn round_dir(&self, scope: Option<&str>, id: &str, round: u32) -> PathBuf {
        self.session_dir(scope, id)
            .join(format!("round-{round:02}"))
    }
    pub fn event_path(&self) -> PathBuf {
        self.dir.join("event.md")
    }
    pub fn done_path(&self) -> PathBuf {
        self.signal_dir.join("agent.done")
    }
    fn agent_path(&self) -> PathBuf {
        self.signal_dir.join("agent.json")
    }
    fn waiter_path(&self) -> PathBuf {
        self.signal_dir.join("waiter.lock")
    }
    fn ready_path(&self) -> PathBuf {
        self.dir.join("event.ready.json")
    }

    // manifest.json は repo-wide の極小な永続領域。event の generation は
    // session を跨いで単調増加させる必要があるためここに持たせる。
    // 破損や欠損時は空の Manifest (version=1, generation=0) を返す。
    pub fn read_manifest(&self) -> Result<Manifest> {
        match fs::read(self.manifest_path()) {
            Ok(bytes) => {
                let manifest: Manifest =
                    serde_json::from_slice(&bytes).context("invalid manifest.json")?;
                Ok(manifest)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Manifest::default()),
            Err(err) => Err(err.into()),
        }
    }

    // generation を 1 増やして返す。書き込みは atomic (tmp + rename)。
    pub fn next_generation(&self) -> Result<u64> {
        let mut manifest = self.read_manifest()?;
        manifest.generation = manifest
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("event generation exhausted"))?;
        fs::create_dir_all(&self.dir)?;
        atomic_write(
            &self.manifest_path(),
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        Ok(manifest.generation)
    }

    // 現 scope に紐付いた未承認 session を探す。
    // invariant: 1 scope あたり approved.md 無しの session は最大 1 個。
    // 破綻していた場合 (複数見つかった場合) は None を返し、呼び出し側で
    // fresh start に倒す。
    pub fn find_active_session(&self, scope: Option<&str>) -> Result<Option<PathBuf>> {
        let scope_part = scope.unwrap_or("unborn");
        let prefix = format!("{scope_part}-");
        let entries = match fs::read_dir(self.sessions_dir()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let mut candidates = Vec::new();
        for entry in entries {
            let entry = entry?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !name.starts_with(&prefix) {
                continue;
            }
            let path = entry.path();
            if path.join("approved.md").exists() {
                continue;
            }
            candidates.push(path);
        }
        Ok(match candidates.len() {
            0 => None,
            1 => candidates.pop(),
            _ => None, // 破綻。fresh start に倒す。
        })
    }

    // active session が存在すればその最新 round-NN/review.md を読む。
    // 存在しない、または review 未提出なら失敗させる。`miel review` から使う。
    pub fn read_review(&self) -> Result<String> {
        let (metadata, body) = self
            .read_event()
            .context("no submitted review; submit one in the TUI first")?;
        if !matches!(metadata.kind, EventKind::Review) {
            bail!("no submitted review; submit one in the TUI first");
        }
        Ok(body)
    }

    pub fn read_completion(&self) -> Result<Option<CompletionReport>> {
        let bytes = match fs::read(self.done_path()) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        match serde_json::from_slice(&bytes) {
            Ok(report) => Ok(Some(report)),
            Err(_) => {
                // 0.1.0 の agent.done は generation だけを保存していた。
                let generation = String::from_utf8(bytes)?
                    .trim()
                    .parse()
                    .context("invalid agent completion report")?;
                Ok(Some(CompletionReport {
                    generation,
                    session_id: None,
                    round: None,
                    message: None,
                }))
            }
        }
    }
    pub fn clear_done(&self) -> Result<()> {
        match fs::remove_file(self.done_path()) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub fn publish_event(&self, metadata: &EventMetadata, body: &str) -> Result<()> {
        if metadata.body_hash != content_hash(body.as_bytes()) {
            bail!("event body hash does not match metadata");
        }
        fs::create_dir_all(&self.dir)?;
        atomic_write(&self.event_path(), body.as_bytes())?;
        atomic_write(&self.ready_path(), &serde_json::to_vec_pretty(metadata)?)?;
        self.clear_done()?;
        Ok(())
    }

    pub fn read_event(&self) -> Result<(EventMetadata, String)> {
        for _ in 0..10 {
            let metadata: EventMetadata = serde_json::from_slice(
                &fs::read(self.ready_path()).context("no event has been published")?,
            )
            .context("invalid event manifest")?;
            let body = fs::read_to_string(self.event_path()).context("event payload is missing")?;
            if metadata.body_hash == content_hash(body.as_bytes()) {
                return Ok((metadata, body));
            }
            thread::sleep(Duration::from_millis(10));
        }
        bail!("event manifest and payload did not stabilize")
    }

    pub fn wait_for_event(&self, timeout: Option<Duration>) -> Result<String> {
        let _guard = self.acquire_waiter()?;
        let mut cursor = self.read_cursor()?;
        if let Some(active) = &cursor.active {
            return Ok(active.body.clone());
        }

        let initial_generation = self.read_event().ok().map(|event| event.0.generation);
        let started = std::time::Instant::now();
        let mut watcher = self.watch_events();
        loop {
            if let Ok((metadata, body)) = self.read_event()
                && self.should_deliver(&cursor, &metadata, initial_generation)
            {
                match metadata.kind {
                    EventKind::Review => {
                        cursor.session_id = metadata.session_id.clone();
                        cursor.active = Some(StoredEvent {
                            metadata,
                            body: body.clone(),
                        });
                    }
                    EventKind::Approved | EventKind::Cancelled => {
                        cursor.completed_generation = Some(metadata.generation);
                        cursor.session_id = None;
                    }
                }
                self.save_cursor(&cursor)?;
                return Ok(body);
            }
            if timeout.is_some_and(|limit| started.elapsed() >= limit) {
                bail!("timed out waiting for the next event");
            }
            let wait = timeout
                .map(|limit| limit.saturating_sub(started.elapsed()))
                .unwrap_or(Duration::from_secs(1))
                .min(Duration::from_secs(1));
            let watcher_disconnected = match watcher.as_ref() {
                Some(watcher) => match watcher.receiver.recv_timeout(wait) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => true,
                },
                None => {
                    thread::sleep(wait);
                    false
                }
            };
            if watcher_disconnected {
                watcher = None;
            }
            if watcher.is_none() {
                watcher = self.watch_events();
            }
        }
    }

    pub fn complete_active_review_and_wait(
        &self,
        message: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<String> {
        self.complete_active_review(message)?;
        self.wait_for_event(timeout)
    }

    pub fn complete_active_review(&self, message: Option<&str>) -> Result<&'static str> {
        let mut cursor = self.read_cursor()?;
        let active = cursor
            .active
            .take()
            .context("no active review; run miel wait first")?;
        cursor.completed_generation = Some(active.metadata.generation);
        self.save_cursor(&cursor)?;
        fs::create_dir_all(&self.signal_dir)?;
        let report = CompletionReport {
            generation: active.metadata.generation,
            session_id: active.metadata.session_id,
            round: active.metadata.round,
            message: message.map(str::to_string),
        };
        atomic_write(&self.done_path(), &serde_json::to_vec_pretty(&report)?)?;

        let next_available = self
            .read_event()
            .is_ok_and(|event| event.0.generation != active.metadata.generation);
        Ok(if next_available {
            "next event available"
        } else {
            "waiting for next event"
        })
    }

    fn should_deliver(
        &self,
        cursor: &AgentCursor,
        metadata: &EventMetadata,
        initial_generation: Option<u64>,
    ) -> bool {
        if cursor.completed_generation == Some(metadata.generation) {
            return false;
        }
        match metadata.kind {
            EventKind::Review => true,
            EventKind::Approved | EventKind::Cancelled => {
                metadata.session_id.is_some() && metadata.session_id == cursor.session_id
                    || initial_generation != Some(metadata.generation)
            }
        }
    }

    fn read_cursor(&self) -> Result<AgentCursor> {
        match fs::read(self.agent_path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("invalid agent cursor"),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AgentCursor::default()),
            Err(err) => Err(err.into()),
        }
    }

    fn save_cursor(&self, cursor: &AgentCursor) -> Result<()> {
        fs::create_dir_all(&self.signal_dir)?;
        atomic_write(&self.agent_path(), &serde_json::to_vec_pretty(cursor)?)
    }

    fn acquire_waiter(&self) -> Result<WaiterGuard> {
        fs::create_dir_all(&self.signal_dir)?;
        let path = self.waiter_path();
        #[cfg(unix)]
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        #[cfg(not(unix))]
        let file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                bail!("another agent is already waiting in this repository")
            }
            Err(err) => return Err(err.into()),
        };
        lock_waiter(&file)?;
        Ok(WaiterGuard { path, _file: file })
    }

    fn watch_events(&self) -> Option<EventWatcher> {
        if !self.dir.is_dir() {
            return None;
        }
        let (sender, receiver) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(
            move |result: notify::Result<notify::Event>| match result {
                Ok(event) if !matches!(event.kind, notify::EventKind::Access(_)) => {
                    let _ = sender.send(());
                }
                Err(_) => {
                    let _ = sender.send(());
                }
                _ => {}
            },
        )
        .ok()?;
        watcher.watch(&self.dir, RecursiveMode::NonRecursive).ok()?;
        Some(EventWatcher {
            _watcher: watcher,
            receiver,
        })
    }
}

#[cfg(unix)]
fn lock_waiter(file: &File) -> Result<()> {
    use std::os::fd::AsRawFd;

    // flock は process 終了時にも kernel が解放するため、stale waiter を残さない。
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        Ok(())
    } else if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
        bail!("another agent is already waiting in this repository")
    } else {
        Err(std::io::Error::last_os_error().into())
    }
}

#[cfg(not(unix))]
fn lock_waiter(_file: &File) -> Result<()> {
    // 非 Unix 環境では create_new で取得済み。
    Ok(())
}

fn sanitize(name: &str) -> String {
    let value: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if value.is_empty() {
        "repo".into()
    } else {
        value
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> (tempfile::TempDir, tempfile::TempDir, Runtime) {
        let state = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let runtime = Runtime::for_workdir(repo.path(), state.path()).unwrap();
        (state, repo, runtime)
    }

    fn publish(
        runtime: &Runtime,
        generation: u64,
        kind: EventKind,
        session_id: Option<&str>,
        body: &str,
    ) {
        let metadata = EventMetadata::new(
            generation,
            kind,
            body,
            session_id.map(str::to_string),
            (kind == EventKind::Review).then_some(generation as u32),
        );
        runtime.publish_event(&metadata, body).unwrap();
    }

    #[test]
    fn repo_key_is_stable_and_distinguishes_same_named_repos() {
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let a = root.path().join("a/project");
        let b = root.path().join("b/project");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let one = Runtime::for_workdir(&a, state.path()).unwrap();
        let again = Runtime::for_workdir(&a, state.path()).unwrap();
        let other = Runtime::for_workdir(&b, state.path()).unwrap();
        assert_eq!(one.dir(), again.dir());
        assert_ne!(one.dir(), other.dir());
        assert!(one.dir().starts_with(state.path().join("miel")));
    }

    #[test]
    fn wait_returns_review_published_after_it_starts() {
        let (_state, _repo, runtime) = runtime();
        fs::create_dir_all(runtime.dir()).unwrap();
        let waiter = runtime.clone();
        let handle =
            thread::spawn(move || waiter.wait_for_event(Some(Duration::from_secs(2))).unwrap());
        thread::sleep(Duration::from_millis(150));
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "new");
        assert_eq!(handle.join().unwrap(), "new");
    }

    #[test]
    fn wait_immediately_returns_review_published_before_it_starts() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "ready");
        assert_eq!(
            runtime
                .wait_for_event(Some(Duration::from_millis(100)))
                .unwrap(),
            "ready"
        );
    }

    #[test]
    fn active_review_is_redelivered_until_done() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "one");
        assert_eq!(runtime.wait_for_event(None).unwrap(), "one");
        publish(&runtime, 2, EventKind::Review, Some("session-1"), "two");
        assert_eq!(runtime.wait_for_event(None).unwrap(), "one");
        assert_eq!(
            runtime.complete_active_review(None).unwrap(),
            "next event available"
        );
        assert_eq!(runtime.wait_for_event(None).unwrap(), "two");
    }

    #[test]
    fn latest_review_wins_before_first_wait() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "one");
        publish(&runtime, 2, EventKind::Review, Some("session-1"), "two");
        assert_eq!(runtime.wait_for_event(None).unwrap(), "two");
    }

    #[test]
    fn wait_blocks_after_done_until_next_event() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "one");
        runtime.wait_for_event(None).unwrap();
        runtime.complete_active_review(None).unwrap();
        let result = runtime.wait_for_event(Some(Duration::from_millis(120)));
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[test]
    fn done_and_wait_returns_next_event() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "one");
        runtime.wait_for_event(None).unwrap();

        let waiter = runtime.clone();
        let handle = thread::spawn(move || {
            waiter
                .complete_active_review_and_wait(None, Some(Duration::from_secs(2)))
                .unwrap()
        });
        thread::sleep(Duration::from_millis(150));
        assert!(runtime.read_completion().unwrap().is_some());
        publish(&runtime, 2, EventKind::Review, Some("session-1"), "two");
        assert_eq!(handle.join().unwrap(), "two");
    }

    #[test]
    fn done_and_wait_returns_terminal_event_already_available() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "review");
        runtime.wait_for_event(None).unwrap();
        publish(
            &runtime,
            2,
            EventKind::Approved,
            Some("session-1"),
            "approved",
        );
        assert_eq!(
            runtime
                .complete_active_review_and_wait(None, Some(Duration::from_millis(100)))
                .unwrap(),
            "approved"
        );
    }

    #[test]
    fn wait_timeout_is_bounded() {
        let (_state, _repo, runtime) = runtime();
        let result = runtime.wait_for_event(Some(Duration::from_millis(120)));
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[test]
    fn done_completes_active_review_and_creates_marker() {
        let (_state, _repo, runtime) = runtime();
        assert!(runtime.complete_active_review(None).is_err());
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "one");
        runtime.wait_for_event(None).unwrap();
        assert_eq!(
            runtime.complete_active_review(None).unwrap(),
            "waiting for next event"
        );
        assert!(runtime.read_completion().unwrap().is_some());
        assert_eq!(
            runtime.read_completion().unwrap(),
            Some(CompletionReport {
                generation: 1,
                session_id: Some("session-1".into()),
                round: Some(1),
                message: None,
            })
        );
        runtime.clear_done().unwrap();
        assert!(runtime.read_completion().unwrap().is_none());
    }

    #[test]
    fn done_saves_message_and_reads_legacy_marker() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 3, EventKind::Review, Some("session-1"), "one");
        runtime.wait_for_event(None).unwrap();
        runtime
            .complete_active_review(Some("Fixed #1. Tests passed."))
            .unwrap();
        assert_eq!(
            runtime
                .read_completion()
                .unwrap()
                .unwrap()
                .message
                .as_deref(),
            Some("Fixed #1. Tests passed.")
        );

        fs::write(runtime.done_path(), "42").unwrap();
        assert_eq!(
            runtime.read_completion().unwrap(),
            Some(CompletionReport {
                generation: 42,
                session_id: None,
                round: None,
                message: None,
            })
        );
    }

    #[test]
    fn terminal_event_for_active_session_is_delivered() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "one");
        runtime.wait_for_event(None).unwrap();
        runtime.complete_active_review(None).unwrap();
        publish(
            &runtime,
            2,
            EventKind::Approved,
            Some("session-1"),
            "approved",
        );
        assert_eq!(runtime.wait_for_event(None).unwrap(), "approved");
    }

    #[test]
    fn terminal_published_during_active_review_is_delivered_after_done() {
        for kind in [EventKind::Approved, EventKind::Cancelled] {
            let (_state, _repo, runtime) = runtime();
            publish(&runtime, 1, EventKind::Review, Some("session-1"), "review");
            runtime.wait_for_event(None).unwrap();
            publish(&runtime, 2, kind, Some("session-1"), "terminal");
            assert_eq!(runtime.wait_for_event(None).unwrap(), "review");
            assert_eq!(
                runtime.complete_active_review(None).unwrap(),
                "next event available"
            );
            assert_eq!(runtime.wait_for_event(None).unwrap(), "terminal");
        }
    }

    #[test]
    fn stale_terminal_event_is_not_delivered_to_new_agent() {
        for kind in [EventKind::Approved, EventKind::Cancelled] {
            let (_state, _repo, runtime) = runtime();
            publish(&runtime, 1, kind, Some("old-session"), "old terminal");
            let result = runtime.wait_for_event(Some(Duration::from_millis(120)));
            assert!(result.unwrap_err().to_string().contains("timed out"));
        }
    }

    #[test]
    fn sessionless_terminal_event_reaches_existing_waiter_only() {
        let (_state, _repo, runtime) = runtime();
        let waiter = runtime.clone();
        let handle =
            thread::spawn(move || waiter.wait_for_event(Some(Duration::from_secs(2))).unwrap());
        thread::sleep(Duration::from_millis(150));
        publish(&runtime, 1, EventKind::Approved, None, "approved");
        assert_eq!(handle.join().unwrap(), "approved");

        publish(&runtime, 2, EventKind::Approved, None, "stale");
        let result = runtime.wait_for_event(Some(Duration::from_millis(120)));
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[test]
    fn timed_out_waiter_is_not_targeted_by_later_sessionless_approval() {
        let (_state, _repo, runtime) = runtime();
        assert!(
            runtime
                .wait_for_event(Some(Duration::from_millis(120)))
                .is_err()
        );
        publish(&runtime, 1, EventKind::Approved, None, "approved later");
        let result = runtime.wait_for_event(Some(Duration::from_millis(120)));
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[test]
    fn second_waiter_is_rejected() {
        let (_state, _repo, runtime) = runtime();
        let waiter = runtime.clone();
        let handle = thread::spawn(move || waiter.wait_for_event(Some(Duration::from_secs(2))));
        thread::sleep(Duration::from_millis(150));
        let error = runtime
            .wait_for_event(Some(Duration::from_millis(10)))
            .unwrap_err();
        assert!(error.to_string().contains("another agent"));
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "review");
        assert_eq!(handle.join().unwrap().unwrap(), "review");
    }

    #[test]
    fn publish_and_read_event_verify_body_hash() {
        let (_state, _repo, runtime) = runtime();
        let metadata = EventMetadata::new(1, EventKind::Review, "body", None, Some(1));
        runtime.publish_event(&metadata, "body").unwrap();
        assert_eq!(
            runtime.read_event().unwrap(),
            (metadata.clone(), "body".into())
        );
        assert!(runtime.publish_event(&metadata, "different").is_err());
    }

    #[test]
    fn consecutive_publish_keeps_manifest_and_payload_in_same_generation() {
        let (_state, _repo, runtime) = runtime();
        publish(&runtime, 1, EventKind::Review, Some("session-1"), "one");
        publish(&runtime, 2, EventKind::Review, Some("session-1"), "two");
        let (metadata, body) = runtime.read_event().unwrap();
        assert_eq!(metadata.generation, 2);
        assert_eq!(metadata.body_hash, content_hash(body.as_bytes()));
        assert_eq!(body, "two");
    }

    #[test]
    fn next_generation_persists_across_runtime_instances() {
        let (state, repo, runtime) = runtime();
        assert_eq!(runtime.next_generation().unwrap(), 1);
        assert_eq!(runtime.next_generation().unwrap(), 2);
        let reloaded = Runtime::for_workdir(repo.path(), state.path()).unwrap();
        assert_eq!(reloaded.next_generation().unwrap(), 3);
    }

    #[test]
    fn find_active_session_returns_the_only_unapproved_session_for_head() {
        let (_state, _repo, runtime) = runtime();
        let head = Some("abc123");
        let approved = runtime.session_dir(head, "old1");
        fs::create_dir_all(&approved).unwrap();
        fs::write(approved.join("approved.md"), "").unwrap();
        let active = runtime.session_dir(head, "live1");
        fs::create_dir_all(&active).unwrap();
        assert_eq!(runtime.find_active_session(head).unwrap(), Some(active));
    }

    #[test]
    fn find_active_session_gives_up_when_invariant_broken() {
        let (_state, _repo, runtime) = runtime();
        let head = Some("abc123");
        for id in ["one", "two"] {
            fs::create_dir_all(runtime.session_dir(head, id)).unwrap();
        }
        // invariant を破って detached が 2 個ある場合は None を返し、
        // 呼び出し側で fresh start に倒す。
        assert_eq!(runtime.find_active_session(head).unwrap(), None);
    }
}
