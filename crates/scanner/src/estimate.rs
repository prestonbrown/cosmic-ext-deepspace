//! How far a scan is and how long it has left, from the entry count the
//! scan is expected to reach.

use crate::disks;
use crate::fs_filter::MountTable;
use crate::history::Snapshot;
use crate::size::SizeMode;
use std::path::Path;
use std::time::Duration;

/// The bar stops here until the walk ends, so a folder that grew since the
/// count was taken holds near the end instead of overflowing.
pub const HOLD: f32 = 0.99;
/// No time estimate before the scan has run this long.
pub const ETA_MIN_ELAPSED: Duration = Duration::from_secs(3);
/// No time estimate before this share is done.
pub const ETA_MIN_FRACTION: f32 = 0.05;
/// How much of each new sample enters the smoothed estimate.
const SMOOTHING: f64 = 0.2;

/// Where the expected count comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The used inodes of the file system being scanned.
    Disk,
    /// The same folder's last scan.
    LastScan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expected {
    pub entries: u64,
    pub basis: Basis,
}

/// What a scan should reach, from what is known about it. Pure.
///
/// - A whole disk read as administrator reads everything, so its used
///   inodes (`inodes`, `None` when unknown or not meaningful) are the total.
/// - A whole disk read as a normal user cannot reach every inode, so only
///   the last scan of it (`last`) is a fair measure.
/// - A folder read as administrator sees more than any normal scan of it
///   did, so there is no total at all.
/// - Any other folder uses its last scan.
pub fn choose_expected(
    whole_disk: bool,
    admin: bool,
    inodes: Option<u64>,
    last: Option<u64>,
) -> Option<Expected> {
    let disk = |entries| Expected {
        entries,
        basis: Basis::Disk,
    };
    let last_scan = |entries| Expected {
        entries,
        basis: Basis::LastScan,
    };
    match (whole_disk, admin) {
        (true, true) => inodes.map(disk).or(last.map(last_scan)),
        (false, true) => None,
        (_, false) => last.map(last_scan),
    }
}

/// Whether a scan of `root` is of a whole file system, and the inodes it
/// uses when those count what is under `root`: not for a bind mount or
/// sub-volume, which show part of a larger file system.
fn disk_inodes(
    mounts: &MountTable,
    root: &Path,
    cross_mounts: bool,
    used_inodes: impl Fn(&Path) -> Option<u64>,
) -> (bool, Option<u64>) {
    let whole_disk = !cross_mounts && mounts.is_mountpoint(root);
    let inodes = (whole_disk && !mounts.is_partial_mount(root))
        .then(|| used_inodes(root))
        .flatten();
    (whole_disk, inodes)
}

/// What a scan of `root` should reach. A whole file system (the root is its
/// mount point and other mounts are skipped) counts as a disk, unless the
/// mount is a bind mount or sub-volume, whose inode counts are those of the
/// whole source file system. One `statvfs` and one history read, no walk.
/// `admin` is a scan run as root; see `choose_expected` for the rule.
pub fn expected_for(
    root: &Path,
    cross_mounts: bool,
    admin: bool,
    history: &Path,
    mode: SizeMode,
) -> Option<Expected> {
    let mounts = MountTable::from_proc().unwrap_or_default();
    let (whole_disk, inodes) = disk_inodes(&mounts, root, cross_mounts, disks::used_inodes);
    let last = Snapshot::load_all(history, root)
        .into_iter()
        .find(|s| s.mode == mode && s.entries > 0)
        .map(|s| s.entries);
    choose_expected(whole_disk, admin, inodes, last)
}

/// The share of the walk done, `None` without an expected count. Below 1
/// until `done`, which gives exactly 1.
pub fn fraction(seen: u64, expected: Option<u64>, done: bool) -> Option<f32> {
    let expected = expected.filter(|&e| e > 0)?;
    if done {
        return Some(1.0);
    }
    Some(((seen as f64 / expected as f64) as f32).min(HOLD))
}

/// Remaining time, smoothed so the text does not jump between updates.
#[derive(Clone, Copy, Debug, Default)]
pub struct Remaining {
    /// Smoothed seconds left, and the elapsed seconds of that sample.
    last: Option<(f64, f64)>,
}

impl Remaining {
    /// The estimate after a sample of the walk, `None` while there is too
    /// little to go on: no expected count, a young scan, a small share done,
    /// or a walk that has already reached the count.
    pub fn update(
        &mut self,
        seen: u64,
        expected: Option<u64>,
        elapsed: Duration,
    ) -> Option<Duration> {
        let expected = expected.filter(|&e| e > 0)?;
        let frac = fraction(seen, Some(expected), false)?;
        let secs = elapsed.as_secs_f64();
        if elapsed < ETA_MIN_ELAPSED || frac < ETA_MIN_FRACTION || seen >= expected {
            return None;
        }
        let raw = (expected - seen) as f64 * secs / seen as f64;
        let smoothed = match self.last {
            Some((prev, at)) if secs >= at => {
                let carried = (prev - (secs - at)).max(0.0);
                carried + SMOOTHING * (raw - carried)
            }
            _ => raw,
        };
        self.last = Some((smoothed, secs));
        Some(Duration::from_secs_f64(smoothed))
    }
}

/// "About 20 s left", "About 2 min left". Seconds round up to 5, minutes up
/// to whole minutes.
pub fn left_text(left: Duration) -> String {
    let secs = left.as_secs_f64().ceil() as u64;
    let five = secs.div_ceil(5).max(1) * 5;
    if five < 60 {
        format!("About {five} s left")
    } else if secs < 3600 {
        format!("About {} min left", secs.div_ceil(60))
    } else {
        format!("About {} h left", secs.div_ceil(3600))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn fraction_is_the_share_seen() {
        assert_eq!(fraction(250, Some(1000), false), Some(0.25));
        assert_eq!(fraction(0, Some(1000), false), Some(0.0));
    }

    #[test]
    fn fraction_holds_below_one_until_done() {
        assert_eq!(fraction(1000, Some(1000), false), Some(HOLD));
        assert_eq!(fraction(5000, Some(1000), false), Some(HOLD));
        assert_eq!(fraction(5000, Some(1000), true), Some(1.0));
    }

    #[test]
    fn fraction_needs_an_expected_count() {
        assert_eq!(fraction(10, None, false), None);
        assert_eq!(fraction(10, Some(0), false), None);
        assert_eq!(fraction(10, None, true), None);
    }

    #[test]
    fn no_estimate_for_a_young_or_barely_started_scan() {
        let mut r = Remaining::default();
        assert_eq!(r.update(500, Some(1000), Duration::from_millis(2999)), None);
        assert_eq!(r.update(49, Some(1000), s(10)), None);
        assert!(r.update(50, Some(1000), s(10)).is_some());
        assert!(Remaining::default().update(500, Some(1000), s(3)).is_some());
    }

    #[test]
    fn no_estimate_without_a_count_or_past_it() {
        let mut r = Remaining::default();
        assert_eq!(r.update(500, None, s(10)), None);
        assert_eq!(r.update(500, Some(0), s(10)), None);
        assert_eq!(r.update(1000, Some(1000), s(10)), None);
        assert_eq!(r.update(1200, Some(1000), s(10)), None);
    }

    #[test]
    fn estimate_follows_the_rate_so_far() {
        // Half done in 10 s: 10 s left.
        let left = Remaining::default().update(500, Some(1000), s(10)).unwrap();
        assert!((left.as_secs_f64() - 10.0).abs() < 1e-6);
        // A quarter done in 10 s: 30 s left.
        let left = Remaining::default().update(250, Some(1000), s(10)).unwrap();
        assert!((left.as_secs_f64() - 30.0).abs() < 1e-6);
    }

    #[test]
    fn a_sudden_stall_moves_the_estimate_only_partly() {
        let mut r = Remaining::default();
        let first = r.update(500, Some(1000), s(10)).unwrap().as_secs_f64();
        // Two seconds later nothing more was read: the raw estimate rises to
        // 12 s, the shown one takes a fifth of the gap above the 8 s that
        // were left.
        let next = r.update(500, Some(1000), s(12)).unwrap().as_secs_f64();
        assert!((first - 10.0).abs() < 1e-6);
        assert!((next - 8.8).abs() < 1e-6, "{next}");
    }

    #[test]
    fn steady_progress_counts_down_without_going_back() {
        let mut r = Remaining::default();
        let mut prev = f64::MAX;
        for t in 4..=19u64 {
            let left = r.update(t * 50, Some(1000), s(t)).unwrap().as_secs_f64();
            assert!(left <= prev + 1e-9, "{left} after {prev} at {t} s");
            prev = left;
        }
    }

    #[test]
    fn left_text_rounds_up_and_picks_a_unit() {
        assert_eq!(left_text(Duration::from_millis(200)), "About 5 s left");
        assert_eq!(left_text(s(18)), "About 20 s left");
        assert_eq!(left_text(s(20)), "About 20 s left");
        assert_eq!(left_text(s(55)), "About 55 s left");
        assert_eq!(left_text(s(56)), "About 1 min left");
        assert_eq!(left_text(s(60)), "About 1 min left");
        assert_eq!(left_text(s(61)), "About 2 min left");
        assert_eq!(left_text(s(3600)), "About 1 h left");
    }

    fn saved(dir: &Path, root: &str, time: u64, mode: SizeMode, entries: u64) {
        Snapshot {
            root: root.into(),
            time,
            mode,
            entries,
            folders: Vec::new(),
        }
        .save(dir)
        .unwrap();
    }

    #[test]
    fn a_folder_uses_its_newest_scan_of_the_same_mode() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let r = root.to_str().unwrap();
        let h = d.path().join("h");
        saved(&h, r, 1, SizeMode::Allocated, 100);
        saved(&h, r, 3, SizeMode::Allocated, 300);
        saved(&h, r, 4, SizeMode::Apparent, 400);
        saved(&h, "/elsewhere", 5, SizeMode::Allocated, 500);
        assert_eq!(
            expected_for(&root, false, false, &h, SizeMode::Allocated),
            Some(Expected {
                entries: 300,
                basis: Basis::LastScan
            })
        );
    }

    #[test]
    fn a_folder_without_a_usable_scan_has_no_expected_count() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("data");
        let h = d.path().join("h");
        assert_eq!(
            expected_for(&root, false, false, &h, SizeMode::Allocated),
            None
        );
        saved(&h, root.to_str().unwrap(), 1, SizeMode::Allocated, 0);
        assert_eq!(
            expected_for(&root, false, false, &h, SizeMode::Allocated),
            None
        );
    }

    #[test]
    fn a_bind_mount_is_a_disk_without_an_inode_total() {
        let m = MountTable::from_mountinfo(
            "1 0 8:1 / / rw - ext4 /dev/a rw\n2 1 8:1 /srv /data rw - ext4 /dev/a rw\n",
        );
        let count = |_: &Path| Some(5000);
        assert_eq!(
            disk_inodes(&m, Path::new("/"), false, count),
            (true, Some(5000))
        );
        assert_eq!(
            disk_inodes(&m, Path::new("/data"), false, count),
            (true, None)
        );
        assert_eq!(
            disk_inodes(&m, Path::new("/data/x"), false, count),
            (false, None)
        );
        assert_eq!(disk_inodes(&m, Path::new("/"), true, count), (false, None));
    }

    const INODES: Option<u64> = Some(900);
    const LAST: Option<u64> = Some(700);

    fn disk(n: u64) -> Option<Expected> {
        Some(Expected {
            entries: n,
            basis: Basis::Disk,
        })
    }

    fn last(n: u64) -> Option<Expected> {
        Some(Expected {
            entries: n,
            basis: Basis::LastScan,
        })
    }

    #[test]
    fn an_administrator_scan_of_a_whole_disk_uses_its_inodes() {
        assert_eq!(choose_expected(true, true, INODES, LAST), disk(900));
        assert_eq!(choose_expected(true, true, INODES, None), disk(900));
    }

    #[test]
    fn an_administrator_scan_of_a_disk_without_inodes_falls_back_to_history() {
        assert_eq!(choose_expected(true, true, None, LAST), last(700));
        assert_eq!(choose_expected(true, true, None, None), None);
    }

    #[test]
    fn an_administrator_scan_of_a_folder_has_no_total() {
        assert_eq!(choose_expected(false, true, INODES, LAST), None);
        assert_eq!(choose_expected(false, true, None, LAST), None);
    }

    #[test]
    fn a_normal_scan_of_a_whole_disk_prefers_history_and_never_the_inodes() {
        assert_eq!(choose_expected(true, false, INODES, LAST), last(700));
        assert_eq!(choose_expected(true, false, INODES, None), None);
    }

    #[test]
    fn a_normal_scan_of_a_folder_uses_history() {
        assert_eq!(choose_expected(false, false, None, LAST), last(700));
        assert_eq!(choose_expected(false, false, None, None), None);
    }

    #[test]
    fn a_whole_file_system_reads_its_inodes_for_an_administrator_scan_only() {
        // /dev/shm is a tmpfs mount point on any Linux with a /dev; it
        // reports its inodes and is kept out of history by design.
        let shm = Path::new("/dev/shm");
        let inodes = disks::used_inodes(shm)
            .expect("/dev/shm must be a mount point that counts its inodes for this test");
        let d = tempfile::tempdir().unwrap();
        let got = expected_for(shm, false, true, d.path(), SizeMode::Allocated).unwrap();
        assert_eq!(got.basis, Basis::Disk);
        assert!(got.entries.abs_diff(inodes) < 1000);
        // A normal scan has no history here, so no total.
        assert_eq!(
            expected_for(shm, false, false, d.path(), SizeMode::Allocated),
            None
        );
        // Crossing mounts makes it a folder: an administrator has no total.
        assert_eq!(
            expected_for(shm, true, true, d.path(), SizeMode::Allocated),
            None
        );
    }
}
