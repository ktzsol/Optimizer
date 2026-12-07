//! The in-memory result of a scan.
//!
//! Nodes live in one arena addressed by `u32`. A directory's children are allocated
//! together, so they occupy a contiguous id range and always have higher ids than their
//! parent; that makes size aggregation a single reverse pass. Names are kept in one shared
//! byte buffer instead of a `String` per node.

use core_types::{ExtensionStat, LargeFile, NodeChildren, NodeKind, ScanSummary, TreeNode};

pub const NO_PARENT: u32 = u32::MAX;
const MAX_CHILDREN_SHOWN: usize = 60;
const LUMP_NAME: &str = "Files not listed individually";

#[derive(Clone, Copy)]
struct Node {
    name_off: u32,
    name_len: u16,
    kind: NodeKind,
    parent: u32,
    child_start: u32,
    child_count: u32,
    /// Total bytes in this subtree (a file's own size for files).
    size: u64,
    /// Total files in this subtree.
    files: u64,
    /// Bytes / count of this directory's direct files that aren't separate nodes.
    own_bytes: u64,
    own_files: u64,
}

/// A child to add under a directory.
pub struct NewChild {
    pub name: String,
    pub kind: NodeKind,
    /// Size for `File` nodes; zero for everything else.
    pub size: u64,
}

pub struct TreeBuilder {
    nodes: Vec<Node>,
    names: Vec<u8>,
}

impl TreeBuilder {
    pub fn new(root_name: &str) -> Self {
        let mut b = Self { nodes: Vec::new(), names: Vec::new() };
        let (off, len) = b.push_name(root_name);
        b.nodes.push(Node {
            name_off: off,
            name_len: len,
            kind: NodeKind::Directory,
            parent: NO_PARENT,
            child_start: 0,
            child_count: 0,
            size: 0,
            files: 0,
            own_bytes: 0,
            own_files: 0,
        });
        b
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    fn push_name(&mut self, name: &str) -> (u32, u16) {
        let bytes = name.as_bytes();
        // Win32 names are at most 255 UTF-16 units (< 800 UTF-8 bytes); clamp anyway.
        let mut end = bytes.len().min(u16::MAX as usize);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let off = self.names.len() as u32;
        self.names.extend_from_slice(&bytes[..end]);
        (off, end as u16)
    }

    /// Records `parent`'s direct-file lump and appends its children. Returns their first id.
    pub fn add_children(&mut self, parent: u32, own_bytes: u64, own_files: u64, kids: Vec<NewChild>) -> u32 {
        let start = self.nodes.len() as u32;
        let count = kids.len() as u32;
        for kid in kids {
            let (off, len) = self.push_name(&kid.name);
            let is_file = kid.kind == NodeKind::File;
            self.nodes.push(Node {
                name_off: off,
                name_len: len,
                kind: kid.kind,
                parent,
                child_start: 0,
                child_count: 0,
                size: if is_file { kid.size } else { 0 },
                files: u64::from(is_file),
                own_bytes: 0,
                own_files: 0,
            });
        }
        let p = &mut self.nodes[parent as usize];
        p.child_start = start;
        p.child_count = count;
        p.own_bytes = own_bytes;
        p.own_files = own_files;
        start
    }

    /// Adds bytes/files to a directory's lump (used for folders folded into their parent).
    pub fn add_to_lump(&mut self, node: u32, bytes: u64, files: u64) {
        let n = &mut self.nodes[node as usize];
        n.own_bytes += bytes;
        n.own_files += files;
    }

    /// Re-labels a node, e.g. a directory that turned out to be unreadable.
    pub fn set_kind(&mut self, node: u32, kind: NodeKind) {
        self.nodes[node as usize].kind = kind;
    }

    pub fn finish(mut self, stats: ScanStats) -> ScanTree {
        for n in &mut self.nodes {
            if n.kind != NodeKind::File {
                n.size = n.own_bytes;
                n.files = n.own_files;
            }
        }
        // Children have higher ids than their parents, so one reverse pass sums every subtree.
        for i in (1..self.nodes.len()).rev() {
            let (size, files, parent) = (self.nodes[i].size, self.nodes[i].files, self.nodes[i].parent);
            let p = &mut self.nodes[parent as usize];
            p.size += size;
            p.files += files;
        }
        ScanTree { nodes: self.nodes, names: self.names, stats }
    }
}

/// Facts gathered during the walk, independent of the tree.
#[derive(Debug, Clone, Default)]
pub struct ScanStats {
    pub drive_id: String,
    pub display_root: String,
    pub scan_id: u32,
    pub finished_at: u64,
    pub drive_used: u64,
    pub total_dirs: u64,
    pub cloud_only_bytes: u64,
    pub skipped_count: u64,
    pub skipped_paths: Vec<String>,
    pub largest: Vec<LargeEntry>,
    pub extensions: Vec<ExtensionStat>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargeEntry {
    pub name: String,
    /// The folder's node id.
    pub folder: u32,
    pub size: u64,
    pub modified: u64,
}

pub struct ScanTree {
    nodes: Vec<Node>,
    names: Vec<u8>,
    pub stats: ScanStats,
}

impl ScanTree {
    fn name(&self, n: &Node) -> String {
        let bytes = &self.names[n.name_off as usize..n.name_off as usize + n.name_len as usize];
        String::from_utf8_lossy(bytes).into_owned()
    }

    fn dto(&self, id: u32) -> TreeNode {
        let n = &self.nodes[id as usize];
        TreeNode {
            id,
            name: self.name(n),
            kind: n.kind,
            size: n.size,
            files: n.files,
            has_children: n.child_count > 0 || n.own_files > 0,
            removed: false,
        }
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn total_bytes(&self) -> u64 {
        self.nodes[0].size
    }

    pub fn total_files(&self) -> u64 {
        self.nodes[0].files
    }

    /// Full path of a node, e.g. `C:\Users\me`.
    pub fn path_of(&self, id: u32) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut cur = id;
        if cur as usize >= self.nodes.len() {
            return None;
        }
        while cur != 0 {
            let n = &self.nodes[cur as usize];
            parts.push(self.name(n));
            cur = n.parent;
        }
        let mut path = self.stats.display_root.clone();
        for part in parts.iter().rev() {
            if !path.ends_with('\\') {
                path.push('\\');
            }
            path.push_str(part);
        }
        Some(path)
    }

    /// Size of a node as the scan counted it.
    pub fn node_size(&self, id: u32) -> Option<u64> {
        self.nodes.get(id as usize).map(|n| n.size)
    }

    /// Size of a `largest_files` entry.
    pub fn large_file_size(&self, index: usize) -> Option<u64> {
        self.stats.largest.get(index).map(|e| e.size)
    }

    /// Path of a `largest_files` entry.
    pub fn large_file_path(&self, index: usize) -> Option<String> {
        let e = self.stats.largest.get(index)?;
        let mut path = self.path_of(e.folder)?;
        if !path.ends_with('\\') {
            path.push('\\');
        }
        path.push_str(&e.name);
        Some(path)
    }

    pub fn children(&self, id: u32) -> Option<NodeChildren> {
        let n = self.nodes.get(id as usize)?;
        let mut rows: Vec<TreeNode> = (n.child_start..n.child_start + n.child_count).map(|c| self.dto(c)).collect();
        if n.own_files > 0 {
            rows.push(TreeNode {
                id,
                name: LUMP_NAME.to_owned(),
                kind: NodeKind::FilesLump,
                size: n.own_bytes,
                files: n.own_files,
                has_children: false,
                removed: false,
            });
        }
        rows.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
        let hidden = rows.split_off(rows.len().min(MAX_CHILDREN_SHOWN));

        let mut breadcrumb = Vec::new();
        let mut cur = id;
        loop {
            breadcrumb.push(self.dto(cur));
            let parent = self.nodes[cur as usize].parent;
            if parent == NO_PARENT {
                break;
            }
            cur = parent;
        }
        breadcrumb.reverse();

        Some(NodeChildren {
            node: self.dto(id),
            path: self.path_of(id)?,
            breadcrumb,
            children: rows,
            hidden_count: hidden.len() as u64,
            hidden_bytes: hidden.iter().map(|h| h.size).sum(),
        })
    }

    pub fn summary(&self) -> ScanSummary {
        let s = &self.stats;
        ScanSummary {
            scan_id: s.scan_id,
            drive_id: s.drive_id.clone(),
            finished_at: s.finished_at,
            total_bytes: self.total_bytes(),
            total_files: self.total_files(),
            total_dirs: s.total_dirs,
            cloud_only_bytes: s.cloud_only_bytes,
            drive_used: s.drive_used,
            skipped_count: s.skipped_count,
            skipped_paths: s.skipped_paths.clone(),
            largest_files: s
                .largest
                .iter()
                .map(|e| LargeFile {
                    name: e.name.clone(),
                    folder: self.path_of(e.folder).unwrap_or_default(),
                    size: e.size,
                    modified: e.modified,
                    removed: false,
                })
                .collect(),
            extensions: s.extensions.clone(),
            truncated: s.truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64) -> NewChild {
        NewChild { name: name.to_owned(), kind: NodeKind::File, size }
    }

    fn dir(name: &str) -> NewChild {
        NewChild { name: name.to_owned(), kind: NodeKind::Directory, size: 0 }
    }

    /// C:\ (lump 10 B/2 files) -> a (lump 5/1) -> big.bin 100, b.txt 50 ; -> z (empty) ; -> link
    fn sample() -> ScanTree {
        let mut b = TreeBuilder::new("C:\\");
        let start = b.add_children(
            0,
            10,
            2,
            vec![dir("a"), dir("z"), NewChild { name: "link".into(), kind: NodeKind::Link, size: 0 }],
        );
        b.add_children(start, 5, 1, vec![file("big.bin", 100), file("b.txt", 50)]);
        b.add_children(start + 1, 0, 0, vec![]);
        b.finish(ScanStats { display_root: "C:\\".into(), ..ScanStats::default() })
    }

    #[test]
    fn sizes_aggregate_bottom_up() {
        let t = sample();
        assert_eq!(t.total_bytes(), 10 + 5 + 100 + 50);
        assert_eq!(t.total_files(), 2 + 1 + 2);
        let root = t.children(0).unwrap();
        let a = root.children.iter().find(|c| c.name == "a").unwrap();
        assert_eq!((a.size, a.files), (155, 3));
    }

    #[test]
    fn children_sorted_with_lump_and_flags() {
        let t = sample();
        let root = t.children(0).unwrap();
        let names: Vec<_> = root.children.iter().map(|c| (c.name.as_str(), c.kind)).collect();
        assert_eq!(names[0], ("a", NodeKind::Directory));
        assert!(names.contains(&(LUMP_NAME, NodeKind::FilesLump)));
        let z = root.children.iter().find(|c| c.name == "z").unwrap();
        assert!(!z.has_children);
        let link = root.children.iter().find(|c| c.name == "link").unwrap();
        assert!(!link.has_children && link.size == 0);
        assert_eq!(root.hidden_count, 0);
    }

    #[test]
    fn paths_and_breadcrumbs() {
        let t = sample();
        assert_eq!(t.path_of(0).unwrap(), "C:\\");
        let a = t.children(0).unwrap().children.iter().find(|c| c.name == "a").unwrap().id;
        assert_eq!(t.path_of(a).unwrap(), "C:\\a");
        let big = t.children(a).unwrap().children[0].clone();
        assert_eq!(big.name, "big.bin");
        assert_eq!(t.path_of(big.id).unwrap(), "C:\\a\\big.bin");
        let crumbs: Vec<_> = t.children(a).unwrap().breadcrumb.iter().map(|c| c.name.clone()).collect();
        assert_eq!(crumbs, ["C:\\", "a"]);
        assert!(t.path_of(9999).is_none());
        assert!(t.children(9999).is_none());
    }

    #[test]
    fn long_listings_are_cut_with_totals() {
        let mut b = TreeBuilder::new("D:\\");
        let kids: Vec<_> = (0..100).map(|i| file(&format!("f{i:03}"), 1000 - i as u64)).collect();
        b.add_children(0, 0, 0, kids);
        let t = b.finish(ScanStats { display_root: "D:\\".into(), ..ScanStats::default() });
        let c = t.children(0).unwrap();
        assert_eq!(c.children.len(), MAX_CHILDREN_SHOWN);
        assert_eq!(c.hidden_count, 40);
        assert_eq!(c.hidden_bytes, (60..100).map(|i| 1000 - i as u64).sum::<u64>());
        assert!(c.children.windows(2).all(|w| w[0].size >= w[1].size));
    }

    #[test]
    fn unicode_and_oversized_names_survive() {
        let mut b = TreeBuilder::new("C:\\");
        let long = "\u{130}".repeat(40_000); // 2 bytes each: exceeds u16 as UTF-8
        b.add_children(0, 0, 0, vec![file("İstanbul 🗂.txt", 1), file(&long, 2)]);
        let t = b.finish(ScanStats { display_root: "C:\\".into(), ..ScanStats::default() });
        let c = t.children(0).unwrap();
        assert!(c.children.iter().any(|n| n.name == "İstanbul 🗂.txt"));
        assert!(c.children.iter().all(|n| n.name.chars().all(|ch| ch != '\u{FFFD}')));
    }
}
