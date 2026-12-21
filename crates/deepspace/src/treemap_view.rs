//! Draws the treemap and turns pointer events into messages.

use crate::app::Message;
use crate::browse::Browse;
use crate::color::{self, Rgb};
use crate::sunburst::{fit, label, text_width, DIVIDER_PX, LABEL_LINE, LABEL_PX, OUTLINE_PX};
use crate::treemap::{self, Rect, Tile};
use cosmic::iced::core::text::Alignment;
use cosmic::iced::widget::canvas::{self, Cache, Frame, Geometry, LineJoin, Path, Stroke, Text};
use cosmic::iced::{mouse, Color, Point, Rectangle, Size};
use cosmic::{Renderer, Theme};
use scanner::NodeId;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Space between a tile's edge and its text.
const TEXT_PAD: f32 = 5.0;
/// Space kept free around the whole treemap.
const MARGIN: f32 = 10.0;

pub struct Treemap<'a> {
    pub browse: &'a Browse,
    pub cache: &'a Cache,
    /// Item under the pointer, here or in the list.
    pub hovered: Option<NodeId>,
    pub marked: &'a [NodeId],
}

/// Chart version, canvas size, and the tiles laid out for them.
type Layout = (u64, Size, Rc<Vec<Tile>>);

#[derive(Default)]
pub struct State {
    hovered: Cell<Option<NodeId>>,
    /// The layout for one chart version and size.
    tiles: RefCell<Option<Layout>>,
}

impl Treemap<'_> {
    fn tiles(&self, state: &State, size: Size) -> Rc<Vec<Tile>> {
        let mut slot = state.tiles.borrow_mut();
        if let Some((version, at, tiles)) = &*slot {
            if *version == self.browse.version && *at == size {
                return tiles.clone();
            }
        }
        let tiles = Rc::new(treemap::layout(
            &self.browse.segments,
            (size.width - 2.0 * MARGIN).max(1.0),
            (size.height - 2.0 * MARGIN).max(1.0),
        ));
        *slot = Some((self.browse.version, size, tiles.clone()));
        tiles
    }

    /// The segment under the pointer.
    fn hit(&self, state: &State, bounds: Rectangle, cursor: mouse::Cursor) -> Option<usize> {
        let p = cursor.position_in(bounds)?;
        let tiles = self.tiles(state, bounds.size());
        treemap::hit(&tiles, p.x - MARGIN, p.y - MARGIN)
    }

    fn id_at(&self, state: &State, bounds: Rectangle, cursor: mouse::Cursor) -> Option<NodeId> {
        self.browse.segments[self.hit(state, bounds, cursor)?].id
    }

    fn tile_of<'t>(&self, tiles: &'t [Tile], id: NodeId) -> Option<&'t Tile> {
        tiles
            .iter()
            .find(|t| self.browse.segments[t.segment].id == Some(id))
    }

    fn draw_all(&self, frame: &mut Frame, tiles: &[Tile], theme: &Theme) {
        let gap = Stroke::default()
            .with_color(theme.cosmic().bg_color().into())
            .with_width(DIVIDER_PX)
            .with_line_join(LineJoin::Miter);
        for t in tiles {
            let path = outline(t.rect);
            frame.fill(&path, Color::from(self.browse.segments[t.segment].color));
            frame.stroke(&path, gap);
        }
        for t in tiles {
            self.draw_label(frame, t, self.browse.segments[t.segment].color);
        }
    }

    /// A folder's name goes in its strip with its size at the right end; any
    /// other tile gets its name in the top left corner and the size below
    /// when there is room. A name that does not fit is left out.
    fn draw_label(&self, frame: &mut Frame, t: &Tile, fill: Rgb) {
        let s = &self.browse.segments[t.segment];
        let extra = s
            .extra
            .map(|(e, bytes)| (e.name().to_string(), scanner::format_size(bytes)));
        let Some((name, size)) =
            s.id.and_then(|id| self.browse.labels.get(&id))
                .or(extra.as_ref())
        else {
            return;
        };
        let r = t.rect;
        let room = r.w - 2.0 * TEXT_PAD;
        let Some(name) = fit(name, room, LABEL_PX) else {
            return;
        };
        let color = color::text_on(fill);
        let left = |content: String, size: f32, color: Color, y: f32| Text {
            position: Point::new(MARGIN + r.x + TEXT_PAD, MARGIN + y),
            max_width: room,
            align_x: Alignment::Left,
            ..label(content, size, cosmic::font::default(), color)
        };
        if t.header > 0.0 {
            let y = r.y + t.header / 2.0;
            let used = text_width(&name, LABEL_PX);
            let size_w = text_width(size, LABEL_PX - 1.0);
            if used + size_w + 2.0 * TEXT_PAD <= room {
                frame.fill_text(Text {
                    position: Point::new(MARGIN + r.x + r.w - TEXT_PAD, MARGIN + y),
                    align_x: Alignment::Right,
                    ..left(size.clone(), LABEL_PX - 1.0, Color { a: 0.8, ..color }, y)
                });
            }
            frame.fill_text(left(name, LABEL_PX, color, y));
            return;
        }
        let two = r.h >= 2.0 * LABEL_LINE + TEXT_PAD;
        let top = r.y + TEXT_PAD + LABEL_LINE / 2.0;
        if r.h < LABEL_LINE + 2.0 {
            return;
        }
        frame.fill_text(left(name, LABEL_PX, color, top));
        if two {
            if let Some(size) = fit(size, room, LABEL_PX - 1.0).filter(|f| !f.ends_with('…')) {
                let dim = Color { a: 0.8, ..color };
                frame.fill_text(left(size, LABEL_PX - 1.0, dim, top + LABEL_LINE));
            }
        }
    }
}

fn outline(r: Rect) -> Path {
    Path::rectangle(Point::new(MARGIN + r.x, MARGIN + r.y), Size::new(r.w, r.h))
}

/// The part of a tile that stands for the item itself: a folder's strip, a
/// file's whole tile.
fn face(t: &Tile) -> Rect {
    if t.header > 0.0 {
        Rect {
            h: t.header,
            ..t.rect
        }
    } else {
        t.rect
    }
}

impl canvas::Program<Message, Theme, Renderer> for Treemap<'_> {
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
                let id = self.id_at(state, bounds, cursor);
                (state.hovered.replace(id) != id)
                    .then(|| canvas::Action::publish(Message::Hover(id)))
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let s = &self.browse.segments[self.hit(state, bounds, cursor)?];
                let msg = match (s.id, s.extra) {
                    (Some(id), _) => Message::Press(id),
                    (None, None) => Message::Open(s.parent),
                    (None, Some(_)) => return None,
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
        state: &State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let tiles = self.tiles(state, bounds.size());
        let base = self.cache.draw(renderer, bounds.size(), |frame| {
            self.draw_all(frame, &tiles, theme);
        });
        let mut top = Frame::new(renderer, bounds.size());
        let c = theme.cosmic();
        let stroke = |color: Color| {
            Stroke::default()
                .with_color(color)
                .with_width(OUTLINE_PX)
                .with_line_join(LineJoin::Miter)
        };
        for t in self
            .marked
            .iter()
            .filter_map(|&id| self.tile_of(&tiles, id))
        {
            top.stroke(&outline(t.rect), stroke(c.destructive_color().into()));
        }
        if let Some(t) = self.hovered.and_then(|id| self.tile_of(&tiles, id)) {
            let s = &self.browse.segments[t.segment];
            let Rgb(r, g, b) = color::lighter(s.color);
            let lit = Rgb(r, g, b);
            top.fill(&outline(face(t)), Color::from(lit));
            self.draw_label(
                &mut top,
                &Tile {
                    rect: face(t),
                    ..*t
                },
                lit,
            );
        }
        if let Some(t) = self
            .browse
            .selected
            .as_ref()
            .and_then(|d| self.tile_of(&tiles, d.id))
        {
            top.stroke(&outline(t.rect), stroke(c.accent_color().into()));
        }
        vec![base, top.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match self.hit(state, bounds, cursor) {
            Some(_) => mouse::Interaction::Pointer,
            None => mouse::Interaction::default(),
        }
    }
}
