/// Which size to show: the space taken on disk (`st_blocks × 512`), or the
/// length of the contents, which is larger for small files and smaller for
/// sparse ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeMode {
    Allocated,
    Apparent,
}
