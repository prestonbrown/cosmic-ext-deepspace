//! The header's menu and the two drawers it opens: About and Keyboard
//! shortcuts.

use super::*;
use crate::app::Drawer;
use crate::keys::{GROUPS, KEYS};
use cosmic::app::context_drawer::{self, ContextDrawer};
use cosmic::widget::about::About;
use cosmic::widget::{divider, popover, settings};

const REPOSITORY: &str = "https://github.com/prestonbrown/cosmic-ext-deepspace";

pub(crate) fn info() -> About {
    About::default()
        .name(crate::APP_NAME)
        .icon(icon::from_name(crate::APP_ID))
        .version(env!("CARGO_PKG_VERSION"))
        .author("Preston Brown")
        .comments("Disk usage viewer for the COSMIC™ desktop")
        .license("GPL-3.0-or-later")
        .license_url("https://spdx.org/licenses/GPL-3.0-or-later")
        .links([
            ("Source code", REPOSITORY.to_string()),
            ("Support", format!("{REPOSITORY}/issues")),
        ])
}

fn entry<'a>(label: String, key: &'a str, message: Message) -> Element<'a, Message> {
    let sp = theme::spacing();
    button::custom(
        row::with_capacity(2)
            .spacing(sp.space_m)
            .push(text::body(label).width(Length::Fill))
            .push(text::body(key)),
    )
    .padding([sp.space_xxs, sp.space_s])
    .width(Length::Fill)
    .class(theme::Button::MenuItem)
    .on_press(message)
    .into()
}

/// The header button holding the commands that have no button of their own.
pub(crate) fn menu<'a>(app: &App) -> Element<'a, Message> {
    let open = button::icon(icon::from_name("view-more-symbolic")).on_press(Message::Menu);
    if !app.menu_open {
        return tip(open, "Menu");
    }
    let entries = column::with_capacity(3)
        .push(entry(
            "Keyboard shortcuts…".into(),
            "Ctrl+?",
            Message::Drawer(Drawer::Shortcuts),
        ))
        .push(divider::horizontal::default())
        .push(entry(
            format!("About {}…", crate::APP_NAME),
            "",
            Message::Drawer(Drawer::About),
        ));
    popover(open)
        .popup(
            container(entries)
                .width(Length::Fixed(280.0))
                .padding(theme::spacing().space_xxs)
                .class(theme::Container::Dropdown),
        )
        .position(popover::Position::Bottom)
        .on_close(Message::Menu)
        .into()
}

fn shortcuts<'a>() -> Element<'a, Message> {
    let sections = GROUPS.map(|group| {
        let keys = KEYS.iter().filter(|b| b.group == group);
        keys.fold(settings::section().title(group), |section, b| {
            section.add(settings::item(b.label, text::body(b.shown)))
        })
        .into()
    });
    settings::view_column(sections.into()).into()
}

pub(crate) fn drawer(app: &App) -> ContextDrawer<'_, Message> {
    let close = Message::Drawer(app.drawer);
    match app.drawer {
        Drawer::About => {
            context_drawer::about(&app.about, |url| Message::OpenLink(url.to_string()), close)
        }
        Drawer::Shortcuts => {
            context_drawer::context_drawer(shortcuts(), close).title("Keyboard shortcuts")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::info;
    use crate::app::{App, Drawer, Flags, Message};
    use crate::keys::Shortcut;
    use cosmic::app::Core;
    use cosmic::Application;

    fn app() -> App {
        App::init(Core::default(), Flags { path: None }).0
    }

    #[test]
    fn the_entry_opens_the_drawer_and_closes_it() {
        let mut app = app();
        assert!(app.context_drawer().is_none());
        let _ = app.update(Message::Menu);
        let _ = app.update(Message::Drawer(Drawer::About));
        assert!(app.context_drawer().is_some());
        assert!(!app.menu_open);
        let _ = app.update(Message::Drawer(Drawer::About));
        assert!(app.context_drawer().is_none());
    }

    #[test]
    fn one_drawer_replaces_the_other_and_escape_closes_it() {
        let mut app = app();
        let _ = app.update(Message::Drawer(Drawer::About));
        let _ = app.update(Message::Key(Shortcut::Shortcuts));
        assert!(app.context_drawer().is_some());
        assert_eq!(app.drawer, Drawer::Shortcuts);
        let _ = app.on_escape();
        assert!(app.context_drawer().is_none());
    }

    #[test]
    fn shows_the_version_in_cargo_toml() {
        let manifest = include_str!("../../../../Cargo.toml");
        let version = manifest
            .lines()
            .find_map(|l| l.strip_prefix("version = \""))
            .and_then(|l| l.strip_suffix('"'))
            .expect("the workspace manifest names a version");
        let shown = format!("{:?}", info());
        assert!(
            shown.contains(&format!("version: Some(\"{version}\")")),
            "{shown}"
        );
    }
}
