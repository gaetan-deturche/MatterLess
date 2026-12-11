//! The caret's blink.
//!
//! A text box with the keyboard blinks its caret, so a reader can see at a
//! glance where what they type will go; solid, it was one thin line among the
//! window's others. Only while the window has the keyboard: a window in the
//! background holds its caret still, as it did before.
//!
//! Per thread, because the window is one thread and the tests are many: kept
//! in one place rather than in every box, since what restarts it -- a key, a
//! click -- arrives at the window and not at the box.

use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    /// When the caret last moved, which is when it shows solid from.
    static FROM: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Whether the window has the keyboard.
    static ACTIVE: Cell<bool> = const { Cell::new(true) };
    /// Whether a caret was drawn in the frame just built: no caret on screen
    /// is no reason to wake the window.
    static DRAWN: Cell<bool> = const { Cell::new(false) };
    /// What the last caret drawn was: shown or gone.
    static LAST: Cell<bool> = const { Cell::new(true) };
}

/// How long the caret shows, and then how long it is gone: the system's own
/// setting. `None` when the reader has turned blinking off.
fn period() -> Option<Duration> {
    #[cfg(windows)]
    {
        // SAFETY: takes nothing and reads a system setting.
        let millis = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCaretBlinkTime() };
        // `INFINITE` for "do not blink", zero when it could not be read.
        match millis {
            u32::MAX => None,
            0 => Some(Duration::from_millis(530)),
            millis => Some(Duration::from_millis(u64::from(millis))),
        }
    }
    #[cfg(not(windows))]
    Some(Duration::from_millis(530))
}

/// The caret moved, or the reader did something: shown solid again, so it is
/// never missing under a key being typed.
pub fn restart(now: Instant) {
    FROM.with(|from| from.set(Some(now)));
}

/// The window gained or lost the keyboard.
pub fn window(active: bool, now: Instant) {
    ACTIVE.with(|held| held.set(active));
    restart(now);
}

/// A frame is being built: nothing has drawn a caret in it yet.
pub fn frame() {
    DRAWN.with(|drawn| drawn.set(false));
}

/// Whether a box with the keyboard draws its caret now.
pub fn shown(now: Instant) -> bool {
    DRAWN.with(|drawn| drawn.set(true));
    let shown = phase(now);
    LAST.with(|last| last.set(shown));
    shown
}

fn phase(now: Instant) -> bool {
    let (Some(period), true) = (period(), ACTIVE.with(Cell::get)) else {
        return true;
    };
    let from = FROM.with(Cell::get).unwrap_or(now);
    let into = now.saturating_duration_since(from);
    (into.as_millis() / period.as_millis().max(1)).is_multiple_of(2)
}

/// Whether the caret on screen is no longer what it should be: time to draw.
pub fn due(now: Instant) -> bool {
    DRAWN.with(Cell::get) && LAST.with(Cell::get) != phase(now)
}

/// When the caret next shows or hides, while one is on screen and blinking.
pub fn next(now: Instant) -> Option<Instant> {
    if !DRAWN.with(Cell::get) || !ACTIVE.with(Cell::get) {
        return None;
    }
    let period = period()?.as_millis().max(1);
    let from = FROM.with(Cell::get).unwrap_or(now);
    let into = now.saturating_duration_since(from).as_millis();
    let wait = period - into % period;
    Some(now + Duration::from_millis(wait as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shown, then gone, then shown, each for the system's period; solid
    /// again on the next key, and still while the window is in the
    /// background.
    #[test]
    fn the_caret_blinks_only_while_the_window_has_the_keyboard() {
        let Some(period) = period() else {
            return;
        };
        let start = Instant::now();
        window(true, start);
        frame();
        assert!(shown(start), "not shown as the caret arrives");
        assert!(!shown(start + period + period / 2), "never hidden");
        assert!(shown(start + period * 2 + period / 2), "not shown again");
        assert_eq!(next(start + period / 2), Some(start + period));
        // Last drawn shown: not due while it should show, due once gone.
        assert!(!due(start + period * 2 + period * 3 / 4));
        assert!(due(start + period * 3 + period / 2));

        // A key: solid at once.
        restart(start + period + period / 2);
        assert!(shown(start + period + period / 2));

        // Behind another window: held, and nothing to wake for.
        window(false, start);
        assert!(shown(start + period + period / 2));
        assert_eq!(next(start), None);

        // No caret drawn: nothing to wake for either.
        window(true, start);
        frame();
        assert_eq!(next(start), None);
    }
}
