use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Directory,
    File { file_index: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub kind: NodeKind,
}

#[derive(Default)]
struct Directory {
    directories: BTreeMap<String, Directory>,
    files: BTreeMap<String, (String, usize)>,
}

#[derive(Default)]
pub struct FileTree {
    nodes: Vec<Node>,
    visible: Vec<usize>,
    expanded: HashSet<String>,
    known_directories: HashSet<String>,
    pub cursor: usize,
    pub scroll: usize,
}

// 描画される tree と同じ順序で leaf path を比較する: 各階層でディレクトリを先に、
// 続けて名前の辞書順にする。
pub fn compare_paths(left: &str, right: &str) -> Ordering {
    let left: Vec<&str> = left.split('/').filter(|part| !part.is_empty()).collect();
    let right: Vec<&str> = right.split('/').filter(|part| !part.is_empty()).collect();

    for index in 0..left.len().min(right.len()) {
        let left_is_directory = index + 1 < left.len();
        let right_is_directory = index + 1 < right.len();
        match (left_is_directory, right_is_directory) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        match left[index].cmp(right[index]) {
            Ordering::Equal => {}
            ordering => return ordering,
        }
    }
    left.len().cmp(&right.len())
}

impl FileTree {
    pub fn rebuild(&mut self, entries: impl IntoIterator<Item = (String, usize)>) {
        let selected = self
            .selected()
            .map(|node| (node.path.clone(), node.kind.clone()));
        let mut root = Directory::default();
        let mut directories = HashSet::new();

        for (path, file_index) in entries {
            let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
            let Some((name, parents)) = parts.split_last() else {
                continue;
            };
            let mut directory = &mut root;
            let mut parent_path = String::new();
            for part in parents {
                if !parent_path.is_empty() {
                    parent_path.push('/');
                }
                parent_path.push_str(part);
                directories.insert(parent_path.clone());
                directory = directory
                    .directories
                    .entry((*part).to_string())
                    .or_default();
            }
            directory
                .files
                .insert((*name).to_string(), (path, file_index));
        }

        // ディレクトリは初回出現時に展開済みとする。既知の path は状態を保持する
        for path in directories {
            if self.known_directories.insert(path.clone()) {
                self.expanded.insert(path);
            }
        }

        self.nodes.clear();
        flatten(&root, "", 0, &mut self.nodes);
        self.refresh_visible();
        match selected {
            Some((path, NodeKind::File { .. })) => {
                self.focus_file_path(&path);
            }
            Some((path, NodeKind::Directory)) => {
                self.focus_directory_path(&path);
            }
            None => {
                self.cursor = self.cursor.min(self.visible.len().saturating_sub(1));
            }
        }
    }

    pub fn visible_nodes(&self) -> impl Iterator<Item = &Node> {
        self.visible.iter().map(|index| &self.nodes[*index])
    }

    pub fn selected(&self) -> Option<&Node> {
        self.visible
            .get(self.cursor)
            .and_then(|index| self.nodes.get(*index))
    }

    pub fn selected_file(&self) -> Option<usize> {
        match self.selected()?.kind {
            NodeKind::File { file_index } => Some(file_index),
            NodeKind::Directory => None,
        }
    }

    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    // current file との同期など、ファイルへの遷移だけに使う。
    // 同じ leaf path を持つディレクトリと衝突しても必ずファイル側へ届く。
    pub fn focus_file_path(&mut self, path: &str) -> bool {
        self.focus_matching(|node| node.path == path && matches!(node.kind, NodeKind::File { .. }))
    }

    // ディレクトリの開閉・親への移動など、ディレクトリへの遷移だけに使う。
    pub fn focus_directory_path(&mut self, path: &str) -> bool {
        self.focus_matching(|node| node.path == path && matches!(node.kind, NodeKind::Directory))
    }

    fn focus_matching(&mut self, pred: impl Fn(&Node) -> bool) -> bool {
        let Some(cursor) = self
            .visible
            .iter()
            .position(|index| pred(&self.nodes[*index]))
        else {
            return false;
        };
        self.cursor = cursor;
        true
    }

    pub fn move_cursor(&mut self, delta: isize) {
        if self.visible.is_empty() {
            self.cursor = 0;
            return;
        }
        self.cursor = (self.cursor as isize)
            .saturating_add(delta)
            .clamp(0, self.visible.len() as isize - 1) as usize;
    }

    pub fn set_cursor(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.visible.len().saturating_sub(1));
    }

    pub fn toggle_directory(&mut self) -> bool {
        let Some(node) = self.selected() else {
            return false;
        };
        if !matches!(node.kind, NodeKind::Directory) {
            return false;
        }
        let path = node.path.clone();
        if !self.expanded.remove(&path) {
            self.expanded.insert(path.clone());
        }
        self.refresh_visible();
        self.focus_directory_path(&path);
        true
    }

    pub fn expand_or_open(&mut self) -> Option<usize> {
        let node = self.selected()?.clone();
        match node.kind {
            NodeKind::File { file_index } => Some(file_index),
            NodeKind::Directory => {
                if self.expanded.insert(node.path.clone()) {
                    self.refresh_visible();
                    self.focus_directory_path(&node.path);
                }
                None
            }
        }
    }

    pub fn collapse_or_parent(&mut self) {
        let Some(node) = self.selected().cloned() else {
            return;
        };
        if matches!(node.kind, NodeKind::Directory) && self.expanded.remove(&node.path) {
            self.refresh_visible();
            self.focus_directory_path(&node.path);
            return;
        }
        let Some((parent, _)) = node.path.rsplit_once('/') else {
            return;
        };
        self.focus_directory_path(parent);
    }

    pub fn is_expanded(&self, path: &str) -> bool {
        self.expanded.contains(path)
    }

    pub fn ensure_cursor_visible(&mut self, height: usize) {
        if height == 0 {
            self.scroll = 0;
            return;
        }
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor >= self.scroll + height {
            self.scroll = self.cursor + 1 - height;
        }
        self.scroll = self.scroll.min(self.visible.len().saturating_sub(height));
    }

    fn refresh_visible(&mut self) {
        self.visible.clear();
        let mut collapsed_depth = None;
        for (index, node) in self.nodes.iter().enumerate() {
            if collapsed_depth.is_some_and(|depth| node.depth > depth) {
                continue;
            }
            collapsed_depth = None;
            self.visible.push(index);
            if matches!(node.kind, NodeKind::Directory) && !self.expanded.contains(&node.path) {
                collapsed_depth = Some(node.depth);
            }
        }
        self.cursor = self.cursor.min(self.visible.len().saturating_sub(1));
        self.scroll = self.scroll.min(self.visible.len().saturating_sub(1));
    }
}

fn flatten(directory: &Directory, parent: &str, depth: usize, nodes: &mut Vec<Node>) {
    for (name, child) in &directory.directories {
        let path = join(parent, name);
        nodes.push(Node {
            path: path.clone(),
            name: name.clone(),
            depth,
            kind: NodeKind::Directory,
        });
        flatten(child, &path, depth + 1, nodes);
    }
    for (name, (path, file_index)) in &directory.files {
        nodes.push(Node {
            path: path.clone(),
            name: name.clone(),
            depth,
            kind: NodeKind::File {
                file_index: *file_index,
            },
        });
    }
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(tree: &FileTree) -> Vec<String> {
        tree.visible_nodes()
            .map(|node| format!("{}{}", "  ".repeat(node.depth), node.name))
            .collect()
    }

    #[test]
    fn directories_sort_before_files_and_start_expanded() {
        let mut tree = FileTree::default();
        tree.rebuild([
            ("z.txt".into(), 0),
            ("src/ui.rs".into(), 1),
            ("a.txt".into(), 2),
            ("docs/design.md".into(), 3),
        ]);

        assert_eq!(
            labels(&tree),
            ["docs", "  design.md", "src", "  ui.rs", "a.txt", "z.txt"]
        );
    }

    #[test]
    fn path_comparison_matches_tree_leaf_order() {
        let mut paths = vec![
            "README.md",
            "src/ui.rs",
            "docs/adr/0001.md",
            "docs/design.md",
            "Cargo.toml",
            "src/app.rs",
        ];
        paths.sort_by(|left, right| compare_paths(left, right));

        assert_eq!(
            paths,
            [
                "docs/adr/0001.md",
                "docs/design.md",
                "src/app.rs",
                "src/ui.rs",
                "Cargo.toml",
                "README.md",
            ]
        );
    }

    #[test]
    fn collapse_hides_descendants_and_h_on_file_moves_to_parent() {
        let mut tree = FileTree::default();
        tree.rebuild([("src/app.rs".into(), 0), ("src/nested/ui.rs".into(), 1)]);
        tree.focus_file_path("src/nested/ui.rs");
        tree.collapse_or_parent();
        assert_eq!(tree.selected().unwrap().path, "src/nested");
        tree.collapse_or_parent();
        assert_eq!(labels(&tree), ["src", "  nested", "  app.rs"]);
        tree.collapse_or_parent();
        tree.collapse_or_parent();

        assert_eq!(labels(&tree), ["src"]);
        assert!(!tree.is_expanded("src"));
    }

    #[test]
    fn rebuild_retains_directory_state_and_selected_path() {
        let mut tree = FileTree::default();
        tree.rebuild([("src/app.rs".into(), 0), ("docs/design.md".into(), 1)]);
        tree.focus_directory_path("src");
        tree.toggle_directory();
        tree.focus_file_path("docs/design.md");

        tree.rebuild([("src/ui.rs".into(), 0), ("docs/design.md".into(), 1)]);

        assert_eq!(tree.selected().unwrap().path, "docs/design.md");
        assert!(!tree.is_expanded("src"));
    }

    #[test]
    fn focus_file_path_reaches_file_even_when_a_directory_shares_the_same_leaf_path() {
        let mut tree = FileTree::default();
        tree.rebuild([("docs".into(), 0), ("docs/design.md".into(), 1)]);

        assert!(tree.focus_directory_path("docs"));
        assert_eq!(tree.selected().unwrap().kind, NodeKind::Directory);

        assert!(tree.focus_file_path("docs"));
        assert_eq!(
            tree.selected().unwrap().kind,
            NodeKind::File { file_index: 0 }
        );
    }
}
