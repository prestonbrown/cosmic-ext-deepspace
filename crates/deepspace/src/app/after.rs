//! What follows a removal: the toast with Undo, putting things back, and the
//! keys the review dialog answers.

use super::{clock, App, Message};
use crate::keys::Shortcut;
use crate::leave::Unfinished;
use crate::review::{Answer, Review};
use cosmic::app::Task;
use cosmic::widget::toaster::{self, Toast};
use scanner::{NodeId, Removal, Target};
use std::path::PathBuf;
use std::time::Duration;

/// A move to the Trash that its toast can take back.
pub(super) struct Undo {
    number: u64,
    scan_id: u64,
    items: Vec<(NodeId, Target)>,
}

/// A dialog's buttons can take the keyboard once they have been drawn.
const DIALOG_DRAWN: Duration = Duration::from_millis(60);

fn focus_dialog() -> Task<Message> {
    Task::future(async {
        tokio::time::sleep(DIALOG_DRAWN).await;
        cosmic::Action::App(Message::FocusDialog)
    })
}

impl App {
    /// Runs `change`, and when it brought up another step of the review puts
    /// the keyboard on that step's button.
    pub(super) fn stepping(
        &mut self,
        change: impl FnOnce(&mut Self) -> Task<Message>,
    ) -> Task<Message> {
        let step = |app: &App| {
            app.review
                .as_ref()
                .map(|r| std::mem::discriminant(&r.stage))
        };
        let before = step(self);
        let task = change(self);
        match step(self).is_some_and(|now| Some(now) != before) {
            true => Task::batch([task, focus_dialog()]),
            false => task,
        }
    }

    /// Escape on the review: back one step, or closed.
    pub(super) fn escape_review(&mut self) -> Task<Message> {
        match self.review.as_ref().and_then(Review::escape) {
            Some(answer) => self.answer(answer),
            None => Task::none(),
        }
    }

    /// Closes the review and tells what it did.
    pub(super) fn close_review(&mut self) -> Task<Message> {
        let Some(review) = self.review.take() else {
            return Task::none();
        };
        let toast = self.toast_removal(&review);
        if let Some((walk, root)) = self.pending_admin.take() {
            // Read before the removals, it would show them again.
            if review.removed.is_empty() {
                return Task::batch([toast, self.show_admin_walk(walk, &root)]);
            }
            self.note = Some(
                "The administrator scan ended before the removal. Scan again to see the result."
                    .into(),
            );
        }
        toast
    }

    fn toast_removal(&mut self, review: &Review) -> Task<Message> {
        let Some(text) = review.removed_text() else {
            return Task::none();
        };
        let mut toast = Toast::new(text).duration(toaster::Duration::Long);
        let items = review.in_the_trash();
        if !items.is_empty() {
            self.undo_count += 1;
            let number = self.undo_count;
            self.undo.push(Undo {
                number,
                scan_id: self.scan_id,
                items,
            });
            toast = toast.action("Undo".into(), move |id| Message::Undo(number, id));
        }
        self.toasts.push(toast).map(cosmic::Action::App)
    }

    /// Puts the items of removal `number` back, on a worker thread.
    pub(super) fn undo(&mut self, number: u64) -> Task<Message> {
        let Some(at) = self.undo.iter().position(|u| u.number == number) else {
            return Task::none();
        };
        let Undo { scan_id, items, .. } = self.undo.remove(at);
        let home = self.home.clone();
        eprintln!("{} putting {} items back", clock(), items.len());
        let unfinished = Unfinished::start();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let _unfinished = unfinished;
                    items
                        .into_iter()
                        .map(|(id, t)| {
                            let done = scanner::restore(&t, &home);
                            (id, t.path, done)
                        })
                        .collect()
                })
                .await
                .unwrap_or_default()
            },
            move |r| cosmic::Action::App(Message::Restored(scan_id, r)),
        )
    }

    pub(super) fn restored(
        &mut self,
        scan_id: u64,
        results: Vec<(NodeId, PathBuf, Result<(), String>)>,
    ) -> Task<Message> {
        let failed: Vec<&String> = results.iter().filter_map(|r| r.2.as_ref().err()).collect();
        if let Some(first) = failed.first() {
            eprintln!("{} {} items not put back", clock(), failed.len());
            self.note = Some(match failed.len() - 1 {
                0 => (*first).clone(),
                more => format!("{first} (and {more} more)"),
            });
        }
        let back = results.iter().filter(|r| r.2.is_ok());
        // Another scan has its own tree, which may have been read without them.
        if scan_id != self.scan_id {
            let Some(root) = self.root_path() else {
                return self.load_disks();
            };
            return match back.into_iter().any(|r| r.1.starts_with(&root)) {
                true => self.scan(&root),
                false => Task::none(),
            };
        }
        for (id, ..) in back {
            match self.pending_removals.iter().position(|p| p == id) {
                Some(at) => {
                    self.pending_removals.remove(at);
                }
                None => self.pending_restores.push(*id),
            }
        }
        self.lists_stale = true;
        Task::batch([self.load_disks(), self.catch_up()])
    }

    /// A plain Enter: the dialog's main button, else open what is selected.
    pub(super) fn enter(&mut self) -> Task<Message> {
        let Some(review) = &self.review else {
            return self.shortcut(Shortcut::Open);
        };
        match review.enter() {
            Some(answer) => self.answer(answer),
            None => Task::none(),
        }
    }

    fn answer(&mut self, answer: Answer) -> Task<Message> {
        self.handle(match answer {
            Answer::Trash => Message::ReviewGo(Removal::Trash),
            Answer::Back => Message::ReviewBack,
            Answer::AdminBack => Message::ReviewAdminBack,
            Answer::Close => Message::ReviewClose,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Flags;
    use crate::named::screen::Screen;
    use crate::review::Stage;
    use crate::view;
    use cosmic::app::Core;
    use cosmic::Application;
    use scanner::fs_filter::MountTable;
    use scanner::{Failure, NodeKind, Walk, WalkOptions, ROOT};
    use std::sync::Arc;

    /// An app looking at a made-up folder holding one file, which is
    /// selected. No task it returns is run, so nothing on disk is touched.
    fn app() -> (tempfile::TempDir, App, NodeId) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a/f"), "x").unwrap();
        let mut app = App::init(Core::default(), Flags { path: None }).0;
        let walk = Walk::start(dir.path(), WalkOptions::default()).unwrap();
        while !walk.progress().done {
            std::thread::sleep(Duration::from_millis(5));
        }
        app.browse.refresh(&walk.tree());
        let id = walk.tree().children(ROOT).next().unwrap();
        app.walk = Some(Arc::new(walk));
        app.select(id);
        (dir, app, id)
    }

    /// A review of one made-up item, at its first step.
    fn review(app: &mut App, id: NodeId) -> PathBuf {
        let path = PathBuf::from("/nowhere/demo/a");
        let target = Target {
            path: path.clone(),
            dev: 1,
            ino: 2,
            kind: NodeKind::Dir,
            newest: None,
            file: None,
        };
        app.review = Some(Review::new(
            vec![(id, target, 10)],
            &PathBuf::from("/nowhere/home"),
            &MountTable::from_mountinfo(""),
        ));
        path
    }

    /// Every step of the dialog, from every other: the button the keyboard starts on has it in the first frame.
    #[test]
    fn the_keyboard_is_on_the_dialogs_button_after_every_step() {
        let (_dir, mut app, id) = app();
        review(&mut app, id);
        let asked = app.review.take().unwrap();
        let with = |change: &dyn Fn(&mut Review)| {
            let mut r = asked.clone();
            change(&mut r);
            r
        };
        let trash = |r: &mut Review| r.items[0].in_trash = true;
        let fail = |denied: bool| {
            move |r: &mut Review| {
                r.stage = Stage::Done;
                r.failed.push((
                    r.items[0].target.path.clone(),
                    Failure {
                        message: "a: no".into(),
                        denied,
                        newest: None,
                    },
                ));
            }
        };
        let steps = [
            ("choose", with(&|_| ())),
            ("nothing chosen", with(&|r| r.toggle(0))),
            ("in the Trash", with(&trash)),
            ("confirm", with(&|r| r.stage = Stage::Confirm)),
            ("removing", with(&|r| r.stage = Stage::Removing { next: 0 })),
            ("done", with(&fail(false))),
            ("done, denied", with(&fail(true))),
            ("confirm admin", with(&|r| r.stage = Stage::ConfirmAdmin)),
            ("admin", with(&|r| r.stage = Stage::AdminRemoving)),
        ];
        let main = &view::DIALOG_MAIN;
        for (from, a) in &steps {
            for (to, b) in &steps {
                let mut screen = Screen::new(900.0, 700.0);
                screen.show(view::review(&app, a), Some(main));
                let first = screen.show(view::review(&app, b), Some(main));
                let next = screen.show(view::review(&app, b), None);
                let want = !matches!(b.stage, Stage::Removing { .. } | Stage::AdminRemoving);
                let want = want.then(|| (**main).clone());
                assert_eq!((first, next), (want.clone(), want), "{from} to {to}");
            }
        }
    }

    fn stage(app: &App) -> Option<Stage> {
        app.review.as_ref().map(|r| r.stage.clone())
    }

    #[test]
    fn keys_do_nothing_behind_the_dialog() {
        let (_dir, mut app, id) = app();
        review(&mut app, id);
        app.review.as_mut().unwrap().toggle(0);
        for message in [
            Message::Key(Shortcut::Mark),
            Message::Key(Shortcut::Open),
            Message::Enter,
        ] {
            let _ = app.update(message);
        }
        assert!(!app.marks.has(id));
        assert_eq!(app.browse.crumbs.len(), 1, "no folder was opened");
        app.review = None;
        let _ = app.update(Message::Key(Shortcut::Mark));
        assert!(app.marks.has(id), "the same key without the dialog");
        let _ = app.update(Message::Enter);
        assert_eq!(app.browse.crumbs.len(), 2);
    }

    #[test]
    fn enter_moves_to_the_trash_and_never_deletes() {
        let (_dir, mut app, id) = app();
        review(&mut app, id);
        let _ = app.update(Message::ReviewGo(Removal::Permanent));
        let _ = app.update(Message::Enter);
        assert_eq!(stage(&app), Some(Stage::Confirm));
        let _ = app.on_escape();
        assert_eq!(stage(&app), Some(Stage::Choose), "Escape goes back");
        let _ = app.update(Message::Enter);
        assert!(matches!(stage(&app), Some(Stage::Removing { .. })));
        assert_eq!(app.review.as_ref().unwrap().how, Removal::Trash);
    }

    #[test]
    fn a_clean_removal_closes_the_dialog_and_offers_undo() {
        let (_dir, mut app, id) = app();
        let path = review(&mut app, id);
        let _ = app.update(Message::ReviewGo(Removal::Trash));
        let _ = app.update(Message::Removed(path, Ok(())));
        assert_eq!(stage(&app), None);
        assert_eq!(app.undo.len(), 1);
        assert_eq!(app.undo[0].items[0].0, id);
    }

    #[test]
    fn a_failed_removal_keeps_the_dialog_and_nothing_to_undo_yet() {
        let (_dir, mut app, id) = app();
        let path = review(&mut app, id);
        let _ = app.update(Message::ReviewGo(Removal::Trash));
        let why = Failure::from("busy".to_string());
        let _ = app.update(Message::Removed(path, Err(why)));
        assert_eq!(stage(&app), Some(Stage::Done));
        assert!(app.undo.is_empty());
        let _ = app.update(Message::Enter);
        assert_eq!(stage(&app), None, "Enter closes it");
    }

    #[test]
    fn what_was_put_back_is_in_the_tree_again() {
        let (_dir, mut app, id) = app();
        let walk = app.walk.clone().unwrap();
        walk.try_tree_mut().unwrap().remove(id);
        let path = PathBuf::from("/nowhere/demo/a");
        let _ = app.update(Message::Restored(
            app.scan_id,
            vec![(id, path.clone(), Err("a: it is gone".into()))],
        ));
        assert!(!walk.tree().is_live(id));
        assert_eq!(app.note.as_deref(), Some("a: it is gone"));
        let _ = app.update(Message::Restored(app.scan_id, vec![(id, path, Ok(()))]));
        assert!(walk.tree().is_live(id));
    }
}
