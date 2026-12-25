//! Widgets that are known by name.
//!
//! libcosmic keeps the state of a widget with an `Id::new` id at the place among its siblings where the widget last was.
//! A named widget that takes another place next to the same siblings is left out of a frame and loses the keyboard, or
//! finds the state of another kind of widget there, which panics. `alone` gives it a parent of its own, where its place
//! is always the first. A name must also be in a window only once, and always on the same kind of widget.

use cosmic::Element;
use cosmic::widget;

/// `named` in a parent of its own, which has its size and adds nothing to it. A mouse area that listens to nothing is
/// such a parent. A row would be taken for any other row that stood at the same place, with the state of what was in it.
pub fn alone<'a, M: Clone + 'a>(named: impl Into<Element<'a, M>>) -> Element<'a, M> {
    widget::mouse_area(named).into()
}

/// A window without a desktop, which keeps the widgets' state from one view to the next as the real one does.
#[cfg(test)]
pub mod screen {
    use cosmic::iced::core::renderer::{Headless, Style};
    use cosmic::iced::core::widget::operation::{Operation, Outcome, black_box, focusable};
    use cosmic::iced::core::{Event, clipboard, window};
    use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
    use cosmic::iced::{Color, Pixels, Size, mouse};
    use cosmic::{Element, widget::Id};

    pub struct Screen {
        renderer: cosmic::Renderer,
        cache: Cache,
        size: Size,
    }

    impl Screen {
        pub fn new(width: f32, height: f32) -> Self {
            let renderer = <cosmic::Renderer as Headless>::new(
                cosmic::font::default(),
                Pixels(14.0),
                Some("tiny-skia"),
            );
            Self {
                renderer: cosmic::iced::futures::executor::block_on(renderer).unwrap(),
                cache: Cache::default(),
                size: Size::new(width, height),
            }
        }

        /// Draws one frame of `view`, first giving the keyboard to `focus`. Returns what has the keyboard then.
        pub fn show<M>(&mut self, view: Element<'_, M>, focus: Option<&Id>) -> Option<Id> {
            let cache = std::mem::take(&mut self.cache);
            let mut ui = UserInterface::build(view, self.size, cache, &mut self.renderer);
            if let Some(id) = focus {
                ui.operate(&self.renderer, &mut focusable::focus::<()>(id.clone()));
            }
            let redraw = Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
            let away = mouse::Cursor::Unavailable;
            ui.update(
                &[redraw],
                away,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut Vec::new(),
            );
            let style = Style {
                icon_color: Color::WHITE,
                text_color: Color::WHITE,
                scale_factor: 1.0,
            };
            ui.draw(&mut self.renderer, &cosmic::Theme::dark(), &style, away);
            let mut find = focusable::find_focused();
            ui.operate(&self.renderer, &mut black_box(&mut find));
            self.cache = ui.into_cache();
            match find.finish() {
                Outcome::Some(id) => Some(id),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{alone, screen::Screen};
    use cosmic::Element;
    use cosmic::widget::{self, Id};

    #[test]
    fn a_field_keeps_the_keyboard_when_a_line_comes_and_goes_above_it() {
        let id = Id::new("field");
        let page = |line: bool| -> Element<'_, ()> {
            let field = widget::text_input("", "").id(id.clone()).on_input(|_| ());
            widget::column::with_capacity(3)
                .push_maybe(line.then(|| widget::text::body("line")))
                .push(alone(field))
                .push(widget::scrollable(widget::text::body("below")))
                .into()
        };
        let mut screen = Screen::new(400.0, 300.0);
        screen.show(page(false), Some(&id));
        for line in [true, true, false, false] {
            assert_eq!(screen.show(page(line), None), Some(id.clone()));
        }
    }

    #[test]
    fn a_field_keeps_the_keyboard_when_it_takes_the_place_of_a_row() {
        let id = Id::new("field");
        let page = |rows: usize| -> Element<'_, ()> {
            let row = |_| widget::row::with_capacity(1).push(widget::text::body("row"));
            let field = widget::text_input("", "").id(id.clone()).on_input(|_| ());
            (0..rows)
                .map(row)
                .fold(widget::column::with_capacity(3), |c, r| c.push(r))
                .push(alone(field))
                .into()
        };
        let mut screen = Screen::new(400.0, 300.0);
        screen.show(page(2), Some(&id));
        for rows in [1, 1, 2, 0] {
            assert_eq!(screen.show(page(rows), None), Some(id.clone()), "{rows}");
        }
    }

    #[test]
    fn a_main_button_takes_the_keyboard_whatever_buttons_stand_before_it() {
        let id = Id::new("main");
        let row = |before: usize| -> Element<'_, ()> {
            let plain = || Element::from(widget::button::standard("Other").on_press(()));
            let main = widget::button::suggested("Main")
                .on_press(())
                .id(id.clone());
            let buttons = (0..before).map(|_| plain()).chain([alone(main), plain()]);
            widget::row::with_children(buttons.collect::<Vec<_>>()).into()
        };
        for (a, b) in [(0, 1), (1, 0), (0, 2), (2, 0), (1, 2), (2, 1)] {
            let mut screen = Screen::new(400.0, 300.0);
            screen.show(row(a), Some(&id));
            assert_eq!(
                screen.show(row(b), Some(&id)),
                Some(id.clone()),
                "{a} to {b}"
            );
            assert_eq!(
                screen.show(row(b), None),
                Some(id.clone()),
                "{a} to {b}, next"
            );
        }
    }
}
