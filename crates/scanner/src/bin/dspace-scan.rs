#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

#[macro_use]
#[path = "../say.rs"]
mod say;

use clap::Parser;
use scanner::event::{Done, Node, NodeKind, Progress, ScanError};
use scanner::{
    event_to_line, format_size, NodeId, ScanEvent, SizeMode, Tree, Walk, WalkOptions, ROOT,
};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often a running scan reports progress.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// One row of the human-mode tree: (path, size, is_dir).
type Row = (PathBuf, u64, bool);

#[derive(Parser)]
#[command(
    name = "dspace-scan",
    version,
    about = "Scan disk usage and print a size tree"
)]
struct Args {
    /// Folder to scan
    root: PathBuf,
    /// Emit ScanEvents as JSON lines (wire format)
    #[arg(long)]
    json: bool,
    /// Use apparent size (st_size) instead of allocated
    #[arg(long)]
    apparent: bool,
    /// Human output: maximum tree depth
    #[arg(long, default_value_t = 32)]
    depth: usize,
    /// Cross filesystem mount boundaries
    #[arg(long)]
    cross_mounts: bool,
    /// Suppress progress on stderr
    #[arg(short, long)]
    quiet: bool,
    /// Write the finished tree to stdout in the binary form the app reads
    #[arg(long, conflicts_with = "json")]
    tree: bool,
    /// With --tree: report the entry count on stderr while walking
    #[arg(long, requires = "tree")]
    progress: bool,
}

fn main() {
    let args = Args::parse();
    if let Err(e) = run(&args) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            // consumer went away (e.g. `dspace-scan ~ | head`): not an error
            std::process::exit(0);
        }
        say!("dspace-scan: {e}");
        std::process::exit(1);
    }
}

fn run(args: &Args) -> std::io::Result<()> {
    let options = WalkOptions {
        cross_mounts: args.cross_mounts,
    };
    let mut walk = Walk::start(&args.root, options)?;
    if args.tree {
        while args.progress && !walk.progress().done {
            std::thread::sleep(PROGRESS_INTERVAL);
            // A reader that went away must not stop the scan: the tree on
            // standard output is what matters.
            let line = scanner::progress_line(walk.progress().entries);
            let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
        }
        walk.wait();
        let mut out = std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock());
        walk.tree().write_to(&mut out)?;
        return out.flush();
    }
    let mode = if args.apparent {
        SizeMode::Apparent
    } else {
        SizeMode::Allocated
    };

    let stderr_tty = std::io::stderr().is_terminal() && !args.quiet;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let root_path = walk.tree().root_path().to_path_buf();
    while !walk.progress().done {
        std::thread::sleep(PROGRESS_INTERVAL);
        let p = walk.progress();
        if args.json && !args.quiet {
            let ev = ScanEvent::Progress(Progress {
                entries_seen: p.entries,
                bytes_seen: p.bytes,
                current_path: root_path.clone(),
            });
            write!(out, "{}", event_to_line(&ev))?;
        } else if stderr_tty {
            let _ = write!(
                std::io::stderr(),
                "\r  {} entries  {} ",
                p.entries,
                format_size(p.bytes)
            );
        }
    }
    walk.wait();
    if stderr_tty {
        say!("");
    }
    let elapsed = walk.progress().elapsed;

    let tree = walk.tree();
    for (dir, message) in tree.errors() {
        if args.json {
            let ev = ScanEvent::Error(ScanError {
                path: tree.path(*dir),
                message: message.clone(),
            });
            write!(out, "{}", event_to_line(&ev))?;
        } else {
            say!("skipped {}: {}", tree.path(*dir).display(), message);
        }
    }
    // A folder that could not be read at all leaves no tree to show.
    let unreadable_root =
        tree.kind(ROOT) == NodeKind::Dir && tree.is_unreadable(ROOT) && tree.entries(ROOT) == 0;
    let mut nodes: Vec<Row> = Vec::new();
    if !unreadable_root {
        for id in post_order(&tree) {
            let node = Node {
                path: tree.path(id),
                size: tree.size(id, mode),
                kind: tree.kind(id),
                entries: tree.entries(id),
                mtime: tree.mtime(id),
            };
            if args.json {
                write!(out, "{}", event_to_line(&ScanEvent::Node(node)))?;
            } else {
                nodes.push((node.path, node.size, node.kind == NodeKind::Dir));
            }
        }
    }
    if args.json {
        let done = Done {
            total: if unreadable_root {
                0
            } else {
                tree.size(ROOT, mode)
            },
            entries: tree.entries(ROOT),
            elapsed_secs: elapsed.as_secs_f64(),
        };
        write!(out, "{}", event_to_line(&ScanEvent::Done(done)))?;
    } else {
        if unreadable_root {
            return Err(std::io::Error::other(format!(
                "{}: no scan results (see errors above)",
                root_path.display()
            )));
        }
        print_tree(&mut out, &root_path, &nodes, args.depth)?;
    }
    out.flush()?;
    Ok(())
}

/// Every live item, each folder after everything inside it, the root last.
fn post_order(tree: &Tree) -> Vec<NodeId> {
    let mut order = Vec::with_capacity(tree.len());
    let mut stack = vec![(ROOT, false)];
    while let Some((id, expanded)) = stack.pop() {
        if expanded {
            order.push(id);
            continue;
        }
        stack.push((id, true));
        // Reversed so folders come out in disk order.
        let kids: Vec<NodeId> = tree.children(id).collect();
        for &c in kids.iter().rev() {
            if tree.kind(c) == NodeKind::Dir {
                stack.push((c, false));
            } else {
                stack.push((c, true));
            }
        }
    }
    order
}

fn print_tree(
    out: &mut impl Write,
    root: &Path,
    nodes: &[Row],
    max_depth: usize,
) -> std::io::Result<()> {
    use std::collections::HashMap;
    // children by parent, largest first (path as tiebreak for determinism)
    let mut by_parent: HashMap<&Path, Vec<&Row>> = HashMap::new();
    for n in nodes {
        by_parent
            .entry(n.0.parent().unwrap_or(Path::new("")))
            .or_default()
            .push(n);
    }
    for v in by_parent.values_mut() {
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }

    fn walk(
        out: &mut impl Write,
        dir: &Path,
        by_parent: &HashMap<&Path, Vec<&Row>>,
        depth: usize,
        max_depth: usize,
        prefix: &str,
    ) -> std::io::Result<()> {
        if depth >= max_depth {
            return Ok(());
        }
        let Some(children) = by_parent.get(dir) else {
            return Ok(());
        };
        let last_idx = children.len().saturating_sub(1);
        for (i, (path, size, is_dir)) in children.iter().enumerate() {
            let connector = if i == last_idx {
                "└── "
            } else {
                "├── "
            };
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let suffix = if *is_dir { "/" } else { "" };
            writeln!(
                out,
                "{prefix}{connector}{size:>10}  {name}{suffix}",
                size = format_size(*size)
            )?;
            if *is_dir {
                let child_prefix =
                    format!("{prefix}{}", if i == last_idx { "    " } else { "│   " });
                walk(out, path, by_parent, depth + 1, max_depth, &child_prefix)?;
            }
        }
        Ok(())
    }

    if let Some((_, size, _)) = nodes.iter().find(|(p, _, _)| p == root) {
        writeln!(out, "{:>10}  {}", format_size(*size), root.display())?;
    }
    walk(out, root, &by_parent, 0, max_depth, "")
}
