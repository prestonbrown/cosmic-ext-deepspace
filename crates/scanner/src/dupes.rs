//! Byte-exact duplicate files.
//!
//! Files are grouped by size, extra hard links to one inode are set aside,
//! and the rest are narrowed down by a hash of their first and last 64 KiB,
//! then by a hash of their whole content. Files that still match are compared
//! byte by byte, so a hash collision can never pass for a duplicate.
//!
//! The search reads files only, never follows a symlink, and skips files that
//! vanish, change size or cannot be read.

use crate::event::NodeKind;
use crate::tree::{NodeId, Tree, ROOT};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

/// Smallest file the finder offers by default.
pub const DEFAULT_MIN_SIZE: u64 = 1024 * 1024;
/// How much of each end of a file the first hash reads.
const EDGE: u64 = 64 * 1024;
const BUF: usize = 256 * 1024;
const MAX_THREADS: usize = 8;

/// A file the search may look at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub id: NodeId,
    pub path: PathBuf,
    /// Apparent size, bytes.
    pub size: u64,
    pub mtime: u64,
}

/// One copy of a duplicated file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileCopy {
    pub id: NodeId,
    pub path: PathBuf,
    pub mtime: u64,
}

/// Files with identical content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub size: u64,
    /// Oldest first, then by path.
    pub copies: Vec<FileCopy>,
    /// `size × (copies − 1)`.
    pub wasted: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// Most wasted space first.
    pub groups: Vec<Group>,
    /// Files that vanished, changed or could not be read.
    pub skipped: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Bytes read so far.
    pub read: u64,
    /// Bytes to read: grows as each stage learns what is left to check.
    pub total: u64,
    pub skipped: u64,
    pub done: bool,
    pub canceled: bool,
}

/// Live files of at least `min_size` (apparent) that share their size with
/// another one: the only files that can have a duplicate.
pub fn candidates(tree: &Tree, min_size: u64) -> Vec<Candidate> {
    let min_size = min_size.max(1);
    let mut by_size: HashMap<u64, Vec<NodeId>> = HashMap::new();
    let mut dirs = vec![ROOT];
    while let Some(dir) = dirs.pop() {
        for id in tree.children(dir) {
            match tree.kind(id) {
                NodeKind::Dir => dirs.push(id),
                NodeKind::File => {
                    let size = tree.size(id, crate::SizeMode::Apparent);
                    if size >= min_size {
                        by_size.entry(size).or_default().push(id);
                    }
                }
                NodeKind::Symlink => {}
            }
        }
    }
    let mut out: Vec<Candidate> = by_size
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .flat_map(|(size, ids)| {
            ids.into_iter().map(move |id| Candidate {
                id,
                path: tree.path(id),
                size,
                mtime: tree.mtime(id),
            })
        })
        .collect();
    out.sort_by_key(|c| c.id);
    out
}

/// A running or finished search. Dropping it stops the workers.
pub struct Dupes {
    shared: Arc<Shared>,
    _thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    read: AtomicU64,
    total: AtomicU64,
    skipped: AtomicU64,
    cancel: AtomicBool,
    done: AtomicBool,
    found: Mutex<Option<Found>>,
}

impl Dupes {
    pub fn start(files: Vec<Candidate>) -> Dupes {
        Dupes::start_with_edge(files, EDGE)
    }

    fn start_with_edge(files: Vec<Candidate>, edge: u64) -> Dupes {
        let shared = Arc::new(Shared::default());
        let s = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("dupes".into())
            .spawn(move || {
                let found = s.run(files, edge);
                if !s.cancel.load(Relaxed) {
                    *s.found.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
                }
                s.done.store(true, Relaxed);
            })
            .ok();
        if thread.is_none() {
            shared.done.store(true, Relaxed);
        }
        Dupes {
            shared,
            _thread: thread,
        }
    }

    pub fn progress(&self) -> Progress {
        let s = &self.shared;
        Progress {
            read: s.read.load(Relaxed),
            total: s.total.load(Relaxed),
            skipped: s.skipped.load(Relaxed),
            done: s.done.load(Relaxed),
            canceled: s.cancel.load(Relaxed),
        }
    }

    pub fn cancel(&self) {
        self.shared.cancel.store(true, Relaxed);
    }

    /// The groups, once the search has finished without being stopped.
    /// Taken once.
    pub fn take_found(&self) -> Option<Found> {
        self.shared
            .found
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Drop for Dupes {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Which of two compared files an error came from.
#[derive(Debug)]
enum Side {
    Representative,
    Candidate,
}

/// A file being checked.
#[derive(Clone)]
struct Item {
    c: Candidate,
}

impl Shared {
    fn canceled(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    fn skip(&self) {
        self.skipped.fetch_add(1, Relaxed);
    }

    fn run(&self, files: Vec<Candidate>, edge: u64) -> Found {
        let mut groups = by_size(files);

        // Hard links to one inode are one file; a file that is gone, not a
        // regular file or a different size now is skipped.
        let stats = self.par_map(&flatten(&groups), |item| {
            let md = std::fs::symlink_metadata(&item.c.path).ok()?;
            (md.is_file() && md.len() == item.c.size).then(|| (md.dev(), md.ino()))
        });
        let mut seen: HashSet<(u64, u64)> = HashSet::new();
        let mut at = 0;
        for group in &mut groups {
            let mut kept = Vec::new();
            for item in group.drain(..) {
                let stat = stats[at].flatten();
                at += 1;
                match stat {
                    Some(inode) => {
                        if seen.insert(inode) {
                            kept.push(item);
                        }
                    }
                    None => self.skip(),
                }
            }
            *group = kept;
        }
        groups.retain(|g| g.len() > 1);
        if self.canceled() {
            return Found::default();
        }

        let sizes: Vec<u64> = groups
            .iter()
            .flatten()
            .map(|i| i.c.size.min(2 * edge))
            .collect();
        self.total.fetch_add(sizes.iter().sum(), Relaxed);
        groups = self.narrow(groups, |s, item| s.hash(item, Some(edge)));
        if self.canceled() {
            return Found::default();
        }

        let full: u64 = groups.iter().flatten().map(|i| i.c.size).sum();
        self.total.fetch_add(full, Relaxed);
        groups = self.narrow(groups, |s, item| s.hash(item, None));
        if self.canceled() {
            return Found::default();
        }

        let compare: u64 = groups
            .iter()
            .map(|g| g[0].c.size * 2 * (g.len() as u64 - 1))
            .sum();
        self.total.fetch_add(compare, Relaxed);
        let clustered = self.par_map(&groups, |group| self.cluster(group));
        if self.canceled() {
            return Found::default();
        }

        let mut out: Vec<Group> = clustered
            .into_iter()
            .flatten()
            .flatten()
            .filter(|cluster| cluster.len() > 1)
            .map(|cluster| {
                let size = cluster[0].c.size;
                let mut copies: Vec<FileCopy> = cluster
                    .into_iter()
                    .map(|i| FileCopy {
                        id: i.c.id,
                        path: i.c.path,
                        mtime: i.c.mtime,
                    })
                    .collect();
                copies.sort_by(|a, b| (a.mtime, &a.path).cmp(&(b.mtime, &b.path)));
                Group {
                    size,
                    wasted: size * (copies.len() as u64 - 1),
                    copies,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.wasted
                .cmp(&a.wasted)
                .then(b.size.cmp(&a.size))
                .then_with(|| a.copies[0].path.cmp(&b.copies[0].path))
        });
        Found {
            groups: out,
            skipped: self.skipped.load(Relaxed),
        }
    }

    /// Splits each group by `key`; files whose key cannot be read are skipped.
    fn narrow(
        &self,
        groups: Vec<Vec<Item>>,
        key: impl Fn(&Shared, &Item) -> io::Result<[u8; 32]> + Sync,
    ) -> Vec<Vec<Item>> {
        let keys = self.par_map(&flatten(&groups), |item| key(self, item).ok());
        let mut at = 0;
        let mut out = Vec::new();
        for group in groups {
            let mut split: HashMap<[u8; 32], Vec<Item>> = HashMap::new();
            for item in group {
                match keys[at].flatten() {
                    Some(k) => split.entry(k).or_default().push(item),
                    None if self.canceled() => {}
                    None => self.skip(),
                }
                at += 1;
            }
            out.extend(split.into_values().filter(|g| g.len() > 1));
        }
        out
    }

    /// Hash of the file's first and last `edge` bytes, or of all of it.
    fn hash(&self, item: &Item, edge: Option<u64>) -> io::Result<[u8; 32]> {
        let size = item.c.size;
        let mut f = File::open(&item.c.path)?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; BUF];
        let ranges: Vec<(u64, u64)> = match edge {
            Some(e) if size > 2 * e => vec![(0, e), (size - e, e)],
            _ => vec![(0, size)],
        };
        for (start, len) in ranges {
            f.seek(SeekFrom::Start(start))?;
            let mut left = len;
            while left > 0 {
                let want = usize::try_from(left).unwrap_or(BUF).min(BUF);
                let n = self.read_some(&mut f, &mut buf[..want])?;
                hasher.update(&buf[..n]);
                left -= n as u64;
            }
        }
        Ok(*hasher.finalize().as_bytes())
    }

    /// One read that must return data and that counts toward progress.
    fn read_some(&self, f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
        if self.canceled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = f.read(buf)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.read.fetch_add(n as u64, Relaxed);
        Ok(n)
    }

    /// Splits files that hash alike into sets whose members are byte-for-byte
    /// equal to each other. Unreadable files are skipped, and a set's first
    /// member that stops being readable gives its place to the next one.
    fn cluster(&self, group: &[Item]) -> Vec<Vec<Item>> {
        let mut clusters: Vec<Vec<Item>> = Vec::new();
        'items: for item in group {
            let mut c = 0;
            while c < clusters.len() {
                match self.same_bytes(&clusters[c][0], item) {
                    Ok(true) => {
                        clusters[c].push(item.clone());
                        continue 'items;
                    }
                    Ok(false) => c += 1,
                    Err((Side::Representative, _)) => {
                        if !self.canceled() {
                            self.skip();
                        }
                        clusters[c].remove(0);
                        if clusters[c].is_empty() {
                            clusters.remove(c);
                        }
                    }
                    Err((Side::Candidate, _)) => {
                        if !self.canceled() {
                            self.skip();
                        }
                        continue 'items;
                    }
                }
            }
            clusters.push(vec![item.clone()]);
        }
        clusters
    }

    /// Whether both files hold exactly the bytes their size says, the same
    /// ones. The error says which file failed.
    fn same_bytes(&self, a: &Item, b: &Item) -> Result<bool, (Side, io::Error)> {
        let rep = |e| (Side::Representative, e);
        let cand = |e| (Side::Candidate, e);
        let mut fa = File::open(&a.c.path).map_err(rep)?;
        let mut fb = File::open(&b.c.path).map_err(cand)?;
        let (mut ba, mut bb) = (vec![0u8; BUF], vec![0u8; BUF]);
        let mut left = a.c.size;
        while left > 0 {
            let want = usize::try_from(left).unwrap_or(BUF).min(BUF);
            let n = self.read_some(&mut fa, &mut ba[..want]).map_err(rep)?;
            read_exact_counted(self, &mut fb, &mut bb[..n]).map_err(cand)?;
            if ba[..n] != bb[..n] {
                return Ok(false);
            }
            left -= n as u64;
        }
        // A file that grew since it was listed is not a copy of its prefix.
        let (mut ea, mut eb) = ([0u8; 1], [0u8; 1]);
        let more_a = fa.read(&mut ea).map_err(rep)?;
        let more_b = fb.read(&mut eb).map_err(cand)?;
        Ok(more_a == 0 && more_b == 0)
    }

    /// Runs `f` on every item with several threads; a slot is `None` for an
    /// item not reached because the search was stopped.
    fn par_map<T: Sync, R: Send>(&self, items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<Option<R>> {
        let next = AtomicUsize::new(0);
        let out: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .min(MAX_THREADS)
            .min(items.len().max(1));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= items.len() || self.canceled() {
                        break;
                    }
                    let r = f(&items[i]);
                    out.lock().unwrap_or_else(PoisonError::into_inner)[i] = Some(r);
                });
            }
        });
        out.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}

fn read_exact_counted(s: &Shared, f: &mut File, buf: &mut [u8]) -> io::Result<()> {
    let mut at = 0;
    while at < buf.len() {
        at += s.read_some(f, &mut buf[at..])?;
    }
    Ok(())
}

fn by_size(files: Vec<Candidate>) -> Vec<Vec<Item>> {
    let mut map: HashMap<u64, Vec<Item>> = HashMap::new();
    for c in files {
        map.entry(c.size).or_default().push(Item { c });
    }
    map.into_values().filter(|g| g.len() > 1).collect()
}

fn flatten(groups: &[Vec<Item>]) -> Vec<Item> {
    groups.iter().flatten().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    fn file(dir: &Path, name: &str, data: &[u8]) -> Candidate {
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        cand(&path, data.len() as u64)
    }

    fn cand(path: &Path, size: u64) -> Candidate {
        Candidate {
            id: 0,
            path: path.to_path_buf(),
            size,
            mtime: 0,
        }
    }

    fn numbered(mut files: Vec<Candidate>) -> Vec<Candidate> {
        for (i, c) in files.iter_mut().enumerate() {
            c.id = i as NodeId + 1;
        }
        files
    }

    fn search(files: Vec<Candidate>) -> Found {
        let d = Dupes::start(numbered(files));
        let end = Instant::now() + Duration::from_secs(20);
        while !d.progress().done {
            assert!(Instant::now() < end, "search did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        d.take_found().expect("finished")
    }

    fn names(g: &Group) -> Vec<String> {
        g.copies
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    fn data(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u32).wrapping_mul(31).wrapping_add(u32::from(seed)) as u8)
            .collect()
    }

    #[test]
    fn identical_files_form_one_group_with_the_waste_counted() {
        let dir = tempfile::tempdir().unwrap();
        let d = data(300_000, 1);
        let found = search(vec![
            file(dir.path(), "a", &d),
            file(dir.path(), "b", &d),
            file(dir.path(), "c", &d),
        ]);
        assert_eq!(found.groups.len(), 1);
        let g = &found.groups[0];
        assert_eq!((g.size, g.copies.len(), g.wasted), (300_000, 3, 600_000));
        assert_eq!(found.skipped, 0);
    }

    #[test]
    fn same_size_different_content_is_not_a_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let found = search(vec![
            file(dir.path(), "a", &data(300_000, 1)),
            file(dir.path(), "b", &data(300_000, 2)),
        ]);
        assert!(found.groups.is_empty());
    }

    #[test]
    fn a_difference_only_in_the_middle_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let a = data(500_000, 1);
        let mut b = a.clone();
        b[250_000] ^= 0xff;
        let found = search(vec![
            file(dir.path(), "a", &a),
            file(dir.path(), "b", &b),
            file(dir.path(), "c", &a),
        ]);
        assert_eq!(found.groups.len(), 1);
        let mut n = names(&found.groups[0]);
        n.sort();
        assert_eq!(n, ["a", "c"]);
    }

    #[test]
    fn a_difference_in_the_last_byte_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let a = data(500_000, 1);
        let mut b = a.clone();
        *b.last_mut().unwrap() ^= 1;
        let found = search(vec![file(dir.path(), "a", &a), file(dir.path(), "b", &b)]);
        assert!(found.groups.is_empty());
    }

    #[test]
    fn the_byte_compare_tells_files_apart_and_equal_files_together() {
        let dir = tempfile::tempdir().unwrap();
        let a = data(700_000, 1);
        let mut b = a.clone();
        b[600_000] ^= 1;
        let (fa, fb, fc) = (
            file(dir.path(), "a", &a),
            file(dir.path(), "b", &b),
            file(dir.path(), "c", &a),
        );
        let s = Shared::default();
        let item = |c: Candidate| Item { c };
        assert!(!s.same_bytes(&item(fa.clone()), &item(fb)).unwrap());
        assert!(s.same_bytes(&item(fa), &item(fc)).unwrap());
    }

    #[test]
    fn hard_links_are_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let d = data(300_000, 1);
        let a = file(dir.path(), "a", &d);
        std::fs::hard_link(&a.path, dir.path().join("a-link")).unwrap();
        let link = cand(&dir.path().join("a-link"), 300_000);
        // Only the links: nothing is duplicated.
        assert!(search(vec![a.clone(), link.clone()]).groups.is_empty());
        // With a real copy, the links count once.
        let copy = file(dir.path(), "copy", &d);
        let found = search(vec![a, link, copy]);
        assert_eq!(found.groups.len(), 1);
        assert_eq!(found.groups[0].copies.len(), 2);
        assert_eq!(found.groups[0].wasted, 300_000);
    }

    #[test]
    fn unreadable_and_vanished_files_are_skipped_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let d = data(300_000, 1);
        let a = file(dir.path(), "a", &d);
        let b = file(dir.path(), "b", &d);
        let locked = file(dir.path(), "locked", &d);
        let gone = file(dir.path(), "gone", &d);
        std::fs::set_permissions(&locked.path, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::remove_file(&gone.path).unwrap();
        let readable = File::open(&locked.path).is_ok();
        let found = search(vec![a, b, locked, gone]);
        assert_eq!(found.groups.len(), 1);
        if readable {
            // Running as root: permissions do not stop the read.
            assert_eq!(found.groups[0].copies.len(), 3);
            assert_eq!(found.skipped, 1);
        } else {
            assert_eq!(found.groups[0].copies.len(), 2);
            assert_eq!(found.skipped, 2);
        }
    }

    #[test]
    fn a_symlink_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        // A link's own size is the length of its target path, so the target
        // and a plain copy are made that long: followed, the link would match.
        let target = dir.path().join("target");
        let content = vec![b'x'; target.as_os_str().len()];
        let t = file(dir.path(), "target", &content);
        let copy = file(dir.path(), "copy", &content);
        std::os::unix::fs::symlink(&t.path, dir.path().join("link")).unwrap();
        let link = cand(&dir.path().join("link"), content.len() as u64);
        let found = search(vec![copy.clone(), link]);
        assert!(found.groups.is_empty());
        assert_eq!(found.skipped, 1);
        assert_eq!(search(vec![copy, t]).groups.len(), 1);
    }

    #[test]
    fn files_that_hash_alike_but_differ_are_split_by_the_byte_compare() {
        let dir = tempfile::tempdir().unwrap();
        let a = data(300_000, 1);
        let mut b = a.clone();
        b[10] ^= 1;
        let items: Vec<Item> = [
            file(dir.path(), "a", &a),
            file(dir.path(), "b", &b),
            file(dir.path(), "c", &a),
        ]
        .into_iter()
        .map(|c| Item { c })
        .collect();
        let clusters = Shared::default().cluster(&items);
        let mut sizes: Vec<usize> = clusters.iter().map(Vec::len).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [1, 2]);
    }

    #[test]
    fn a_file_that_changed_size_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let d = data(300_000, 1);
        let a = file(dir.path(), "a", &d);
        let b = file(dir.path(), "b", &d);
        let c = file(dir.path(), "c", &d);
        std::fs::write(&c.path, data(100, 1)).unwrap();
        let found = search(vec![a, b, c]);
        assert_eq!(found.groups[0].copies.len(), 2);
        assert_eq!(found.skipped, 1);
    }

    #[test]
    fn the_oldest_copy_comes_first_and_the_biggest_waste_leads() {
        let dir = tempfile::tempdir().unwrap();
        let small = data(200_000, 1);
        let big = data(400_000, 2);
        let mut files = vec![
            file(dir.path(), "s1", &small),
            file(dir.path(), "s2", &small),
            file(dir.path(), "b1", &big),
            file(dir.path(), "b2", &big),
        ];
        files[2].mtime = 50;
        files[3].mtime = 10;
        files[0].mtime = 7;
        files[1].mtime = 9;
        let found = search(files);
        assert_eq!(names(&found.groups[0]), ["b2", "b1"]);
        assert_eq!(names(&found.groups[1]), ["s1", "s2"]);
    }

    #[test]
    fn stopping_ends_the_search_without_a_result() {
        let dir = tempfile::tempdir().unwrap();
        let d = data(8_000_000, 1);
        let files = numbered(vec![file(dir.path(), "a", &d), file(dir.path(), "b", &d)]);
        let search = Dupes::start(files);
        search.cancel();
        let end = Instant::now() + Duration::from_secs(20);
        while !search.progress().done {
            assert!(Instant::now() < end, "stopped search did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(search.progress().canceled);
        assert!(search.take_found().is_none());
    }

    #[test]
    fn progress_reaches_the_bytes_to_read() {
        let dir = tempfile::tempdir().unwrap();
        let d = data(300_000, 1);
        let files = numbered(vec![file(dir.path(), "a", &d), file(dir.path(), "b", &d)]);
        let search = Dupes::start(files);
        while !search.progress().done {
            std::thread::sleep(Duration::from_millis(5));
        }
        let p = search.progress();
        // partial 2 x 128 KiB, full 2 x 300000, compare 2 x 300000.
        assert_eq!(p.total, 2 * 131_072 + 2 * 300_000 + 2 * 300_000);
        assert_eq!(p.read, p.total);
    }

    #[test]
    fn candidates_are_files_over_the_minimum_that_share_a_size() {
        use crate::tree::{Entry, Listing};
        use std::ffi::OsStr;
        let e = |kind, size| Entry {
            allocated: size,
            apparent: size,
            mtime: 5,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new("/d".into(), e(NodeKind::Dir, 0));
        let mut l = Listing::default();
        for (name, kind, size) in [
            ("a", NodeKind::File, 2_000_000),
            ("b", NodeKind::File, 2_000_000),
            ("tiny1", NodeKind::File, 10),
            ("tiny2", NodeKind::File, 10),
            ("lone", NodeKind::File, 3_000_000),
            ("link1", NodeKind::Symlink, 2_000_000),
        ] {
            l.push(OsStr::new(name), e(kind, size));
        }
        t.add_listing(ROOT, &l).unwrap();
        let got: Vec<String> = candidates(&t, DEFAULT_MIN_SIZE)
            .iter()
            .map(|c| c.path.display().to_string())
            .collect();
        assert_eq!(got, ["/d/a", "/d/b"]);
    }

    #[test]
    fn a_file_that_grew_is_not_a_copy_of_its_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let a = file(dir.path(), "a", b"hello");
        let b = file(dir.path(), "b", b"hello");
        std::fs::write(dir.path().join("b"), b"hello!").unwrap();
        let s = Shared::default();
        assert!(!s
            .same_bytes(&Item { c: a.clone() }, &Item { c: b.clone() })
            .unwrap());
        assert!(!s.same_bytes(&Item { c: b }, &Item { c: a }).unwrap());
    }

    #[test]
    fn an_unreadable_first_copy_does_not_discard_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let d = data(1000, 3);
        let files: Vec<Item> = ["a", "b", "c"]
            .iter()
            .map(|n| Item {
                c: file(dir.path(), n, &d),
            })
            .collect();
        std::fs::set_permissions(dir.path().join("a"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let s = Shared::default();
        let clusters = s.cluster(&files);
        std::fs::set_permissions(dir.path().join("a"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        assert_eq!(clusters.len(), 1);
        let paths: Vec<_> = clusters[0].iter().map(|i| i.c.path.clone()).collect();
        assert_eq!(paths, [dir.path().join("b"), dir.path().join("c")]);
        assert_eq!(
            s.skipped.load(Relaxed),
            1,
            "only the unreadable file is skipped"
        );
    }
}
