use std::collections::HashMap;

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::event::{EventKind, EventMetadata, render_approved, render_cancelled};
use crate::file_tree::compare_paths;
use crate::git::{self, FileDiff, StageState};
use crate::review::{self, Entry};
use crate::runtime::CompletionReport;
use crate::state::{Anchor, Comment, CommentStatus, Store};
use crate::util::{atomic_write, now_iso8601_utc};

use super::{App, Confirm, Pane, Row};

impl App {
    // 現 scope が Store の scope と同じなら何もしない。
    // 違っていたら現 session を detach (cancelled event を発火して session dir はそのまま残す)、
    // 新 scope に紐付いた session が存在すれば auto-resume する。
    // range 指定の scope は TUI の起動中に変わらないため、HEAD が動いても detach しない。
    pub(super) fn sync_session(&mut self) {
        let scope = self.target.session_scope(&self.repo);
        if self.store.scope() == scope.as_deref() && self.store.is_materialized() {
            return;
        }
        // HEAD が (少なくとも Store 視点では) 変わったので detach する
        let detached_message = if self.store.has_active_data() {
            let session_id = self.store.detach();
            if let Some(session_id) = session_id {
                let result = (|| -> anyhow::Result<()> {
                    let generation = self.runtime.next_generation()?;
                    let body = render_cancelled(generation, &session_id, scope.as_deref());
                    let metadata = EventMetadata::new(
                        generation,
                        EventKind::Cancelled,
                        &body,
                        Some(session_id),
                        None,
                    );
                    self.runtime.publish_event(&metadata, &body)?;
                    Ok(())
                })();
                if let Err(err) = result {
                    self.status_message = Some(format!("HEAD change publish failed: {err}"));
                    return;
                }
                Some("HEAD changed — previous session detached")
            } else {
                None
            }
        } else {
            None
        };
        // 新 scope で auto-resume を試す
        match Store::load(&self.runtime, scope.as_deref()) {
            Ok(store) => {
                self.store = store;
                if let Some(msg) = detached_message {
                    self.status_message = Some(msg.into());
                }
            }
            Err(err) => self.status_message = Some(format!("session reload failed: {err}")),
        }
    }

    // A: 現在の差分を Approve し、レビューループを完了する。
    pub(super) fn approve(&mut self) {
        if self.all_files.is_empty() {
            self.status_message = Some(if self.target.label.is_some() {
                "no changes to approve".into()
            } else {
                "no uncommitted changes to approve".into()
            });
        } else if self.any_unresolved_comments() {
            self.confirm = Some(Confirm::ApproveWithComments);
        } else {
            self.do_approve();
        }
    }

    pub(super) fn handle_confirm_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') => match self.confirm.take() {
                Some(Confirm::ApproveWithComments) => self.do_approve(),
                None => {}
            },
            KeyCode::Char('n') | KeyCode::Esc => self.confirm = None,
            _ => {}
        }
    }

    fn do_approve(&mut self) {
        let result = (|| -> anyhow::Result<()> {
            let diff_hash = git::diff_hash(&self.repo, &self.resolved, &self.all_files)?;
            let generation = self.runtime.next_generation()?;
            // submit を挟まず approve するケース (指摘なしで「良し」) を含むため、
            // session dir が無ければ強制的に materialize する。
            self.store.ensure_materialized()?;
            let session_dir = self
                .store
                .session_dir()
                .expect("session materialized above");
            let session_id = self.store.session_id().map(str::to_string);
            let body = render_approved(generation, session_id.as_deref());
            // approved.md は event body の echo + audit 用 frontmatter augment
            let approved_body = render_approved_marker(
                &body,
                &self.approved_audit(),
                &diff_hash,
                now_iso8601_utc(),
            );
            atomic_write(&session_dir.join("approved.md"), approved_body.as_bytes())?;
            let metadata = EventMetadata::new(
                generation,
                EventKind::Approved,
                &body,
                session_id.clone(),
                None,
            );
            self.runtime.publish_event(&metadata, &body)?;
            self.store.approve()?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                // Store::approve はコメントと viewed 状態を空に戻すため、同じ内容を
                // 参照する描画用の派生状態も次の draw より前に同期する。
                self.viewed_files = self.store.viewed_files().clone();
                self.select_anchor = None;
                self.refresh_rows();
                self.ensure_comment_inbox_cursor();
                self.status_message = Some("approved current changes".into());
            }
            Err(err) => self.status_message = Some(format!("approve failed: {err}")),
        }
    }

    pub(super) fn submit(&mut self) {
        let has_content = self.store.comments.iter().any(|c| {
            matches!(
                c.status,
                CommentStatus::Draft | CommentStatus::Open | CommentStatus::Outdated
            )
        });
        if !has_content {
            self.status_message = Some("no comments to submit".into());
            return;
        }
        let round = match self.store.begin_round() {
            Ok(round) => round,
            Err(err) => {
                self.status_message = Some(format!("state save failed: {err}"));
                return;
            }
        };
        let entries = self.build_review_entries(round);
        let generation = match self.runtime.next_generation() {
            Ok(generation) => generation,
            Err(err) => {
                self.status_message = Some(format!("state save failed: {err}"));
                return;
            }
        };
        let session_id = self
            .store
            .session_id()
            .expect("begin_round materializes a session")
            .to_string();
        let scope = self.store.scope().map(str::to_string);
        let target = self.target.label.as_deref().map(|label| review::Target {
            label,
            work_tree: self.resolved.head.is_none(),
        });
        let result = (|| -> anyhow::Result<()> {
            let body =
                review::render_review(generation, &session_id, round, target.as_ref(), &entries);
            // session dir / round-NN/review.md へ echo。TUI が single writer
            // なので atomic write のみで tear-detection は不要。
            let round_dir = self.runtime.round_dir(scope.as_deref(), &session_id, round);
            std::fs::create_dir_all(&round_dir)?;
            atomic_write(&round_dir.join("review.md"), body.as_bytes())?;
            let metadata = EventMetadata::new(
                generation,
                EventKind::Review,
                &body,
                Some(session_id),
                Some(round),
            );
            self.runtime.publish_event(&metadata, &body)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.status_message = Some(format!(
                    "submitted review (round {round}, {} comments)",
                    entries.len()
                ));
            }
            Err(err) => self.status_message = Some(format!("submit failed: {err}")),
        }
        self.refresh_rows();
    }

    pub fn poll_agent_done(&mut self) {
        match self.runtime.read_completion() {
            Ok(Some(report)) => {
                // agent が指した round の done.md へ echo。session/round が
                // 不明 (旧 agent など) または現 session と一致しない場合は skip。
                self.echo_done_marker(&report);
                self.fs_changed = true;
                self.agent_done = true;
                self.agent_report = Some(report);
            }
            Ok(None) => {}
            Err(err) => {
                self.status_message = Some(format!("agent report read failed: {err}"));
            }
        }
    }

    fn echo_done_marker(&mut self, report: &CompletionReport) {
        let Some(round) = report.round else {
            return;
        };
        let Some(session_id) = self.store.session_id().map(str::to_string) else {
            return;
        };
        if report.session_id.as_deref() != Some(session_id.as_str()) {
            return;
        }
        let scope = self.store.scope().map(str::to_string);
        let round_dir = self.runtime.round_dir(scope.as_deref(), &session_id, round);
        let body = render_done_marker(report, &now_iso8601_utc());
        let result = std::fs::create_dir_all(&round_dir)
            .map_err(anyhow::Error::from)
            .and_then(|()| atomic_write(&round_dir.join("done.md"), body.as_bytes()));
        if let Err(err) = result {
            self.status_message = Some(format!("done.md write failed: {err}"));
        }
    }

    // レビューファイルの並び: diff のファイル順 → ファイル内はファイル単位・
    // 未マッチ・マッチ位置順。diff に無いファイルのコメントは末尾
    pub(super) fn build_review_entries(&self, round: u32) -> Vec<Entry> {
        let submittable =
            |c: &&Comment| matches!(c.status, CommentStatus::Open | CommentStatus::Outdated);
        let to_entry = |c: &Comment, lines: Option<(u32, u32)>| Entry {
            id: c.id,
            path: c.path.clone(),
            lines,
            snippet: match &c.anchor {
                Anchor::Lines { snippet, .. } => Some(snippet.clone()),
                Anchor::File => None,
            },
            body: c.body.clone(),
            carried_from: c.round.filter(|&r| r != round),
            outdated: c.status == CommentStatus::Outdated,
        };

        let mut entries = Vec::new();
        for file in &self.all_files {
            let mut after_header = Vec::new();
            let mut positioned: Vec<((usize, usize), Entry)> = Vec::new();
            for c in self
                .store
                .comments
                .iter()
                .filter(submittable)
                .filter(|c| c.path == file.path)
            {
                match super::comment::anchor_placement(file, &c.anchor) {
                    super::comment::AnchorPlacement::Header => after_header.push(to_entry(c, None)),
                    super::comment::AnchorPlacement::Nearby { hunk, line } => {
                        positioned.push(((hunk, line), to_entry(c, None)));
                    }
                    super::comment::AnchorPlacement::Matched { hunk, start, end } => {
                        let lineno = |l: usize| {
                            let line = &file.hunks[hunk].lines[l];
                            line.new_lineno.or(line.old_lineno).unwrap_or_default()
                        };
                        positioned.push((
                            (hunk, start),
                            to_entry(c, Some((lineno(start), lineno(end)))),
                        ));
                    }
                }
            }
            entries.extend(after_header);
            positioned.sort_by_key(|(pos, _)| *pos);
            entries.extend(positioned.into_iter().map(|(_, e)| e));
        }

        // diff に無いファイルのコメント (outdated) は末尾にまとめる
        for c in self.store.comments.iter().filter(submittable) {
            if !self.all_files.iter().any(|f| f.path == c.path) {
                entries.push(to_entry(c, None));
            }
        }
        entries
    }

    pub fn reload(&mut self) {
        // rev は毎回解決し直し、エージェントの commit で動いた HEAD に追従する
        let collected = git::resolve(&self.repo, &self.target.diff).and_then(|resolved| {
            let files = git::collect_diff(&self.repo, &resolved)?;
            Ok((resolved, files))
        });
        match collected {
            Ok((resolved, files)) => {
                self.resolved = resolved;
                self.status_message = None;
                self.fs_changed = false;
                self.agent_done = false;
                self.show_agent_report = false;
                self.sync_session();
                self.set_all_files(files);
                let _ = self.runtime.clear_done();
            }
            Err(err) => self.status_message = Some(format!("reload failed: {err}")),
        }
    }

    pub(super) fn set_all_files(&mut self, files: Vec<FileDiff>) {
        let display_files = files.clone();
        self.all_files = files;
        let current_hashes: anyhow::Result<HashMap<String, String>> = self
            .all_files
            .iter()
            .map(|file| {
                Ok((
                    file.path.clone(),
                    git::diff_hash(&self.repo, &self.resolved, std::slice::from_ref(file))?,
                ))
            })
            .collect();
        if let Err(err) =
            current_hashes.and_then(|hashes| self.store.sync_viewed(&hashes).map(|_| ()))
        {
            self.status_message = Some(format!("state save failed: {err}"));
        }
        self.viewed_files = self.store.viewed_files().clone();
        self.mark_outdated_comments();
        self.set_display_files(display_files);
        self.ensure_comment_inbox_cursor();
    }

    fn set_display_files(&mut self, mut files: Vec<FileDiff>) {
        let current_path = self.current_file_path().map(str::to_string);
        let current_row = self.rows.get(self.cursor).copied();
        let tree_selection = self
            .file_tree
            .selected()
            .map(|node| (node.path.clone(), std::mem::discriminant(&node.kind)));
        files.sort_by(|left, right| compare_paths(&left.path, &right.path));
        self.files = files;
        self.scroll_horizontal(0);
        self.highlights.clear();
        // in-flight のリクエストは古い FileDiff / 古い index を参照している。
        // ここで generation を上げると drain_results 側で自動的に捨てられる。
        self.highlight_service.bump_generation();
        self.refresh_rows();
        if let Some(path) = current_path.as_deref()
            && let Some(file) = self.files.iter().position(|file| file.path == path)
        {
            // 対象ファイルの diff 内容が変わっていなければ同じ行へ戻す。
            // hunk/line がずれて一致しなくなっていたらファイルヘッダへフォールバックする
            let position = current_row
                .map(|row| row.with_file_index(file))
                .and_then(|row| self.rows.iter().position(|r| *r == row))
                .or_else(|| {
                    self.rows
                        .iter()
                        .position(|row| matches!(row, Row::File(index) if *index == file))
                });
            if let Some(position) = position {
                self.cursor = position;
            }
        }
        self.file_tree.rebuild(
            self.files
                .iter()
                .enumerate()
                .map(|(index, file)| (file.path.clone(), index)),
        );
        // 同じ leaf path を持つファイルとディレクトリを混同しないよう、kind も含めて
        // 保持判定する。File の file_index は rebuild で変動するため discriminant で比較する
        let tree_selection_retained = tree_selection.is_some_and(|(path, kind)| {
            self.file_tree
                .selected()
                .is_some_and(|node| node.path == path && std::mem::discriminant(&node.kind) == kind)
        });
        if (self.focus == Pane::Diff || !tree_selection_retained)
            && let Some(path) = self.current_file_path().map(str::to_string)
        {
            self.file_tree.focus_file_path(&path);
        }
    }

    pub(super) fn toggle_file_viewed(&mut self) {
        let Some(row) = self.rows.get(self.cursor) else {
            return;
        };
        let file = row.file_index();
        let path = self.files[file].path.clone();
        let result = if self.store.viewed_files().contains_key(&path) {
            self.store.clear_viewed(&path)
        } else {
            let Some(all_file) = self.all_files.iter().find(|file| file.path == path) else {
                self.status_message =
                    Some("viewed state failed: file not found in all changes".into());
                return;
            };
            let hash =
                match git::diff_hash(&self.repo, &self.resolved, std::slice::from_ref(all_file)) {
                    Ok(hash) => hash,
                    Err(err) => {
                        self.status_message = Some(format!("viewed state failed: {err}"));
                        return;
                    }
                };
            self.store.set_viewed(path, hash)
        };
        if let Err(err) = result {
            self.status_message = Some(format!("state save failed: {err}"));
            return;
        }
        self.viewed_files = self.store.viewed_files().clone();
        self.select_anchor = None;
        self.refresh_rows();
        if let Some(header) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::File(f) if *f == file))
        {
            self.cursor = header;
        }
    }

    pub(super) fn toggle_current_file_staged(&mut self) {
        let Some(file) = self.rows.get(self.cursor).map(Row::file_index) else {
            return;
        };
        self.toggle_file_staged(file);
    }

    pub(super) fn toggle_file_staged(&mut self, file: usize) {
        let Some(diff) = self.files.get(file) else {
            return;
        };
        let path = diff.path.clone();
        if diff.stage == StageState::Committed {
            self.status_message = Some(if self.resolved.head.is_some() {
                "staging is unavailable when reviewing commits".into()
            } else {
                format!("{path} has no uncommitted changes")
            });
            return;
        }
        let was_staged = diff.stage == StageState::Staged;
        let result = if was_staged {
            git::unstage_file(&self.repo, diff)
        } else {
            git::stage_file(&self.repo, diff)
        };
        match result {
            Ok(()) => {
                self.reload();
                if self.status_message.is_none() {
                    self.status_message = Some(if was_staged {
                        format!("unstaged {path}")
                    } else {
                        format!("staged {path}")
                    });
                }
            }
            Err(err) => self.status_message = Some(format!("stage toggle failed: {err}")),
        }
    }

    pub(super) fn mark_staged_files_viewed(&mut self) {
        let viewed: anyhow::Result<Vec<(String, String)>> = self
            .all_files
            .iter()
            .filter(|file| file.stage == StageState::Staged)
            .filter(|file| !self.viewed_files.contains_key(&file.path))
            .map(|file| {
                Ok((
                    file.path.clone(),
                    git::diff_hash(&self.repo, &self.resolved, std::slice::from_ref(file))?,
                ))
            })
            .collect();
        let viewed = match viewed {
            Ok(viewed) => viewed,
            Err(err) => {
                self.status_message = Some(format!("viewed state failed: {err}"));
                return;
            }
        };
        if viewed.is_empty() {
            self.status_message = Some("no unviewed staged files".into());
            return;
        }
        let count = viewed.len();
        if let Err(err) = self.store.set_viewed_many(viewed) {
            self.status_message = Some(format!("state save failed: {err}"));
            return;
        }
        self.viewed_files = self.store.viewed_files().clone();
        self.select_anchor = None;
        self.refresh_rows();
        self.status_message = Some(format!("marked {count} staged file(s) viewed"));
    }

    pub fn is_file_viewed(&self, file: usize) -> bool {
        self.files
            .get(file)
            .is_some_and(|file| self.viewed_files.contains_key(&file.path))
    }

    // approved.md に残す比較の両端。未コミット差分では session の HEAD だけを記録する。
    fn approved_audit(&self) -> Vec<(&'static str, String)> {
        let Some(label) = &self.target.label else {
            return self
                .store
                .scope()
                .map(|head| vec![("head", head.to_string())])
                .unwrap_or_default();
        };
        let mut audit = vec![("target", label.clone())];
        if let Some(base) = self.resolved.base {
            audit.push(("base", base.to_string()));
        }
        // new 側が working tree なら、その時点の HEAD を記録する
        let head = match self.resolved.head {
            Some(head) => Some(head.to_string()),
            None => git::head_id(&self.repo),
        };
        if let Some(head) = head {
            audit.push(("head", head));
        }
        audit
    }
}

// approve event 本文の echo に、audit 用の frontmatter を augment する。
// event 側の本文 (---miel-event: approved... ここが本体--- 見出し + 本文) の
// 先頭 frontmatter を差し替えて比較対象 / approved_at / approved_diff_hash を刻む。
fn render_approved_marker(
    approved_body: &str,
    audit: &[(&str, String)],
    approved_diff_hash: &str,
    approved_at: String,
) -> String {
    // event body: "---\n<frontmatter>\n---\n\n# Approved\n..."
    // frontmatter 本文を parse せず、単純に区切り "---\n" ... "\n---\n" の中身
    // を書き換える。event 側で確実にこの形式で吐かれる前提。
    let mut out = String::from("---\n");
    if let Some(rest) = approved_body.strip_prefix("---\n")
        && let Some((frontmatter, tail)) = rest.split_once("\n---\n")
    {
        out.push_str(frontmatter);
        out.push('\n');
        for (key, value) in audit {
            out.push_str(&format!("{key}: {value}\n"));
        }
        out.push_str(&format!("approved_at: {approved_at}\n"));
        out.push_str(&format!("approved_diff_hash: {approved_diff_hash}\n"));
        out.push_str("---\n");
        out.push_str(tail);
        return out;
    }
    // 想定外の形式は event body をそのまま返す (frontmatter augment 諦め)
    approved_body.to_string()
}

fn render_done_marker(report: &CompletionReport, done_at: &str) -> String {
    let mut out = String::from("---\nmiel-event: done\n");
    if let Some(session_id) = &report.session_id {
        out.push_str(&format!("session: {session_id}\n"));
    }
    out.push_str(&format!("generation: {}\n", report.generation));
    if let Some(round) = report.round {
        out.push_str(&format!("round: {round}\n"));
    }
    out.push_str(&format!("done_at: {done_at}\n"));
    out.push_str("---\n\n# Done\n\n");
    if let Some(message) = &report.message {
        out.push_str(message);
        if !message.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}
