//! The finder pages: largest files, old files, cleanup and search. Built on a
//! background thread from the finished tree, so the window never waits.

use crate::app::Page;
use crate::browse::Mode;
use crate::prefs::{SavedFilter, SavedFilters};
use scanner::{
    AgeBand, Category, Change, CleanupCommand, CleanupDirs, CleanupKind, FileFilter, NodeId,
    SizeMode, Snapshot, Tree, TypeShare, Walk, ROOT,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

/// Most rows on one finder page.
pub const LIMIT: usize = 300;
/// Old files: unchanged for a year and at least this big.
pub const OLD_MIN_SIZE: u64 = 10 * 1024 * 1024;
const YEAR: u64 = 365 * 86_400;

#[derive(Clone, Debug, PartialEq)]
pub struct FileRow {
    pub id: NodeId,
    pub name: String,
    /// The folder it is in, written from the scanned folder.
    pub folder: String,
    pub size: u64,
    pub mtime: u64,
    pub reason: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub kind: CleanupKind,
    pub rows: Vec<FileRow>,
    pub size: u64,
}

/// Old-file age bands start at these ages (seconds): 1, 2, 3 and 5 years.
pub const AGE_EDGES: [u64; 4] = [YEAR, 2 * YEAR, 3 * YEAR, 5 * YEAR];
pub const AGE_LABELS: [&str; 4] = ["1–2 years", "2–3 years", "3–5 years", "5+ years"];

/// What a chart bar stands for. Cleanup bars pick a kind of removable item;
/// the others set one part of a page's [`ListFilter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Kind(CleanupKind),
    Type(Category),
    /// Index into [`AGE_LABELS`].
    Age(usize),
}

impl Filter {
    pub fn label(self) -> String {
        match self {
            Filter::Kind(k) => title(k).into(),
            Filter::Type(c) => c.label().into(),
            Filter::Age(i) => AGE_LABELS[i].into(),
        }
    }
}

/// Smallest sizes the filter bar offers; 0 is "Any".
pub const MIN_SIZES: [(u64, &str); 5] = [
    (0, "Any size"),
    (1 << 20, "1 MiB"),
    (10 << 20, "10 MiB"),
    (100 << 20, "100 MiB"),
    (1 << 30, "1 GiB"),
];

/// Smallest sizes the Old page offers: "Any" names its 10 MiB floor and
/// smaller choices are left out.
pub static OLD_SIZES: std::sync::LazyLock<Vec<(u64, &'static str)>> =
    std::sync::LazyLock::new(|| {
        std::iter::once((0, "10 MiB and up"))
            .chain(MIN_SIZES.iter().copied().filter(|&(n, _)| n > OLD_MIN_SIZE))
            .collect()
    });

/// "Changed" choices of the Largest and search pages.
pub const CHANGED: [(AgeSel, &str); 3] = [
    (AgeSel::Any, "Any time"),
    (AgeSel::Over(YEAR), "Over 1 year ago"),
    (AgeSel::Over(3 * YEAR), "Over 3 years ago"),
];

/// How long ago a file last changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgeSel {
    #[default]
    Any,
    /// More than this many seconds.
    Over(u64),
    /// One of [`AGE_LABELS`].
    Band(usize),
}

/// What one list page is narrowed to. Applied while the list is built, over
/// the whole scan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListFilter {
    pub category: Option<Category>,
    pub min_size: u64,
    pub age: AgeSel,
}

impl ListFilter {
    pub fn is_any(&self) -> bool {
        *self == ListFilter::default()
    }

    /// The filter saved for `page`. Anything the page's filter bar does not
    /// offer reads as "any".
    pub fn restore(page: Page, saved: &SavedFilter) -> ListFilter {
        let size_ok = if page == Page::Old {
            OLD_SIZES.iter().any(|&(n, _)| n == saved.min_size)
        } else {
            MIN_SIZES.iter().any(|&(n, _)| n == saved.min_size)
        };
        let age_ok = match (page, saved.age) {
            (_, AgeSel::Any) => true,
            (Page::Old, AgeSel::Band(i)) => i < AGE_LABELS.len(),
            (Page::Old, _) => false,
            (_, a) => CHANGED.iter().any(|&(c, _)| c == a),
        };
        ListFilter {
            category: saved
                .category
                .as_deref()
                .and_then(|n| Category::ALL.into_iter().find(|c| format!("{c:?}") == n)),
            min_size: if size_ok { saved.min_size } else { 0 },
            age: if age_ok { saved.age } else { AgeSel::Any },
        }
    }

    pub fn to_saved(&self) -> SavedFilter {
        SavedFilter {
            category: self.category.map(|c| format!("{c:?}")),
            min_size: self.min_size,
            age: self.age,
        }
    }

    /// The finder's rule at time `now`. The Old page always keeps files
    /// unchanged for a year and at least [`OLD_MIN_SIZE`] big.
    pub fn rule(&self, now: u64, old: bool) -> FileFilter {
        let (mut older_than, at_most) = match self.age {
            AgeSel::Any => (None, None),
            AgeSel::Over(secs) => (Some(secs), None),
            AgeSel::Band(i) => (Some(AGE_EDGES[i]), AGE_EDGES.get(i + 1).copied()),
        };
        let mut min_size = self.min_size;
        if old {
            older_than = Some(older_than.map_or(YEAR, |e| e.max(YEAR)));
            min_size = min_size.max(OLD_MIN_SIZE);
        }
        FileFilter {
            category: self.category,
            min_size,
            now,
            older_than,
            at_most,
        }
    }

    /// The part of the filter a chart bar sets, for highlighting it.
    pub fn chart_pick(&self, page: Page) -> Option<Filter> {
        match (page, self.age) {
            (Page::Largest, _) => self.category.map(Filter::Type),
            (Page::Old, AgeSel::Band(i)) => Some(Filter::Age(i)),
            _ => None,
        }
    }

    /// What pressing a chart bar does: pressing the picked one again clears it.
    pub fn toggle(&mut self, bar: Filter) {
        match bar {
            Filter::Type(c) => {
                self.category = if self.category == Some(c) {
                    None
                } else {
                    Some(c)
                }
            }
            Filter::Age(i) => {
                self.age = if self.age == AgeSel::Band(i) {
                    AgeSel::Any
                } else {
                    AgeSel::Band(i)
                }
            }
            Filter::Kind(_) => {}
        }
    }
}

/// A change to a page's filter made from its filter bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterEdit {
    Type(Option<Category>),
    MinSize(u64),
    Changed(AgeSel),
    Clear,
    /// A chart bar was pressed.
    Bar(Filter),
}

impl FilterEdit {
    pub fn apply(self, f: &mut ListFilter) {
        match self {
            FilterEdit::Type(c) => f.category = c,
            FilterEdit::MinSize(n) => f.min_size = n,
            FilterEdit::Changed(a) => f.age = a,
            FilterEdit::Clear => *f = ListFilter::default(),
            FilterEdit::Bar(bar) => f.toggle(bar),
        }
    }
}

/// One filter per list page, and a counter per page so a late list is dropped.
#[derive(Clone, Debug, Default)]
pub struct PageFilters {
    filters: [ListFilter; 3],
    gens: [u64; 3],
}

impl PageFilters {
    fn slot(page: Page) -> Option<usize> {
        match page {
            Page::Largest => Some(0),
            Page::Old => Some(1),
            Page::Search => Some(2),
            _ => None,
        }
    }

    /// The filters as read from the saved choices.
    pub fn restored(saved: &SavedFilters) -> Self {
        let mut f = Self::default();
        for (page, s) in [
            (Page::Largest, &saved.largest),
            (Page::Old, &saved.old),
            (Page::Search, &saved.search),
        ] {
            if let Some(i) = Self::slot(page) {
                f.filters[i] = ListFilter::restore(page, s);
            }
        }
        f
    }

    pub fn saved(&self) -> SavedFilters {
        SavedFilters {
            largest: self.get(Page::Largest).to_saved(),
            old: self.get(Page::Old).to_saved(),
            search: self.get(Page::Search).to_saved(),
        }
    }

    pub fn get(&self, page: Page) -> ListFilter {
        Self::slot(page).map_or_else(ListFilter::default, |i| self.filters[i])
    }

    /// Changes the page's filter and returns the new generation for its list.
    pub fn edit(&mut self, page: Page, f: impl FnOnce(&mut ListFilter)) -> u64 {
        let Some(i) = Self::slot(page) else { return 0 };
        f(&mut self.filters[i]);
        self.next(page)
    }

    /// Starts a new list build for the page, dropping any still running.
    pub fn next(&mut self, page: Page) -> u64 {
        let Some(i) = Self::slot(page) else { return 0 };
        self.gens[i] += 1;
        self.gens[i]
    }

    pub fn generation(&self, page: Page) -> u64 {
        Self::slot(page).map_or(0, |i| self.gens[i])
    }

    pub fn is_current(&self, page: Page, generation: u64) -> bool {
        Self::slot(page).is_some_and(|i| self.gens[i] == generation)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lists {
    /// When the lists were built, for the age bands.
    pub built_at: u64,
    /// Every live file in the scan by category, biggest first.
    pub types: Vec<TypeShare>,
    /// Old files per age band, as [`AGE_LABELS`].
    pub ages: Vec<AgeBand>,
    pub largest: Vec<FileRow>,
    pub old: Vec<FileRow>,
    pub cleanup: Vec<Group>,
    /// Things to run in a terminal; the app never runs them.
    pub commands: Vec<CleanupCommand>,
}

/// Joins a finished full build with what the list pages show now. A page
/// whose filter changed after the build began (`newer`: Largest, Old) keeps
/// the rows its newer filter produced; with none yet, the page is returned
/// to be listed again.
pub fn merge(current: Option<Lists>, mut built: Lists, newer: [bool; 2]) -> (Lists, Vec<Page>) {
    let mut redo = Vec::new();
    for (i, page) in [Page::Largest, Page::Old].into_iter().enumerate() {
        if !newer[i] {
            continue;
        }
        match &current {
            Some(c) if i == 0 => built.largest = c.largest.clone(),
            Some(c) => built.old = c.old.clone(),
            None => redo.push(page),
        }
    }
    (built, redo)
}

pub fn title(kind: CleanupKind) -> &'static str {
    match kind {
        CleanupKind::Trash => "Trash",
        CleanupKind::PackageCache => "Package caches",
        CleanupKind::AppCache => "App caches",
        CleanupKind::OldDownloads => "Old downloads",
        CleanupKind::Build => "Build folders",
        CleanupKind::EditorCache => "Editor and browser caches",
        CleanupKind::FlatpakLeftover => "Flatpak leftovers",
        CleanupKind::SystemCache => "System caches",
    }
}

pub fn about(kind: CleanupKind) -> &'static str {
    match kind {
        CleanupKind::Trash => "Removed items waiting to be deleted for good.",
        CleanupKind::PackageCache => "Downloaded packages that are fetched again when needed.",
        CleanupKind::AppCache => "Data apps keep to start faster. They rebuild it.",
        CleanupKind::OldDownloads => "Downloads not changed for 90 days. Check before removing.",
        CleanupKind::Build => {
            "Compiler output and installed dependencies. A rebuild makes them again."
        }
        CleanupKind::EditorCache => {
            "Caches of editors, browsers and chat apps. Settings and profiles stay."
        }
        CleanupKind::FlatpakLeftover => "Data of Flatpak apps that are no longer installed.",
        CleanupKind::SystemCache => {
            "Package downloads, crash dumps and old temporary files. Needs administrator rights."
        }
    }
}

pub fn row(tree: &Tree, id: NodeId, mode: SizeMode, reason: &'static str) -> FileRow {
    let path = tree.path(id);
    let folder = path
        .parent()
        .and_then(|p| {
            p.strip_prefix(tree.root_path().parent().unwrap_or(tree.root_path()))
                .ok()
        })
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    FileRow {
        id,
        name: tree.name(id).to_string_lossy().into_owned(),
        folder,
        size: tree.size(id, mode),
        mtime: tree.mtime(id),
        reason,
    }
}

/// `dirs` should come from [`CleanupDirs::gathered`] to include what the
/// machine has.
pub fn build(
    tree: &Tree,
    mode: Mode,
    dirs: &CleanupDirs,
    now: u64,
    filters: &PageFilters,
) -> Lists {
    let mode: SizeMode = mode.into();
    let rows = |ids: Vec<NodeId>| ids.into_iter().map(|id| row(tree, id, mode, "")).collect();
    let mut cleanup: Vec<Group> = Vec::new();
    for item in scanner::cleanup(tree, dirs, now) {
        let mut r = row(tree, item.id, mode, item.reason);
        if let Some(title) = item.title {
            r.name = title;
        }
        match cleanup.last_mut() {
            Some(g) if g.kind == item.kind => {
                g.size += r.size;
                g.rows.push(r);
            }
            _ => cleanup.push(Group {
                kind: item.kind,
                size: r.size,
                rows: vec![r],
            }),
        }
    }
    Lists {
        built_at: now,
        types: scanner::breakdown(tree, ROOT, mode),
        ages: scanner::age_histogram(tree, ROOT, mode, now, &AGE_EDGES, OLD_MIN_SIZE),
        largest: rows(scanner::largest_files(
            tree,
            mode,
            LIMIT,
            &filters.get(Page::Largest).rule(now, false),
        )),
        old: rows(scanner::largest_files(
            tree,
            mode,
            LIMIT,
            &filters.get(Page::Old).rule(now, true),
        )),
        cleanup,
        commands: scanner::cleanup_commands(tree, dirs),
    }
}

/// Most folders on the What grew page.
pub const GREW_LIMIT: usize = 200;

/// How this scan compares with the last complete scan of the same folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grew {
    /// When the earlier scan was made, `None` when there is none.
    pub since: Option<u64>,
    pub changes: Vec<Change>,
    /// Why the scan could not be kept, for the page to show.
    pub error: Option<String>,
}

/// Compares with the newest earlier snapshot, then stores this one. Always
/// on-disk sizes, so switching the size mode never hides a change.
pub fn grew(tree: &Tree, dir: &Path, now: u64) -> Grew {
    let mode = SizeMode::Allocated;
    let new = Snapshot::from_tree(tree, mode, now);
    let old = Snapshot::load_all(dir, tree.root_path())
        .into_iter()
        .find(|s| s.mode == mode && s.time < now);
    let error = new
        .save(dir)
        .err()
        .map(|e| format!("This scan was not kept for next time: {e}"));
    Grew {
        since: old.as_ref().map(|s| s.time),
        changes: old.map_or_else(Vec::new, |o| scanner::changes(&o, &new, GREW_LIMIT)),
        error,
    }
}

/// The files of the Largest or Old page that pass `filter`, largest first.
pub fn filtered(tree: &Tree, mode: Mode, filter: &FileFilter) -> Vec<FileRow> {
    let mode: SizeMode = mode.into();
    scanner::largest_files(tree, mode, LIMIT, filter)
        .into_iter()
        .map(|id| row(tree, id, mode, ""))
        .collect()
}

/// Search results that pass `filter`, largest first.
pub fn search(tree: &Tree, query: &str, mode: Mode, filter: &FileFilter) -> Vec<FileRow> {
    let mode: SizeMode = mode.into();
    scanner::search(tree, query, mode, LIMIT, filter)
        .into_iter()
        .map(|id| row(tree, id, mode, ""))
        .collect()
}

/// Runs `f` with the tree on a worker thread.
pub async fn with_tree<T: Send + 'static>(
    walk: Arc<Walk>,
    f: impl FnOnce(&Tree) -> T + Send + 'static,
) -> T {
    tokio::task::spawn_blocking(move || f(&walk.tree()))
        .await
        .expect("finder thread")
}

#[cfg(test)]
mod tests {
    use super::*;
    use scanner::tree::{Entry, Listing};
    use scanner::{NodeKind, ROOT};

    fn tree_with(size: u64) -> Tree {
        let e = |kind, size| Entry {
            allocated: size,
            apparent: size,
            mtime: 5,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new("/data".into(), e(NodeKind::Dir, 0));
        let mut l = Listing::default();
        l.push(OsStr::new("videos"), e(NodeKind::Dir, 0));
        t.add_listing(ROOT, &l).unwrap();
        let mut l = Listing::default();
        l.push(OsStr::new("a.mkv"), e(NodeKind::File, size));
        t.add_listing(1, &l).unwrap();
        t
    }

    #[test]
    fn grew_compares_with_the_scan_before_and_keeps_this_one() {
        let dir = tempfile::tempdir().unwrap();
        const MB: u64 = 1024 * 1024;
        let first = grew(&tree_with(20 * MB), dir.path(), 100);
        assert_eq!(
            (first.since, first.changes.len(), first.error),
            (None, 0, None)
        );
        let second = grew(&tree_with(50 * MB), dir.path(), 200);
        assert_eq!(second.since, Some(100));
        let top = &second.changes[0];
        assert_eq!(
            (top.path.as_path(), top.before, top.after),
            (Path::new("/data/videos"), 20 * MB, 50 * MB)
        );
    }
    use std::ffi::OsStr;

    /// 350 big documents plus five small videos, two of them old. Documents
    /// are `d<i>.txt` of `1 MiB + i` bytes, so the videos rank below all of them.
    fn crowded(big_old: bool) -> Tree {
        let e = |kind, size, mtime| Entry {
            allocated: size,
            apparent: size,
            mtime,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new("/data".into(), e(NodeKind::Dir, 0, 0));
        let mut l = Listing::default();
        for i in 0..350u64 {
            l.push(
                OsStr::new(&format!("d{i}.txt")),
                e(NodeKind::File, MIB + i, 9_000),
            );
        }
        for (i, mtime) in [9_000, 9_000, 9_000, 1_000, 1_000].into_iter().enumerate() {
            l.push(
                OsStr::new(&format!("v{i}.mkv")),
                e(NodeKind::File, 100 + i as u64, mtime),
            );
        }
        if big_old {
            l.push(OsStr::new("big.zip"), e(NodeKind::File, 20 * MIB, 1_000));
            l.push(OsStr::new("big.mkv"), e(NodeKind::File, 21 * MIB, 1_000));
        }
        t.add_listing(ROOT, &l).unwrap();
        t
    }
    const MIB: u64 = 1 << 20;

    fn names(rows: &[FileRow]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn a_type_filter_reaches_past_the_rows_an_unfiltered_list_holds() {
        let t = crowded(false);
        let mode = Mode::default();
        let all = filtered(&t, mode, &ListFilter::default().rule(10_000, false));
        assert_eq!(all.len(), LIMIT);
        assert!(all.iter().all(|r| r.name.ends_with(".txt")));
        let video = ListFilter {
            category: Some(Category::Video),
            ..Default::default()
        };
        let rows = filtered(&t, mode, &video.rule(10_000, false));
        assert_eq!(
            names(&rows),
            ["v4.mkv", "v3.mkv", "v2.mkv", "v1.mkv", "v0.mkv"]
        );
    }

    #[test]
    fn build_applies_each_pages_filter_but_keeps_chart_totals_whole() {
        let t = crowded(true);
        let mut filters = PageFilters::default();
        filters.edit(Page::Largest, |f| f.category = Some(Category::Video));
        filters.edit(Page::Old, |f| f.category = Some(Category::Archives));
        let dirs = CleanupDirs::for_home(Path::new("/nowhere"), 0);
        let l = build(&t, Mode::default(), &dirs, 2 * YEAR + 10_000, &filters);
        assert_eq!(l.largest.len(), 6);
        let docs = l.types.iter().find(|s| s.category == Category::Documents);
        assert_eq!(docs.map(|s| s.files), Some(350));
        assert_eq!(names(&l.old), ["big.zip"]);
    }

    #[test]
    fn the_old_page_floor_holds_whatever_the_filter_asks() {
        let any = ListFilter::default().rule(10 * YEAR, true);
        assert_eq!((any.older_than, any.min_size), (Some(YEAR), OLD_MIN_SIZE));
        let small = ListFilter {
            min_size: MIN_SIZES[1].0,
            ..Default::default()
        };
        assert_eq!(small.rule(0, true).min_size, OLD_MIN_SIZE);
        let big = ListFilter {
            min_size: MIN_SIZES[3].0,
            ..Default::default()
        };
        assert_eq!(big.rule(0, true).min_size, 100 * MIB);
        let recent = ListFilter {
            age: AgeSel::Over(86_400),
            ..Default::default()
        };
        assert_eq!(recent.rule(0, true).older_than, Some(YEAR));
        // Largest has no floor.
        assert_eq!(ListFilter::default().rule(0, false).older_than, None);
    }

    #[test]
    fn age_bands_and_changed_choices_become_age_limits() {
        let band = ListFilter {
            age: AgeSel::Band(1),
            ..Default::default()
        }
        .rule(0, true);
        assert_eq!(
            (band.older_than, band.at_most),
            (Some(2 * YEAR), Some(3 * YEAR))
        );
        let last = ListFilter {
            age: AgeSel::Band(3),
            ..Default::default()
        }
        .rule(0, true);
        assert_eq!((last.older_than, last.at_most), (Some(5 * YEAR), None));
        let over = ListFilter {
            age: CHANGED[2].0,
            ..Default::default()
        }
        .rule(0, false);
        assert_eq!((over.older_than, over.at_most), (Some(3 * YEAR), None));
    }

    #[test]
    fn pressing_a_bar_twice_clears_it_and_late_lists_are_dropped() {
        let mut f = ListFilter::default();
        f.toggle(Filter::Type(Category::Audio));
        assert_eq!(
            f.chart_pick(Page::Largest),
            Some(Filter::Type(Category::Audio))
        );
        f.toggle(Filter::Type(Category::Video));
        assert_eq!(f.category, Some(Category::Video));
        f.toggle(Filter::Type(Category::Video));
        assert!(f.is_any());
        f.toggle(Filter::Age(2));
        assert_eq!(f.chart_pick(Page::Old), Some(Filter::Age(2)));

        let mut pages = PageFilters::default();
        let first = pages.edit(Page::Old, |f| f.min_size = MIB);
        let second = pages.edit(Page::Old, |f| f.min_size = 10 * MIB);
        assert!(!pages.is_current(Page::Old, first));
        assert!(pages.is_current(Page::Old, second));
        assert_eq!(pages.get(Page::Old).min_size, 10 * MIB);
        assert!(pages.get(Page::Largest).is_any());
    }

    #[test]
    fn build_counts_types_and_old_bands_of_the_whole_scan() {
        let t = tree_with(20 * 1024 * 1024);
        let l = build(
            &t,
            Mode::default(),
            &CleanupDirs::for_home(Path::new("/nowhere"), 0),
            5 + 2 * YEAR + 1,
            &PageFilters::default(),
        );
        assert_eq!(
            (l.types[0].category, l.types[0].files),
            (Category::Video, 1)
        );
        assert_eq!((l.ages[1].files, l.ages[0].files), (1, 0));
    }

    #[test]
    fn rows_name_their_folder_from_the_scanned_one() {
        let e = |kind| Entry {
            allocated: 8,
            apparent: 8,
            mtime: 5,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new("/home/u".into(), e(NodeKind::Dir));
        let mut l = Listing::default();
        l.push(OsStr::new("src"), e(NodeKind::Dir));
        t.add_listing(ROOT, &l).unwrap();
        let mut l = Listing::default();
        l.push(OsStr::new("a.rs"), e(NodeKind::File));
        t.add_listing(1, &l).unwrap();
        let r = row(&t, 2, SizeMode::Allocated, "");
        assert_eq!(
            (r.name.as_str(), r.folder.as_str(), r.size),
            ("a.rs", "u/src", 8)
        );
    }

    fn lists(tag: &str) -> Lists {
        let r = |name: &str| FileRow {
            id: 1,
            name: format!("{tag}-{name}"),
            folder: String::new(),
            size: 1,
            mtime: 0,
            reason: "",
        };
        Lists {
            largest: vec![r("largest")],
            old: vec![r("old")],
            ..Lists::default()
        }
    }

    #[test]
    fn a_full_build_does_not_overwrite_rows_of_a_newer_filter() {
        let current = lists("video");
        let (merged, redo) = merge(Some(current), lists("all"), [true, false]);
        assert_eq!(merged.largest[0].name, "video-largest");
        assert_eq!(merged.old[0].name, "all-old", "Old's filter did not move");
        assert!(redo.is_empty());
        let (merged, _) = merge(Some(lists("video")), lists("all"), [false, true]);
        assert_eq!(
            (merged.largest[0].name.as_str(), merged.old[0].name.as_str()),
            ("all-largest", "video-old")
        );
    }

    #[test]
    fn a_newer_filter_with_no_rows_yet_is_listed_again() {
        let (merged, redo) = merge(None, lists("all"), [true, true]);
        assert_eq!(redo, [Page::Largest, Page::Old]);
        assert_eq!(merged.largest[0].name, "all-largest");
    }
}
