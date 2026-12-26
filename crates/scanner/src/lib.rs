//! Parallel disk-usage scanner.
//!
//! [`Walk::start`] reads a folder with several threads into a [`Tree`] that
//! can be looked at while it grows. Sizes are allocated (`st_blocks × 512`)
//! or apparent; see [`crate::size`].

#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

pub mod cleanup;
mod cleanup_linux;
pub mod disks;
pub mod dupes;
pub mod elevated;
pub mod estimate;
pub mod event;
pub mod find;
pub mod format;
pub mod fs_filter;
pub mod history;
pub mod remove;
pub mod restore;
mod rmtree;
pub mod size;
pub mod tree;
pub mod types;
pub mod walk;

pub use cleanup::{
    age_checked, cleanup, file_seen, trash_contents, CleanupDirs, CleanupItem, CleanupKind,
};
pub use cleanup_linux::{cleanup_commands, CleanupCommand, SystemFacts};
pub use disks::{disks, Disk};
pub use dupes::{Dupes, FileCopy};
pub use estimate::{
    choose_expected, expected_for, fraction, left_text, Basis, Expected, Remaining,
};
pub use event::{
    event_to_line, line_to_event, parse_progress_line, progress_line, Node, NodeKind, ScanEvent,
};
pub use find::{largest_files, search, FileFilter};
pub use format::format_size;
pub use history::{changes, Change, Snapshot};
pub use remove::{
    admin_refusal, in_trash, is_trash_folder, refusal, remove, Failure, FileState, Removal, Target,
};
pub use restore::restore;
pub use size::SizeMode;
pub use tree::{Largest, NodeId, Tree, ROOT};
pub use types::{
    age_band, age_histogram, breakdown, category_of, classify, for_each_file, AgeBand, Category,
    TypeShare,
};
pub use walk::{Walk, WalkOptions, WalkProgress};
