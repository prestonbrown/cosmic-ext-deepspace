//! What the main page shows, taken from the tree in one short locked step
//! so that drawing never waits for the scan.

use crate::chart::{self, Segment, Zoom};
use crate::color::{self, Rgb};
use scanner::{NodeId, NodeKind, SizeMode, Tree, ROOT};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Longest list shown for one folder; the rest is one summary row.
pub const MAX_ROWS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: NodeId,
    pub name: String,
    pub size: u64,
    /// Share of the folder, 0 to 1.
    pub share: f32,
    pub kind: NodeKind,
    pub entries: u64,
    pub color: Rgb,
    pub unreadable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub id: NodeId,
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub kind: NodeKind,
    pub entries: u64,
    pub mtime: u64,
    pub unreadable: bool,
}

/// Everything about the folder in view.
#[derive(Default)]
pub struct Browse {
    pub center: NodeId,
    pub mode: Mode,
    /// Root first, the folder in view last.
    pub crumbs: Vec<(NodeId, String)>,
    pub folder: Option<Details>,
    pub rows: Vec<Row>,
    pub rest_count: usize,
    pub rest_size: u64,
    pub segments: Vec<Segment>,
    /// Free and hidden space, shown around the scanned root only.
    pub extras: Vec<(chart::Extra, u64)>,
    /// Name and size of each segment wide enough to carry a label.
    pub labels: HashMap<NodeId, (String, String)>,
    pub selected: Option<Details>,
    /// Counts up with every change to what the chart draws.
    pub version: u64,
}

/// [`SizeMode`] with a default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    OnDisk,
    Content,
}

impl From<Mode> for SizeMode {
    fn from(m: Mode) -> SizeMode {
        match m {
            Mode::OnDisk => SizeMode::Allocated,
            Mode::Content => SizeMode::Apparent,
        }
    }
}

/// Least share of the whole a label could fit in, in the sunburst or the
/// treemap.
const MIN_LABEL_SPAN: f32 = 0.003;

pub fn details(tree: &Tree, id: NodeId, mode: Mode) -> Details {
    Details {
        id,
        name: tree.name(id).to_string_lossy().into_owned(),
        path: tree.path(id),
        size: tree.size(id, mode.into()),
        kind: tree.kind(id),
        entries: tree.entries(id),
        mtime: tree.mtime(id),
        unreadable: tree.is_unreadable(id),
    }
}

impl Browse {
    /// Reads the folder in view again. When it is gone, the nearest folder
    /// above it that still exists takes its place.
    pub fn refresh(&mut self, tree: &Tree) {
        let mode: SizeMode = self.mode.into();
        self.center = self.nearest_live(tree, self.center);
        let center = self.center;
        self.crumbs = tree
            .ancestors(center)
            .map(|i| (i, tree.name(i).to_string_lossy().into_owned()))
            .collect();
        self.crumbs.reverse();
        self.folder = Some(details(tree, center, self.mode));
        let extras: &[_] = if center == ROOT && self.mode == Mode::OnDisk {
            &self.extras
        } else {
            &[]
        };
        self.segments = chart::layout(tree, center, mode, extras);
        self.labels = self
            .segments
            .iter()
            .filter(|s| s.end - s.start >= MIN_LABEL_SPAN)
            .filter_map(|s| s.id)
            .map(|id| {
                let name = tree.name(id).to_string_lossy().into_owned();
                (id, (name, scanner::format_size(tree.size(id, mode))))
            })
            .collect();

        let colors: HashMap<NodeId, Rgb> = self
            .segments
            .iter()
            .take_while(|s| s.ring == 1)
            .filter_map(|s| Some((s.id?, s.color)))
            .collect();
        let total = tree.size(center, mode).max(1) as f64;
        let largest = tree.largest_children(center, mode, 0, MAX_ROWS);
        self.rest_count = largest.rest_count;
        self.rest_size = largest.rest_size;
        self.rows = largest
            .ids
            .into_iter()
            .map(|id| {
                let size = tree.size(id, mode);
                Row {
                    id,
                    name: tree.name(id).to_string_lossy().into_owned(),
                    size,
                    share: (size as f64 / total) as f32,
                    kind: tree.kind(id),
                    entries: tree.entries(id),
                    color: colors.get(&id).copied().unwrap_or(color::SMALLER_ITEMS),
                    unreadable: tree.is_unreadable(id),
                }
            })
            .collect();
        self.selected = self
            .selected
            .as_ref()
            .map(|d| d.id)
            .filter(|&id| tree.is_live(id))
            .map(|id| details(tree, id, self.mode));
        self.version += 1;
    }

    fn nearest_live(&self, tree: &Tree, id: NodeId) -> NodeId {
        if id as usize >= tree.len() {
            return ROOT;
        }
        tree.ancestors(id)
            .find(|&i| tree.is_live(i))
            .unwrap_or(ROOT)
    }

    /// Shows another folder. Returns how the chart moves there, when the two
    /// folders lie on one line.
    pub fn open(&mut self, tree: &Tree, id: NodeId) -> Option<Zoom> {
        if id == self.center || tree.kind(id) != NodeKind::Dir || !tree.is_live(id) {
            return None;
        }
        let from = self.center;
        let into = self.segment(id).map(Zoom::into_folder);
        self.center = id;
        self.selected = None;
        self.refresh(tree);
        into.or_else(|| self.segment(from).map(Zoom::out_of_folder))
    }

    pub fn segment(&self, id: NodeId) -> Option<&Segment> {
        self.segments.iter().find(|s| s.id == Some(id))
    }

    pub fn select(&mut self, tree: &Tree, id: Option<NodeId>) {
        self.selected = id.map(|id| details(tree, id, self.mode));
    }

    /// The row `step` places from the selected one, or the first.
    pub fn neighbor(&self, step: isize) -> Option<NodeId> {
        let current = self
            .selected
            .as_ref()
            .and_then(|d| self.rows.iter().position(|r| r.id == d.id));
        let i = match current {
            Some(i) => i
                .saturating_add_signed(step)
                .min(self.rows.len().saturating_sub(1)),
            None => 0,
        };
        self.rows.get(i).map(|r| r.id)
    }
}

/// Items picked for removal. A folder covers its contents, so nothing is
/// counted twice.
#[derive(Default)]
pub struct Marks {
    ids: Vec<NodeId>,
    set: HashSet<NodeId>,
    /// Counts up with every change, so a view built from the marks knows
    /// when it is out of date.
    version: u64,
}

impl Marks {
    pub fn ids(&self) -> &[NodeId] {
        &self.ids
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whether the item itself is marked.
    pub fn has(&self, id: NodeId) -> bool {
        self.set.contains(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Whether the item itself or a folder around it is marked.
    pub fn covers(&self, tree: &Tree, id: NodeId) -> bool {
        tree.ancestors(id).any(|a| self.set.contains(&a))
    }

    /// Marks an item and drops marks inside it. The scanned root and items
    /// inside a marked folder are left as they are.
    pub fn add(&mut self, tree: &Tree, id: NodeId) {
        if id == ROOT || !tree.is_live(id) || self.covers(tree, id) {
            return;
        }
        // Only a folder can hold other marks.
        if tree.kind(id) == NodeKind::Dir {
            let set = &mut self.set;
            self.ids.retain(|&m| {
                let inside = tree.ancestors(m).any(|a| a == id);
                if inside {
                    set.remove(&m);
                }
                !inside
            });
        }
        self.ids.push(id);
        self.set.insert(id);
        self.version += 1;
    }

    pub fn remove(&mut self, id: NodeId) {
        if self.set.remove(&id) {
            self.ids.retain(|&m| m != id);
            self.version += 1;
        }
    }

    pub fn clear(&mut self) {
        self.ids.clear();
        self.set.clear();
        self.version += 1;
    }

    pub fn retain_live(&mut self, tree: &Tree) {
        self.ids.retain(|&m| tree.is_live(m));
        self.set = self.ids.iter().copied().collect();
        self.version += 1;
    }

    pub fn total(&self, tree: &Tree, mode: Mode) -> u64 {
        self.ids.iter().map(|&m| tree.size(m, mode.into())).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scanner::tree::{Entry, Listing};
    use std::ffi::OsStr;

    fn entry(kind: NodeKind, size: u64) -> Entry {
        Entry {
            allocated: size,
            apparent: size / 2,
            mtime: 0,
            kind,
            name_len: 0,
        }
    }

    fn add(t: &mut Tree, dir: NodeId, items: &[(&str, NodeKind, u64)]) {
        let mut l = Listing::default();
        for &(n, k, s) in items {
            l.push(OsStr::new(n), entry(k, s));
        }
        t.add_listing(dir, &l).unwrap();
    }

    /// /r { a(1) { x(3) 30, y(4) 10 }, b(2) 60 }
    fn tree() -> Tree {
        let mut t = Tree::new("/r".into(), entry(NodeKind::Dir, 0));
        add(
            &mut t,
            ROOT,
            &[("a", NodeKind::Dir, 0), ("b", NodeKind::File, 60)],
        );
        add(
            &mut t,
            1,
            &[("x", NodeKind::File, 30), ("y", NodeKind::File, 10)],
        );
        t
    }

    fn browse(t: &Tree) -> Browse {
        let mut b = Browse::default();
        b.refresh(t);
        b
    }

    #[test]
    fn rows_are_largest_first_with_their_share() {
        let t = tree();
        let b = browse(&t);
        let rows: Vec<_> = b
            .rows
            .iter()
            .map(|r| (r.name.as_str(), r.size, r.share))
            .collect();
        assert_eq!(rows, [("b", 60, 0.6), ("a", 40, 0.4)]);
    }

    #[test]
    fn opening_a_folder_and_leaving_it_zooms_both_ways() {
        let t = tree();
        let mut b = browse(&t);
        assert!(b.open(&t, 1).is_some());
        assert_eq!(b.crumbs.iter().map(|c| c.0).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(b.rows.len(), 2);
        assert!(b.open(&t, 3).is_none(), "a file does not open");
        assert_eq!(b.center, 1);
        assert!(b.open(&t, ROOT).is_some());
        assert_eq!(b.center, ROOT);
    }

    #[test]
    fn a_removed_folder_in_view_gives_way_to_its_parent() {
        let mut t = tree();
        let mut b = browse(&t);
        b.open(&t, 1);
        b.select(&t, Some(3));
        t.remove(1);
        b.refresh(&t);
        assert_eq!(b.center, ROOT);
        assert_eq!(b.selected, None);
    }

    #[test]
    fn arrow_keys_stop_at_both_ends() {
        let t = tree();
        let mut b = browse(&t);
        assert_eq!(b.neighbor(1), Some(2), "starts at the first row");
        b.select(&t, Some(2));
        assert_eq!(b.neighbor(-1), Some(2));
        assert_eq!(b.neighbor(1), Some(1));
        b.select(&t, Some(1));
        assert_eq!(b.neighbor(1), Some(1));
    }

    #[test]
    fn marks_never_count_twice() {
        let mut t = tree();
        let mut m = Marks::default();
        m.add(&t, 3);
        m.add(&t, 2);
        assert_eq!(m.total(&t, Mode::OnDisk), 90);
        m.add(&t, 1);
        assert_eq!(m.ids(), [2, 1], "the folder replaces the file inside it");
        assert_eq!(m.total(&t, Mode::OnDisk), 100);
        m.add(&t, 4);
        m.add(&t, ROOT);
        assert_eq!(m.ids(), [2, 1]);
        assert!(m.covers(&t, 4) && !m.covers(&t, ROOT));
        t.remove(2);
        m.retain_live(&t);
        assert_eq!(m.ids(), [1]);
    }
}
