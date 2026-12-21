//! The small chart at the top of each finder page: bars to read at a glance
//! and, where a bar stands for a subset of the list, to press.

use crate::app::Message;
use crate::color::{self, Rgb};
use crate::lists::{self, Filter, Grew, Lists, AGE_LABELS};
use crate::sunburst::{fit, text_width};
use cosmic::iced::alignment::Vertical;
use cosmic::iced::core::text::{Alignment, Shaping};
use cosmic::iced::widget::canvas::{self, Frame, Geometry, Path, Stroke, Text};
use cosmic::iced::{mouse, Color, Point, Rectangle, Size};
use cosmic::{Renderer, Theme};
use scanner::format_size;
use std::cell::Cell;
use std::path::Path as FsPath;

/// Height of a page chart.
pub const HEIGHT: f32 = 160.0;
/// Thickness of the stacked type bar.
const STACK_BAR_H: f32 = 26.0;
const READOUT_H: f32 = 22.0;
const TEXT_PX: f32 = 12.5;
/// Narrowest label column of a bar chart.
const MIN_LABEL_W: f32 = 90.0;
const VALUE_W: f32 = 84.0;
const MAX_ROWS: usize = 6;
const ROW_H: f32 = 24.0;
const LEGEND_ROW: f32 = 20.0;
const LEGEND_COLS: usize = 3;
/// Room the swatch takes before a legend name.
const LEGEND_SWATCH: f32 = 18.0;
/// Gap after a legend name and after its size.
const LEGEND_GAP: f32 = 8.0;
/// Swatch and gaps in a legend cell, around the name and the size.
const LEGEND_PAD: f32 = LEGEND_SWATCH + 2.0 * LEGEND_GAP;

#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub label: String,
    /// Short value shown on the chart.
    pub value: String,
    /// The exact figures, shown in the readout line while the pointer is on it.
    pub detail: String,
    pub color: Rgb,
    /// Signed; its size against the largest sets the length.
    pub amount: f64,
    pub filter: Option<Filter>,
    pub picked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// One bar per row, growing rightward.
    Rows,
    /// Rows growing from a middle line, right for positive, left for negative.
    Diverging,
    /// One column per bar, growing upward.
    Columns,
    /// One bar split in proportion, with a legend beneath.
    Stacked,
}

pub struct PageChart {
    pub bars: Vec<Bar>,
    pub style: Style,
    /// Shown in the readout line when the pointer is elsewhere.
    pub hint: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Anchor {
    at: Point,
    width: f32,
    align: Alignment,
}

/// One drawn piece of a bar and the area that answers to the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    bar: usize,
    hit: Rectangle,
    fill: Rectangle,
    label: Option<Anchor>,
    value: Option<Anchor>,
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rectangle {
    Rectangle::new(Point::new(x, y), Size::new(w.max(0.0), h.max(0.0)))
}

fn anchor(x: f32, y: f32, width: f32, align: Alignment) -> Option<Anchor> {
    Some(Anchor {
        at: Point::new(x, y),
        width,
        align,
    })
}

/// Where everything goes in a chart `size` big.
fn layout(style: Style, bars: &[Bar], size: Size) -> Vec<Place> {
    let top = READOUT_H;
    let body = (size.height - top).max(1.0);
    let peak = bars
        .iter()
        .map(|b| b.amount.abs())
        .fold(0.0_f64, f64::max)
        .max(f64::MIN_POSITIVE);
    let share = |b: &Bar| (b.amount.abs() / peak) as f32;
    let mut out = Vec::with_capacity(bars.len() * 2);
    match style {
        Style::Rows | Style::Diverging => {
            let n = bars.len().max(1) as f32;
            let row = (body / n).min(ROW_H);
            // The label column is as wide as the longest name, up to a third
            // of the chart, so names show whole wherever there is room.
            let longest = bars
                .iter()
                .map(|b| text_width(&b.label, TEXT_PX) + 14.0)
                .fold(0.0_f32, f32::max);
            let label_w = longest.clamp(MIN_LABEL_W, size.width / 3.0);
            let (zero, reach) = if style == Style::Rows {
                (label_w, size.width - label_w - VALUE_W)
            } else {
                let half = (size.width - label_w) / 2.0;
                (label_w + half, half - VALUE_W)
            };
            for (i, b) in bars.iter().enumerate() {
                let y = top + row * i as f32;
                let len = (share(b) * reach.max(0.0)).max(2.0);
                let neg = style == Style::Diverging && b.amount < 0.0;
                let x = if neg { zero - len } else { zero };
                let mid = y + row / 2.0;
                let value = if neg {
                    anchor(x - 6.0, mid, VALUE_W - 6.0, Alignment::Right)
                } else {
                    anchor(x + len + 6.0, mid, VALUE_W - 6.0, Alignment::Left)
                };
                out.push(Place {
                    bar: i,
                    hit: rect(0.0, y, size.width, row),
                    fill: rect(x, y + row * 0.18, len, row * 0.64),
                    label: anchor(0.0, mid, label_w - 10.0, Alignment::Left),
                    value,
                });
            }
        }
        Style::Columns => {
            let n = bars.len().max(1) as f32;
            let slot = (size.width / n).min(150.0);
            let left = (size.width - slot * n) / 2.0;
            let (floor, ceiling) = (size.height - 22.0, top + 22.0);
            for (i, b) in bars.iter().enumerate() {
                let x = left + slot * i as f32;
                let tall = if b.amount == 0.0 {
                    0.0
                } else {
                    (share(b) * (floor - ceiling)).max(2.0)
                };
                let w = slot * 0.6;
                out.push(Place {
                    bar: i,
                    hit: rect(x, top, slot, body),
                    fill: rect(x + (slot - w) / 2.0, floor - tall, w, tall),
                    label: anchor(
                        x + slot / 2.0,
                        size.height - 10.0,
                        slot - 6.0,
                        Alignment::Center,
                    ),
                    value: anchor(
                        x + slot / 2.0,
                        floor - tall - 10.0,
                        slot - 6.0,
                        Alignment::Center,
                    ),
                });
            }
        }
        Style::Stacked => {
            let total: f64 = bars.iter().map(|b| b.amount.abs()).sum();
            let bar_h = STACK_BAR_H;
            let mut x = 0.0;
            for (i, b) in bars.iter().enumerate() {
                let w = if total > 0.0 {
                    (b.amount.abs() / total) as f32 * size.width
                } else {
                    0.0
                };
                out.push(Place {
                    bar: i,
                    hit: rect(x, top, w, bar_h),
                    fill: rect(x, top, w, bar_h),
                    label: None,
                    value: None,
                });
                x += w;
            }
            let cols = LEGEND_COLS;
            let cell_w = size.width / cols as f32;
            let legend_top = top + STACK_BAR_H + 10.0;
            // A cell shows the name and the size when both fit whole. When
            // they do not, the sizes go and the names keep the whole cell;
            // the readout line still gives the size of the one pointed at.
            let size_w = bars
                .iter()
                .map(|b| text_width(b.value.split(" · ").next().unwrap_or(""), TEXT_PX))
                .fold(0.0_f32, f32::max);
            let name_w = bars
                .iter()
                .map(|b| text_width(&b.label, TEXT_PX))
                .fold(0.0_f32, f32::max);
            let with_sizes = name_w + size_w + LEGEND_PAD <= cell_w;
            let label_w = if with_sizes {
                name_w
            } else {
                cell_w - LEGEND_SWATCH - LEGEND_GAP
            };
            for (i, _) in bars.iter().enumerate() {
                let (r, c) = (i / cols, i % cols);
                let (cx, cy) = (c as f32 * cell_w, legend_top + r as f32 * LEGEND_ROW);
                let value = if with_sizes {
                    anchor(
                        cx + LEGEND_SWATCH + label_w + LEGEND_GAP,
                        cy + LEGEND_ROW / 2.0,
                        cell_w - LEGEND_PAD - label_w,
                        Alignment::Left,
                    )
                } else {
                    None
                };
                out.push(Place {
                    bar: i,
                    hit: rect(cx, cy, cell_w, LEGEND_ROW),
                    fill: rect(cx + 2.0, cy + 5.0, 10.0, 10.0),
                    label: anchor(
                        cx + LEGEND_SWATCH,
                        cy + LEGEND_ROW / 2.0,
                        label_w,
                        Alignment::Left,
                    ),
                    value,
                });
            }
        }
    }
    out
}

fn fit_label(content: &str, at: Option<Anchor>) -> Option<String> {
    fit(content, at?.width, TEXT_PX)
}

/// A value such as `1.2 GiB · 12%` that does not fit whole is cut at its
/// first ` · ` before it is cut anywhere else.
fn fit_value(content: &str, at: Option<Anchor>) -> Option<String> {
    let width = at?.width;
    let whole = fit(content, width, TEXT_PX).filter(|s| s == content);
    let lead = content.split_once(" · ").map(|(lead, _)| lead);
    whole
        .or_else(|| lead.and_then(|l| fit(l, width, TEXT_PX).filter(|s| s == l)))
        .or_else(|| fit(content, width, TEXT_PX))
}

fn contains(r: Rectangle, p: Point) -> bool {
    p.x >= r.x && p.x < r.x + r.width && p.y >= r.y && p.y < r.y + r.height
}

fn bar_at(places: &[Place], p: Point) -> Option<usize> {
    places
        .iter()
        .find(|pl| contains(pl.hit, p))
        .map(|pl| pl.bar)
}

#[derive(Default)]
pub struct State {
    hovered: Cell<Option<usize>>,
}

impl PageChart {
    /// Row charts are only as tall as their rows.
    fn height(&self) -> f32 {
        match self.style {
            Style::Stacked => {
                let rows = self.bars.len().div_ceil(LEGEND_COLS).max(1);
                READOUT_H + STACK_BAR_H + 10.0 + rows as f32 * LEGEND_ROW + 6.0
            }
            Style::Columns => HEIGHT,
            Style::Rows | Style::Diverging => {
                READOUT_H + self.bars.len().max(1) as f32 * ROW_H + 8.0
            }
        }
    }

    fn places(&self, size: Size) -> Vec<Place> {
        layout(self.style, &self.bars, size)
    }
}

fn text(content: String, at: Point, color: Color, bold: bool, align: Alignment) -> Text {
    Text {
        content,
        position: at,
        color,
        size: TEXT_PX.into(),
        font: if bold {
            cosmic::font::semibold()
        } else {
            cosmic::font::default()
        },
        align_x: align,
        align_y: Vertical::Center,
        shaping: Shaping::Advanced,
        ..Text::default()
    }
}

impl canvas::Program<Message, Theme, Renderer> for PageChart {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let hit = || {
            let p = cursor.position_in(bounds)?;
            bar_at(&self.places(bounds.size()), p)
        };
        match event {
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) => {
                let now = hit();
                (state.hovered.replace(now) != now).then(canvas::Action::request_redraw)
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let filter = self.bars.get(hit()?)?.filter?;
                Some(canvas::Action::publish(Message::Filter(filter)).and_capture())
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
        let mut frame = Frame::new(renderer, bounds.size());
        let t = theme.cosmic();
        let ink: Color = t.on_bg_color().into();
        let dim = Color { a: 0.7, ..ink };
        let hovered = state.hovered.get().filter(|&i| i < self.bars.len());
        let readout = hovered.map_or(self.hint.clone(), |i| self.bars[i].detail.clone());
        frame.fill_text(text(
            readout,
            Point::new(0.0, READOUT_H / 2.0),
            if hovered.is_some() { ink } else { dim },
            hovered.is_some(),
            Alignment::Left,
        ));
        if self.style == Style::Diverging {
            let places = self.places(bounds.size());
            if let Some(p) = places.first() {
                let zero = if self.bars.first().is_some_and(|b| b.amount < 0.0) {
                    p.fill.x + p.fill.width
                } else {
                    p.fill.x
                };
                let line = Path::line(
                    Point::new(zero, READOUT_H),
                    Point::new(zero, bounds.height - 2.0),
                );
                frame.stroke(&line, Stroke::default().with_color(dim).with_width(1.0));
            }
        }
        for p in self.places(bounds.size()) {
            let bar = &self.bars[p.bar];
            let lit = hovered == Some(p.bar);
            let fill = if lit {
                color::lighter(bar.color)
            } else {
                bar.color
            };
            if p.fill.width > 0.0 && p.fill.height > 0.0 {
                let path = Path::rectangle(p.fill.position(), p.fill.size());
                frame.fill(&path, Color::from(fill));
                if bar.picked {
                    let stroke = Stroke::default()
                        .with_color(t.accent_color().into())
                        .with_width(2.0);
                    frame.stroke(&path, stroke);
                }
            }
            let shown = [
                (p.label, fit_label(&bar.label, p.label), true),
                (p.value, fit_value(&bar.value, p.value), false),
            ];
            for (a, shown, strong) in shown {
                if let (Some(a), Some(shown)) = (a, shown) {
                    let color = if strong { ink } else { dim };
                    frame.fill_text(text(shown, a.at, color, lit, a.align));
                }
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let pressable = cursor
            .position_in(bounds)
            .and_then(|p| bar_at(&self.places(bounds.size()), p))
            .and_then(|i| self.bars.get(i))
            .is_some_and(|b| b.filter.is_some());
        if pressable {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

pub fn widget(chart: PageChart) -> cosmic::Element<'static, Message> {
    let height = chart.height();
    cosmic::iced::widget::canvas(chart)
        .width(cosmic::iced::Length::Fill)
        .height(cosmic::iced::Length::Fixed(height))
        .into()
}

fn picked(filter: Option<Filter>, f: Filter) -> bool {
    filter == Some(f)
}

/// One bar per cleanup kind found, with its size.
pub fn cleanup(lists: &Lists, filter: Option<Filter>) -> PageChart {
    let bars = lists
        .cleanup
        .iter()
        .map(|g| {
            let f = Filter::Kind(g.kind);
            Bar {
                label: lists::title(g.kind).into(),
                value: format_size(g.size),
                detail: format!(
                    "{} · {} · {}",
                    lists::title(g.kind),
                    format_size(g.size),
                    count(g.rows.len() as u64, "item")
                ),
                color: color::cleanup_kind(g.kind),
                amount: g.size as f64,
                filter: Some(f),
                picked: picked(filter, f),
            }
        })
        .collect();
    PageChart {
        bars,
        style: Style::Rows,
        hint: "Press a bar to show only that kind".into(),
    }
}

/// The whole scan by file type.
pub fn types(lists: &Lists, filter: Option<Filter>) -> PageChart {
    let total: u64 = lists.types.iter().map(|s| s.bytes).sum();
    let bars = lists
        .types
        .iter()
        .map(|s| {
            let f = Filter::Type(s.category);
            let pct = if total > 0 {
                s.bytes as f64 * 100.0 / total as f64
            } else {
                0.0
            };
            Bar {
                label: s.category.label().into(),
                value: format!("{} · {pct:.0}%", format_size(s.bytes)),
                detail: format!(
                    "{} · {} · {pct:.1}% · {}",
                    s.category.label(),
                    format_size(s.bytes),
                    count(s.files, "file")
                ),
                color: color::category(s.category),
                amount: s.bytes as f64,
                filter: Some(f),
                picked: picked(filter, f),
            }
        })
        .collect();
    PageChart {
        bars,
        style: Style::Stacked,
        hint: "Everything in this scan, by type. Press one to filter the list.".into(),
    }
}

/// Old files by how long they have sat untouched.
pub fn ages(lists: &Lists, filter: Option<Filter>) -> PageChart {
    let n = lists.ages.len();
    let bars = lists
        .ages
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let f = Filter::Age(i);
            Bar {
                label: AGE_LABELS[i].into(),
                value: format_size(a.bytes),
                detail: format!(
                    "Untouched {} · {} · {}",
                    AGE_LABELS[i],
                    format_size(a.bytes),
                    count(a.files, "file")
                ),
                color: color::age_band(i, n),
                amount: a.bytes as f64,
                filter: Some(f),
                picked: picked(filter, f),
            }
        })
        .collect();
    PageChart {
        bars,
        style: Style::Columns,
        hint: "Files over 10 MiB by time since they changed. Press a column to filter.".into(),
    }
}

/// "+1.2 GB" or "−300 MB": the change from `before` to `after`.
pub fn signed_size(before: u64, after: u64) -> String {
    format!(
        "{}{}",
        if after >= before { "+" } else { "−" },
        format_size(after.abs_diff(before))
    )
}

/// The folders that changed most, growth one color and shrinkage another.
pub fn grew(grew: &Grew, root: &FsPath) -> PageChart {
    let shown_from = root.parent().unwrap_or(root);
    let bars = grew
        .changes
        .iter()
        .take(MAX_ROWS)
        .map(|c| {
            let up = c.after >= c.before;
            let name = c
                .path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let whole = c.path.strip_prefix(shown_from).unwrap_or(&c.path);
            Bar {
                label: name,
                value: signed_size(c.before, c.after),
                detail: format!(
                    "{} · {} → {} · {}",
                    whole.display(),
                    format_size(c.before),
                    format_size(c.after),
                    signed_size(c.before, c.after)
                ),
                color: if up { color::GREW } else { color::SHRANK },
                amount: if up { 1.0 } else { -1.0 } * c.after.abs_diff(c.before) as f64,
                filter: None,
                picked: false,
            }
        })
        .collect();
    PageChart {
        bars,
        style: Style::Diverging,
        hint: "The folders that changed most since the earlier scan".into(),
    }
}

fn count(n: u64, noun: &str) -> String {
    format!(
        "{} {noun}{}",
        crate::view::thousands(n),
        if n == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(amount: f64) -> Bar {
        Bar {
            label: "x".into(),
            value: "v".into(),
            detail: "d".into(),
            color: Rgb(0.5, 0.5, 0.5),
            amount,
            filter: None,
            picked: false,
        }
    }

    const SIZE: Size = Size::new(800.0, HEIGHT);

    #[test]
    fn stacked_segments_fill_the_width_in_proportion() {
        let bars = [bar(300.0), bar(100.0)];
        let places = layout(Style::Stacked, &bars, SIZE);
        let seg = |i: usize| places[i].fill;
        assert!((seg(0).width - 600.0).abs() < 0.01);
        assert!((seg(1).width - 200.0).abs() < 0.01);
        assert!((seg(1).x - 600.0).abs() < 0.01);
    }

    #[test]
    fn a_press_on_a_segment_or_its_legend_names_the_same_bar() {
        let bars = [bar(300.0), bar(100.0)];
        let places = layout(Style::Stacked, &bars, SIZE);
        let on_bar = Point::new(700.0, READOUT_H + 5.0);
        assert_eq!(bar_at(&places, on_bar), Some(1));
        let legend = places[3].hit;
        let center = Point::new(legend.x + 20.0, legend.y + 5.0);
        assert_eq!(bar_at(&places, center), Some(1));
        assert_eq!(bar_at(&places, Point::new(5.0, SIZE.height - 1.0)), None);
    }

    /// The type legend as the finder pages draw it: every category, with the
    /// widest size and share a value can have.
    fn type_legend() -> PageChart {
        let bars = scanner::Category::ALL
            .iter()
            .map(|c| Bar {
                label: c.label().into(),
                value: "999.9 GiB · 12%".into(),
                ..bar(1.0)
            })
            .collect();
        PageChart {
            bars,
            style: Style::Stacked,
            hint: String::new(),
        }
    }

    #[test]
    fn the_type_legend_is_readable_and_inside_its_chart_at_narrow_widths() {
        let chart = type_legend();
        for width in (380..=750).step_by(10) {
            let size = Size::new(width as f32, chart.height());
            for p in chart.places(size).iter().filter(|p| p.label.is_some()) {
                let bar = &chart.bars[p.bar];
                assert!(
                    p.hit.y + p.hit.height <= size.height + 0.01,
                    "row clipped at {width}"
                );
                let name = fit_label(&bar.label, p.label).unwrap_or_default();
                let kept = name.trim_end_matches('…').chars().count();
                assert!(
                    name == bar.label || kept >= 8,
                    "{:?} cut to {name:?} at {width}",
                    bar.label
                );
                let l = p.label.unwrap();
                assert!(
                    l.at.x + l.width <= p.hit.x + p.hit.width + 0.01,
                    "name leaves its cell at {width}"
                );
                let Some(v) = p.value else { continue };
                let value = fit_value(&bar.value, Some(v)).unwrap_or_default();
                assert!(
                    value == bar.value || value == "999.9 GiB",
                    "value {value:?} cut at {width}"
                );
                assert!(
                    l.at.x + l.width <= v.at.x,
                    "label and value overlap at {width}"
                );
                assert!(
                    v.at.x + v.width <= p.hit.x + p.hit.width + 0.01,
                    "value leaves its cell at {width}"
                );
            }
        }
    }

    #[test]
    fn a_very_narrow_legend_keeps_its_names() {
        let bars = vec![
            Bar {
                label: "Other".into(),
                value: "18.1 MiB · 99%".into(),
                ..bar(18.0)
            },
            Bar {
                label: "3D and print".into(),
                value: "4.0 KiB · 1%".into(),
                ..bar(4.0)
            },
        ];
        let chart = PageChart {
            bars,
            style: Style::Stacked,
            hint: String::new(),
        };
        let places = chart.places(Size::new(380.0, chart.height()));
        let legend: Vec<_> = places.iter().filter(|p| p.label.is_some()).collect();
        assert_eq!(
            fit_label("Other", legend[0].label).as_deref(),
            Some("Other"),
            "a short name stays whole"
        );
    }

    #[test]
    fn a_value_drops_its_share_before_it_is_cut() {
        let at = |w| {
            Some(Anchor {
                at: Point::ORIGIN,
                width: w,
                align: Alignment::Left,
            })
        };
        assert_eq!(
            fit_value("1.2 GiB · 12%", at(500.0)).as_deref(),
            Some("1.2 GiB · 12%")
        );
        assert_eq!(
            fit_value("1.2 GiB · 12%", at(70.0)).as_deref(),
            Some("1.2 GiB")
        );
    }

    #[test]
    fn diverging_bars_go_either_side_of_one_line() {
        let bars = [bar(100.0), bar(-50.0)];
        let places = layout(Style::Diverging, &bars, SIZE);
        let (up, down) = (places[0].fill, places[1].fill);
        assert!(
            (down.x + down.width - up.x).abs() < 0.01,
            "they meet at the line"
        );
        assert!(
            (up.width - 2.0 * down.width).abs() < 0.01,
            "length follows size"
        );
        assert!(
            places[1].value.unwrap().align == Alignment::Right,
            "shrinkage is labeled on its left"
        );
    }

    #[test]
    fn rows_scale_to_the_biggest_and_stay_inside_the_chart() {
        let bars = [bar(10.0), bar(40.0), bar(0.0)];
        let places = layout(Style::Rows, &bars, SIZE);
        assert!((places[0].fill.width * 4.0 - places[1].fill.width).abs() < 0.01);
        for p in &places {
            assert!(p.fill.x + p.fill.width + VALUE_W <= SIZE.width + 0.01);
            assert!(p.hit.y + p.hit.height <= SIZE.height + 0.01);
        }
    }

    #[test]
    fn columns_rise_from_one_floor() {
        let bars = [bar(10.0), bar(40.0), bar(0.0)];
        let places = layout(Style::Columns, &bars, SIZE);
        let floor = |i: usize| places[i].fill.y + places[i].fill.height;
        assert!((floor(0) - floor(1)).abs() < 0.01);
        assert!(places[1].fill.height > places[0].fill.height * 3.9);
        assert_eq!(places[2].fill.height, 0.0, "an empty band has no column");
    }

    #[test]
    fn the_signed_size_names_the_direction() {
        assert_eq!(
            signed_size(10, 20 * 1024),
            format!("+{}", format_size(20 * 1024 - 10))
        );
        assert!(signed_size(20 * 1024, 10).starts_with('−'));
    }
}
