use super::*;

// ---- review bar

pub(crate) fn review_bar(app: &App) -> Element<'_, Message> {
    let sp = theme::spacing();
    let total = match &app.walk {
        Some(w) => app.marks.total(&w.tree(), app.browse.mode),
        None => 0,
    };
    let count = app.marks.ids().len() as u64;
    container(
        row::with_capacity(3)
            .spacing(sp.space_s)
            .align_y(Alignment::Center)
            .push(
                text::heading(format!("{} marked · {}", items(count), format_size(total)))
                    .width(Length::Fill),
            )
            .push(button::text("Clear").on_press(Message::ClearMarks))
            // Removing while the scan runs would leave its totals wrong.
            .push(
                button::suggested("Review…")
                    .on_press_maybe((!app.scanning()).then_some(Message::Review)),
            ),
    )
    .padding([sp.space_xs, sp.space_s])
    .class(theme::Container::Card)
    .into()
}

// ---- review dialog

pub fn review<'a>(app: &'a App, r: &'a Review) -> Element<'a, Message> {
    let sp = theme::spacing();
    let tree = app.walk.as_ref().map(|w| w.tree());
    let label = |p: &'a Path| {
        let root = tree.as_ref().map(|t| t.root_path().to_path_buf());
        let parent = root
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(Path::new("/"));
        p.strip_prefix(parent).unwrap_or(p).display().to_string()
    };
    let total = format_size(r.chosen_size());
    let count = items(r.chosen().count() as u64);
    let d = widget::dialog().width(Length::Fill).max_width(620.0);
    match &r.stage {
        Stage::Choose => {
            let mut list = column::with_capacity(r.items.len()).spacing(sp.space_xxxs);
            for (i, it) in r.items.iter().enumerate() {
                let sub = match it.refused {
                    Some(why) => format!("Can't be removed: {why}"),
                    None if it.is_trash => format!(
                        "Deleting empties it, the folder stays · {}",
                        label(&it.target.path)
                    ),
                    None if it.in_trash => {
                        format!("Already in a Trash · {}", label(&it.target.path))
                    }
                    None => label(&it.target.path),
                };
                let mut cb = widget::checkbox(it.keep);
                if it.refused.is_none() {
                    cb = cb.on_toggle(move |_| Message::ReviewToggle(i));
                }
                list = list.push(
                    row::with_capacity(3)
                        .spacing(sp.space_s)
                        .align_y(Alignment::Center)
                        .push(cb)
                        .push(
                            column::with_capacity(2)
                                .push(one_line(text::body(
                                    it.target.path.file_name().map_or_else(
                                        || it.target.path.display().to_string(),
                                        |n| n.to_string_lossy().into_owned(),
                                    ),
                                )))
                                .push(one_line(text::caption(sub)))
                                .width(Length::Fill),
                        )
                        .push(text::body(format_size(it.size))),
                );
            }
            let movable = r.acting(Removal::Trash).count();
            let chosen = r.chosen().count();
            let permanent = button::destructive("Delete permanently…")
                .on_press_maybe((chosen > 0).then_some(Message::ReviewGo(Removal::Permanent)));
            let mut body = if chosen > 0 && movable == 0 {
                "Already in a Trash, so it can only be deleted permanently.".to_string()
            } else {
                "Items in the Trash can be put back until the Trash is emptied.".to_string()
            };
            if movable > 0 && movable < chosen {
                let names: Vec<_> = r
                    .chosen()
                    .filter(|i| i.in_trash)
                    .filter_map(|i| Some(i.target.path.file_name()?.to_string_lossy()))
                    .collect();
                body.push_str(&format!(
                    " Already in a Trash, so only Delete permanently removes: {}.",
                    shortened(&names.join(", "), 120)
                ));
            }
            let d = d
                .title(format!("Remove {count}?"))
                .body(body)
                .control(widget::scrollable(list).height(Length::Fixed(
                    (r.items.len() as f32 * 44.0).clamp(44.0, 320.0),
                )))
                .secondary_action(button::standard("Cancel").on_press(Message::ReviewClose));
            if chosen > 0 && movable == 0 {
                d.primary_action(permanent).into()
            } else {
                let size = format_size(r.acting(Removal::Trash).map(|i| i.size).sum());
                let trash = button::suggested(format!("Move to Trash ({size})"))
                    .on_press_maybe((movable > 0).then_some(Message::ReviewGo(Removal::Trash)));
                d.primary_action(trash).tertiary_action(permanent).into()
            }
        }
        Stage::Confirm => d
            .icon(icon::from_name("dialog-warning-symbolic").size(48))
            .title(format!("Delete {count} permanently?"))
            .body(format!(
                "{total} will be deleted and can't be put back. Nothing goes to the Trash."
            ))
            .primary_action(
                button::destructive(format!("Delete {total} permanently"))
                    .on_press(Message::ReviewConfirm),
            )
            .secondary_action(button::standard("Back").on_press(Message::ReviewBack))
            .into(),
        Stage::Removing { .. } => {
            let (done, all) = r.progress();
            let verb = if r.how == Removal::Trash {
                "Moving to Trash"
            } else {
                "Deleting"
            };
            let stop = if r.stopping {
                button::standard("Stopping…")
            } else {
                button::standard("Stop").on_press(Message::ReviewStop)
            };
            d.title(format!("{verb}…"))
                .body(format!(
                    "{done} of {all} done · {} freed",
                    format_size(r.freed)
                ))
                .control(widget::determinate_linear(done as f32 / all.max(1) as f32))
                .secondary_action(stop)
                .into()
        }
        Stage::Done => {
            let trashed = r.how == Removal::Trash;
            let as_user = r.removed.len() - r.admin_removed;
            let mut parts = Vec::new();
            if as_user > 0 {
                let verb = if trashed {
                    "moved to the Trash"
                } else {
                    "deleted"
                };
                parts.push(format!("{} {verb}", items(as_user as u64)));
            }
            if r.admin_removed > 0 {
                parts.push(format!(
                    "{} deleted as administrator",
                    items(r.admin_removed as u64)
                ));
            }
            let mut body = if parts.is_empty() {
                "Nothing was removed.".to_string()
            } else {
                format!("{}, {} freed.", parts.join(", "), format_size(r.freed))
            };
            if trashed && as_user > 0 {
                body.push_str(" Space in the Trash comes back when it is emptied.");
            }
            if let Some(e) = &r.admin_error {
                body.push_str(&format!(" {e}"));
            }
            let mut failed = column::with_capacity(r.failed.len()).spacing(sp.space_xxxs);
            for (p, f) in &r.failed {
                let name = p.file_name().map(|n| format!("{}: ", n.to_string_lossy()));
                let why = name
                    .as_deref()
                    .and_then(|n| f.message.strip_prefix(n))
                    .unwrap_or(&f.message);
                failed = failed.push(
                    column::with_capacity(2)
                        .push(one_line(text::body(label(p))))
                        .push(text::caption(why.to_string())),
                );
            }
            let title = if r.failed.is_empty() {
                "Done"
            } else {
                "Done, with problems"
            };
            let mut d = d.title(title).body(body);
            if !r.failed.is_empty() {
                d = d.control(widget::scrollable(failed).height(Length::Shrink));
            }
            let denied = r.denied().count();
            if denied > 0 {
                d = d.tertiary_action(
                    button::standard(format!("Delete {} as administrator…", items(denied as u64)))
                        .on_press(Message::ReviewAdmin),
                );
            }
            d.primary_action(button::suggested("Close").on_press(Message::ReviewClose))
                .into()
        }
        Stage::ConfirmAdmin => {
            let denied: Vec<_> = r.denied().collect();
            let size = format_size(denied.iter().map(|i| i.size).sum());
            let mut list = column::with_capacity(denied.len()).spacing(sp.space_xxxs);
            for it in &denied {
                list = list.push(
                    row::with_capacity(2)
                        .push(one_line(text::body(label(&it.target.path))).width(Length::Fill))
                        .push(text::body(format_size(it.size))),
                );
            }
            let n = items(denied.len() as u64);
            d.icon(icon::from_name("dialog-warning-symbolic").size(48))
                .title(format!("Delete {n} as administrator?"))
                .body(format!(
                    "Your account isn't allowed to remove these. With the administrator \
                     password they are deleted permanently: {size}, not moved to the Trash."
                ))
                .control(widget::scrollable(list).height(Length::Fixed(
                    (denied.len() as f32 * 28.0).clamp(28.0, 240.0),
                )))
                .primary_action(
                    button::destructive(format!("Delete {size} permanently"))
                        .on_press(Message::ReviewAdminGo),
                )
                .secondary_action(button::standard("Back").on_press(Message::ReviewAdminBack))
                .into()
        }
        Stage::AdminRemoving => d
            .title("Deleting as administrator…")
            .body("Waiting for the administrator password, then deleting.")
            .control(widget::indeterminate_linear())
            .into(),
    }
}
