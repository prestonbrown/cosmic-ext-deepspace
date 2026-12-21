use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Dir,
    File,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub path: PathBuf,
    pub size: u64,
    pub kind: NodeKind,
    /// Recursive descendant count, excluding the node itself. 0 for files
    /// and symlinks.
    pub entries: u64,
    pub mtime: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub entries_seen: u64,
    pub bytes_seen: u64,
    pub current_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Done {
    pub total: u64,
    pub entries: u64,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanError {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScanEvent {
    Node(Node),
    Progress(Progress),
    Done(Done),
    Error(ScanError),
}

/// Serialize one event as a JSON line. Wire limitation: non-UTF-8 paths
/// serialize lossily (serde_json's PathBuf handling uses `to_string_lossy`)
/// and therefore do not round-trip through [`line_to_event`].
pub fn event_to_line(ev: &ScanEvent) -> String {
    let mut s = serde_json::to_string(ev).expect("ScanEvent is always serializable");
    s.push('\n');
    s
}

pub fn line_to_event(line: &str) -> Option<ScanEvent> {
    serde_json::from_str(line).ok()
}

/// The line `dspace-scan --tree --progress` writes to stderr while it walks.
pub fn progress_line(entries: u64) -> String {
    format!("progress {entries}\n")
}

/// The entry count of a [`progress_line`], `None` for any other line.
pub fn parse_progress_line(line: &str) -> Option<u64> {
    line.trim_end().strip_prefix("progress ")?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_line_shape() {
        let ev = ScanEvent::Node(Node {
            path: "/tmp/f/a.txt".into(),
            size: 4096,
            kind: NodeKind::File,
            entries: 0,
            mtime: 1755300000,
        });
        assert_eq!(
            event_to_line(&ev),
            "{\"type\":\"node\",\"path\":\"/tmp/f/a.txt\",\"size\":4096,\"kind\":\"file\",\"entries\":0,\"mtime\":1755300000}\n"
        );
    }

    #[test]
    fn progress_line_shape() {
        let ev = ScanEvent::Progress(Progress {
            entries_seen: 3,
            bytes_seen: 8192,
            current_path: "/tmp/f".into(),
        });
        assert_eq!(
            event_to_line(&ev),
            "{\"type\":\"progress\",\"entries_seen\":3,\"bytes_seen\":8192,\"current_path\":\"/tmp/f\"}\n"
        );
    }

    #[test]
    fn non_dir_nodes_pin_zero_entries() {
        // Wire contract: `entries` is the strict descendant count, excluding
        // the node itself — uniformly 0 for files and symlinks.
        let f = event_to_line(&ScanEvent::Node(Node {
            path: "/tmp/f/a.txt".into(),
            size: 512,
            kind: NodeKind::File,
            entries: 0,
            mtime: 1755300000,
        }));
        assert_eq!(
            f,
            "{\"type\":\"node\",\"path\":\"/tmp/f/a.txt\",\"size\":512,\"kind\":\"file\",\"entries\":0,\"mtime\":1755300000}\n"
        );
        let l = event_to_line(&ScanEvent::Node(Node {
            path: "/tmp/f/link".into(),
            size: 7,
            kind: NodeKind::Symlink,
            entries: 0,
            mtime: 1755300001,
        }));
        assert_eq!(
            l,
            "{\"type\":\"node\",\"path\":\"/tmp/f/link\",\"size\":7,\"kind\":\"symlink\",\"entries\":0,\"mtime\":1755300001}\n"
        );
    }

    #[test]
    fn done_and_error_line_shapes() {
        let d = event_to_line(&ScanEvent::Done(Done {
            total: 8192,
            entries: 3,
            elapsed_secs: 0.25,
        }));
        assert_eq!(
            d,
            "{\"type\":\"done\",\"total\":8192,\"entries\":3,\"elapsed_secs\":0.25}\n"
        );
        let e = event_to_line(&ScanEvent::Error(ScanError {
            path: "/tmp/f/x".into(),
            message: "Permission denied (os error 13)".into(),
        }));
        assert_eq!(e, "{\"type\":\"error\",\"path\":\"/tmp/f/x\",\"message\":\"Permission denied (os error 13)\"}\n");
    }

    #[test]
    fn round_trips() {
        let evs = vec![
            ScanEvent::Node(Node {
                path: "/a".into(),
                size: 1,
                kind: NodeKind::Dir,
                entries: 2,
                mtime: 0,
            }),
            ScanEvent::Progress(Progress {
                entries_seen: 1,
                bytes_seen: 1,
                current_path: "/a".into(),
            }),
            ScanEvent::Done(Done {
                total: 1,
                entries: 1,
                elapsed_secs: 0.0,
            }),
            ScanEvent::Error(ScanError {
                path: "/b".into(),
                message: "boom".into(),
            }),
        ];
        for ev in evs {
            let line = event_to_line(&ev);
            assert_eq!(line_to_event(line.trim_end()), Some(ev));
        }
        assert_eq!(line_to_event("not json"), None);
    }

    #[test]
    fn progress_lines_round_trip_and_other_lines_are_not_progress() {
        assert_eq!(parse_progress_line(&progress_line(1234)), Some(1234));
        assert_eq!(parse_progress_line("progress 0"), Some(0));
        assert_eq!(parse_progress_line("progress x"), None);
        assert_eq!(parse_progress_line("dspace-scan: no such folder"), None);
        assert_eq!(parse_progress_line("progress"), None);
    }
}
