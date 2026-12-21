//! Sunburst geometry: which segments exist, where they are, and what is
//! under a point. Angles are fractions of a turn, clockwise from the top;
//! radii are fractions of the chart's radius.

use crate::color::{self, Rgb};
use scanner::{NodeId, NodeKind, SizeMode, Tree};

/// Rings drawn around the center.
pub const RINGS: usize = 6;
/// Radius of every ring edge, from the middle of the disk outward. Deeper
/// rings are thinner.
const EDGES: [f32; RINGS + 2] = [0.0, 0.24, 0.44, 0.61, 0.75, 0.86, 0.94, 1.0];
/// Radius in pixels the detail level is chosen for.
const TYPICAL_RADIUS: f32 = 450.0;
/// Narrowest segment worth drawing, in pixels along its outer edge.
const MIN_ARC: f32 = 2.0;
/// Most segments taken from one folder.
const MAX_PER_FOLDER: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// `None` for the items too small to draw on their own.
    pub id: Option<NodeId>,
    /// The folder this segment belongs to.
    pub parent: NodeId,
    /// 1 for the innermost ring.
    pub ring: usize,
    pub start: f32,
    pub end: f32,
    pub color: Rgb,
    /// Space that is not an item of the tree, with its size.
    pub extra: Option<(Extra, u64)>,
}

/// Parts of a whole disk that are not in the scanned tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extra {
    Free,
    /// In use, but not seen by the scan: unreadable folders, filesystem data.
    Hidden,
}

impl Extra {
    pub fn name(self) -> &'static str {
        match self {
            Extra::Free => "Free space",
            Extra::Hidden => "Hidden space",
        }
    }
}

/// Hidden space smaller than this share of the disk is left out: it is
/// mostly the filesystem's own bookkeeping.
const MIN_HIDDEN_SHARE: f64 = 0.005;

/// What a whole-disk scan leaves out: the disk's used space the scan did
/// not see, then its free space.
pub fn whole_disk(used: u64, free: u64, scanned: u64) -> Vec<(Extra, u64)> {
    let hidden = used.saturating_sub(scanned);
    let mut out = Vec::with_capacity(2);
    if hidden as f64 >= (used + free) as f64 * MIN_HIDDEN_SHARE {
        out.push((Extra::Hidden, hidden));
    }
    out.push((Extra::Free, free));
    out
}

/// Radius of a ring edge. Fractional values lie between two edges, which is
/// what the zoom animation passes through.
pub fn edge(i: f32) -> f32 {
    let i = i.clamp(0.0, (EDGES.len() - 1) as f32);
    let lo = i.floor() as usize;
    let hi = (lo + 1).min(EDGES.len() - 1);
    EDGES[lo] + (EDGES[hi] - EDGES[lo]) * i.fract()
}

/// The segments around `center`, inner rings before outer ones. `extras`
/// share the inner ring with the center's items, after them.
pub fn layout(
    tree: &Tree,
    center: NodeId,
    mode: SizeMode,
    extras: &[(Extra, u64)],
) -> Vec<Segment> {
    struct Folder {
        id: NodeId,
        start: f32,
        end: f32,
        hue: Option<f32>,
    }
    let mut out = Vec::new();
    let size = tree.size(center, mode);
    let whole = size + extras.iter().map(|e| e.1).sum::<u64>();
    let items_end = if whole == 0 {
        1.0
    } else {
        (size as f64 / whole as f64) as f32
    };
    let mut at = items_end;
    for &(extra, bytes) in extras {
        let end = at + (bytes as f64 / whole.max(1) as f64) as f32;
        if bytes > 0 {
            out.push(Segment {
                id: None,
                parent: center,
                ring: 1,
                start: at,
                end,
                color: color::extra(extra),
                extra: Some((extra, bytes)),
            });
        }
        at = end;
    }
    let mut ring_folders = vec![Folder {
        id: center,
        start: 0.0,
        end: items_end,
        hue: None,
    }];
    for ring in 1..=RINGS {
        let min_span = MIN_ARC / (TYPICAL_RADIUS * EDGES[ring + 1] * std::f32::consts::TAU);
        let mut next = Vec::new();
        for f in ring_folders {
            let size = tree.size(f.id, mode);
            if size == 0 {
                continue;
            }
            let per_byte = f64::from(f.end - f.start) / size as f64;
            let min_size = (f64::from(min_span) / per_byte).ceil().max(1.0) as u64;
            let largest = tree.largest_children(f.id, mode, min_size, MAX_PER_FOLDER);
            let mut at = f64::from(f.start);
            for id in largest.ids {
                let start = at as f32;
                at += tree.size(id, mode) as f64 * per_byte;
                let end = at as f32;
                let own_hue = color::hue_at((start + end) / 2.0);
                let branch = f.hue.unwrap_or(own_hue);
                let is_dir = tree.kind(id) == NodeKind::Dir;
                out.push(Segment {
                    id: Some(id),
                    parent: f.id,
                    ring,
                    start,
                    end,
                    color: color::segment(color::mix_hue(branch, own_hue), ring, is_dir),
                    extra: None,
                });
                if is_dir {
                    next.push(Folder {
                        id,
                        start,
                        end,
                        hue: Some(branch),
                    });
                }
            }
            if largest.rest_count > 0 && f.end - at as f32 >= min_span {
                out.push(Segment {
                    id: None,
                    parent: f.id,
                    ring,
                    start: at as f32,
                    end: f.end,
                    color: color::smaller_items(color::segment(
                        f.hue.unwrap_or(color::hue_at((at as f32 + f.end) / 2.0)),
                        ring,
                        true,
                    )),
                    extra: None,
                });
            }
        }
        ring_folders = next;
    }
    out
}

/// What lies under a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Center,
    /// Index into the segments.
    Segment(usize),
}

/// `x` and `y` are measured from the chart's middle, in fractions of its
/// radius, `y` downward.
pub fn hit(segments: &[Segment], x: f32, y: f32) -> Option<Hit> {
    let r = x.hypot(y);
    if r < EDGES[1] {
        return Some(Hit::Center);
    }
    let ring = (1..=RINGS).find(|&i| r < EDGES[i + 1])?;
    let angle = (x.atan2(-y) / std::f32::consts::TAU).rem_euclid(1.0);
    segments
        .iter()
        .position(|s| s.ring == ring && (s.start..s.end).contains(&angle))
        .map(Hit::Segment)
}

/// How the chart is seen while it zooms: where each angle and ring of the
/// final layout is drawn. [`Zoom::NONE`] is the resting state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    offset: f32,
    scale: f32,
    rings: f32,
}

impl Zoom {
    pub const NONE: Zoom = Zoom {
        offset: 0.0,
        scale: 1.0,
        rings: 0.0,
    };

    /// Start of opening a folder: the new layout squeezed into the place its
    /// segment had in the old one.
    pub fn into_folder(old: &Segment) -> Zoom {
        Zoom {
            offset: old.start,
            scale: old.end - old.start,
            rings: old.ring as f32,
        }
    }

    /// Start of going back up: the new layout stretched so that the folder
    /// left behind (its segment in the new layout) still fills the disk.
    pub fn out_of_folder(new: &Segment) -> Zoom {
        let span = (new.end - new.start).max(1e-3);
        Zoom {
            offset: -new.start / span,
            scale: 1.0 / span,
            rings: -(new.ring as f32),
        }
    }

    /// The state at `p` from 0 (this) to 1 (resting).
    pub fn at(self, p: f32) -> Zoom {
        let q = 1.0 - p;
        Zoom {
            offset: self.offset * q,
            scale: 1.0 + (self.scale - 1.0) * q,
            rings: self.rings * q,
        }
    }

    /// Drawn angles and radii of a segment: start, end, inner, outer.
    /// `None` when nothing of it shows.
    pub fn place(self, s: &Segment) -> Option<(f32, f32, f32, f32)> {
        let start = (self.offset + s.start * self.scale).clamp(0.0, 1.0);
        let end = (self.offset + s.end * self.scale).clamp(0.0, 1.0);
        let inner = edge(s.ring as f32 + self.rings);
        let outer = edge(s.ring as f32 + 1.0 + self.rings);
        (end - start > 1e-4 && outer - inner > 1e-3).then_some((start, end, inner, outer))
    }
}

/// Where a segment's label goes: `turn` is the point along the circle, as a
/// share of a full turn, and `width` the widest level line that fits there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub turn: f32,
    pub width: f32,
    pub lines: usize,
}

/// Where to put a label whose name is `name_w` pixels wide and whose name
/// and size, on two lines, need `both_w`. Level text has the least room
/// where a ring runs across it, so the label moves along the segment, from
/// its middle outward, to the first place that holds two lines, then one.
/// With room nowhere, it takes the widest place. `None` when not even one
/// short line fits.
pub fn label_spot(s: &Segment, radius: f32, line_h: f32, name_w: f32, both_w: f32) -> Option<Spot> {
    const ALONG: [f32; 9] = [0.5, 0.4, 0.6, 0.3, 0.7, 0.2, 0.8, 0.1, 0.9];
    let spots: Vec<Spot> = ALONG
        .iter()
        .filter_map(|t| {
            let turn = s.start + (s.end - s.start) * t;
            label_room(s, turn, radius, line_h).map(|(width, lines)| Spot { turn, width, lines })
        })
        .collect();
    spots
        .iter()
        .find(|p| p.lines == 2 && p.width >= both_w)
        .or_else(|| spots.iter().find(|p| p.width >= name_w))
        .or_else(|| spots.iter().max_by(|a, b| a.width.total_cmp(&b.width)))
        .copied()
}

/// How a segment's label is laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Placement {
    /// Level text centered on a spot in the segment.
    Level(Spot),
    /// Text bent along the ring, used where level text is too narrow.
    Arc(Bend),
}

/// Text along a ring, centered on `turn`. Radii are in pixels. `flip` turns
/// the letters so text on the lower half reads left to right; the name then
/// sits on the inner circle. `name_room` is the arc length the name may use;
/// `size_r` is the circle of the size line, when it fits whole.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bend {
    pub turn: f32,
    pub flip: bool,
    pub name_r: f32,
    pub name_room: f32,
    pub size_r: Option<f32>,
    /// The arc length the size line may use on `size_r`.
    pub size_room: f32,
}

/// Clear space kept at each end of bent text, in pixels.
const ARC_PAD: f32 = 6.0;

/// Where a label goes, for a name `name_w` pixels wide, a size line
/// `size_w` wide, and `least_w`, the narrowest room a cut name may have.
/// Level text where the whole name fits level; otherwise whichever has more
/// room, if that holds the whole name or at least `least_w`. `None` when nothing fits.
/// Without `arc_ok` (a name that must not be bent, such as right-to-left
/// text) only level text is used.
pub fn place_label(
    s: &Segment,
    radius: f32,
    line_h: f32,
    name_w: f32,
    size_w: f32,
    least_w: f32,
    arc_ok: bool,
) -> Option<Placement> {
    let level = label_spot(s, radius, line_h, name_w, name_w.max(size_w));
    let level_w = level.map_or(0.0, |p| p.width);
    if level_w >= name_w {
        return level.map(Placement::Level);
    }
    let bend = label_bend(s, radius, line_h, name_w, size_w).filter(|_| arc_ok);
    let bend_w = bend.map_or(0.0, |b| b.name_room);
    let need = name_w.min(least_w);
    if bend_w > level_w && bend_w >= need {
        bend.map(Placement::Arc)
    } else if level_w >= need {
        level.map(Placement::Level)
    } else {
        None
    }
}

/// Text along the middle of a segment's ring, or `None` where the ring is
/// shallower than a line. Two lines where the ring is deep enough and both
/// the name, `name_w` wide, and the size, `size_w`, fit whole on their circles.
fn label_bend(s: &Segment, radius: f32, line_h: f32, name_w: f32, size_w: f32) -> Option<Bend> {
    let (inner, outer) = (EDGES[s.ring] * radius, EDGES[s.ring + 1] * radius);
    let depth = outer - inner - 4.0;
    if depth < line_h {
        return None;
    }
    let mid_r = (inner + outer) / 2.0;
    let room = |r: f32| (s.end - s.start) * std::f32::consts::TAU * r - 2.0 * ARC_PAD;
    let turn = (s.start + s.end) / 2.0;
    let flip = (0.25..0.75).contains(&turn.rem_euclid(1.0));
    // The name is the upper line as read: outward, or inward when flipped.
    let up = if flip { -1.0 } else { 1.0 };
    let (name_r, size_r) = (mid_r + up * line_h / 2.0, mid_r - up * line_h / 2.0);
    let two = depth >= 2.0 * line_h && room(name_r) >= name_w && room(size_r) >= size_w;
    let bend = if two {
        Bend {
            turn,
            flip,
            name_r,
            name_room: room(name_r),
            size_r: Some(size_r),
            size_room: room(size_r),
        }
    } else {
        Bend {
            turn,
            flip,
            name_r: mid_r,
            name_room: room(mid_r),
            size_r: None,
            size_room: 0.0,
        }
    };
    (bend.name_room > 0.0).then_some(bend)
}

/// Widest level text line that fits a segment around the point at `turn`
/// on its middle circle, in pixels, and how many lines of `line_h` fit.
/// `None` when not even one does.
fn label_room(s: &Segment, turn: f32, radius: f32, line_h: f32) -> Option<(f32, usize)> {
    let (inner, outer) = (EDGES[s.ring] * radius, EDGES[s.ring + 1] * radius);
    let mid_r = (inner + outer) / 2.0;
    let angle = turn * std::f32::consts::TAU;
    let (cx, cy) = (mid_r * angle.sin(), -mid_r * angle.cos());
    let inside = |x: f32, y: f32| {
        let r = x.hypot(y);
        let t = x.atan2(-y).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
        (inner + 2.0..outer - 2.0).contains(&r) && t > s.start && t < s.end
    };
    // The widest box of a given height, checked along its top and bottom edge.
    let width_for = |h: f32| {
        let fits = |w: f32| {
            (0..=4).all(|i| {
                let x = cx - w / 2.0 + w * i as f32 / 4.0;
                inside(x, cy - h / 2.0) && inside(x, cy + h / 2.0) && inside(x, cy)
            })
        };
        let (mut lo, mut hi) = (0.0, 2.0 * radius);
        for _ in 0..9 {
            let mid = (lo + hi) / 2.0;
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    };
    const MIN_W: f32 = 34.0;
    let two = width_for(2.0 * line_h);
    if two >= MIN_W {
        return Some((two, 2));
    }
    let one = width_for(line_h);
    (one >= MIN_W).then_some((one, 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scanner::tree::{Entry, Listing};
    use scanner::ROOT;
    use std::ffi::OsStr;
    use std::path::PathBuf;

    fn entry(kind: NodeKind, size: u64) -> Entry {
        Entry {
            allocated: size,
            apparent: size,
            mtime: 0,
            kind,
            name_len: 0,
        }
    }

    fn add(t: &mut Tree, dir: NodeId, items: &[(&str, NodeKind, u64)]) -> NodeId {
        let mut l = Listing::default();
        for &(n, k, s) in items {
            l.push(OsStr::new(n), entry(k, s));
        }
        t.add_listing(dir, &l).unwrap()
    }

    /// Root of 100: folder `a` 50 (file `x` 25, 25 more in crumbs), file `b`
    /// 50.
    fn tree() -> Tree {
        let mut t = Tree::new(PathBuf::from("/r"), entry(NodeKind::Dir, 0));
        add(
            &mut t,
            ROOT,
            &[("b", NodeKind::File, 50_000), ("a", NodeKind::Dir, 0)],
        );
        let mut items = vec![("x", NodeKind::File, 25_000)];
        items.extend(std::iter::repeat_n(("c", NodeKind::File, 10), 2_500));
        add(&mut t, 2, &items);
        t
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn angles_are_true_to_size() {
        let segs = layout(&tree(), ROOT, SizeMode::Allocated, &[]);
        let a = segs.iter().find(|s| s.id == Some(2)).unwrap();
        let b = segs.iter().find(|s| s.id == Some(1)).unwrap();
        let x = segs.iter().find(|s| s.id == Some(3)).unwrap();
        assert!(near(a.end - a.start, 0.5) && near(b.end - b.start, 0.5));
        assert!(near(x.start, a.start) && near(x.end - x.start, 0.25));
        assert_eq!((a.ring, x.ring, x.parent), (1, 2, 2));
    }

    #[test]
    fn crumbs_become_one_segment_that_closes_the_gap() {
        let segs = layout(&tree(), ROOT, SizeMode::Allocated, &[]);
        let rest: Vec<_> = segs.iter().filter(|s| s.id.is_none()).collect();
        assert_eq!(rest.len(), 1);
        let a = segs.iter().find(|s| s.id == Some(2)).unwrap();
        assert!(near(rest[0].end, a.end) && near(rest[0].end - rest[0].start, 0.25));
        assert_eq!((rest[0].parent, rest[0].ring), (2, 2));
    }

    #[test]
    fn free_and_hidden_space_follow_the_items_on_the_inner_ring() {
        let t = tree();
        let size = t.size(ROOT, SizeMode::Allocated);
        let extras = [(Extra::Hidden, size / 2), (Extra::Free, size / 2)];
        let segs = layout(&t, ROOT, SizeMode::Allocated, &extras);
        let item_end = segs
            .iter()
            .filter(|s| s.id.is_some())
            .map(|s| s.end)
            .fold(0.0, f32::max);
        let hidden = segs
            .iter()
            .find(|s| s.extra.is_some_and(|e| e.0 == Extra::Hidden))
            .unwrap();
        let free = segs
            .iter()
            .find(|s| s.extra.is_some_and(|e| e.0 == Extra::Free))
            .unwrap();
        assert!(near(item_end, 0.5));
        assert!(near(hidden.start, 0.5) && near(hidden.end, 0.75) && near(free.end, 1.0));
        assert_eq!((hidden.ring, free.ring), (1, 1));
    }

    #[test]
    fn hidden_space_is_what_the_disk_uses_beyond_the_scan() {
        assert_eq!(
            whole_disk(1000, 500, 600),
            [(Extra::Hidden, 400), (Extra::Free, 500)]
        );
        // Under half a percent of the disk is bookkeeping, not worth a segment.
        assert_eq!(whole_disk(1000, 1000, 991), [(Extra::Free, 1000)]);
        assert_eq!(whole_disk(1000, 0, 1200), [(Extra::Free, 0)]);
    }

    #[test]
    fn an_empty_folder_has_no_segments() {
        let t = Tree::new(PathBuf::from("/r"), entry(NodeKind::Dir, 0));
        assert!(layout(&t, ROOT, SizeMode::Allocated, &[]).is_empty());
    }

    #[test]
    fn points_hit_the_segment_drawn_there() {
        let segs = layout(&tree(), ROOT, SizeMode::Allocated, &[]);
        let id_at = |x, y| match hit(&segs, x, y) {
            Some(Hit::Segment(i)) => segs[i].id,
            _ => None,
        };
        assert_eq!(hit(&segs, 0.0, 0.1), Some(Hit::Center));
        // `a` sorts first on equal size, so it takes the right half.
        assert_eq!(id_at(0.3, 0.0), Some(2));
        assert_eq!(id_at(-0.3, 0.0), Some(1));
        assert_eq!(id_at(0.3, -0.4), Some(3), "upper right, second ring");
        assert_eq!(hit(&segs, -0.5, 0.0), None, "nothing is inside a file");
        assert_eq!(hit(&segs, 0.9, 0.9), None, "outside the disk");
    }

    #[test]
    fn zooming_starts_where_the_old_view_ended() {
        let seg = |ring, start, end| Segment {
            id: None,
            parent: 0,
            ring,
            start,
            end,
            color: color::SMALLER_ITEMS,
            extra: None,
        };
        // Opening a folder that spanned 0.25..0.5 in ring 1.
        let z = Zoom::into_folder(&seg(1, 0.25, 0.5));
        let (s, e, inner, outer) = z.place(&seg(1, 0.0, 1.0)).unwrap();
        assert!(near(s, 0.25) && near(e, 0.5));
        assert!(
            near(inner, 0.44) && near(outer, 0.61),
            "its contents were in ring 2"
        );
        // Leaving it again: it fills the circle, its neighbor is out of view.
        let z = Zoom::out_of_folder(&seg(1, 0.25, 0.5));
        let (s, e, inner, _) = z.place(&seg(2, 0.25, 0.5)).unwrap();
        assert!(near(s, 0.0) && near(e, 1.0) && near(inner, 0.24));
        assert_eq!(z.place(&seg(1, 0.5, 0.75)), None);
        assert_eq!(z.at(1.0), Zoom::NONE);
    }

    #[test]
    fn labels_need_room() {
        let seg = |ring, start, end| Segment {
            id: Some(1),
            parent: 0,
            ring,
            start,
            end,
            color: color::SMALLER_ITEMS,
            extra: None,
        };
        let (w, lines) = label_room(&seg(1, 0.0, 0.5), 0.25, 400.0, 16.0).unwrap();
        // Ring 1 is 80 px deep here, and the text is level at 3 o'clock.
        assert!(lines == 2 && w > 60.0 && w < 80.0, "{w}");
        assert_eq!(
            label_spot(&seg(1, 0.0, 0.02), 400.0, 16.0, 10.0, 10.0),
            None
        );
        assert_eq!(
            label_spot(&seg(6, 0.2, 0.3), 400.0, 16.0, 10.0, 10.0),
            None,
            "thin outer ring"
        );
    }

    #[test]
    fn a_label_moves_along_its_segment_to_where_it_fits() {
        let seg = Segment {
            id: Some(1),
            parent: 0,
            ring: 1,
            start: 0.0,
            end: 0.5,
            color: color::SMALLER_ITEMS,
            extra: None,
        };
        // The middle is 3 o'clock, where ring 1 leaves about 75 px.
        let short = label_spot(&seg, 400.0, 16.0, 40.0, 50.0).unwrap();
        assert_eq!(short.turn, 0.25);
        let long = label_spot(&seg, 400.0, 16.0, 80.0, 80.0).unwrap();
        assert!(long.width >= 80.0 && long.lines == 2, "{long:?}");
        assert!((long.turn - 0.25).abs() > 0.04, "{long:?}");
        // Wider than anywhere: the widest place still gets the label.
        let huge = label_spot(&seg, 400.0, 16.0, 900.0, 900.0).unwrap();
        assert!(huge.width >= long.width, "{huge:?}");
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    fn ring_seg(ring: usize, start: f32, end: f32) -> Segment {
        Segment {
            id: Some(1),
            parent: 0,
            ring,
            start,
            end,
            color: color::SMALLER_ITEMS,
            extra: None,
        }
    }

    // "Downloads" at 12.5 px and "896.0 MiB" at 11.5 px, 7.75 and 7.13 px a
    // letter; a cut name keeps 9 letters, 69.75 px.
    const NAME_W: f32 = 69.75;
    const SIZE_W: f32 = 64.2;
    const LEAST_W: f32 = 69.75;

    #[test]
    fn a_big_segment_in_a_small_window_gets_its_name_along_the_ring() {
        // A 1080x720 window: radius 200, ring 1 runs 48..88 px, and
        // Downloads spans 0.0..0.29 from 12 o'clock.
        let seg = ring_seg(1, 0.0, 0.29);
        let level = label_spot(&seg, 200.0, 16.0, NAME_W, NAME_W);
        assert!(
            level.is_none_or(|p| p.width < NAME_W),
            "level text fits: {level:?}"
        );
        let Some(Placement::Arc(bend)) =
            place_label(&seg, 200.0, 16.0, NAME_W, SIZE_W, LEAST_W, true)
        else {
            panic!("no text along the ring");
        };
        assert!(close(bend.turn, 0.145) && !bend.flip, "{bend:?}");
        // The middle circle is 68 px; name above it, size below.
        assert!(close(bend.name_r, 76.0), "{bend:?}");
        assert!(close(bend.size_r.unwrap(), 60.0), "{bend:?}");
        // 0.29 turn of a 76 px circle is 138 px, less 6 px at each end.
        assert!((bend.name_room - 126.5).abs() < 0.5, "{bend:?}");
    }

    #[test]
    fn level_text_wins_where_the_whole_name_fits() {
        let seg = ring_seg(1, 0.0, 0.5);
        let p = place_label(&seg, 400.0, 16.0, 40.0, 40.0, LEAST_W, true);
        assert!(matches!(p, Some(Placement::Level(_))), "{p:?}");
    }

    #[test]
    fn text_on_the_lower_half_turns_to_read_left_to_right() {
        // The Downloads case mirrored below 3 o'clock, then left of 12.
        let Some(Placement::Arc(bend)) = place_label(
            &ring_seg(1, 0.21, 0.5),
            200.0,
            16.0,
            NAME_W,
            SIZE_W,
            LEAST_W,
            true,
        ) else {
            panic!("no text along the ring");
        };
        // Turned over, the line read first is the inner one.
        assert!(bend.flip && close(bend.name_r, 60.0), "{bend:?}");
        assert!(close(bend.size_r.unwrap(), 76.0), "{bend:?}");
        let Some(Placement::Arc(top)) = place_label(
            &ring_seg(1, 0.71, 1.0),
            200.0,
            16.0,
            NAME_W,
            SIZE_W,
            LEAST_W,
            true,
        ) else {
            panic!("no text along the ring");
        };
        assert!(!top.flip, "{top:?}");
    }

    #[test]
    fn the_size_line_shows_only_when_it_fits_whole() {
        let Some(Placement::Arc(bend)) = place_label(
            &ring_seg(1, 0.0, 0.29),
            200.0,
            16.0,
            NAME_W,
            120.0,
            LEAST_W,
            true,
        ) else {
            panic!("no text along the ring");
        };
        // 0.29 turn of the 60 px inner circle leaves 97 px.
        assert_eq!(bend.size_r, None);
        assert!(
            close(bend.name_r, 68.0),
            "one line sits in the middle: {bend:?}"
        );
    }

    #[test]
    fn a_long_name_is_cut_along_the_ring_when_that_keeps_more() {
        let p = place_label(
            &ring_seg(1, 0.0, 0.29),
            200.0,
            16.0,
            300.0,
            SIZE_W,
            LEAST_W,
            true,
        );
        let Some(Placement::Arc(bend)) = p else {
            panic!("{p:?}");
        };
        // One line, 0.29 turn of the 68 px circle less the ends.
        assert!(
            bend.size_r.is_none() && (bend.name_room - 111.9).abs() < 0.5,
            "{bend:?}"
        );
    }

    #[test]
    fn no_label_without_room_for_a_cut_name() {
        // 0.08 turn of the 68 px circle leaves 22 px.
        assert_eq!(
            place_label(
                &ring_seg(1, 0.0, 0.08),
                200.0,
                16.0,
                NAME_W,
                SIZE_W,
                LEAST_W,
                true
            ),
            None
        );
        // At 6 o'clock a narrow wedge holds a short level line,
        // but not 9 letters.
        let wedge = ring_seg(1, 0.45, 0.55);
        let level = label_spot(&wedge, 200.0, 16.0, NAME_W, NAME_W).expect("a short line fits");
        assert!(level.width < LEAST_W, "{level:?}");
        assert_eq!(
            place_label(&wedge, 200.0, 16.0, NAME_W, SIZE_W, LEAST_W, true),
            None
        );
        // Ring 6 is 12 px deep at this radius, too thin for a line.
        assert_eq!(
            place_label(
                &ring_seg(6, 0.0, 0.5),
                200.0,
                16.0,
                NAME_W,
                SIZE_W,
                LEAST_W,
                true
            ),
            None
        );
    }

    #[test]
    fn the_roomier_of_level_and_arc_gets_a_name_too_long_for_both() {
        // Radius 400, ring 1 from 0.05 to 0.15 turn: level text has about
        // 76.6 px, the arc 73.5 px; both hold a cut name of 69.75 px.
        let seg = ring_seg(1, 0.05, 0.15);
        let p = place_label(&seg, 400.0, 16.0, 300.0, SIZE_W, LEAST_W, true);
        let Some(Placement::Level(spot)) = p else {
            panic!("level text has more room: {p:?}");
        };
        assert!(spot.width > 76.0 && spot.width < 77.0, "{spot:?}");
        // Where the arc has more room it wins.
        let seg = ring_seg(1, 0.05, 0.29);
        let p = place_label(&seg, 400.0, 16.0, 300.0, SIZE_W, LEAST_W, true);
        assert!(matches!(p, Some(Placement::Arc(_))), "{p:?}");
    }

    #[test]
    fn all_of_the_lower_half_reads_left_to_right_and_the_upper_half_does_not() {
        // Segments 0.24 turn wide, centered on the given turn.
        let flipped = |turn: f32| {
            let seg = ring_seg(1, turn - 0.12, turn + 0.12);
            match place_label(&seg, 200.0, 16.0, NAME_W, SIZE_W, LEAST_W, true) {
                Some(Placement::Arc(b)) => b.flip,
                other => panic!("no text along the ring at {turn}: {other:?}"),
            }
        };
        for lower in [0.30, 0.45, 0.60, 0.70] {
            assert!(flipped(lower), "{lower}");
        }
        for upper in [0.14, 0.20, 0.80, 0.86] {
            assert!(!flipped(upper), "{upper}");
        }
    }

    #[test]
    fn a_name_that_must_not_bend_gets_level_text_or_nothing() {
        let seg = ring_seg(1, 0.0, 0.29);
        let p = place_label(&seg, 200.0, 16.0, NAME_W, SIZE_W, LEAST_W, false);
        assert!(!matches!(p, Some(Placement::Arc(_))), "{p:?}");
        // Level text that holds the whole name is still used.
        let p = place_label(
            &ring_seg(1, 0.0, 0.5),
            400.0,
            16.0,
            40.0,
            40.0,
            LEAST_W,
            false,
        );
        assert!(matches!(p, Some(Placement::Level(_))), "{p:?}");
    }

    #[test]
    fn the_size_line_has_its_own_room() {
        let Some(Placement::Arc(bend)) = place_label(
            &ring_seg(1, 0.0, 0.29),
            200.0,
            16.0,
            NAME_W,
            SIZE_W,
            LEAST_W,
            true,
        ) else {
            panic!("no text along the ring");
        };
        // 0.29 turn of the 60 px inner circle, less 6 px at each end.
        assert!((bend.size_room - 97.2).abs() < 0.5, "{bend:?}");
        assert!(bend.size_room >= SIZE_W);
    }
}
