//! Draws the sunburst and turns pointer events into messages.

use crate::app::Message;
use crate::arctext;
use crate::browse::Browse;
use crate::chart::{self, Bend, Hit, Placement, Segment, Zoom};
use crate::color::{self, Rgb};
use cosmic::iced::alignment::Vertical;
use cosmic::iced::core::text::{Alignment, Shaping};
use cosmic::iced::widget::canvas::{self, Cache, Frame, Geometry, LineJoin, Path, Stroke, Text};
use cosmic::iced::{mouse, Color, Point, Rectangle, Vector};
use cosmic::{Renderer, Theme};
use scanner::{NodeId, NodeKind};
use std::cell::{Cell, RefCell};

const MARGIN: f32 = 10.0;
pub(crate) const LABEL_PX: f32 = 12.5;
pub(crate) const LABEL_LINE: f32 = 16.0;
pub(crate) const DIVIDER_PX: f32 = 1.0;
pub(crate) const OUTLINE_PX: f32 = 3.0;

pub struct Sunburst<'a> {
    pub browse: &'a Browse,
    pub cache: &'a Cache,
    pub zoom: Zoom,
    /// Item under the pointer, here or in the list.
    pub hovered: Option<NodeId>,
    pub marked: &'a [NodeId],
}

#[derive(Default)]
pub struct State {
    hovered: Cell<Option<NodeId>>,
}

struct Disk {
    middle: Point,
    radius: f32,
}

impl Disk {
    fn new(bounds: Rectangle) -> Disk {
        Disk {
            middle: Point::new(bounds.width / 2.0, bounds.height / 2.0),
            radius: (bounds.width.min(bounds.height) / 2.0 - MARGIN).max(1.0),
        }
    }

    fn at(&self, turn: f32, r: f32) -> Point {
        let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
        Point::new(
            self.middle.x + r * sin * self.radius,
            self.middle.y - r * cos * self.radius,
        )
    }

    /// Outline of a ring segment, with a point about every 5 pixels.
    fn segment(&self, (start, end, inner, outer): (f32, f32, f32, f32)) -> Path {
        let span = end - start;
        let steps = |r: f32| {
            ((span * std::f32::consts::TAU * r * self.radius / 5.0).ceil() as usize).clamp(1, 400)
        };
        Path::new(|b| {
            let n = steps(outer);
            b.move_to(self.at(start, outer));
            for i in 1..=n {
                b.line_to(self.at(start + span * i as f32 / n as f32, outer));
            }
            let n = steps(inner);
            for i in (0..=n).rev() {
                b.line_to(self.at(start + span * i as f32 / n as f32, inner));
            }
            b.close();
        })
    }
}

impl Sunburst<'_> {
    fn hit(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Hit> {
        if self.zoom != Zoom::NONE {
            return None;
        }
        let p = cursor.position_in(bounds)?;
        let d = Disk::new(bounds);
        chart::hit(
            &self.browse.segments,
            (p.x - d.middle.x) / d.radius,
            (p.y - d.middle.y) / d.radius,
        )
    }

    fn id_at(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<NodeId> {
        match self.hit(bounds, cursor)? {
            Hit::Segment(i) => self.browse.segments[i].id,
            Hit::Center => None,
        }
    }

    fn draw_all(&self, frame: &mut Frame, disk: &Disk, theme: &Theme) {
        let t = theme.cosmic();
        let gap = Stroke::default()
            .with_color(t.bg_color().into())
            .with_width(DIVIDER_PX)
            .with_line_join(LineJoin::Round);
        for s in &self.browse.segments {
            if let Some(place) = self.zoom.place(s) {
                let path = disk.segment(place);
                frame.fill(&path, Color::from(s.color));
                frame.stroke(&path, gap);
            }
        }
        let on: Color = t.primary(false).component.on.into();
        let hub = Path::circle(disk.middle, chart::edge(1.0) * disk.radius - 1.0);
        frame.fill(&hub, Color::from(t.primary(false).component.base));
        if let Some(f) = &self.browse.folder {
            let width = chart::edge(1.0) * disk.radius * 1.7;
            let line = |content: String, dy: f32, size: f32, font, color| Text {
                content: fit(&content, width, size).unwrap_or_default(),
                position: Point::new(disk.middle.x, disk.middle.y + dy),
                max_width: width,
                ..label(String::new(), size, font, color)
            };
            frame.fill_text(line(
                f.name.clone(),
                -11.0,
                15.0,
                cosmic::font::semibold(),
                on,
            ));
            let size = scanner::format_size(f.size);
            frame.fill_text(line(size, 10.0, 18.0, cosmic::font::default(), on));
        }
        if self.zoom == Zoom::NONE {
            for s in &self.browse.segments {
                self.draw_label(frame, disk, s);
            }
        }
    }

    fn draw_label(&self, frame: &mut Frame, disk: &Disk, s: &Segment) {
        let extra = s
            .extra
            .map(|(e, bytes)| (e.name().to_string(), scanner::format_size(bytes)));
        let Some((name, size)) =
            s.id.and_then(|id| self.browse.labels.get(&id))
                .or(extra.as_ref())
        else {
            return;
        };
        let (name_w, size_w) = (text_width(name, LABEL_PX), text_width(size, LABEL_PX - 1.0));
        let least = least_width(LABEL_PX);
        let color = color::text_on(s.color);
        let arc_ok = !arctext::has_rtl(name);
        match chart::place_label(s, disk.radius, LABEL_LINE, name_w, size_w, least, arc_ok) {
            Some(Placement::Level(spot)) => draw_level(frame, disk, s, spot, name, size, color),
            Some(Placement::Arc(bend)) => draw_arc(frame, disk, bend, name, size, color),
            None => {}
        }
    }
}

fn draw_level(
    frame: &mut Frame,
    disk: &Disk,
    s: &Segment,
    spot: chart::Spot,
    name: &str,
    size: &str,
    color: Color,
) {
    let (width, lines) = (spot.width, spot.lines);
    let Some(name) = fit(name, width, LABEL_PX) else {
        return;
    };
    let mid = (chart::edge(s.ring as f32) + chart::edge(s.ring as f32 + 1.0)) / 2.0;
    let at = disk.at(spot.turn, mid);
    // A size that would be cut says nothing, so the label keeps one line.
    let size = (lines == 2)
        .then(|| fit(size, width, LABEL_PX - 1.0))
        .flatten();
    let size = size.filter(|f| !f.ends_with('…'));
    let two = size.is_some();
    frame.fill_text(Text {
        position: Point::new(at.x, at.y - if two { LABEL_LINE / 2.0 } else { 0.0 }),
        max_width: width,
        ..label(name, LABEL_PX, cosmic::font::default(), color)
    });
    if let Some(size) = size {
        let color = Color { a: 0.8, ..color };
        frame.fill_text(Text {
            position: Point::new(at.x, at.y + LABEL_LINE / 2.0),
            max_width: width,
            ..label(size, LABEL_PX - 1.0, cosmic::font::default(), color)
        });
    }
}

fn draw_arc(frame: &mut Frame, disk: &Disk, bend: Bend, name: &str, size: &str, color: Color) {
    let Some(name) =
        arctext::fit_measured(name, bend.name_room, LABEL_PX, |c| advance(c, LABEL_PX))
    else {
        return;
    };
    along(frame, disk, &bend, bend.name_r, &name, LABEL_PX, color);
    if let Some(r) = bend.size_r {
        let size_px = LABEL_PX - 1.0;
        // The size line is drawn whole or not at all.
        if arctext::fits(size, bend.size_room, |c| advance(c, size_px)) {
            along(
                frame,
                disk,
                &bend,
                r,
                size,
                size_px,
                Color { a: 0.8, ..color },
            );
        }
    }
}

/// Draws `content` centered on `bend.turn` along the circle of radius `r`
/// pixels, each cluster turned to the circle.
fn along(
    frame: &mut Frame,
    disk: &Disk,
    bend: &Bend,
    r: f32,
    content: &str,
    size: f32,
    color: Color,
) {
    use std::f32::consts::{PI, TAU};
    let units: Vec<(&str, f32)> = arctext::clusters(content)
        .map(|c| (c, advance(c, size)))
        .collect();
    let mut x = -units.iter().map(|u| u.1).sum::<f32>() / 2.0;
    let dir = if bend.flip { -1.0 } else { 1.0 };
    for (c, w) in units {
        let angle = bend.turn * TAU + dir * (x + w / 2.0) / r;
        x += w;
        let at = disk.at(angle / TAU, r / disk.radius);
        frame.with_save(|f| {
            f.translate(Vector::new(at.x, at.y));
            f.rotate(if bend.flip { angle + PI } else { angle });
            f.fill_text(Text {
                position: Point::ORIGIN,
                ..label(c.to_string(), size, cosmic::font::default(), color)
            });
        });
    }
}

/// How far the default font moves on after the cluster `c` at `size`,
/// measured once and remembered; one estimated glyph where the font
/// measures nothing.
fn advance(c: &str, size: f32) -> f32 {
    use cosmic::iced::advanced::graphics::text::Paragraph;
    use cosmic::iced::advanced::text::{self, Paragraph as _};
    use std::collections::HashMap;
    thread_local! {
        static SEEN: RefCell<HashMap<(String, u32), f32>> = RefCell::new(HashMap::new());
    }
    SEEN.with_borrow_mut(|seen| {
        *seen
            .entry((c.to_string(), size.to_bits()))
            .or_insert_with(|| {
                let measured = Paragraph::with_text(text::Text {
                    content: c,
                    bounds: cosmic::iced::Size::INFINITE,
                    size: size.into(),
                    line_height: text::LineHeight::default(),
                    font: cosmic::font::default(),
                    align_x: Alignment::Left,
                    align_y: Vertical::Top,
                    shaping: Shaping::Advanced,
                    wrapping: text::Wrapping::None,
                    ellipsize: text::Ellipsize::None,
                })
                .min_width();
                if measured > 0.0 {
                    measured
                } else {
                    size * GLYPH
                }
            })
    })
}

/// Average glyph width as a share of the font size, for cutting labels
/// before they are drawn.
pub(crate) const GLYPH: f32 = 0.62;

/// About how wide `s` is at font `size`, in pixels.
pub(crate) fn text_width(s: &str, size: f32) -> f32 {
    arctext::clusters(s).count() as f32 * size * GLYPH
}

/// Fewest letters a cut label keeps before its ellipsis.
const MIN_KEPT: usize = 8;

/// Narrowest room a cut label at font `size` may have.
pub(crate) fn least_width(size: f32) -> f32 {
    (MIN_KEPT + 1) as f32 * size * GLYPH
}

/// `s`, cut with an ellipsis so that it is about `width` pixels wide at most.
pub fn fit(s: &str, width: f32, size: f32) -> Option<String> {
    let max = (width / (size * GLYPH)).floor() as usize;
    let n = arctext::clusters(s).count();
    if n <= max {
        return Some(s.to_string());
    }
    // A few letters and a dot say less than no label.
    (max > MIN_KEPT).then(|| {
        arctext::clusters(s)
            .take(max - 1)
            .chain(["…"])
            .collect::<String>()
    })
}

pub(crate) fn label(content: String, size: f32, font: cosmic::iced::Font, color: Color) -> Text {
    Text {
        content,
        color,
        size: size.into(),
        font,
        align_x: Alignment::Center,
        align_y: Vertical::Center,
        shaping: Shaping::Advanced,
        ..Text::default()
    }
}

impl canvas::Program<Message, Theme, Renderer> for Sunburst<'_> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) => {
                let id = self.id_at(bounds, cursor);
                (state.hovered.replace(id) != id)
                    .then(|| canvas::Action::publish(Message::Hover(id)))
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let msg = match self.hit(bounds, cursor)? {
                    Hit::Center => Message::Up,
                    Hit::Segment(i) => {
                        let s = &self.browse.segments[i];
                        match (s.id, s.extra) {
                            (Some(id), _) => Message::Press(id),
                            (None, None) => Message::Open(s.parent),
                            (None, Some(_)) => return None,
                        }
                    }
                };
                Some(canvas::Action::publish(msg).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back)) => {
                Some(canvas::Action::publish(Message::Up).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let disk = Disk::new(bounds);
        if self.zoom != Zoom::NONE {
            let started = std::time::Instant::now();
            let mut frame = Frame::new(renderer, bounds.size());
            self.draw_all(&mut frame, &disk, theme);
            if std::env::var_os("DEEPSPACE_TIMING").is_some() {
                let n = self.browse.segments.len();
                eprintln!(
                    "{} zoom frame: {n} segments in {:.2?}",
                    crate::app::clock(),
                    started.elapsed()
                );
            }
            return vec![frame.into_geometry()];
        }
        let base = self.cache.draw(renderer, bounds.size(), |frame| {
            self.draw_all(frame, &disk, theme);
        });
        let mut top = Frame::new(renderer, bounds.size());
        let c = theme.cosmic();
        let place = |id: NodeId| {
            self.browse
                .segment(id)
                .and_then(|s| Some((s, Zoom::NONE.place(s)?)))
        };
        for (_, at) in self.marked.iter().filter_map(|&id| place(id)) {
            let stroke = Stroke::default()
                .with_color(c.destructive_color().into())
                .with_width(OUTLINE_PX)
                .with_line_join(LineJoin::Round);
            top.stroke(&disk.segment(at), stroke);
        }
        if let Some((s, at)) = self.hovered.and_then(place) {
            let Rgb(r, g, b) = color::lighter(s.color);
            top.fill(&disk.segment(at), Color::from_rgb(r, g, b));
            self.draw_label(&mut top, &disk, s);
        }
        if let Some((_, at)) = self.browse.selected.as_ref().and_then(|d| place(d.id)) {
            let stroke = Stroke::default()
                .with_color(c.accent_color().into())
                .with_width(OUTLINE_PX)
                .with_line_join(LineJoin::Round);
            top.stroke(&disk.segment(at), stroke);
        }
        vec![base, top.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let opens = match self.hit(bounds, cursor) {
            Some(Hit::Center) => self.browse.crumbs.len() > 1,
            Some(Hit::Segment(_)) => true,
            None => false,
        };
        if opens {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

/// Whether pressing an item opens it or only selects it.
pub fn opens(kind: NodeKind) -> bool {
    kind == NodeKind::Dir
}

#[cfg(test)]
mod tests {
    use super::{fit, least_width};

    #[test]
    fn the_least_room_is_where_a_cut_name_keeps_enough_letters() {
        let long = "node_modules_cache";
        assert!(fit(long, least_width(10.0), 10.0).is_some());
        assert_eq!(fit(long, least_width(10.0) - 0.5, 10.0), None);
    }

    #[test]
    fn labels_are_cut_to_their_room() {
        assert_eq!(fit("target", 100.0, 10.0).as_deref(), Some("target"));
        assert_eq!(
            fit("node_modules_cache", 63.0, 10.0).as_deref(),
            Some("node_modu…"),
            "10 characters of 6.2 px"
        );
        assert_eq!(
            fit("node_modules", 40.0, 10.0),
            None,
            "6 characters say too little"
        );
    }
}
