use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

pub const PSEUDO_FILESYSTEMS: &[&str] = &["proc", "procfs", "sysfs", "devtmpfs", "devfs"];

pub fn is_pseudo_fs(fstype: &str) -> bool {
    PSEUDO_FILESYSTEMS.contains(&fstype)
}

#[derive(Debug, Default)]
pub struct MountTable {
    mountpoints: HashSet<PathBuf>,
    fstype: HashMap<PathBuf, String>,
    /// Mount points whose root inside their source file system is not "/":
    /// bind mounts and sub-volume mounts.
    partial: HashSet<PathBuf>,
}

impl MountTable {
    pub fn from_mountinfo(text: &str) -> MountTable {
        let mut mountpoints = HashSet::new();
        let mut fstype = HashMap::new();
        let mut partial = HashSet::new();
        for line in text.lines() {
            // Fields: id parent dev root mountpoint options [optional...] - fstype source superopts
            let mount_point = match line.split(' ').nth(4) {
                Some(p) => p,
                None => continue,
            };
            // fstype is the first field after the " - " separator
            let fs = line
                .split(" - ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .unwrap_or("");
            // record all mountpoints, pseudo included: callers need them as boundaries
            let path = PathBuf::from(unescape_mountinfo(mount_point));
            mountpoints.insert(path.clone());
            if line.split(' ').nth(3).is_some_and(|root| root != "/") {
                partial.insert(path.clone());
            } else {
                partial.remove(&path);
            }
            fstype.insert(path, fs.to_string());
        }
        MountTable {
            mountpoints,
            fstype,
            partial,
        }
    }

    pub fn from_proc() -> std::io::Result<MountTable> {
        let text = std::fs::read_to_string("/proc/self/mountinfo")?;
        Ok(MountTable::from_mountinfo(&text))
    }

    /// Whether something is mounted directly inside `dir`.
    pub fn has_mount_in(&self, dir: &Path) -> bool {
        self.mountpoints.iter().any(|m| m.parent() == Some(dir))
    }

    /// Whether `path` is a mount point or has one anywhere below it.
    pub fn has_mount_at_or_below(&self, path: &Path) -> bool {
        self.mountpoints.iter().any(|m| m.starts_with(path))
    }

    pub fn is_mountpoint(&self, path: &Path) -> bool {
        self.mountpoints.contains(path)
    }

    /// Whether `path` is a mount point showing only part of its source file
    /// system (a bind mount or a sub-volume), so the file system's own
    /// counts say nothing about what is under `path`.
    pub fn is_partial_mount(&self, path: &Path) -> bool {
        self.partial.contains(path)
    }

    /// The deepest mount point at or above `path`.
    pub fn mount_of<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let mut current = Some(path);
        while let Some(ancestor) = current {
            if self.mountpoints.contains(ancestor) {
                return Some(ancestor);
            }
            current = ancestor.parent();
        }
        None
    }

    /// Returns the fstype of the deepest mountpoint that is an ancestor of
    /// (or equal to) `path`, or `None` if no mountpoint encloses it.
    pub fn fstype_at(&self, path: &Path) -> Option<&str> {
        let mut current = Some(path);
        while let Some(ancestor) = current {
            if let Some(fs) = self.fstype.get(ancestor) {
                return Some(fs.as_str());
            }
            current = ancestor.parent();
        }
        None
    }
}

pub(crate) fn unescape_mountinfo(s: &str) -> OsString {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if let Some(digits) = bytes.get(i + 1..i + 4) {
                if let (Some(a), Some(b), Some(c)) = (
                    (digits[0] as char).to_digit(8),
                    (digits[1] as char).to_digit(8),
                    (digits[2] as char).to_digit(8),
                ) {
                    out.push((a * 64 + b * 8 + c) as u8);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    OsString::from_vec(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const SAMPLE: &str = "\
36 35 98:0 /mnt1 /mnt2 rw,noatime master:1 - ext4 /dev/sda1 rw\n\
37 35 98:1 / / rw,relatime - btrfs /dev/sda2 rw,subvol=root\n\
38 37 0:22 / /proc rw,nosuid,nodev - proc proc rw\n";

    #[test]
    fn parses_mountpoints() {
        let t = MountTable::from_mountinfo(SAMPLE);
        assert!(t.is_mountpoint(Path::new("/mnt2")));
        assert!(t.is_mountpoint(Path::new("/")));
        assert!(t.is_mountpoint(Path::new("/proc")));
        assert!(!t.is_mountpoint(Path::new("/home")));
    }

    #[test]
    fn a_mount_whose_root_is_not_the_top_of_its_file_system_is_partial() {
        let t = MountTable::from_mountinfo(SAMPLE);
        assert!(t.is_partial_mount(Path::new("/mnt2")));
        assert!(!t.is_partial_mount(Path::new("/")));
        assert!(!t.is_partial_mount(Path::new("/elsewhere")));
    }

    #[test]
    fn finds_mounts_at_or_below_a_path() {
        let t = MountTable::from_mountinfo(SAMPLE);
        assert!(t.has_mount_at_or_below(Path::new("/mnt2")));
        assert!(t.has_mount_at_or_below(Path::new("/")));
        assert!(!t.has_mount_at_or_below(Path::new("/mnt")));
        assert!(!t.has_mount_at_or_below(Path::new("/mnt2/sub")));
    }

    #[test]
    fn unescapes_octal_sequences() {
        let text = "1 1 0:1 / /with\\040space rw - tmpfs none rw\n";
        let t = MountTable::from_mountinfo(text);
        assert!(t.is_mountpoint(Path::new("/with space")));
    }

    #[test]
    fn pseudo_detection() {
        assert!(is_pseudo_fs("proc"));
        assert!(is_pseudo_fs("sysfs"));
        assert!(is_pseudo_fs("devtmpfs"));
        assert!(!is_pseudo_fs("ext4"));
        assert!(!is_pseudo_fs("btrfs"));
        assert!(!is_pseudo_fs("tmpfs")); // tmpfs is real (RAM) usage; not our call to hide
    }

    #[test]
    fn fstype_lookup() {
        let t = MountTable::from_mountinfo(SAMPLE);
        assert_eq!(t.fstype_at(Path::new("/mnt2")), Some("ext4"));
        assert_eq!(t.fstype_at(Path::new("/")), Some("btrfs"));
        assert_eq!(t.fstype_at(Path::new("/proc")), Some("proc"));
        // deepest enclosing mountpoint: /home has no mount of its own, sits on /
        assert_eq!(t.fstype_at(Path::new("/home")), Some("btrfs"));
        assert_eq!(t.fstype_at(Path::new("/mnt2/sub/dir")), Some("ext4"));
        // pseudo mount shadows the root fs for anything under it
        assert_eq!(t.fstype_at(Path::new("/proc/self")), Some("proc"));
    }

    #[test]
    fn fstype_lookup_without_enclosing_mount() {
        let t = MountTable::from_mountinfo("36 35 98:0 /mnt1 /mnt2 rw - ext4 /dev/sda1 rw\n");
        assert_eq!(t.fstype_at(Path::new("/mnt2")), Some("ext4"));
        assert_eq!(t.fstype_at(Path::new("/mnt2/sub")), Some("ext4"));
        assert_eq!(t.fstype_at(Path::new("/home")), None);
        assert_eq!(t.fstype_at(Path::new("/")), None);
    }
}
