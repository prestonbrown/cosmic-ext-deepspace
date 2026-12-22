//! Context-action helpers: $PATH lookup, file URI encoding, terminal
//! resolution, and the file-manager/default-app/clipboard actions wired
//! in `app::Deepspace::update`.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Locate `name` on `PATH`, returning the first candidate that is a
/// regular file with any execute bit set.
pub fn which(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|p| is_executable_file(p))
}

fn is_executable_file(p: &Path) -> bool {
    let Ok(md) = std::fs::metadata(p) else {
        return false;
    };
    md.is_file() && md.permissions().mode() & 0o111 != 0
}

/// `file://` URI for `path`: UTF-8 percent-encoding of every byte not in
/// the RFC 3986 unreserved set (`ALPHA / DIGIT / "-" / "." / "_" / "~"`),
/// with `/` kept literal.
pub fn file_uri(path: &Path) -> String {
    fn unreserved(b: u8) -> bool {
        matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/')
    }
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if unreserved(b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// `text/uri-list` payload for `paths`: one `file://` URI per line,
/// newline-separated with a trailing newline (the text/uri-list
/// convention). Relative inputs are absolute-ized against the current
/// working directory; raw non-UTF-8 path bytes are percent-encoded
/// as-is (no lossy conversion needed — `file_uri` works on bytes).
pub fn format_uri_list(paths: &[PathBuf]) -> String {
    uri_list(std::env::current_dir().ok().as_deref(), paths)
}

fn uri_list(cwd: Option<&Path>, paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for p in paths {
        let joined;
        let abs: &Path = if p.is_absolute() {
            p
        } else {
            joined = cwd.map(|c| c.join(p));
            joined.as_deref().unwrap_or(p)
        };
        out.push_str(&file_uri(abs));
        out.push('\n');
    }
    out
}

/// Resolve a terminal emulator for `dir` and build the launch `Command`.
/// Order: `xdg-terminal-exec` → `$TERMINAL` → `cosmic-term`, `gnome-terminal`,
/// `konsole`, `kgx`, `kitty`, `alacritty`, `wezterm`, `foot`. The working
/// directory is passed as an argument (never `Command::current_dir`):
/// `--working-directory DIR` by default, `--working-directory=DIR` joined
/// for `gnome-terminal`, `--workdir DIR` for `konsole`.
pub fn terminal_command(dir: &Path) -> Option<Command> {
    if let Some(bin) = which("xdg-terminal-exec") {
        return Some(terminal_cmd("xdg-terminal-exec", bin, dir));
    }
    if let Some(bin) = resolve_terminal_env() {
        // Flag style follows the $TERMINAL value's file stem, so
        // `TERMINAL=gnome-terminal` gets the joined flag even though the
        // name came from the environment rather than the built-in list.
        let stem = bin.file_stem()?.to_string_lossy().into_owned();
        return Some(terminal_cmd(&stem, bin, dir));
    }
    for name in [
        "cosmic-term",
        "gnome-terminal",
        "konsole",
        "kgx",
        "kitty",
        "alacritty",
        "wezterm",
        "foot",
    ] {
        if let Some(bin) = which(name) {
            return Some(terminal_cmd(name, bin, dir));
        }
    }
    None
}

/// The `$TERMINAL` override, if set and resolvable: a value with a path
/// separator must itself be an executable file; a bare name is looked up
/// on `PATH`.
fn resolve_terminal_env() -> Option<PathBuf> {
    let term = std::env::var("TERMINAL").ok()?;
    if term.is_empty() {
        return None;
    }
    if term.contains('/') {
        let p = PathBuf::from(&term);
        is_executable_file(&p).then_some(p)
    } else {
        which(&term)
    }
}

fn terminal_cmd(stem: &str, bin: PathBuf, dir: &Path) -> Command {
    let mut cmd = Command::new(bin);
    match stem {
        "gnome-terminal" => {
            cmd.arg(format!("--working-directory={}", dir.display()));
        }
        "konsole" => {
            cmd.arg("--workdir").arg(dir);
        }
        _ => {
            cmd.arg("--working-directory").arg(dir);
        }
    }
    cmd
}

/// Ask the freedesktop FileManager1 service to show (and highlight)
/// `path` via `ShowItems`; on any failure (no service, no method, no
/// session bus) fall back to `xdg-open` on the parent directory.
pub async fn reveal_in_file_manager(path: &Path) {
    if show_items(path).await.is_err() {
        let now = crate::app::clock();
        eprintln!("{now} FileManager1 ShowItems failed; opening the folder with xdg-open");
        let target = path.parent().unwrap_or(path);
        if let Err(e) = Command::new("xdg-open")
            .arg(target)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            eprintln!(
                "{} xdg-open fallback failed: {}",
                crate::app::clock(),
                e.kind()
            );
        }
    }
}

async fn show_items(path: &Path) -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.FileManager1",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
    )
    .await?;
    proxy
        .call_method("ShowItems", &(vec![file_uri(path)], ""))
        .await?;
    Ok(())
}

/// Open `path` with the default application via `xdg-open`, discarding
/// its output.
pub fn open_with_default(path: &Path) -> io::Result<()> {
    Command::new("xdg-open")
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Mutex, MutexGuard};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn lock_env() -> MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    struct EnvRestore {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl EnvRestore {
        fn snapshot(keys: &[&'static str]) -> Self {
            EnvRestore {
                saved: keys.iter().map(|k| (*k, std::env::var_os(k))).collect(),
            }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            for (key, val) in &self.saved {
                match val {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    /// A temp fixture dir as the sole PATH entry, with TERMINAL removed.
    /// The caller must already hold `ENV_LOCK` for the whole test.
    fn fixture_env(keys: &[&'static str]) -> (tempfile::TempDir, EnvRestore) {
        let restore = EnvRestore::snapshot(keys);
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("PATH", dir.path());
        std::env::remove_var("TERMINAL");
        (dir, restore)
    }

    fn make_bin(dir: &Path, name: &str, mode: u32) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        let perms = std::fs::metadata(&p).unwrap().permissions();
        let mut perms = perms;
        perms.set_mode(mode);
        std::fs::set_permissions(&p, perms).unwrap();
        p
    }

    #[test]
    fn file_uri_percent_encodes_spaces() {
        assert_eq!(file_uri(Path::new("/tmp/a b.txt")), "file:///tmp/a%20b.txt");
    }

    #[test]
    fn uri_list_percent_encodes_and_trails_one_newline() {
        assert_eq!(
            uri_list(Some(Path::new("/t")), &[PathBuf::from("/t/a b.txt")]),
            "file:///t/a%20b.txt\n"
        );
    }

    #[test]
    fn uri_list_joins_multiple_paths_with_newlines() {
        assert_eq!(
            uri_list(
                Some(Path::new("/t")),
                &[PathBuf::from("/t/a"), PathBuf::from("/t/b c")]
            ),
            "file:///t/a\nfile:///t/b%20c\n"
        );
    }

    #[test]
    fn uri_list_absolutizes_relative_inputs_against_cwd() {
        assert_eq!(
            uri_list(Some(Path::new("/t")), &[PathBuf::from("a b.txt")]),
            "file:///t/a%20b.txt\n"
        );
        assert_eq!(
            uri_list(Some(Path::new("/t")), &[PathBuf::from("./a")]),
            "file:///t/./a\n"
        );
    }

    #[test]
    fn format_uri_list_on_absolute_paths_is_cwd_independent() {
        assert_eq!(
            format_uri_list(&[PathBuf::from("/t/a b.txt"), PathBuf::from("/t/c")]),
            "file:///t/a%20b.txt\nfile:///t/c\n"
        );
        assert_eq!(format_uri_list(&[]), "");
    }

    #[test]
    fn file_uri_encodes_utf8_bytes() {
        // é = U+00E9 = 0xC3 0xA9 in UTF-8
        assert_eq!(file_uri(Path::new("/tmp/café")), "file:///tmp/caf%C3%A9");
    }

    #[test]
    fn file_uri_keeps_slash_and_unreserved_literal() {
        assert_eq!(
            file_uri(Path::new("/tmp/a~b-c.d_e")),
            "file:///tmp/a~b-c.d_e"
        );
        // ':' is reserved -> encoded
        assert_eq!(file_uri(Path::new("/tmp/a:b")), "file:///tmp/a%3Ab");
    }

    #[test]
    fn which_requires_execute_bit() {
        let _env = lock_env();
        let (_dir, _restore) = fixture_env(&["PATH", "TERMINAL"]);
        let good = make_bin(_dir.path(), "good", 0o755);
        make_bin(_dir.path(), "noexec", 0o644);
        assert_eq!(which("good"), Some(good));
        assert_eq!(which("noexec"), None);
        assert_eq!(which("absent"), None);
    }

    #[test]
    fn terminal_prefers_xdg_terminal_exec() {
        let _env = lock_env();
        let (_dir, _restore) = fixture_env(&["PATH", "TERMINAL"]);
        let bin = make_bin(_dir.path(), "xdg-terminal-exec", 0o755);
        let cmd = terminal_command(Path::new("/scan")).unwrap();
        assert_eq!(cmd.get_program(), bin.as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("--working-directory"), OsStr::new("/scan")]
        );
        assert!(cmd.get_current_dir().is_none());
    }

    #[test]
    fn terminal_env_terminal_wins_over_builtins() {
        let _env = lock_env();
        let (_dir, _restore) = fixture_env(&["PATH", "TERMINAL"]);
        let wezterm = make_bin(_dir.path(), "wezterm", 0o755);
        make_bin(_dir.path(), "cosmic-term", 0o755);
        std::env::set_var("TERMINAL", "wezterm");
        let cmd = terminal_command(Path::new("/scan")).unwrap();
        assert_eq!(cmd.get_program(), wezterm.as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("--working-directory"), OsStr::new("/scan")]
        );
    }

    #[test]
    fn terminal_env_terminal_not_in_table_gets_default_flag() {
        let _env = lock_env();
        let (_dir, _restore) = fixture_env(&["PATH", "TERMINAL"]);
        let custom = make_bin(_dir.path(), "myterm", 0o755);
        std::env::set_var("TERMINAL", "myterm");
        let cmd = terminal_command(Path::new("/scan")).unwrap();
        assert_eq!(cmd.get_program(), custom.as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("--working-directory"), OsStr::new("/scan")]
        );
    }

    #[test]
    fn terminal_env_terminal_matched_by_stem_uses_table_flags() {
        let _env = lock_env();
        let (_dir, _restore) = fixture_env(&["PATH", "TERMINAL"]);
        let g = make_bin(_dir.path(), "gnome-terminal", 0o755);
        std::env::set_var("TERMINAL", "gnome-terminal");
        let cmd = terminal_command(Path::new("/scan")).unwrap();
        assert_eq!(cmd.get_program(), g.as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("--working-directory=/scan")]
        );

        let k = make_bin(_dir.path(), "konsole", 0o755);
        std::env::set_var("TERMINAL", "konsole");
        let cmd = terminal_command(Path::new("/scan")).unwrap();
        assert_eq!(cmd.get_program(), k.as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("--workdir"), OsStr::new("/scan")]
        );
    }

    #[test]
    fn terminal_falls_back_to_cosmic_term() {
        let _env = lock_env();
        let (_dir, _restore) = fixture_env(&["PATH", "TERMINAL"]);
        let bin = make_bin(_dir.path(), "cosmic-term", 0o755);
        let cmd = terminal_command(Path::new("/scan")).unwrap();
        assert_eq!(cmd.get_program(), bin.as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("--working-directory"), OsStr::new("/scan")]
        );
    }

    #[test]
    fn terminal_none_found_is_none() {
        let _env = lock_env();
        let (_dir, _restore) = fixture_env(&["PATH", "TERMINAL"]);
        assert!(terminal_command(Path::new("/scan")).is_none());
    }
}
