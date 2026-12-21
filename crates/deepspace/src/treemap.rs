//! Treemap geometry: where each item of the chart's segments goes in a
//! rectangle, and what is under a point. Items are squarified (Bruls,
//! Huizing and van Wijk): each row of tiles is as square as it can be.
//!
//! The segments of [`crate::chart::layout`] already hold the folder
//! hierarchy, the fold of tiny items into one block, and the free and hidden
//! space; a segment's span is its share of the whole, so the tree is walked
//! once, there, and not again here.

use crate::chart::Segment;
use std::collections::HashMap;

/// Folder levels drawn; deeper items are only part of their folder's tile.
pub const MAX_DEPTH: usize = 3;
/// Height of the strip that carries a folder's name.
pub const HEADER_H: f32 = 18.0;
/// Space between a folder's edge and the tiles inside it.
const PAD: f32 = 2.0;
/// Least room a folder needs to show its children: header included.
const MIN_NEST_W: f32 = 40.0;
const MIN_NEST_H: f32 = HEADER_H + 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn area(&self) -> f32 {
        self.w * self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    /// Index into the segments this tile shows.
    pub segment: usize,
    pub rect: Rect,
    /// Height of the name strip at the top, 0 for a tile without children.
    pub header: f32,
}

/// Tiles for `segments` in a `width` by `height` rectangle: parents before
/// their children, so the last tile under a point is the innermost one.
pub fn layout(segments: &[Segment], width: f32, height: f32) -> Vec<Tile> {
    let mut children: HashMap<_, Vec<usize>> = HashMap::new();
    let mut top = Vec::new();
    for (i, s) in segments.iter().enumerate() {
        if s.ring == 1 {
            top.push(i);
        } else {
            children.entry(s.parent).or_default().push(i);
        }
    }
    let mut out = Vec::with_capacity(segments.len());
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        w: width,
        h: height,
    };
    place(segments, &children, top, whole, &mut out);
    out
}

fn place(
    segments: &[Segment],
    children: &HashMap<scanner::NodeId, Vec<usize>>,
    mut items: Vec<usize>,
    into: Rect,
    out: &mut Vec<Tile>,
) {
    let span = |i: usize| f64::from(segments[i].end - segments[i].start);
    items.retain(|&i| span(i) > 0.0);
    items.sort_by(|&a, &b| span(b).total_cmp(&span(a)));
    let weights: Vec<f64> = items.iter().map(|&i| span(i)).collect();
    for (&i, rect) in items.iter().zip(squarify(&weights, into)) {
        let s = &segments[i];
        let inside =
            s.id.and_then(|id| children.get(&id))
                .filter(|_| s.ring < MAX_DEPTH && rect.w >= MIN_NEST_W && rect.h >= MIN_NEST_H);
        match inside {
            Some(kids) => {
                out.push(Tile {
                    segment: i,
                    rect,
                    header: HEADER_H,
                });
                let body = Rect {
                    x: rect.x + PAD,
                    y: rect.y + HEADER_H,
                    w: rect.w - 2.0 * PAD,
                    h: rect.h - HEADER_H - PAD,
                };
                place(segments, children, kids.clone(), body, out);
            }
            None => out.push(Tile {
                segment: i,
                rect,
                header: 0.0,
            }),
        }
    }
}

/// Splits `into` among `weights` (largest first), one rectangle each, with
/// areas in proportion to the weights.
fn squarify(weights: &[f64], into: Rect) -> Vec<Rect> {
    let total: f64 = weights.iter().sum();
    if total <= 0.0 || into.w <= 0.0 || into.h <= 0.0 {
        return Vec::new();
    }
    let scale = f64::from(into.area()) / total;
    let areas: Vec<f64> = weights.iter().map(|w| w * scale).collect();
    let mut out = Vec::with_capacity(areas.len());
    let (mut x, mut y) = (f64::from(into.x), f64::from(into.y));
    let (mut w, mut h) = (f64::from(into.w), f64::from(into.h));
    let mut at = 0;
    while at < areas.len() {
        let side = w.min(h);
        let mut end = at + 1;
        let mut sum = areas[at];
        let mut worst = worst_ratio(&areas[at..end], sum, side);
        while end < areas.len() {
            let next = sum + areas[end];
            let ratio = worst_ratio(&areas[at..=end], next, side);
            if ratio > worst {
                break;
            }
            worst = ratio;
            sum = next;
            end += 1;
        }
        // The row runs along the short side; its thickness takes its share
        // of the long one.
        let thickness = if sum > 0.0 { sum / side } else { 0.0 };
        let last = end == areas.len();
        let mut along = 0.0;
        for (k, &a) in areas[at..end].iter().enumerate() {
            let length = if k + 1 == end - at {
                side - along
            } else {
                a / thickness.max(f64::MIN_POSITIVE)
            };
            let r = if w >= h {
                Rect {
                    x: x as f32,
                    y: (y + along) as f32,
                    w: thickness as f32,
                    h: length as f32,
                }
            } else {
                Rect {
                    x: (x + along) as f32,
                    y: y as f32,
                    w: length as f32,
                    h: thickness as f32,
                }
            };
            along += length;
            out.push(r);
        }
        if w >= h {
            x += thickness;
            w = if last { 0.0 } else { w - thickness };
        } else {
            y += thickness;
            h = if last { 0.0 } else { h - thickness };
        }
        at = end;
    }
    out
}

/// The worst aspect ratio in a row of `areas` totaling `sum` along `side`.
fn worst_ratio(areas: &[f64], sum: f64, side: f64) -> f64 {
    let max = areas.iter().copied().fold(0.0, f64::max);
    let min = areas.iter().copied().fold(f64::INFINITY, f64::min);
    let s2 = side * side;
    (s2 * max / (sum * sum)).max(sum * sum / (s2 * min))
}

/// The segment drawn at a point: a folder's name strip and the margin around
/// its children belong to the folder.
pub fn hit(tiles: &[Tile], x: f32, y: f32) -> Option<usize> {
    tiles
        .iter()
        .rev()
        .find(|t| t.rect.contains(x, y))
        .map(|t| t.segment)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgb;

    fn seg(id: Option<u32>, parent: u32, ring: usize, start: f32, end: f32) -> Segment {
        Segment {
            id,
            parent,
            ring,
            start,
            end,
            color: Rgb(0.5, 0.5, 0.5),
            extra: None,
        }
    }

    /// Root folder 0 with: folder 1 (half, holding 2, 3 and a smaller-items
    /// block), folder 4 (30%), file 5 (15%) and a smaller-items block (5%).
    fn sample() -> Vec<Segment> {
        vec![
            seg(Some(1), 0, 1, 0.0, 0.5),
            seg(Some(4), 0, 1, 0.5, 0.8),
            seg(Some(5), 0, 1, 0.8, 0.95),
            seg(None, 0, 1, 0.95, 1.0),
            seg(Some(2), 1, 2, 0.0, 0.3),
            seg(Some(3), 1, 2, 0.3, 0.45),
            seg(None, 1, 2, 0.45, 0.5),
            seg(Some(6), 4, 2, 0.5, 0.65),
            seg(Some(7), 4, 2, 0.65, 0.8),
        ]
    }

    const W: f32 = 800.0;
    const H: f32 = 600.0;

    fn tile_of(tiles: &[Tile], segment: usize) -> &Tile {
        tiles.iter().find(|t| t.segment == segment).unwrap()
    }

    #[test]
    fn area_follows_size() {
        let segs = sample();
        let tiles = layout(&segs, W, H);
        for (i, share) in [(0, 0.5), (1, 0.3), (2, 0.15), (3, 0.05)] {
            let got = tile_of(&tiles, i).rect.area() / (W * H);
            assert!((got - share).abs() < 1e-3, "segment {i}: {got} vs {share}");
        }
        assert_eq!(
            tiles.len(),
            segs.len(),
            "the smaller-items blocks get tiles"
        );
    }

    #[test]
    fn children_sit_inside_their_folder_and_never_overlap() {
        let segs = sample();
        let tiles = layout(&segs, W, H);
        for t in &tiles {
            let s = &segs[t.segment];
            if s.ring > 1 {
                let parent = tiles
                    .iter()
                    .find(|p| segs[p.segment].id == Some(s.parent))
                    .unwrap();
                let (p, c) = (parent.rect, t.rect);
                assert!(parent.header > 0.0);
                assert!(c.x >= p.x - 1e-3 && c.x + c.w <= p.x + p.w + 1e-3);
                assert!(c.y >= p.y + parent.header - 1e-3 && c.y + c.h <= p.y + p.h + 1e-3);
            }
        }
        for (i, a) in tiles.iter().enumerate() {
            for b in &tiles[i + 1..] {
                if segs[a.segment].parent == segs[b.segment].parent {
                    let (a, b) = (a.rect, b.rect);
                    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
                    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
                    assert!(w <= 1e-3 || h <= 1e-3, "siblings overlap: {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn tiles_stay_reasonably_square() {
        // 24 items of slowly falling size.
        let segs: Vec<Segment> = {
            let raw: Vec<f32> = (0..24).map(|i| 1.0 / (1.0 + i as f32 * 0.7)).collect();
            let total: f32 = raw.iter().sum();
            let mut at = 0.0;
            raw.iter()
                .enumerate()
                .map(|(i, w)| {
                    let s = seg(Some(i as u32 + 1), 0, 1, at, at + w / total);
                    at += w / total;
                    s
                })
                .collect()
        };
        for t in layout(&segs, W, H) {
            let ratio = t.rect.w.max(t.rect.h) / t.rect.w.min(t.rect.h);
            assert!(ratio < 4.0, "tile {} is {ratio:.1} to 1", t.segment);
        }
    }

    #[test]
    fn a_pressed_point_finds_the_drawn_item() {
        let segs = sample();
        let tiles = layout(&segs, W, H);
        for t in &tiles {
            let r = t.rect;
            let inside_body = (r.x + r.w / 2.0, r.y + t.header + (r.h - t.header) / 2.0);
            let found = hit(&tiles, inside_body.0, inside_body.1).unwrap();
            if t.header > 0.0 {
                assert!(segs[found].parent == segs[t.segment].id.unwrap() || found == t.segment);
                assert_eq!(
                    hit(&tiles, r.x + 1.0, r.y + 1.0),
                    Some(t.segment),
                    "the strip"
                );
            } else {
                assert_eq!(found, t.segment);
            }
        }
        assert_eq!(hit(&tiles, -1.0, 5.0), None);
        assert_eq!(hit(&tiles, W + 1.0, 5.0), None);
    }

    #[test]
    fn small_folders_show_no_children() {
        let segs = sample();
        let tiles = layout(&segs, 60.0, 40.0);
        assert!(tiles.iter().all(|t| segs[t.segment].ring == 1));
        assert!(tiles.iter().all(|t| t.header == 0.0));
    }

    #[test]
    fn nothing_deeper_than_the_depth_limit() {
        let mut segs = sample();
        segs.push(seg(Some(8), 2, 3, 0.0, 0.2));
        segs.push(seg(Some(9), 8, 4, 0.0, 0.1));
        let tiles = layout(&segs, 2000.0, 2000.0);
        assert!(tiles.iter().any(|t| segs[t.segment].ring == 3));
        assert!(tiles.iter().all(|t| segs[t.segment].ring <= MAX_DEPTH));
    }

    #[test]
    fn empty_input_has_no_tiles() {
        assert!(layout(&[], W, H).is_empty());
        assert!(layout(&sample(), 0.0, 0.0).is_empty());
    }
}
