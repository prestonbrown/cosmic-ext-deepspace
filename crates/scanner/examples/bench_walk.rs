//! `cargo run --release -p scanner --example bench_walk -- FOLDER`: walk time
//! and memory.

fn main() {
    let root = std::env::args().nth(1).expect("usage: bench_walk FOLDER");
    let mut w = scanner::Walk::start(root.as_ref(), Default::default()).expect("scan starts");
    w.wait();
    let p = w.progress();
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let rss = status
        .lines()
        .find(|l| l.starts_with("VmHWM"))
        .unwrap_or("VmHWM unknown");
    println!(
        "{} entries, {} bytes, {:.2?}, {rss}",
        p.entries, p.bytes, p.elapsed
    );
}
