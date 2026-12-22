//! The duplicates page: state of the search, its groups, and the rule that
//! keeps one copy of every group.

use crate::browse::Marks;
use crate::lists::{self, FileRow};
use scanner::dupes::{self, Found, Progress};
use scanner::{Dupes, NodeId, NodeKind, SizeMode, Target, Tree};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Smallest file sizes the page offers.
pub const MIN_SIZES: [(u64, &str); 4] = [
    (100 * 1024, "100 KiB"),
    (dupes::DEFAULT_MIN_SIZE, "1 MiB"),
    (10 * 1024 * 1024, "10 MiB"),
    (100 * 1024 * 1024, "100 MiB"),
];

/// Most groups listed; the rest are counted in a summary line.
pub const SHOWN_GROUPS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Size of each copy.
    pub size: u64,
    /// Oldest first: the first one is kept, unless `tie`.
    pub copies: Vec<FileRow>,
    /// The oldest date belongs to more than one copy, so none is picked
    /// as the one to keep.
    pub tie: bool,
}

/// A file as the search found it. The change time moves with any write and
/// cannot be set back, so a file that still matches is the file that was
/// compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    /// Nanoseconds, so two writes in one second differ.
    ctime: i128,
}

impl Identity {
    /// The regular file at `path` now; `None` for anything else.
    pub fn of(path: &Path) -> Option<Identity> {
        use std::os::unix::fs::MetadataExt;
        let md = std::fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.is_file())?;
        Some(Identity {
            dev: md.dev(),
            ino: md.ino(),
            size: md.len(),
            mtime: md.mtime(),
            ctime: i128::from(md.ctime()) * 1_000_000_000 + i128::from(md.ctime_nsec()),
        })
    }
}

/// The copies of one group, each with the identity it had when the search
/// found it; `None` when it did not match what was compared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupGuard {
    pub id: usize,
    pub copies: Vec<(PathBuf, Option<Identity>)>,
}

/// Every copy's group, by path.
pub type Guards = Arc<HashMap<PathBuf, Arc<GroupGuard>>>;

/// Decides, for a batch of removals, which items would leave a duplicate
/// group without a copy that is still the one that was compared.
pub struct Guard {
    groups: Guards,
    /// The items about to be removed.
    removing: HashSet<PathBuf>,
    checked: Mutex<HashMap<usize, bool>>,
}

impl Guard {
    pub fn new(groups: Guards, removing: HashSet<PathBuf>) -> Guard {
        Guard {
            groups,
            removing,
            checked: Mutex::new(HashMap::new()),
        }
    }

    /// Why `item` (a file or a folder) must stay, when removing it would
    /// leave a group with no unmarked copy that still matches.
    pub fn refusal(&self, item: &Path) -> Option<String> {
        if self.groups.is_empty() {
            return None;
        }
        let touched: Vec<&Arc<GroupGuard>> = match self.groups.get(item) {
            Some(g) => vec![g],
            None => self
                .groups
                .iter()
                .filter(|(p, _)| p.starts_with(item))
                .map(|(_, g)| g)
                .collect(),
        };
        touched.into_iter().find(|g| !self.has_keeper(g)).map(|g| {
            let name = g.copies[0].0.file_name().unwrap_or_default();
            format!(
                "No other copy of {} is left that is unchanged, so this one was left alone.",
                name.to_string_lossy()
            )
        })
    }

    fn has_keeper(&self, g: &GroupGuard) -> bool {
        let mut checked = self.checked.lock().unwrap_or_else(PoisonError::into_inner);
        *checked.entry(g.id).or_insert_with(|| {
            g.copies.iter().any(|(path, found)| {
                let removed = path.ancestors().any(|a| self.removing.contains(a));
                !removed && found.is_some() && Identity::of(path) == *found
            })
        })
    }
}

/// A copy the search picks for removal.
#[derive(Clone, Debug)]
pub struct Premark {
    pub id: NodeId,
    pub target: Target,
}

/// What the search is doing.
pub enum Phase {
    Idle,
    /// Stopped before it finished.
    Stopped,
    /// Listing the files to look at.
    Listing,
    Running(Arc<Dupes>),
    /// Reading the groups' rows and checking each file before marking.
    Preparing,
    Done,
}

/// How one listed copy looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CopyView {
    pub marked: bool,
    /// Marking it would leave no copy unmarked.
    pub blocked: bool,
}

/// A group that still has two or more copies in the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveGroup {
    /// Index into `State::groups`.
    pub group: usize,
    /// Indexes into the group's copies.
    pub copies: Vec<usize>,
    /// What each listed copy looks like; empty past `SHOWN_GROUPS`.
    pub views: Vec<CopyView>,
}

pub struct State {
    pub min_size: u64,
    pub phase: Phase,
    pub groups: Vec<Group>,
    pub skipped: u64,
    pub progress: Progress,
    /// The largest share shown so far; the bytes to read grow as stages
    /// start, and the bar never moves back.
    pub shown: f32,
    /// Which group each copy is in.
    index: HashMap<NodeId, usize>,
    /// Counts searches, so a late result is dropped.
    pub generation: u64,
    /// Copies this search marked, as opposed to the user's own ticks.
    premarked: HashSet<NodeId>,
    /// Each copy's group as the search found it.
    pub guards: Guards,
    /// What the page shows, rebuilt by `refresh`.
    pub live: Vec<LiveGroup>,
    pub wasted: u64,
    pub live_copies: u64,
    /// The tree changed since `live` was built.
    stale: bool,
    /// The marks version the views were built from.
    marks_seen: Option<u64>,
}

impl Default for State {
    fn default() -> State {
        State {
            min_size: dupes::DEFAULT_MIN_SIZE,
            phase: Phase::Idle,
            groups: Vec::new(),
            skipped: 0,
            progress: Progress::default(),
            shown: 0.0,
            index: HashMap::new(),
            generation: 0,
            premarked: HashSet::new(),
            guards: Arc::default(),
            live: Vec::new(),
            wasted: 0,
            live_copies: 0,
            stale: true,
            marks_seen: None,
        }
    }
}

/// What a finished search hands to the window: the groups as rows, and the
/// removal target of every copy but the oldest.
#[derive(Clone, Debug)]
pub struct Ready {
    pub groups: Vec<Group>,
    pub targets: Vec<Premark>,
    /// Every group's copies with the identity each had.
    pub guards: Vec<GroupGuard>,
    pub skipped: u64,
}

impl State {
    /// Forgets the search and its results; a new scan starts from nothing.
    pub fn reset(&mut self) {
        *self = State {
            min_size: self.min_size,
            generation: self.generation + 1,
            ..State::default()
        };
    }

    /// Starts a new search. The copies the last one marked are unmarked
    /// first: without their groups nothing would stop the user from ticking
    /// the copy that stays.
    pub fn begin(&mut self, marks: &mut Marks) {
        self.unmark_premarks(marks);
        let min_size = self.min_size;
        self.reset();
        self.min_size = min_size;
        self.phase = Phase::Listing;
    }

    pub fn stop(&mut self, marks: &mut Marks) {
        if let Phase::Running(d) = &self.phase {
            d.cancel();
        }
        self.unmark_premarks(marks);
        self.groups.clear();
        self.index.clear();
        self.stale = true;
        self.generation += 1;
        self.phase = Phase::Stopped;
    }

    /// Unmarks what the search marked and the user has not touched.
    fn unmark_premarks(&mut self, marks: &mut Marks) {
        for id in self.premarked.drain() {
            marks.remove(id);
        }
    }

    /// The user unticked or ticked this copy themselves.
    pub fn forget_premark(&mut self, id: NodeId) {
        self.premarked.remove(&id);
    }

    pub fn is_done(&self) -> bool {
        matches!(self.phase, Phase::Done)
    }

    /// The page shows something the tree or the marks have since changed.
    pub fn needs_refresh(&self, marks: &Marks) -> bool {
        self.is_done() && (self.stale || self.marks_seen != Some(marks.version()))
    }

    pub fn busy(&self) -> bool {
        matches!(
            self.phase,
            Phase::Listing | Phase::Running(_) | Phase::Preparing
        )
    }

    pub fn running(&self) -> Option<&Arc<Dupes>> {
        match &self.phase {
            Phase::Running(d) => Some(d),
            _ => None,
        }
    }

    pub fn set_progress(&mut self, p: Progress) {
        self.progress = p;
        if p.total > 0 {
            self.shown = self.shown.max((p.read as f32 / p.total as f32).min(1.0));
        }
    }

    pub fn finish(&mut self, ready: &Ready) {
        self.groups = ready.groups.clone();
        self.skipped = ready.skipped;
        self.index = self
            .groups
            .iter()
            .enumerate()
            .flat_map(|(i, g)| g.copies.iter().map(move |c| (c.id, i)))
            .collect();
        let mut guards = HashMap::new();
        for g in &ready.guards {
            let g = Arc::new(g.clone());
            for (path, _) in &g.copies {
                guards.insert(path.clone(), g.clone());
            }
        }
        self.guards = Arc::new(guards);
        self.stale = true;
        self.phase = Phase::Done;
    }

    /// The tree lost items: the live copies have to be counted again.
    pub fn tree_changed(&mut self) {
        self.stale = true;
    }

    /// Marks every pre-picked copy the user has not ruled out and returns
    /// the ones that were marked. A copy stays unmarked when marking it
    /// would leave its group with nothing unmarked.
    pub fn premark(&mut self, tree: &Tree, marks: &mut Marks, picks: Vec<Premark>) -> Vec<Premark> {
        // Per group: its live copies, and how many of them a mark covers.
        let mut counts: HashMap<usize, (usize, usize)> = HashMap::new();
        let mut done = Vec::new();
        for pick in picks {
            let Some(&g) = self.index.get(&pick.id) else {
                continue;
            };
            let groups = &self.groups;
            let (total, covered) = counts.entry(g).or_insert_with(|| {
                let live = groups[g].copies.iter().filter(|c| tree.is_live(c.id));
                let (mut total, mut covered) = (0, 0);
                for c in live {
                    total += 1;
                    covered += usize::from(marks.covers(tree, c.id));
                }
                (total, covered)
            });
            if !tree.is_live(pick.id) || marks.covers(tree, pick.id) || *total - *covered <= 1 {
                continue;
            }
            marks.add(tree, pick.id);
            if marks.has(pick.id) {
                *covered += 1;
                self.premarked.insert(pick.id);
                done.push(pick);
            }
        }
        self.stale = true;
        done
    }

    /// Brings `live`, the totals and each listed copy's look up to date.
    /// Cheap when nothing changed.
    pub fn refresh(&mut self, tree: &Tree, marks: &Marks) {
        if !matches!(self.phase, Phase::Done) {
            return;
        }
        let rebuild = self.stale;
        if rebuild {
            self.live = self
                .groups
                .iter()
                .enumerate()
                .filter_map(|(i, g)| {
                    let copies: Vec<usize> = (0..g.copies.len())
                        .filter(|&c| tree.is_live(g.copies[c].id))
                        .collect();
                    (copies.len() > 1).then_some(LiveGroup {
                        group: i,
                        copies,
                        views: Vec::new(),
                    })
                })
                .collect();
            self.wasted = self
                .live
                .iter()
                .map(|l| self.groups[l.group].size * (l.copies.len() as u64 - 1))
                .sum();
            self.live_copies = self.live.iter().map(|l| l.copies.len() as u64).sum();
            self.stale = false;
        }
        if rebuild || self.marks_seen != Some(marks.version()) {
            for l in self.live.iter_mut().take(SHOWN_GROUPS) {
                let g = &self.groups[l.group];
                let covered: Vec<bool> = l
                    .copies
                    .iter()
                    .map(|&c| marks.covers(tree, g.copies[c].id))
                    .collect();
                let open = covered.iter().filter(|&&c| !c).count();
                l.views = l
                    .copies
                    .iter()
                    .zip(&covered)
                    .map(|(&c, &cov)| CopyView {
                        marked: marks.has(g.copies[c].id),
                        blocked: !cov && open == 1,
                    })
                    .collect();
            }
            self.marks_seen = Some(marks.version());
        }
    }

    /// The copies of a group that are still in the tree; a group with fewer
    /// than two is no longer a duplicate.
    pub fn live_rows<'a>(&self, tree: &Tree, g: &'a Group) -> Vec<&'a FileRow> {
        g.copies.iter().filter(|c| tree.is_live(c.id)).collect()
    }

    /// Whether marking `id` would leave a group with every copy marked. A
    /// folder covers the copies inside it.
    pub fn blocked(&self, tree: &Tree, marks: &Marks, id: NodeId) -> bool {
        let covered =
            |c: &FileRow| marks.covers(tree, c.id) || tree.ancestors(c.id).any(|a| a == id);
        let all_covered = |g: &Group| {
            let live = self.live_rows(tree, g);
            live.len() > 1 && live.into_iter().all(covered)
        };
        if tree.is_live(id) && tree.kind(id) == NodeKind::File {
            return self
                .index
                .get(&id)
                .is_some_and(|&i| all_covered(&self.groups[i]));
        }
        self.groups.iter().any(all_covered)
    }
}

/// Hands `remove` the targets the guard allows, and adds a refusal with its
/// reason for each of the others.
pub fn remove_guarded(
    targets: Vec<Target>,
    guard: &Guard,
    remove: impl FnOnce(&[Target]) -> crate::admin::Answers,
) -> crate::admin::Answers {
    let mut refused = Vec::new();
    let mut allowed = Vec::new();
    for t in targets {
        match guard.refusal(&t.path) {
            Some(why) => refused.push((t.path, Some(why))),
            None => allowed.push(t),
        }
    }
    let (mut answers, error) = if allowed.is_empty() {
        (Vec::new(), None)
    } else {
        remove(&allowed)
    };
    answers.extend(refused);
    (answers, error)
}

/// Rows and removal targets for a search result. Reads the disk: run it off
/// the UI thread.
///
/// Only the first `shown` groups get targets: nothing the page does not list
/// is picked. A group whose oldest date is shared gets none either.
pub fn ready(tree: &Tree, found: Found, shown: usize) -> Ready {
    let mut targets = Vec::new();
    let mut guards = Vec::new();
    let groups = found
        .groups
        .into_iter()
        .enumerate()
        .map(|(n, g)| {
            let copies: Vec<FileRow> = g
                .copies
                .iter()
                .map(|c| lists::row(tree, c.id, SizeMode::Apparent, ""))
                .collect();
            guards.push(GroupGuard {
                id: n,
                copies: g
                    .copies
                    .iter()
                    .map(|c| {
                        let now = Identity::of(&c.path);
                        let as_found = now.filter(|i| {
                            i.size == g.size && u64::try_from(i.mtime).ok() == Some(c.mtime)
                        });
                        (c.path.clone(), as_found)
                    })
                    .collect(),
            });
            let tie = g.copies.len() > 1 && g.copies[0].mtime == g.copies[1].mtime;
            if n < shown && !tie {
                for c in copies.iter().skip(1) {
                    if let Ok(target) =
                        crate::app::current_target(&tree.path(c.id), NodeKind::File, c.mtime)
                    {
                        targets.push(Premark { id: c.id, target });
                    }
                }
            }
            Group {
                size: g.size,
                copies,
                tie,
            }
        })
        .collect();
    Ready {
        groups,
        targets,
        guards,
        skipped: found.skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scanner::dupes::{FileCopy, Group as Found1};
    use scanner::tree::{Entry, Listing};
    use scanner::ROOT;
    use std::ffi::OsStr;

    /// /r/{x,y}/f1 and /r/{x,y}/f2 and /r/other; f1 pair and f2 pair are
    /// the two groups.
    fn setup() -> (Tree, State) {
        let e = |kind, size| Entry {
            allocated: size,
            apparent: size,
            mtime: 5,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new("/r".into(), e(NodeKind::Dir, 0));
        let mut l = Listing::default();
        l.push(OsStr::new("x"), e(NodeKind::Dir, 0));
        l.push(OsStr::new("y"), e(NodeKind::Dir, 0));
        t.add_listing(ROOT, &l).unwrap();
        for dir in [1, 2] {
            let mut l = Listing::default();
            l.push(OsStr::new("f1"), e(NodeKind::File, 10));
            l.push(OsStr::new("f2"), e(NodeKind::File, 20));
            t.add_listing(dir, &l).unwrap();
        }
        let row = |id| lists::row(&t, id, SizeMode::Apparent, "");
        let groups = vec![
            Group {
                size: 10,
                copies: vec![row(3), row(5)],
                tie: false,
            },
            Group {
                size: 20,
                copies: vec![row(4), row(6)],
                tie: false,
            },
        ];
        let mut s = State::default();
        s.finish(&Ready {
            groups,
            targets: Vec::new(),
            guards: Vec::new(),
            skipped: 0,
        });
        (t, s)
    }

    #[test]
    fn the_last_unmarked_copy_cannot_be_marked() {
        let (t, s) = setup();
        let mut marks = Marks::default();
        assert!(!s.blocked(&t, &marks, 3));
        marks.add(&t, 3);
        assert!(s.blocked(&t, &marks, 5), "the other copy is the last one");
        assert!(!s.blocked(&t, &marks, 4), "another group is unaffected");
    }

    #[test]
    fn marking_a_folder_around_every_copy_is_blocked() {
        let (t, s) = setup();
        let mut marks = Marks::default();
        // x holds one copy of each group: fine alone.
        assert!(!s.blocked(&t, &marks, 1));
        marks.add(&t, 1);
        // y would then hold the last copy of both.
        assert!(s.blocked(&t, &marks, 2));
        assert!(s.blocked(&t, &marks, ROOT));
    }

    #[test]
    fn a_removed_copy_leaves_a_group_that_is_no_longer_duplicated() {
        let (mut t, mut s) = setup();
        let marks = Marks::default();
        s.refresh(&t, &marks);
        assert_eq!(s.wasted, 30);
        t.remove(3);
        s.tree_changed();
        s.refresh(&t, &marks);
        assert_eq!((s.wasted, s.live_copies, s.live.len()), (20, 2, 1));
        // The survivor of the first group may be marked: nothing duplicates it.
        assert!(!s.blocked(&t, &marks, 5));
    }

    #[test]
    fn only_copies_in_listed_groups_are_picked() {
        let dir = tempfile::tempdir().unwrap();
        let e = |kind, mtime| Entry {
            allocated: 4,
            apparent: 4,
            mtime,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new(dir.path().to_path_buf(), e(NodeKind::Dir, 5));
        let mut l = Listing::default();
        for (name, mtime) in [("a1", 5), ("a2", 6), ("b1", 5), ("b2", 6)] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"data").unwrap();
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime))
                .unwrap();
            l.push(OsStr::new(name), e(NodeKind::File, mtime as u32));
        }
        t.add_listing(ROOT, &l).unwrap();
        let group = |a, b| Found1 {
            size: 4,
            wasted: 4,
            copies: [a, b]
                .into_iter()
                .zip([5, 6])
                .map(|(id, mtime)| FileCopy {
                    id,
                    path: t.path(id),
                    mtime,
                })
                .collect(),
        };
        let found = || Found {
            groups: vec![group(1, 2), group(3, 4)],
            skipped: 0,
        };
        let all: Vec<NodeId> = ready(&t, found(), 2).targets.iter().map(|x| x.id).collect();
        assert_eq!(all, [2, 4]);
        let first: Vec<NodeId> = ready(&t, found(), 1).targets.iter().map(|x| x.id).collect();
        assert_eq!(first, [2]);
        assert_eq!(ready(&t, found(), 1).groups.len(), 2);
    }

    fn pick(t: &Tree, id: NodeId, _keep: NodeId) -> Premark {
        Premark {
            id,
            target: Target {
                path: t.path(id),
                dev: 0,
                ino: 0,
                kind: NodeKind::File,
                newest: None,
                file: None,
            },
        }
    }

    /// The search premarks 5 and 6 (copies of 3 and 4).
    fn searched() -> (Tree, State, Marks) {
        let (t, mut s) = setup();
        let mut marks = Marks::default();
        let done = s.premark(&t, &mut marks, vec![pick(&t, 5, 3), pick(&t, 6, 4)]);
        assert_eq!(done.len(), 2);
        (t, s, marks)
    }

    #[test]
    fn a_new_search_unmarks_what_the_last_one_picked() {
        let (t, mut s, mut marks) = searched();
        assert_eq!(marks.ids(), [5, 6]);
        s.begin(&mut marks);
        assert!(marks.is_empty(), "no group is left with only marked copies");
        // The user ticks both copies of a group by hand through the guard.
        marks.add(&t, 5);
        assert!(!marks.has(3));
    }

    #[test]
    fn stopping_a_search_unmarks_what_the_last_one_picked() {
        let (_t, mut s, mut marks) = searched();
        s.stop(&mut marks);
        assert!(marks.is_empty());
    }

    #[test]
    fn the_users_own_ticks_survive_a_new_search() {
        let (t, mut s, mut marks) = searched();
        // The user unticks 6, then ticks it again.
        marks.remove(6);
        s.forget_premark(6);
        marks.add(&t, 6);
        s.begin(&mut marks);
        assert_eq!(marks.ids(), [6]);
    }

    #[test]
    fn a_copy_the_user_marked_first_keeps_the_last_one_unpicked() {
        let (t, mut s) = setup();
        let mut marks = Marks::default();
        marks.add(&t, 3);
        let done = s.premark(&t, &mut marks, vec![pick(&t, 5, 3), pick(&t, 6, 4)]);
        assert_eq!(done.iter().map(|p| p.id).collect::<Vec<_>>(), [6]);
        assert!(!marks.has(5), "5 is the last copy that is not marked");
    }

    #[test]
    fn a_large_group_is_picked_all_but_the_kept_copy() {
        const N: u32 = 3000;
        let e = |kind, size| Entry {
            allocated: size,
            apparent: size,
            mtime: 5,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new("/r".into(), e(NodeKind::Dir, 0));
        let mut l = Listing::default();
        let names: Vec<String> = (0..N).map(|i| format!("f{i}")).collect();
        for n in &names {
            l.push(OsStr::new(n), e(NodeKind::File, 10));
        }
        t.add_listing(ROOT, &l).unwrap();
        let rows: Vec<FileRow> = (1..=N)
            .map(|id| lists::row(&t, id, SizeMode::Apparent, ""))
            .collect();
        let mut s = State::default();
        s.finish(&Ready {
            groups: vec![Group {
                size: 10,
                copies: rows,
                tie: false,
            }],
            targets: Vec::new(),
            guards: Vec::new(),
            skipped: 0,
        });
        let mut marks = Marks::default();
        let picks = (2..=N).map(|id| pick(&t, id, 1)).collect();
        let done = s.premark(&t, &mut marks, picks);
        assert_eq!(done.len(), N as usize - 1);
        assert!(!marks.has(1) && (2..=N).all(|id| marks.has(id)));
        assert!(s.blocked(&t, &marks, 1), "the kept copy cannot be ticked");
        s.refresh(&t, &marks);
        let views = &s.live[0].views;
        assert_eq!(views.iter().filter(|v| v.marked).count(), N as usize - 1);
        assert!(views[0].blocked && !views[1].blocked);
    }

    #[test]
    fn views_follow_the_marks() {
        let (t, mut s) = setup();
        let mut marks = Marks::default();
        s.refresh(&t, &marks);
        assert!(s.live[0].views.iter().all(|v| !v.marked && !v.blocked));
        marks.add(&t, 3);
        assert!(s.needs_refresh(&marks));
        s.refresh(&t, &marks);
        assert!(!s.needs_refresh(&marks));
        let v = &s.live[0].views;
        assert_eq!((v[0].marked, v[1].blocked), (true, true));
    }

    /// Two files of one group in a temp folder, with the given mtimes.
    fn two_files(mtimes: [u64; 2]) -> (tempfile::TempDir, Tree, Found) {
        let dir = tempfile::tempdir().unwrap();
        let e = |kind, mtime| Entry {
            allocated: 4,
            apparent: 4,
            mtime,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new(dir.path().to_path_buf(), e(NodeKind::Dir, 5));
        let mut l = Listing::default();
        for (name, mtime) in ["a", "b"].into_iter().zip(mtimes) {
            let path = dir.path().join(name);
            std::fs::write(&path, b"data").unwrap();
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime))
                .unwrap();
            l.push(OsStr::new(name), e(NodeKind::File, mtime as u32));
        }
        t.add_listing(ROOT, &l).unwrap();
        let copies = [1, 2]
            .into_iter()
            .zip(mtimes)
            .map(|(id, mtime)| FileCopy {
                id,
                path: t.path(id),
                mtime,
            })
            .collect();
        let found = Found {
            groups: vec![Found1 {
                size: 4,
                wasted: 4,
                copies,
            }],
            skipped: 0,
        };
        (dir, t, found)
    }

    #[test]
    fn copies_sharing_the_oldest_date_are_not_picked() {
        let (_d, t, found) = two_files([5, 5]);
        let r = ready(&t, found, 10);
        assert!(r.groups[0].tie);
        assert!(r.targets.is_empty());
    }

    #[test]
    fn the_older_copy_is_kept_when_dates_differ() {
        let (_dir, t, found) = two_files([5, 9]);
        let r = ready(&t, found, 10);
        assert!(!r.groups[0].tie);
        assert_eq!(r.targets.iter().map(|p| p.id).collect::<Vec<_>>(), [2]);
    }

    /// The guard of a two-file group while `removing` is being removed.
    fn guard_of(dir: &Path, t: &Tree, found: Found, removing: &[&str]) -> Guard {
        let r = ready(t, found, 10);
        let mut s = State::default();
        s.finish(&r);
        let removing = removing.iter().map(|n| dir.join(n)).collect();
        Guard::new(s.guards.clone(), removing)
    }

    #[test]
    fn a_copy_may_go_while_an_unchanged_copy_stays() {
        let (dir, t, found) = two_files([5, 9]);
        let g = guard_of(dir.path(), &t, found, &["b"]);
        assert_eq!(g.refusal(&dir.path().join("b")), None);
    }

    #[test]
    fn a_rewrite_that_restores_size_and_time_is_still_noticed() {
        let (dir, t, found) = two_files([5, 9]);
        let g = guard_of(dir.path(), &t, found, &["b"]);
        let a = dir.path().join("a");
        std::fs::write(&a, b"DATA").unwrap();
        let f = std::fs::File::options().write(true).open(&a).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(5))
            .unwrap();
        assert!(
            g.refusal(&dir.path().join("b")).is_some(),
            "same size, same mtime, new ctime"
        );
    }

    #[test]
    fn a_replaced_or_deleted_copy_is_noticed() {
        let (dir, t, found) = two_files([5, 9]);
        let a = dir.path().join("a");
        let g = guard_of(dir.path(), &t, found.clone(), &["b"]);
        let other = dir.path().join("other");
        std::fs::write(&other, b"data").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(5))
            .unwrap();
        std::fs::rename(&other, &a).unwrap();
        assert!(
            g.refusal(&dir.path().join("b")).is_some(),
            "another file at the path"
        );
        let g = guard_of(dir.path(), &t, found, &["b"]);
        std::fs::remove_file(&a).unwrap();
        assert!(g.refusal(&dir.path().join("b")).is_some(), "gone");
    }

    #[test]
    fn a_same_date_group_is_guarded_for_copies_picked_by_hand() {
        let (dir, t, found) = two_files([5, 5]);
        let intact = guard_of(dir.path(), &t, found.clone(), &["a"]);
        let changed = guard_of(dir.path(), &t, found, &["a"]);
        assert_eq!(intact.refusal(&dir.path().join("a")), None);
        std::fs::write(dir.path().join("b"), b"more data").unwrap();
        assert!(changed.refusal(&dir.path().join("a")).is_some());
    }

    #[test]
    fn removing_every_copy_is_refused_whether_by_file_or_folder() {
        let (dir, t, found) = two_files([5, 9]);
        let both = guard_of(dir.path(), &t, found.clone(), &["a", "b"]);
        assert!(both.refusal(&dir.path().join("b")).is_some());
        let folder = guard_of(dir.path(), &t, found, &[""]);
        assert!(
            folder.refusal(dir.path()).is_some(),
            "a folder around the group"
        );
    }

    #[test]
    fn a_refused_group_is_not_sent_to_the_administrator_step() {
        let (dir, t, found) = two_files([5, 9]);
        let g = guard_of(dir.path(), &t, found, &["b"]);
        std::fs::remove_file(dir.path().join("a")).unwrap();
        let target = |name: &str| Target {
            path: dir.path().join(name),
            dev: 0,
            ino: 0,
            kind: NodeKind::File,
            newest: None,
            file: None,
        };
        let sent = std::cell::RefCell::new(Vec::new());
        let (answers, error) = remove_guarded(vec![target("b"), target("other")], &g, |t| {
            sent.borrow_mut().extend(t.iter().map(|x| x.path.clone()));
            (Vec::new(), None)
        });
        assert_eq!(*sent.borrow(), [dir.path().join("other")]);
        assert_eq!(error, None);
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].0, dir.path().join("b"));
        assert!(answers[0].1.as_deref().unwrap().contains("left alone"));
    }

    #[test]
    fn a_new_search_forgets_the_old_groups() {
        let (dir, t, found) = two_files([5, 9]);
        let mut s = State::default();
        s.finish(&ready(&t, found, 10));
        assert_eq!(s.guards.len(), 2);
        s.begin(&mut Marks::default());
        assert!(s.guards.is_empty());
        let _ = dir;
    }
}
