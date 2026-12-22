//! Things that are safe to remove to free space: build output, caches, old
//! downloads and trash. Every match is a folder or file in the scanned tree;
//! nothing is read from disk except `CACHEDIR.TAG` signatures and the mode of
//! a shared `.Trash` folder.

use crate::cleanup_linux::{editor_caches, flatpak_leftovers, system_caches, SystemFacts};
use crate::event::NodeKind;
use crate::rmtree::{TRASH_PARTS, TRASH_SIZES};
use crate::tree::{NodeId, Tree, ROOT};
use crate::SizeMode;
use std::collections::HashSet;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Declared order is the order of the list, and the order that wins when
/// one folder fits two kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CleanupKind {
    Trash,
    PackageCache,
    AppCache,
    EditorCache,
    FlatpakLeftover,
    OldDownloads,
    Build,
    SystemCache,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupItem {
    pub id: NodeId,
    pub kind: CleanupKind,
    pub reason: &'static str,
    /// What to show in place of the folder's own name, when that name alone
    /// (`Cache`) does not say which app it belongs to.
    pub title: Option<String>,
}

/// Where the user's own folders are. Items are only found inside the scanned
/// tree, so a folder outside it simply yields nothing.
#[derive(Clone, Debug)]
pub struct CleanupDirs {
    pub home: PathBuf,
    /// `~/.cache` or `$XDG_CACHE_HOME`.
    pub cache: PathBuf,
    /// `~/.local/share` or `$XDG_DATA_HOME`; its `Trash` is the user's trash.
    pub data: PathBuf,
    pub downloads: Option<PathBuf>,
    /// `~/.cargo` or `$CARGO_HOME`.
    pub cargo: PathBuf,
    pub uid: u32,
    /// The system's top folder: `/`.
    pub root: PathBuf,
    /// What the machine has; see [`SystemFacts::gather`].
    pub facts: SystemFacts,
}

impl CleanupDirs {
    /// The usual places under `home`.
    pub fn for_home(home: &Path, uid: u32) -> CleanupDirs {
        CleanupDirs {
            home: home.to_path_buf(),
            cache: home.join(".cache"),
            data: home.join(".local/share"),
            downloads: Some(home.join("Downloads")),
            cargo: home.join(".cargo"),
            uid,
            root: PathBuf::from("/"),
            facts: SystemFacts::default(),
        }
    }

    /// The same folders with the machine's facts read from disk. Slow:
    /// call from a worker thread.
    pub fn gathered(mut self) -> CleanupDirs {
        self.facts = SystemFacts::gather(&self);
        self
    }

    /// Honors `XDG_CACHE_HOME`, `XDG_DATA_HOME`, `CARGO_HOME` and the
    /// Downloads folder named in `user-dirs.dirs`. The system
    /// folders (`/var`, `/boot`) are looked for under `DEEPSPACE_ROOT` when it
    /// is set, so a stand-in tree can be checked without the real system.
    pub fn from_env(home: &Path) -> CleanupDirs {
        // SAFETY: getuid has no preconditions.
        let mut d = CleanupDirs::for_home(home, unsafe { libc::getuid() });
        let var = |name| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        d.cache = var("XDG_CACHE_HOME").unwrap_or(d.cache);
        d.data = var("XDG_DATA_HOME").unwrap_or(d.data);
        d.cargo = var("CARGO_HOME").unwrap_or(d.cargo);
        d.root = var("DEEPSPACE_ROOT").unwrap_or(d.root);
        let config = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let user_dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
        d.downloads = downloads_dir(&user_dirs, home);
        d
    }
}

/// The Downloads folder `user-dirs.dirs` names, else `~/Downloads`. A value
/// equal to the home folder means there is none.
fn downloads_dir(user_dirs: &str, home: &Path) -> Option<PathBuf> {
    let named = user_dirs.lines().rev().find_map(|line| {
        let value = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?;
        let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
        let mut chars = value.chars();
        let mut plain = String::new();
        while let Some(c) = chars.next() {
            plain.push(if c == '\\' { chars.next()? } else { c });
        }
        match plain.strip_prefix("$HOME") {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                Some(home.join(rest.trim_start_matches('/')))
            }
            _ => Some(PathBuf::from(plain)).filter(|p| p.is_absolute()),
        }
    });
    let dir: PathBuf = named
        .unwrap_or_else(|| home.join("Downloads"))
        .components()
        .collect();
    (dir != home).then_some(dir)
}

const DAY: u64 = 86_400;
const OLD_DOWNLOAD_DAYS: u64 = 90;
const CACHEDIR_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Items that can be removed, grouped by kind, biggest first within a kind.
/// `now` is seconds since 1970. No item lies inside another.
pub fn cleanup(tree: &Tree, dirs: &CleanupDirs, now: u64) -> Vec<CleanupItem> {
    let mut found: Vec<CleanupItem> = Vec::new();
    package_caches(tree, dirs, &mut found);
    app_caches(tree, dirs, &mut found);
    editor_caches(tree, dirs, &mut found);
    flatpak_leftovers(tree, dirs, &mut found);
    system_caches(tree, dirs, now, &mut found);
    old_downloads(tree, dirs, now, &mut found);
    trash(tree, dirs, &mut found);
    builds(tree, dirs, &mut found);

    // Outer items first; at one depth the kind order decides.
    let depth = |id| tree.ancestors(id).count();
    found.sort_by_key(|i| (depth(i.id), i.kind, i.id));
    let mut kept: Vec<CleanupItem> = Vec::new();
    let mut kept_ids: HashSet<NodeId> = HashSet::new();
    for item in found {
        if tree.ancestors(item.id).any(|a| kept_ids.contains(&a)) {
            continue;
        }
        kept_ids.insert(item.id);
        kept.push(item);
    }
    let size = |i: &CleanupItem| tree.size(i.id, SizeMode::Allocated);
    kept.sort_by(|a, b| {
        (a.kind, std::cmp::Reverse(size(a)), a.id).cmp(&(b.kind, std::cmp::Reverse(size(b)), b.id))
    });
    kept
}

/// For an item of a folder whose things are offered by age (downloads and
/// `/var/tmp`), the newest date the scan saw in it. Removal compares the
/// disk against this; see [`crate::Target::newest`].
pub fn age_checked(tree: &Tree, dirs: &CleanupDirs, id: NodeId) -> Option<u64> {
    let path = tree.path(id);
    let parent = path.parent()?;
    let by_age =
        dirs.downloads.as_deref() == Some(parent) || parent == dirs.root.join("var/tmp").as_path();
    by_age.then(|| newest_mtime(tree, id))
}

fn dir_at(tree: &Tree, path: &Path) -> Option<NodeId> {
    tree.find(path).filter(|&id| tree.kind(id) == NodeKind::Dir)
}

fn named_child(tree: &Tree, dir: NodeId, name: &str) -> Option<NodeId> {
    tree.children(dir).find(|&c| tree.name(c) == name)
}

fn package_caches(tree: &Tree, dirs: &CleanupDirs, out: &mut Vec<CleanupItem>) {
    let list: [(PathBuf, &'static str); 6] = [
        (dirs.cargo.join("registry"), "Downloaded Rust crates"),
        (dirs.home.join(".npm/_cacache"), "npm download cache"),
        (dirs.home.join(".gradle/caches"), "Gradle cache"),
        (dirs.cache.join("pip"), "pip download cache"),
        (dirs.cache.join("uv"), "uv download cache"),
        (dirs.home.join("go/pkg/mod"), "Downloaded Go modules"),
    ];
    for (path, reason) in list {
        if let Some(id) = dir_at(tree, &path) {
            out.push(CleanupItem {
                id,
                kind: CleanupKind::PackageCache,
                reason,
                title: None,
            });
        }
    }
}

/// `~/.cache` and each Flatpak app's `cache` folder.
fn app_cache_dirs(tree: &Tree, dirs: &CleanupDirs) -> Vec<NodeId> {
    let mut v: Vec<NodeId> = dir_at(tree, &dirs.cache).into_iter().collect();
    if let Some(apps) = dir_at(tree, &dirs.home.join(".var/app")) {
        for app in tree
            .children(apps)
            .filter(|&a| tree.kind(a) == NodeKind::Dir)
        {
            v.extend(named_child(tree, app, "cache").filter(|&c| tree.kind(c) == NodeKind::Dir));
        }
    }
    v
}

fn app_caches(tree: &Tree, dirs: &CleanupDirs, out: &mut Vec<CleanupItem>) {
    for dir in app_cache_dirs(tree, dirs) {
        // The folder's own tag is not a cache.
        let entries = tree
            .children(dir)
            .filter(|&c| tree.name(c) != "CACHEDIR.TAG");
        out.extend(entries.map(|id| CleanupItem {
            id,
            kind: CleanupKind::AppCache,
            reason: "App cache, rebuilt when needed",
            title: None,
        }));
    }
}

/// The newest modification time of an item and everything inside it. A
/// folder the scan could not read counts as just changed.
pub(crate) fn newest_mtime(tree: &Tree, id: NodeId) -> u64 {
    let mut newest = 0;
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        if tree.is_unreadable(n) {
            return u64::MAX;
        }
        newest = newest.max(tree.mtime(n));
        stack.extend(tree.children(n));
    }
    newest
}

fn old_downloads(tree: &Tree, dirs: &CleanupDirs, now: u64, out: &mut Vec<CleanupItem>) {
    let Some(dir) = dirs.downloads.as_deref().and_then(|d| dir_at(tree, d)) else {
        return;
    };
    let limit = OLD_DOWNLOAD_DAYS * DAY;
    out.extend(
        tree.children(dir)
            .filter(|&id| now.saturating_sub(newest_mtime(tree, id)) >= limit)
            .map(|id| CleanupItem {
                id,
                kind: CleanupKind::OldDownloads,
                reason: "Not modified for 90 days",
                title: None,
            }),
    );
}

/// What emptying the Trash folder `id` removes from the tree.
pub fn trash_contents(tree: &Tree, id: NodeId) -> Vec<NodeId> {
    let mut out: Vec<NodeId> = Vec::new();
    for part in tree.children(id) {
        let name = tree.name(part);
        if name == TRASH_SIZES {
            out.push(part);
        } else if tree.kind(part) == NodeKind::Dir && TRASH_PARTS.iter().any(|p| name == *p) {
            out.extend(tree.children(part));
        }
    }
    out
}

fn trash(tree: &Tree, dirs: &CleanupDirs, out: &mut Vec<CleanupItem>) {
    let mut push = |id| {
        // An emptied Trash keeps its folders; there is nothing to offer.
        if trash_contents(tree, id).is_empty() {
            return;
        }
        out.push(CleanupItem {
            id,
            kind: CleanupKind::Trash,
            reason: "Already in the trash",
            title: None,
        })
    };
    if let Some(id) = dir_at(tree, &dirs.data.join("Trash")) {
        push(id);
    }
    // Trash folders at the top of a scanned disk: `.Trash-UID`, or
    // `.Trash/UID` when `.Trash` is a sticky folder made by the system.
    if let Some(id) = named_child(tree, ROOT, &format!(".Trash-{}", dirs.uid))
        .filter(|&id| tree.kind(id) == NodeKind::Dir)
    {
        push(id);
    }
    if let Some(shared) =
        named_child(tree, ROOT, ".Trash").filter(|&id| tree.kind(id) == NodeKind::Dir)
    {
        let sticky = std::fs::symlink_metadata(tree.path(shared))
            .is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0);
        if let Some(id) = named_child(tree, shared, &dirs.uid.to_string())
            .filter(|&id| sticky && tree.kind(id) == NodeKind::Dir)
        {
            push(id);
        }
    }
}

/// What the entries of one folder say about the folder itself and the
/// folders beside it.
#[derive(Clone, Copy, Default)]
struct Markers {
    cargo_toml: bool,
    package_json: bool,
    pyvenv_cfg: bool,
    cmake_cache: bool,
    cache_tag: Option<NodeId>,
}

fn markers(tree: &Tree, dir: NodeId) -> Markers {
    let mut m = Markers::default();
    for c in tree.children(dir) {
        if tree.kind(c) != NodeKind::File {
            continue;
        }
        match tree.name(c).to_str() {
            Some("Cargo.toml") => m.cargo_toml = true,
            Some("package.json") => m.package_json = true,
            Some("pyvenv.cfg") => m.pyvenv_cfg = true,
            Some("CMakeCache.txt") => m.cmake_cache = true,
            Some("CACHEDIR.TAG") => m.cache_tag = Some(c),
            _ => {}
        }
    }
    m
}

fn build_reason(tree: &Tree, name: &str, beside: Markers, inside: Markers) -> Option<&'static str> {
    match name {
        "target" if beside.cargo_toml => return Some("Rust build output"),
        "node_modules" if beside.package_json => return Some("Node packages, restored by npm"),
        ".venv" | "venv" if inside.pyvenv_cfg => return Some("Python virtual environment"),
        "build" if inside.cmake_cache => return Some("CMake build folder"),
        _ => {}
    }
    inside
        .cache_tag
        .filter(|&tag| has_cachedir_signature(&tree.path(tag)))
        .map(|_| "Marked as a cache by CACHEDIR.TAG")
}

/// A tag counts only when it is a regular file that starts with the
/// signature from the Cache Directory Tagging specification.
fn has_cachedir_signature(path: &Path) -> bool {
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    else {
        return false;
    };
    let mut head = Vec::new();
    file.take(CACHEDIR_SIGNATURE.len() as u64)
        .read_to_end(&mut head)
        .is_ok()
        && head == CACHEDIR_SIGNATURE
}

fn builds(tree: &Tree, dirs: &CleanupDirs, out: &mut Vec<CleanupItem>) {
    // Folders the app caches and downloads live in, and everything above
    // them, are never offered whole, whatever tag they carry.
    let mut containers = app_cache_dirs(tree, dirs);
    containers.extend(dir_at(tree, &dirs.home));
    containers.extend(dirs.downloads.as_deref().and_then(|d| dir_at(tree, d)));
    let protected: HashSet<NodeId> = containers
        .into_iter()
        .flat_map(|c| tree.ancestors(c))
        .collect();

    let mut stack = vec![(ROOT, Markers::default())];
    while let Some((dir, beside)) = stack.pop() {
        let inside = markers(tree, dir);
        let reason = (dir != ROOT && !protected.contains(&dir))
            .then(|| tree.name(dir).to_str())
            .flatten()
            .and_then(|name| build_reason(tree, name, beside, inside));
        if let Some(reason) = reason {
            out.push(CleanupItem {
                id: dir,
                kind: CleanupKind::Build,
                reason,
                title: None,
            });
            continue;
        }
        stack.extend(
            tree.children(dir)
                .filter(|&c| tree.kind(c) == NodeKind::Dir)
                .map(|c| (c, inside)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Walk, WalkOptions};
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::{Duration, UNIX_EPOCH};

    const NOW: u64 = 2_000_000_000;
    const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# made-up cache\n";
    const UID: u32 = 4242;

    fn write(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn age(root: &Path, rel: &str, days: u64) {
        let f = fs::File::open(root.join(rel)).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(NOW - days * DAY))
            .unwrap();
    }

    /// Scans `scan_root` and returns (relative path, kind) of every item,
    /// sorted.
    fn run(scan_root: &Path, home: &Path) -> Vec<(String, CleanupKind)> {
        let mut w = Walk::start(scan_root, WalkOptions::default()).unwrap();
        w.wait();
        let tree = w.tree();
        let dirs = CleanupDirs::for_home(home, UID);
        let items = cleanup(&tree, &dirs, NOW);
        let mut v: Vec<_> = items
            .iter()
            .map(|i| {
                let p = tree.path(i.id);
                let rel = p
                    .strip_prefix(scan_root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                (rel, i.kind)
            })
            .collect();
        v.sort();
        v
    }

    fn has(v: &[(String, CleanupKind)], path: &str, kind: CleanupKind) -> bool {
        v.iter().any(|(p, k)| p == path && *k == kind)
    }

    #[test]
    fn build_folders_need_their_marker() {
        use CleanupKind::Build;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        // Matches.
        write(r, "rs/Cargo.toml", "");
        write(r, "rs/target/debug/x", "1234");
        write(r, "js/package.json", "{}");
        write(r, "js/node_modules/a/index.js", "x");
        write(r, "py/.venv/pyvenv.cfg", "");
        write(r, "py2/venv/pyvenv.cfg", "");
        write(r, "cm/build/CMakeCache.txt", "");
        write(r, "tagged/out/CACHEDIR.TAG", TAG);
        // Near misses: marker missing, in the wrong place, or the wrong kind.
        write(r, "nocargo/target/x", "1");
        write(r, "upper/Cargo.toml", "");
        write(r, "upper/Target/x", "1");
        write(r, "nopkg/node_modules/x", "1");
        write(r, "novenv/venv/bin/python", "1");
        write(r, "novenv/.venv/lib", "1");
        write(r, "nocmake/build/x.o", "1");
        write(r, "cm2/CMakeCache.txt", "");
        write(r, "cm2/other/x", "1");
        write(r, "wrongsig/out/CACHEDIR.TAG", "Signature: 0000\n");
        write(
            r,
            "shortsig/out/CACHEDIR.TAG",
            "Signature: 8a477f597d28d172789f068868",
        );
        write(
            r,
            "spacedsig/out/CACHEDIR.TAG",
            " Signature: 8a477f597d28d172789f06886806bc55",
        );
        write(r, "empty/out/CACHEDIR.TAG", "");
        fs::create_dir_all(r.join("dirtag/out/CACHEDIR.TAG")).unwrap();
        fs::create_dir_all(r.join("dircargo/Cargo.toml")).unwrap();
        fs::create_dir_all(r.join("dircargo/target")).unwrap();
        // A tag that is a link to a good one is not a tag.
        write(r, "real/CACHEDIR.TAG", TAG);
        fs::create_dir_all(r.join("linktag/out")).unwrap();
        symlink(
            r.join("real/CACHEDIR.TAG"),
            r.join("linktag/out/CACHEDIR.TAG"),
        )
        .unwrap();
        // A tag in the scanned folder's own top level is a folder, not an item.
        let v = run(r, r);
        let mut want: Vec<&str> = vec![
            "js/node_modules",
            "py/.venv",
            "py2/venv",
            "cm/build",
            "rs/target",
            "tagged/out",
            "real",
        ];
        want.sort();
        let got: Vec<&str> = v
            .iter()
            .map(|(p, k)| {
                assert_eq!(*k, Build);
                p.as_str()
            })
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn an_item_is_never_inside_another() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "p/Cargo.toml", "");
        write(r, "p/target/debug/deps/CACHEDIR.TAG", TAG);
        write(r, "p/target/CACHEDIR.TAG", TAG);
        write(r, "p/target/pkg/Cargo.toml", "");
        write(r, "p/target/pkg/target/x", "1");
        write(r, "js/package.json", "{}");
        write(r, "js/node_modules/dep/package.json", "{}");
        write(r, "js/node_modules/dep/node_modules/x", "1");
        let v = run(r, r);
        assert_eq!(
            v,
            [
                ("js/node_modules".to_string(), CleanupKind::Build),
                ("p/target".to_string(), CleanupKind::Build)
            ]
        );
    }

    #[test]
    fn app_caches_are_the_entries_of_the_cache_folders() {
        use CleanupKind::AppCache;
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        write(h, ".cache/appA/f", "1");
        write(h, ".cache/appB/CACHEDIR.TAG", TAG);
        write(h, ".cache/loose.db", "1");
        write(h, ".cache/proj/Cargo.toml", "");
        write(h, ".cache/proj/target/x", "1");
        write(h, ".cache/CACHEDIR.TAG", TAG);
        write(h, ".var/app/org.example.App/cache/c1", "1");
        write(h, ".var/app/org.example.App/cache/sub/c2", "1");
        write(h, ".var/app/org.example.App/data/keep", "1");
        write(h, ".var/app/org.example.App/config/keep", "1");
        write(h, ".var/other/cache/nope", "1");
        write(h, ".config/appC/settings", "1");
        let v = run(h, h);
        let got: Vec<&str> = v.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            got,
            [
                ".cache/appA",
                ".cache/appB",
                ".cache/loose.db",
                ".cache/proj",
                ".var/app/org.example.App/cache/c1",
                ".var/app/org.example.App/cache/sub",
            ]
        );
        assert!(v.iter().all(|(_, k)| *k == AppCache));
    }

    #[test]
    fn package_caches_win_over_app_caches_and_only_exact_folders_match() {
        use CleanupKind::{AppCache, PackageCache};
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        write(h, ".cargo/registry/cache/c.crate", "1");
        write(h, ".cargo/bin/tool", "1");
        write(h, ".npm/_cacache/x", "1");
        write(h, ".npm/_logs/log", "1");
        write(h, ".gradle/caches/g", "1");
        write(h, ".gradle/wrapper/w", "1");
        write(h, ".cache/pip/p", "1");
        write(h, ".cache/uv/u", "1");
        write(h, ".cache/pipx/other", "1");
        write(h, "go/pkg/mod/m", "1");
        write(h, "go/src/mine.go", "1");
        let v = run(h, h);
        for p in [
            ".cargo/registry",
            ".npm/_cacache",
            ".gradle/caches",
            ".cache/pip",
            ".cache/uv",
            "go/pkg/mod",
        ] {
            assert!(has(&v, p, PackageCache), "{p} in {v:?}");
        }
        assert!(has(&v, ".cache/pipx", AppCache));
        assert_eq!(v.len(), 7, "{v:?}");
    }

    #[test]
    fn downloads_are_old_from_90_days() {
        use CleanupKind::OldDownloads;
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        write(h, "Downloads/old.iso", "1");
        write(h, "Downloads/exact.bin", "1");
        write(h, "Downloads/almost.bin", "1");
        write(h, "Downloads/fresh.zip", "1");
        write(h, "Downloads/olddir/f", "1");
        write(h, "Documents/ancient.txt", "1");
        age(h, "Downloads/old.iso", 400);
        age(h, "Downloads/exact.bin", 90);
        age(h, "Downloads/almost.bin", 89);
        age(h, "Downloads/fresh.zip", 1);
        age(h, "Downloads/olddir", 120);
        age(h, "Downloads", 1000);
        age(h, "Documents/ancient.txt", 1000);
        let v = run(h, h);
        assert_eq!(
            v,
            [
                ("Downloads/exact.bin".to_string(), OldDownloads),
                ("Downloads/old.iso".to_string(), OldDownloads),
                ("Downloads/olddir".to_string(), OldDownloads),
            ]
        );
    }

    #[test]
    fn a_download_folder_is_as_new_as_the_newest_thing_inside_it() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        write(h, "Downloads/edited/a/b/notes.txt", "1");
        write(h, "Downloads/untouched/a/b/notes.txt", "1");
        for (rel, days) in [("edited", 400), ("untouched", 400)] {
            for p in ["a/b/notes.txt", "a/b", "a", ""] {
                age(h, &format!("Downloads/{rel}/{p}"), days);
            }
        }
        age(h, "Downloads/edited/a/b/notes.txt", 2);
        assert_eq!(
            run(h, h),
            [("Downloads/untouched".to_string(), CleanupKind::OldDownloads)]
        );
    }

    #[test]
    fn only_things_offered_by_age_are_rechecked_for_age() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        for rel in ["Downloads/f/deep", "var/tmp/t", ".cache/c"] {
            write(h, rel, "1");
        }
        age(h, "Downloads/f/deep", 100);
        age(h, "Downloads/f", 200);
        let mut w = Walk::start(h, WalkOptions::default()).unwrap();
        w.wait();
        let tree = w.tree();
        let mut dirs = CleanupDirs::for_home(h, UID);
        dirs.root = h.to_path_buf();
        let of = |rel: &str| age_checked(&tree, &dirs, tree.find(&h.join(rel)).unwrap());
        assert_eq!(of("Downloads/f"), Some(NOW - 100 * DAY));
        assert!(of("var/tmp/t").is_some());
        assert_eq!(of(".cache/c"), None);
        assert_eq!(of("Downloads"), None);
        assert_eq!(of("Downloads/f/deep"), None);
    }

    #[test]
    fn the_downloads_folder_follows_user_dirs() {
        let home = Path::new("/home/u");
        let of = |text: &str| downloads_dir(text, home);
        let at = |p: &str| Some(PathBuf::from(p));
        assert_eq!(of(""), at("/home/u/Downloads"));
        assert_eq!(
            of("# x\nXDG_DESKTOP_DIR=\"$HOME/Desk\"\nXDG_DOWNLOAD_DIR=\"$HOME/Incoming\"\n"),
            at("/home/u/Incoming")
        );
        assert_eq!(of("XDG_DOWNLOAD_DIR=\"/data/dl/\""), at("/data/dl"));
        assert_eq!(
            of("XDG_DOWNLOAD_DIR=\"$HOME/a \\\"b\\\"\""),
            at("/home/u/a \"b\"")
        );
        assert_eq!(of("XDG_DOWNLOAD_DIR=\"$HOME\""), None);
        assert_eq!(of("XDG_DOWNLOAD_DIR=\"$HOME/\""), None);
        assert_eq!(of("XDG_DOWNLOAD_DIR=\"/home/u\""), None);
        for unusable in ["relative", "$HOMEX/y", ""] {
            let line = format!("XDG_DOWNLOAD_DIR=\"{unusable}\"");
            assert_eq!(of(&line), at("/home/u/Downloads"), "{unusable}");
        }
        assert_eq!(of("#XDG_DOWNLOAD_DIR=\"/no\""), at("/home/u/Downloads"));
    }

    #[test]
    fn no_downloads_folder_is_fine() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "x", "1");
        let mut w = Walk::start(d.path(), WalkOptions::default()).unwrap();
        w.wait();
        let mut dirs = CleanupDirs::for_home(d.path(), UID);
        dirs.downloads = None;
        assert!(cleanup(&w.tree(), &dirs, NOW).is_empty());
    }

    #[test]
    fn trash_in_the_home_and_on_the_scanned_disk() {
        use CleanupKind::Trash;
        let d = tempfile::tempdir().unwrap();
        let (home, disk) = (d.path().join("home"), d.path().join("disk"));
        write(&home, ".local/share/Trash/files/a", "1");
        write(&home, ".local/share/Trash/info/a.trashinfo", "1");
        write(&home, ".local/share/Other/keep", "1");
        write(&disk, ".Trash-4242/files/b", "1");
        write(&disk, ".Trash-4243/files/c", "1");
        write(&disk, ".Trash/4242/files/d", "1");
        write(&disk, ".Trash/4243/files/e", "1");
        fs::set_permissions(disk.join(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
        let v = run(&home, &home);
        assert_eq!(v, [(".local/share/Trash".to_string(), Trash)]);
        let v = run(&disk, &home);
        assert_eq!(
            v,
            [
                (".Trash-4242".to_string(), Trash),
                (".Trash/4242".to_string(), Trash)
            ]
        );
    }

    #[test]
    fn an_emptied_trash_is_not_offered() {
        let d = tempfile::tempdir().unwrap();
        for p in [".local/share/Trash/files", ".local/share/Trash/info"] {
            fs::create_dir_all(d.path().join(p)).unwrap();
        }
        assert!(run(d.path(), d.path()).is_empty());
    }

    #[test]
    fn a_shared_trash_folder_without_the_sticky_bit_is_ignored() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), ".Trash/4242/files/d", "1");
        fs::set_permissions(d.path().join(".Trash"), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(run(d.path(), d.path()).is_empty());
    }

    #[test]
    fn the_home_folder_and_its_cache_folder_are_never_items_even_when_tagged() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path().join("h");
        write(&h, "CACHEDIR.TAG", TAG);
        write(&h, ".cache/CACHEDIR.TAG", TAG);
        write(&h, ".cache/a/f", "1");
        write(&h, "Downloads/CACHEDIR.TAG", TAG);
        write(&h, "Downloads/f", "1");
        age(&h, "Downloads/f", 100);
        age(&h, "Downloads/CACHEDIR.TAG", 1);
        let v = run(d.path(), &h);
        assert_eq!(
            v,
            [
                ("h/.cache/a".to_string(), CleanupKind::AppCache),
                ("h/Downloads/f".to_string(), CleanupKind::OldDownloads),
            ]
        );
    }

    #[test]
    fn removed_items_are_not_offered_and_a_tree_without_the_folders_yields_nothing() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "p/Cargo.toml", "");
        write(r, "p/target/x", "1");
        write(r, "q/Cargo.toml", "");
        write(r, "q/target/x", "1");
        let mut w = Walk::start(r, WalkOptions::default()).unwrap();
        w.wait();
        let dirs = CleanupDirs::for_home(Path::new("/nonexistent-home"), UID);
        let mut tree = w.tree_mut();
        assert_eq!(cleanup(&tree, &dirs, NOW).len(), 2);
        let q = tree.find(&r.join("q/target")).unwrap();
        tree.remove(q);
        let items = cleanup(&tree, &dirs, NOW);
        assert_eq!(items.len(), 1);
        assert_eq!(tree.path(items[0].id), r.join("p/target"));
    }

    #[test]
    fn items_are_grouped_by_kind_and_biggest_first() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        write(h, ".cache/small", "1");
        write(h, ".cache/big", &"x".repeat(100_000));
        write(h, ".cargo/registry/c", "1");
        write(h, "p/Cargo.toml", "");
        write(h, "p/target/x", "1");
        let v = run(h, h);
        let mut w = Walk::start(h, WalkOptions::default()).unwrap();
        w.wait();
        let tree = w.tree();
        let items = cleanup(&tree, &CleanupDirs::for_home(h, UID), NOW);
        let order: Vec<_> = items
            .iter()
            .map(|i| (tree.name(i.id).to_str().unwrap().to_string(), i.kind))
            .collect();
        assert_eq!(
            order,
            [
                ("registry".to_string(), CleanupKind::PackageCache),
                ("big".to_string(), CleanupKind::AppCache),
                ("small".to_string(), CleanupKind::AppCache),
                ("target".to_string(), CleanupKind::Build),
            ]
        );
        assert_eq!(v.len(), 4);
    }
}
