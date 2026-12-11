//! A turn of the wheel, given over a few frames instead of all at once.
//!
//! A notch used to arrive as one jump: the conversation was sixty pixels
//! further on between one frame and the next, and the eye has nothing to
//! follow across the gap. Every other client eases the same distance in over
//! about a sixth of a second, which is short enough to feel immediate and long
//! enough that the text appears to travel rather than teleport.
//!
//! What is eased is the *delivery*, not the panels. Which panel a turn belongs
//! to is decided by the pointer, and that decision already exists -- so this
//! hands the same routing a slice of the distance each frame and nothing
//! downstream knows the difference.

/// How quickly what is left arrives: about two thirds of it in this long.
///
/// A share of the rest per frame rather than a curve per notch. The curve
/// restarted on every notch, and a free-spinning wheel sends them faster than
/// frames: each frame met a curve a millisecond old, handed over a few per
/// cent, and the backlog grew until the wheel stopped and it all arrived at
/// once.
pub const PACE: std::time::Duration = std::time::Duration::from_millis(43);

/// Under this, what is left is handed over whole and the glide stops.
const SETTLED: f32 = 0.5;

/// A distance still to be travelled.
#[derive(Debug, Default)]
pub struct Glide {
    /// What has not gone out yet.
    left: f32,
    /// When the last share went out, or the turn began.
    since: Option<std::time::Instant>,
}

impl Glide {
    /// Adds a turn of the wheel to whatever is still travelling.
    pub fn push(&mut self, by: f32, now: std::time::Instant) {
        self.left += by;
        self.since.get_or_insert(now);
    }

    /// Whether there is still distance to hand over.
    pub fn travelling(&self) -> bool {
        self.since.is_some()
    }

    /// How much to scroll by on this frame, and nothing once it has arrived.
    ///
    /// A share of what is left that grows with the time since the last
    /// frame, so the pace is the same at any frame rate and any rate of
    /// notches.
    pub fn taken(&mut self, now: std::time::Instant) -> f32 {
        let Some(since) = self.since else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(since).as_secs_f32();
        let mut step = self.left * (1.0 - (-elapsed / PACE.as_secs_f32()).exp());
        self.left -= step;
        self.since = Some(now);
        if self.left.abs() < SETTLED {
            step += self.left;
            self.left = 0.0;
            self.since = None;
        }
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Every pixel asked for arrives, and none twice.
    #[test]
    fn the_whole_distance_is_delivered_and_no_more() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push(120.0, start);
        let mut total = 0.0;
        for frame in 0..=60 {
            total += glide.taken(start + Duration::from_millis(frame * 10));
        }
        assert!(
            (total - 120.0).abs() < 0.001,
            "delivered {total} of a 120 pixel turn"
        );
        assert!(!glide.travelling(), "still going after it arrived");
    }

    /// And it only ever moves one way.
    #[test]
    fn it_never_goes_backwards() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push(90.0, start);
        for frame in 0..=16 {
            let step = glide.taken(start + Duration::from_millis(frame * 10));
            assert!(step >= -0.001, "a step of {step} on frame {frame}");
        }
    }

    /// A second notch part way through carries the first one's remainder.
    ///
    /// Dropping it is how a fast series of turns ends up short of where the
    /// wheel was actually turned to.
    #[test]
    fn a_turn_during_a_turn_keeps_what_was_left() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push(100.0, start);
        let mut total = glide.taken(start + Duration::from_millis(40));
        glide.push(100.0, start + Duration::from_millis(40));
        for frame in 0..=60 {
            total += glide.taken(start + Duration::from_millis(40 + frame * 10));
        }
        assert!(
            (total - 200.0).abs() < 0.001,
            "delivered {total} of two 100 pixel turns"
        );
    }

    /// It answers the wheel at once, and settles rather than stops.
    #[test]
    fn it_starts_at_speed_and_settles() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push(100.0, start);
        let first = glide.taken(start + Duration::from_millis(16));
        assert!(first > 25.0, "only {first} of 100 on the first frame");
        let mut last = first;
        for frame in 2..=8 {
            let step = glide.taken(start + Duration::from_millis(frame * 16));
            assert!(step < last, "a step of {step} after {last}");
            last = step;
        }
    }

    /// A free-spinning wheel keeps pace with itself: notches every two
    /// milliseconds, frames every sixteen. Restarting a curve per notch
    /// handed over a few per cent a frame, and the rest arrived in one jump
    /// when the wheel stopped.
    #[test]
    fn a_wheel_that_spins_freely_is_followed_as_it_spins() {
        let start = Instant::now();
        let mut glide = Glide::default();
        let mut pushed = 0.0;
        let mut delivered = 0.0;
        for tick in 1..=500u64 {
            let now = start + Duration::from_millis(tick * 2);
            glide.push(10.0, now);
            pushed += 10.0;
            if tick % 8 == 0 {
                delivered += glide.taken(now);
            }
        }
        assert!(
            delivered > pushed * 0.9,
            "{delivered} of {pushed} delivered while the wheel spun"
        );
    }

    /// Nothing to give when nothing was asked for.
    #[test]
    fn a_glide_nobody_started_hands_over_nothing() {
        let mut glide = Glide::default();
        assert_eq!(glide.taken(Instant::now()), 0.0);
        assert!(!glide.travelling());
    }
}
