//! Ending the process.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static UNFINISHED: AtomicUsize = AtomicUsize::new(0);

/// Work that the process must not end in the middle of: a removal, or a save. Held for as long as the work runs.
pub struct Unfinished(&'static AtomicUsize);

impl Unfinished {
    pub fn start() -> Unfinished {
        Unfinished::on(&UNFINISHED)
    }

    fn on(count: &'static AtomicUsize) -> Unfinished {
        count.fetch_add(1, Ordering::SeqCst);
        Unfinished(count)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// True when no such work is running.
pub fn idle() -> bool {
    UNFINISHED.load(Ordering::SeqCst) == 0
}

fn wait_for(count: &AtomicUsize) {
    while count.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Ends the process once the unfinished work is done. Closing the toolkit's event loop instead frees the Wayland
/// connection while the toolkit's own Wayland thread may still be destroying its popups and cursors on it, which
/// crashes.
pub fn leave() -> ! {
    wait_for(&UNFINISHED);
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_ends_only_when_the_last_work_is_done() {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let first = Unfinished::on(&COUNT);
        let second = Unfinished::on(&COUNT);
        let waiter = std::thread::spawn(|| wait_for(&COUNT));
        drop(first);
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waiter.is_finished());
        drop(second);
        waiter.join().unwrap();
    }
}
