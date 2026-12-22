//! Linux-specific cleanup sources: leftovers of removed Flatpak apps,
//! editor and browser caches outside `~/.cache`, system caches, and
//! commands the user runs themselves for things that must not be removed
//! file by file.

use crate::cleanup::{CleanupDirs, CleanupItem, CleanupKind};
use crate::event::NodeKind;
use crate::tree::{NodeId, Tree};
use crate::SizeMode;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const DAY: u64 = 86_400;
const OLD_TEMP_DAYS: u64 = 30;

/// What the machine has, read once off the UI thread. The default knows
/// nothing, so no suggestion that depends on it is made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemFacts {
    /// App ids installed through Flatpak. `None` when no install folder
    /// could be read.
    pub flatpak_installed: Option<HashSet<String>>,
    /// Names of the tools the commands need that are found in `PATH`.
    pub tools: HashSet<String>,
    /// Version of the running kernel.
    pub kernel: Option<String>,
    /// Versions with modules installed besides the running kernel.
    pub other_kernels: Vec<String>,
    /// Snap revisions that are installed but not active: (name, revision).
    pub disabled_snaps: Vec<(String, String)>,
}

const TOOLS: &[&str] = &[
    "flatpak",
    "docker",
    "podman",
    "journalctl",
    "apt",
    "apt-get",
    "snap",
];

impl SystemFacts {
    /// Reads Flatpak's install folders, `PATH`, the kernel version and the
    /// Snap and module folders. Touches disk: call from a worker thread.
    pub fn gather(dirs: &CleanupDirs) -> SystemFacts {
        let root = &dirs.root;
        let sandboxed =
            std::env::var_os("FLATPAK_ID").is_some() || root.join(".flatpak-info").exists();
        let env_dirs: Vec<PathBuf> = ["FLATPAK_USER_DIR", "FLATPAK_SYSTEM_DIR"]
            .iter()
            .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
            .filter(|p| p.is_absolute())
            .collect();
        let flatpak = flatpak_installed(root, &dirs.home, &dirs.data, sandboxed, &env_dirs);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let tools = TOOLS
            .iter()
            .filter(|t| std::env::split_paths(&path).any(|d| is_executable(&d.join(t))))
            .map(|t| t.to_string())
            .collect();
        let kernel = running_kernel();
        let other_kernels = dir_names(&root.join("usr/lib/modules"))
            .unwrap_or_default()
            .into_iter()
            .filter(|v| Some(v) != kernel.as_ref())
            .collect();
        SystemFacts {
            flatpak_installed: flatpak,
            tools,
            kernel,
            other_kernels,
            disabled_snaps: disabled_snaps(root),
        }
    }

    fn has(&self, tool: &str) -> bool {
        self.tools.contains(tool)
    }
}

/// The apps installed in every Flatpak installation: the user's, the
/// system's and those listed in `/etc/flatpak/installations.d`. `None`
/// when nothing is known to be installed, when any installation exists but
/// can't be read, or inside a Flatpak sandbox, where the host's installs
/// are out of sight.
fn flatpak_installed(
    root: &Path,
    home: &Path,
    data: &Path,
    sandboxed: bool,
    env_dirs: &[PathBuf],
) -> Option<HashSet<String>> {
    if sandboxed {
        return None;
    }
    let mut bases = vec![
        root.join("var/lib/flatpak"),
        home.join(".local/share/flatpak"),
        data.join("flatpak"),
    ];
    // An installation somebody named: if it can't be seen, what is installed
    // there is unknown.
    let mut named: Vec<PathBuf> = env_dirs
        .iter()
        .map(|p| root.join(p.strip_prefix("/").unwrap_or(p)))
        .collect();
    let conf = root.join("etc/flatpak/installations.d");
    if let Ok(entries) = std::fs::read_dir(&conf) {
        for e in entries.filter_map(Result::ok) {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "conf") {
                let text = std::fs::read_to_string(&path).ok()?;
                named.extend(
                    text.lines()
                        .filter_map(|l| l.trim().strip_prefix("Path="))
                        .map(|p| root.join(p.trim().trim_start_matches('/'))),
                );
            }
        }
    }
    bases.sort();
    bases.dedup();
    named.sort();
    named.dedup();
    let mut found: Option<HashSet<String>> = None;
    for (base, must_exist) in bases
        .into_iter()
        .map(|b| (b, false))
        .chain(named.into_iter().map(|b| (b, true)))
    {
        match std::fs::read_dir(base.join("app")) {
            Ok(entries) => {
                let names = entries.filter_map(|e| e.ok()?.file_name().into_string().ok());
                found.get_or_insert_with(HashSet::new).extend(names);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !must_exist => {}
            Err(_) => return None,
        }
    }
    found
}

fn dir_names(dir: &Path) -> Option<Vec<String>> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    v.sort();
    Some(v)
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn running_kernel() -> Option<String> {
    // SAFETY: an all-zero utsname is a valid value for uname to fill.
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: `u` is a valid, writable utsname.
    if unsafe { libc::uname(&mut u) } != 0 {
        return None;
    }
    // SAFETY: uname wrote a NUL-terminated string into `release`.
    let s = unsafe { std::ffi::CStr::from_ptr(u.release.as_ptr()) };
    Some(s.to_string_lossy().into_owned())
}

/// `/var/lib/snapd/snaps/<name>_<rev>.snap` files whose revision is not the
/// one `/snap/<name>/current` points at.
fn disabled_snaps(root: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for file in dir_names(&root.join("var/lib/snapd/snaps")).unwrap_or_default() {
        let Some((name, rev)) = file
            .strip_suffix(".snap")
            .and_then(|stem| stem.rsplit_once('_'))
        else {
            continue;
        };
        let current = std::fs::read_link(root.join("snap").join(name).join("current")).ok();
        let current = current.as_ref().and_then(|p| p.file_name());
        if current.is_some_and(|c| c != rev) {
            out.push((name.to_string(), rev.to_string()));
        }
    }
    out
}

fn dir_at(tree: &Tree, path: &Path) -> Option<NodeId> {
    tree.find(path).filter(|&id| tree.kind(id) == NodeKind::Dir)
}

fn child_dirs(tree: &Tree, dir: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    tree.children(dir)
        .filter(|&c| tree.kind(c) == NodeKind::Dir)
}

/// `~/.var/app/<id>` folders of apps that are no longer installed.
pub(crate) fn flatpak_leftovers(tree: &Tree, dirs: &CleanupDirs, out: &mut Vec<CleanupItem>) {
    let (Some(installed), Some(apps)) = (
        &dirs.facts.flatpak_installed,
        dir_at(tree, &dirs.home.join(".var/app")),
    ) else {
        return;
    };
    out.extend(
        child_dirs(tree, apps)
            .filter(|&a| !installed.contains(tree.name(a).to_string_lossy().as_ref()))
            .map(|id| CleanupItem {
                id,
                kind: CleanupKind::FlatpakLeftover,
                reason: "Data of an app that is no longer installed",
                title: Some(format!("Flatpak: {}", tree.name(id).to_string_lossy())),
            }),
    );
}

/// (folder under `~/.config`, name shown) of Chromium-family browsers:
/// caches sit in each profile.
const BROWSERS: &[(&str, &str)] = &[
    ("google-chrome", "Chrome"),
    ("chromium", "Chromium"),
    ("BraveSoftware/Brave-Browser", "Brave"),
    ("microsoft-edge", "Edge"),
];
const BROWSER_CACHES: &[&str] = &["Cache", "Code Cache", "GPUCache"];
const EDITORS: &[(&str, &str)] = &[
    ("Code", "VS Code"),
    ("Code - OSS", "Code - OSS"),
    ("Code - Insiders", "VS Code Insiders"),
    ("VSCodium", "VSCodium"),
    ("Cursor", "Cursor"),
];
const EDITOR_CACHES: &[&str] = &[
    "Cache",
    "CachedData",
    "CachedExtensionVSIXs",
    "Code Cache",
    "GPUCache",
];
const ELECTRON_APPS: &[(&str, &str)] = &[
    ("Slack", "Slack"),
    ("discord", "Discord"),
    ("Signal", "Signal"),
];
const ELECTRON_CACHES: &[&str] = &["Cache", "Code Cache", "GPUCache"];

/// Known cache folders of editors, browsers and Electron apps in
/// `~/.config` and in each Flatpak app's `config` folder, titled
/// `<app> · <folder>`. Profiles and settings are never matched.
pub(crate) fn editor_caches(tree: &Tree, dirs: &CleanupDirs, out: &mut Vec<CleanupItem>) {
    let mut configs = vec![dirs.home.join(".config")];
    if let Some(apps) = dir_at(tree, &dirs.home.join(".var/app")) {
        configs.extend(child_dirs(tree, apps).map(|a| tree.path(a).join("config")));
    }
    let mut push = |dir: Option<NodeId>, names: &[&str], app: &str, reason| {
        let Some(dir) = dir else { return };
        out.extend(
            child_dirs(tree, dir)
                .filter(|&c| names.iter().any(|n| tree.name(c) == *n))
                .map(|id| CleanupItem {
                    id,
                    kind: CleanupKind::EditorCache,
                    reason,
                    title: Some(format!("{app} · {}", tree.name(id).to_string_lossy())),
                }),
        );
    };
    for config in configs {
        for (apps, caches, reason) in [
            (EDITORS, EDITOR_CACHES, "Editor cache, rebuilt when needed"),
            (
                ELECTRON_APPS,
                ELECTRON_CACHES,
                "App cache, rebuilt when needed",
            ),
        ] {
            for (dir, app) in apps {
                push(dir_at(tree, &config.join(dir)), caches, app, reason);
            }
        }
        for (dir, app) in BROWSERS {
            let Some(b) = dir_at(tree, &config.join(dir)) else {
                continue;
            };
            let profiles = child_dirs(tree, b).filter(|&p| {
                let n = tree.name(p).to_string_lossy();
                n == "Default" || n.starts_with("Profile ")
            });
            for p in profiles {
                let shown = format!("{app} ({})", tree.name(p).to_string_lossy());
                push(
                    Some(p),
                    BROWSER_CACHES,
                    &shown,
                    "Browser cache, rebuilt when needed",
                );
            }
        }
    }
}

/// Package downloads, core dumps and old temporary files outside home.
pub(crate) fn system_caches(tree: &Tree, dirs: &CleanupDirs, now: u64, out: &mut Vec<CleanupItem>) {
    let root = &dirs.root;
    let mut push = |id, reason| {
        out.push(CleanupItem {
            id,
            kind: CleanupKind::SystemCache,
            reason,
            title: None,
        })
    };
    if let Some(d) = dir_at(tree, &root.join("var/cache/apt/archives")) {
        for f in tree.children(d).filter(|&f| {
            tree.kind(f) == NodeKind::File && tree.name(f).as_encoded_bytes().ends_with(b".deb")
        }) {
            push(f, "Downloaded package file");
        }
    }
    if let Some(d) = dir_at(tree, &root.join("var/cache/dnf")) {
        push(d, "Package manager cache");
    }
    if let Some(d) = dir_at(tree, &root.join("var/lib/systemd/coredump")) {
        for f in tree.children(d).filter(|&f| tree.kind(f) == NodeKind::File) {
            push(f, "Crash dump");
        }
    }
    if let Some(d) = dir_at(tree, &root.join("var/tmp")) {
        let limit = OLD_TEMP_DAYS * DAY;
        for c in tree.children(d).filter(|&c| {
            now.saturating_sub(newest_mtime(tree, c)) >= limit && !is_session_temp(tree.name(c))
        }) {
            push(c, "Temporary file not changed for 30 days");
        }
    }
}

/// The newest modification time of an item and everything inside it. A
/// folder the scan could not read counts as just changed.
fn newest_mtime(tree: &Tree, id: NodeId) -> u64 {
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

/// Names that running services keep in the temporary folders.
fn is_session_temp(name: &std::ffi::OsStr) -> bool {
    let n = name.to_string_lossy();
    n.starts_with('.') || n.starts_with("systemd-private-")
}

/// A thing the user runs in a terminal; the app never does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupCommand {
    pub title: &'static str,
    pub about: &'static str,
    /// One command per line.
    pub command: String,
    /// What the related folders take in the scan; `None` when unscanned.
    pub size: Option<u64>,
}

/// Commands that fit this machine: the tool is installed or the folder it
/// cleans is in the scan.
pub fn cleanup_commands(tree: &Tree, dirs: &CleanupDirs) -> Vec<CleanupCommand> {
    let f = &dirs.facts;
    let root = &dirs.root;
    let sum = |ids: Vec<NodeId>| -> Option<u64> {
        (!ids.is_empty()).then(|| ids.iter().map(|&i| tree.size(i, SizeMode::Allocated)).sum())
    };
    let dirs_in_tree = |paths: &[PathBuf]| -> Vec<NodeId> {
        paths.iter().filter_map(|p| dir_at(tree, p)).collect()
    };
    let mut out = Vec::new();
    let mut add = |title, about, command: &str, size| {
        out.push(CleanupCommand {
            title,
            about,
            command: command.to_string(),
            size,
        })
    };

    if f.has("flatpak") {
        add(
            "Unused Flatpak runtimes",
            "Runtimes and extensions no installed app needs.",
            "flatpak uninstall --unused",
            None,
        );
    }
    let docker = dirs_in_tree(&[root.join("var/lib/docker")]);
    if f.has("docker") || !docker.is_empty() {
        add(
            "Docker images and containers",
            "Stopped containers, unused networks, dangling images and build cache.",
            "docker system prune",
            sum(docker),
        );
    }
    let podman = dirs_in_tree(&[
        dirs.data.join("containers/storage"),
        root.join("var/lib/containers"),
    ]);
    if f.has("podman") || !podman.is_empty() {
        add(
            "Podman images and containers",
            "Stopped containers, unused pods and dangling images.",
            "podman system prune",
            sum(podman),
        );
    }
    let journal = dirs_in_tree(&[root.join("var/log/journal")]);
    if f.has("journalctl") || !journal.is_empty() {
        add(
            "System journal",
            "Keeps the last four weeks of logs and drops older ones.",
            "journalctl --vacuum-time=4weeks",
            sum(journal),
        );
    }
    if (f.has("apt") || f.has("apt-get")) && !f.other_kernels.is_empty() {
        add(
            "Old kernels",
            "Kernel versions other than the running one that apt no longer needs.",
            "sudo apt autoremove --purge",
            sum(old_kernel_nodes(tree, dirs)),
        );
    }
    if !f.disabled_snaps.is_empty() {
        let mut cmd = String::from("snap list --all");
        let mut files = Vec::new();
        for (name, rev) in &f.disabled_snaps {
            cmd.push_str(&format!("\nsudo snap remove {name} --revision={rev}"));
            files.extend(tree.find(&root.join(format!("var/lib/snapd/snaps/{name}_{rev}.snap"))));
        }
        add(
            "Old Snap revisions",
            "Disabled revisions Snap keeps after an update. Run the list first to check.",
            &cmd,
            sum(files),
        );
    }
    let apt = dirs_in_tree(&[root.join("var/cache/apt/archives")]);
    if f.has("apt-get") || f.has("apt") {
        add(
            "Downloaded apt packages",
            "Package files apt keeps after installing.",
            "sudo apt clean",
            sum(apt),
        );
    }
    out
}

/// Module folders of kernels that are not running, and their files in
/// `/boot` (`vmlinuz-<version>`, `initrd.img-<version>`, ...).
fn old_kernel_nodes(tree: &Tree, dirs: &CleanupDirs) -> Vec<NodeId> {
    let mut v = Vec::new();
    for ver in &dirs.facts.other_kernels {
        v.extend(dir_at(tree, &dirs.root.join("usr/lib/modules").join(ver)));
    }
    if let Some(boot) = dir_at(tree, &dirs.root.join("boot")) {
        let suffixes: Vec<String> = dirs
            .facts
            .other_kernels
            .iter()
            .map(|ver| format!("-{ver}"))
            .collect();
        v.extend(tree.children(boot).filter(|&c| {
            tree.kind(c) == NodeKind::File && {
                let n = tree.name(c).to_string_lossy();
                suffixes.iter().any(|s| n.ends_with(s.as_str()))
            }
        }));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cleanup, Walk, WalkOptions};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::{Duration, UNIX_EPOCH};

    const NOW: u64 = 2_000_000_000;

    fn write(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn age(root: &Path, rel: &str, days: u64) {
        fs::File::open(root.join(rel))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(NOW - days * DAY))
            .unwrap();
    }

    /// A machine under `root`, with `root/home` as the home.
    fn machine(root: &Path) -> CleanupDirs {
        let mut d = CleanupDirs::for_home(&root.join("home"), 1000);
        d.root = root.to_path_buf();
        d
    }

    fn found(root: &Path, dirs: &CleanupDirs) -> Vec<(String, CleanupKind)> {
        let mut w = Walk::start(root, WalkOptions::default()).unwrap();
        w.wait();
        let tree = w.tree();
        let mut v: Vec<_> = cleanup(&tree, dirs, NOW)
            .iter()
            .map(|i| {
                let rel = tree.path(i.id).strip_prefix(root).unwrap().to_owned();
                (rel.to_string_lossy().into_owned(), i.kind)
            })
            .collect();
        v.sort();
        v
    }

    fn commands(root: &Path, dirs: &CleanupDirs) -> Vec<CleanupCommand> {
        let mut w = Walk::start(root, WalkOptions::default()).unwrap();
        w.wait();
        let tree = w.tree();
        cleanup_commands(&tree, dirs)
    }

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flatpak_data_of_uninstalled_apps_is_offered_only_when_installs_are_known() {
        use CleanupKind::FlatpakLeftover;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "home/.var/app/org.kept.App/data/x", "1");
        write(r, "home/.var/app/org.gone.App/data/x", "1");
        write(r, "home/.var/app/org.gone.App/config/y", "1");
        write(r, "home/.var/app/loosefile", "1");
        let mut dirs = machine(r);
        assert!(found(r, &dirs).is_empty(), "installs unknown");
        dirs.facts.flatpak_installed = Some(set(&["org.kept.App"]));
        assert_eq!(
            found(r, &dirs),
            [("home/.var/app/org.gone.App".to_string(), FlatpakLeftover)]
        );
        let mut w = Walk::start(r, WalkOptions::default()).unwrap();
        w.wait();
        let items = cleanup(&w.tree(), &dirs, NOW);
        assert_eq!(items[0].title.as_deref(), Some("Flatpak: org.gone.App"));
        dirs.facts.flatpak_installed = Some(set(&["org.kept.App", "org.gone.App"]));
        assert!(found(r, &dirs).is_empty());
    }

    #[test]
    fn only_known_cache_folders_of_editors_browsers_and_electron_apps_match() {
        use CleanupKind::EditorCache;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        for rel in [
            "home/.config/Code/Cache/a",
            "home/.config/Code/CachedData/a",
            "home/.config/Code/CachedExtensionVSIXs/a",
            "home/.config/Code/Code Cache/a",
            "home/.config/Code/GPUCache/a",
            "home/.config/Code/User/settings.json",
            "home/.config/Code/User/globalStorage/a",
            "home/.config/VSCodium/Cache/a",
            "home/.config/Cursor/CachedData/a",
            "home/.config/google-chrome/Default/Cache/a",
            "home/.config/google-chrome/Default/Code Cache/a",
            "home/.config/google-chrome/Default/Preferences",
            "home/.config/google-chrome/Default/Local Storage/a",
            "home/.config/chromium/Profile 2/Cache/a",
            "home/.config/chromium/System Profile/Cache/a",
            "home/.config/BraveSoftware/Brave-Browser/Default/GPUCache/a",
            "home/.config/Slack/Cache/a",
            "home/.config/Slack/Local Storage/a",
            "home/.config/discord/Code Cache/a",
            "home/.config/Signal/GPUCache/a",
            "home/.config/Signal/sql/db.sqlite",
            "home/.config/unknown-app/Cache/a",
            "home/.var/app/com.visualstudio.code/config/Code/Cache/a",
            "home/.var/app/com.visualstudio.code/config/Code/User/settings.json",
            "home/.var/app/com.discordapp.Discord/config/discord/Cache/a",
            "home/.var/app/com.google.Chrome/config/google-chrome/Default/Cache/a",
        ] {
            write(r, rel, "1");
        }
        // CachedData is a file here: only folders match.
        write(r, "home/.config/VSCodium/CachedData", "1");
        let v = found(r, &machine(r));
        let mut want: Vec<&str> = vec![
            "home/.config/Code/Cache",
            "home/.config/Code/CachedData",
            "home/.config/Code/CachedExtensionVSIXs",
            "home/.config/Code/Code Cache",
            "home/.config/Code/GPUCache",
            "home/.config/VSCodium/Cache",
            "home/.config/Cursor/CachedData",
            "home/.config/google-chrome/Default/Cache",
            "home/.config/google-chrome/Default/Code Cache",
            "home/.config/chromium/Profile 2/Cache",
            "home/.config/BraveSoftware/Brave-Browser/Default/GPUCache",
            "home/.config/Slack/Cache",
            "home/.config/discord/Code Cache",
            "home/.config/Signal/GPUCache",
            "home/.var/app/com.visualstudio.code/config/Code/Cache",
            "home/.var/app/com.discordapp.Discord/config/discord/Cache",
            "home/.var/app/com.google.Chrome/config/google-chrome/Default/Cache",
        ];
        want.sort();
        let got: Vec<&str> = v.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(got, want);
        assert!(v.iter().all(|(_, k)| *k == EditorCache));

        let mut w = Walk::start(r, WalkOptions::default()).unwrap();
        w.wait();
        let tree = w.tree();
        let titles: HashSet<String> = cleanup(&tree, &machine(r), NOW)
            .into_iter()
            .filter_map(|i| i.title)
            .collect();
        for t in [
            "VS Code · Cache",
            "VS Code · CachedData",
            "VSCodium · Cache",
            "Chrome (Default) · Code Cache",
            "Chromium (Profile 2) · Cache",
            "Brave (Default) · GPUCache",
            "Slack · Cache",
            "Discord · Code Cache",
        ] {
            assert!(titles.contains(t), "{t} in {titles:?}");
        }
    }

    #[test]
    fn system_caches_are_package_files_dumps_and_month_old_temp_files() {
        use CleanupKind::SystemCache;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "var/cache/apt/archives/a_1_amd64.deb", "1");
        write(r, "var/cache/apt/archives/lock", "");
        write(r, "var/cache/apt/archives/partial/b.deb", "1");
        write(r, "var/cache/apt/pkgcache.bin", "1");
        write(r, "var/cache/dnf/repo/x", "1");
        write(r, "var/lib/systemd/coredump/core.1", "1");
        write(r, "var/lib/systemd/coredump/core.2", "1");
        write(r, "var/lib/systemd/other/keep", "1");
        write(r, "var/tmp/old.bin", "1");
        write(r, "var/tmp/exact.bin", "1");
        write(r, "var/tmp/almost.bin", "1");
        write(r, "var/tmp/.ICE-unix/s", "1");
        write(r, "var/tmp/systemd-private-x-y/z", "1");
        for (f, days) in [
            ("var/tmp/old.bin", 200),
            ("var/tmp/exact.bin", 30),
            ("var/tmp/almost.bin", 29),
            ("var/tmp/.ICE-unix", 400),
            ("var/tmp/systemd-private-x-y", 400),
        ] {
            age(r, f, days);
        }
        let v = found(r, &machine(r));
        let mut want = vec![
            "var/cache/apt/archives/a_1_amd64.deb",
            "var/cache/dnf",
            "var/lib/systemd/coredump/core.1",
            "var/lib/systemd/coredump/core.2",
            "var/tmp/exact.bin",
            "var/tmp/old.bin",
        ];
        want.sort();
        let got: Vec<&str> = v.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(got, want);
        assert!(v.iter().all(|(_, k)| *k == SystemCache));
    }

    fn titles(v: &[CleanupCommand]) -> Vec<&str> {
        v.iter()
            .map(|c| c.command.lines().next().unwrap())
            .collect()
    }

    #[test]
    fn a_command_needs_its_tool_or_its_folder() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "home/x", "1");
        let mut dirs = machine(r);
        assert!(commands(r, &dirs).is_empty());

        dirs.facts.tools = set(&["flatpak", "docker", "journalctl"]);
        assert_eq!(
            titles(&commands(r, &dirs)),
            [
                "flatpak uninstall --unused",
                "docker system prune",
                "journalctl --vacuum-time=4weeks"
            ]
        );

        // A folder in the scan is evidence without the tool, and gives the size.
        dirs.facts.tools.clear();
        write(r, "var/lib/docker/overlay2/l", &"x".repeat(50_000));
        write(r, "var/log/journal/id/s.journal", &"x".repeat(20_000));
        write(r, "home/.local/share/containers/storage/blob", "1");
        let c = commands(r, &dirs);
        assert_eq!(
            titles(&c),
            [
                "docker system prune",
                "podman system prune",
                "journalctl --vacuum-time=4weeks"
            ]
        );
        assert!(c[0].size.unwrap() >= 50_000);
        assert!(c[2].size.unwrap() >= 20_000);
        assert!(c[2].size.unwrap() < c[0].size.unwrap());
    }

    #[test]
    fn old_kernels_count_everything_but_the_running_version() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "usr/lib/modules/6.1.0/m", &"x".repeat(40_000));
        write(r, "usr/lib/modules/5.9.0/m", &"x".repeat(30_000));
        write(r, "boot/vmlinuz-6.1.0", &"x".repeat(10_000));
        write(r, "boot/vmlinuz-5.9.0", &"x".repeat(20_000));
        write(r, "boot/initrd.img-5.9.0", &"x".repeat(50_000));
        write(r, "boot/grub/grub.cfg", &"x".repeat(60_000));
        let mut dirs = machine(r);
        dirs.facts.tools = set(&["apt"]);
        dirs.facts.kernel = Some("6.1.0".into());
        dirs.facts.other_kernels = vec!["5.9.0".into()];
        let c = commands(r, &dirs);
        let k = c.iter().find(|c| c.title == "Old kernels").unwrap();
        assert_eq!(k.command, "sudo apt autoremove --purge");
        let size = k.size.unwrap();
        // 30k + 20k + 50k, rounded up to disk blocks, and none of the 6.1.0 or grub files.
        assert!((100_000..120_000).contains(&size), "{size}");
        dirs.facts.other_kernels.clear();
        assert!(!commands(r, &dirs).iter().any(|c| c.title == "Old kernels"));
    }

    #[test]
    fn disabled_snap_revisions_are_found_and_listed_with_exact_commands() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        for f in ["firefox_100", "firefox_101", "core22_7", "gone_1"] {
            write(r, &format!("var/lib/snapd/snaps/{f}.snap"), "x");
        }
        write(r, "var/lib/snapd/snaps/notasnap.txt", "x");
        for (name, rev) in [("firefox", "101"), ("core22", "7")] {
            fs::create_dir_all(r.join("snap").join(name)).unwrap();
            symlink(rev, r.join("snap").join(name).join("current")).unwrap();
        }
        let facts = SystemFacts::gather(&machine(r));
        assert_eq!(
            facts.disabled_snaps,
            [("firefox".to_string(), "100".to_string())]
        );
        let mut dirs = machine(r);
        dirs.facts = facts;
        dirs.facts.tools.clear();
        let c = commands(r, &dirs);
        assert_eq!(c.len(), 1);
        assert_eq!(
            c[0].command,
            "snap list --all\nsudo snap remove firefox --revision=100"
        );
        assert!(c[0].size.is_some());
    }

    #[test]
    fn gathering_reads_flatpak_installs_and_module_folders() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let mut dirs = machine(r);
        assert_eq!(SystemFacts::gather(&dirs).flatpak_installed, None);
        write(r, "var/lib/flatpak/app/org.sys.App/current", "");
        write(r, "home/.local/share/flatpak/app/org.user.App/current", "");
        dirs.data = r.join("home/.local/share");
        let f = SystemFacts::gather(&dirs);
        assert_eq!(
            f.flatpak_installed,
            Some(set(&["org.sys.App", "org.user.App"]))
        );
        fs::create_dir_all(r.join("usr/lib/modules/1.0")).unwrap();
        let running = f.kernel.clone().unwrap();
        fs::create_dir_all(r.join("usr/lib/modules").join(&running)).unwrap();
        assert_eq!(SystemFacts::gather(&dirs).other_kernels, ["1.0"]);
    }

    #[test]
    fn a_temp_folder_is_old_only_when_everything_inside_is() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, "var/tmp/stale/deep/a", "1");
        write(r, "var/tmp/busy/deep/b", "1");
        write(r, "var/tmp/busy/deep/c", "1");
        for (f, days) in [
            ("var/tmp/stale/deep/a", 90),
            ("var/tmp/stale/deep", 90),
            ("var/tmp/stale", 90),
            ("var/tmp/busy/deep/b", 90),
            ("var/tmp/busy/deep/c", 1),
            ("var/tmp/busy/deep", 90),
            ("var/tmp/busy", 90),
        ] {
            age(r, f, days);
        }
        let got: Vec<String> = found(r, &machine(r)).into_iter().map(|x| x.0).collect();
        assert_eq!(got, ["var/tmp/stale"]);
    }

    #[test]
    fn flatpak_installs_are_read_from_every_installation() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let dirs = machine(r);
        write(r, "var/lib/flatpak/app/org.sys.App/current", "");
        write(r, "mnt/extra/flatpak/app/org.extra.App/current", "");
        write(
            r,
            "etc/flatpak/installations.d/extra.conf",
            "[Installation \"extra\"]\nPath=/mnt/extra/flatpak\n",
        );
        let apps = flatpak_installed(r, &dirs.home, &dirs.data, false, &[]);
        assert_eq!(apps, Some(set(&["org.extra.App", "org.sys.App"])));
    }

    #[test]
    fn flatpak_installs_are_unknown_inside_a_sandbox() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let dirs = machine(r);
        write(r, "var/lib/flatpak/app/org.sys.App/current", "");
        assert!(flatpak_installed(r, &dirs.home, &dirs.data, true, &[]).is_none());
        write(r, ".flatpak-info", "");
        assert!(SystemFacts::gather(&dirs).flatpak_installed.is_none());
    }

    #[test]
    fn one_unreadable_installation_means_no_leftovers_are_offered() {
        use std::os::unix::fs::PermissionsExt;
        // Root reads everything, so there is nothing to refuse.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let dirs = machine(r);
        write(r, "home/.local/share/flatpak/app/org.user.App/current", "");
        write(r, "var/lib/flatpak/app/org.sys.App/current", "");
        let sys = r.join("var/lib/flatpak/app");
        fs::set_permissions(&sys, fs::Permissions::from_mode(0o000)).unwrap();
        let apps = flatpak_installed(r, &dirs.home, &dirs.data, false, &[]);
        fs::set_permissions(&sys, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(apps, None);
        assert!(flatpak_installed(r, &dirs.home, &dirs.data, false, &[]).is_some());
    }

    #[test]
    fn an_installation_that_is_named_but_missing_makes_installs_unknown() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let dirs = machine(r);
        write(r, "var/lib/flatpak/app/org.sys.App/current", "");
        write(
            r,
            "etc/flatpak/installations.d/usb.conf",
            "[Installation \"usb\"]\nPath=/run/media/x/flatpak\n",
        );
        assert!(flatpak_installed(r, &dirs.home, &dirs.data, false, &[]).is_none());
        write(r, "run/media/x/flatpak/app/org.usb.App/current", "");
        let apps = flatpak_installed(r, &dirs.home, &dirs.data, false, &[]);
        assert_eq!(apps, Some(set(&["org.sys.App", "org.usb.App"])));
    }

    #[test]
    fn flatpak_user_and_system_dir_variables_name_installations() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let dirs = machine(r);
        write(r, "var/lib/flatpak/app/org.sys.App/current", "");
        let env = [PathBuf::from("/opt/fp")];
        assert!(flatpak_installed(r, &dirs.home, &dirs.data, false, &env).is_none());
        write(r, "opt/fp/app/org.env.App/current", "");
        let apps = flatpak_installed(r, &dirs.home, &dirs.data, false, &env);
        assert_eq!(apps, Some(set(&["org.env.App", "org.sys.App"])));
    }
}
