//! Parallel directory walk that fills a shared [`Tree`].
//!
//! Workers take directories from one stack. They read and `stat` without
//! holding a lock, then add the whole listing to the tree in one step, so a
//! reader always sees a consistent tree whose totals only grow.

use crate::estimate::Expected;
use crate::event::NodeKind;
use crate::fs_filter::{is_pseudo_fs, MountTable};
use crate::tree::{Entry, Listing, NodeId, Tree, ROOT};
use std::collections::HashSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// More threads than this gain nothing on NVMe and slow down spinning disks.
const MAX_THREADS: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
pub struct WalkOptions {
    /// Continue into other mounted filesystems. Kernel filesystems such as
    /// `/proc` are skipped either way.
    pub cross_mounts: bool,
}

/// Counters a UI can read without touching the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkProgress {
    pub entries: u64,
    pub bytes: u64,
    pub elapsed: Duration,
    pub done: bool,
    /// The walk was stopped, so the tree may be missing folders.
    pub canceled: bool,
    /// What the walk is expected to reach, when that is known.
    pub expected: Option<Expected>,
}

impl std::fmt::Debug for Walk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Walk")
            .field("progress", &self.progress())
            .finish_non_exhaustive()
    }
}

/// A running or finished walk. Dropping it stops the workers.
pub struct Walk {
    shared: Arc<Shared>,
    coordinator: Option<JoinHandle<()>>,
}

struct Shared {
    tree: RwLock<Tree>,
    queue: Mutex<Queue>,
    wake: Condvar,
    links: Mutex<HashSet<(u64, u64)>>,
    mounts: MountTable,
    options: WalkOptions,
    cancel: AtomicBool,
    entries: AtomicU64,
    bytes: AtomicU64,
    started: Instant,
    expected: Mutex<Option<Expected>>,
    /// Walk time in nanoseconds, 0 while running.
    finished: AtomicU64,
}

struct Queue {
    dirs: Vec<(PathBuf, NodeId)>,
    /// Directories being read now; more may still be pushed while this is
    /// not 0.
    active: usize,
}

/// A worker that panicked leaves the data usable, so a poisoned lock is
/// opened like any other.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Walk {
    /// Checks the root and starts the workers. A relative root is made
    /// absolute. A symlink is scanned as a link, not followed.
    pub fn start(root: &Path, options: WalkOptions) -> io::Result<Walk> {
        let root: PathBuf = std::path::absolute(root)?.components().collect();
        // Mount points are listed by their real paths, so the folders above
        // the root are resolved; the root itself stays as named, so a
        // symlink is scanned as a link.
        let root = match (root.parent(), root.file_name()) {
            (Some(parent), Some(name)) => parent.canonicalize()?.join(name),
            _ => root.canonicalize()?,
        };
        let md = std::fs::symlink_metadata(&root)?;
        let mounts = MountTable::from_proc()?;
        if md.is_dir() {
            if let Some(fs) = mounts.fstype_at(&root).filter(|fs| is_pseudo_fs(fs)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "{} is a kernel filesystem ({fs}), not disk space",
                        root.display()
                    ),
                ));
            }
        }
        let entry = entry_of(&md);
        let dirs = if md.is_dir() {
            vec![(root.clone(), ROOT)]
        } else {
            Vec::new()
        };
        let shared = Arc::new(Shared {
            tree: RwLock::new(Tree::new(root, entry)),
            queue: Mutex::new(Queue { dirs, active: 0 }),
            wake: Condvar::new(),
            links: Mutex::default(),
            mounts,
            options,
            cancel: AtomicBool::new(false),
            entries: AtomicU64::new(0),
            bytes: AtomicU64::new(entry.allocated),
            started: Instant::now(),
            expected: Mutex::new(None),
            finished: AtomicU64::new(0),
        });
        let s = Arc::clone(&shared);
        let coordinator = std::thread::Builder::new()
            .name("scan".into())
            .spawn(move || {
                let n = std::thread::available_parallelism()
                    .map_or(4, |n| n.get())
                    .min(MAX_THREADS);
                std::thread::scope(|scope| {
                    for _ in 0..n {
                        scope.spawn(|| s.work());
                    }
                });
                let ns = u64::try_from(s.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
                s.finished.store(ns.max(1), Relaxed);
            })?;
        Ok(Walk {
            shared,
            coordinator: Some(coordinator),
        })
    }

    /// The tree as far as it has been read. Hold it briefly: workers wait.
    /// A finished walk holding a tree made elsewhere, such as by a scan run
    /// with more rights in another process.
    pub fn finished(tree: Tree, elapsed: Duration) -> Walk {
        let entries = tree.len().saturating_sub(1) as u64;
        let bytes = tree.size(ROOT, crate::SizeMode::Allocated);
        let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX).max(1);
        Walk {
            shared: Arc::new(Shared {
                tree: RwLock::new(tree),
                queue: Mutex::new(Queue {
                    dirs: Vec::new(),
                    active: 0,
                }),
                wake: Condvar::new(),
                links: Mutex::default(),
                mounts: MountTable::from_mountinfo(""),
                options: WalkOptions::default(),
                cancel: AtomicBool::new(false),
                entries: AtomicU64::new(entries),
                bytes: AtomicU64::new(bytes),
                started: Instant::now(),
                expected: Mutex::new(None),
                finished: AtomicU64::new(ns),
            }),
            coordinator: None,
        }
    }

    /// The tree for reading. Readers never wait on one another, only on a
    /// worker or a removal changing it.
    pub fn tree(&self) -> RwLockReadGuard<'_, Tree> {
        self.shared
            .tree
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The tree for changing, or `None` while someone is reading it.
    pub fn try_tree_mut(&self) -> Option<RwLockWriteGuard<'_, Tree>> {
        match self.shared.tree.try_write() {
            Ok(t) => Some(t),
            Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// The tree for changing, such as after a removal.
    pub fn tree_mut(&self) -> RwLockWriteGuard<'_, Tree> {
        self.shared
            .tree
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn progress(&self) -> WalkProgress {
        let s = &self.shared;
        let ns = s.finished.load(Relaxed);
        WalkProgress {
            entries: s.entries.load(Relaxed),
            bytes: s.bytes.load(Relaxed),
            elapsed: if ns == 0 {
                s.started.elapsed()
            } else {
                Duration::from_nanos(ns)
            },
            done: ns != 0,
            canceled: s.cancel.load(Relaxed),
            expected: *lock(&s.expected),
        }
    }

    /// Tells the walk what it should reach, once that is worked out.
    pub fn set_expected(&self, expected: Option<Expected>) {
        *lock(&self.shared.expected) = expected;
    }

    /// Stops a running walk. A finished walk stays complete.
    pub fn cancel(&self) {
        if self.shared.finished.load(Relaxed) != 0 {
            return;
        }
        self.shared.cancel.store(true, Relaxed);
        // Taken so that a worker between its check and its wait cannot miss
        // the wake-up.
        let _queue = lock(&self.shared.queue);
        self.shared.wake.notify_all();
    }

    /// Blocks until every worker has ended.
    pub fn wait(&mut self) {
        if let Some(h) = self.coordinator.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Walk {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Shared {
    fn work(&self) {
        let mut listing = Listing::default();
        let mut subdirs: Vec<(PathBuf, u32)> = Vec::new();
        while let Some((dir, id)) = self.next() {
            listing.clear();
            subdirs.clear();
            let error = self.read_dir(&dir, &mut listing, &mut subdirs);
            self.store(id, &listing, &mut subdirs, error);
        }
    }

    fn next(&self) -> Option<(PathBuf, NodeId)> {
        let mut q = lock(&self.queue);
        loop {
            if self.cancel.load(Relaxed) {
                return None;
            }
            if let Some(d) = q.dirs.pop() {
                q.active += 1;
                return Some(d);
            }
            if q.active == 0 {
                return None;
            }
            q = self.wake.wait(q).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Reads one directory. `subdirs` gets each folder to descend into, with
    /// its position in the listing. Returns the first error, if any.
    fn read_dir(
        &self,
        dir: &Path,
        listing: &mut Listing,
        subdirs: &mut Vec<(PathBuf, u32)>,
    ) -> Option<String> {
        let reader = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(e) => return Some(e.to_string()),
        };
        let has_mounts = self.mounts.has_mount_in(dir);
        let mut first_error = None;
        for item in reader {
            if self.cancel.load(Relaxed) {
                break;
            }
            let read = item.and_then(|i| i.metadata().map(|md| (i, md)));
            let (item, md) = match read {
                Ok(v) => v,
                // Deleted between listing and reading: not an error to show.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    first_error.get_or_insert_with(|| e.to_string());
                    continue;
                }
            };
            let is_dir = md.is_dir();
            if is_dir && has_mounts && !self.may_enter(&item.path()) {
                continue;
            }
            let mut entry = entry_of(&md);
            if !is_dir && md.nlink() > 1 && !lock(&self.links).insert((md.dev(), md.ino())) {
                entry.allocated = 0;
                entry.apparent = 0;
            }
            if listing.push(&item.file_name(), entry) && is_dir {
                subdirs.push((item.path(), listing.entries.len() as u32 - 1));
            }
        }
        first_error
    }

    fn may_enter(&self, dir: &Path) -> bool {
        !self.mounts.is_mountpoint(dir)
            || (self.options.cross_mounts && !self.mounts.fstype_at(dir).is_some_and(is_pseudo_fs))
    }

    fn store(
        &self,
        id: NodeId,
        listing: &Listing,
        subdirs: &mut Vec<(PathBuf, u32)>,
        error: Option<String>,
    ) {
        let first = {
            let mut tree = self.tree.write().unwrap_or_else(PoisonError::into_inner);
            // A folder removed while the scan runs takes nothing more in.
            if !tree.is_live(id) {
                None
            } else {
                if let Some(e) = error {
                    tree.add_error(id, e);
                }
                let first = tree.add_listing(id, listing);
                if first.is_none() {
                    tree.add_error(id, "too many files to hold in one scan".into());
                }
                first
            }
        };
        if first.is_some() {
            self.entries
                .fetch_add(listing.entries.len() as u64, Relaxed);
            self.bytes
                .fetch_add(listing.entries.iter().map(|e| e.allocated).sum(), Relaxed);
        }
        let mut q = lock(&self.queue);
        q.active -= 1;
        let added = if let Some(first) = first {
            q.dirs
                .extend(subdirs.drain(..).map(|(p, i)| (p, first + i)));
            q.dirs.len()
        } else {
            0
        };
        let idle = q.active == 0;
        drop(q);
        if idle && added == 0 {
            self.wake.notify_all();
        } else {
            for _ in 0..added.min(MAX_THREADS) {
                self.wake.notify_one();
            }
        }
    }
}

fn entry_of(md: &std::fs::Metadata) -> Entry {
    let ft = md.file_type();
    Entry {
        allocated: md.blocks() * 512,
        apparent: md.len(),
        mtime: md.mtime().clamp(0, i64::from(u32::MAX)) as u32,
        kind: if ft.is_dir() {
            NodeKind::Dir
        } else if ft.is_symlink() {
            NodeKind::Symlink
        } else {
            NodeKind::File
        },
        name_len: 0,
    }
}
