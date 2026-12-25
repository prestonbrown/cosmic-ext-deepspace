//! The scanned tree: one flat node table plus one name buffer.
//!
//! Children of a directory occupy a contiguous id range, and ids never
//! change. Removing an item flags it and subtracts it from its ancestors.

use crate::event::NodeKind;
use crate::size::SizeMode;
use std::ffi::OsStr;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub type NodeId = u32;

/// Id of the scanned root.
pub const ROOT: NodeId = 0;
const NO_PARENT: u32 = u32::MAX;

const UNREADABLE: u8 = 1;
const REMOVED: u8 = 2;

struct Slot {
    allocated: u64,
    apparent: u64,
    mtime: u32,
    name_off: u32,
    parent: u32,
    first_child: u32,
    child_count: u32,
    entries: u32,
    name_len: u8,
    kind: NodeKind,
    flags: u8,
}

/// One directory entry as read from disk, before it is in the tree.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub allocated: u64,
    pub apparent: u64,
    pub mtime: u32,
    pub kind: NodeKind,
    pub name_len: u8,
}

/// The contents of one directory: entries and their names back to back.
#[derive(Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub names: Vec<u8>,
}

impl Listing {
    /// Linux limits names to 255 bytes, so the length fits a byte. A longer
    /// name is refused rather than cut.
    pub fn push(&mut self, name: &OsStr, mut entry: Entry) -> bool {
        let Ok(len) = u8::try_from(name.len()) else {
            return false;
        };
        entry.name_len = len;
        self.names.extend_from_slice(name.as_bytes());
        self.entries.push(entry);
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.names.clear();
    }
}

/// Result of [`Tree::largest_children`].
#[derive(Debug, PartialEq, Eq)]
pub struct Largest {
    pub ids: Vec<NodeId>,
    /// Items left out.
    pub rest_count: usize,
    /// Size not covered by `ids`: the items left out and the folder itself.
    pub rest_size: u64,
}

pub struct Tree {
    root_path: PathBuf,
    nodes: Vec<Slot>,
    names: Vec<u8>,
    errors: Vec<(NodeId, String)>,
}

impl Tree {
    pub fn new(root_path: PathBuf, root: Entry) -> Tree {
        Tree {
            root_path,
            nodes: vec![Slot::new(&root, 0, NO_PARENT)],
            names: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Adds the contents of `dir` and their sizes to every ancestor. Returns
    /// the id of the first entry; the others follow in order. `None` when the
    /// tree is at its size limit (4 billion entries or 4 GiB of names).
    pub fn add_listing(&mut self, dir: NodeId, listing: &Listing) -> Option<NodeId> {
        let first = u32::try_from(self.nodes.len()).ok()?;
        let count = u32::try_from(listing.entries.len()).ok()?;
        first.checked_add(count).filter(|&end| end < NO_PARENT)?;
        let mut name_off = u32::try_from(self.names.len()).ok()?;
        name_off.checked_add(u32::try_from(listing.names.len()).ok()?)?;

        let (mut allocated, mut apparent) = (0, 0);
        self.names.extend_from_slice(&listing.names);
        for e in &listing.entries {
            allocated += e.allocated;
            apparent += e.apparent;
            self.nodes.push(Slot::new(e, name_off, dir));
            name_off += u32::from(e.name_len);
        }
        let slot = &mut self.nodes[dir as usize];
        slot.first_child = first;
        slot.child_count = count;
        let mut cur = dir;
        while cur != NO_PARENT {
            let n = &mut self.nodes[cur as usize];
            n.allocated += allocated;
            n.apparent += apparent;
            n.entries += count;
            cur = n.parent;
        }
        Some(first)
    }

    /// Records that `dir` (or part of it) could not be read. Nothing is
    /// recorded for a removed folder.
    pub fn add_error(&mut self, dir: NodeId, message: String) {
        if !self.is_live(dir) {
            return;
        }
        self.nodes[dir as usize].flags |= UNREADABLE;
        self.errors.push((dir, message));
    }

    /// Takes an item out of the tree and out of its ancestors' totals.
    /// Its contents go with it. The root stays.
    pub fn remove(&mut self, id: NodeId) {
        if id == ROOT || !self.is_live(id) {
            return;
        }
        let n = &mut self.nodes[id as usize];
        n.flags |= REMOVED;
        let (allocated, apparent, count) = (n.allocated, n.apparent, n.entries + 1);
        let mut cur = n.parent;
        while cur != NO_PARENT {
            let n = &mut self.nodes[cur as usize];
            n.allocated -= allocated;
            n.apparent -= apparent;
            n.entries -= count;
            cur = n.parent;
        }
    }

    /// Takes back [`Tree::remove`]. When several were removed, take them
    /// back newest first.
    pub fn restore(&mut self, id: NodeId) {
        let n = &mut self.nodes[id as usize];
        if n.flags & REMOVED == 0 {
            return;
        }
        n.flags &= !REMOVED;
        let (allocated, apparent, count) = (n.allocated, n.apparent, n.entries + 1);
        let mut cur = n.parent;
        while cur != NO_PARENT {
            let n = &mut self.nodes[cur as usize];
            n.allocated += allocated;
            n.apparent += apparent;
            n.entries += count;
            cur = n.parent;
        }
    }

    /// False once the item or a folder above it has been removed.
    pub fn is_live(&self, id: NodeId) -> bool {
        self.ancestors(id)
            .all(|i| self.nodes[i as usize].flags & REMOVED == 0)
    }

    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    /// Number of ids ever handed out, removed ones included.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Never true: the root is always present.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn size(&self, id: NodeId, mode: SizeMode) -> u64 {
        let n = &self.nodes[id as usize];
        match mode {
            SizeMode::Allocated => n.allocated,
            SizeMode::Apparent => n.apparent,
        }
    }

    pub fn kind(&self, id: NodeId) -> NodeKind {
        self.nodes[id as usize].kind
    }

    /// Seconds since 1970.
    pub fn mtime(&self, id: NodeId) -> u64 {
        u64::from(self.nodes[id as usize].mtime)
    }

    /// Items below `id`, at every depth.
    pub fn entries(&self, id: NodeId) -> u64 {
        u64::from(self.nodes[id as usize].entries)
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        Some(self.nodes[id as usize].parent).filter(|&p| p != NO_PARENT)
    }

    /// True when the folder itself, not something below it, could not be
    /// fully read.
    pub fn is_unreadable(&self, id: NodeId) -> bool {
        self.nodes[id as usize].flags & UNREADABLE != 0
    }

    pub fn errors(&self) -> &[(NodeId, String)] {
        &self.errors
    }

    /// Folders that could not be read and are still in the tree.
    pub fn live_errors(&self) -> usize {
        self.errors
            .iter()
            .filter(|(id, _)| self.is_live(*id))
            .count()
    }

    /// File name. The root's is the last part of its path, or the whole path
    /// when there is none (`/`).
    pub fn name(&self, id: NodeId) -> &OsStr {
        if id == ROOT {
            return self
                .root_path
                .file_name()
                .unwrap_or(self.root_path.as_os_str());
        }
        let n = &self.nodes[id as usize];
        let start = n.name_off as usize;
        OsStr::from_bytes(&self.names[start..start + usize::from(n.name_len)])
    }

    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut chain: Vec<NodeId> = self.ancestors(id).filter(|&i| i != ROOT).collect();
        chain.reverse();
        let mut path = self.root_path.clone();
        path.extend(chain.into_iter().map(|i| self.name(i)));
        path
    }

    /// `id`, its parent, and so on up to the root.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |&i| self.parent(i))
    }

    /// Every id of a directory's contents, removed ones included.
    pub fn child_range(&self, id: NodeId) -> Range<NodeId> {
        let n = &self.nodes[id as usize];
        n.first_child..n.first_child + n.child_count
    }

    /// The contents of `id` that have not been removed, in disk order.
    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.child_range(id)
            .filter(|&c| self.nodes[c as usize].flags & REMOVED == 0)
    }

    /// The contents of `id`, largest first, then by name.
    pub fn children_by_size(&self, id: NodeId, mode: SizeMode) -> Vec<NodeId> {
        let mut v: Vec<NodeId> = self.children(id).collect();
        v.sort_unstable_by(|&a, &b| {
            self.size(b, mode)
                .cmp(&self.size(a, mode))
                .then_with(|| self.name(a).cmp(self.name(b)))
        });
        v
    }

    /// The largest contents of `id` that are at least `min_size`, at most
    /// `limit`, largest first. The rest is counted, not sorted, so a folder
    /// with a million files stays cheap.
    pub fn largest_children(
        &self,
        id: NodeId,
        mode: SizeMode,
        min_size: u64,
        limit: usize,
    ) -> Largest {
        let mut count = 0;
        let mut ids: Vec<NodeId> = self
            .children(id)
            .inspect(|_| count += 1)
            .filter(|&c| self.size(c, mode) >= min_size)
            .collect();
        let order = |a: &NodeId, b: &NodeId| {
            self.size(*b, mode)
                .cmp(&self.size(*a, mode))
                .then_with(|| self.name(*a).cmp(self.name(*b)))
        };
        if ids.len() > limit {
            ids.select_nth_unstable_by(limit, order);
            ids.truncate(limit);
        }
        ids.sort_unstable_by(order);
        let shown: u64 = ids.iter().map(|&c| self.size(c, mode)).sum();
        Largest {
            rest_count: count - ids.len(),
            rest_size: self.size(id, mode) - shown,
            ids,
        }
    }

    /// Finds an item by its absolute path.
    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let rest = path.strip_prefix(&self.root_path).ok()?;
        rest.components().try_fold(ROOT, |dir, part| {
            self.children(dir)
                .find(|&c| self.name(c) == part.as_os_str())
        })
    }
}

impl Slot {
    fn new(e: &Entry, name_off: u32, parent: u32) -> Slot {
        Slot {
            allocated: e.allocated,
            apparent: e.apparent,
            mtime: e.mtime,
            name_off,
            parent,
            first_child: 0,
            child_count: 0,
            entries: 0,
            name_len: e.name_len,
            kind: e.kind,
            flags: 0,
        }
    }
}

/// Start of a tree written by [`Tree::write_to`].
const STREAM_MAGIC: &[u8; 8] = b"DSPTREE1";
/// Bytes one node takes in the stream.
const STREAM_NODE: usize = 43;

impl Tree {
    /// Writes the whole tree, removed items included, for
    /// [`Tree::read_from`] in another process.
    pub fn write_to(&self, w: &mut impl std::io::Write) -> std::io::Result<()> {
        let root = self.root_path.as_os_str().as_bytes();
        w.write_all(STREAM_MAGIC)?;
        w.write_all(&(root.len() as u64).to_le_bytes())?;
        w.write_all(root)?;
        w.write_all(&(self.nodes.len() as u64).to_le_bytes())?;
        let mut buf = [0u8; STREAM_NODE];
        for n in &self.nodes {
            buf[0..8].copy_from_slice(&n.allocated.to_le_bytes());
            buf[8..16].copy_from_slice(&n.apparent.to_le_bytes());
            let words = [
                n.mtime,
                n.name_off,
                n.parent,
                n.first_child,
                n.child_count,
                n.entries,
            ];
            for (i, v) in words.iter().enumerate() {
                buf[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_le_bytes());
            }
            buf[40] = n.name_len;
            buf[41] = match n.kind {
                NodeKind::Dir => 0,
                NodeKind::File => 1,
                NodeKind::Symlink => 2,
            };
            buf[42] = n.flags;
            w.write_all(&buf)?;
        }
        w.write_all(&(self.names.len() as u64).to_le_bytes())?;
        w.write_all(&self.names)?;
        w.write_all(&(self.errors.len() as u64).to_le_bytes())?;
        for (id, text) in &self.errors {
            w.write_all(&id.to_le_bytes())?;
            w.write_all(&(text.len() as u64).to_le_bytes())?;
            w.write_all(text.as_bytes())?;
        }
        Ok(())
    }

    /// Reads a tree written by [`Tree::write_to`]. Every link and name is
    /// checked, so a damaged stream is an error rather than a later panic.
    pub fn read_from(r: &mut impl std::io::Read) -> std::io::Result<Tree> {
        use std::io::{Error, ErrorKind};
        let bad =
            |what: &str| Error::new(ErrorKind::InvalidData, format!("bad tree stream: {what}"));
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != STREAM_MAGIC {
            return Err(bad("not a tree"));
        }
        let u64_of = |r: &mut dyn std::io::Read| -> std::io::Result<u64> {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            Ok(u64::from_le_bytes(b))
        };
        let bytes = |r: &mut dyn std::io::Read, len: u64, limit: u64| -> std::io::Result<Vec<u8>> {
            if len > limit {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "bad tree stream: length",
                ));
            }
            let mut v = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(&mut *r, len), &mut v)?;
            if v.len() as u64 != len {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            Ok(v)
        };
        let len = u64_of(r)?;
        let root_path = PathBuf::from(OsStr::from_bytes(&bytes(r, len, 1 << 16)?));
        let count = u64_of(r)?;
        if count == 0 || count > u64::from(u32::MAX) {
            return Err(bad("node count"));
        }
        // The count is only trusted as far as the nodes really arrive.
        let mut nodes = Vec::with_capacity((count as usize).min(1 << 20));
        let mut buf = [0u8; STREAM_NODE];
        for _ in 0..count {
            r.read_exact(&mut buf)?;
            let word =
                |i: usize| u32::from_le_bytes(buf[16 + i * 4..20 + i * 4].try_into().unwrap());
            nodes.push(Slot {
                allocated: u64::from_le_bytes(buf[0..8].try_into().unwrap()),
                apparent: u64::from_le_bytes(buf[8..16].try_into().unwrap()),
                mtime: word(0),
                name_off: word(1),
                parent: word(2),
                first_child: word(3),
                child_count: word(4),
                entries: word(5),
                name_len: buf[40],
                kind: match buf[41] {
                    0 => NodeKind::Dir,
                    1 => NodeKind::File,
                    2 => NodeKind::Symlink,
                    _ => return Err(bad("kind")),
                },
                flags: buf[42],
            });
        }
        let len = u64_of(r)?;
        let names = bytes(r, len, u64::from(u32::MAX))?;
        let n = nodes.len() as u64;
        for (i, s) in nodes.iter().enumerate() {
            let parent_ok = if i == 0 {
                s.parent == NO_PARENT
            } else {
                u64::from(s.parent) < i as u64
            };
            let children = u64::from(s.first_child) + u64::from(s.child_count);
            let name_end = u64::from(s.name_off) + u64::from(s.name_len);
            let children_ok = s.child_count == 0
                || (s.kind == NodeKind::Dir && s.first_child as usize > i && children <= n);
            if !parent_ok || !children_ok || name_end > len {
                return Err(bad("links"));
            }
        }
        // Each child must name the folder whose range holds it, so ranges
        // never overlap, and a folder holds at least what its children do.
        for (d, s) in nodes.iter().enumerate() {
            let (mut allocated, mut apparent, mut entries) = (0u64, 0u64, 0u64);
            for c in s.first_child..s.first_child + s.child_count {
                let child = &nodes[c as usize];
                if child.parent as usize != d {
                    return Err(bad("links"));
                }
                if child.flags & REMOVED == 0 {
                    allocated = allocated.saturating_add(child.allocated);
                    apparent = apparent.saturating_add(child.apparent);
                    entries += u64::from(child.entries) + 1;
                }
            }
            if allocated > s.allocated || apparent > s.apparent || entries > u64::from(s.entries) {
                return Err(bad("sizes"));
            }
        }
        let count = u64_of(r)?;
        if count > n {
            return Err(bad("error count"));
        }
        let mut errors = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let mut id = [0u8; 4];
            r.read_exact(&mut id)?;
            let id = u32::from_le_bytes(id);
            let len = u64_of(r)?;
            let text = String::from_utf8_lossy(&bytes(r, len, 1 << 16)?).into_owned();
            if u64::from(id) >= n {
                return Err(bad("error id"));
            }
            errors.push((id, text));
        }
        Ok(Tree {
            root_path,
            nodes,
            names,
            errors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: NodeKind, allocated: u64, apparent: u64) -> Entry {
        Entry {
            allocated,
            apparent,
            mtime: 7,
            kind,
            name_len: 0,
        }
    }

    fn listing(items: &[(&str, NodeKind, u64, u64)]) -> Listing {
        let mut l = Listing::default();
        for &(name, kind, allocated, apparent) in items {
            assert!(l.push(OsStr::new(name), entry(kind, allocated, apparent)));
        }
        l
    }

    /// /r (1) { a/ (1) { x (10), y (30) }, b (5) }
    fn sample() -> Tree {
        let mut t = Tree::new(PathBuf::from("/r"), entry(NodeKind::Dir, 1, 100));
        t.add_listing(
            ROOT,
            &listing(&[("a", NodeKind::Dir, 1, 100), ("b", NodeKind::File, 5, 4)]),
        );
        t.add_listing(
            1,
            &listing(&[("x", NodeKind::File, 10, 9), ("y", NodeKind::File, 30, 29)]),
        );
        t
    }

    #[test]
    fn restoring_takes_a_removal_back() {
        let mut t = sample();
        let totals = |t: &Tree| {
            [ROOT, 1].map(|id| (t.size(id, SizeMode::Allocated), t.entries(id)))
        };
        assert_eq!(totals(&t), [(47, 4), (41, 2)]);
        t.restore(3);
        assert_eq!(totals(&t), [(47, 4), (41, 2)], "it was never removed");
        t.remove(3);
        t.remove(1);
        assert_eq!(t.size(ROOT, SizeMode::Allocated), 6);
        t.restore(1);
        t.restore(3);
        assert!(t.is_live(3));
        assert_eq!(totals(&t), [(47, 4), (41, 2)]);
    }

    #[test]
    fn a_written_tree_reads_back_the_same() {
        let mut t = sample();
        t.add_error(2, "Permission denied".into());
        t.remove(4);
        let mut bytes = Vec::new();
        t.write_to(&mut bytes).unwrap();
        let back = Tree::read_from(&mut bytes.as_slice()).unwrap();
        assert_eq!(back.root_path(), Path::new("/r"));
        assert_eq!(
            back.size(ROOT, SizeMode::Allocated),
            t.size(ROOT, SizeMode::Allocated)
        );
        assert_eq!(back.path(3), PathBuf::from("/r/a/x"));
        assert!(!back.is_live(4) && back.is_unreadable(2));
        assert_eq!(back.errors(), t.errors());
    }

    #[test]
    fn a_damaged_tree_stream_is_refused() {
        let t = sample();
        let mut bytes = Vec::new();
        t.write_to(&mut bytes).unwrap();
        // Node 1's first child, pointed past the end of the table.
        let node1 = 8 + 8 + 2 + 8 + 43;
        let mut broken = bytes.clone();
        broken[node1 + 28..node1 + 32].copy_from_slice(&99u32.to_le_bytes());
        assert!(Tree::read_from(&mut broken.as_slice()).is_err());
        // Cut short.
        assert!(Tree::read_from(&mut &bytes[..bytes.len() - 3]).is_err());
        let mut foreign = bytes;
        foreign[0] = b'X';
        assert!(Tree::read_from(&mut foreign.as_slice()).is_err());
    }

    /// Writes `t`, lets `damage` change node fields, and reads it back.
    fn reread(
        t: &Tree,
        damage: impl FnOnce(&mut Vec<u8>, &dyn Fn(usize) -> usize),
    ) -> std::io::Result<Tree> {
        let mut bytes = Vec::new();
        t.write_to(&mut bytes).unwrap();
        let header = 8 + 8 + t.root_path().as_os_str().len() + 8;
        damage(&mut bytes, &|node| header + node * STREAM_NODE);
        Tree::read_from(&mut bytes.as_slice())
    }

    #[test]
    fn a_huge_node_count_is_an_error_not_an_abort() {
        let r = reread(&sample(), |b, at| {
            let count_at = at(0) - 8;
            b[count_at..count_at + 8].copy_from_slice(&u64::from(u32::MAX).to_le_bytes());
        });
        assert!(r.is_err());
    }

    #[test]
    fn overlapping_child_ranges_are_refused() {
        // The root's range grows over `a`'s children too, with totals large
        // enough that only the parent links can tell.
        let r = reread(&sample(), |b, at| {
            let root = at(0);
            b[root..root + 8].copy_from_slice(&1000u64.to_le_bytes());
            b[root + 8..root + 16].copy_from_slice(&1000u64.to_le_bytes());
            b[root + 32..root + 36].copy_from_slice(&4u32.to_le_bytes());
            b[root + 36..root + 40].copy_from_slice(&100u32.to_le_bytes());
        });
        assert!(r.is_err());
    }

    #[test]
    fn a_folder_smaller_than_its_children_is_refused() {
        let r = reread(&sample(), |b, at| {
            let root = at(0);
            b[root..root + 8].copy_from_slice(&1u64.to_le_bytes());
        });
        assert!(r.is_err());
    }

    #[test]
    fn a_removed_folder_takes_in_no_errors() {
        let mut t = sample();
        t.remove(1);
        t.add_error(1, "gone".into());
        assert!(t.errors().is_empty());
    }

    #[test]
    fn node_stays_at_48_bytes() {
        assert_eq!(std::mem::size_of::<Slot>(), 48);
    }

    #[test]
    fn sizes_and_counts_reach_every_ancestor() {
        let t = sample();
        assert_eq!(t.size(ROOT, SizeMode::Allocated), 47);
        assert_eq!(t.size(ROOT, SizeMode::Apparent), 242);
        assert_eq!(t.size(1, SizeMode::Allocated), 41);
        assert_eq!((t.entries(ROOT), t.entries(1), t.entries(2)), (4, 2, 0));
    }

    #[test]
    fn paths_and_names_round_trip() {
        let t = sample();
        assert_eq!(t.path(4), Path::new("/r/a/y"));
        assert_eq!(t.find(Path::new("/r/a/y")), Some(4));
        assert_eq!(t.find(Path::new("/r")), Some(ROOT));
        assert_eq!(t.find(Path::new("/r/a/z")), None);
        assert_eq!(t.find(Path::new("/elsewhere")), None);
        assert_eq!(t.name(ROOT), "r");
    }

    #[test]
    fn a_filesystem_root_has_a_name_and_child_paths() {
        let mut t = Tree::new(PathBuf::from("/"), entry(NodeKind::Dir, 0, 0));
        t.add_listing(ROOT, &listing(&[("etc", NodeKind::Dir, 0, 0)]));
        assert_eq!(t.name(ROOT), "/");
        assert_eq!(t.path(1), Path::new("/etc"));
    }

    #[test]
    fn children_sort_by_size_then_name() {
        let mut t = Tree::new(PathBuf::from("/r"), entry(NodeKind::Dir, 0, 0));
        t.add_listing(
            ROOT,
            &listing(&[
                ("c", NodeKind::File, 5, 1),
                ("a", NodeKind::File, 5, 9),
                ("big", NodeKind::File, 8, 2),
            ]),
        );
        let names = |m| -> Vec<_> {
            t.children_by_size(ROOT, m)
                .into_iter()
                .map(|i| t.name(i).to_owned())
                .collect()
        };
        assert_eq!(names(SizeMode::Allocated), ["big", "a", "c"]);
        assert_eq!(names(SizeMode::Apparent), ["a", "big", "c"]);
    }

    #[test]
    fn largest_children_cut_by_size_and_by_count() {
        let mut t = Tree::new(PathBuf::from("/r"), entry(NodeKind::Dir, 1, 0));
        t.add_listing(
            ROOT,
            &listing(&[
                ("a", NodeKind::File, 5, 0),
                ("b", NodeKind::File, 9, 0),
                ("c", NodeKind::File, 2, 0),
                ("d", NodeKind::File, 7, 0),
            ]),
        );
        let by_count = t.largest_children(ROOT, SizeMode::Allocated, 0, 2);
        assert_eq!(
            by_count,
            Largest {
                ids: vec![2, 4],
                rest_count: 2,
                rest_size: 8
            }
        );
        let by_size = t.largest_children(ROOT, SizeMode::Allocated, 5, 10);
        assert_eq!(
            by_size,
            Largest {
                ids: vec![2, 4, 1],
                rest_count: 1,
                rest_size: 3
            }
        );
    }

    #[test]
    fn removing_a_folder_updates_totals_once_and_keeps_ids() {
        let mut t = sample();
        t.remove(1);
        assert_eq!(t.size(ROOT, SizeMode::Allocated), 6);
        assert_eq!(t.size(ROOT, SizeMode::Apparent), 104);
        assert_eq!(t.entries(ROOT), 1);
        assert_eq!(t.children(ROOT).collect::<Vec<_>>(), [2]);
        assert!(!t.is_live(3), "contents of a removed folder are gone too");
        // Neither the folder nor its contents can be subtracted again.
        t.remove(1);
        t.remove(3);
        assert_eq!(t.size(ROOT, SizeMode::Allocated), 6);
        assert_eq!(t.name(2), "b");
    }

    #[test]
    fn the_root_cannot_be_removed() {
        let mut t = sample();
        t.remove(ROOT);
        assert!(t.is_live(ROOT));
        assert_eq!(t.size(ROOT, SizeMode::Allocated), 47);
    }

    #[test]
    fn a_name_over_255_bytes_is_refused() {
        let mut l = Listing::default();
        let e = entry(NodeKind::File, 1, 1);
        assert!(l.push(OsStr::new(&"n".repeat(255)), e));
        assert!(!l.push(OsStr::new(&"n".repeat(256)), e));
        assert_eq!(l.entries.len(), 1);
    }
}
