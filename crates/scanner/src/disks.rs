//! Mounted disks with their space, for the sidebar.

use crate::fs_filter::unescape_mountinfo;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disk {
    pub name: String,
    pub device: String,
    pub mount: PathBuf,
    pub fs: String,
    pub total: u64,
    pub used: u64,
    /// What a normal user can still write (`f_bavail`). `used + free` can
    /// be below `total` because of reserved blocks.
    pub free: u64,
    pub removable: bool,
}

/// Filesystems that hold user data on a disk or share. Everything else
/// (kernel, memory, image and container filesystems) is not disk space.
const DATA_FILESYSTEMS: &[&str] = &[
    "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "jfs", "reiserfs", "zfs", "bcachefs", "vfat",
    "exfat", "ntfs", "ntfs3", "fuseblk", "hfsplus", "apfs", "udf", "nfs", "nfs4", "cifs", "smb3",
];

/// Mounts that belong to the system's boot machinery, not to the user.
const BOOT_MOUNTS: &[&str] = &["/boot", "/recovery"];

pub fn disks() -> Vec<Disk> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    let mut out = parse_mountinfo(&text, &labels_by_device());
    out.retain_mut(|d| match statvfs(&d.mount) {
        Some((total, used, free)) if total > 0 => {
            d.total = total;
            d.used = used;
            d.free = free;
            d.removable = is_removable(&d.device, &d.mount);
            true
        }
        _ => false,
    });
    out
}

/// Real disks from `/proc/self/mountinfo` text, sizes still 0. `labels` maps
/// a device path to its filesystem label.
pub fn parse_mountinfo(text: &str, labels: &HashMap<String, String>) -> Vec<Disk> {
    let mut best: Vec<(String, Disk)> = Vec::new();
    for line in text.lines() {
        let Some((head, tail)) = line.split_once(" - ") else {
            continue;
        };
        let mount = unescape_mountinfo(head.split(' ').nth(4).unwrap_or(""));
        let mut tail = tail.split(' ');
        let fs = tail.next().unwrap_or("");
        let device = tail.next().unwrap_or("");
        let device = unescape_mountinfo(device).to_string_lossy().into_owned();
        let mount = PathBuf::from(mount);
        if !DATA_FILESYSTEMS.contains(&fs) || !mount.is_absolute() || is_boot_mount(&mount) {
            continue;
        }
        let key = format!("{fs}\0{device}");
        let disk = Disk {
            name: name_for(&mount, labels.get(&device)),
            device,
            mount,
            fs: fs.to_string(),
            total: 0,
            used: 0,
            free: 0,
            removable: false,
        };
        match best.iter_mut().find(|(k, _)| *k == key) {
            Some((_, old)) if shorter(&disk.mount, &old.mount) => *old = disk,
            Some(_) => {}
            None => best.push((key, disk)),
        }
    }
    best.into_iter().map(|(_, d)| d).collect()
}

fn is_boot_mount(mount: &Path) -> bool {
    BOOT_MOUNTS.iter().any(|b| mount.starts_with(b))
}

fn shorter(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| (p.components().count(), p.as_os_str().len());
    key(a) < key(b)
}

fn name_for(mount: &Path, label: Option<&String>) -> String {
    if mount == Path::new("/") {
        return "System".into();
    }
    if let Some(l) = label.filter(|l| !l.is_empty()) {
        return l.clone();
    }
    mount
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// `/dev/disk/by-label` as device path to label.
fn labels_by_device() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(dir) = std::fs::read_dir("/dev/disk/by-label") else {
        return map;
    };
    for e in dir.flatten() {
        if let Ok(dev) = std::fs::canonicalize(e.path()) {
            let label = decode_label(&e.file_name().to_string_lossy());
            map.insert(dev.to_string_lossy().into_owned(), label);
        }
    }
    map
}

/// udev writes unsafe label bytes as `\xNN`.
fn decode_label(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'x') {
            if let Some(v) = s
                .get(i + 2..i + 4)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The file system's counters, `None` when it can't be read.
fn raw_statvfs(path: &Path) -> Option<libc::statvfs> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c` is a valid C string and `s` is a writable statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), s.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so it filled the struct.
    Some(unsafe { s.assume_init() })
}

/// `(total, used, free)` in bytes. The field widths differ between targets.
#[allow(clippy::useless_conversion)]
fn statvfs(path: &Path) -> Option<(u64, u64, u64)> {
    let s = raw_statvfs(path)?;
    Some(space(
        u64::from(s.f_frsize),
        u64::from(s.f_blocks),
        u64::from(s.f_bfree),
        u64::from(s.f_bavail),
    ))
}

/// Inodes in use on the file system holding `path`, `None` when it doesn't
/// count them (some report none).
#[allow(clippy::useless_conversion)]
pub fn used_inodes(path: &Path) -> Option<u64> {
    let s = raw_statvfs(path)?;
    let n = u64::from(s.f_files).saturating_sub(u64::from(s.f_ffree));
    (n > 0).then_some(n)
}

fn space(frsize: u64, blocks: u64, bfree: u64, bavail: u64) -> (u64, u64, u64) {
    (
        blocks * frsize,
        blocks.saturating_sub(bfree) * frsize,
        bavail * frsize,
    )
}

fn is_removable(device: &str, mount: &Path) -> bool {
    if mount.starts_with("/run/media") || mount.starts_with("/media") {
        return true;
    }
    let Some(name) = Path::new(device)
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_os_string()))
    else {
        return false;
    };
    let sys = Path::new("/sys/class/block").join(name);
    let read = |p: PathBuf| std::fs::read_to_string(p).is_ok_and(|s| s.trim() == "1");
    read(sys.join("removable")) || read(sys.join("../removable"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &str = "\
20 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw\n\
21 20 0:5 / /dev rw - devtmpfs devtmpfs rw\n\
22 20 0:6 / /proc rw - proc proc rw\n\
23 20 0:7 / /run rw - tmpfs tmpfs rw\n\
24 20 7:0 / /snap/core rw - squashfs /dev/loop0 ro\n\
25 20 0:30 / /var/lib/docker/overlay2/x rw - overlay overlay rw\n\
26 20 259:1 / /boot/efi rw - vfat /dev/nvme0n1p1 rw\n\
27 20 259:3 / /boot rw - ext4 /dev/nvme0n1p3 rw\n\
28 20 259:4 / /recovery rw - vfat /dev/nvme0n1p4 rw\n\
29 20 0:40 / /data rw - btrfs /dev/sdb1 rw,subvolid=5\n\
30 20 0:41 /home /data/home rw - btrfs /dev/sdb1 rw,subvol=/home\n\
31 20 0:41 /home /srv/home rw - btrfs /dev/sdb1 rw,subvol=/home\n\
32 20 8:33 / /run/media/me/My\\040Stick rw - exfat /dev/sdc1 rw\n\
33 20 8:49 / /mnt/b/photos rw - ext4 /dev/sdd1 rw\n";

    fn labels() -> HashMap<String, String> {
        HashMap::from([
            ("/dev/sdc1".to_string(), "Stick Label".to_string()),
            ("/dev/nvme0n1p2".to_string(), "rootfs".to_string()),
        ])
    }

    fn names(d: &[Disk]) -> Vec<(&str, &str)> {
        d.iter()
            .map(|d| (d.name.as_str(), d.mount.to_str().unwrap()))
            .collect()
    }

    #[test]
    fn keeps_only_real_filesystems_outside_boot_folders() {
        let d = parse_mountinfo(MOUNTS, &labels());
        let mounts: Vec<_> = d.iter().map(|d| d.mount.to_str().unwrap()).collect();
        assert_eq!(
            mounts,
            ["/", "/data", "/run/media/me/My Stick", "/mnt/b/photos"]
        );
    }

    #[test]
    fn a_device_mounted_several_times_appears_once_at_its_shortest_mount() {
        let d = parse_mountinfo(MOUNTS, &labels());
        assert_eq!(d.iter().filter(|d| d.device == "/dev/sdb1").count(), 1);
        assert_eq!(
            d.iter().find(|d| d.device == "/dev/sdb1").unwrap().mount,
            Path::new("/data")
        );
        // Same result when the shorter mount comes last.
        let rev: Vec<&str> = MOUNTS.lines().rev().collect();
        let d = parse_mountinfo(&rev.join("\n"), &labels());
        assert_eq!(
            d.iter().find(|d| d.device == "/dev/sdb1").unwrap().mount,
            Path::new("/data")
        );
    }

    #[test]
    fn names_follow_root_then_label_then_last_mount_part() {
        let d = parse_mountinfo(MOUNTS, &labels());
        assert_eq!(
            names(&d),
            [
                ("System", "/"),
                ("data", "/data"),
                ("Stick Label", "/run/media/me/My Stick"),
                ("photos", "/mnt/b/photos"),
            ]
        );
    }

    #[test]
    fn boot_lookalikes_are_not_excluded() {
        let t = "1 0 8:1 / /bootcamp rw - ext4 /dev/sda1 rw\n2 0 8:2 / /recovery-old rw - ext4 /dev/sda2 rw\n";
        assert_eq!(parse_mountinfo(t, &HashMap::new()).len(), 2);
    }

    #[test]
    fn labels_decode_udev_escapes() {
        assert_eq!(decode_label("My\\x20Disk"), "My Disk");
        assert_eq!(decode_label("plain"), "plain");
        assert_eq!(decode_label("bad\\xZZ"), "bad\\xZZ");
    }

    #[test]
    fn free_is_what_a_user_can_use_not_what_is_unallocated() {
        // 1000 blocks of 4096, 300 unallocated, 200 of those usable.
        assert_eq!(space(4096, 1000, 300, 200), (4_096_000, 2_867_200, 819_200));
    }

    #[test]
    fn the_live_system_has_a_root_disk_with_sane_numbers() {
        let d = disks();
        let root = d.iter().find(|d| d.mount == Path::new("/")).expect("root");
        assert_eq!(root.name, "System");
        assert!(root.total > 0 && root.free <= root.total && root.used <= root.total);
        assert!(d.iter().all(|d| d.fs != "tmpfs" && d.fs != "squashfs"));
    }
}
