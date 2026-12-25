//! Removing items the user chose, to the trash or for good.
//!
//! [`refusal`] decides from paths alone what may never be removed. [`remove`]
//! applies it, checks that the item is still the one that was chosen (same
//! device, inode and kind as when it was marked), and only then touches the
//! disk.

use crate::event::NodeKind;
use crate::fs_filter::MountTable;
use crate::rmtree::{
    empty_trash, kept_by_sticky, newest_mtime, plain, remove_checked, still_is, Expect, Identity,
};
pub use crate::rmtree::{Failure, FileState};
use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    Trash,
    Permanent,
}

/// An item as it was when it was chosen. `remove` refuses it if the item at
/// the path is now something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
    pub kind: NodeKind,
    /// For an item offered because it is old: the newest modification time
    /// the scan saw in it. It is not removed if anything inside is newer.
    pub newest: Option<u64>,
    /// For a file: what the scan saw. It is not removed if its size or
    /// modification time is another now.
    pub file: Option<FileState>,
}

impl Target {
    /// Reads the item at `path` without following a symlink.
    pub fn of(path: &Path) -> io::Result<Target> {
        let md = std::fs::symlink_metadata(path)?;
        let ft = md.file_type();
        Ok(Target {
            path: path.to_path_buf(),
            dev: md.dev(),
            ino: md.ino(),
            kind: if ft.is_dir() {
                NodeKind::Dir
            } else if ft.is_symlink() {
                NodeKind::Symlink
            } else {
                NodeKind::File
            },
            newest: None,
            file: None,
        })
    }

    fn expect(&self) -> Expect {
        Expect {
            id: Identity {
                dev: self.dev,
                ino: self.ino,
                kind: self.kind,
            },
            file: self.file,
        }
    }
}

/// Top-level folders that are never removed, and under which only deeper
/// folders may be (`/tmp/x`, `/opt/x`, `/mnt/x`).
const SYSTEM_TOP: &[&str] = &[
    "usr", "etc", "var", "boot", "bin", "lib", "lib32", "lib64", "libx32", "sbin", "opt", "home",
    "root", "mnt", "media", "run", "dev", "proc", "sys", "srv", "tmp", "snap",
];

/// Folders whose whole contents belong to the system.
const SYSTEM_TREES: &[&str] = &[
    "usr", "etc", "boot", "bin", "lib", "lib32", "lib64", "libx32", "sbin", "dev", "proc", "sys",
    "run",
];

/// Well-known folders one level down in the others.
const SYSTEM_CHILDREN: &[(&str, &[&str])] = &[
    (
        "var",
        &[
            "lib", "log", "cache", "spool", "tmp", "run", "mail", "www", "opt", "home", "lock",
        ],
    ),
    (
        "usr",
        &[
            "bin", "sbin", "lib", "lib32", "lib64", "libexec", "share", "include", "src",
        ],
    ),
];

/// Under `/usr/local` only these are system folders.
const USR_LOCAL: &[&str] = &[
    "bin", "sbin", "lib", "lib64", "share", "etc", "include", "src", "man",
];

/// Where an administrator may remove things inside the system's own top
/// folders. Outside those (such as `/data`), and in the user's own home,
/// anything [`refusal`] allows is fine.
const ADMIN_ALLOWED: &[&str] = &[
    "/tmp",
    "/var/tmp",
    "/var/log",
    "/var/cache",
    "/var/lib/docker",
    "/var/lib/containers",
    "/var/lib/systemd/coredump",
    "/srv",
    "/mnt",
    "/media",
    "/run/media",
];

/// Why the administrator helper must not remove `path`, on top of
/// [`refusal`]. As root, file permissions no longer stop anything, so only
/// places listed in [`ADMIN_ALLOWED`] and the caller's own home are open.
pub fn admin_refusal(path: &Path, home: &Path) -> Option<&'static str> {
    let plain: PathBuf = path.components().collect();
    // A home of `/` or a top folder such as `/root` would open too much.
    let homes: Vec<_> = home_forms(home)
        .into_iter()
        .filter(|h| h.components().count() > 2)
        .collect();
    let mut forms = vec![plain.clone()];
    forms.extend(canonical_form(&plain));
    forms.iter().find_map(|p| {
        let top = p
            .components()
            .nth(1)?
            .as_os_str()
            .to_str()
            .unwrap_or("\u{0}");
        let open = !SYSTEM_TOP.contains(&top)
            || homes.iter().any(|h| p.starts_with(h) && p != h)
            || ADMIN_ALLOWED
                .iter()
                .any(|a| p.starts_with(a) && p != Path::new(a));
        let refused = !open || session_temp(p);
        refused.then_some("Not removed as administrator: it belongs to the system or another user")
    })
}

/// Sockets and private folders that running sessions and services keep in
/// the temporary folders: dot-names and `systemd-private-*` right inside.
fn session_temp(p: &Path) -> bool {
    ["/tmp", "/var/tmp"].iter().any(|t| {
        p.strip_prefix(t)
            .ok()
            .and_then(|rest| rest.components().next())
            .map(|c| c.as_os_str().to_string_lossy())
            .is_some_and(|n| n.starts_with('.') || n.starts_with("systemd-private-"))
    })
}

/// Why `path` must not be removed, or `None` when it may be. The text is
/// meant for the user.
pub fn refusal(path: &Path, home: &Path, mounts: &MountTable) -> Option<&'static str> {
    if !path.is_absolute() {
        return Some("The path is not complete");
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Some("The path contains \"..\"");
    }
    let plain: PathBuf = path.components().collect();
    if plain.parent().is_none() {
        return Some("The root folder cannot be removed");
    }
    let mut forms = vec![plain.clone()];
    if let Some(c) = canonical_form(&plain) {
        if c != plain {
            forms.push(c);
        }
    }
    let homes = home_forms(home);
    if homes.is_empty() {
        return Some("The home folder is not known");
    }
    forms
        .iter()
        .find_map(|p| refusal_of_normal(p, &homes, mounts))
}

/// The parent resolved through symlinks, with the last part kept as is: a
/// symlink is removed itself, not its destination.
fn canonical_form(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

fn home_forms(home: &Path) -> Vec<PathBuf> {
    if !home.is_absolute() {
        return Vec::new();
    }
    let plain: PathBuf = home.components().collect();
    let mut v = vec![plain.clone()];
    if let Ok(c) = plain.canonicalize() {
        if c != plain {
            v.push(c);
        }
    }
    v
}

fn refusal_of_normal(p: &Path, homes: &[PathBuf], mounts: &MountTable) -> Option<&'static str> {
    if p.parent().is_none() {
        return Some("The root folder cannot be removed");
    }
    if mounts.has_mount_at_or_below(p) {
        return Some("A mounted disk is here or inside");
    }
    if homes.iter().any(|h| h.starts_with(p)) {
        return Some("The home folder, or a folder that holds it");
    }
    system_refusal(p)
}

pub(crate) fn system_refusal(p: &Path) -> Option<&'static str> {
    let parts: Vec<&str> = p
        .components()
        .skip(1)
        .map(|c| c.as_os_str().to_str().unwrap_or("\u{0}"))
        .collect();
    let (&top, rest) = parts.split_first()?;
    if !SYSTEM_TOP.contains(&top) {
        return None;
    }
    let system = Some("A system folder");
    if rest.is_empty() {
        return system;
    }
    if top == "usr" && rest[0] == "local" {
        return match rest.get(1) {
            None => system,
            Some(x) if rest.len() == 2 && USR_LOCAL.contains(x) => system,
            Some(_) => None,
        };
    }
    if SYSTEM_TREES.contains(&top) && !(top == "run" && rest[0] == "media") {
        return system;
    }
    if rest.len() == 1 {
        if SYSTEM_CHILDREN
            .iter()
            .any(|(t, kids)| *t == top && kids.contains(&rest[0]))
        {
            return system;
        }
        // Other people's home folders.
        if top == "home" {
            return Some("Another user's folder");
        }
    }
    None
}

/// Removes the item. Nothing is removed unless [`refusal`] allows it and the
/// item is still what `target` says. The error is for the user.
pub fn remove(target: &Target, how: Removal, home: &Path) -> Result<(), Failure> {
    let mounts = MountTable::from_proc()
        .map_err(|e| format!("Could not read the list of mounted disks: {}", plain(&e)))?;
    remove_with(target, how, home, &mounts, trash_item)
}

/// [`remove`] for the administrator helper: permanent, and only where
/// [`admin_refusal`] allows it.
pub fn remove_as_admin(target: &Target, home: &Path) -> Result<(), Failure> {
    let mounts = MountTable::from_proc()
        .map_err(|e| format!("Could not read the list of mounted disks: {}", plain(&e)))?;
    let refuse = |p: &Path| refusal(p, home, &mounts).or_else(|| admin_refusal(p, home));
    remove_unless(
        refuse,
        target,
        Removal::Permanent,
        home,
        &mounts,
        trash_item,
    )
}

/// Whether this user may add and remove entries in `dir`.
/// False only when permissions keep the user from changing `dir`; a
/// read-only disk or any other reason counts as changeable, since an
/// administrator could not do better there.
fn can_change(dir: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return true;
    };
    // SAFETY: `c` is a valid C string.
    if unsafe { libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::EACCES)
}

fn trash_item(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| trash_reason(&e))
}

/// A Trash error in words for the user, without the library's debug form.
fn trash_reason(e: &trash::Error) -> String {
    match e {
        trash::Error::FileSystem { source, .. } => plain(source),
        trash::Error::Os { description, .. } | trash::Error::Unknown { description } => {
            description.clone()
        }
        _ => "it could not be moved to the Trash".into(),
    }
}

fn remove_with(
    target: &Target,
    how: Removal,
    home: &Path,
    mounts: &MountTable,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), Failure> {
    let refuse = |p: &Path| refusal(p, home, mounts);
    remove_unless(refuse, target, how, home, mounts, trash)
}

/// Removes the item unless `refuse` gives a reason against its path or
/// against where that path really leads.
fn remove_unless(
    refuse: impl Fn(&Path) -> Option<&'static str>,
    target: &Target,
    how: Removal,
    home: &Path,
    mounts: &MountTable,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), Failure> {
    if let Some(why) = refuse(&target.path) {
        return Err(why.into());
    }
    let (parent, name) = resolve(&target.path)?;
    // The checks above looked at the path as given; look again at the real
    // location in case a folder on the way was replaced by a link.
    let real = parent.join(&name);
    if let Some(why) = refuse(&real) {
        return Err(why.into());
    }
    let shown = name.to_string_lossy();
    let expect = target.expect();
    still_is(&parent, &name, &expect).map_err(|e| Failure::of(&e, &name))?;
    let seen = target.newest.filter(|&s| s < u64::MAX);
    if let Some(seen) = seen {
        let newest =
            newest_mtime(&parent, &name, target.dev).map_err(|e| Failure::of(&e, &name))?;
        if newest.any() > seen {
            return Err(
                format!("{shown}: something in it changed since the scan; scan again").into(),
            );
        }
    }
    if how == Removal::Trash {
        let home_trash = data_home(home).join("Trash");
        if in_trash(&real, home) {
            return Err(format!("{shown}: it is already in a Trash; delete it permanently").into());
        }
        let dev_of = |p: &Path| std::fs::metadata(p).ok().map(|m| m.dev());
        if !trash_on_same_device(&real, &home_trash, target.dev, mounts, dev_of) {
            return Err(format!(
                "{shown}: it can't move to the Trash from this volume; delete it permanently"
            )
            .into());
        }
    }
    // The Trash is reached by path again after the check above, so a folder
    // swapped for a link in between could send a different item there. The
    // trash keeps it, so nothing is lost; permanent removal has no such gap.
    match how {
        Removal::Permanent if target.kind == NodeKind::Dir && is_trash_folder(&real, home) => {
            empty_trash(&parent, &name, expect.id)
        }
        Removal::Permanent => remove_checked(&parent, &name, &expect).map_err(|mut f| {
            // Only folders are newer because of the removal; anything else
            // newer than the scan saw is the user's.
            f.newest = seen.and_then(|seen| {
                let left = newest_mtime(&parent, &name, target.dev).ok()?;
                (left.others <= seen).then(|| left.any())
            });
            f
        }),
        Removal::Trash => trash(&real).map_err(|e| Failure {
            message: format!("{shown}: {e}"),
            denied: !can_change(&parent) || kept_by_sticky(&parent, &name),
            newest: None,
        }),
    }
}

/// The user's data folder, which holds the home Trash.
pub(crate) fn data_home(home: &Path) -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"))
}

/// Whether `path` is in a Trash already, so moving it there means nothing.
pub fn in_trash(path: &Path, home: &Path) -> bool {
    in_a_trash(path)
        || home_forms(&data_home(home))
            .iter()
            .any(|d| path.starts_with(d.join("Trash")))
}

/// Whether `path` is a Trash folder itself: the home Trash, or a disk's
/// `.Trash-UID` or `.Trash/UID`. Deleting one empties it.
pub fn is_trash_folder(path: &Path, home: &Path) -> bool {
    trash_folder_of(path, &data_home(home))
}

/// [`is_trash_folder`] with the user's data folder given.
fn trash_folder_of(path: &Path, data: &Path) -> bool {
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let uid = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let at_home = home_forms(data).iter().any(|d| path == d.join("Trash"));
    let own = name(path);
    at_home
        || own.strip_prefix(".Trash-").is_some_and(uid)
        || (uid(&own) && path.parent().is_some_and(|p| name(p) == ".Trash"))
}

/// Inside, or itself, a trash folder: the home Trash or a disk's `.Trash`
/// or `.Trash-UID`. Moving it to the Trash would move a trash into itself.
pub(crate) fn in_a_trash(path: &Path) -> bool {
    path.ancestors().any(|a| {
        let name = a
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let home_trash = name == "Trash" && a.parent().is_some_and(|p| p.ends_with("share"));
        home_trash || name == ".Trash" || name.starts_with(".Trash-")
    })
}

/// Whether the trash folder an item would go to is on the item's own
/// device. Where it is not, as for a btrfs subvolume, the move becomes a
/// copy that skips every check here.
fn trash_on_same_device(
    item: &Path,
    home_trash: &Path,
    item_dev: u64,
    mounts: &MountTable,
    dev_of: impl Fn(&Path) -> Option<u64>,
) -> bool {
    let same_mount = mounts.mount_of(item) == mounts.mount_of(home_trash);
    let trash_root = if same_mount {
        // The home Trash may not exist yet; its nearest folder stands in.
        home_trash.ancestors().find_map(&dev_of)
    } else {
        mounts.mount_of(item).and_then(&dev_of)
    };
    trash_root == Some(item_dev)
}

/// Home folder of `uid` from the password database.
pub fn home_of(uid: u32) -> Option<PathBuf> {
    let mut pw = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    // SAFETY: every pointer is valid for the sizes given.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pw.as_mut_ptr(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut found,
        )
    };
    if rc != 0 || found.is_null() {
        return None;
    }
    // SAFETY: getpwuid_r filled the entry; its strings point into `buf`.
    let dir = unsafe { std::ffi::CStr::from_ptr((*found).pw_dir) };
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes()))).filter(|p| p.is_absolute())
}

/// The canonical parent folder and the name inside it.
pub(crate) fn resolve(path: &Path) -> Result<(PathBuf, OsString), Failure> {
    let flat: PathBuf = path.components().collect();
    let name = flat.file_name().ok_or("The path has no name")?.to_owned();
    let parent = flat.parent().ok_or("The path has no folder")?;
    let parent = parent.canonicalize().map_err(|e| Failure::of(&e, &name))?;
    Ok((parent, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::process::Command;

    const MOUNTS: &str = "\
1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
2 1 8:2 / /mnt/data rw - ext4 /dev/sda2 rw\n\
3 1 8:3 / /run/media/me/stick rw - vfat /dev/sdb1 rw\n";

    #[test]
    fn a_trash_error_reads_as_its_reason_alone() {
        let e = trash::Error::FileSystem {
            path: "/d/x".into(),
            source: io::Error::from_raw_os_error(libc::EACCES),
        };
        assert_eq!(trash_reason(&e), "Permission denied");
    }

    #[test]
    fn deleting_a_trash_folder_empties_it_and_keeps_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let home = root.join("home");
        let trash = root.join("disk/.Trash-4242");
        for f in [
            "files/a/deep",
            "info/a.trashinfo",
            "expunged/x",
            "other/keep",
        ] {
            fs::create_dir_all(trash.join(f).parent().unwrap()).unwrap();
            fs::write(trash.join(f), "1").unwrap();
        }
        fs::write(trash.join("directorysizes"), "1").unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(root.join("outside"), "keep").unwrap();
        symlink(root.join("outside"), trash.join("files/link")).unwrap();
        let target = Target::of(&trash).unwrap();
        let mounts = MountTable::from_mountinfo("");
        remove_with(&target, Removal::Permanent, &home, &mounts, |_| Ok(())).unwrap();
        for part in ["files", "info", "expunged"] {
            assert_eq!(fs::read_dir(trash.join(part)).unwrap().count(), 0, "{part}");
        }
        assert!(!trash.join("directorysizes").exists());
        assert!(trash.join("other/keep").exists(), "not part of the Trash");
        assert_eq!(fs::read_to_string(root.join("outside")).unwrap(), "keep");
    }

    #[test]
    fn a_part_of_a_trash_that_is_a_link_is_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(root.join(".Trash-7")).unwrap();
        fs::create_dir_all(root.join("elsewhere")).unwrap();
        fs::write(root.join("elsewhere/keep"), "keep").unwrap();
        symlink(root.join("elsewhere"), root.join(".Trash-7/files")).unwrap();
        let target = Target::of(&root.join(".Trash-7")).unwrap();
        let mounts = MountTable::from_mountinfo("");
        remove_with(&target, Removal::Permanent, &home, &mounts, |_| Ok(())).unwrap();
        assert!(root.join("elsewhere/keep").exists());
    }

    #[test]
    fn what_counts_as_a_trash_folder() {
        let data = Path::new("/nowhere/u/.local/share");
        let folder = |p: &str| trash_folder_of(Path::new(p), data);
        assert!(folder("/nowhere/u/.local/share/Trash"));
        assert!(folder("/mnt/d/.Trash-1000"));
        assert!(folder("/mnt/d/.Trash/1000"));
        assert!(!folder("/nowhere/u/.local/share/Trash/files"));
        assert!(!folder("/mnt/d/.Trash"));
        assert!(!folder("/mnt/d/.Trash-old"));
        assert!(!folder("/mnt/d/other/1000"));
        assert!(!folder("/nowhere/u/Trash"));
    }

    #[test]
    fn an_old_item_that_gained_something_newer_is_not_removed() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().canonicalize().unwrap();
        let folder = home.join("old");
        fs::create_dir_all(folder.join("a/b")).unwrap();
        let file = folder.join("a/b/notes");
        fs::write(&file, "1").unwrap();
        let then = |p: &Path, secs: u64| {
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            fs::File::open(p).unwrap().set_modified(t).unwrap();
        };
        for p in [&file, &folder.join("a/b"), &folder.join("a"), &folder] {
            then(p, 1_000_000);
        }
        let mut target = Target::of(&folder).unwrap();
        target.newest = Some(1_000_000);
        let mounts = MountTable::from_mountinfo("");
        let trashed = Cell::new(false);
        let go = |how| {
            remove_with(&target, how, &home, &mounts, |_| {
                trashed.set(true);
                Ok(())
            })
        };

        // Edited in place: no folder's own date moves.
        then(&file, 2_000_000);
        for how in [Removal::Trash, Removal::Permanent] {
            let e = go(how).unwrap_err();
            assert!(e.message.contains("changed since the scan"), "{e}");
        }
        assert!(!trashed.get() && file.exists());

        then(&file, 1_000_000);
        go(Removal::Permanent).unwrap();
        assert!(!folder.exists());
    }

    fn dated(p: &Path, secs: u64) {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        fs::File::open(p).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn a_file_that_is_not_as_the_scan_saw_it_is_not_removed() {
        let f = fixture();
        let file = f.root.join("work/notes");
        fs::write(&file, "four").unwrap();
        dated(&file, 1_000_000);
        let mut t = Target::of(&file).unwrap();
        t.file = Some(FileState {
            size: 4,
            mtime: 1_000_000,
        });
        let m = MountTable::default();
        let kept = |why: &str| {
            for how in [Removal::Trash, Removal::Permanent] {
                let e = remove_with(&t, how, &f.home, &m, never).unwrap_err();
                assert_eq!(
                    e.message, "notes: it changed since the scan; scan again",
                    "{why}"
                );
                assert!(!e.denied);
            }
            assert!(file.exists());
        };
        for secs in [1_000_001, 999_999] {
            dated(&file, secs);
            kept("another date, same size");
        }
        fs::write(&file, "longer").unwrap();
        dated(&file, 1_000_000);
        kept("another size, same date");

        fs::write(&file, "FOUR").unwrap();
        dated(&file, 1_000_000);
        remove_with(&t, Removal::Permanent, &f.home, &m, never).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn a_hard_link_counted_elsewhere_is_judged_by_its_date() {
        let f = fixture();
        let (a, b) = (f.root.join("work/a"), f.root.join("work/b"));
        fs::write(&a, "four").unwrap();
        fs::hard_link(&a, &b).unwrap();
        dated(&a, 1_000_000);
        let mut t = Target::of(&b).unwrap();
        let m = MountTable::default();
        let seen = |mtime| Some(FileState { size: 0, mtime });
        t.file = seen(999_999);
        assert!(remove_with(&t, Removal::Permanent, &f.home, &m, never).is_err());
        t.file = seen(1_000_000);
        remove_with(&t, Removal::Permanent, &f.home, &m, never).unwrap();
        assert!(a.exists() && !b.exists());

        // An empty file that was filled is not such a link.
        let mut t = Target::of(&a).unwrap();
        t.file = seen(1_000_000);
        assert!(remove_with(&t, Removal::Permanent, &f.home, &m, never).is_err());
    }

    #[test]
    fn an_old_item_removed_in_part_can_be_tried_again_unless_it_gained_something() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        let item = f.root.join("work/item");
        let locked = item.join("sub");
        fs::write(item.join("loose"), "x").unwrap();
        for p in ["sub/f", "sub", "loose", ""] {
            dated(&item.join(p), 1_000_000);
        }
        let lock = |mode| {
            fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
        };
        let mut t = Target::of(&item).unwrap();
        t.newest = Some(1_000_000);
        let m = MountTable::default();
        let go = |t: &Target| remove_with(t, Removal::Permanent, &f.home, &m, never);

        lock(0o555);
        let e = go(&t).unwrap_err();
        lock(0o755);
        assert!(e.denied && !item.join("loose").exists());
        // The item's own date is now that of the removal.
        assert!(go(&t).is_err());
        t.newest = e.newest;
        assert!(t.newest.is_some());

        fs::write(locked.join("f"), "edited").unwrap();
        dated(&locked.join("f"), 4_000_000_000);
        assert!(go(&t).is_err(), "edited after the first try");
        dated(&locked.join("f"), 1_000_000);
        go(&t).unwrap();
        assert!(!item.exists());
    }

    #[test]
    fn something_saved_into_an_old_item_while_it_is_removed_blocks_a_second_try() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        let item = f.root.join("work/item");
        fs::create_dir(item.join("locked")).unwrap();
        fs::write(item.join("locked/f"), "x").unwrap();
        for p in ["locked/f", "locked", "sub/f", "sub", ""] {
            dated(&item.join(p), 1_000_000);
        }
        let locked = item.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let mut t = Target::of(&item).unwrap();
        t.newest = Some(1_000_000);
        let edited = locked.join("f");
        let m = MountTable::default();
        crate::rmtree::tests::with_hook(
            move |name| {
                if name.to_bytes() == b"locked" {
                    fs::write(&edited, "edited").unwrap();
                }
            },
            || {
                let e = remove_with(&t, Removal::Permanent, &f.home, &m, never).unwrap_err();
                assert_eq!(e.newest, None);
            },
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_second_reason_is_asked_about_the_place_a_path_really_leads_to() {
        let f = fixture();
        symlink(f.root.join("work"), f.root.join("via")).unwrap();
        let t = Target::of(&f.root.join("via/item")).unwrap();
        let real = f.root.join("work/item");
        let refuse = |p: &Path| (p == real).then_some("not there");
        let m = MountTable::default();
        let e = remove_unless(refuse, &t, Removal::Permanent, &f.home, &m, never).unwrap_err();
        assert_eq!(e.message, "not there");
        assert!(real.exists());
    }

    fn refused(path: &str) -> bool {
        let m = MountTable::from_mountinfo(MOUNTS);
        refusal(Path::new(path), Path::new("/home/me"), &m).is_some()
    }

    #[test]
    fn what_may_never_be_removed() {
        for p in [
            "/",
            "//",
            "/usr",
            "/usr/",
            "/usr/./bin",
            "/usr/share/applications",
            "/usr/local",
            "/usr/local/bin",
            "/etc",
            "/etc/fstab",
            "/var",
            "/var/lib",
            "/home",
            "/home/me",
            "/home/me/",
            "/home/other",
            "/tmp",
            "/opt",
            "/boot/vmlinuz",
            "/dev/null",
            "/proc/1",
            "/sys/block",
            "/run/user/1000",
            "/mnt",
            "/mnt/data",
            "/run/media/me/stick",
            "/run/media/me",
            "/run/media",
            "/media",
            "/lib64",
            "/root",
            "/srv",
            "/home/me/../other",
            "/home/me/x/../y",
            "/mnt/data/..",
            "relative/path",
            "",
        ] {
            assert!(refused(p), "{p:?} must be refused");
        }
    }

    #[test]
    fn what_may_be_removed() {
        for p in [
            "/home/me/Downloads",
            "/home/me/.cache/app",
            "/home/me2/x",
            "/tmp/x",
            "/opt/thing",
            "/srv/data",
            "/mnt/data/sub",
            "/mnt/other",
            "/usr/local/foo",
            "/usr/local/foo/bar",
            "/var/tmp/x",
            "/var/log/old.log",
            "/run/media/me/stick/file",
            "/run/media/me/stick/dir/deeper",
            "/media/me/disk2/file",
        ] {
            assert!(!refused(p), "{p:?} must be allowed");
        }
    }

    #[test]
    fn a_folder_that_contains_a_mount_is_refused_by_its_own_name() {
        let m = MountTable::from_mountinfo("1 0 8:1 / /srv/x/inner rw - ext4 /dev/sda1 rw\n");
        let home = Path::new("/home/me");
        assert!(refusal(Path::new("/srv/x"), home, &m).is_some());
        assert!(refusal(Path::new("/srv/x/inner"), home, &m).is_some());
        assert!(refusal(Path::new("/srv/x/other"), home, &m).is_none());
        assert!(refusal(Path::new("/srv/y"), home, &m).is_none());
    }

    #[test]
    fn a_relative_home_refuses_everything() {
        let m = MountTable::default();
        assert!(refusal(Path::new("/tmp/x"), Path::new("home"), &m).is_some());
        assert!(refusal(Path::new("/tmp/x"), Path::new(""), &m).is_some());
    }

    #[test]
    fn the_home_folder_is_found_through_symlinks_but_a_link_to_it_is_just_a_link() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let home = root.join("real");
        fs::create_dir(&home).unwrap();
        fs::create_dir(home.join("docs")).unwrap();
        symlink(&root, root.join("via")).unwrap();
        symlink(&home, root.join("tohome")).unwrap();
        let m = MountTable::default();
        let r = |p: PathBuf, h: &Path| refusal(&p, h, &m);
        // The same folder reached another way.
        assert!(r(root.join("via/real"), &home).is_some());
        // A link to the folder above home is only a link.
        assert!(r(root.join("via"), &home).is_none());
        assert!(r(root.clone(), &home).is_some());
        // Home given through the link, path given directly.
        assert!(r(home.clone(), &root.join("via/real")).is_some());
        // Inside is fine, and so is the link to home itself.
        assert!(r(root.join("via/real/docs"), &home).is_none());
        assert!(r(root.join("tohome"), &home).is_none());
    }

    #[test]
    fn a_target_remembers_what_it_found_without_following_links() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        fs::write(p.join("f"), "x").unwrap();
        fs::create_dir(p.join("d")).unwrap();
        symlink(p.join("d"), p.join("l")).unwrap();
        let (f, dir, l) = (
            Target::of(&p.join("f")).unwrap(),
            Target::of(&p.join("d")).unwrap(),
            Target::of(&p.join("l")).unwrap(),
        );
        assert_eq!(
            (f.kind, dir.kind, l.kind),
            (NodeKind::File, NodeKind::Dir, NodeKind::Symlink)
        );
        assert_ne!(l.ino, dir.ino);
        assert!(Target::of(&p.join("missing")).is_err());
    }

    struct Fixture {
        _d: tempfile::TempDir,
        root: PathBuf,
        home: PathBuf,
    }

    fn fixture() -> Fixture {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(root.join("work/item/sub")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(root.join("work/item/sub/f"), "x").unwrap();
        Fixture { _d: d, root, home }
    }

    fn never(_: &Path) -> Result<(), String> {
        panic!("the trash must not be reached");
    }

    #[test]
    fn permanent_removal_deletes_the_item() {
        let f = fixture();
        let item = f.root.join("work/item");
        let t = Target::of(&item).unwrap();
        remove(&t, Removal::Permanent, &f.home).unwrap();
        assert!(!item.exists());
        assert!(f.root.join("work").exists());
    }

    #[test]
    fn refused_paths_are_not_touched_by_either_kind_of_removal() {
        let f = fixture();
        let m = MountTable::default();
        for how in [Removal::Permanent, Removal::Trash] {
            for p in [f.home.clone(), f.home.parent().unwrap().to_path_buf()] {
                let t = Target::of(&p).unwrap();
                assert!(remove_with(&t, how, &f.home, &m, never).is_err());
                assert!(p.exists());
            }
            for p in ["/", "/usr", "/etc"] {
                let t = Target::of(Path::new(p)).unwrap();
                assert!(remove_with(&t, how, &f.home, &m, never).is_err());
            }
        }
        assert!(f.home.exists());
    }

    #[test]
    fn a_path_with_dotdot_is_refused_even_if_it_names_something_allowed() {
        let f = fixture();
        let tricky = f.root.join("work/item/../item");
        let t = Target::of(&tricky).unwrap();
        let e = remove(&t, Removal::Permanent, &f.home).unwrap_err();
        assert!(e.message.contains(".."), "{e}");
        assert!(f.root.join("work/item/sub/f").exists());
    }

    #[test]
    fn an_item_replaced_since_the_scan_is_left_alone() {
        let f = fixture();
        let item = f.root.join("work/item");
        let t = Target::of(&item).unwrap();
        fs::rename(&item, f.root.join("work/item.old")).unwrap();
        fs::create_dir_all(item.join("new")).unwrap();
        let m = MountTable::default();
        for how in [Removal::Permanent, Removal::Trash] {
            let e = remove_with(&t, how, &f.home, &m, never).unwrap_err();
            assert!(e.message.contains("changed"), "{e}");
        }
        assert!(item.join("new").exists());
        assert!(f.root.join("work/item.old/sub/f").exists());
    }

    #[test]
    fn an_item_swapped_for_a_symlink_is_left_alone() {
        let f = fixture();
        let item = f.root.join("work/item");
        let t = Target::of(&item).unwrap();
        fs::rename(&item, f.root.join("work/item.old")).unwrap();
        symlink(f.root.join("work/item.old"), &item).unwrap();
        let m = MountTable::default();
        assert!(remove_with(&t, Removal::Permanent, &f.home, &m, never).is_err());
        assert!(remove_with(&t, Removal::Trash, &f.home, &m, never).is_err());
        assert!(f.root.join("work/item.old/sub/f").exists());
    }

    #[test]
    fn a_locked_folder_inside_is_marked_as_needing_rights() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        let item = f.root.join("work/item");
        let sub = item.join("sub");
        let t = Target::of(&item).unwrap();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).unwrap();
        let e = remove(&t, Removal::Permanent, &f.home).unwrap_err();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(e.denied, "{e}");
        assert!(sub.join("f").exists());
    }

    #[test]
    fn a_trash_move_out_of_a_locked_folder_needs_rights_and_others_do_not() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        let item = f.root.join("work/item");
        let t = Target::of(&item).unwrap();
        let m = MountTable::default();
        let fail = |_: &Path| Err("could not move it".to_string());
        let e = remove_with(&t, Removal::Trash, &f.home, &m, fail).unwrap_err();
        assert!(
            !e.denied,
            "the folder is writable, so rights would not help"
        );
        let work = f.root.join("work");
        fs::set_permissions(&work, fs::Permissions::from_mode(0o555)).unwrap();
        let e = remove_with(&t, Removal::Trash, &f.home, &m, fail).unwrap_err();
        fs::set_permissions(&work, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(e.denied, "{e}");
    }

    #[test]
    fn as_administrator_only_open_places_and_the_own_home_are_allowed() {
        let home = Path::new("/home/me");
        for p in [
            "/home/me",
            "/var/lib/dpkg",
            "/var/lib/rpm/x",
            "/var/lib/systemd",
            "/var/lib/systemd/coredump",
            "/var/lib/systemd/timers/x",
            "/var/lib/snapd/snaps/x.snap",
            "/boot/vmlinuz-6.1.0",
            "/usr/lib/modules/6.1.0",
            "/root/x",
            "/home/other/x",
            "/opt/app",
            "/usr/local/lib/python3/x",
            "/var/log",
            "/var/spool/mail",
            "/tmp/.X11-unix",
            "/tmp/.X11-unix/X0",
            "/var/tmp/systemd-private-abc-colord.service-x",
            "/etc/x",
            "/snap/x",
        ] {
            assert!(admin_refusal(Path::new(p), home).is_some(), "{p}");
        }
        for p in [
            "/home/me/x",
            "/var/log/journal",
            "/var/cache/apt/archives",
            "/var/lib/docker/overlay2",
            "/var/lib/systemd/coredump/core.1",
            "/tmp/x",
            "/mnt/disk/x",
            "/run/media/me/usb/x",
            "/data/x",
        ] {
            assert_eq!(admin_refusal(Path::new(p), home), None, "{p}");
        }
        for odd in ["/", "/root"] {
            assert!(admin_refusal(Path::new("/var/lib/dpkg"), Path::new(odd)).is_some());
        }
    }

    #[test]
    fn what_is_already_in_a_trash_is_not_moved_to_the_trash() {
        for p in [
            "/home/me/.local/share/Trash",
            "/home/me/.local/share/Trash/files/old",
            "/mnt/data/.Trash-1000/files/x",
            "/mnt/data/.Trash/1000",
        ] {
            assert!(in_a_trash(Path::new(p)), "{p}");
        }
        for p in [
            "/home/me/Trash",
            "/home/me/Projects/trash",
            "/home/me/.Trashy",
        ] {
            assert!(!in_a_trash(Path::new(p)), "{p}");
        }
        let f = fixture();
        let t = Target::of(&f.root.join("work/item")).unwrap();
        let trash_folder = f.root.join("work/.Trash-1000");
        fs::create_dir_all(trash_folder.join("files")).unwrap();
        let inside = Target::of(&trash_folder.join("files")).unwrap();
        let m = MountTable::default();
        let e = remove_with(&inside, Removal::Trash, &f.home, &m, never).unwrap_err();
        assert!(e.message.contains("already in a Trash"), "{e}");
        assert!(remove_with(&t, Removal::Permanent, &f.home, &m, never).is_ok());
    }

    #[test]
    fn the_trash_must_be_on_the_items_own_device() {
        let m = MountTable::from_mountinfo(MOUNTS);
        let home_trash = Path::new("/home/me/.local/share/Trash");
        // `/home/me/vol` is a subvolume: same mount, its own device.
        let dev = |p: &Path| Some(if p.starts_with("/home/me/vol") { 7 } else { 1 });
        assert!(trash_on_same_device(
            Path::new("/home/me/a"),
            home_trash,
            1,
            &m,
            dev
        ));
        assert!(!trash_on_same_device(
            Path::new("/home/me/vol/a"),
            home_trash,
            7,
            &m,
            dev
        ));
        // Another disk uses its own trash at its top.
        let dev = |p: &Path| Some(if p.starts_with("/mnt/data") { 2 } else { 1 });
        assert!(trash_on_same_device(
            Path::new("/mnt/data/a"),
            home_trash,
            2,
            &m,
            dev
        ));
    }

    #[test]
    fn a_missing_item_is_an_error_not_a_success() {
        let f = fixture();
        let item = f.root.join("work/item");
        let t = Target::of(&item).unwrap();
        fs::remove_dir_all(&item).unwrap();
        let e = remove(&t, Removal::Permanent, &f.home).unwrap_err();
        assert!(e.message.starts_with("item:"), "{e}");
    }

    #[test]
    fn a_folder_replaced_by_a_link_on_the_way_is_judged_by_where_it_leads() {
        let f = fixture();
        // /root/via -> /root; the item is reached through it.
        symlink(&f.root, f.root.join("via")).unwrap();
        let t = Target::of(&f.root.join("via/home")).unwrap();
        // `home` is the home folder, reached another way.
        let e = remove(&t, Removal::Permanent, &f.home).unwrap_err();
        assert!(e.message.contains("home folder"), "{e}");
        assert!(f.home.exists());
    }

    #[test]
    fn the_trash_gets_the_real_location_once_everything_checks_out() {
        let f = fixture();
        let item = f.root.join("work/item");
        let t = Target::of(&item).unwrap();
        let seen = Cell::new(None);
        let m = MountTable::default();
        remove_with(&t, Removal::Trash, &f.home, &m, |p| {
            seen.set(Some(p.to_path_buf()));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.take(), Some(item.clone()));
        assert!(item.exists(), "the trash step is the closure's job");
    }

    const CHILD: &str = "DEEPSPACE_TRASH_TEST_CHILD";

    /// Runs `child_trash` in a child process whose trash is inside a
    /// temporary folder, so the real trash is never touched.
    #[test]
    fn items_go_to_the_freedesktop_trash() {
        let d = tempfile::tempdir().unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "remove::tests::child_trash",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, d.path())
            .env("HOME", d.path().join("home"))
            .env("XDG_DATA_HOME", d.path().join("data"))
            .env_remove("XDG_DATA_DIRS")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{text}");
        assert!(
            text.contains("1 passed"),
            "the child test did not run: {text}"
        );
    }

    #[test]
    fn child_trash() {
        let Some(base) = std::env::var_os(CHILD).map(PathBuf::from) else {
            return;
        };
        // Refuse to run anywhere but in the sandbox the parent made.
        assert_eq!(
            std::env::var_os("XDG_DATA_HOME"),
            Some(base.join("data").into())
        );
        assert_eq!(std::env::var_os("HOME"), Some(base.join("home").into()));
        let base = base.canonicalize().unwrap();
        let (work, home) = (base.join("work"), base.join("home"));
        fs::create_dir_all(work.join("item/sub")).unwrap();
        fs::create_dir_all(work.join("keepdir")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(work.join("item/sub/f"), "payload").unwrap();
        fs::write(work.join("keepdir/k"), "k").unwrap();
        symlink(work.join("keepdir"), work.join("link")).unwrap();

        remove(
            &Target::of(&work.join("item")).unwrap(),
            Removal::Trash,
            &home,
        )
        .unwrap();
        assert!(!work.join("item").exists());
        let trashed = base.join("data/Trash/files/item/sub/f");
        assert_eq!(fs::read_to_string(trashed).unwrap(), "payload");
        assert!(base.join("data/Trash/info/item.trashinfo").exists());

        remove(
            &Target::of(&work.join("link")).unwrap(),
            Removal::Trash,
            &home,
        )
        .unwrap();
        assert!(fs::symlink_metadata(work.join("link")).is_err());
        assert!(work.join("keepdir/k").exists(), "only the link goes");
        assert!(fs::symlink_metadata(base.join("data/Trash/files/link"))
            .unwrap()
            .is_symlink());
    }
}
