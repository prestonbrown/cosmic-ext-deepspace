use scanner::{NodeKind, SizeMode, Tree, Walk, WalkOptions, ROOT};
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;

fn walk(root: &Path) -> Walk {
    let mut w = Walk::start(root, WalkOptions::default()).unwrap();
    w.wait();
    w
}

fn apparent(t: &Tree, p: &Path) -> u64 {
    t.size(t.find(p).expect("in tree"), SizeMode::Apparent)
}

#[test]
fn every_file_is_found_with_its_size() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    fs::create_dir_all(r.join("a/b")).unwrap();
    fs::write(r.join("a/b/f"), vec![1; 5000]).unwrap();
    fs::write(r.join("a/g"), vec![1; 300]).unwrap();
    symlink("g", r.join("a/link")).unwrap();
    let w = walk(r);
    let t = w.tree();
    let own = |p: &Path| fs::symlink_metadata(p).unwrap().len();
    assert_eq!(apparent(&t, &r.join("a/b")), 5000 + own(&r.join("a/b")));
    assert_eq!(t.entries(ROOT), 5);
    assert_eq!(
        t.kind(t.find(&r.join("a/link")).unwrap()),
        NodeKind::Symlink
    );
    let blocks = fs::metadata(r.join("a/b/f")).unwrap().blocks() * 512;
    assert_eq!(
        t.size(t.find(&r.join("a/b/f")).unwrap(), SizeMode::Allocated),
        blocks
    );
    let p = w.progress();
    assert!(p.done);
    assert_eq!(p.entries, 5);
    assert_eq!(p.bytes, t.size(ROOT, SizeMode::Allocated));
}

#[test]
fn many_folders_all_arrive() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..40 {
        for j in 0..10 {
            let d = tmp.path().join(format!("d{i}/e{j}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("f"), b"abc").unwrap();
        }
    }
    let w = walk(tmp.path());
    let t = w.tree();
    assert_eq!(t.entries(ROOT), 40 + 400 + 400);
    let files: u64 = (0..t.len() as u32)
        .filter(|&i| t.kind(i) == NodeKind::File)
        .map(|i| t.size(i, SizeMode::Apparent))
        .sum();
    assert_eq!(files, 1200);
}

#[test]
fn a_hard_linked_file_counts_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    fs::write(&a, vec![0; 9000]).unwrap();
    fs::hard_link(&a, &b).unwrap();
    let w = walk(tmp.path());
    let t = w.tree();
    assert_eq!(apparent(&t, &a) + apparent(&t, &b), 9000);
}

#[test]
fn symlinks_are_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("real")).unwrap();
    fs::write(tmp.path().join("real/f"), b"x").unwrap();
    symlink(tmp.path().join("real"), tmp.path().join("link")).unwrap();
    assert_eq!(walk(tmp.path()).tree().entries(ROOT), 3);
    let w = walk(&tmp.path().join("link"));
    assert_eq!(w.tree().kind(ROOT), NodeKind::Symlink);
    assert_eq!(w.tree().len(), 1);
}

#[test]
fn an_unreadable_folder_is_marked_and_the_rest_is_scanned() {
    let tmp = tempfile::tempdir().unwrap();
    let locked = tmp.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(tmp.path().join("open"), b"x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        fs::read_dir(&locked).is_err(),
        "run this test as a normal user, not root"
    );
    let w = walk(tmp.path());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let t = w.tree();
    let id = t.find(&locked).unwrap();
    assert!(t.is_unreadable(id));
    assert!(!t.is_unreadable(ROOT));
    assert_eq!(t.errors().len(), 1);
    assert_eq!(t.errors()[0].0, id);
    assert!(t.find(&tmp.path().join("open")).is_some());
}

#[test]
fn kernel_filesystems_and_missing_folders_are_refused() {
    assert!(Walk::start(Path::new("/proc"), WalkOptions::default()).is_err());
    assert!(Walk::start(Path::new("/no/such/folder"), WalkOptions::default()).is_err());
}

#[test]
fn a_file_root_is_a_single_item() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("f");
    fs::write(&f, vec![0; 100]).unwrap();
    let w = walk(&f);
    assert_eq!(w.tree().len(), 1);
    assert_eq!(w.tree().size(ROOT, SizeMode::Apparent), 100);
}

#[test]
fn a_canceled_walk_ends() {
    let mut w = Walk::start(Path::new("/usr"), WalkOptions::default()).unwrap();
    w.cancel();
    w.wait();
    assert!(w.progress().done && w.progress().canceled);
}

#[test]
fn a_finished_walk_is_not_canceled() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = Walk::start(dir.path(), WalkOptions::default()).unwrap();
    w.wait();
    assert!(w.progress().done && !w.progress().canceled);
}

#[test]
fn a_root_reached_through_a_link_is_named_by_its_real_path() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().canonicalize().unwrap().join("real");
    std::fs::create_dir_all(real.join("sub")).unwrap();
    std::os::unix::fs::symlink(&real, tmp.path().join("link")).unwrap();
    let mut w = Walk::start(&tmp.path().join("link/sub"), WalkOptions::default()).unwrap();
    w.wait();
    assert_eq!(w.tree().root_path(), real.join("sub"));
}

#[test]
fn stop_after_the_end_keeps_the_walk_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = Walk::start(tmp.path(), WalkOptions::default()).unwrap();
    w.wait();
    w.cancel();
    assert!(!w.progress().canceled);
}

#[test]
fn a_relative_or_dotted_root_becomes_the_plain_absolute_path() {
    // Cargo runs test binaries from the package folder.
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(walk(Path::new(".")).tree().root_path(), cwd);
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("f"), b"x").unwrap();
    let w = walk(&tmp.path().join("."));
    let real = tmp.path().canonicalize().unwrap();
    assert_eq!(w.tree().root_path(), real);
    assert_eq!(w.tree().entries(ROOT), 1);
}

#[test]
fn an_empty_folder_completes_with_nothing_in_it() {
    let tmp = tempfile::tempdir().unwrap();
    let w = walk(tmp.path());
    assert!(w.progress().done);
    assert_eq!(w.tree().entries(ROOT), 0);
}

mod rollup {
    use super::*;
    use proptest::prelude::*;

    /// Folders as (path inside the root, files in it), each file 4 KiB.
    fn layout() -> impl Strategy<Value = Vec<(std::path::PathBuf, u32)>> {
        (0u32..4, 1u32..4).prop_map(|(depth, fanout)| {
            let mut dirs = vec![(std::path::PathBuf::new(), fanout)];
            let mut level = vec![std::path::PathBuf::new()];
            for _ in 0..depth {
                level = level
                    .iter()
                    .flat_map(|d| (0..fanout).map(move |i| d.join(format!("d{i}"))))
                    .collect();
                dirs.extend(level.iter().map(|d| (d.clone(), fanout)));
            }
            dirs
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(25))]

        /// Every folder holds exactly its own size plus its children's, in
        /// both size modes, and counts every item below it.
        #[test]
        fn folders_add_up(dirs in layout()) {
            let tmp = tempfile::tempdir().unwrap();
            let r = tmp.path();
            let mut files = 0u64;
            for (rel, n) in &dirs {
                fs::create_dir_all(r.join(rel)).unwrap();
                for i in 0..*n {
                    fs::write(r.join(rel).join(format!("f{i}")), vec![0u8; 4096]).unwrap();
                    files += 1;
                }
            }
            let w = walk(r);
            let t = w.tree();
            prop_assert_eq!(t.entries(ROOT), files + dirs.len() as u64 - 1);
            for (rel, _) in &dirs {
                let id = t.find(&r.join(rel)).expect("folder in tree");
                let path = r.join(rel);
                let md = fs::symlink_metadata(&path).unwrap();
                let kids: Vec<_> = t.children(id).collect();
                for mode in [SizeMode::Allocated, SizeMode::Apparent] {
                    let own = match mode {
                        SizeMode::Allocated => md.blocks() * 512,
                        SizeMode::Apparent => md.len(),
                    };
                    let sum: u64 = kids.iter().map(|&c| t.size(c, mode)).sum();
                    prop_assert_eq!(t.size(id, mode), own + sum, "{:?} {:?}", path, mode);
                }
                let below: u64 = kids.iter().map(|&c| t.entries(c) + 1).sum();
                prop_assert_eq!(t.entries(id), below);
            }
        }
    }
}

#[test]
fn the_tree_cannot_be_changed_while_someone_reads_it() {
    let tmp = tempfile::tempdir().unwrap();
    let w = walk(tmp.path());
    let reading = w.tree();
    assert!(w.try_tree_mut().is_none());
    drop(reading);
    assert!(w.try_tree_mut().is_some());
}
