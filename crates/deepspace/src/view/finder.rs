use super::*;
use crate::lists::{Filter, FilterEdit, ListFilter, CHANGED, MIN_SIZES};
use crate::pagechart;
use std::sync::LazyLock;

// ---- finder pages

pub(crate) fn finder(app: &App, page: Page, size: cosmic::iced::Size) -> Element<'_, Message> {
    let sp = theme::spacing();
    if page == Page::Duplicates {
        return duplicates(app, size);
    }
    let Some(lists) = &app.lists else {
        let wait = if app.scanning() {
            "Available when the scan is done"
        } else {
            "Looking…"
        };
        return container(text::body(wait)).center(Length::Fill).into();
    };
    let (title, about, rows): (String, &str, &[FileRow]) = match page {
        Page::Largest => (
            "Largest files".into(),
            "The biggest single files in this scan.",
            &lists.largest,
        ),
        Page::Old => (
            "Old files".into(),
            "Files over 10 MiB that haven't changed in a year.",
            &lists.old,
        ),
        Page::Search => (
            format!("Names with “{}”", app.query),
            "Largest first.",
            &app.found,
        ),
        Page::Cleanup => return cleanup(app, lists, size),
        Page::Grew => return grew(app, size),
        Page::Map | Page::Duplicates => unreachable!("not a list page"),
    };
    let list_filter = app.filters.get(page);
    let chart = match page {
        Page::Largest => Some(pagechart::types(lists, list_filter.chart_pick(page))),
        Page::Old => Some(pagechart::ages(lists, list_filter.chart_pick(page))),
        _ => None,
    };
    let mut body = column::with_capacity(5)
        .spacing(sp.space_xxs)
        .push(text::title4(title))
        .push(text::caption(about));
    if let Some(chart) = chart.filter(|_| room_for_chart(size)) {
        body = body.push(pagechart::widget(chart));
    }
    body = body.push(filter_bar(page, list_filter));
    let list = container(body.push(file_list(app, rows, false)))
        .padding(sp.space_s)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(theme::Container::Card);
    with_details(app, list.into(), size)
}

/// A page's list with the selected item's details beside it, or under it when
/// there is no room beside.
pub(crate) fn with_details<'a>(
    app: &'a App,
    list: Element<'a, Message>,
    size: cosmic::iced::Size,
) -> Element<'a, Message> {
    let sp = theme::spacing();
    if size.width >= SIDE_BY_SIDE {
        return row::with_capacity(2)
            .spacing(sp.space_xs)
            .push(list)
            .push(side_details(app))
            .into();
    }
    let mut col = column::with_capacity(2).spacing(sp.space_xs).push(list);
    if let Some(d) = &app.browse.selected {
        col = col.push(
            container(compact_details(app, d))
                .padding(sp.space_xs)
                .width(Length::Fill)
                .class(theme::Container::Card),
        );
    }
    col.into()
}

pub(crate) fn side_details(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let inner: Element<'_, Message> = match &app.browse.selected {
        Some(d) => details(app, d),
        None => container(text::caption("Select an item to see more"))
            .center(Length::Fill)
            .into(),
    };
    container(inner)
        .padding(sp.space_xs)
        .width(Length::Fixed(PANEL_W))
        .height(Length::Fill)
        .class(theme::Container::Card)
        .into()
}

static TYPE_NAMES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    std::iter::once("All types")
        .chain(scanner::Category::ALL.iter().map(|c| c.label()))
        .collect()
});
static SIZE_NAMES: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| MIN_SIZES.iter().map(|&(_, n)| n).collect());
static OLD_SIZE_NAMES: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| lists::OLD_SIZES.iter().map(|&(_, n)| n).collect());
static CHANGED_NAMES: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| CHANGED.iter().map(|&(_, n)| n).collect());

/// The choices that narrow a list page, set from here and from its chart.
fn filter_bar<'a>(page: Page, f: ListFilter) -> Element<'a, Message> {
    let sp = theme::spacing();
    let edit = |e: FilterEdit| Message::EditFilter(e);
    let kind = f
        .category
        .and_then(|c| scanner::Category::ALL.iter().position(|&a| a == c))
        .map_or(0, |i| i + 1);
    let (sizes, size_names): (&'static [(u64, &'static str)], &'static [&'static str]) =
        if page == Page::Old {
            (lists::OLD_SIZES.as_slice(), OLD_SIZE_NAMES.as_slice())
        } else {
            (&MIN_SIZES, SIZE_NAMES.as_slice())
        };
    let size = sizes.iter().position(|&(n, _)| n == f.min_size);
    let mut bar = row::with_capacity(5)
        .spacing(sp.space_xs)
        .align_y(Alignment::Center)
        .push(widget::dropdown(
            TYPE_NAMES.as_slice(),
            Some(kind),
            move |i| {
                edit(FilterEdit::Type(
                    i.checked_sub(1).map(|i| scanner::Category::ALL[i]),
                ))
            },
        ))
        .push(widget::dropdown(size_names, size, move |i| {
            edit(FilterEdit::MinSize(sizes[i].0))
        }));
    if page != Page::Old {
        let changed = CHANGED.iter().position(|&(a, _)| a == f.age);
        bar = bar.push(widget::dropdown(
            CHANGED_NAMES.as_slice(),
            changed,
            move |i| edit(FilterEdit::Changed(CHANGED[i].0)),
        ));
    }
    let clear =
        button::standard("Clear").on_press_maybe((!f.is_any()).then_some(edit(FilterEdit::Clear)));
    bar.push(clear).wrap().into()
}

/// What a chart bar has narrowed the list to, and how to undo it.
fn chip<'a>(filter: Filter, note: String) -> Element<'a, Message> {
    let sp = theme::spacing();
    row::with_capacity(3)
        .spacing(sp.space_xs)
        .align_y(Alignment::Center)
        .push(
            column::with_capacity(2)
                .push(text::heading(filter.label()))
                .push(text::caption(note))
                .width(Length::Fill),
        )
        .push(button::standard("Show all").on_press(Message::ClearFilter))
        .into()
}

/// Rows with a tick box each. `reasons` shows why a cleanup item is offered.
pub(crate) fn file_list<'a>(
    app: &'a App,
    rows: &'a [FileRow],
    reasons: bool,
) -> Element<'a, Message> {
    file_list_of(app, rows.iter().collect(), reasons)
}

pub(crate) fn file_list_of<'a>(
    app: &'a App,
    rows: Vec<&'a FileRow>,
    reasons: bool,
) -> Element<'a, Message> {
    let sp = theme::spacing();
    if rows.is_empty() {
        return container(text::body("Nothing found"))
            .center(Length::Fill)
            .into();
    }
    let mut col = column::with_capacity(rows.len());
    for r in rows {
        let marked = app.marks.has(r.id);
        let selected = app.browse.selected.as_ref().is_some_and(|d| d.id == r.id);
        let sub = if reasons && !r.reason.is_empty() {
            format!("{} · {}", r.reason, r.folder)
        } else {
            r.folder.clone()
        };
        let mut info = format_size(r.size);
        if let Some(day) = date(r.mtime).filter(|_| app.page == Page::Old) {
            info = format!("{day}   {info}");
        }
        let id = r.id;
        let line = row::with_capacity(3)
            .spacing(sp.space_s)
            .align_y(Alignment::Center)
            .push(widget::checkbox(marked).on_toggle(move |on| {
                if on {
                    Message::Mark(id)
                } else {
                    Message::Unmark(id)
                }
            }))
            .push(
                column::with_capacity(2)
                    .push(one_line(text::body(r.name.as_str())))
                    .push(one_line(text::caption(sub)))
                    .width(Length::Fill),
            )
            .push(text::body(info));
        col = col.push(
            button::custom(line)
                .padding([sp.space_xxs, sp.space_xs])
                .width(Length::Fill)
                .class(theme::Button::ListItem([8.0; 4]))
                .selected(selected)
                .on_press(Message::Select(r.id)),
        );
    }
    widget::scrollable(col).height(Length::Fill).into()
}

pub(crate) fn cleanup<'a>(
    app: &'a App,
    lists: &'a lists::Lists,
    size: cosmic::iced::Size,
) -> Element<'a, Message> {
    let sp = theme::spacing();
    if lists.cleanup.is_empty() && lists.commands.is_empty() {
        return container(text::body("Nothing to clean up in this folder"))
            .center(Length::Fill)
            .into();
    }
    let only = match app.filter {
        Some(Filter::Kind(k)) if lists.cleanup.iter().any(|g| g.kind == k) => Some(k),
        _ => None,
    };
    // The entry after the last group shows the commands; a filter hides it.
    let commands_at = (only.is_none() && !lists.commands.is_empty()).then_some(lists.cleanup.len());
    let visible: Vec<usize> = (0..lists.cleanup.len())
        .filter(|&i| only.is_none_or(|k| lists.cleanup[i].kind == k))
        .chain(commands_at)
        .collect();
    let current = visible
        .iter()
        .copied()
        .find(|&i| i == app.group)
        .unwrap_or(visible[0]);
    let mut groups = column::with_capacity(visible.len()).spacing(sp.space_xxxs);
    for &i in &visible {
        let line = match lists.cleanup.get(i) {
            Some(g) => {
                let picked = g.rows.iter().filter(|r| app.marks.has(r.id)).count();
                row::with_capacity(2)
                    .spacing(sp.space_xs)
                    .align_y(Alignment::Center)
                    .push(
                        column::with_capacity(2)
                            .push(text::body(lists::title(g.kind)))
                            .push(text::caption(format!(
                                "{} · {picked} picked",
                                items(g.rows.len() as u64)
                            )))
                            .width(Length::Fill),
                    )
                    .push(text::heading(format_size(g.size)))
            }
            None => row::with_capacity(1).align_y(Alignment::Center).push(
                column::with_capacity(2)
                    .push(text::body("Commands"))
                    .push(text::caption(format!(
                        "{} to run yourself",
                        items(lists.commands.len() as u64)
                    )))
                    .width(Length::Fill),
            ),
        };
        groups = groups.push(
            button::custom(line)
                .padding([sp.space_xs, sp.space_s])
                .width(Length::Fill)
                .class(theme::Button::ListItem([8.0; 4]))
                .selected(i == current)
                .on_press(Message::Group(i)),
        );
    }
    let right: Element<'a, Message> = match lists.cleanup.get(current) {
        Some(g) => group_pane(app, g, size.width < GROUPS_BESIDE),
        None => commands(&lists.commands),
    };
    let intro = text::caption("Nothing is picked for you. Tick what you want gone, then review.");
    let mut side = column::with_capacity(3).spacing(sp.space_s).push(intro);
    if let Some(k) = only {
        side = side.push(chip(Filter::Kind(k), "Showing one kind".into()));
    }
    let pane = container(right)
        .padding(sp.space_s)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(theme::Container::Card);
    let lists_row: Element<'a, Message> = if size.width < GROUPS_BESIDE {
        let names: Vec<String> = visible
            .iter()
            .map(|&i| match lists.cleanup.get(i) {
                Some(g) => format!("{} · {}", lists::title(g.kind), format_size(g.size)),
                None => "Commands".into(),
            })
            .collect();
        let at = visible.iter().position(|&i| i == current);
        let menu = widget::dropdown(names, at, move |n| Message::Group(visible[n]));
        let mut col = column::with_capacity(3).spacing(sp.space_xs).push(menu);
        if let Some(k) = only {
            col = col.push(chip(Filter::Kind(k), "Showing one kind".into()));
        }
        col.push(pane).into()
    } else {
        row::with_capacity(2)
            .spacing(sp.space_xs)
            .push(
                container(side.push(widget::scrollable(groups).height(Length::Fill)))
                    .padding(sp.space_s)
                    .width(Length::Fixed(300.0))
                    .height(Length::Fill)
                    .class(theme::Container::Card),
            )
            .push(pane)
            .into()
    };
    let mut page = column::with_capacity(2).spacing(sp.space_xs);
    if !lists.cleanup.is_empty() && room_for_chart(size) {
        page = page.push(
            container(pagechart::widget(pagechart::cleanup(
                lists,
                only.map(Filter::Kind),
            )))
            .padding(sp.space_s)
            .width(Length::Fill)
            .class(theme::Container::Card),
        );
    }
    page.push(lists_row).into()
}

/// The head and the tick list of one group of removable items.
fn group_pane<'a>(app: &'a App, g: &'a lists::Group, narrow: bool) -> Element<'a, Message> {
    let sp = theme::spacing();
    let ids: Vec<_> = g.rows.iter().map(|r| r.id).collect();
    let about = column::with_capacity(2)
        .push(text::title4(lists::title(g.kind)))
        .push(text::caption(lists::about(g.kind)))
        .width(Length::Fill);
    let picks = row::with_capacity(2)
        .spacing(sp.space_xs)
        .push(button::standard("Pick all").on_press(Message::MarkAll(ids.clone())))
        .push(button::standard("Pick none").on_press(Message::UnmarkAll(ids)));
    let head: Element<'a, Message> = if narrow {
        column::with_capacity(2)
            .spacing(sp.space_xs)
            .push(about)
            .push(picks)
            .into()
    } else {
        row::with_capacity(2)
            .spacing(sp.space_xs)
            .align_y(Alignment::Center)
            .push(about)
            .push(picks)
            .into()
    };
    column::with_capacity(2)
        .spacing(sp.space_s)
        .push(head)
        .push(file_list(app, &g.rows, true))
        .into()
}

/// Commands the app only shows: the user runs them in a terminal.
fn commands(list: &[scanner::CleanupCommand]) -> Element<'_, Message> {
    let sp = theme::spacing();
    let mut col = column::with_capacity(list.len() + 1).spacing(sp.space_s);
    col = col.push(
        column::with_capacity(2)
            .push(text::title4("Commands"))
            .push(text::caption(
                "These are not run by this app. Copy one and run it in a terminal.",
            )),
    );
    for c in list {
        let mut head = column::with_capacity(2)
            .push(text::heading(c.title))
            .push(text::caption(c.about));
        if let Some(size) = c.size {
            head = head.push(text::caption(format!("Up to {}", format_size(size))));
        }
        let top = row::with_capacity(2)
            .spacing(sp.space_xs)
            .align_y(Alignment::Start)
            .push(head.width(Length::Fill))
            .push(button::standard("Copy").on_press(Message::CopyText(c.command.clone())));
        col = col.push(
            container(
                column::with_capacity(2)
                    .spacing(sp.space_xs)
                    .push(top)
                    .push(text::monotext(c.command.as_str())),
            )
            .padding(sp.space_s)
            .width(Length::Fill)
            .class(theme::Container::Card),
        );
    }
    widget::scrollable(col).height(Length::Fill).into()
}

pub(crate) fn grew(app: &App, size: cosmic::iced::Size) -> Element<'_, Message> {
    let sp = theme::spacing();
    let Some(g) = &app.grew else {
        let wait = if app.walk.as_ref().is_some_and(|w| w.progress().canceled) {
            "This scan was stopped, so it can't be compared"
        } else {
            "Comparing…"
        };
        return container(text::body(wait)).center(Length::Fill).into();
    };
    let about = match g.since.and_then(date_time) {
        Some(day) => format!("Folders that changed size since the scan on {day}. Sizes on disk."),
        None => "Nothing to compare yet. Scan this folder again later to see what changed.".into(),
    };
    let mut list = column::with_capacity(g.changes.len());
    let root = app.root_path().unwrap_or_default();
    let tree = app.walk.as_ref().map(|w| w.tree());
    for c in &g.changes {
        let path = &c.path;
        let shown_from = root.parent().unwrap_or(&root);
        let name = path
            .strip_prefix(shown_from)
            .unwrap_or(path)
            .display()
            .to_string();
        let delta = text::body(pagechart::signed_size(c.before, c.after));
        let line = row::with_capacity(3)
            .spacing(sp.space_s)
            .align_y(Alignment::Center)
            .push(
                column::with_capacity(2)
                    .push(one_line(text::body(name)))
                    .push(text::caption(format!(
                        "{} → {}",
                        kept_size(c.before),
                        kept_size(c.after)
                    )))
                    .width(Length::Fill),
            )
            .push(delta);
        let id = tree.as_ref().and_then(|t| t.find(path));
        list = list.push(
            button::custom(line)
                .padding([sp.space_xxs, sp.space_xs])
                .width(Length::Fill)
                .class(theme::Button::ListItem([8.0; 4]))
                .on_press_maybe(id.map(Message::Press)),
        );
    }
    let mut col = column::with_capacity(4)
        .spacing(sp.space_xxs)
        .push(text::title4("What grew"))
        .push(text::caption(about));
    if let Some(e) = &g.error {
        col = col.push(text::caption(e.as_str()));
    }
    if g.since.is_some() && g.changes.is_empty() {
        col = col.push(
            container(text::body("No folder of 10 MiB or more changed size")).center(Length::Fill),
        );
    } else if !g.changes.is_empty() {
        if room_for_chart(size) {
            col = col.push(pagechart::widget(pagechart::grew(g, &root)));
        }
        col = col.push(widget::scrollable(list).height(Length::Fill));
    }
    container(col)
        .padding(sp.space_s)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(theme::Container::Card)
        .into()
}
