//! The widgets, built from the app's state.

use crate::app::{App, Message, Page};
use crate::browse::{Details, Mode, Row};
use crate::chart;
use crate::chart::Zoom;
use crate::color::{self, Rgb};
use crate::lists::{self, FileRow};
use crate::prefs::ChartKind;
use crate::review::{Review, Stage};
use crate::scanbar::ScanBar;
use crate::sunburst::Sunburst;
use crate::treemap_view::Treemap;
use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::core::text::Wrapping;
use cosmic::iced::widget::{canvas, container::Style as BoxStyle};
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget::{self, button, column, container, icon, mouse_area, row, text, tooltip};
use cosmic::{theme, Element};
use scanner::Removal;
use scanner::{format_size, Disk, NodeKind, ROOT};
use std::path::{Path, PathBuf};

mod about;
mod dialog;
mod duplicates;
mod finder;
mod map;
mod start;

use about::menu;
pub(crate) use about::{drawer, info as about_info};
pub use dialog::review;
pub(crate) use dialog::DIALOG_MAIN;
use dialog::*;
use duplicates::*;
use finder::*;
pub(crate) use map::sidebar;
use map::*;
use start::*;

pub(crate) const PANEL_W: f32 = 340.0;
pub(crate) const SIDEBAR_W: f32 = 220.0;
/// Below this window width the page list starts closed.
pub(crate) const WITH_SIDEBAR: f32 = 980.0;
pub(crate) const PLACES_W: f32 = 420.0;
/// Below this page width the list goes under the chart, and the details
/// under a list.
pub(crate) const SIDE_BY_SIDE: f32 = 760.0;
/// Below this page height a narrow Overview leaves out its chart.
pub(crate) const CHART_AND_LIST: f32 = 420.0;
/// Below this page width the cleanup groups become a menu.
pub(crate) const GROUPS_BESIDE: f32 = 720.0;

/// Whether a page of this size has room for its chart above its list.
pub(crate) fn room_for_chart(size: cosmic::iced::Size) -> bool {
    size.width >= 500.0 && size.height >= 580.0
}

pub(crate) fn one_line<'a>(t: widget::Text<'a, cosmic::Theme>) -> widget::Text<'a, cosmic::Theme> {
    t.wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

/// "1 item", "4,279,355 items".
pub(crate) fn items(n: u64) -> String {
    if n == 1 {
        "1 item".into()
    } else {
        format!("{} items", thousands(n))
    }
}

pub(crate) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---- header

pub(crate) fn header_start(app: &App) -> Vec<Element<'_, Message>> {
    if app.walk.is_none() {
        return Vec::new();
    }
    vec![tip(
        button::icon(icon::from_name("go-home-symbolic")).on_press(Message::ShowStart),
        "Choose another folder",
    )]
}

pub(crate) fn header_center(app: &App) -> Vec<Element<'_, Message>> {
    if app.walk.is_none() || app.scanning() {
        return Vec::new();
    }
    let input = widget::search_input("Find by name", app.query.as_str())
        .on_input(Message::Search)
        .width(Length::Fill);
    let input = if app.query.is_empty() {
        input
    } else {
        input.on_clear(Message::Search(String::new()))
    };
    vec![container(input).max_width(300.0).into()]
}

pub(crate) fn header_end(app: &App) -> Vec<Element<'_, Message>> {
    if app.walk.is_none() {
        return vec![menu(app)];
    }
    let action = if app.scanning() {
        tip(
            button::icon(icon::from_name("process-stop-symbolic")).on_press(Message::StopScan),
            "Stop the scan",
        )
    } else {
        tip(
            button::icon(icon::from_name("view-refresh-symbolic")).on_press(Message::Rescan),
            "Scan again",
        )
    };
    vec![action, menu(app)]
}

pub(crate) fn tip<'a>(
    content: impl Into<Element<'a, Message>>,
    label: &'a str,
) -> Element<'a, Message> {
    tooltip(content, text::caption(label), tooltip::Position::Bottom).into()
}

// ---- pages

pub(crate) fn page(app: &App) -> Element<'_, Message> {
    let body = if app.walk.is_some() {
        browse(app)
    } else {
        start(app)
    };
    let mut col = column::with_capacity(3).push(body);
    if let Some(note) = &app.note {
        col = col.push(note_bar(note));
    }
    if !app.marks.is_empty() {
        col = col.push(review_bar(app));
    }
    col.height(Length::Fill).into()
}

pub(crate) fn note_bar(note: &str) -> Element<'_, Message> {
    let sp = theme::spacing();
    container(
        row::with_capacity(2)
            .align_y(Alignment::Center)
            .spacing(sp.space_xs)
            .push(text::body(note).width(Length::Fill))
            .push(
                button::icon(icon::from_name("window-close-symbolic"))
                    .on_press(Message::Note(None)),
            ),
    )
    .padding([sp.space_xxs, sp.space_s])
    .class(theme::Container::Card)
    .into()
}

/// At most `max` characters, with the cut marked.
pub(crate) fn shortened(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.into();
    }
    s.chars().take(max - 1).chain(['…']).collect()
}

pub(crate) fn kind_icon(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Dir => "folder",
        NodeKind::File => "text-x-generic",
        NodeKind::Symlink => "emblem-symbolic-link",
    }
}

pub(crate) fn filled<'a>(color: Color, radius: f32) -> theme::Container<'a> {
    theme::Container::custom(move |_| BoxStyle {
        background: Some(Background::Color(color)),
        border: Border {
            radius: radius.into(),
            ..Border::default()
        },
        ..BoxStyle::default()
    })
}

/// A round mark for folders, a square one for files.
pub(crate) fn swatch<'a>(c: Rgb, round: bool) -> Element<'a, Message> {
    container(widget::space::horizontal().width(10))
        .width(10)
        .height(10)
        .class(filled(c.into(), if round { 5.0 } else { 2.0 }))
        .into()
}

pub(crate) fn share_bar<'a>(share: f32, c: Rgb) -> Element<'a, Message> {
    let part = (share * 1000.0).round().clamp(1.0, 1000.0) as u16;
    let bar = |w: u16, color: Color| {
        container(widget::space::horizontal().width(Length::Fill))
            .width(Length::FillPortion(w))
            .height(3)
            .class(filled(color, 1.5))
    };
    let mut r = row::with_capacity(2).push(bar(part, c.into()));
    if part < 1000 {
        r = r.push(bar(
            1000 - part,
            Color {
                a: 0.15,
                ..color::SMALLER_ITEMS.into()
            },
        ));
    }
    r.width(Length::Fill).into()
}

/// The day of a time in seconds since 1970, as 2026-12-20.
pub(crate) fn date(secs: u64) -> Option<String> {
    local(secs, "%Y-%m-%d")
}

pub(crate) fn date_time(secs: u64) -> Option<String> {
    local(secs, "%Y-%m-%d %H:%M")
}

pub(crate) fn local(secs: u64, format: &str) -> Option<String> {
    let t = jiff::Timestamp::from_second(i64::try_from(secs).ok()?).ok()?;
    (secs > 0).then(|| {
        t.to_zoned(jiff::tz::TimeZone::system())
            .strftime(format)
            .to_string()
    })
}

/// A folder under the snapshot cutoff is stored as 0.
pub(crate) fn kept_size(size: u64) -> String {
    if size == 0 {
        format!("under {}", format_size(scanner::history::MIN_FOLDER_BYTES))
    } else {
        format_size(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_read_naturally() {
        assert_eq!(items(0), "0 items");
        assert_eq!(items(1), "1 item");
        assert_eq!(items(999), "999 items");
        assert_eq!(items(4_279_355), "4,279,355 items");
    }

    #[test]
    fn long_names_are_cut_by_characters() {
        assert_eq!(shortened("short", 5), "short");
        assert_eq!(shortened("längere", 5), "läng…");
    }
}
