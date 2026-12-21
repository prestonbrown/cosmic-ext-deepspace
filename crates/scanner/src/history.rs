//! Folder sizes saved after a scan, and what grew since the last one.
//!
//! A snapshot holds only folder paths and sizes, for folders of 10 MB or
//! more. Files live in one directory chosen by the caller, one file per
//! snapshot, the last 10 per scanned root.

use crate::event::NodeKind;
use crate::size::SizeMode;
use crate::tree::{Tree, ROOT};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Smaller folders are not stored.
pub const MIN_FOLDER_BYTES: u64 = 10 * 1024 * 1024;
/// Snapshots kept per scanned root.
pub const KEEP: usize = 10;
/// A file larger than this is not ours.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAGIC: &str = "deepspace-history";
const VERSION: u32 = 1;
const EXTENSION: &str = "json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub root: PathBuf,
    /// Seconds since 1970 when the scan was made.
    pub time: u64,
    pub mode: SizeMode,
    /// Entries in the whole scan (the root not counted), 0 when unknown.
    pub entries: u64,
    /// Folders of at least [`MIN_FOLDER_BYTES`], the root's own entry as
    /// `""`, other paths relative to the root. A path that is not valid UTF-8
    /// is left out.
    pub folders: Vec<(PathBuf, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub before: u64,
    pub after: u64,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    magic: String,
    version: u32,
    root: String,
    time: u64,
    mode: String,
    /// Absent in files written before the count was kept.
    #[serde(default)]
    entries: u64,
    folders: Vec<(String, u64)>,
}

impl Snapshot {
    /// The big folders of a tree that is still in the scanned state.
    pub fn from_tree(tree: &Tree, mode: SizeMode, time: u64) -> Snapshot {
        let root = tree.root_path().to_path_buf();
        let mut folders = Vec::new();
        let mut dirs = vec![ROOT];
        while let Some(dir) = dirs.pop() {
            let size = tree.size(dir, mode);
            if size < MIN_FOLDER_BYTES {
                // Everything below is smaller still.
                continue;
            }
            if let Ok(rel) = tree.path(dir).strip_prefix(&root) {
                if rel.to_str().is_some() {
                    folders.push((rel.to_path_buf(), size));
                }
            }
            dirs.extend(
                tree.children(dir)
                    .filter(|&c| tree.kind(c) == NodeKind::Dir),
            );
        }
        folders.sort();
        Snapshot {
            root,
            time,
            mode,
            entries: tree.len().saturating_sub(1) as u64,
            folders,
        }
    }

    /// Writes the snapshot into `dir` (made if missing, private to the user)
    /// and drops all but the newest [`KEEP`] of this root. The file appears
    /// whole or not at all.
    pub fn save(&self, dir: &Path) -> io::Result<PathBuf> {
        let stored = self.to_stored()?;
        let bytes = serde_json::to_vec(&stored).map_err(io::Error::other)?;
        make_private_dir(dir)?;
        let name = file_name(&self.root, self.time);
        let final_path = dir.join(&name);
        let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        let written = (|| {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            fs::rename(&tmp, &final_path)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        prune(dir, &self.root);
        Ok(final_path)
    }

    /// Every readable snapshot of `root` in `dir`, newest first. Files that
    /// are not ours, damaged, or not owned by the user are skipped.
    pub fn load_all(dir: &Path, root: &Path) -> Vec<Snapshot> {
        let mut all: Vec<(Snapshot, String)> = read_dir_names(dir)
            .into_iter()
            .filter_map(|name| Some((read_snapshot(&dir.join(&name))?, name)))
            .filter(|(s, _)| s.root == root)
            .collect();
        all.sort_by(|a, b| (b.0.time, &b.1).cmp(&(a.0.time, &a.1)));
        all.into_iter().map(|(s, _)| s).collect()
    }

    pub fn load_latest(dir: &Path, root: &Path) -> Option<Snapshot> {
        Snapshot::load_all(dir, root).into_iter().next()
    }

    fn to_stored(&self) -> io::Result<Stored> {
        let bad = || io::Error::new(io::ErrorKind::InvalidInput, "path is not valid UTF-8");
        Ok(Stored {
            magic: MAGIC.into(),
            version: VERSION,
            root: self.root.to_str().ok_or_else(bad)?.into(),
            time: self.time,
            mode: mode_name(self.mode).into(),
            entries: self.entries,
            folders: self
                .folders
                .iter()
                .map(|(p, s)| Ok((p.to_str().ok_or_else(bad)?.to_string(), *s)))
                .collect::<io::Result<_>>()?,
        })
    }
}

fn mode_name(m: SizeMode) -> &'static str {
    match m {
        SizeMode::Allocated => "allocated",
        SizeMode::Apparent => "apparent",
    }
}

/// FNV-1a over the root's bytes keeps files of different roots apart.
fn file_name(root: &Path, time: u64) -> String {
    use std::os::unix::ffi::OsStrExt;
    let hash = root
        .as_os_str()
        .as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{hash:016x}-{time:020}.{EXTENSION}")
}

fn make_private_dir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// Names of the entries of `dir` that look like snapshot files.
fn read_dir_names(dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.') && n.ends_with(&format!(".{EXTENSION}")))
        .collect()
}

/// A regular file owned by the user, opened without following a link.
fn read_snapshot(path: &Path) -> Option<Snapshot> {
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let md = f.metadata().ok()?;
    // SAFETY: geteuid has no preconditions.
    if !md.is_file() || md.len() > MAX_FILE_BYTES || md.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let mut bytes = Vec::with_capacity(md.len() as usize);
    f.read_to_end(&mut bytes).ok()?;
    let s: Stored = serde_json::from_slice(&bytes).ok()?;
    if s.magic != MAGIC || s.version != VERSION {
        return None;
    }
    let mode = match s.mode.as_str() {
        "allocated" => SizeMode::Allocated,
        "apparent" => SizeMode::Apparent,
        _ => return None,
    };
    Some(Snapshot {
        root: PathBuf::from(s.root),
        time: s.time,
        mode,
        entries: s.entries,
        folders: s
            .folders
            .into_iter()
            .map(|(p, n)| (PathBuf::from(p), n))
            .collect(),
    })
}

/// Deletes this root's snapshots beyond the newest [`KEEP`]. Only files
/// that read as snapshots of `root` are ever deleted.
fn prune(dir: &Path, root: &Path) {
    let mut mine: Vec<(u64, String)> = read_dir_names(dir)
        .into_iter()
        .filter_map(|n| {
            let s = read_snapshot(&dir.join(&n))?;
            (s.root == root).then_some((s.time, n))
        })
        .collect();
    mine.sort_by(|a, b| b.cmp(a));
    for (_, name) in mine.into_iter().skip(KEEP) {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// A parent is left out when one child explains this share of its change.
const EXPLAINED_PERCENT: u128 = 90;

/// Folders whose size differs between two scans of the same root and mode,
/// largest change first. A folder explained by one of its folders (at least
/// 90% of its change, in the same direction) is left out, so the list names
/// the deepest cause. A folder missing from one snapshot counts as 0 there.
pub fn changes(old: &Snapshot, new: &Snapshot, limit: usize) -> Vec<Change> {
    if old.root != new.root || old.mode != new.mode {
        return Vec::new();
    }
    let before: HashMap<&Path, u64> = old.folders.iter().map(|(p, s)| (p.as_path(), *s)).collect();
    let after: HashMap<&Path, u64> = new.folders.iter().map(|(p, s)| (p.as_path(), *s)).collect();
    let paths: HashSet<&Path> = before.keys().chain(after.keys()).copied().collect();
    let delta = |p: &Path| {
        i128::from(after.get(p).copied().unwrap_or(0))
            - i128::from(before.get(p).copied().unwrap_or(0))
    };

    // Each changed folder's largest change among its direct folders, by
    // direction.
    let mut best_child: HashMap<&Path, (i128, i128)> = HashMap::new();
    for &p in &paths {
        let d = delta(p);
        if d == 0 {
            continue;
        }
        let Some(parent) = p.parent().filter(|_| !p.as_os_str().is_empty()) else {
            continue;
        };
        let e = best_child.entry(parent).or_insert((0, 0));
        e.0 = e.0.max(d);
        e.1 = e.1.min(d);
    }

    let mut out: Vec<(i128, Change)> = paths
        .into_iter()
        .filter_map(|p| {
            let d = delta(p);
            if d == 0 {
                return None;
            }
            let (up, down) = best_child.get(p).copied().unwrap_or((0, 0));
            let child = if d > 0 { up } else { -down };
            if child.unsigned_abs() * 100 >= d.unsigned_abs() * EXPLAINED_PERCENT {
                return None;
            }
            Some((
                d,
                Change {
                    path: if p.as_os_str().is_empty() {
                        old.root.clone()
                    } else {
                        old.root.join(p)
                    },
                    before: before.get(p).copied().unwrap_or(0),
                    after: after.get(p).copied().unwrap_or(0),
                },
            ))
        })
        .collect();
    out.sort_by(|a, b| {
        b.0.abs()
            .cmp(&a.0.abs())
            .then_with(|| a.1.path.cmp(&b.1.path))
    });
    out.into_iter().take(limit).map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Entry, Listing};
    use std::ffi::OsStr;

    const MB: u64 = 1_000_000;

    fn snap(root: &str, time: u64, folders: &[(&str, u64)]) -> Snapshot {
        Snapshot {
            root: PathBuf::from(root),
            time,
            mode: SizeMode::Allocated,
            entries: 0,
            folders: folders
                .iter()
                .map(|&(p, mb)| (PathBuf::from(p), mb * MB))
                .collect(),
        }
    }

    fn summary(c: &[Change]) -> Vec<(&str, u64, u64)> {
        c.iter()
            .map(|c| (c.path.to_str().unwrap(), c.before / MB, c.after / MB))
            .collect()
    }

    #[test]
    fn the_deepest_folder_that_explains_a_change_is_reported() {
        let old = snap(
            "/r",
            1,
            &[("", 100), ("a", 50), ("a/x", 40), ("a/y", 10), ("b", 50)],
        );
        let new = snap(
            "/r",
            2,
            &[("", 160), ("a", 110), ("a/x", 100), ("a/y", 10), ("b", 50)],
        );
        assert_eq!(summary(&changes(&old, &new, 10)), [("/r/a/x", 40, 100)]);
    }

    #[test]
    fn a_change_with_no_single_cause_keeps_the_parent_and_its_parts() {
        let old = snap("/r", 1, &[("", 100), ("a", 50), ("b", 50)]);
        let new = snap("/r", 2, &[("", 160), ("a", 80), ("b", 80)]);
        assert_eq!(
            summary(&changes(&old, &new, 10)),
            [("/r", 100, 160), ("/r/a", 50, 80), ("/r/b", 50, 80)]
        );
    }

    #[test]
    fn ninety_percent_explains_and_eighty_nine_does_not() {
        let old = snap("/r", 1, &[("", 100), ("a", 100)]);
        let explains = snap("/r", 2, &[("", 200), ("a", 190)]);
        assert_eq!(summary(&changes(&old, &explains, 10)), [("/r/a", 100, 190)]);
        let almost = snap("/r", 2, &[("", 200), ("a", 189)]);
        assert_eq!(
            summary(&changes(&old, &almost, 10)),
            [("/r", 100, 200), ("/r/a", 100, 189)]
        );
    }

    #[test]
    fn a_child_that_moved_the_other_way_explains_nothing() {
        // Parent grew 50: a grew 200, b shrank 150. Only a points the right way,
        // and it is far more than 90%, so the parent is explained by a.
        let old = snap("/r", 1, &[("", 300), ("a", 100), ("b", 200)]);
        let new = snap("/r", 2, &[("", 350), ("a", 300), ("b", 50)]);
        assert_eq!(
            summary(&changes(&old, &new, 10)),
            [("/r/a", 100, 300), ("/r/b", 200, 50)]
        );
        // Parent shrank 50: a grew 40, b shrank 90 (exactly 180%): b explains it.
        let old = snap("/r", 1, &[("", 300), ("a", 100), ("b", 200)]);
        let new = snap("/r", 2, &[("", 250), ("a", 140), ("b", 110)]);
        assert_eq!(
            summary(&changes(&old, &new, 10)),
            [("/r/b", 200, 110), ("/r/a", 100, 140)]
        );
        // A child that only moved the other way never explains a parent.
        let old = snap("/r", 1, &[("", 300), ("a", 100)]);
        let new = snap("/r", 2, &[("", 340), ("a", 60)]);
        assert_eq!(
            summary(&changes(&old, &new, 10)),
            [("/r", 300, 340), ("/r/a", 100, 60)]
        );
    }

    #[test]
    fn shrinking_is_reported_and_new_or_gone_folders_count_from_zero() {
        let old = snap("/r", 1, &[("", 100), ("gone", 100)]);
        let new = snap("/r", 2, &[("", 30), ("fresh", 30)]);
        assert_eq!(
            summary(&changes(&old, &new, 10)),
            [("/r/gone", 100, 0), ("/r/fresh", 0, 30)]
        );
    }

    #[test]
    fn unchanged_folders_the_limit_and_mismatched_scans() {
        let old = snap("/r", 1, &[("", 100), ("a", 40), ("b", 30), ("c", 30)]);
        let new = snap("/r", 2, &[("", 160), ("a", 40), ("b", 50), ("c", 70)]);
        assert_eq!(summary(&changes(&old, &new, 1)), [("/r", 100, 160)]);
        assert_eq!(summary(&changes(&old, &new, 2))[1], ("/r/c", 30, 70));
        assert_eq!(summary(&changes(&old, &new, 10)).len(), 3);
        assert!(changes(&old, &new, 0).is_empty());
        assert!(changes(&old, &old, 10).is_empty());
        assert!(changes(&old, &snap("/other", 2, &[("", 5)]), 10).is_empty());
        let mut apparent = new.clone();
        apparent.mode = SizeMode::Apparent;
        assert!(changes(&old, &apparent, 10).is_empty());
    }

    fn tree() -> Tree {
        let e = |kind, size: u64| Entry {
            allocated: size,
            apparent: size / 2,
            mtime: 0,
            kind,
            name_len: 0,
        };
        let mut t = Tree::new(PathBuf::from("/r"), e(NodeKind::Dir, 0));
        let mut l = Listing::default();
        for (n, k, s) in [
            ("big", NodeKind::Dir, 0),
            ("small", NodeKind::Dir, 0),
            ("file", NodeKind::File, 1000),
            ("gone", NodeKind::Dir, 0),
        ] {
            l.push(OsStr::new(n), e(k, s));
        }
        t.add_listing(ROOT, &l);
        let mut l = Listing::default();
        l.push(OsStr::new("data"), e(NodeKind::File, 30 * MB));
        l.push(OsStr::new("deep"), e(NodeKind::Dir, 0));
        t.add_listing(1, &l);
        let mut l = Listing::default();
        l.push(OsStr::new("blob"), e(NodeKind::File, 12 * MB));
        t.add_listing(6, &l);
        let mut l = Listing::default();
        l.push(OsStr::new("tiny"), e(NodeKind::File, 9 * MB));
        t.add_listing(2, &l);
        let mut l = Listing::default();
        l.push(OsStr::new("blob"), e(NodeKind::File, 50 * MB));
        t.add_listing(4, &l);
        t
    }

    #[test]
    fn a_snapshot_holds_live_folders_of_10_mb_or_more() {
        let mut t = tree();
        let s = Snapshot::from_tree(&t, SizeMode::Allocated, 77);
        assert_eq!((s.root.as_path(), s.time), (Path::new("/r"), 77));
        let got: Vec<_> = s
            .folders
            .iter()
            .map(|(p, n)| (p.to_str().unwrap(), *n))
            .collect();
        assert_eq!(
            got,
            [
                ("", 101 * MB + 1000),
                ("big", 42 * MB),
                ("big/deep", 12 * MB),
                ("gone", 50 * MB),
            ]
        );
        t.remove(4);
        let s = Snapshot::from_tree(&t, SizeMode::Allocated, 78);
        assert!(s.folders.iter().all(|(p, _)| p != Path::new("gone")));
        // Half the size in apparent mode puts "big/deep" under the cutoff.
        let s = Snapshot::from_tree(&t, SizeMode::Apparent, 79);
        assert!(s.folders.iter().all(|(p, _)| p != Path::new("big/deep")));
        assert_eq!(s.mode, SizeMode::Apparent);
    }

    #[test]
    fn a_tree_under_the_cutoff_has_no_folders() {
        let t = Tree::new(
            PathBuf::from("/r"),
            Entry {
                allocated: 9 * MB,
                apparent: 9 * MB,
                mtime: 0,
                kind: NodeKind::Dir,
                name_len: 0,
            },
        );
        assert!(Snapshot::from_tree(&t, SizeMode::Allocated, 1)
            .folders
            .is_empty());
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_saved_snapshot_loads_back_identically_and_privately() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("history/new");
        let mut s = snap("/r", 1_700_000_000, &[("", 100), ("a b/é", 20)]);
        s.entries = 4242;
        let path = s.save(&dir).unwrap();
        assert_eq!(Snapshot::load_latest(&dir, Path::new("/r")), Some(s));
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(files(&dir).len(), 1, "no temporary file is left");
        assert!(Snapshot::load_latest(&dir, Path::new("/other")).is_none());
    }

    #[test]
    fn a_file_written_before_entries_were_kept_loads_with_none() {
        let d = tempfile::tempdir().unwrap();
        snap("/r", 7, &[("", 100)]).save(d.path()).unwrap();
        let file = fs::read_dir(d.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let text = fs::read_to_string(&file).unwrap();
        let old = text.replace("\"entries\":0,", "");
        assert_ne!(old, text, "the test file must lack the field");
        fs::write(&file, old).unwrap();
        let loaded = Snapshot::load_latest(d.path(), Path::new("/r")).unwrap();
        assert_eq!(loaded.entries, 0);
        assert_eq!(loaded.time, 7);
    }

    #[test]
    fn a_snapshot_counts_the_entries_of_its_tree() {
        // big, small, file, gone, data, deep, blob, tiny, blob.
        assert_eq!(
            Snapshot::from_tree(&tree(), SizeMode::Allocated, 1).entries,
            9
        );
    }

    #[test]
    fn only_the_newest_ten_of_each_root_are_kept() {
        let d = tempfile::tempdir().unwrap();
        for t in 1..=12 {
            snap("/r", t, &[("", 100)]).save(d.path()).unwrap();
        }
        snap("/other", 1, &[("", 100)]).save(d.path()).unwrap();
        let times: Vec<u64> = Snapshot::load_all(d.path(), Path::new("/r"))
            .iter()
            .map(|s| s.time)
            .collect();
        assert_eq!(times, [12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
        assert_eq!(Snapshot::load_all(d.path(), Path::new("/other")).len(), 1);
        assert_eq!(files(d.path()).len(), 11);
    }

    #[test]
    fn saving_the_same_second_twice_replaces_the_file() {
        let d = tempfile::tempdir().unwrap();
        snap("/r", 5, &[("", 100)]).save(d.path()).unwrap();
        snap("/r", 5, &[("", 200)]).save(d.path()).unwrap();
        let all = Snapshot::load_all(d.path(), Path::new("/r"));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].folders[0].1, 200 * MB);
    }

    #[test]
    fn files_that_are_not_ours_are_ignored_and_never_deleted() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let good = snap("/r", 100, &[("", 100)]);
        let good_path = good.save(p).unwrap();
        fs::write(p.join("notes.json"), r#"{"hello":"world"}"#).unwrap();
        fs::write(p.join("array.json"), "[1,2,3]").unwrap();
        fs::write(p.join("garbage.json"), [0xff, 0xfe, 0x00, 0x01]).unwrap();
        fs::write(p.join("empty.json"), "").unwrap();
        fs::write(
            p.join("truncated.json"),
            &fs::read(&good_path).unwrap()[..20],
        )
        .unwrap();
        let text = fs::read_to_string(&good_path).unwrap();
        fs::write(p.join("magic.json"), text.replace(MAGIC, "other")).unwrap();
        fs::write(
            p.join("version.json"),
            text.replace("\"version\":1", "\"version\":9"),
        )
        .unwrap();
        fs::write(p.join("mode.json"), text.replace("allocated", "sparse")).unwrap();
        fs::write(p.join("readme.txt"), "x").unwrap();
        fs::create_dir(p.join("dir.json")).unwrap();
        std::os::unix::fs::symlink(&good_path, p.join("link.json")).unwrap();
        let big = fs::File::create(p.join("big.json")).unwrap();
        big.set_len(MAX_FILE_BYTES + 1).unwrap();
        let locked = p.join("locked.json");
        fs::write(&locked, &text).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert_ne!(
            unsafe { libc::geteuid() },
            0,
            "permission checks need a normal user"
        );

        assert_eq!(Snapshot::load_all(p, Path::new("/r")), vec![good.clone()]);
        let before = files(p);
        // Twelve more saves push the old ones out; strangers stay.
        for t in 101..=112 {
            snap("/r", t, &[("", 100)]).save(p).unwrap();
        }
        let after = files(p);
        for f in before
            .iter()
            .filter(|f| f.as_str() != good_path.file_name().unwrap())
        {
            assert!(after.contains(f), "{f} was deleted");
        }
        assert!(!after.contains(
            &good_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        ));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn a_failed_save_leaves_the_earlier_snapshot_and_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let before = snap("/r", 1, &[("", 100)]);
        before.save(d.path()).unwrap();
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let r = snap("/r", 2, &[("", 200)]).save(d.path());
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(r.is_err());
        assert_eq!(Snapshot::load_all(d.path(), Path::new("/r")), vec![before]);
        assert_eq!(files(d.path()).len(), 1);
    }

    #[test]
    fn a_root_that_is_not_utf8_is_refused_not_mangled() {
        use std::os::unix::ffi::OsStrExt;
        let d = tempfile::tempdir().unwrap();
        let mut s = snap("/r", 1, &[]);
        s.root = PathBuf::from(OsStr::from_bytes(b"/r\xff"));
        assert!(s.save(d.path()).is_err());
        assert!(files(d.path()).is_empty());
    }
}
