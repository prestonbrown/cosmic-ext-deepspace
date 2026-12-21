//! What kinds of files a scan holds, by extension, and how old the old
//! files are.

use crate::event::NodeKind;
use crate::size::SizeMode;
use crate::tree::{NodeId, Tree};

/// A kind of file, told from its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Video,
    Audio,
    Images,
    Documents,
    Archives,
    DiskImages,
    Packages,
    Code,
    Models,
    Print3d,
    BuildOutput,
    VersionControl,
    Other,
}

impl Category {
    pub const ALL: [Category; 13] = [
        Category::Video,
        Category::Audio,
        Category::Images,
        Category::Documents,
        Category::Archives,
        Category::DiskImages,
        Category::Packages,
        Category::Code,
        Category::Models,
        Category::Print3d,
        Category::BuildOutput,
        Category::VersionControl,
        Category::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Video => "Video",
            Category::Audio => "Audio",
            Category::Images => "Images",
            Category::Documents => "Documents",
            Category::Archives => "Archives",
            Category::DiskImages => "Disk images",
            Category::Packages => "Packages",
            Category::Code => "Code",
            Category::Models => "AI models",
            Category::Print3d => "3D and print",
            Category::BuildOutput => "Build output",
            Category::VersionControl => "Version control",
            Category::Other => "Other",
        }
    }
}

/// The category of a file name. Case is ignored; a name with no extension,
/// or only a leading dot, is `Other`.
pub fn classify(name: &str) -> Category {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return Category::Other;
    };
    if stem.is_empty() {
        return Category::Other;
    }
    let ext = ext.to_ascii_lowercase();
    match ext.as_str() {
        "mkv" | "mp4" | "m4v" | "mov" | "avi" | "webm" | "wmv" | "flv" | "mpg" | "mpeg"
        | "m2ts" | "ogv" => Category::Video,
        "mp3" | "flac" | "wav" | "ogg" | "oga" | "opus" | "m4a" | "aac" | "wma" | "aiff" => {
            Category::Audio
        }
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "svg" | "heic"
        | "heif" | "avif" | "psd" | "xcf" | "ico" => Category::Images,
        "pdf" | "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp"
        | "txt" | "md" | "rtf" | "epub" | "csv" => Category::Documents,
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "lz4" | "lzma" => {
            Category::Archives
        }
        "iso" | "img" | "qcow2" | "vdi" | "vmdk" | "vhd" | "vhdx" | "raw" => Category::DiskImages,
        "deb" | "rpm" | "appimage" | "flatpak" | "snap" | "apk" | "ipk" | "whl" | "exe" | "msi" => {
            Category::Packages
        }
        "gguf" | "safetensors" | "ckpt" | "pt" | "pth" | "onnx" | "tflite" => Category::Models,
        "stl" | "3mf" | "step" | "stp" | "gcode" | "bgcode" | "glb" | "gltf" | "blend" | "f3d" => {
            Category::Print3d
        }
        "o" | "a" | "so" | "rlib" | "rmeta" | "pch" | "gch" | "pcm" | "bc" | "elf" | "pdb"
        | "class" | "pyc" | "wasm" | "dll" | "lib" | "dylib" => Category::BuildOutput,
        "rs" | "c" | "h" | "cc" | "cpp" | "hpp" | "py" | "js" | "mjs" | "jsx" | "tsx" | "java"
        | "kt" | "go" | "rb" | "php" | "cs" | "swift" | "sh" | "lua" | "pl" | "html" | "css"
        | "scss" | "json" | "toml" | "yaml" | "yml" | "xml" | "sql" | "vue" | "svelte" => {
            Category::Code
        }
        _ => Category::Other,
    }
}

/// Folders whose files are build output when their names say nothing else.
const BUILD_DIRS: [&str; 6] = [
    "target",
    "build",
    "_build",
    "node_modules",
    ".gradle",
    "dist",
];

/// The category of file `id`: its extension first, then, for a name that
/// says nothing, the folder it sits in (inside `.git`, or a build folder).
pub fn category_of(tree: &Tree, id: NodeId) -> Category {
    let by_name = classify(&tree.name(id).to_string_lossy());
    if by_name != Category::Other {
        return by_name;
    }
    let mut built = false;
    for a in tree.ancestors(id) {
        let name = tree.name(a);
        if name == ".git" {
            return Category::VersionControl;
        }
        // The folder that was scanned says nothing about its own files.
        built |= a != crate::ROOT && BUILD_DIRS.iter().any(|b| name == *b);
    }
    if built {
        Category::BuildOutput
    } else {
        Category::Other
    }
}

/// How much of a scan one category holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeShare {
    pub category: Category,
    pub bytes: u64,
    pub files: u64,
}

/// Calls `f` for every file below `root` that has not been removed.
pub fn for_each_file(tree: &Tree, root: NodeId, mut f: impl FnMut(NodeId)) {
    let mut dirs = vec![root];
    while let Some(dir) = dirs.pop() {
        for id in tree.children(dir) {
            match tree.kind(id) {
                NodeKind::Dir => dirs.push(id),
                NodeKind::File => f(id),
                _ => {}
            }
        }
    }
}

/// The files below `root` by category, biggest first. Categories with no
/// files are left out; equal sizes keep the order of [`Category::ALL`].
pub fn breakdown(tree: &Tree, root: NodeId, mode: SizeMode) -> Vec<TypeShare> {
    let mut totals = [(0u64, 0u64); Category::ALL.len()];
    for_each_file(tree, root, |id| {
        let slot = &mut totals[category_of(tree, id) as usize];
        slot.0 += tree.size(id, mode);
        slot.1 += 1;
    });
    let mut shares: Vec<TypeShare> = Category::ALL
        .iter()
        .zip(totals)
        .filter(|(_, (_, files))| *files > 0)
        .map(|(&category, (bytes, files))| TypeShare {
            category,
            bytes,
            files,
        })
        .collect();
    shares.sort_by_key(|s| std::cmp::Reverse(s.bytes));
    shares
}

/// Old files that fall in one age band.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgeBand {
    pub bytes: u64,
    pub files: u64,
}

/// The band of a file last changed at `mtime`: the number of `edges` (ascending
/// ages in seconds) it is older than, less one. `None` when it is not older
/// than the first edge.
pub fn age_band(mtime: u64, now: u64, edges: &[u64]) -> Option<usize> {
    let age = now.saturating_sub(mtime);
    edges
        .iter()
        .take_while(|&&e| age > e)
        .count()
        .checked_sub(1)
}

/// The files at least `min_size` big, older than `edges[0]`, summed per band.
/// Band `i` runs from `edges[i]` to `edges[i + 1]`; the last has no end.
pub fn age_histogram(
    tree: &Tree,
    root: NodeId,
    mode: SizeMode,
    now: u64,
    edges: &[u64],
    min_size: u64,
) -> Vec<AgeBand> {
    let mut bands = vec![AgeBand::default(); edges.len()];
    for_each_file(tree, root, |id| {
        let size = tree.size(id, mode);
        if size < min_size {
            return;
        }
        if let Some(i) = age_band(tree.mtime(id), now, edges) {
            bands[i].bytes += size;
            bands[i].files += 1;
        }
    });
    bands
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Entry, Listing};
    use crate::ROOT;
    use std::ffi::OsStr;

    #[test]
    fn extensions_map_to_categories_without_regard_to_case() {
        let cases = [
            ("Movie.MKV", Category::Video),
            ("song.flac", Category::Audio),
            ("a.b.png", Category::Images),
            ("notes.PDF", Category::Documents),
            ("backup.tar.gz", Category::Archives),
            ("disk.QCOW2", Category::DiskImages),
            ("disk.raw", Category::DiskImages),
            ("app.AppImage", Category::Packages),
            ("x.deb", Category::Packages),
            ("main.rs", Category::Code),
            ("app.ts", Category::Other),
            ("clip.M2TS", Category::Video),
            ("model.gguf", Category::Models),
            ("part.3MF", Category::Print3d),
            ("libfoo.rlib", Category::BuildOutput),
            ("README", Category::Other),
            (".bashrc", Category::Other),
            ("weird.xyz", Category::Other),
        ];
        for (name, want) in cases {
            assert_eq!(classify(name), want, "{name}");
        }
    }

    fn entry(kind: NodeKind, size: u64, mtime: u32) -> Entry {
        Entry {
            allocated: size,
            apparent: size * 2,
            mtime,
            kind,
            name_len: 0,
        }
    }

    fn tree() -> Tree {
        let mut t = Tree::new("/d".into(), entry(NodeKind::Dir, 0, 0));
        let mut l = Listing::default();
        l.push(OsStr::new("sub"), entry(NodeKind::Dir, 0, 0));
        l.push(OsStr::new("a.mkv"), entry(NodeKind::File, 500, 100));
        l.push(OsStr::new("b.txt"), entry(NodeKind::File, 10, 100));
        t.add_listing(ROOT, &l).unwrap();
        let mut l = Listing::default();
        l.push(OsStr::new("c.MP4"), entry(NodeKind::File, 300, 100));
        l.push(OsStr::new("d.rs"), entry(NodeKind::File, 20, 100));
        l.push(OsStr::new("e.rs"), entry(NodeKind::File, 30, 100));
        t.add_listing(1, &l).unwrap();
        t
    }

    #[test]
    fn breakdown_sums_by_category_biggest_first() {
        let t = tree();
        let got = breakdown(&t, ROOT, SizeMode::Allocated);
        let got: Vec<_> = got.iter().map(|s| (s.category, s.bytes, s.files)).collect();
        assert_eq!(
            got,
            [
                (Category::Video, 800, 2),
                (Category::Code, 50, 2),
                (Category::Documents, 10, 1)
            ]
        );
        let apparent = breakdown(&t, ROOT, SizeMode::Apparent);
        assert_eq!(apparent[0].bytes, 1600);
    }

    #[test]
    fn breakdown_skips_removed_files_and_folders() {
        let mut t = tree();
        let c = t.find(std::path::Path::new("/d/sub/c.MP4")).unwrap();
        t.remove(c);
        let got = breakdown(&t, ROOT, SizeMode::Allocated);
        assert_eq!((got[0].category, got[0].bytes), (Category::Video, 500));
        t.remove(1);
        let got = breakdown(&t, ROOT, SizeMode::Allocated);
        let cats: Vec<_> = got.iter().map(|s| s.category).collect();
        assert_eq!(cats, [Category::Video, Category::Documents]);
    }

    #[test]
    fn age_bands_split_at_each_edge() {
        let edges = [10, 20, 30];
        assert_eq!(age_band(95, 100, &edges), None);
        assert_eq!(age_band(90, 100, &edges), None, "exactly on the edge");
        assert_eq!(age_band(89, 100, &edges), Some(0));
        assert_eq!(age_band(79, 100, &edges), Some(1));
        assert_eq!(age_band(69, 100, &edges), Some(2));
        assert_eq!(age_band(0, 100, &edges), Some(2));
        assert_eq!(age_band(200, 100, &edges), None, "from the future");
    }

    #[test]
    fn age_histogram_counts_big_old_files_per_band() {
        let t = tree();
        // Every file has mtime 100; at now = 125 they are 25 old.
        let bands = age_histogram(&t, ROOT, SizeMode::Allocated, 125, &[10, 20, 30], 25);
        assert_eq!(
            bands,
            [
                AgeBand::default(),
                AgeBand {
                    bytes: 830,
                    files: 3
                },
                AgeBand::default()
            ]
        );
    }

    #[test]
    fn a_nameless_file_takes_its_category_from_the_folder() {
        let mut t = Tree::new("/d".into(), entry(NodeKind::Dir, 0, 0));
        let mut l = Listing::default();
        l.push(OsStr::new(".git"), entry(NodeKind::Dir, 0, 0));
        l.push(OsStr::new("target"), entry(NodeKind::Dir, 0, 0));
        l.push(OsStr::new("loose"), entry(NodeKind::File, 1, 0));
        t.add_listing(ROOT, &l).unwrap();
        let mut l = Listing::default();
        l.push(OsStr::new("objects"), entry(NodeKind::Dir, 0, 0));
        t.add_listing(1, &l).unwrap();
        let mut l = Listing::default();
        l.push(OsStr::new("pack-1.pack"), entry(NodeKind::File, 1, 0));
        t.add_listing(4, &l).unwrap();
        let mut l = Listing::default();
        l.push(OsStr::new("app"), entry(NodeKind::File, 1, 0));
        l.push(OsStr::new("notes.md"), entry(NodeKind::File, 1, 0));
        t.add_listing(2, &l).unwrap();
        let of = |p: &str| category_of(&t, t.find(std::path::Path::new(p)).unwrap());
        assert_eq!(of("/d/.git/objects/pack-1.pack"), Category::VersionControl);
        assert_eq!(of("/d/target/app"), Category::BuildOutput);
        assert_eq!(
            of("/d/target/notes.md"),
            Category::Documents,
            "the name wins"
        );
        assert_eq!(of("/d/loose"), Category::Other);
    }

    #[test]
    fn a_scan_root_named_like_a_build_folder_does_not_make_build_output() {
        let mut t = Tree::new("/home/u/dist".into(), entry(NodeKind::Dir, 0, 0));
        let mut l = Listing::default();
        l.push(OsStr::new("photo"), entry(NodeKind::File, 1, 0));
        l.push(OsStr::new("setup.exe"), entry(NodeKind::File, 1, 0));
        l.push(OsStr::new("a.MSI"), entry(NodeKind::File, 1, 0));
        t.add_listing(ROOT, &l).unwrap();
        let of = |n: &str| {
            category_of(
                &t,
                t.find(&std::path::Path::new("/home/u/dist").join(n))
                    .unwrap(),
            )
        };
        assert_eq!(of("photo"), Category::Other);
        assert_eq!(of("setup.exe"), Category::Packages);
        assert_eq!(of("a.MSI"), Category::Packages);
    }
}
