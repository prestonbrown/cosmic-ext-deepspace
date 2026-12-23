use super::*;

// ---- browse page

pub(crate) fn browse(app: &App) -> Element<'_, Message> {
    widget::responsive(move |size| {
        let sp = theme::spacing();
        let main: Element<'_, Message> = match app.page {
            Page::Map => {
                let top = row::with_capacity(2)
                    .align_y(Alignment::Center)
                    .push(container(crumbs(app)).width(Length::Fill))
                    .push(chart_switch(app));
                if size.width >= SIDE_BY_SIDE {
                    let chart = column::with_capacity(2).push(top).push(chart(app));
                    row::with_capacity(2)
                        .spacing(sp.space_xs)
                        .push(chart.width(Length::Fill))
                        .push(panel(app, false).width(Length::Fixed(PANEL_W)))
                        .into()
                } else {
                    let list = panel(app, true)
                        .width(Length::Fill)
                        .height(Length::FillPortion(1));
                    let mut col = column::with_capacity(2).spacing(sp.space_xs);
                    // Too short for both: the list stays.
                    col = if size.height >= CHART_AND_LIST {
                        let chart = column::with_capacity(2).push(top).push(chart(app));
                        col.push(chart.height(Length::FillPortion(1)))
                    } else {
                        col.push(top)
                    };
                    col.push(list).into()
                }
            }
            page => finder(app, page, size),
        };
        // An open page list already keeps its own distance.
        let left = if app.nav_open() { 0 } else { sp.space_xs };
        container(main)
            .padding([0, sp.space_xs, sp.space_xs, left])
            .into()
    })
    .into()
}

// ---- sidebar

pub(crate) fn sidebar(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let sizes = app.lists.as_ref();
    let nav = |icon_name, label, page, size: Option<u64>| {
        let mut r = row::with_capacity(3)
            .spacing(sp.space_xs)
            .align_y(Alignment::Center)
            .push(icon::from_name(icon_name).size(16))
            .push(one_line(text::body(label)).width(Length::Fill));
        if let Some(size) = size {
            r = r.push(text::caption(format_size(size)));
        }
        button::custom(r)
            .padding([sp.space_xs, sp.space_xs])
            .width(Length::Fill)
            .class(theme::Button::ListItem([8.0; 4]))
            .selected(app.page == page)
            .on_press(Message::Page(page))
    };
    let cleanup = sizes
        .map(|l| l.cleanup.iter().map(|g| g.size).sum())
        .filter(|&s: &u64| s > 0);
    let dupe_waste = (app.dupes.is_done() && app.dupes.wasted > 0).then_some(app.dupes.wasted);
    let mut pages = column::with_capacity(6)
        .spacing(sp.space_xxxs)
        .push(nav("folder-symbolic", "Overview", Page::Map, None))
        .push(nav(
            "edit-clear-all-symbolic",
            "Cleanup",
            Page::Cleanup,
            cleanup,
        ))
        .push(nav(
            "view-sort-descending-symbolic",
            "Largest files",
            Page::Largest,
            None,
        ))
        .push(nav(
            "document-open-recent-symbolic",
            "Old files",
            Page::Old,
            None,
        ))
        .push(nav(
            "edit-copy-symbolic",
            "Duplicates",
            Page::Duplicates,
            dupe_waste,
        ))
        .push(nav("go-up-symbolic", "What grew", Page::Grew, None));
    if !app.query.is_empty() {
        pages = pages.push(nav(
            "system-search-symbolic",
            "Search results",
            Page::Search,
            None,
        ));
    }
    let disk = app.scan_disk.and_then(|i| app.disks.get(i));
    let mut col = column::with_capacity(2).push(widget::scrollable(pages).height(Length::Fill));
    if let Some(d) = disk {
        let used = d.total.saturating_sub(d.free);
        let share = used as f32 / d.total.max(1) as f32;
        col = col.push(
            container(
                column::with_capacity(3)
                    .spacing(sp.space_xxs)
                    .push(one_line(text::caption_heading(d.name.as_str())))
                    .push(share_bar(share, disk_color(share)))
                    .push(text::caption(format!(
                        "{} free of {}",
                        format_size(d.free),
                        format_size(d.total)
                    ))),
            )
            .padding(sp.space_xs)
            .class(theme::Container::Card),
        );
    }
    // Over the content of a condensed window the list takes its whole width.
    let width = if app.condensed() {
        Length::Fill
    } else {
        Length::Fixed(SIDEBAR_W)
    };
    container(col).width(width).height(Length::Fill).into()
}

pub(crate) fn crumbs(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let all = &app.browse.crumbs;
    // The last few folders matter most; the root stays reachable.
    const SHOWN: usize = 4;
    let skip = all.len().saturating_sub(SHOWN);
    let above = app.parent_to_scan();
    let up = button::icon(icon::from_name("go-up-symbolic")).on_press_maybe(if above.is_some() {
        Some(Message::ScanParent)
    } else {
        (all.len() > 1).then_some(Message::Up)
    });
    let hint = if above.is_some() {
        "Scan the folder above"
    } else {
        "Up one folder (Backspace)"
    };
    let mut r = row::with_capacity(2 * SHOWN + 3)
        .align_y(Alignment::Center)
        .push(tip(up, hint))
        .push(widget::space::horizontal().width(sp.space_xxs));
    if skip > 0 {
        r = r.push(button::text("…").on_press(Message::Open(ROOT)));
    }
    for (i, (id, name)) in all.iter().enumerate().skip(skip) {
        if i > 0 {
            r = r.push(icon::from_name("go-next-symbolic").size(12));
        }
        let name = shortened(name, 24);
        let b = button::text(name);
        r = r.push(if i + 1 < all.len() {
            b.on_press(Message::Open(*id))
        } else {
            b
        });
    }
    container(r).padding([sp.space_xxxs, 0]).into()
}

pub(crate) fn chart(app: &App) -> Element<'_, Message> {
    let empty = app.browse.segments.is_empty() && app.zoom_now() == Zoom::NONE;
    if empty && !app.scanning() {
        return container(text::body("This folder is empty"))
            .center(Length::Fill)
            .into();
    }
    match app.chart_kind {
        ChartKind::Sunburst => canvas(Sunburst {
            browse: &app.browse,
            cache: &app.cache,
            zoom: app.zoom_now(),
            hovered: app.hovered,
            marked: app.marks.ids(),
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
        ChartKind::Treemap => canvas(Treemap {
            browse: &app.browse,
            cache: &app.cache,
            hovered: app.hovered,
            marked: app.marks.ids(),
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
    }
}

/// Two buttons, one per way to draw the folder; the current one is lit.
pub(crate) fn chart_switch(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let one = |kind, icon_name, label| {
        tip(
            button::icon(icon::from_name(icon_name))
                .class(if app.chart_kind == kind {
                    theme::Button::Suggested
                } else {
                    theme::Button::Icon
                })
                .on_press(Message::SetChart(kind)),
            label,
        )
    };
    row::with_capacity(2)
        .spacing(sp.space_xxxs)
        .push(one(ChartKind::Sunburst, "media-optical-symbolic", "Rings"))
        .push(one(ChartKind::Treemap, "view-grid-symbolic", "Treemap"))
        .into()
}

/// What the scan could not see, at the top level only, with the way to see
/// it.
pub(crate) fn unseen(app: &App) -> Option<Element<'_, Message>> {
    let sp = theme::spacing();
    if app.browse.center != ROOT || app.scanning() {
        return None;
    }
    let unread = app.walk.as_ref().map_or(0, |w| w.tree().live_errors());
    let hidden = app
        .browse
        .extras
        .iter()
        .find(|e| e.0 == chart::Extra::Hidden)
        .map(|e| e.1);
    let says = match (hidden, unread, app.as_admin) {
        (Some(h), _, true) => format!(
            "{} in use is filesystem data, snapshots or files still held open.",
            format_size(h)
        ),
        (Some(h), _, false) => format!("{} in use that this scan can't see.", format_size(h)),
        (None, 0, _) => return None,
        (None, n, _) => format!(
            "{} couldn't be read.",
            items(n as u64).replace("item", "folder")
        ),
    };
    let mut line = row::with_capacity(3)
        .spacing(sp.space_xs)
        .align_y(Alignment::Center)
        .push(icon::from_name("dialog-information-symbolic").size(16))
        .push(text::caption(says).width(Length::Fill));
    if !app.as_admin {
        line = line.push(if app.admin_scan {
            button::standard("Scanning…")
        } else {
            button::standard("Scan as administrator").on_press(Message::ScanAsAdmin)
        });
    }
    let body: Element<'_, Message> = if app.admin_scan {
        column::with_capacity(2)
            .spacing(sp.space_xxs)
            .push(line)
            .push(scan_bar(&app.admin_bar))
            .into()
    } else {
        line.into()
    };
    Some(
        container(body)
            .padding([sp.space_xxs, sp.space_xs])
            .class(theme::Container::Card)
            .into(),
    )
}

/// The folder's details and its items. `compact` keeps the details to two
/// lines, so the list has room under a chart.
pub(crate) fn panel(
    app: &App,
    compact: bool,
) -> widget::Container<'_, Message, cosmic::Theme, cosmic::Renderer> {
    let sp = theme::spacing();
    let b = &app.browse;
    let mut col = column::with_capacity(4).spacing(sp.space_xs);
    if let Some(d) = b.selected.as_ref().or(b.folder.as_ref()) {
        col = col.push(if compact {
            compact_details(app, d)
        } else {
            details(app, d)
        });
    }
    let mut rows = column::with_capacity(b.rows.len() + 2);
    // A compact panel is short, so the note scrolls with the rows.
    if let Some(note) = unseen(app) {
        if compact {
            rows = rows.push(note);
        } else {
            col = col.push(note);
        }
    }
    for r in &b.rows {
        rows = rows.push(list_row(app, r));
    }
    if b.rest_count > 0 {
        rows = rows.push(
            container(
                row::with_capacity(2)
                    .push(
                        text::caption(
                            format!("{} more", items(b.rest_count as u64))
                                .replace(" items more", " smaller items"),
                        )
                        .width(Length::Fill),
                    )
                    .push(text::caption(format_size(b.rest_size))),
            )
            .padding([sp.space_xxs, sp.space_s]),
        );
    }
    col = col
        .push(widget::scrollable(rows).height(Length::Fill))
        .push(status(app));
    container(col)
        .padding(sp.space_xs)
        .height(Length::Fill)
        .class(theme::Container::Card)
}

/// The bar of a running scan, with the time left and what the estimate
/// rests on. Moving without a fill when the scan has no expected size.
pub(crate) fn scan_bar(bar: &ScanBar) -> Element<'_, Message> {
    let sp = theme::spacing();
    let line = match bar.fraction {
        Some(f) => widget::progress_bar::determinate_linear(f),
        None => widget::progress_bar::indeterminate_linear(),
    };
    let mut col = column::with_capacity(3)
        .spacing(sp.space_xxxs)
        .push(line.width(Length::Fill));
    if let Some(left) = bar.left_text() {
        col = col.push(text::caption(left));
    }
    if let Some(basis) = bar.basis_text() {
        col = col.push(text::caption(basis));
    }
    col.into()
}

pub(crate) fn status(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let mut r = row::with_capacity(3)
        .spacing(sp.space_xs)
        .align_y(Alignment::Center);
    let mut bar = None;
    if let Some(p) = app.progress {
        let secs = p.elapsed.as_secs_f32();
        r = r.push(
            text::caption(if p.done {
                format!("{} in {secs:.1} s", items(p.entries))
            } else {
                format!("Scanning… {}", items(p.entries))
            })
            .width(Length::Fill),
        );
        if !p.done {
            bar = Some(scan_bar(&app.bar));
        }
    }
    let (label, other, hint) = match app.browse.mode {
        Mode::OnDisk => (
            "Size on disk",
            Mode::Content,
            "Show the size of the contents instead",
        ),
        Mode::Content => (
            "Content size",
            Mode::OnDisk,
            "Show the space used on disk instead",
        ),
    };
    let r = r.push(tip(
        button::text(label).on_press(Message::Mode(other)),
        hint,
    ));
    match bar {
        Some(bar) => column::with_capacity(2)
            .spacing(sp.space_xxs)
            .push(bar)
            .push(r)
            .into(),
        None => r.into(),
    }
}

pub(crate) fn details<'a>(app: &'a App, d: &'a Details) -> Element<'a, Message> {
    let sp = theme::spacing();
    let mut facts = match d.kind {
        NodeKind::Dir => items(d.entries),
        NodeKind::File => "File".into(),
        NodeKind::Symlink => "Link".into(),
    };
    if let Some(date) = date(d.mtime) {
        facts.push_str(&format!(" · changed {date}"));
    }
    let shown = app.thumb.as_ref().filter(|t| t.0 == d.path);
    let mut col = column::with_capacity(6).spacing(sp.space_xxs);
    if let Some((_, handle)) = shown {
        col = col.push(
            mouse_area(
                cosmic::iced::widget::image(handle.clone())
                    .border_radius(8.0)
                    .content_fit(cosmic::iced::ContentFit::ScaleDown),
            )
            .interaction(cosmic::iced::mouse::Interaction::Pointer)
            .on_press(Message::Preview),
        );
    }
    let mut col = col
        .push(
            row::with_capacity(2)
                .spacing(sp.space_s)
                .align_y(Alignment::Center)
                .push_maybe(
                    shown
                        .is_none()
                        .then(|| icon::from_name(kind_icon(d.kind)).size(48)),
                )
                .push(
                    column::with_capacity(2)
                        .push(one_line(text::heading(d.name.as_str())))
                        .push(text::title3(format_size(d.size)))
                        .width(Length::Fill),
                ),
        )
        .push(one_line(text::caption(d.path.to_string_lossy())))
        .push(text::caption(facts));
    if d.unreadable {
        col = col.push(text::caption(
            "Some of this folder can't be read, so it may be larger",
        ));
    }
    let actions = actions(app, d);
    container(col.push(actions))
        .padding([sp.space_xxs, sp.space_xxs])
        .into()
}

/// The name, size and actions of an item, without its picture and facts.
pub(crate) fn compact_details<'a>(app: &'a App, d: &'a Details) -> Element<'a, Message> {
    let sp = theme::spacing();
    let head = row::with_capacity(2)
        .spacing(sp.space_s)
        .align_y(Alignment::Center)
        .push(one_line(text::heading(d.name.as_str())).width(Length::Fill))
        .push(text::title4(format_size(d.size)));
    column::with_capacity(2)
        .spacing(sp.space_xxxs)
        .push(head)
        .push(actions(app, d))
        .into()
}

/// The buttons that act on one item.
fn actions<'a>(app: &'a App, d: &'a Details) -> Element<'a, Message> {
    let sp = theme::spacing();
    let act = |name: &'static str, label: &'static str, m: Message| {
        tip(button::icon(icon::from_name(name)).on_press(m), label)
    };
    let mut actions = row::with_capacity(6).spacing(sp.space_xxxs);
    if d.kind == NodeKind::File {
        actions = actions
            .push(act(
                "document-viewer-symbolic",
                "Preview (Space)",
                Message::Preview,
            ))
            .push(act(
                "document-open-symbolic",
                "Open",
                Message::OpenFile(d.path.clone()),
            ));
    } else {
        actions = actions.push(act(
            "utilities-terminal-symbolic",
            "Open a terminal here",
            Message::Terminal(d.path.clone()),
        ));
    }
    actions = actions
        .push(act(
            "folder-open-symbolic",
            "Show in Files",
            Message::Reveal(d.path.clone()),
        ))
        .push(act(
            "edit-copy-symbolic",
            "Copy the path",
            Message::CopyPath(d.path.clone()),
        ));
    if d.id != ROOT {
        actions = actions.push(mark_button(app, d.id));
    }
    actions.into()
}

pub(crate) fn mark_button(app: &App, id: scanner::NodeId) -> Element<'_, Message> {
    if app.marks.has(id) {
        tip(
            button::icon(icon::from_name("list-remove-symbolic")).on_press(Message::Unmark(id)),
            "Keep",
        )
    } else {
        tip(
            button::icon(icon::from_name("user-trash-symbolic")).on_press(Message::Mark(id)),
            "Mark for removal (Delete)",
        )
    }
}

pub(crate) fn list_row<'a>(app: &'a App, r: &'a Row) -> Element<'a, Message> {
    let sp = theme::spacing();
    let selected = app.browse.selected.as_ref().is_some_and(|d| d.id == r.id);
    let hovered = app.hovered == Some(r.id);
    let marked = app.marks.has(r.id);
    let name = one_line(text::body(r.name.as_str())).width(Length::Fill);
    let size = text::body(format_size(r.size));
    let mut line = row::with_capacity(5)
        .spacing(sp.space_xs)
        .align_y(Alignment::Center)
        .push(swatch(r.color, r.kind == NodeKind::Dir))
        .push(name);
    if r.unreadable {
        line = line.push(icon::from_name("dialog-warning-symbolic").size(14));
    }
    if marked {
        line = line.push(icon::from_name("user-trash-symbolic").size(14));
    }
    line = line.push(size);
    line = line.push(if r.kind == NodeKind::Dir {
        Element::from(icon::from_name("go-next-symbolic").size(12))
    } else {
        widget::space::horizontal().width(12).into()
    });
    let share = share_bar(r.share, r.color);
    let body = column::with_capacity(2)
        .spacing(sp.space_xxxs)
        .push(line)
        .push(share);
    let cell = button::custom(body)
        .padding([sp.space_xxs, sp.space_xs])
        .width(Length::Fill)
        .class(theme::Button::ListItem([8.0; 4]))
        .selected(selected || hovered)
        .on_press(Message::Press(r.id));
    mouse_area(cell)
        .on_enter(Message::Hover(Some(r.id)))
        .on_exit(Message::Hover(None))
        .on_right_press(if marked {
            Message::Unmark(r.id)
        } else {
            Message::Mark(r.id)
        })
        .into()
}
