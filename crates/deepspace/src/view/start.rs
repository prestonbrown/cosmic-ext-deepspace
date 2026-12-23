use super::*;

// ---- start page

pub(crate) fn start(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let mut col = column::with_capacity(12)
        .width(Length::Fixed(PLACES_W))
        .spacing(sp.space_xxs)
        .push(text::title3("What's using your disk?"))
        .push(widget::space::vertical().height(sp.space_xs));
    for d in &app.disks {
        col = col.push(disk_card(d));
    }
    col = col
        .push(container(text::caption_heading("Folders")).padding([
            sp.space_s,
            0,
            sp.space_xxxs,
            0,
        ]))
        .push(place("user-home-symbolic", "Home".into(), &app.home));
    let recents: Vec<_> = app
        .recents
        .iter()
        .filter(|p| **p != app.home)
        .take(6)
        .collect();
    if !recents.is_empty() {
        col = col.push(container(text::caption_heading("Recent")).padding([
            sp.space_s,
            0,
            sp.space_xxxs,
            0,
        ]));
    }
    for p in recents {
        let name = p
            .file_name()
            .unwrap_or(p.as_os_str())
            .to_string_lossy()
            .into_owned();
        col = col.push(place("folder-symbolic", name, p));
    }
    col = col
        .push(widget::space::vertical().height(sp.space_s))
        .push(button::suggested("Choose a folder…").on_press(Message::Browse));
    container(widget::scrollable(col))
        .center(Length::Fill)
        .into()
}

pub(crate) fn disk_icon(d: &Disk) -> &'static str {
    if d.removable {
        "drive-removable-media-symbolic"
    } else {
        "drive-harddisk-system-symbolic"
    }
}

pub(crate) fn disk_card(d: &Disk) -> Element<'_, Message> {
    let sp = theme::spacing();
    let used = d.total.saturating_sub(d.free);
    let share = used as f32 / d.total.max(1) as f32;
    let label = column::with_capacity(3)
        .spacing(sp.space_xxxs)
        .push(
            row::with_capacity(2)
                .push(one_line(text::body(d.name.as_str())).width(Length::Fill))
                .push(text::caption(format!("{} free", format_size(d.free)))),
        )
        .push(share_bar(share, disk_color(share)))
        .push(one_line(text::caption(format!(
            "{} of {} used · {}",
            format_size(used),
            format_size(d.total),
            d.mount.display()
        ))));
    button::custom(
        row::with_capacity(2)
            .spacing(sp.space_s)
            .align_y(Alignment::Center)
            .push(icon::from_name(disk_icon(d)).size(32))
            .push(label.width(Length::Fill)),
    )
    .padding([sp.space_xs, sp.space_s])
    .width(Length::Fill)
    .class(theme::Button::ListItem([8.0; 4]))
    .on_press(Message::Scan(d.mount.clone()))
    .into()
}

/// Green while there is room, amber when tight, red when nearly full.
pub(crate) fn disk_color(share: f32) -> Rgb {
    match share {
        s if s >= 0.9 => Rgb(0.89, 0.33, 0.33),
        s if s >= 0.75 => Rgb(0.93, 0.66, 0.24),
        _ => Rgb(0.36, 0.72, 0.52),
    }
}

pub(crate) fn place<'a>(
    icon_name: &'static str,
    name: String,
    path: &'a Path,
) -> Element<'a, Message> {
    let sp = theme::spacing();
    let label = column::with_capacity(2)
        .push(one_line(text::body(name)))
        .push(one_line(text::caption(path.to_string_lossy())));
    button::custom(
        row::with_capacity(2)
            .spacing(sp.space_s)
            .align_y(Alignment::Center)
            .push(icon::from_name(icon_name).size(24))
            .push(label.width(Length::Fill)),
    )
    .padding([sp.space_xs, sp.space_s])
    .width(Length::Fill)
    .class(theme::Button::ListItem([8.0; 4]))
    .on_press(Message::Scan(PathBuf::from(path)))
    .into()
}
