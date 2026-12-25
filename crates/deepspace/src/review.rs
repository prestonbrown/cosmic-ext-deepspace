//! The review step between marking and removing: a list to untick, the choice
//! of trash or permanent removal, a second confirmation for permanent, then
//! removal one item at a time. When nothing went wrong the dialog closes by
//! itself and a toast tells what was done, with Undo for what is in the Trash. Items that failed only for lack of permission
//! can then be deleted with administrator rights, after their own yes.

use crate::view::items;
use scanner::format_size;
use scanner::fs_filter::MountTable;
use scanner::{Failure, NodeId, NodeKind, Removal, Target};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: NodeId,
    pub target: Target,
    pub size: u64,
    pub keep: bool,
    /// Why this item can't be removed; such an item is never sent to removal.
    pub refused: Option<&'static str>,
    /// The administrator helper would turn this item down.
    pub admin_refused: bool,
    /// Already in a Trash, so it can only be deleted permanently.
    pub in_trash: bool,
    /// A Trash folder itself: deleting it empties it and keeps the folder.
    pub is_trash: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Choose,
    /// Permanent removal was picked and waits for the second yes.
    Confirm,
    Removing {
        next: usize,
    },
    Done,
    /// Deleting the items only rights stood in the way of waits for a yes.
    ConfirmAdmin,
    AdminRemoving,
}

/// What a key does to the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Trash,
    Back,
    AdminBack,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub items: Vec<Item>,
    pub how: Removal,
    pub stage: Stage,
    pub removed: Vec<NodeId>,
    pub freed: u64,
    pub failed: Vec<(PathBuf, Failure)>,
    pub stopping: bool,
    /// Those of `removed` that went to the Trash.
    trashed: Vec<NodeId>,
    /// Items deleted with administrator rights, and their size.
    pub admin_removed: usize,
    admin_freed: u64,
    /// Why the administrator step did not run.
    pub admin_error: Option<String>,
}

impl Review {
    pub fn new(items: Vec<(NodeId, Target, u64)>, home: &Path, mounts: &MountTable) -> Review {
        let items = items
            .into_iter()
            .map(|(id, target, size)| {
                let refused = scanner::refusal(&target.path, home, mounts);
                Item {
                    id,
                    size,
                    keep: refused.is_none(),
                    refused,
                    admin_refused: scanner::admin_refusal(&target.path, home).is_some(),
                    in_trash: scanner::in_trash(&target.path, home),
                    is_trash: target.kind == NodeKind::Dir
                        && scanner::is_trash_folder(&target.path, home),
                    target,
                }
            })
            .collect();
        Review {
            items,
            how: Removal::Trash,
            stage: Stage::Choose,
            removed: Vec::new(),
            freed: 0,
            failed: Vec::new(),
            stopping: false,
            trashed: Vec::new(),
            admin_removed: 0,
            admin_freed: 0,
            admin_error: None,
        }
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(item) = self.items.get_mut(index).filter(|i| i.refused.is_none()) {
            item.keep = !item.keep;
        }
    }

    pub fn chosen(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.keep && i.refused.is_none())
    }

    pub fn chosen_size(&self) -> u64 {
        self.chosen().map(|i| i.size).sum()
    }

    /// The chosen items that removing `how` would act on: what is already in
    /// a Trash can't be moved there again.
    pub fn acting(&self, how: Removal) -> impl Iterator<Item = &Item> {
        self.chosen()
            .filter(move |i| how == Removal::Permanent || !i.in_trash)
    }

    /// The first step after the list: trash starts at once, permanent asks
    /// again.
    pub fn go(&mut self, how: Removal) {
        if self.stage != Stage::Choose || self.acting(how).next().is_none() {
            return;
        }
        self.how = how;
        self.stage = match how {
            Removal::Trash => Stage::Removing { next: 0 },
            Removal::Permanent => Stage::Confirm,
        };
    }

    pub fn confirm(&mut self) {
        if self.stage == Stage::Confirm {
            self.stage = Stage::Removing { next: 0 };
        }
    }

    pub fn back(&mut self) {
        if self.stage == Stage::Confirm {
            self.stage = Stage::Choose;
            self.how = Removal::Trash;
        }
    }

    /// The next item to remove, moving past it. `None` once all are done or
    /// a stop was asked for.
    pub fn take_next(&mut self) -> Option<Target> {
        let Stage::Removing { next } = self.stage else {
            return None;
        };
        let found = self.items[next..]
            .iter()
            .position(|i| {
                i.keep && i.refused.is_none() && (self.how == Removal::Permanent || !i.in_trash)
            })
            .map(|p| next + p);
        match found.filter(|_| !self.stopping) {
            Some(i) => {
                self.stage = Stage::Removing { next: i + 1 };
                Some(self.items[i].target.clone())
            }
            None => {
                self.stage = Stage::Done;
                None
            }
        }
    }

    pub fn finished(&mut self, path: &Path, result: Result<(), Failure>) {
        let Some(item) = self.items.iter_mut().find(|i| i.target.path == path) else {
            return;
        };
        match result {
            Ok(()) => {
                self.removed.push(item.id);
                self.freed += item.size;
                if self.how == Removal::Trash {
                    self.trashed.push(item.id);
                }
            }
            Err(e) => {
                if e.newest.is_some() {
                    item.target.newest = e.newest;
                }
                self.failed.push((path.to_path_buf(), e));
            }
        }
    }

    /// Failed items that administrator rights could remove.
    pub fn denied(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| !i.admin_refused).filter(|i| {
            self.failed
                .iter()
                .any(|(p, f)| f.denied && *p == i.target.path)
        })
    }

    pub fn ask_admin(&mut self) {
        if self.stage == Stage::Done && self.denied().next().is_some() {
            self.stage = Stage::ConfirmAdmin;
            self.admin_error = None;
        }
    }

    pub fn admin_back(&mut self) {
        if self.stage == Stage::ConfirmAdmin {
            self.stage = Stage::Done;
        }
    }

    /// The items to hand to the administrator helper, once confirmed.
    pub fn start_admin(&mut self) -> Vec<Target> {
        if self.stage != Stage::ConfirmAdmin {
            return Vec::new();
        }
        self.stage = Stage::AdminRemoving;
        // The helper takes so many at a time; the rest stay on offer.
        self.denied()
            .take(scanner::elevated::MAX_ITEMS)
            .map(|i| i.target.clone())
            .collect()
    }

    /// Takes the helper's answers, then the error that stopped it, if any.
    pub fn admin_finished(&mut self, (answers, error): crate::admin::Answers) {
        self.stage = Stage::Done;
        self.admin_error = error;
        for (path, error) in answers {
            let Some(item) = self.items.iter().find(|i| i.target.path == path) else {
                continue;
            };
            let Some(at) = self.failed.iter().position(|(p, _)| *p == path) else {
                continue;
            };
            match error {
                None => {
                    self.failed.remove(at);
                    self.removed.push(item.id);
                    self.freed += item.size;
                    self.admin_freed += item.size;
                    self.admin_removed += 1;
                }
                Some(message) => {
                    self.failed[at].1 = Failure {
                        message,
                        denied: false,
                        newest: None,
                    }
                }
            }
        }
    }

    /// Enter presses the main button. It never deletes, so where the main
    /// button does, Enter does nothing.
    pub fn enter(&self) -> Option<Answer> {
        match self.stage {
            Stage::Choose => self.acting(Removal::Trash).next().map(|_| Answer::Trash),
            Stage::Done => Some(Answer::Close),
            _ => None,
        }
    }

    /// Escape goes back one step. A removal under way only stops by its
    /// button.
    pub fn escape(&self) -> Option<Answer> {
        match self.stage {
            Stage::Choose | Stage::Done => Some(Answer::Close),
            Stage::Confirm => Some(Answer::Back),
            Stage::ConfirmAdmin => Some(Answer::AdminBack),
            Stage::Removing { .. } | Stage::AdminRemoving => None,
        }
    }

    /// Finished with nothing the dialog has to stay for.
    pub fn quiet(&self) -> bool {
        self.stage == Stage::Done && self.failed.is_empty() && self.admin_error.is_none()
    }

    /// What was done, `None` when nothing was. Only deleting frees space; what
    /// is in the Trash still takes it.
    pub fn removed_text(&self) -> Option<String> {
        let as_user = self.removed.len() - self.admin_removed;
        let mut parts = Vec::new();
        if as_user > 0 {
            let verb = match self.how {
                Removal::Trash => "moved to the Trash",
                Removal::Permanent => "deleted",
            };
            parts.push(format!("{} {verb}", items(as_user as u64)));
        }
        if self.admin_removed > 0 {
            parts.push(format!(
                "{} deleted as administrator",
                items(self.admin_removed as u64)
            ));
        }
        let freed = match self.how {
            Removal::Trash => (self.admin_removed > 0).then_some(self.admin_freed),
            Removal::Permanent => (!self.removed.is_empty()).then_some(self.freed),
        };
        if let Some(freed) = freed {
            parts.push(format!("{} freed", format_size(freed)));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// What went to the Trash, as it was, the last moved first.
    pub fn in_the_trash(&self) -> Vec<(NodeId, Target)> {
        self.trashed
            .iter()
            .rev()
            .filter_map(|&id| {
                let item = self.items.iter().find(|i| i.id == id)?;
                Some((id, item.target.clone()))
            })
            .collect()
    }

    /// Items done so far, and how many will be done in all.
    pub fn progress(&self) -> (usize, usize) {
        (
            self.removed.len() + self.failed.len(),
            self.acting(self.how).count(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(path: &str) -> Target {
        Target {
            path: path.into(),
            dev: 1,
            ino: 2,
            kind: NodeKind::Dir,
            newest: None,
            file: None,
        }
    }

    fn review(paths: &[&str]) -> Review {
        let mounts = MountTable::from_mountinfo("");
        let items = paths
            .iter()
            .enumerate()
            .map(|(i, p)| (i as NodeId + 1, target(p), 10))
            .collect();
        Review::new(items, Path::new("/home/u"), &mounts)
    }

    #[test]
    fn refused_items_are_never_handed_out() {
        let mut r = review(&["/home/u/a", "/home/u", "/home/u/b"]);
        assert!(r.items[1].refused.is_some());
        r.toggle(1);
        assert!(!r.items[1].keep);
        r.go(Removal::Trash);
        let got: Vec<_> = std::iter::from_fn(|| r.take_next())
            .map(|t| t.path)
            .collect();
        assert_eq!(
            got,
            [PathBuf::from("/home/u/a"), PathBuf::from("/home/u/b")]
        );
        assert_eq!(r.stage, Stage::Done);
    }

    #[test]
    fn permanent_waits_for_a_second_yes() {
        let mut r = review(&["/home/u/a"]);
        r.go(Removal::Permanent);
        assert_eq!(r.take_next(), None);
        assert_eq!(r.stage, Stage::Confirm);
        r.back();
        assert_eq!((r.stage.clone(), r.how), (Stage::Choose, Removal::Trash));
        r.go(Removal::Permanent);
        r.confirm();
        assert_eq!(r.take_next().map(|t| t.path), Some("/home/u/a".into()));
    }

    #[test]
    fn unticked_items_stay_and_nothing_starts_with_none_chosen() {
        let mut r = review(&["/home/u/a", "/home/u/b"]);
        r.toggle(0);
        assert_eq!(r.chosen_size(), 10);
        r.toggle(1);
        r.go(Removal::Trash);
        assert_eq!(r.stage, Stage::Choose);
    }

    #[test]
    fn only_items_refused_for_rights_go_to_the_administrator_step() {
        let mut r = review(&["/home/u/a", "/home/u/b", "/home/u/c"]);
        r.go(Removal::Trash);
        let denied = |m: &str| {
            Err(Failure {
                message: m.into(),
                denied: true,
                newest: None,
            })
        };
        let a = r.take_next().unwrap();
        r.finished(&a.path, denied("a: Permission denied"));
        let b = r.take_next().unwrap();
        r.finished(
            &b.path,
            Err("b: it changed since it was chosen".to_string().into()),
        );
        let c = r.take_next().unwrap();
        r.finished(&c.path, denied("c: Permission denied"));
        assert_eq!(r.take_next(), None);

        assert!(
            r.start_admin().is_empty(),
            "nothing runs without the second yes"
        );
        r.ask_admin();
        let sent: Vec<_> = r.start_admin().into_iter().map(|t| t.path).collect();
        assert_eq!(
            sent,
            [PathBuf::from("/home/u/a"), PathBuf::from("/home/u/c")]
        );

        r.admin_finished((
            vec![
                ("/home/u/a".into(), None),
                (
                    "/home/u/c".into(),
                    Some("c: it changed since it was chosen".into()),
                ),
            ],
            None,
        ));
        assert_eq!(r.stage, Stage::Done);
        assert_eq!(
            (r.removed.clone(), r.admin_removed, r.freed),
            (vec![1], 1, 10)
        );
        assert_eq!(r.failed.len(), 2);
        assert_eq!(r.denied().count(), 0, "a second try is not offered");
    }

    #[test]
    fn what_is_in_a_trash_is_never_moved_there_only_deleted() {
        let paths = ["/mnt/d/.Trash-1000", "/home/u/a"];
        let mut r = review(&paths);
        assert_eq!((r.items[0].in_trash, r.items[0].is_trash), (true, true));
        assert_eq!((r.items[1].in_trash, r.items[1].is_trash), (false, false));
        assert_eq!(r.acting(Removal::Trash).count(), 1);
        assert_eq!(r.acting(Removal::Permanent).count(), 2);
        r.go(Removal::Trash);
        let got: Vec<_> = std::iter::from_fn(|| r.take_next())
            .map(|t| t.path)
            .collect();
        assert_eq!(got, [PathBuf::from("/home/u/a")]);
        assert_eq!(r.progress(), (0, 1));

        let mut only = review(&paths[..1]);
        only.go(Removal::Trash);
        assert_eq!(only.stage, Stage::Choose, "nothing to move");
        only.go(Removal::Permanent);
        assert_eq!(only.stage, Stage::Confirm);
    }

    #[test]
    fn what_the_helper_may_not_delete_is_not_offered_to_it() {
        let mut r = review(&["/var/tmp/theirs", "/var/lib/theirs"]);
        r.go(Removal::Permanent);
        r.confirm();
        while let Some(t) = r.take_next() {
            let message = "Permission denied".to_string();
            r.finished(
                &t.path,
                Err(Failure {
                    message,
                    denied: true,
                    newest: None,
                }),
            );
        }
        let offered: Vec<_> = r.denied().map(|i| i.target.path.clone()).collect();
        assert_eq!(offered, [PathBuf::from("/var/tmp/theirs")]);
    }

    #[test]
    fn an_item_removed_in_part_is_handed_to_the_helper_with_its_new_date() {
        let mut r = review(&["/home/u/a"]);
        r.items[0].target.newest = Some(5);
        r.go(Removal::Permanent);
        r.confirm();
        let t = r.take_next().unwrap();
        let failure = Failure {
            message: "Permission denied".into(),
            denied: true,
            newest: Some(9),
        };
        r.finished(&t.path, Err(failure));
        assert_eq!(r.take_next(), None);
        r.ask_admin();
        assert_eq!(r.start_admin()[0].newest, Some(9));
    }

    #[test]
    fn a_canceled_password_prompt_leaves_the_failures_as_they_were() {
        let mut r = review(&["/home/u/a"]);
        r.go(Removal::Permanent);
        r.confirm();
        let a = r.take_next().unwrap();
        r.finished(
            &a.path,
            Err(Failure {
                message: "a: Permission denied".into(),
                denied: true,
                newest: None,
            }),
        );
        r.take_next();
        r.ask_admin();
        r.start_admin();
        r.admin_finished((Vec::new(), Some("Not authorized".into())));
        assert_eq!(
            (r.stage.clone(), r.admin_error.as_deref()),
            (Stage::Done, Some("Not authorized"))
        );
        assert_eq!(r.denied().count(), 1, "it can be tried again");
    }

    #[test]
    fn a_helper_that_stops_partway_still_counts_what_it_deleted() {
        let mut r = review(&["/home/u/a", "/home/u/b"]);
        r.go(Removal::Permanent);
        r.confirm();
        while let Some(t) = r.take_next() {
            let message = format!("{}: Permission denied", t.path.display());
            r.finished(
                &t.path,
                Err(Failure {
                    message,
                    denied: true,
                    newest: None,
                }),
            );
        }
        r.ask_admin();
        r.start_admin();
        r.admin_finished((
            vec![("/home/u/a".into(), None)],
            Some("The administrator step failed: it ended early".into()),
        ));
        assert_eq!((r.removed.clone(), r.admin_removed), (vec![1], 1));
        assert!(r.admin_error.is_some());
        let left: Vec<_> = r.denied().map(|i| i.target.path.clone()).collect();
        assert_eq!(
            left,
            [PathBuf::from("/home/u/b")],
            "the rest can be tried again"
        );
    }

    #[test]
    fn enter_presses_the_main_button_and_never_one_that_deletes() {
        let mut r = review(&["/home/u/a"]);
        assert_eq!(r.enter(), Some(Answer::Trash));
        r.toggle(0);
        assert_eq!(r.enter(), None, "nothing chosen");
        r.toggle(0);
        r.go(Removal::Permanent);
        assert_eq!(r.enter(), None, "the second yes");
        r.back();
        r.go(Removal::Trash);
        assert_eq!(r.enter(), None, "under way");
        let a = r.take_next().unwrap();
        r.finished(
            &a.path,
            Err(Failure {
                message: "a: Permission denied".into(),
                denied: true,
                newest: None,
            }),
        );
        r.take_next();
        assert_eq!(r.enter(), Some(Answer::Close));
        r.ask_admin();
        assert_eq!(r.enter(), None, "deleting as administrator");

        let only = review(&["/mnt/d/.Trash-1000"]);
        assert_eq!(only.enter(), None, "only permanent removal is left");
    }

    #[test]
    fn escape_goes_back_one_step() {
        let mut r = review(&["/home/u/a"]);
        assert_eq!(r.escape(), Some(Answer::Close));
        r.go(Removal::Permanent);
        assert_eq!(r.escape(), Some(Answer::Back));
        r.confirm();
        assert_eq!(r.escape(), None, "under way");
        let a = r.take_next().unwrap();
        r.finished(
            &a.path,
            Err(Failure {
                message: "a: Permission denied".into(),
                denied: true,
                newest: None,
            }),
        );
        r.take_next();
        assert_eq!(r.escape(), Some(Answer::Close));
        r.ask_admin();
        assert_eq!(r.escape(), Some(Answer::AdminBack));
        r.start_admin();
        assert_eq!(r.escape(), None, "waiting for the password");
    }

    #[test]
    fn a_clean_move_to_the_trash_needs_no_window_and_frees_nothing() {
        let mut r = review(&["/home/u/a", "/home/u/b"]);
        r.go(Removal::Trash);
        while let Some(t) = r.take_next() {
            r.finished(&t.path, Ok(()));
        }
        assert!(r.quiet());
        assert_eq!(r.removed_text().unwrap(), "2 items moved to the Trash");
        let back: Vec<_> = r
            .in_the_trash()
            .into_iter()
            .map(|(id, t)| (id, t.path))
            .collect();
        assert_eq!(
            back,
            [(2, PathBuf::from("/home/u/b")), (1, "/home/u/a".into())]
        );
    }

    #[test]
    fn deleting_says_what_it_freed_and_offers_nothing_back() {
        let mut r = review(&["/home/u/a"]);
        r.go(Removal::Permanent);
        r.confirm();
        let a = r.take_next().unwrap();
        r.finished(&a.path, Ok(()));
        r.take_next();
        assert!(r.quiet());
        assert_eq!(r.removed_text().unwrap(), "1 item deleted, 10 B freed");
        assert!(r.in_the_trash().is_empty());
    }

    #[test]
    fn a_failure_keeps_the_window_and_the_rest_can_still_come_back() {
        let mut r = review(&["/home/u/a", "/home/u/b", "/home/u/c"]);
        r.go(Removal::Trash);
        let a = r.take_next().unwrap();
        r.finished(&a.path, Ok(()));
        let denied = |r: &mut Review| {
            let t = r.take_next().unwrap();
            r.finished(
                &t.path,
                Err(Failure {
                    message: "Permission denied".into(),
                    denied: true,
                    newest: None,
                }),
            );
        };
        denied(&mut r);
        denied(&mut r);
        r.take_next();
        assert!(!r.quiet());
        r.ask_admin();
        r.start_admin();
        r.admin_finished((vec![("/home/u/b".into(), None)], None));
        assert!(!r.quiet(), "c is still there");
        assert_eq!(
            r.removed_text().unwrap(),
            "1 item moved to the Trash, 1 item deleted as administrator, 10 B freed"
        );
        assert_eq!(r.in_the_trash().len(), 1, "not what was deleted");
    }

    #[test]
    fn an_administrator_step_that_did_not_run_keeps_the_window() {
        let mut r = review(&["/home/u/a"]);
        r.go(Removal::Trash);
        let a = r.take_next().unwrap();
        r.finished(&a.path, Ok(()));
        r.take_next();
        r.admin_error = Some("Not authorized".into());
        assert!(!r.quiet());
    }

    #[test]
    fn stop_ends_after_the_current_item_and_results_add_up() {
        let mut r = review(&["/home/u/a", "/home/u/b", "/home/u/c"]);
        r.go(Removal::Trash);
        let a = r.take_next().unwrap();
        r.finished(&a.path, Ok(()));
        let b = r.take_next().unwrap();
        r.stopping = true;
        r.finished(&b.path, Err("busy".to_string().into()));
        assert_eq!(r.take_next(), None);
        assert_eq!(
            (r.removed.clone(), r.freed, r.failed.len()),
            (vec![1], 10, 1)
        );
        assert_eq!(r.progress(), (2, 3));
    }
}
