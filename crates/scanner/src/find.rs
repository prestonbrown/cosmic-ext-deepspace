//! Finders over a scanned tree: largest files, name search, both narrowed by
//! a [`FileFilter`].
//!
//! Each makes one pass over the live items with a bounded heap, so the cost
//! is the tree size, not a sort of it. Removed items and the contents of
//! removed folders never appear.

use crate::event::NodeKind;
use crate::size::SizeMode;
use crate::tree::{NodeId, Tree, ROOT};
use crate::types::{category_of, Category};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::os::unix::ffi::OsStrExt;

/// Narrows a finder to files of one type, size and age. The default accepts
/// every file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileFilter {
    pub category: Option<Category>,
    /// Smallest size, inclusive.
    pub min_size: u64,
    /// The time ages are measured to, seconds since 1970.
    pub now: u64,
    /// Only files unchanged for more than this many seconds.
    pub older_than: Option<u64>,
    /// Only files unchanged for at most this many seconds.
    pub at_most: Option<u64>,
}

impl FileFilter {
    /// Whether nothing is narrowed.
    pub fn is_any(&self) -> bool {
        self.category.is_none()
            && self.min_size == 0
            && self.older_than.is_none()
            && self.at_most.is_none()
    }

    /// Whether a file with these properties passes. The age rules match
    /// [`crate::age_band`]: a file is older than an edge when its age is more
    /// than the edge.
    pub fn accepts(&self, category: impl FnOnce() -> Category, size: u64, mtime: u64) -> bool {
        let age = self.now.saturating_sub(mtime);
        size >= self.min_size
            && self.older_than.is_none_or(|e| age > e)
            && self.at_most.is_none_or(|e| age <= e)
            && self.category.is_none_or(|c| category() == c)
    }
}

/// The `limit` biggest files that pass `filter`, largest first.
pub fn largest_files(
    tree: &Tree,
    mode: SizeMode,
    limit: usize,
    filter: &FileFilter,
) -> Vec<NodeId> {
    top(tree, mode, limit, |id| accepts_file(tree, mode, id, filter))
}

fn accepts_file(tree: &Tree, mode: SizeMode, id: NodeId, filter: &FileFilter) -> bool {
    tree.kind(id) == NodeKind::File
        && filter.accepts(
            || category_of(tree, id),
            tree.size(id, mode),
            tree.mtime(id),
        )
}

/// Items whose name matches `query`, largest first. A query with `*` or `?`
/// is a glob over the whole name; any other is a substring. Case is ignored.
/// A filter that narrows anything leaves only the files that pass it.
pub fn search(
    tree: &Tree,
    query: &str,
    mode: SizeMode,
    limit: usize,
    filter: &FileFilter,
) -> Vec<NodeId> {
    if query.is_empty() {
        return Vec::new();
    }
    let matcher = Matcher::new(query);
    let any = filter.is_any();
    top(tree, mode, limit, |id| {
        matcher.matches(tree.name(id).as_bytes()) && (any || accepts_file(tree, mode, id, filter))
    })
}

/// Heap entries sort smallest-first: the root of the heap is the worst item
/// kept so far (smaller size, or the same size and a later id).
type Kept = Reverse<(u64, Reverse<NodeId>)>;

fn top(tree: &Tree, mode: SizeMode, limit: usize, accept: impl Fn(NodeId) -> bool) -> Vec<NodeId> {
    if limit == 0 {
        return Vec::new();
    }
    let mut heap: BinaryHeap<Kept> = BinaryHeap::with_capacity(limit + 1);
    let mut dirs = vec![ROOT];
    while let Some(dir) = dirs.pop() {
        for id in tree.children(dir) {
            if tree.kind(id) == NodeKind::Dir {
                dirs.push(id);
            }
            let size = tree.size(id, mode);
            let item = Reverse((size, Reverse(id)));
            if heap.len() == limit && heap.peek().is_some_and(|worst| item >= *worst) {
                continue;
            }
            if !accept(id) {
                continue;
            }
            heap.push(item);
            if heap.len() > limit {
                heap.pop();
            }
        }
    }
    // Ascending in `Reverse` is best first.
    heap.into_sorted_vec()
        .into_iter()
        .map(|Reverse((_, Reverse(id)))| id)
        .collect()
}

enum Matcher {
    Ascii { pattern: Vec<u8>, glob: bool },
    Unicode { pattern: Vec<char>, glob: bool },
}

impl Matcher {
    fn new(query: &str) -> Matcher {
        let glob = query.contains(['*', '?']);
        if query.is_ascii() {
            Matcher::Ascii {
                pattern: query.to_ascii_lowercase().into_bytes(),
                glob,
            }
        } else {
            Matcher::Unicode {
                pattern: query.to_lowercase().chars().collect(),
                glob,
            }
        }
    }

    fn matches(&self, name: &[u8]) -> bool {
        match self {
            Matcher::Ascii { pattern, glob } if name.is_ascii() => {
                if *glob {
                    glob_match(pattern, name, b'*', b'?', |a, b| {
                        a == b.to_ascii_lowercase()
                    })
                } else {
                    name.windows(pattern.len()).any(|w| {
                        w.iter()
                            .zip(pattern)
                            .all(|(a, b)| a.to_ascii_lowercase() == *b)
                    })
                }
            }
            Matcher::Ascii { pattern, glob } => {
                let pattern: Vec<char> = pattern.iter().map(|&b| char::from(b)).collect();
                unicode_matches(&pattern, *glob, name)
            }
            Matcher::Unicode { pattern, glob } => unicode_matches(pattern, *glob, name),
        }
    }
}

fn unicode_matches(pattern: &[char], glob: bool, name: &[u8]) -> bool {
    let text: Vec<char> = String::from_utf8_lossy(name)
        .to_lowercase()
        .chars()
        .collect();
    if glob {
        glob_match(pattern, &text, '*', '?', |a, b| a == b)
    } else {
        text.windows(pattern.len()).any(|w| w == pattern)
    }
}

/// `*` matches any run, `?` any one unit. Pattern units are compared to text
/// units with `eq(pattern, text)`. Linear in the text with one backtrack
/// point, so a hostile pattern cannot blow up.
fn glob_match<P: Copy + PartialEq, T: Copy>(
    pat: &[P],
    text: &[T],
    star: P,
    any: P,
    eq: impl Fn(P, T) -> bool,
) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pat.len() && pat[p] == star {
            resume = Some((p + 1, t));
            p += 1;
        } else if p < pat.len() && (pat[p] == any || eq(pat[p], text[t])) {
            p += 1;
            t += 1;
        } else if let Some((rp, rt)) = resume {
            resume = Some((rp, rt + 1));
            p = rp;
            t = rt + 1;
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|&c| c == star)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Entry, Listing};
    use std::ffi::OsStr;
    use std::path::PathBuf;

    const A: SizeMode = SizeMode::Allocated;
    const ANY: FileFilter = FileFilter {
        category: None,
        min_size: 0,
        now: 0,
        older_than: None,
        at_most: None,
    };

    fn entry(kind: NodeKind, allocated: u64, apparent: u64, mtime: u32) -> Entry {
        Entry {
            allocated,
            apparent,
            mtime,
            kind,
            name_len: 0,
        }
    }

    fn add(t: &mut Tree, dir: NodeId, items: &[(&str, NodeKind, u64, u64, u32)]) {
        let mut l = Listing::default();
        for &(n, k, a, p, m) in items {
            assert!(l.push(OsStr::new(n), entry(k, a, p, m)));
        }
        t.add_listing(dir, &l);
    }

    /// ids: 1 docs/  2 Big.ISO  3 notes.txt  4 old.log  5 same.bin
    ///      docs: 6 Report.pdf  7 a.txt  8 deep/  deep: 9 core.dump
    fn sample() -> Tree {
        use NodeKind::{Dir, File};
        let mut t = Tree::new(PathBuf::from("/r"), entry(Dir, 0, 0, 0));
        add(
            &mut t,
            ROOT,
            &[
                ("docs", Dir, 0, 0, 500),
                ("Big.ISO", File, 900, 100, 500),
                ("notes.txt", File, 10, 1000, 500),
                ("old.log", File, 50, 50, 100),
                ("same.bin", File, 50, 50, 500),
            ],
        );
        add(
            &mut t,
            1,
            &[
                ("Report.pdf", File, 300, 300, 200),
                ("a.txt", File, 5, 5, 100),
                ("deep", Dir, 0, 0, 500),
            ],
        );
        add(&mut t, 8, &[("core.dump", File, 700, 700, 50)]);
        t
    }

    #[test]
    fn largest_files_are_files_only_largest_first_with_ties_by_id() {
        let t = sample();
        assert_eq!(largest_files(&t, A, 4, &ANY), [2, 9, 6, 4]);
        assert_eq!(largest_files(&t, A, 100, &ANY), [2, 9, 6, 4, 5, 3, 7]);
        assert_eq!(largest_files(&t, A, 0, &ANY), Vec::<NodeId>::new());
    }

    #[test]
    fn size_mode_changes_the_order() {
        assert_eq!(
            largest_files(&sample(), SizeMode::Apparent, 3, &ANY),
            [3, 9, 6]
        );
    }

    #[test]
    fn removed_items_and_the_contents_of_removed_folders_disappear() {
        let mut t = sample();
        t.remove(2);
        t.remove(8);
        assert_eq!(largest_files(&t, A, 3, &ANY), [6, 4, 5]);
        t.remove(1);
        assert_eq!(largest_files(&t, A, 10, &ANY), [4, 5, 3]);
        assert!(search(&t, "core", A, 10, &ANY).is_empty());
    }

    /// Files last changed at 500 are 500 old at `now` = 1000.
    fn aged(older_than: u64, min_size: u64) -> FileFilter {
        FileFilter {
            now: 1000,
            older_than: Some(older_than),
            min_size,
            ..ANY
        }
    }

    #[test]
    fn age_and_size_rules_hold_at_their_edges() {
        let t = sample();
        // Older than 800 s: mtime strictly before 200: old.log, a.txt, core.dump.
        assert_eq!(largest_files(&t, A, 10, &aged(800, 0)), [9, 4, 7]);
        // A file exactly at the edge (Report.pdf, age 800) is not older.
        assert_eq!(largest_files(&t, A, 10, &aged(799, 0)), [9, 6, 4, 7]);
        // The size minimum is inclusive: old.log is exactly 50.
        assert_eq!(largest_files(&t, A, 10, &aged(800, 50)), [9, 4]);
        assert_eq!(largest_files(&t, A, 10, &aged(800, 51)), [9]);
        // Folders are never files, whatever their age.
        assert!(!largest_files(&t, A, 100, &aged(0, 0)).contains(&1));
    }

    #[test]
    fn an_age_band_has_an_inclusive_upper_edge() {
        let t = sample();
        let band = FileFilter {
            now: 1000,
            older_than: Some(800),
            at_most: Some(900),
            ..ANY
        };
        // Ages: core.dump 950, Report.pdf 800, old.log and a.txt 900.
        assert_eq!(largest_files(&t, A, 10, &band), [4, 7]);
    }

    #[test]
    fn a_type_filter_keeps_only_that_category() {
        let t = sample();
        let f = FileFilter {
            category: Some(Category::Documents),
            ..ANY
        };
        assert_eq!(largest_files(&t, A, 10, &f), [6, 3, 7]);
        let f = FileFilter {
            category: Some(Category::DiskImages),
            ..ANY
        };
        assert_eq!(largest_files(&t, A, 10, &f), [2]);
    }

    #[test]
    fn search_honors_the_filter_and_then_only_lists_files() {
        let t = sample();
        let f = FileFilter {
            category: Some(Category::Documents),
            ..ANY
        };
        assert_eq!(search(&t, "t", A, 10, &f), [6, 3, 7]);
        let big = FileFilter {
            min_size: 300,
            ..ANY
        };
        assert_eq!(search(&t, "e", A, 10, &big), [9, 6]);
        // Without a filter the folder "deep" is a hit.
        assert_eq!(search(&t, "deep", A, 10, &ANY), [8]);
        assert!(search(&t, "deep", A, 10, &big).is_empty());
    }

    #[test]
    fn search_is_a_case_insensitive_substring_largest_first() {
        let t = sample();
        assert_eq!(search(&t, "TXT", A, 10, &ANY), [3, 7]);
        assert_eq!(search(&t, "iso", A, 10, &ANY), [2]);
        assert_eq!(search(&t, "e", A, 3, &ANY), [8, 9, 6]);
        assert_eq!(search(&t, "", A, 10, &ANY), Vec::<NodeId>::new());
        assert_eq!(search(&t, "nomatch", A, 10, &ANY), Vec::<NodeId>::new());
    }

    #[test]
    fn search_finds_folders_too() {
        assert_eq!(search(&sample(), "deep", A, 10, &ANY), [8]);
    }

    #[test]
    fn a_glob_matches_the_whole_name() {
        let t = sample();
        assert_eq!(search(&t, "*.txt", A, 10, &ANY), [3, 7]);
        assert_eq!(search(&t, "*.TXT", A, 10, &ANY), [3, 7]);
        assert_eq!(search(&t, "a.t?t", A, 10, &ANY), [7]);
        // Not a substring: the pattern must cover the whole name.
        assert_eq!(search(&t, "txt*", A, 10, &ANY), Vec::<NodeId>::new());
        assert_eq!(search(&t, "notes.tx?", A, 10, &ANY), [3]);
        assert_eq!(search(&t, "?", A, 10, &ANY), Vec::<NodeId>::new());
        assert_eq!(search(&t, "r*t*f", A, 10, &ANY), [6]);
    }

    #[test]
    fn non_ascii_names_match_without_regard_to_case() {
        use NodeKind::{Dir, File};
        let mut t = Tree::new(PathBuf::from("/r"), entry(Dir, 0, 0, 0));
        add(
            &mut t,
            ROOT,
            &[
                ("Übersicht.txt", File, 5, 5, 1),
                ("a\u{ff}b", File, 1, 1, 1),
            ],
        );
        assert_eq!(search(&t, "übers", A, 10, &ANY), [1]);
        assert_eq!(search(&t, "ÜBERSICHT.T?T", A, 10, &ANY), [1]);
        assert_eq!(search(&t, "?\u{ff}?", A, 10, &ANY), [2]);
    }

    #[test]
    fn glob_backtracking_is_not_exponential() {
        let name = "a".repeat(200);
        let mut t = Tree::new(PathBuf::from("/r"), entry(NodeKind::Dir, 0, 0, 0));
        add(&mut t, ROOT, &[(&name, NodeKind::File, 1, 1, 1)]);
        assert!(search(&t, "*a*a*a*a*a*a*a*a*a*b", A, 10, &ANY).is_empty());
    }
}
