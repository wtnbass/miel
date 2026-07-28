use crate::file_tree::compare_paths;
use crate::git::FileDiff;
use crate::state::{Comment, CommentStatus};

#[derive(Default)]
pub struct CommentInbox {
    pub visible: bool,
    pub cursor_id: Option<u64>,
    pub scroll: usize,
}

impl CommentInbox {
    pub fn active_comment_ids(
        &self,
        visible_files: &[FileDiff],
        all_files: &[FileDiff],
        comments: &[Comment],
    ) -> Vec<u64> {
        let active = |comment: &&Comment| comment.status != CommentStatus::Resolved;
        let mut ids = Vec::new();
        for file in visible_files {
            ids.extend(
                comments
                    .iter()
                    .filter(active)
                    .filter(|comment| comment.path == file.path)
                    .map(|comment| comment.id),
            );
        }

        let mut detached: Vec<&Comment> = comments
            .iter()
            .filter(active)
            .filter(|comment| !all_files.iter().any(|file| file.path == comment.path))
            .collect();
        detached.sort_by(|left, right| {
            compare_paths(&left.path, &right.path).then(left.id.cmp(&right.id))
        });
        ids.extend(detached.into_iter().map(|comment| comment.id));
        ids
    }

    pub fn is_detached(comment: &Comment, all_files: &[FileDiff]) -> bool {
        !all_files.iter().any(|file| file.path == comment.path)
    }

    pub fn ensure_cursor(&mut self, ids: &[u64]) {
        if !self.cursor_id.is_some_and(|id| ids.contains(&id)) {
            self.cursor_id = ids.first().copied();
            self.scroll = 0;
        }
    }

    pub fn move_cursor(&mut self, ids: &[u64], delta: isize) {
        if ids.is_empty() {
            self.cursor_id = None;
            return;
        }
        let current = self
            .cursor_id
            .and_then(|id| ids.iter().position(|candidate| *candidate == id))
            .unwrap_or_default();
        let target = if delta == isize::MAX {
            ids.len() - 1
        } else {
            (current as isize + delta).clamp(0, ids.len() as isize - 1) as usize
        };
        self.cursor_id = Some(ids[target]);
    }

    pub fn select_after(&mut self, ids: &[u64], previous_index: usize) {
        self.cursor_id = ids
            .get(previous_index.min(ids.len().saturating_sub(1)))
            .copied();
        if ids.is_empty() {
            self.scroll = 0;
        }
    }
}
