//! Removal with administrator rights: the app writes the items, one JSON
//! line each, to `dspace-remove` started through pkexec, and reads one
//! result line per item back. The helper runs every check of [`remove`]
//! again itself and only ever removes permanently.

use crate::event::NodeKind;
use crate::remove::{admin_refusal, remove, Removal, Target};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Most items in one request.
pub const MAX_ITEMS: usize = 10_000;

#[derive(Serialize, Deserialize)]
struct Request {
    /// Raw bytes, so any name survives the trip.
    path: Vec<u8>,
    dev: u64,
    ino: u64,
    kind: NodeKind,
    newest: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    path: Vec<u8>,
    error: Option<String>,
}

/// The request for `targets`, ready to write to the helper.
pub fn request(targets: &[Target]) -> Vec<u8> {
    let mut out = Vec::new();
    for t in targets {
        let r = Request {
            path: t.path.as_os_str().as_bytes().to_vec(),
            dev: t.dev,
            ino: t.ino,
            kind: t.kind,
            newest: t.newest,
        };
        serde_json::to_writer(&mut out, &r).expect("plain data serializes");
        out.push(b'\n');
    }
    out
}

/// The helper's side: removes each requested item for the user whose home
/// is `home`, and answers for each in order.
pub fn serve(input: impl BufRead, mut out: impl Write, home: &Path) -> io::Result<()> {
    for (n, line) in input.lines().enumerate() {
        let line = line?;
        if n >= MAX_ITEMS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many items",
            ));
        }
        let r: Request = serde_json::from_str(&line)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let target = Target {
            path: PathBuf::from(OsStr::from_bytes(&r.path)),
            dev: r.dev,
            ino: r.ino,
            kind: r.kind,
            newest: r.newest,
        };
        let error = match admin_refusal(&target.path, home) {
            Some(why) => Some(format!("{}: {why}", target.path.display())),
            None => remove(&target, Removal::Permanent, home)
                .err()
                .map(|f| f.message),
        };
        serde_json::to_writer(
            &mut out,
            &Reply {
                path: r.path,
                error,
            },
        )?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    Ok(())
}

/// The helper's answers: each path with its error, `None` when removed.
/// Answers before a damaged line are kept, since those items were handled.
pub fn replies(input: impl BufRead) -> (Vec<(PathBuf, Option<String>)>, Option<io::Error>) {
    let mut answers = Vec::new();
    for line in input.lines() {
        let reply = line.and_then(|l| {
            serde_json::from_str::<Reply>(&l)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        });
        match reply {
            Ok(r) => answers.push((PathBuf::from(OsStr::from_bytes(&r.path)), r.error)),
            Err(e) => return (answers, Some(e)),
        }
    }
    (answers, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_helper_removes_what_is_unchanged_and_refuses_the_rest() {
        // A dot-name right inside /tmp is refused to root, so not `.tmpXXXX`.
        let d = tempfile::Builder::new().prefix("dspace").tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(root.join("a/deep")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(root.join("b"), "x").unwrap();
        let a = Target::of(&root.join("a")).unwrap();
        let b = Target::of(&root.join("b")).unwrap();
        let own_home = Target::of(&home).unwrap();
        // `b` is replaced after it was chosen.
        fs::rename(root.join("b"), root.join("b.old")).unwrap();
        fs::write(root.join("b"), "new").unwrap();

        let mut answer = Vec::new();
        serve(&request(&[a, b, own_home])[..], &mut answer, &home).unwrap();
        let (got, error) = replies(&answer[..]);
        assert!(error.is_none());

        assert_eq!(got.len(), 3);
        assert_eq!(got[0], (root.join("a"), None));
        assert!(got[1].1.as_deref().is_some_and(|e| e.contains("changed")));
        assert!(got[2].1.is_some(), "the home folder is never removed");
        assert!(!root.join("a").exists());
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "new");
        assert!(home.exists());
    }

    #[test]
    fn a_name_that_is_not_utf8_makes_the_round_trip() {
        let p = PathBuf::from(OsStr::from_bytes(b"/x/caf\xe9"));
        let t = Target {
            path: p.clone(),
            dev: 1,
            ino: 2,
            kind: NodeKind::File,
            newest: Some(7),
        };
        let line = request(&[t]);
        let r: Request = serde_json::from_slice(&line[..line.len() - 1]).unwrap();
        assert_eq!(r.path, p.as_os_str().as_bytes());
        assert_eq!(r.newest, Some(7), "the age check travels to the helper");
    }

    #[test]
    fn a_garbled_request_stops_the_helper() {
        let mut out = Vec::new();
        assert!(serve(&b"{not json\n"[..], &mut out, Path::new("/home/u")).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn answers_before_a_damaged_line_are_kept() {
        let input =
            b"{\"path\":[47,97],\"error\":null}\nnot json\n{\"path\":[47,98],\"error\":null}\n";
        let (got, error) = replies(&input[..]);
        assert_eq!(got, [(PathBuf::from("/a"), None)]);
        assert!(error.is_some());
    }
}
