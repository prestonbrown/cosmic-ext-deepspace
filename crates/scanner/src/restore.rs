//! Putting back what [`crate::remove()`] moved to the Trash.
//!
//! The item is found in the Trash by its device and inode, which a move to
//! the Trash keeps, and by the path its info file names. Nothing at the old
//! path is ever replaced; when it can't go back it stays in the Trash.

use crate::fs_filter::MountTable;
use crate::remove::{data_home, resolve, Target};
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Moves `target` from the Trash to where it was. The error is for the user.
pub fn restore(target: &Target, home: &Path) -> Result<(), String> {
    let mounts =
        MountTable::from_proc().map_err(|_| "Could not read the list of mounted disks")?;
    let mut trashes = vec![data_home(home).join("Trash")];
    if let Some(top) = mounts.mount_of(&target.path) {
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        trashes.push(top.join(".Trash").join(uid.to_string()));
        trashes.push(top.join(format!(".Trash-{uid}")));
    }
    restore_from(&trashes, target)
}

fn restore_from(trashes: &[PathBuf], target: &Target) -> Result<(), String> {
    let shown = target
        .path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let gone = || format!("{shown}: its folder is gone; it is still in the Trash");
    let (parent, name) = resolve(&target.path).map_err(|_| gone())?;
    let back = parent.join(&name);
    if !parent.is_dir() {
        return Err(gone());
    }
    let Some((held, info)) = trashes.iter().find_map(|t| find(t, &back, target)) else {
        return Err(format!("{shown}: it is no longer in the Trash"));
    };
    move_new(&held, &back).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => {
            format!("{shown}: something else is there now; it is still in the Trash")
        }
        _ => format!("{shown}: it could not be put back; it is still in the Trash"),
    })?;
    // An info file left behind describes nothing and is ignored by file managers.
    let _ = std::fs::remove_file(info);
    Ok(())
}

/// The item in `trash` that is `target`, with its info file.
fn find(trash: &Path, back: &Path, target: &Target) -> Option<(PathBuf, PathBuf)> {
    std::fs::read_dir(trash.join("files"))
        .ok()?
        .flatten()
        .find_map(|entry| {
            let held = entry.path();
            let md = std::fs::symlink_metadata(&held).ok()?;
            if (md.dev(), md.ino()) != (target.dev, target.ino) {
                return None;
            }
            let mut info_name = entry.file_name();
            info_name.push(".trashinfo");
            let info = trash.join("info").join(info_name);
            let text = std::fs::read(&info).ok()?;
            let from = info_path(&text)?;
            // A disk's own Trash names paths from the top of the disk.
            let same = if from.is_absolute() {
                from == back
            } else {
                back.ends_with(&from)
            };
            same.then_some((held, info))
        })
}

/// The `Path` line of an info file, percent-decoded.
fn info_path(text: &[u8]) -> Option<PathBuf> {
    let line = text
        .split(|&b| b == b'\n')
        .find_map(|l| l.strip_prefix(b"Path="))?;
    let mut out = Vec::with_capacity(line.len());
    let mut rest = line;
    while let Some((&b, tail)) = rest.split_first() {
        let hex = tail.get(..2).filter(|_| b == b'%');
        let decoded = hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match decoded {
            Some(d) => {
                out.push(d);
                rest = &tail[2..];
            }
            None => {
                out.push(b);
                rest = tail;
            }
        }
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

/// Renames `from` to `to`, failing when anything is at `to`.
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    let c = |p: &OsStr| CString::new(p.as_bytes()).map_err(io::Error::other);
    let (a, b) = (c(from.as_os_str())?, c(to.as_os_str())?);
    // SAFETY: both are valid C strings.
    let done = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if done == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    // Some file systems have no such rename; look first there.
    if !matches!(e.raw_os_error(), Some(libc::EINVAL) | Some(libc::ENOSYS)) {
        return Err(e);
    }
    match std::fs::symlink_metadata(to) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::rename(from, to),
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A Trash beside a folder, and `name` of that folder moved into it as
    /// `held`, its info file naming `path`.
    fn trashed(root: &Path, name: &str, held: &str, path: &str) -> Target {
        let from = root.join("docs").join(name);
        fs::create_dir_all(from.parent().unwrap()).unwrap();
        if !from.exists() {
            fs::write(&from, held).unwrap();
        }
        let target = Target::of(&from).unwrap();
        let trash = root.join("Trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        fs::rename(&from, trash.join("files").join(held)).unwrap();
        fs::write(
            trash.join("info").join(format!("{held}.trashinfo")),
            format!("[Trash Info]\nPath={path}\nDeletionDate=2026-01-01T00:00:00\n"),
        )
        .unwrap();
        target
    }

    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        (d, root)
    }

    #[test]
    fn the_item_goes_back_under_its_own_name() {
        let (_d, root) = scratch();
        let back = root.join("docs/a b.txt");
        let path = back.display().to_string().replace(' ', "%20");
        let t = trashed(&root, "a b.txt", "a b.2.txt", &path);
        restore_from(&[root.join("none"), root.join("Trash")], &t).unwrap();
        assert_eq!(fs::read_to_string(&back).unwrap(), "a b.2.txt");
        assert!(!root.join("Trash/files/a b.2.txt").exists());
        assert!(!root.join("Trash/info/a b.2.txt.trashinfo").exists());
    }

    #[test]
    fn a_disks_own_trash_names_the_path_from_its_top() {
        let (_d, root) = scratch();
        let t = trashed(&root, "n", "n", "docs/n");
        restore_from(&[root.join("Trash")], &t).unwrap();
        assert!(root.join("docs/n").is_file());
    }

    #[test]
    fn what_took_its_place_is_not_replaced() {
        let (_d, root) = scratch();
        let back = root.join("docs/n");
        let t = trashed(&root, "n", "old", back.to_str().unwrap());
        for make_dir in [false, true] {
            if make_dir {
                fs::remove_file(&back).unwrap();
                fs::create_dir(&back).unwrap();
            } else {
                fs::write(&back, "new").unwrap();
            }
            let e = restore_from(&[root.join("Trash")], &t).unwrap_err();
            assert!(e.contains("something else is there now"), "{e}");
            assert!(root.join("Trash/files/old").is_file());
            assert!(root.join("Trash/info/old.trashinfo").is_file());
        }
    }

    #[test]
    fn a_missing_folder_is_not_made_again() {
        let (_d, root) = scratch();
        let back = root.join("docs/n");
        let t = trashed(&root, "n", "n", back.to_str().unwrap());
        fs::remove_dir(root.join("docs")).unwrap();
        let e = restore_from(&[root.join("Trash")], &t).unwrap_err();
        assert!(e.contains("its folder is gone"), "{e}");
        assert!(!root.join("docs").exists());
        assert!(root.join("Trash/files/n").is_file());
    }

    #[test]
    fn another_item_in_the_trash_is_left_there() {
        let (_d, root) = scratch();
        let back = root.join("docs/n");
        let first = trashed(&root, "n", "n", back.to_str().unwrap());
        let second = trashed(&root, "n", "n.2", back.to_str().unwrap());
        restore_from(&[root.join("Trash")], &second).unwrap();
        assert_eq!(fs::read_to_string(&back).unwrap(), "n.2");
        assert!(root.join("Trash/files/n").is_file());
        // The same inode under another path is not this item either.
        let elsewhere = Target {
            path: root.join("docs/other"),
            ..first
        };
        let e = restore_from(&[root.join("Trash")], &elsewhere).unwrap_err();
        assert!(e.contains("no longer in the Trash"), "{e}");
        assert!(!root.join("docs/other").exists());
    }
}
