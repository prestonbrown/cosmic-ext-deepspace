//! The keys the window answers to. The handler and the Keyboard shortcuts
//! drawer both read [`KEYS`].

use cosmic::iced::keyboard::{key::Named, Key, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Next,
    Previous,
    Open,
    Up,
    Preview,
    Mark,
    /// Open or close the drawer that lists these keys.
    Shortcuts,
    /// libcosmic sends this one to the app's escape handler itself.
    Escape,
}

/// The modifiers a chord is pressed with.
#[derive(Clone, Copy)]
pub enum Held {
    /// No Ctrl, Alt or Super.
    Plain,
    Alt,
    Ctrl,
    CtrlShift,
}

#[derive(Clone, Copy)]
pub enum Press {
    Named(Named),
    Char(&'static str),
}

pub struct Binding {
    pub shortcut: Shortcut,
    pub group: &'static str,
    pub label: &'static str,
    /// The keys as the drawer writes them.
    pub shown: &'static str,
    pub chords: &'static [(Held, Press)],
}

pub const GROUPS: [&str; 3] = ["Move around", "Selected item", "Window"];

pub const KEYS: &[Binding] = &[
    Binding {
        shortcut: Shortcut::Previous,
        group: GROUPS[0],
        label: "Previous item",
        shown: "↑",
        chords: &[(Held::Plain, Press::Named(Named::ArrowUp))],
    },
    Binding {
        shortcut: Shortcut::Next,
        group: GROUPS[0],
        label: "Next item",
        shown: "↓",
        chords: &[(Held::Plain, Press::Named(Named::ArrowDown))],
    },
    Binding {
        shortcut: Shortcut::Open,
        group: GROUPS[0],
        label: "Open the folder",
        shown: "Enter, →",
        chords: &[
            (Held::Plain, Press::Named(Named::Enter)),
            (Held::Plain, Press::Named(Named::ArrowRight)),
        ],
    },
    Binding {
        shortcut: Shortcut::Up,
        group: GROUPS[0],
        label: "Up one folder",
        shown: "Backspace, ←, Alt+↑",
        chords: &[
            (Held::Plain, Press::Named(Named::Backspace)),
            (Held::Plain, Press::Named(Named::ArrowLeft)),
            (Held::Alt, Press::Named(Named::ArrowUp)),
        ],
    },
    Binding {
        shortcut: Shortcut::Preview,
        group: GROUPS[1],
        label: "Preview",
        shown: "Space",
        chords: &[(Held::Plain, Press::Char(" "))],
    },
    Binding {
        shortcut: Shortcut::Mark,
        group: GROUPS[1],
        label: "Mark for removal, or unmark",
        shown: "Delete",
        chords: &[(Held::Plain, Press::Named(Named::Delete))],
    },
    Binding {
        shortcut: Shortcut::Shortcuts,
        group: GROUPS[2],
        label: "Keyboard shortcuts",
        shown: "Ctrl+?",
        chords: &[
            (Held::Ctrl, Press::Char("?")),
            (Held::CtrlShift, Press::Char("?")),
            (Held::CtrlShift, Press::Char("/")),
        ],
    },
    Binding {
        shortcut: Shortcut::Escape,
        group: GROUPS[2],
        label: "Close, clear the search or deselect",
        shown: "Esc",
        chords: &[],
    },
];

impl Held {
    fn matches(self, m: Modifiers) -> bool {
        let plain = !(m.control() || m.alt() || m.logo());
        match self {
            Held::Plain => plain,
            Held::Alt => m.alt(),
            Held::Ctrl => m.control() && !m.shift() && !m.alt() && !m.logo(),
            Held::CtrlShift => m.control() && m.shift() && !m.alt() && !m.logo(),
        }
    }
}

/// What pressing `key` with `modifiers` does.
pub fn shortcut(key: &Key, modifiers: Modifiers) -> Option<Shortcut> {
    KEYS.iter()
        .find(|b| {
            b.chords.iter().any(|&(held, press)| {
                held.matches(modifiers)
                    && match (press, key) {
                        (Press::Named(n), Key::Named(k)) => n == *k,
                        (Press::Char(c), Key::Character(k)) => c == k.as_str(),
                        _ => false,
                    }
            })
        })
        .map(|b| b.shortcut)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(n: Named, m: Modifiers) -> Option<Shortcut> {
        shortcut(&Key::Named(n), m)
    }

    fn char(c: &str, m: Modifiers) -> Option<Shortcut> {
        shortcut(&Key::Character(c.into()), m)
    }

    #[test]
    fn each_key_does_what_the_drawer_says() {
        let none = Modifiers::empty();
        assert_eq!(named(Named::ArrowUp, none), Some(Shortcut::Previous));
        assert_eq!(named(Named::ArrowDown, none), Some(Shortcut::Next));
        assert_eq!(named(Named::Enter, none), Some(Shortcut::Open));
        assert_eq!(named(Named::ArrowRight, none), Some(Shortcut::Open));
        assert_eq!(named(Named::Backspace, none), Some(Shortcut::Up));
        assert_eq!(named(Named::ArrowLeft, none), Some(Shortcut::Up));
        assert_eq!(named(Named::ArrowUp, Modifiers::ALT), Some(Shortcut::Up));
        assert_eq!(named(Named::Delete, none), Some(Shortcut::Mark));
        assert_eq!(char(" ", none), Some(Shortcut::Preview));
        assert_eq!(
            named(Named::ArrowDown, Modifiers::SHIFT),
            Some(Shortcut::Next)
        );
    }

    #[test]
    fn ctrl_question_mark_opens_the_list_however_the_key_arrives() {
        let both = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(char("?", Modifiers::CTRL), Some(Shortcut::Shortcuts));
        assert_eq!(char("?", both), Some(Shortcut::Shortcuts));
        assert_eq!(char("/", both), Some(Shortcut::Shortcuts));
        assert_eq!(char("/", Modifiers::CTRL), None);
        assert_eq!(char("?", Modifiers::empty()), None);
    }

    #[test]
    fn a_modified_key_does_nothing() {
        assert_eq!(named(Named::ArrowDown, Modifiers::CTRL), None);
        assert_eq!(named(Named::Delete, Modifiers::ALT), None);
        assert_eq!(char(" ", Modifiers::LOGO), None);
    }
}
