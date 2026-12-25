//! The window: what it holds and how each message changes it.

use crate::browse::{Browse, Marks, Mode};
use crate::chart::Zoom;
use crate::dupes::{self, Phase};
use crate::keys::{self, Shortcut};
use crate::leave::Unfinished;
use crate::lists::{self, FileRow, Filter, FilterEdit, Grew, Lists, PageFilters};
use crate::prefs::{self, ChartKind};
use crate::review::{Review, Stage};
use crate::scanbar::ScanBar;
use crate::{actions, chart, preview, recents, sunburst, view};
use cosmic::app::context_drawer::ContextDrawer;
use cosmic::app::{Core, Task};
use cosmic::iced::keyboard;
use cosmic::iced::widget::canvas::Cache;
use cosmic::iced::{event, time, window, Subscription};
use cosmic::widget::about::About;
use cosmic::widget::nav_bar;
use cosmic::widget::toaster::{self, ToastId, Toasts};
use cosmic::{Application, Element};
use scanner::{CleanupDirs, Disk, NodeId, NodeKind, Walk, WalkOptions, WalkProgress, ROOT};
use scanner::{Removal, Target};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod after;
use after::Undo;

/// How often a running scan is shown again.
const SCAN_REFRESH: Duration = Duration::from_millis(150);
const FRAME: Duration = Duration::from_millis(16);
const ZOOM_TIME: Duration = Duration::from_millis(260);

#[derive(Clone, Debug)]
pub enum Message {
    /// The window's close button.
    Close,
    /// The window is already gone.
    Closed,
    Scan(PathBuf),
    Rescan,
    StopScan,
    Browse,
    Picked(Option<PathBuf>),
    ShowStart,
    Tick,
    /// Show a folder.
    Open(NodeId),
    /// Up one folder inside the scan.
    Up,
    /// Scan the folder above the scan's own top folder.
    ScanParent,
    /// A segment or row was pressed: folders open, files are selected.
    Press(NodeId),
    Hover(Option<NodeId>),
    /// Show an item's details without opening it.
    Select(NodeId),
    Mode(Mode),
    Mark(NodeId),
    Unmark(NodeId),
    ClearMarks,
    Preview,
    Reveal(PathBuf),
    OpenFile(PathBuf),
    Terminal(PathBuf),
    CopyPath(PathBuf),
    Key(Shortcut),
    /// A plain Enter that no widget took.
    Enter,
    /// Put the keyboard on the dialog's button.
    FocusDialog,
    CloseToast(ToastId),
    /// Put back what removal `.0` moved to the Trash; `.1` is its toast.
    Undo(u64, ToastId),
    /// What became of each item put back into the tree of scan `.0`.
    Restored(u64, Vec<(NodeId, PathBuf, Result<(), String>)>),
    Note(Option<String>),
    /// Open or close the header menu.
    Menu,
    /// Show a drawer, or close it when it is the one on screen.
    Drawer(Drawer),
    OpenLink(String),
    Page(Page),
    Lists(u64, [u64; 2], Lists),
    Grew(u64, Grew),
    Search(String),
    Found(u64, Vec<FileRow>),
    Group(usize),
    MarkAll(Vec<NodeId>),
    UnmarkAll(Vec<NodeId>),
    Review,
    ReviewToggle(usize),
    ReviewGo(Removal),
    ReviewConfirm,
    ReviewBack,
    ReviewStop,
    ReviewClose,
    Removed(PathBuf, Result<(), scanner::Failure>),
    ReviewAdmin,
    ReviewAdminBack,
    ReviewAdminGo,
    AdminRemoved(crate::admin::Answers),
    ScanAsAdmin,
    AdminScanned(u64, Result<(Arc<Walk>, PathBuf), String>),
    /// The disks, and which of them holds the scan; tagged with the scan's
    /// id and the read's own number.
    Disks(u64, u64, Vec<Disk>, Option<usize>),
    /// Draw the Overview as a sunburst or a treemap.
    SetChart(ChartKind),
    DupesMin(u64),
    DupesFind,
    DupesStop,
    DupesTick,
    /// The files worth comparing, listed from the tree for search `.0`.
    DupesCandidates(u64, Vec<scanner::dupes::Candidate>),
    /// The groups of search `.0`, with the removal target of each copy to
    /// pre-mark.
    DupesReady(u64, dupes::Ready),
    CopyText(String),
    /// A chart bar was pressed: narrow the page's list, or widen it again when
    /// the same bar is pressed twice.
    Filter(Filter),
    ClearFilter,
    /// The thumbnail of request `.0` for `.1`, `None` when it has none.
    Thumb(u64, PathBuf, Option<cosmic::iced::widget::image::Handle>),
    /// A filter bar change on the current list page.
    EditFilter(FilterEdit),
    /// The rows of list page `.0` built for generation `.1`.
    Listed(Page, u64, Vec<FileRow>),
    /// What scan `.0` should reach, once worked out.
    Expected(u64, Option<scanner::Expected>),
    /// Choices were written; nothing on screen changes.
    Saved,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The disk holding `path`: same device, not merely a path prefix, so a
/// folder on an unlisted filesystem such as tmpfs matches nothing.
fn disk_of(disks: &[Disk], path: &Path) -> Option<usize> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(path).ok()?.dev();
    disks
        .iter()
        .position(|d| std::fs::metadata(&d.mount).is_ok_and(|m| m.dev() == dev))
}

/// The pages a scan can be looked at through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Map,
    Largest,
    Old,
    Cleanup,
    Search,
    Grew,
    Duplicates,
}

/// What the context drawer is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Drawer {
    #[default]
    About,
    Shortcuts,
}

pub struct Flags {
    pub path: Option<PathBuf>,
}

pub struct App {
    core: Core,
    pub(crate) about: About,
    pub menu_open: bool,
    /// Holds no entries: its presence gives the header the toggle that opens
    /// the page list, which the view draws itself.
    nav: nav_bar::Model,
    /// Whether the window has room for the page list beside a page.
    wide: Option<bool>,
    pub drawer: Drawer,
    pub home: PathBuf,
    pub recents: Vec<PathBuf>,
    pub walk: Option<Arc<Walk>>,
    /// The folder the shown scan started from.
    pub scan_root: Option<PathBuf>,
    pub disks: Vec<Disk>,
    /// The listed disk the scanned folder is on, if it is on one.
    pub scan_disk: Option<usize>,
    /// Each marked item as it was when marked; removal refuses anything that
    /// has changed since.
    targets: HashMap<NodeId, Target>,
    pub review: Option<Review>,
    /// An administrator scan is running.
    pub admin_scan: bool,
    /// The scan on screen ran with administrator rights.
    pub as_admin: bool,
    pub page: Page,
    /// Finder results, `None` until built for the current scan.
    pub lists: Option<Lists>,
    /// Comparison with the previous scan; built once per complete scan.
    pub grew: Option<Grew>,
    pub dupes: dupes::State,
    /// Which scan `grew` belongs to.
    scan_id: u64,
    pub group: usize,
    /// What the page's chart has narrowed the list to.
    pub filter: Option<Filter>,
    /// What the Largest, Old and search pages are narrowed to.
    pub filters: PageFilters,
    pub query: String,
    pub found: Vec<FileRow>,
    /// Counts list builds and searches apart, so a late result is dropped
    /// without dropping the other kind.
    lists_gen: u64,
    search_gen: u64,
    /// An administrator scan that finished during a review, shown when the
    /// review closes.
    pending_admin: Option<(Arc<Walk>, PathBuf)>,
    /// Removed items not yet taken out of the tree, because a list build
    /// was reading it; the UI thread never waits for one.
    pending_removals: Vec<NodeId>,
    /// Items put back, to be returned to the tree the same way.
    pending_restores: Vec<NodeId>,
    pub toasts: Toasts<Message>,
    undo: Vec<Undo>,
    undo_count: u64,
    /// The lists need building once the pending removals are applied.
    lists_stale: bool,
    /// The window was asked to close and waits for unfinished work.
    closing: bool,
    /// Counts disk reads, so only the newest result is kept.
    disks_gen: u64,
    /// The file whose thumbnail is wanted or shown, and the newest request
    /// number; an older job stops when it sees a newer number.
    thumb_want: Option<PathBuf>,
    thumb_gen: Arc<std::sync::atomic::AtomicU64>,
    pub thumb: Option<(PathBuf, cosmic::iced::widget::image::Handle)>,
    pub progress: Option<WalkProgress>,
    /// The bar of the scan on screen, and of an administrator scan.
    pub bar: ScanBar,
    pub admin_bar: ScanBar,
    admin_progress: Arc<crate::admin::ScanProgress>,
    pub browse: Browse,
    pub marks: Marks,
    /// The duplicate check for the removal in progress.
    guard: Option<Arc<dupes::Guard>>,
    pub hovered: Option<NodeId>,
    pub cache: Cache,
    /// A line for the user about the last action that failed.
    pub note: Option<String>,
    zoom: Option<(Zoom, Instant)>,
    pub chart_kind: ChartKind,
    last_refresh: Instant,
    timing: Option<Timing>,
}

/// `DEEPSPACE_TIMING=1`: the slowest update since the last line, on stderr.
struct Timing {
    worst: Duration,
    since: Instant,
}

impl App {
    /// Whether the window is so narrow that the page list covers the page.
    pub(crate) fn condensed(&self) -> bool {
        self.core.is_condensed()
    }

    /// Whether the page list is on screen.
    pub(crate) fn nav_open(&self) -> bool {
        self.core.nav_bar_active()
    }

    pub fn scanning(&self) -> bool {
        self.progress.is_some_and(|p| !p.done)
    }

    /// Where the chart is in its zoom, [`Zoom::NONE`] at rest.
    pub fn zoom_now(&self) -> Zoom {
        match self.zoom {
            Some((z, start)) => {
                let t = (start.elapsed().as_secs_f32() / ZOOM_TIME.as_secs_f32()).min(1.0);
                if t < 1.0 {
                    z.at(1.0 - (1.0 - t).powi(3))
                } else {
                    Zoom::NONE
                }
            }
            None => Zoom::NONE,
        }
    }

    /// The folder the Up button scans: the one above a finished scan's top
    /// folder, while that top folder is shown.
    pub fn parent_to_scan(&self) -> Option<PathBuf> {
        parent_to_scan(
            self.scanning(),
            self.browse.crumbs.len(),
            self.scan_root.as_deref(),
        )
    }

    pub fn root_path(&self) -> Option<PathBuf> {
        Some(self.walk.as_ref()?.tree().root_path().to_path_buf())
    }

    fn scan(&mut self, path: &Path) -> Task<Message> {
        match Walk::start(path, WalkOptions::default()) {
            Ok(walk) => {
                self.as_admin = false;
                let root = walk.tree().root_path().to_path_buf();
                let shown = self.show_walk(Arc::new(walk));
                self.scan_root = Some(root.clone());
                Task::batch([shown, self.expect(root)])
            }
            Err(e) => {
                self.note = Some(format!("Can't scan {}: {e}", path.display()));
                Task::none()
            }
        }
    }

    /// Works out on a worker what a scan of `root` should reach: a disk
    /// reads its inodes and a folder its history, so the UI never waits.
    fn expect(&self, root: PathBuf) -> Task<Message> {
        let scan_id = self.scan_id;
        let dir = recents::state_dir().join("history");
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    scanner::expected_for(&root, false, false, &dir, scanner::SizeMode::Allocated)
                })
                .await
                .ok()
                .flatten()
            },
            move |e| cosmic::Action::App(Message::Expected(scan_id, e)),
        )
    }

    /// Makes `walk` the one on screen, starting every page afresh.
    fn show_walk(&mut self, walk: Arc<Walk>) -> Task<Message> {
        {
            recents::push_recent(&mut self.recents, walk.tree().root_path());
            if let Err(e) = recents::save(&self.recents) {
                eprintln!("{} recent folders not saved: {}", clock(), e.kind());
            }
            let mode = self.browse.mode;
            self.browse = Browse {
                mode,
                version: self.browse.version,
                ..Browse::default()
            };
            self.progress = Some(walk.progress());
            self.bar = ScanBar::default();
            self.walk = Some(walk);
            self.scan_disk = None;
            self.lists = None;
            self.grew = None;
            self.dupes.reset();
            self.scan_id += 1;
            self.found.clear();
            self.query.clear();
            self.page = Page::Map;
            self.lists_gen += 1;
            self.search_gen += 1;
            self.marks.clear();
            self.targets.clear();
            self.pending_removals.clear();
            self.pending_restores.clear();
            self.lists_stale = false;
            self.hovered = None;
            self.zoom = None;
            self.note = None;
            self.refresh();
        }
        self.load_disks()
    }

    /// Reads the disks on a worker thread: statvfs on a network share whose
    /// server is gone can block for good.
    fn load_disks(&mut self) -> Task<Message> {
        self.disks_gen += 1;
        let (scan_id, read, root) = (self.scan_id, self.disks_gen, self.root_path());
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let disks = scanner::disks();
                    let at = root.as_deref().and_then(|r| disk_of(&disks, r));
                    (disks, at)
                })
                .await
                .unwrap_or_default()
            },
            move |(disks, at)| cosmic::Action::App(Message::Disks(scan_id, read, disks, at)),
        )
    }

    /// Reads the folder in view from the tree again.
    fn refresh(&mut self) {
        if let Some(walk) = &self.walk {
            let tree = walk.tree();
            self.browse.refresh(&tree);
            self.marks.retain_live(&tree);
        }
        self.last_refresh = Instant::now();
        self.cache.clear();
    }

    /// Starts the finders on a worker thread once a scan is complete.
    fn build_lists(&mut self) -> Task<Message> {
        let Some(walk) = self.walk.clone().filter(|_| !self.scanning()) else {
            return Task::none();
        };
        self.lists_gen += 1;
        self.filters.next(Page::Largest);
        self.filters.next(Page::Old);
        let (generation, mode) = (self.lists_gen, self.browse.mode);
        let filters = self.filters.clone();
        let built = [
            filters.generation(Page::Largest),
            filters.generation(Page::Old),
        ];
        let dirs = CleanupDirs::from_env(&self.home);
        let now = now_secs();
        Task::perform(
            lists::with_tree(walk, move |t| {
                lists::build(t, mode, &dirs.gathered(), now, &filters)
            }),
            move |l| cosmic::Action::App(Message::Lists(generation, built, l)),
        )
    }

    /// Changes the current list page's filter and rebuilds its rows over the
    /// whole scan on a worker thread.
    fn edit_filter(&mut self, edit: FilterEdit) -> Task<Message> {
        let page = self.page;
        let generation = self.filters.edit(page, |f| edit.apply(f));
        let rebuild = match page {
            Page::Search => {
                self.search_gen += 1;
                self.run_search()
            }
            Page::Largest | Page::Old => self.list_page(page, generation),
            _ => Task::none(),
        };
        Task::batch([rebuild, self.save_prefs()])
    }

    /// Saves the chart and filter choices on a worker thread. Saves are
    /// numbered so one that finishes late cannot replace a newer choice.
    fn save_prefs(&self) -> Task<Message> {
        let saved = prefs::Prefs {
            chart: self.chart_kind,
            filters: self.filters.saved(),
            ..Default::default()
        };
        let seq = prefs::next_seq();
        let unfinished = Unfinished::start();
        Task::perform(
            async move {
                let done = tokio::task::spawn_blocking(move || {
                    let _unfinished = unfinished;
                    prefs::save(&saved, seq)
                })
                .await;
                if let Ok(Err(e)) = done {
                    eprintln!("{} choices not saved: {}", clock(), e.kind());
                }
            },
            |()| cosmic::Action::App(Message::Saved),
        )
    }

    /// Lists one finder page's rows for its current filter on a worker
    /// thread.
    fn list_page(&mut self, page: Page, generation: u64) -> Task<Message> {
        let Some(walk) = self.walk.clone().filter(|_| !self.scanning()) else {
            return Task::none();
        };
        let rule = self.filters.get(page).rule(now_secs(), page == Page::Old);
        let mode = self.browse.mode;
        Task::perform(
            lists::with_tree(walk, move |t| lists::filtered(t, mode, &rule)),
            move |rows| cosmic::Action::App(Message::Listed(page, generation, rows)),
        )
    }

    /// Searches the tree for the query on a worker thread.
    fn run_search(&mut self) -> Task<Message> {
        let (Some(walk), generation) = (self.walk.clone(), self.search_gen) else {
            return Task::none();
        };
        let (query, mode) = (self.query.clone(), self.browse.mode);
        let rule = self.filters.get(Page::Search).rule(now_secs(), false);
        Task::perform(
            lists::with_tree(walk, move |t| lists::search(t, &query, mode, &rule)),
            move |rows| cosmic::Action::App(Message::Found(generation, rows)),
        )
    }

    /// Lists the files worth comparing on a worker thread.
    fn find_dupes(&mut self) -> Task<Message> {
        let Some(walk) = self.walk.clone().filter(|_| !self.scanning()) else {
            return Task::none();
        };
        if self.dupes.busy() {
            return Task::none();
        }
        self.dupes.begin(&mut self.marks);
        let (generation, min_size) = (self.dupes.generation, self.dupes.min_size);
        Task::perform(
            lists::with_tree(walk, move |t| scanner::dupes::candidates(t, min_size)),
            move |files| cosmic::Action::App(Message::DupesCandidates(generation, files)),
        )
    }

    /// Shows the search's progress; when it ends, builds the groups' rows
    /// on a worker thread.
    fn dupes_tick(&mut self) -> Task<Message> {
        let Some(search) = self.dupes.running().cloned() else {
            return Task::none();
        };
        let progress = search.progress();
        self.dupes.set_progress(progress);
        if !progress.done {
            return Task::none();
        }
        let (Some(found), Some(walk)) = (search.take_found(), self.walk.clone()) else {
            self.dupes.phase = Phase::Stopped;
            return Task::none();
        };
        self.dupes.phase = Phase::Preparing;
        let generation = self.dupes.generation;
        Task::perform(
            lists::with_tree(walk, move |t| dupes::ready(t, found, dupes::SHOWN_GROUPS)),
            move |r| cosmic::Action::App(Message::DupesReady(generation, r)),
        )
    }

    /// Marks every copy but the oldest, the way a person would tick them.
    fn premark(&mut self, picks: Vec<dupes::Premark>) {
        let Some(walk) = self.walk.clone() else {
            return;
        };
        let tree = walk.tree();
        for p in self.dupes.premark(&tree, &mut self.marks, picks) {
            self.targets.insert(p.id, p.target);
        }
    }

    /// Adds free and hidden space to the chart when a complete scan covers a
    /// whole disk.
    fn whole_disk(&mut self) {
        self.browse.extras.clear();
        if let Some(walk) = self
            .walk
            .as_ref()
            .filter(|w| w.progress().done && !w.progress().canceled)
        {
            let tree = walk.tree();
            let disk = self.scan_disk.and_then(|i| self.disks.get(i));
            if let Some(d) = disk.filter(|d| d.mount == tree.root_path()) {
                let scanned = tree.size(ROOT, scanner::SizeMode::Allocated);
                self.browse.extras = chart::whole_disk(d.used, d.free, scanned);
            }
        }
        self.refresh();
    }

    /// Compares with the last complete scan and keeps this one, once per
    /// scan and only when nothing was skipped by a stop.
    fn build_grew(&mut self) -> Task<Message> {
        let Some(walk) = self.walk.clone() else {
            return Task::none();
        };
        // Administrator scans see folders a normal scan can't, so the two
        // are never compared.
        if self.grew.is_some() || walk.progress().canceled || self.as_admin {
            return Task::none();
        }
        let scan_id = self.scan_id;
        let dir = recents::state_dir().join("history");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Task::perform(
            lists::with_tree(walk, move |t| lists::grew(t, &dir, now)),
            move |g| cosmic::Action::App(Message::Grew(scan_id, g)),
        )
    }

    fn open(&mut self, id: NodeId) {
        let Some(walk) = &self.walk else { return };
        let zoom = self.browse.open(&walk.tree(), id);
        self.zoom = zoom.map(|z| (z, Instant::now()));
        self.hovered = None;
        self.cache.clear();
    }

    fn select(&mut self, id: NodeId) {
        if let Some(walk) = &self.walk {
            self.browse.select(&walk.tree(), Some(id));
        }
    }

    fn kind(&self, id: NodeId) -> Option<NodeKind> {
        Some(self.walk.as_ref()?.tree().kind(id))
    }

    fn mark(&mut self, id: NodeId) {
        let Some(walk) = &self.walk else { return };
        let tree = walk.tree();
        if self.dupes.blocked(&tree, &self.marks, id) {
            self.note = Some("One copy of each duplicate stays. Untick another copy first.".into());
            return;
        }
        self.marks.add(&tree, id);
        if !self.marks.has(id) {
            return;
        }
        let found = current_target(&tree.path(id), tree.kind(id), tree.mtime(id));
        match found {
            Ok(t) => {
                self.targets.insert(id, t);
            }
            Err(e) => {
                self.marks.remove(id);
                self.note = Some(format!("{}: {e}", tree.name(id).to_string_lossy()));
            }
        }
    }

    /// Unticks an item the user chose to leave alone.
    fn unmark(&mut self, id: NodeId) {
        self.marks.remove(id);
        self.dupes.forget_premark(id);
    }

    fn open_review(&mut self) {
        let Some(walk) = &self.walk else { return };
        let tree = walk.tree();
        let mode = self.browse.mode.into();
        let dirs = CleanupDirs::from_env(&self.home);
        let items = self
            .marks
            .ids()
            .iter()
            .filter_map(|&id| {
                let mut target = self.targets.get(&id)?.clone();
                target.newest = scanner::age_checked(&tree, &dirs, id);
                target.file = scanner::file_seen(&tree, id);
                Some((id, target, tree.size(id, mode)))
            })
            .collect();
        match scanner::fs_filter::MountTable::from_proc() {
            Ok(mounts) => {
                self.guard = None;
                self.review = Some(Review::new(items, &self.home, &mounts));
            }
            Err(e) => self.note = Some(format!("Could not read the list of mounted disks: {e}")),
        }
    }

    /// Takes removed items out of the tree unless a list build is reading
    /// it. False while some are still waiting.
    fn apply_removals(&mut self) -> bool {
        if self.pending_removals.is_empty() && self.pending_restores.is_empty() {
            return true;
        }
        let Some(walk) = self.walk.clone() else {
            self.pending_removals.clear();
            self.pending_restores.clear();
            return true;
        };
        let Some(mut tree) = walk.try_tree_mut() else {
            return false;
        };
        for id in self.pending_removals.drain(..) {
            tree.remove(id);
        }
        for id in self.pending_restores.drain(..) {
            tree.restore(id);
        }
        drop(tree);
        self.dupes.tree_changed();
        self.refresh();
        true
    }

    /// Applies waiting removals and, if that finishes them, builds the lists
    /// they made stale.
    fn catch_up(&mut self) -> Task<Message> {
        if self.apply_removals() && self.lists_stale {
            self.lists_stale = false;
            return self.build_lists();
        }
        Task::none()
    }

    /// Queues what removing `id` took out of the tree: an emptied Trash
    /// keeps its folder.
    fn queue_removed(&mut self, id: NodeId) {
        let emptied = self.review.as_ref().is_some_and(|r| {
            r.how == Removal::Permanent && r.items.iter().any(|i| i.id == id && i.is_trash)
        });
        match self.walk.as_ref().filter(|_| emptied) {
            Some(walk) => {
                let ids = scanner::trash_contents(&walk.tree(), id);
                self.pending_removals.extend(ids);
            }
            None => self.pending_removals.push(id),
        }
    }

    /// Hands the next item to a worker thread, or wraps up when none is left.
    /// The check that no duplicate group loses its last unchanged copy,
    /// made once for the items the review is removing.
    fn removal_guard(&mut self) -> Arc<dupes::Guard> {
        if let Some(g) = &self.guard {
            return g.clone();
        }
        let removing = self
            .review
            .iter()
            .flat_map(|r| r.acting(r.how).map(|i| i.target.path.clone()))
            .collect();
        let g = Arc::new(dupes::Guard::new(self.dupes.guards.clone(), removing));
        self.guard = Some(g.clone());
        g
    }

    fn remove_next(&mut self) -> Task<Message> {
        // A closing window finishes the removal under way and starts no other.
        if self.closing {
            return Task::none();
        }
        let Some(review) = &mut self.review else {
            return Task::none();
        };
        let Some(target) = review.take_next() else {
            let removed = review.removed.clone();
            if let Some(walk) = &self.walk {
                let tree = walk.tree();
                for id in removed {
                    self.marks.remove(id);
                    self.targets.remove(&id);
                }
                self.marks.retain_live(&tree);
            }
            let disks = self.load_disks();
            self.lists_stale = true;
            let lists = self.catch_up();
            let done = match self.review.as_ref().is_some_and(Review::quiet) {
                true => self.close_review(),
                false => Task::none(),
            };
            return Task::batch([disks, lists, done]);
        };
        let (how, home) = (review.how, self.home.clone());
        let path = target.path.clone();
        let size = review
            .items
            .iter()
            .find(|i| i.target.path == path)
            .map_or(0, |i| i.size);
        let guard = self.removal_guard();
        eprintln!("{} removing 1 item of {size} bytes ({how:?})", clock());
        let unfinished = Unfinished::start();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let _unfinished = unfinished;
                    if let Some(why) = guard.refusal(&target.path) {
                        return Err(why.into());
                    }
                    scanner::remove(&target, how, &home)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string().into()))
            },
            move |r| cosmic::Action::App(Message::Removed(path.clone(), r)),
        )
    }

    fn show_admin_walk(&mut self, walk: Arc<Walk>, root: &Path) -> Task<Message> {
        eprintln!("{} showing the administrator scan", clock());
        let disks = self.show_walk(walk);
        self.scan_root = Some(root.to_path_buf());
        self.as_admin = true;
        Task::batch([disks, self.build_lists()])
    }

    /// Starts loading the thumbnail of the selected file when the selection
    /// has changed; the one on screen stays until it is for another file.
    fn sync_thumb(&mut self) -> Task<Message> {
        let want = self
            .browse
            .selected
            .as_ref()
            .filter(|d| d.kind == NodeKind::File)
            .map(|d| d.path.clone());
        if want == self.thumb_want {
            return Task::none();
        }
        self.thumb_want = want.clone();
        let request = self.thumb_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if self.thumb.as_ref().map(|t| &t.0) != want.as_ref() {
            self.thumb = None;
        }
        let Some(path) = want else {
            return Task::none();
        };
        let newest = self.thumb_gen.clone();
        Task::perform(
            async move {
                let job = path.clone();
                let handle = tokio::task::spawn_blocking(move || {
                    crate::thumbs::load_current(&job, request, &newest)
                })
                .await
                .ok()
                .flatten();
                (path, handle)
            },
            move |(path, rgba)| {
                let handle =
                    rgba.map(|(w, h, px)| cosmic::iced::widget::image::Handle::from_rgba(w, h, px));
                cosmic::Action::App(Message::Thumb(request, path, handle))
            },
        )
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Close => self.closing = true,
            Message::Closed => crate::leave::leave(),
            Message::Scan(path) => return self.scan(&path),
            Message::Rescan => {
                if let Some(root) = self.root_path() {
                    return self.scan(&root);
                }
            }
            Message::StopScan => {
                if let Some(w) = &self.walk {
                    w.cancel();
                }
            }
            Message::Browse => {
                return Task::perform(pick_folder(), |p| cosmic::Action::App(Message::Picked(p)));
            }
            Message::Picked(path) => {
                if let Some(path) = path {
                    return self.scan(&path);
                }
            }
            Message::ShowStart => {
                self.walk = None;
                self.lists = None;
                self.dupes.reset();
                self.page = Page::Map;
                self.progress = None;
                self.scan_id += 1;
                self.browse = Browse {
                    mode: self.browse.mode,
                    ..Browse::default()
                };
                self.marks.clear();
                self.targets.clear();
                return self.load_disks();
            }
            Message::Disks(scan_id, read, disks, at) => {
                if read != self.disks_gen {
                    return Task::none();
                }
                self.disks = disks;
                if scan_id == self.scan_id {
                    self.scan_disk = at;
                    self.whole_disk();
                }
            }
            Message::Tick => {
                if self.zoom.is_some() && self.zoom_now() == Zoom::NONE {
                    self.zoom = None;
                    self.cache.clear();
                }
                if self.admin_scan {
                    let seen = self.admin_progress.seen.load(Ordering::Relaxed);
                    self.admin_bar.update(
                        seen,
                        self.admin_progress.expected(),
                        self.admin_progress.elapsed(),
                    );
                }
                if self.scanning() && self.last_refresh.elapsed() >= SCAN_REFRESH {
                    self.progress = self.walk.as_ref().map(|w| w.progress());
                    if let Some(p) = self.progress {
                        self.bar.update(p.entries, p.expected, p.elapsed);
                    }
                    self.refresh();
                    if !self.scanning() {
                        return Task::batch([
                            self.load_disks(),
                            self.build_lists(),
                            self.build_grew(),
                        ]);
                    }
                }
            }
            Message::Expected(scan_id, expected) => {
                if scan_id == self.scan_id {
                    if let Some(w) = &self.walk {
                        w.set_expected(expected);
                    }
                }
            }
            Message::Open(id) => self.open(id),
            Message::Up => {
                if let [.., (parent, _), _] = self.browse.crumbs[..] {
                    self.open(parent);
                }
            }
            Message::ScanParent => {
                if let Some(parent) = self.parent_to_scan() {
                    return self.scan(&parent);
                }
            }
            Message::Press(id) => match self.kind(id) {
                Some(k) if sunburst::opens(k) && self.page == Page::Map => self.open(id),
                Some(k) if sunburst::opens(k) => {
                    self.page = Page::Map;
                    self.open(id);
                }
                Some(_) => self.select(id),
                None => {}
            },
            Message::Hover(id) => self.hovered = id,
            Message::Saved => {}
            Message::SetChart(kind) => {
                if kind != self.chart_kind {
                    self.chart_kind = kind;
                    self.hovered = None;
                    self.cache.clear();
                    return self.save_prefs();
                }
            }
            Message::Select(id) => self.select(id),
            Message::Mode(mode) => {
                self.browse.mode = mode;
                self.refresh();
                return self.build_lists();
            }
            Message::Page(page) => {
                self.page = page;
                self.filter = None;
                self.hovered = None;
                if self.core.is_condensed() {
                    self.core.nav_bar_set_toggled(false);
                }
            }
            Message::Grew(scan_id, grew) => {
                if scan_id == self.scan_id {
                    if grew.error.is_some() {
                        eprintln!("{} the scan history could not be used", clock());
                    }
                    self.grew = Some(grew);
                }
                return self.catch_up();
            }
            Message::Lists(generation, built, lists) => {
                if generation == self.lists_gen {
                    let newer = [
                        !self.filters.is_current(Page::Largest, built[0]),
                        !self.filters.is_current(Page::Old, built[1]),
                    ];
                    let (merged, redo) = lists::merge(self.lists.take(), lists, newer);
                    self.lists = Some(merged);
                    let mut tasks: Vec<_> = redo
                        .into_iter()
                        .map(|p| {
                            let generation = self.filters.next(p);
                            self.list_page(p, generation)
                        })
                        .collect();
                    tasks.push(self.catch_up());
                    return Task::batch(tasks);
                }
                return self.catch_up();
            }
            Message::Search(query) => {
                self.query = query;
                self.search_gen += 1;
                if self.query.trim().is_empty() {
                    self.found.clear();
                    if self.page == Page::Search {
                        self.page = Page::Map;
                    }
                    return Task::none();
                }
                self.page = Page::Search;
                return self.run_search();
            }
            Message::Found(generation, rows) => {
                if generation == self.search_gen {
                    self.found = rows;
                }
                return self.catch_up();
            }
            Message::Group(i) => self.group = i,
            Message::Filter(Filter::Kind(k)) => {
                let f = Filter::Kind(k);
                self.filter = if self.filter == Some(f) {
                    None
                } else {
                    Some(f)
                }
            }
            Message::Filter(bar) => return self.edit_filter(FilterEdit::Bar(bar)),
            Message::EditFilter(edit) => return self.edit_filter(edit),
            Message::Listed(page, generation, rows) => {
                if self.filters.is_current(page, generation) {
                    if let Some(lists) = &mut self.lists {
                        match page {
                            Page::Largest => lists.largest = rows,
                            Page::Old => lists.old = rows,
                            _ => {}
                        }
                    }
                }
            }
            Message::ClearFilter => self.filter = None,
            Message::MarkAll(ids) => {
                for id in ids {
                    self.mark(id);
                }
            }
            Message::UnmarkAll(ids) => {
                for id in ids {
                    self.unmark(id);
                }
            }
            Message::Mark(id) => self.mark(id),
            Message::Unmark(id) => self.unmark(id),
            Message::ClearMarks => self.marks.clear(),
            Message::Review => self.open_review(),
            Message::ReviewToggle(i) => {
                if let Some(r) = &mut self.review {
                    r.toggle(i);
                }
            }
            Message::ReviewGo(how) => {
                if let Some(r) = &mut self.review {
                    r.go(how);
                }
                return self.remove_next();
            }
            Message::ReviewConfirm => {
                if let Some(r) = &mut self.review {
                    r.confirm();
                }
                return self.remove_next();
            }
            Message::ReviewBack => {
                if let Some(r) = &mut self.review {
                    r.back();
                }
            }
            Message::ReviewStop => {
                if let Some(r) = &mut self.review {
                    r.stopping = true;
                }
            }
            Message::ReviewClose => {
                if self.review.as_ref().is_some_and(|r| {
                    !matches!(r.stage, Stage::Removing { .. } | Stage::AdminRemoving)
                }) {
                    return self.close_review();
                }
            }
            Message::ReviewAdmin => {
                if let Some(r) = &mut self.review {
                    r.ask_admin();
                }
            }
            Message::ReviewAdminBack => {
                if let Some(r) = &mut self.review {
                    r.admin_back();
                }
            }
            Message::ReviewAdminGo => {
                let Some(r) = &mut self.review else {
                    return Task::none();
                };
                let targets = r.start_admin();
                if targets.is_empty() {
                    return Task::none();
                }
                let guard = self.removal_guard();
                eprintln!(
                    "{} deleting {} items as administrator",
                    clock(),
                    targets.len()
                );
                let unfinished = Unfinished::start();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let _unfinished = unfinished;
                            crate::dupes::remove_guarded(targets, &guard, crate::admin::remove)
                        })
                        .await
                        .unwrap_or_else(|e| (Vec::new(), Some(e.to_string())))
                    },
                    |r| cosmic::Action::App(Message::AdminRemoved(r)),
                );
            }
            Message::AdminRemoved(result) => {
                if result.1.is_some() {
                    eprintln!("{} the administrator removal failed", clock());
                }
                let Some(r) = &mut self.review else {
                    return Task::none();
                };
                let before = r.removed.len();
                r.admin_finished(result);
                let gone: Vec<NodeId> = r.removed.iter().skip(before).copied().collect();
                for id in gone {
                    self.queue_removed(id);
                }
                self.apply_removals();
                return self.remove_next();
            }
            Message::ScanAsAdmin => {
                let Some(root) = self.root_path().filter(|_| !self.admin_scan) else {
                    return Task::none();
                };
                self.admin_scan = true;
                self.admin_bar = ScanBar::default();
                let progress: Arc<crate::admin::ScanProgress> = Arc::default();
                self.admin_progress = progress.clone();
                let history = recents::state_dir().join("history");
                let scan_id = self.scan_id;
                eprintln!("{} administrator scan started", clock());
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            *progress.expected.lock().unwrap_or_else(|e| e.into_inner()) =
                                scanner::expected_for(
                                    &root,
                                    false,
                                    true,
                                    &history,
                                    scanner::SizeMode::Allocated,
                                );
                            crate::admin::scan(&root, &progress)
                                .map(|(tree, took)| (Arc::new(Walk::finished(tree, took)), root))
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                    },
                    move |r| cosmic::Action::App(Message::AdminScanned(scan_id, r)),
                );
            }
            Message::AdminScanned(scan_id, result) => {
                self.admin_scan = false;
                // A scan started since then replaces this one.
                if scan_id != self.scan_id {
                    return Task::none();
                }
                match result {
                    Ok((walk, root)) => {
                        eprintln!("{} administrator scan done", clock());
                        // Removal works on ids of the tree on screen, so the
                        // new tree waits for the review to close.
                        if self.review.is_some() {
                            self.pending_admin = Some((walk, root));
                        } else {
                            return self.show_admin_walk(walk, &root);
                        }
                    }
                    Err(e) => self.note = Some(e),
                }
            }
            Message::Removed(path, result) => {
                if let Err(e) = &result {
                    let why = if e.denied {
                        "permission denied"
                    } else {
                        "other error"
                    };
                    eprintln!("{} 1 item not removed: {why}", clock());
                }
                let ok = result.is_ok();
                if let Some(r) = &mut self.review {
                    r.finished(&path, result);
                    let id = r.items.iter().find(|i| i.target.path == path).map(|i| i.id);
                    if let (true, Some(id)) = (ok, id) {
                        self.queue_removed(id);
                        self.apply_removals();
                    }
                }
                return self.remove_next();
            }
            Message::Thumb(request, path, handle) => {
                let current = request == self.thumb_gen.load(Ordering::SeqCst);
                if current && self.thumb_want.as_ref() == Some(&path) {
                    self.thumb = handle.map(|h| (path, h));
                }
            }
            Message::Preview => {
                let target = self.browse.selected.as_ref();
                if let Some(d) = target.filter(|d| d.kind == NodeKind::File) {
                    return Task::perform(preview::show(d.path.clone()), |r| {
                        cosmic::Action::App(Message::Note(r.err()))
                    });
                }
            }
            Message::Reveal(path) => {
                return Task::perform(
                    async move { actions::reveal_in_file_manager(&path).await },
                    |()| cosmic::Action::App(Message::Note(None)),
                );
            }
            Message::OpenFile(path) => {
                self.note = actions::open_with_default(&path)
                    .err()
                    .map(|e| e.to_string());
            }
            Message::Terminal(path) => {
                self.note = match actions::terminal_command(&path) {
                    Some(mut c) => c
                        .spawn()
                        .err()
                        .map(|e| format!("The terminal didn't start: {e}")),
                    None => Some("No terminal app was found".into()),
                };
            }
            Message::CopyPath(path) => {
                return cosmic::iced::clipboard::write(path.to_string_lossy().into_owned());
            }
            Message::DupesMin(size) => self.dupes.min_size = size,
            Message::DupesFind => return self.find_dupes(),
            Message::DupesStop => self.dupes.stop(&mut self.marks),
            Message::DupesTick => return self.dupes_tick(),
            Message::DupesCandidates(generation, files) => {
                if generation == self.dupes.generation {
                    let search = Arc::new(scanner::Dupes::start(files));
                    self.dupes.phase = Phase::Running(search);
                }
            }
            Message::DupesReady(generation, ready) => {
                if generation == self.dupes.generation {
                    self.dupes.finish(&ready);
                    self.premark(ready.targets);
                }
            }
            Message::CopyText(text) => return cosmic::iced::clipboard::write(text),
            // Nothing behind the dialog answers a key.
            Message::Key(k) if self.review.is_none() => return self.shortcut(k),
            Message::Key(_) => {}
            Message::Enter => return self.enter(),
            Message::FocusDialog => {
                return cosmic::widget::button::focus(view::DIALOG_MAIN.clone());
            }
            Message::CloseToast(id) => self.toasts.remove(id),
            Message::Undo(number, toast) => {
                self.toasts.remove(toast);
                return self.undo(number);
            }
            Message::Restored(scan_id, results) => return self.restored(scan_id, results),
            Message::Note(note) => self.note = note,
            Message::Menu => self.menu_open = !self.menu_open,
            Message::Drawer(drawer) => self.toggle_drawer(drawer),
            Message::OpenLink(url) => {
                self.note = actions::open_with_default(Path::new(&url))
                    .err()
                    .map(|e| format!("The link didn't open: {e}"));
            }
        }
        Task::none()
    }

    fn toggle_drawer(&mut self, drawer: Drawer) {
        self.menu_open = false;
        let show = !(self.core.window.show_context && self.drawer == drawer);
        self.drawer = drawer;
        self.core.window.show_context = show;
    }

    fn shortcut(&mut self, k: Shortcut) -> Task<Message> {
        let selected = self.browse.selected.as_ref().map(|d| d.id);
        match k {
            // These move through the Overview, which the other pages hide.
            Shortcut::Next | Shortcut::Previous | Shortcut::Up if self.page != Page::Map => {}
            Shortcut::Next | Shortcut::Previous => {
                let step = if k == Shortcut::Next { 1 } else { -1 };
                if let Some(id) = self.browse.neighbor(step) {
                    self.select(id);
                }
            }
            Shortcut::Open => {
                if let Some(id) = selected {
                    return self.handle(Message::Press(id));
                }
            }
            Shortcut::Up => return self.handle(Message::Up),
            Shortcut::Preview => return self.handle(Message::Preview),
            Shortcut::Shortcuts => self.toggle_drawer(Drawer::Shortcuts),
            Shortcut::Escape => return self.on_escape(),
            Shortcut::Mark => {
                if let Some(id) = selected.filter(|&id| id != ROOT) {
                    if self.marks.has(id) {
                        self.unmark(id);
                    } else {
                        self.mark(id);
                    }
                }
            }
        }
        Task::none()
    }
}

/// The home folder: HOME, else the password database. Empty when neither
/// knows, and removal then refuses everything.
fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        // SAFETY: getuid cannot fail.
        .or_else(|| scanner::remove::home_of(unsafe { libc::getuid() }))
        .unwrap_or_default()
}

/// The item at `path` as a removal target, refused when it is no longer the
/// kind and (for a file) the modification time the scan saw.
pub fn current_target(path: &Path, kind: NodeKind, mtime: u64) -> std::io::Result<Target> {
    let t = Target::of(path)?;
    // A folder's time moves whenever its contents do, as a cache's does all
    // day, so only a file's time has to match.
    let same_time = t.kind != NodeKind::File || mtime_of(path) == Some(mtime);
    if t.kind == kind && same_time {
        Ok(t)
    } else {
        Err(std::io::Error::other(
            "it changed since the scan; scan again",
        ))
    }
}

/// Modification time in seconds, as the tree stores it.
pub(crate) fn mtime_of(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::symlink_metadata(path).ok()?;
    u64::try_from(md.mtime().clamp(0, i64::from(u32::MAX))).ok()
}

/// Local time for log lines.
pub fn clock() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("[{}.{:03}]", now.as_secs(), now.subsec_millis())
}

async fn pick_folder() -> Option<PathBuf> {
    use cosmic::dialog::file_chooser::open::Dialog;
    let picked = Dialog::new()
        .title("Choose a folder to scan")
        .open_folder()
        .await
        .ok()?;
    picked.url().to_file_path().ok()
}

fn shortcut_for(event: event::Event, status: event::Status, _: window::Id) -> Option<Message> {
    let event::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    if status == event::Status::Captured {
        return None;
    }
    let shortcut = keys::shortcut(&key, modifiers)?;
    let enter = key == keyboard::Key::Named(keyboard::key::Named::Enter);
    Some(match shortcut {
        Shortcut::Open if enter => Message::Enter,
        other => Message::Key(other),
    })
}

impl Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = crate::APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, flags: Flags) -> (Self, Task<Message>) {
        let saved = prefs::load();
        let mut app = App {
            core,
            about: view::about_info(),
            menu_open: false,
            nav: nav_bar::Model::default(),
            wide: None,
            drawer: Drawer::default(),
            home: home(),
            recents: recents::load(),
            scan_root: None,
            walk: None,
            disks: Vec::new(),
            scan_disk: None,
            targets: HashMap::new(),
            review: None,
            admin_scan: false,
            as_admin: false,
            page: Page::Map,
            lists: None,
            grew: None,
            dupes: dupes::State::default(),
            scan_id: 0,
            group: 0,
            filter: None,
            filters: PageFilters::restored(&saved.filters),
            query: String::new(),
            found: Vec::new(),
            lists_gen: 0,
            search_gen: 0,
            pending_admin: None,
            pending_removals: Vec::new(),
            pending_restores: Vec::new(),
            toasts: Toasts::new(Message::CloseToast),
            undo: Vec::new(),
            undo_count: 0,
            lists_stale: false,
            closing: false,
            disks_gen: 0,
            thumb_want: None,
            thumb_gen: Arc::default(),
            thumb: None,
            progress: None,
            bar: ScanBar::default(),
            admin_bar: ScanBar::default(),
            admin_progress: Arc::default(),
            browse: Browse::default(),
            marks: Marks::default(),
            guard: None,
            hovered: None,
            cache: Cache::new(),
            note: None,
            zoom: None,
            chart_kind: saved.chart,
            last_refresh: Instant::now(),
            timing: std::env::var_os("DEEPSPACE_TIMING").map(|_| Timing {
                worst: Duration::ZERO,
                since: Instant::now(),
            }),
        };
        let task = match flags.path {
            Some(path) => app.scan(&path),
            None => app.load_disks(),
        };
        (app, task)
    }

    fn nav_model(&self) -> Option<&nav_bar::Model> {
        self.walk.as_ref().map(|_| &self.nav)
    }

    fn nav_bar(&self) -> Option<Element<'_, cosmic::Action<Message>>> {
        let show = self.walk.is_some() && self.core.nav_bar_active();
        show.then(|| view::sidebar(self).map(cosmic::Action::App))
    }

    /// The page list starts open in a wide window and closed in a narrow one.
    fn on_window_resize(&mut self, id: window::Id, width: f32, _height: f32) {
        if self.core.main_window_id() != Some(id) {
            return;
        }
        let wide = width >= view::WITH_SIDEBAR;
        if self.wide != Some(wide) {
            self.wide = Some(wide);
            self.core.nav_bar_set_toggled(wide);
        }
    }

    fn header_start(&self) -> Vec<Element<'_, Message>> {
        view::header_start(self)
    }

    fn header_center(&self) -> Vec<Element<'_, Message>> {
        view::header_center(self)
    }

    fn header_end(&self) -> Vec<Element<'_, Message>> {
        view::header_end(self)
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        self.review.as_ref().map(|r| view::review(self, r))
    }

    fn context_drawer(&self) -> Option<ContextDrawer<'_, Message>> {
        let show = self.core.window.show_context;
        show.then(|| view::drawer(self))
    }

    fn on_escape(&mut self) -> Task<Message> {
        if self.review.is_some() {
            return self.stepping(Self::escape_review);
        }
        if self.menu_open {
            self.menu_open = false;
            return Task::none();
        }
        if self.core.window.show_context {
            self.core.window.show_context = false;
            return Task::none();
        }
        if self.core.is_condensed() && self.core.nav_bar_active() {
            self.core.nav_bar_set_toggled(false);
            return Task::none();
        }
        if !self.query.is_empty() {
            return self.handle(Message::Search(String::new()));
        }
        self.browse.selected = None;
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![event::listen_with(shortcut_for)];
        if self.zoom.is_some() {
            subs.push(time::every(FRAME).map(|_| Message::Tick));
        } else if self.scanning() || self.admin_scan {
            subs.push(time::every(SCAN_REFRESH).map(|_| Message::Tick));
        }
        if self.dupes.running().is_some() {
            subs.push(time::every(SCAN_REFRESH).map(|_| Message::DupesTick));
        }
        Subscription::batch(subs)
    }

    fn on_app_exit(&mut self) -> Option<Message> {
        Some(Message::Close)
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        (self.core.main_window_id() == Some(id)).then_some(Message::Closed)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let start = Instant::now();
        let task = self.stepping(|app| app.handle(message));
        // Every piece of unfinished work answers with a message, so a waiting close is seen here.
        if self.closing && crate::leave::idle() {
            crate::leave::leave();
        }
        if let Some(walk) = self
            .walk
            .as_ref()
            .filter(|_| self.dupes.needs_refresh(&self.marks))
        {
            self.dupes.refresh(&walk.tree(), &self.marks);
        }
        let task = Task::batch([task, self.sync_thumb()]);
        if let Some(t) = &mut self.timing {
            t.worst = t.worst.max(start.elapsed());
            if t.since.elapsed() > Duration::from_millis(500) {
                eprintln!("{} slowest update {:.2?}", clock(), t.worst);
                *t = Timing {
                    worst: Duration::ZERO,
                    since: Instant::now(),
                };
            }
        }
        task
    }

    fn view(&self) -> Element<'_, Message> {
        toaster::toaster(&self.toasts, view::page(self))
    }
}

fn parent_to_scan(scanning: bool, depth: usize, root: Option<&Path>) -> Option<PathBuf> {
    if scanning || depth > 1 {
        return None;
    }
    Some(root?.parent()?.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::parent_to_scan;
    use std::path::{Path, PathBuf};

    #[test]
    fn only_the_top_of_a_finished_scan_offers_its_parent() {
        let root = Some(Path::new("/home/alex/Videos"));
        assert_eq!(
            parent_to_scan(false, 1, root),
            Some(PathBuf::from("/home/alex"))
        );
        assert_eq!(parent_to_scan(true, 1, root), None, "still scanning");
        assert_eq!(parent_to_scan(false, 2, root), None, "inside the scan");
        assert_eq!(parent_to_scan(false, 1, Some(Path::new("/"))), None);
        assert_eq!(parent_to_scan(false, 1, None), None);
    }
}
