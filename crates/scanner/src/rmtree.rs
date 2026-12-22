//! Removing a folder tree through directory file descriptors.
//!
//! Every step is relative to a descriptor that was opened without following
//! links, so swapping a folder for a symlink while the removal runs cannot
//! lead it outside the target. A symlink is only ever unlinked, never
//! entered, and a folder on another device is never entered.

use crate::event::NodeKind;
use std::ffi::{CStr, CString, OsStr};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

/// Deepest nesting removed; each level holds one open descriptor.
const MAX_DEPTH: usize = 4000;

/// What an item was when it was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub dev: u64,
    pub ino: u64,
    pub kind: NodeKind,
}

/// A file as the scan saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileState {
    /// Zero for a further hard link to a file the scan already counted.
    pub size: u64,
    /// In the seconds the scan tree stores.
    pub mtime: u64,
}

/// What an item has to be to be removed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Expect {
    pub id: Identity,
    pub file: Option<FileState>,
}

impl Expect {
    fn check(&self, st: &libc::stat) -> io::Result<()> {
        if identity(st) != self.id {
            return Err(changed());
        }
        let Some(seen) = self.file.filter(|_| self.id.kind == NodeKind::File) else {
            return Ok(());
        };
        let size = u64::try_from(st.st_size).unwrap_or(0);
        let counted_elsewhere = seen.size == 0 && st.st_nlink > 1;
        if mtime_of(st) != seen.mtime || (size != seen.size && !counted_elsewhere) {
            return Err(io::Error::other("it changed since the scan; scan again"));
        }
        Ok(())
    }
}

/// Modification time in the seconds the scan tree stores.
// The field's width differs between targets.
#[allow(clippy::unnecessary_cast)]
fn mtime_of(st: &libc::stat) -> u64 {
    (st.st_mtime as i64).clamp(0, i64::from(u32::MAX)) as u64
}

/// Why an item was not removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// For the user.
    pub message: String,
    /// Every error behind it was a lack of permission, so removing it with
    /// administrator rights could succeed.
    pub denied: bool,
    /// For an item checked by age of which a part was removed: the newest
    /// date in the rest. The removal itself renewed the folders' dates, so a
    /// second try has to compare against this.
    pub newest: Option<u64>,
}

impl Failure {
    pub(crate) fn of(e: &io::Error, name: &OsStr) -> Failure {
        Failure {
            message: format!("{}: {}", name.to_string_lossy(), plain(e)),
            denied: is_denied(e),
            newest: None,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure {
            message,
            denied: false,
            newest: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Failure {
        message.to_string().into()
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub(crate) fn is_denied(e: &io::Error) -> bool {
    // EPERM also comes from immutable and append-only files, which root
    // can't remove either, so it counts only through `lack_of_rights`.
    e.raw_os_error() == Some(libc::EACCES)
}

/// A sticky folder such as `/var/tmp` lets only the owner of an item, or of
/// the folder, remove it.
fn sticky_forbids(folder_mode: u32, folder_uid: u32, item_uid: u32, me: u32) -> bool {
    folder_mode & libc::S_ISVTX != 0 && me != 0 && me != item_uid && me != folder_uid
}

/// Whether the sticky bit of `folder` keeps this user from removing `item`.
fn sticky_blocks(folder: &libc::stat, item: &libc::stat) -> bool {
    // SAFETY: geteuid has no preconditions.
    let me = unsafe { libc::geteuid() };
    sticky_forbids(folder.st_mode, folder.st_uid, item.st_uid, me)
}

/// A refused removal as the lack of rights it is, when the sticky bit is
/// why: the system reports that as "not permitted" rather than "denied".
fn lack_of_rights(e: io::Error, sticky: bool) -> io::Error {
    if sticky && e.raw_os_error() == Some(libc::EPERM) {
        io::Error::from_raw_os_error(libc::EACCES)
    } else {
        e
    }
}

/// Whether the sticky bit keeps this user from removing `name` from `parent`.
pub(crate) fn kept_by_sticky(parent: &Path, name: &OsStr) -> bool {
    let check = || -> io::Result<bool> {
        let dir = open_dir_path(parent)?;
        let item = stat_at(dir.as_raw_fd(), &cstr(name)?)?;
        Ok(sticky_blocks(&fstat(dir.as_raw_fd())?, &item))
    };
    check().unwrap_or(false)
}

/// Errors in plain words, without the `(os error N)` tail.
pub(crate) fn plain(e: &io::Error) -> String {
    let s = e.to_string();
    match s.rfind(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

fn cstr(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn kind_of(mode: libc::mode_t) -> NodeKind {
    match mode & libc::S_IFMT {
        libc::S_IFDIR => NodeKind::Dir,
        libc::S_IFLNK => NodeKind::Symlink,
        _ => NodeKind::File,
    }
}

/// The field widths differ between targets.
#[allow(clippy::unnecessary_cast)]
fn identity(st: &libc::stat) -> Identity {
    Identity {
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
        kind: kind_of(st.st_mode),
    }
}

fn check(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

fn open_dir(parent: RawFd, name: &CStr) -> io::Result<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `name` is a valid C string; `parent` is an open descriptor.
    let fd = check(unsafe { libc::openat(parent, name.as_ptr(), flags) })?;
    // SAFETY: openat returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn stat_at(parent: RawFd, name: &CStr) -> io::Result<libc::stat> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: valid C string and a writable stat.
    check(unsafe {
        libc::fstatat(
            parent,
            name.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })?;
    // SAFETY: fstatat succeeded and filled the struct.
    Ok(unsafe { st.assume_init() })
}

fn fstat(fd: RawFd) -> io::Result<libc::stat> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: `fd` is open and `st` is writable.
    check(unsafe { libc::fstat(fd, st.as_mut_ptr()) })?;
    // SAFETY: fstat succeeded and filled the struct.
    Ok(unsafe { st.assume_init() })
}

/// Opens an absolute path one component at a time, refusing any symlink on
/// the way. Pass a canonical path.
pub(crate) fn open_dir_path(path: &Path) -> io::Result<OwnedFd> {
    let root = CString::new("/").expect("no NUL");
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    // SAFETY: valid C string.
    let fd = check(unsafe { libc::open(root.as_ptr(), flags) })?;
    // SAFETY: open returned a new descriptor that nothing else owns.
    let mut cur = unsafe { OwnedFd::from_raw_fd(fd) };
    for c in path.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(n) => cur = open_dir(cur.as_raw_fd(), &cstr(n)?)?,
            _ => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
        }
    }
    Ok(cur)
}

/// An error unless `name` inside the folder `parent` is still `expect`.
pub(crate) fn still_is(parent: &Path, name: &OsStr, expect: &Expect) -> io::Result<()> {
    let dir = open_dir_path(parent)?;
    expect.check(&stat_at(dir.as_raw_fd(), &cstr(name)?)?)
}

/// The newest modification times found in an item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Newest {
    pub folders: u64,
    pub others: u64,
}

impl Newest {
    pub fn any(self) -> u64 {
        self.folders.max(self.others)
    }
}

/// The newest modification times on disk of `name` inside the folder
/// `parent` and of everything in it. Links are not followed and folders on
/// another disk are not entered.
pub(crate) fn newest_mtime(parent: &Path, name: &OsStr, dev: u64) -> io::Result<Newest> {
    let dir = open_dir_path(parent)?;
    newest_at(dir.as_raw_fd(), &cstr(name)?, dev, 0)
}

fn newest_at(parent: RawFd, name: &CStr, dev: u64, depth: usize) -> io::Result<Newest> {
    let st = stat_at(parent, name)?;
    let mut newest = Newest::default();
    let id = identity(&st);
    if id.kind != NodeKind::Dir {
        newest.others = mtime_of(&st);
        return Ok(newest);
    }
    newest.folders = mtime_of(&st);
    if id.dev == dev {
        if depth >= MAX_DEPTH {
            return Err(io::Error::other("folders are nested too deeply"));
        }
        let dir = open_dir(parent, name)?;
        for child in list(&dir)? {
            let inside = newest_at(dir.as_raw_fd(), &child, dev, depth + 1)?;
            newest.folders = newest.folders.max(inside.folders);
            newest.others = newest.others.max(inside.others);
        }
    }
    Ok(newest)
}

/// Removes `name` inside the folder `parent` (a canonical path) if it is
/// still `expect`. The message names what could not be removed and why.
pub(crate) fn remove_checked(parent: &Path, name: &OsStr, expect: &Expect) -> Result<(), Failure> {
    let dir = open_dir_path(parent).map_err(|e| Failure::of(&e, name))?;
    let cname = cstr(name).map_err(|e| Failure::of(&e, name))?;
    let mut failures = Failures::default();
    let r = remove_entry(
        dir.as_raw_fd(),
        &cname,
        Some(expect),
        expect.id.dev,
        &mut failures,
        0,
    );
    if let Err(e) = r {
        failures.record(name, &e);
    }
    failures.into_result()
}

/// The parts of a Trash folder that hold what was thrown away.
pub(crate) const TRASH_PARTS: [&str; 3] = ["files", "info", "expunged"];
/// The cache of folder sizes beside them.
pub(crate) const TRASH_SIZES: &str = "directorysizes";

/// Empties the Trash folder `name` inside `parent`, if it is still `expect`:
/// what is in its parts goes, and the folder and the parts stay. A part that
/// is a link or on another disk is left alone.
pub(crate) fn empty_trash(parent: &Path, name: &OsStr, expect: Identity) -> Result<(), Failure> {
    let fail = |e: io::Error| Failure::of(&e, name);
    let above = open_dir_path(parent).map_err(fail)?;
    let cname = cstr(name).map_err(fail)?;
    let trash = open_dir(above.as_raw_fd(), &cname).map_err(fail)?;
    if identity(&fstat(trash.as_raw_fd()).map_err(fail)?) != expect {
        return Err(fail(changed()));
    }
    let mut failures = Failures::default();
    for part in TRASH_PARTS {
        let cpart = cstr(OsStr::new(part)).map_err(fail)?;
        let r = stat_at(trash.as_raw_fd(), &cpart).and_then(|st| {
            let id = identity(&st);
            if id.kind != NodeKind::Dir || id.dev != expect.dev {
                return Ok(());
            }
            let dir = open_dir(trash.as_raw_fd(), &cpart)?;
            for child in list(&dir)? {
                let shown = OsStr::from_bytes(child.to_bytes());
                if let Err(e) =
                    remove_entry(dir.as_raw_fd(), &child, None, expect.dev, &mut failures, 1)
                {
                    failures.record(shown, &e);
                }
            }
            Ok(())
        });
        match r {
            Err(e) if e.kind() != io::ErrorKind::NotFound => failures.record(OsStr::new(part), &e),
            _ => {}
        }
    }
    let sizes = cstr(OsStr::new(TRASH_SIZES)).map_err(fail)?;
    if let Err(e) = remove_entry(
        trash.as_raw_fd(),
        &sizes,
        None,
        expect.dev,
        &mut failures,
        1,
    ) {
        failures.record(OsStr::new(TRASH_SIZES), &e);
    }
    failures.into_result()
}

struct Failures {
    count: usize,
    first: Option<String>,
    /// No failure so far had another cause than a lack of permission.
    denied: bool,
}

impl Default for Failures {
    fn default() -> Failures {
        Failures {
            count: 0,
            first: None,
            denied: true,
        }
    }
}

impl Failures {
    fn record(&mut self, name: &OsStr, e: &io::Error) {
        self.count += 1;
        self.denied &= is_denied(e);
        self.first
            .get_or_insert_with(|| format!("{}: {}", name.to_string_lossy(), plain(e)));
    }

    fn into_result(self) -> Result<(), Failure> {
        let message = match (self.count, self.first) {
            (0, _) => return Ok(()),
            (1, Some(first)) => first,
            (n, Some(first)) => format!("{first} (and {} more)", n - 1),
            (_, None) => "Could not remove it".into(),
        };
        Err(Failure {
            message,
            denied: self.denied,
            newest: None,
        })
    }
}

fn changed() -> io::Error {
    io::Error::other("it changed since it was chosen")
}

fn remove_entry(
    parent: RawFd,
    name: &CStr,
    expect: Option<&Expect>,
    dev: u64,
    failures: &mut Failures,
    depth: usize,
) -> io::Result<()> {
    let st = match stat_at(parent, name) {
        Ok(st) => st,
        // Already gone: the goal is met.
        Err(e) if e.kind() == io::ErrorKind::NotFound && expect.is_none() => return Ok(()),
        Err(e) => return Err(e),
    };
    let id = identity(&st);
    if let Some(e) = expect {
        e.check(&st)?;
    }
    let unlink = |flags| {
        // SAFETY: valid descriptor and C string.
        let r = check(unsafe { libc::unlinkat(parent, name.as_ptr(), flags) }).map(drop);
        r.map_err(|e| {
            let sticky = fstat(parent).is_ok_and(|folder| sticky_blocks(&folder, &st));
            lack_of_rights(e, sticky)
        })
    };
    if id.kind != NodeKind::Dir {
        return unlink(0);
    }
    if id.dev != dev {
        return Err(io::Error::other("it is on another disk"));
    }
    if depth >= MAX_DEPTH {
        return Err(io::Error::other("folders are nested too deeply"));
    }
    #[cfg(test)]
    tests::before_open(name);
    let dir = open_dir(parent, name)?;
    if identity(&fstat(dir.as_raw_fd())?) != id {
        return Err(changed());
    }
    let before = failures.count;
    for child in list(&dir)? {
        let shown = OsStr::from_bytes(child.to_bytes());
        if let Err(e) = remove_entry(dir.as_raw_fd(), &child, None, dev, failures, depth + 1) {
            failures.record(shown, &e);
        }
    }
    if failures.count > before {
        // Something inside stays, so the folder cannot go.
        return Ok(());
    }
    unlink(libc::AT_REMOVEDIR)
}

/// Names inside an open folder, without `.` and `..`.
fn list(dir: &OwnedFd) -> io::Result<Vec<CString>> {
    // SAFETY: `dir` is open; dup gives the stream its own descriptor.
    let copy = check(unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) })?;
    // SAFETY: `copy` is a fresh descriptor; fdopendir takes ownership on success.
    let stream = unsafe { libc::fdopendir(copy) };
    if stream.is_null() {
        let e = io::Error::last_os_error();
        // SAFETY: fdopendir failed, so `copy` is still ours to close.
        unsafe { libc::close(copy) };
        return Err(e);
    }
    let mut names = Vec::new();
    loop {
        // SAFETY: errno is cleared so a null return can be told from the end.
        unsafe { *libc::__errno_location() = 0 };
        // SAFETY: `stream` is a live DIR.
        let ent = unsafe { libc::readdir(stream) };
        if ent.is_null() {
            let e = io::Error::last_os_error();
            // SAFETY: `stream` is live and closed once.
            unsafe { libc::closedir(stream) };
            return match e.raw_os_error() {
                Some(0) | None => Ok(names),
                _ => Err(e),
            };
        }
        // SAFETY: d_name is a NUL-terminated name inside the entry.
        let n = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        if n.to_bytes() != b"." && n.to_bytes() != b".." {
            names.push(n.to_owned());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::PathBuf;

    type Hook = Box<dyn Fn(&CStr)>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Runs the test's hook right after a folder was seen and before it is
    /// opened: the window an attacker would use.
    pub(super) fn before_open(name: &CStr) {
        HOOK.with(|h| {
            if let Some(f) = h.borrow().as_ref() {
                f(name);
            }
        });
    }

    fn id_of(p: &Path) -> Identity {
        let c = cstr(p.file_name().unwrap()).unwrap();
        let dir = open_dir_path(p.parent().unwrap()).unwrap();
        identity(&stat_at(dir.as_raw_fd(), &c).unwrap())
    }

    fn any(id: Identity) -> Expect {
        Expect { id, file: None }
    }

    fn rm(p: &Path) -> Result<(), Failure> {
        remove_checked(p.parent().unwrap(), p.file_name().unwrap(), &any(id_of(p)))
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let outside = root.join("outside");
        fs::create_dir_all(outside.join("sub")).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        fs::write(outside.join("sub/keep2.txt"), "keep").unwrap();
        let victim = root.join("victim");
        fs::create_dir_all(victim.join("a/b")).unwrap();
        fs::write(victim.join("a/b/f"), "x").unwrap();
        fs::write(victim.join("top"), "x").unwrap();
        (d, victim, outside)
    }

    fn outside_intact(outside: &Path) {
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "keep"
        );
        assert_eq!(
            fs::read_to_string(outside.join("sub/keep2.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn removes_nested_folders_and_files() {
        let (_d, victim, outside) = setup();
        rm(&victim).unwrap();
        assert!(!victim.exists());
        outside_intact(&outside);
    }

    #[test]
    fn read_only_files_and_empty_folders_go() {
        let (_d, victim, _) = setup();
        fs::set_permissions(victim.join("top"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(victim.join("a/b/f"), fs::Permissions::from_mode(0o400)).unwrap();
        fs::create_dir(victim.join("empty")).unwrap();
        rm(&victim).unwrap();
        assert!(!victim.exists());
    }

    #[test]
    fn a_symlink_to_a_folder_inside_is_unlinked_not_followed() {
        let (_d, victim, outside) = setup();
        symlink(&outside, victim.join("a/link")).unwrap();
        symlink(outside.join("keep.txt"), victim.join("filelink")).unwrap();
        symlink("/nonexistent-target", victim.join("dangling")).unwrap();
        rm(&victim).unwrap();
        assert!(!victim.exists());
        outside_intact(&outside);
    }

    #[test]
    fn a_symlink_as_the_target_removes_only_the_link() {
        let (d, _victim, outside) = setup();
        let link = d.path().canonicalize().unwrap().join("link");
        symlink(&outside, &link).unwrap();
        rm(&link).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        outside_intact(&outside);
    }

    #[test]
    fn an_item_that_was_replaced_is_not_removed() {
        let (d, victim, _) = setup();
        let expect = id_of(&victim);
        let root = d.path().canonicalize().unwrap();
        // The old folder stays alive so the new one cannot reuse its inode.
        fs::rename(&victim, root.join("moved")).unwrap();
        fs::create_dir(&victim).unwrap();
        fs::write(victim.join("new"), "new").unwrap();
        let e = remove_checked(&root, OsStr::new("victim"), &any(expect)).unwrap_err();
        assert!(e.message.contains("changed") && !e.denied, "{e}");
        assert!(victim.join("new").exists());
        assert!(root.join("moved/top").exists());
    }

    #[test]
    fn a_file_replaced_by_a_folder_of_the_same_name_is_not_removed() {
        let (d, _, _) = setup();
        let root = d.path().canonicalize().unwrap();
        fs::write(root.join("thing"), "f").unwrap();
        let expect = id_of(&root.join("thing"));
        fs::remove_file(root.join("thing")).unwrap();
        fs::create_dir(root.join("thing")).unwrap();
        fs::write(root.join("thing/x"), "x").unwrap();
        assert!(remove_checked(&root, OsStr::new("thing"), &any(expect)).is_err());
        assert!(root.join("thing/x").exists());
    }

    #[test]
    fn a_target_swapped_for_a_symlink_is_not_followed() {
        let (d, victim, outside) = setup();
        let expect = id_of(&victim);
        let root = d.path().canonicalize().unwrap();
        fs::rename(&victim, root.join("moved")).unwrap();
        symlink(&outside, &victim).unwrap();
        assert!(remove_checked(&root, OsStr::new("victim"), &any(expect)).is_err());
        outside_intact(&outside);
    }

    pub(crate) fn with_hook(f: impl Fn(&CStr) + 'static, run: impl FnOnce()) {
        HOOK.with(|h| *h.borrow_mut() = Some(Box::new(f)));
        run();
        HOOK.with(|h| *h.borrow_mut() = None);
    }

    #[test]
    fn a_folder_swapped_for_a_symlink_mid_removal_is_not_entered() {
        let (_d, victim, outside) = setup();
        let (swap, out) = (victim.join("a"), outside.clone());
        with_hook(
            move |name| {
                if name.to_bytes() == b"a" {
                    fs::rename(&swap, swap.with_file_name("a.moved")).unwrap();
                    symlink(&out, &swap).unwrap();
                }
            },
            || {
                let e = rm(&victim).unwrap_err();
                assert!(e.message.contains("a:"), "{e}");
            },
        );
        outside_intact(&outside);
        assert!(
            victim.join("a.moved/b/f").exists(),
            "the real folder was not touched"
        );
    }

    #[test]
    fn a_folder_swapped_for_another_folder_mid_removal_is_not_entered() {
        let (_d, victim, outside) = setup();
        let (swap, out) = (victim.join("a"), outside.clone());
        with_hook(
            move |name| {
                if name.to_bytes() == b"a" {
                    fs::rename(&swap, swap.with_file_name("a.moved")).unwrap();
                    fs::create_dir(&swap).unwrap();
                    fs::write(swap.join("other"), "other").unwrap();
                    let _ = &out;
                }
            },
            || assert!(rm(&victim).is_err()),
        );
        assert!(victim.join("a/other").exists());
        outside_intact(&outside);
    }

    #[test]
    fn a_folder_on_another_device_is_never_entered() {
        let (_d, victim, _) = setup();
        let dir = open_dir_path(victim.parent().unwrap()).unwrap();
        let mut f = Failures::default();
        let name = cstr(OsStr::new("victim")).unwrap();
        let wrong_dev = id_of(&victim).dev + 1;
        let r = remove_entry(dir.as_raw_fd(), &name, None, wrong_dev, &mut f, 0);
        assert!(r.unwrap_err().to_string().contains("another disk"));
        assert!(victim.join("a/b/f").exists());
    }

    #[test]
    fn a_failure_leaves_what_it_could_not_remove_and_removes_the_rest() {
        assert_ne!(
            unsafe { libc::geteuid() },
            0,
            "permission tests need a normal user"
        );
        let (_d, victim, _) = setup();
        fs::create_dir_all(victim.join("locked")).unwrap();
        fs::write(victim.join("locked/inner"), "x").unwrap();
        fs::set_permissions(victim.join("locked"), fs::Permissions::from_mode(0o555)).unwrap();
        let e = rm(&victim).unwrap_err();
        fs::set_permissions(victim.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.message, "inner: Permission denied");
        assert!(e.denied, "only permission stood in the way");
        assert!(victim.join("locked/inner").exists());
        assert!(!victim.join("a").exists(), "siblings are still removed");
        assert!(!victim.join("top").exists());
    }

    #[test]
    fn one_failure_with_another_cause_means_rights_would_not_help() {
        let mut f = Failures::default();
        f.record(OsStr::new("a"), &io::Error::from_raw_os_error(libc::EACCES));
        f.record(OsStr::new("b"), &io::Error::from_raw_os_error(libc::EACCES));
        assert!(f.into_result().unwrap_err().denied);
        // EPERM: an immutable file, which root can't remove either.
        let mut f = Failures::default();
        f.record(OsStr::new("a"), &io::Error::from_raw_os_error(libc::EACCES));
        f.record(OsStr::new("b"), &io::Error::from_raw_os_error(libc::EPERM));
        assert!(!f.into_result().unwrap_err().denied);
        let mut f = Failures::default();
        f.record(OsStr::new("a"), &io::Error::from_raw_os_error(libc::EACCES));
        f.record(OsStr::new("b"), &io::Error::from_raw_os_error(libc::EBUSY));
        let e = f.into_result().unwrap_err();
        assert!(!e.denied);
        assert_eq!(e.message, "a: Permission denied (and 1 more)");
    }

    #[test]
    fn a_sticky_folder_keeps_other_peoples_items_and_root_can_remove_them() {
        let sticky = libc::S_IFDIR | 0o1777;
        assert!(sticky_forbids(sticky, 0, 1001, 1000));
        assert!(!sticky_forbids(sticky, 0, 1000, 1000), "own item");
        assert!(!sticky_forbids(sticky, 1000, 1001, 1000), "own folder");
        assert!(!sticky_forbids(sticky, 1000, 1001, 0), "root");
        assert!(!sticky_forbids(libc::S_IFDIR | 0o777, 0, 1001, 1000));

        let refused = || io::Error::from_raw_os_error(libc::EPERM);
        assert!(is_denied(&lack_of_rights(refused(), true)));
        assert!(!is_denied(&lack_of_rights(refused(), false)), "immutable");
        let busy = io::Error::from_raw_os_error(libc::EBUSY);
        assert!(!is_denied(&lack_of_rights(busy, true)));
    }

    #[test]
    fn errors_are_plain_words() {
        let e = io::Error::from_raw_os_error(libc::EACCES);
        assert_eq!(plain(&e), "Permission denied");
    }
}
