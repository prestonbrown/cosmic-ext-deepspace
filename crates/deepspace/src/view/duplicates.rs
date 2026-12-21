use super::*;
use crate::dupes::{self, Phase};

// ---- duplicates page

static MIN_SIZE_NAMES: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| dupes::MIN_SIZES.iter().map(|&(_, n)| n).collect());

pub(crate) fn duplicates(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let body: Element<'_, Message> = if app.scanning() {
        container(text::body("Available when the scan is done"))
            .center(Length::Fill)
            .into()
    } else {
        let mut col = column::with_capacity(4)
            .spacing(sp.space_s)
            .push(
                column::with_capacity(2)
                    .push(text::title4("Duplicate files"))
                    .push(text::caption(
                        "Files with identical content. In the groups listed, the oldest copy is kept and the others are picked.",
                    )),
            )
            .push(controls(app));
        if app.dupes.is_done() {
            col = col.push(results(app));
        }
        col.into()
    };
    row::with_capacity(2)
        .spacing(sp.space_xs)
        .push(
            container(body)
                .padding(sp.space_s)
                .width(Length::Fill)
                .height(Length::Fill)
                .class(theme::Container::Card),
        )
        .push(side_details(app))
        .into()
}

fn controls(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let d = &app.dupes;
    match &d.phase {
        Phase::Listing | Phase::Preparing => {
            row::with_capacity(2)
                .spacing(sp.space_s)
                .align_y(Alignment::Center)
                .push(text::body(if matches!(d.phase, Phase::Listing) {
                    "Listing files…"
                } else {
                    "Checking the copies…"
                }))
                .push(button::standard("Stop").on_press_maybe(
                    matches!(d.phase, Phase::Listing).then_some(Message::DupesStop),
                ))
                .into()
        }
        Phase::Running(_) => {
            let p = d.progress;
            row::with_capacity(3)
                .spacing(sp.space_s)
                .align_y(Alignment::Center)
                .push(widget::progress_bar::determinate_linear(d.shown).width(Length::Fill))
                .push(text::body(format!(
                    "{} of {}",
                    format_size(p.read),
                    format_size(p.total)
                )))
                .push(button::standard("Stop").on_press(Message::DupesStop))
                .into()
        }
        _ => {
            let size = dupes::MIN_SIZES.iter().position(|&(n, _)| n == d.min_size);
            let mut r = row::with_capacity(5)
                .spacing(sp.space_xs)
                .align_y(Alignment::Center)
                .push(text::body("Files of at least"))
                .push(widget::dropdown(MIN_SIZE_NAMES.as_slice(), size, |i| {
                    Message::DupesMin(dupes::MIN_SIZES[i].0)
                }));
            let label = if matches!(d.phase, Phase::Done) {
                "Search again"
            } else {
                "Find duplicates"
            };
            r = r.push(widget::space::horizontal().width(sp.space_s));
            r = r.push(button::suggested(label).on_press(Message::DupesFind));
            if matches!(d.phase, Phase::Stopped) {
                r = r.push(text::caption("Stopped"));
            }
            r.into()
        }
    }
}

fn results(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let d = &app.dupes;
    if d.live.is_empty() {
        return text::body("No duplicates").into();
    }
    let mut summary = format!(
        "{} in {} · {} could be freed",
        items(d.live_copies),
        groups(d.live.len() as u64),
        format_size(d.wasted),
    );
    if d.skipped > 0 {
        summary.push_str(&format!(" · {} skipped (changed or unreadable)", d.skipped));
    }
    let mut list = column::with_capacity(d.live.len().min(dupes::SHOWN_GROUPS) * 2 + 1);
    for l in d.live.iter().take(dupes::SHOWN_GROUPS) {
        let g = &d.groups[l.group];
        let wasted = g.size * (l.copies.len() as u64 - 1);
        let mut head = row::with_capacity(2)
            .spacing(sp.space_s)
            .push(text::heading(format!(
                "{} × {} · {} wasted",
                format_size(g.size),
                l.copies.len(),
                format_size(wasted)
            )));
        if g.tie {
            head = head.push(text::caption("Same date: pick the copy to keep"));
        }
        list = list.push(container(head.align_y(Alignment::Center)).padding([
            sp.space_s,
            sp.space_xs,
            sp.space_xxs,
            sp.space_xs,
        ]));
        for (i, (&c, view)) in l.copies.iter().zip(&l.views).enumerate() {
            list = list.push(copy_row(app, &g.copies[c], *view, i == 0 && !g.tie));
        }
    }
    if d.live.len() > dupes::SHOWN_GROUPS {
        list = list.push(
            container(text::caption(format!(
                "{} more, smaller groups are not listed. None of their copies are picked.",
                groups((d.live.len() - dupes::SHOWN_GROUPS) as u64)
            )))
            .padding(sp.space_s),
        );
    }
    column::with_capacity(2)
        .spacing(sp.space_xxs)
        .push(text::caption(summary))
        .push(widget::scrollable(list).height(Length::Fill))
        .into()
}

fn copy_row<'a>(
    app: &'a App,
    r: &'a FileRow,
    view: dupes::CopyView,
    oldest: bool,
) -> Element<'a, Message> {
    let sp = theme::spacing();
    let (marked, blocked) = (view.marked, view.blocked);
    let selected = app.browse.selected.as_ref().is_some_and(|d| d.id == r.id);
    let id = r.id;
    let boxed = widget::checkbox(marked).on_toggle_maybe((!blocked).then_some(move |on| {
        if on {
            Message::Mark(id)
        } else {
            Message::Unmark(id)
        }
    }));
    let when = date(r.mtime).unwrap_or_default();
    let when = if oldest {
        format!("{when} · oldest")
    } else {
        when
    };
    let line = row::with_capacity(3)
        .spacing(sp.space_s)
        .align_y(Alignment::Center)
        .push(boxed)
        .push(
            column::with_capacity(2)
                .push(one_line(text::body(r.name.as_str())))
                .push(one_line(text::caption(r.folder.as_str())))
                .width(Length::Fill),
        )
        .push(text::body(when));
    let cell = button::custom(line)
        .padding([sp.space_xxs, sp.space_xs])
        .width(Length::Fill)
        .class(theme::Button::ListItem([8.0; 4]))
        .selected(selected)
        .on_press(Message::Select(r.id));
    if blocked {
        tip(
            cell,
            "The last copy stays. Untick another copy first to pick this one.",
        )
    } else {
        cell.into()
    }
}

/// "1 group", "3 groups".
fn groups(n: u64) -> String {
    if n == 1 {
        "1 group".into()
    } else {
        format!("{} groups", thousands(n))
    }
}
