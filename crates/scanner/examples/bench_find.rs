//! `cargo run --release -p scanner --example bench_find -- FOLDER`: scan
//! FOLDER (read only), then time each finder.

use scanner::{largest_files, search, FileFilter, SizeMode};
use std::time::Instant;

fn main() {
    let root = std::env::args().nth(1).expect("usage: bench_find FOLDER");
    let mut w = scanner::Walk::start(root.as_ref(), Default::default()).expect("scan starts");
    w.wait();
    let tree = w.tree();
    println!("{} entries", tree.len());
    let mode = SizeMode::Allocated;
    let t = Instant::now();
    let n = largest_files(&tree, mode, 100, &FileFilter::default()).len();
    println!("largest_files: {n} hits in {:.1?}", t.elapsed());
    let t = Instant::now();
    let n = largest_files(
        &tree,
        mode,
        100,
        &FileFilter {
            now: 1_700_000_000,
            older_than: Some(100_000_000),
            min_size: 1 << 20,
            ..Default::default()
        },
    )
    .len();
    println!("old_files: {n} hits in {:.1?}", t.elapsed());
    for q in ["readme", "*.rs", "Cargo.t?ml"] {
        let t = Instant::now();
        let n = search(&tree, q, mode, 100, &FileFilter::default()).len();
        println!("search {q:?}: {n} hits in {:.1?}", t.elapsed());
    }
}
