//! Pictures with more than one frame in them.
//!
//! A custom emoji is a picture the server keeps, and some of them move: the
//! ones a team makes out of a looping GIF, which every other client plays and
//! this one drew as whatever the first frame happened to be -- a hand halfway
//! through a wave, a pair of hands not yet clapping.
//!
//! What moves is the *picture*, not the layout. A frame is the same size as
//! the one before it and goes into the same slot in the atlas, so nothing
//! above this knows the difference: the painter still emits one image piece
//! under one key, and the row it sits in is the height it always was.
//!
//! The clock is the reader's, not the server's. Frames are played from the
//! moment the picture arrived, looping, and are only advanced while the window
//! is being looked at -- a conversation left open behind an editor should cost
//! nothing at all.

use std::time::{Duration, Instant};

/// A delay shorter than this is not a delay at all.
///
/// A GIF's is stored in hundredths of a second and a great many of them say
/// zero, meaning "as fast as the machine can", which in 1995 meant something
/// reasonable and today means a strobe. Every browser reads a delay under two
/// hundredths as an unset one and plays it at a tenth of a second instead;
/// this follows them, so a loop runs here at the speed it runs everywhere
/// else.
const FLOOR: Duration = Duration::from_millis(20);
const WHEN_UNSAID: Duration = Duration::from_millis(100);

fn steady(delay: Duration) -> Duration {
    match delay < FLOOR {
        true => WHEN_UNSAID,
        false => delay,
    }
}

/// How much room all the moving pictures may take between them.
///
/// An emoji is small -- sixty-four pixels square is sixteen kilobytes a frame
/// -- but a long loop is a hundred frames, and a channel full of them would
/// otherwise be held in memory for as long as the window is open.
const ROOM: usize = 32 * 1024 * 1024;

/// Drawn this recently, a picture is on screen and is not dropped for room.
const ON_SCREEN: Duration = Duration::from_secs(2);

/// One picture that moves, and where in its loop it is.
#[derive(Debug)]
pub struct Reel {
    /// Every frame, straight RGBA, at the size the atlas holds.
    frames: Vec<Vec<u8>>,
    /// How long each of them lasts.
    delays: Vec<Duration>,
    pub width: u32,
    pub height: u32,
    /// When the loop started, which is when the picture arrived.
    began: Instant,
    /// Which frame is in the atlas now, so a frame is uploaded once rather
    /// than on every pass.
    shown: usize,
    /// When it was last drawn, for deciding what to drop.
    seen: Instant,
    /// How far into the loop it was stopped, while it is: the viewer plays a
    /// GIF the way it plays a video, and a paused one holds its frame.
    paused: Option<Duration>,
}

impl Reel {
    pub fn new(width: u32, height: u32, frames: Vec<(Vec<u8>, Duration)>, now: Instant) -> Self {
        let (frames, delays) = frames
            .into_iter()
            .map(|(pixels, delay)| (pixels, steady(delay)))
            .unzip();
        Self {
            frames,
            delays,
            width,
            height,
            began: now,
            // Nothing is in the atlas yet; the first pass puts the frame the
            // clock asks for, which for a picture that has just arrived is
            // the first one.
            shown: usize::MAX,
            seen: now,
            paused: None,
        }
    }

    /// How long the whole loop takes.
    pub fn length(&self) -> Duration {
        self.round()
    }

    /// How far into the loop it is.
    pub fn position(&self, now: Instant) -> Duration {
        let round = self.round();
        if round.is_zero() {
            return Duration::ZERO;
        }
        if let Some(held) = self.paused {
            return held;
        }
        let into = now.saturating_duration_since(self.began).as_nanos() % round.as_nanos();
        Duration::from_nanos(into.min(u128::from(u64::MAX)) as u64)
    }

    pub fn playing(&self) -> bool {
        self.paused.is_none()
    }

    /// Stops it where it is, or starts it again from there.
    pub fn toggle(&mut self, now: Instant) {
        match self.paused.take() {
            // Carried on from the frame it was held on.
            Some(held) => self.began = now.checked_sub(held).unwrap_or(now),
            None => self.paused = Some(self.position(now)),
        }
    }

    /// Goes to this far through the loop, from nothing to one, playing or
    /// paused as it was.
    pub fn seek(&mut self, fraction: f64, now: Instant) {
        let to = self.round().mul_f64(fraction.clamp(0.0, 1.0));
        // Never the very end, which is the start of the next time round.
        let to = to.min(self.round().saturating_sub(Duration::from_nanos(1)));
        self.go_to(to, now);
    }

    /// One frame on, or back, and paused there: at the start of that frame,
    /// going round the loop at either end.
    pub fn step(&mut self, by: i32, now: Instant) {
        if self.frames.is_empty() {
            return;
        }
        let count = self.frames.len() as i64;
        let from = self.at(now) as i64;
        let to = (from + i64::from(by)).rem_euclid(count) as usize;
        let start = self.delays[..to].iter().sum();
        self.paused = Some(start);
    }

    fn go_to(&mut self, to: Duration, now: Instant) {
        match self.paused {
            Some(_) => self.paused = Some(to),
            None => self.began = now.checked_sub(to).unwrap_or(now),
        }
    }

    /// How long the whole loop takes.
    fn round(&self) -> Duration {
        self.delays.iter().sum()
    }

    /// Which frame belongs to `now`.
    fn at(&self, now: Instant) -> usize {
        let round = self.round();
        if round.is_zero() || self.frames.is_empty() {
            return 0;
        }
        // Modulo the loop, so a picture that has been on screen for an hour
        // is on the same frame as one that arrived a moment ago.
        let mut into = self.position(now).as_nanos();
        for (at, delay) in self.delays.iter().enumerate() {
            let delay = delay.as_nanos();
            if into < delay {
                return at;
            }
            into -= delay;
        }
        self.frames.len() - 1
    }

    /// When the frame after the one showing is due.
    fn next(&self, now: Instant) -> Option<Instant> {
        let round = self.round();
        // A paused one has no next frame until somebody asks for one.
        if round.is_zero() || self.frames.len() < 2 || self.paused.is_some() {
            return None;
        }
        let round = round.as_nanos();
        let into = now.saturating_duration_since(self.began).as_nanos() % round;
        let mut edge = 0u128;
        for delay in &self.delays {
            edge += delay.as_nanos();
            if edge > into {
                let left = edge - into;
                return Some(now + Duration::from_nanos(left.min(u128::from(u64::MAX)) as u64));
            }
        }
        None
    }

    fn bytes(&self) -> usize {
        self.frames.iter().map(Vec::len).sum()
    }
}

/// How many frames a played picture is decoded ahead of the one showing.
pub const AHEAD: usize = 2;

/// How soon to look again for a frame its thread has not finished.
const BEHIND: Duration = Duration::from_millis(5);

/// A picture too long to hold decoded, played from the thread every such
/// picture shares, which decodes it a few frames ahead of the one showing.
///
/// A GIF in a message. Held whole, a screen recording was hundreds of
/// megabytes, and the frames dropped to fit it played at a few a second. The
/// viewer still holds every frame: stepping and seeking have to be instant.
///
/// Each frame lasts its delay from when it went up, so a thread that falls
/// behind slows the picture rather than skipping through it.
#[derive(Debug)]
pub struct Stream {
    frames: std::sync::mpsc::Receiver<(Vec<u8>, Duration)>,
    /// Tells the thread there is room for another frame, or that this one is
    /// let go: it sleeps until one or the other.
    nudge: std::sync::mpsc::Sender<()>,
    /// The next frame, taken off the thread to see whether there is one.
    waiting: std::cell::RefCell<Option<(Vec<u8>, Duration)>>,
    pub width: u32,
    pub height: u32,
    /// The file the thread is decoding, which it holds.
    file: usize,
    /// When the frame showing is over. `None` before the first.
    until: Option<Instant>,
    /// The thread has stopped: the file could not be read again.
    over: std::cell::Cell<bool>,
    seen: Instant,
}

impl Stream {
    pub fn new(
        width: u32,
        height: u32,
        frames: std::sync::mpsc::Receiver<(Vec<u8>, Duration)>,
        nudge: std::sync::mpsc::Sender<()>,
        file: usize,
        now: Instant,
    ) -> Self {
        Self {
            frames,
            nudge,
            waiting: Default::default(),
            width,
            height,
            file,
            until: None,
            over: Default::default(),
            seen: now,
        }
    }

    /// Whether the next frame has been decoded.
    fn ready(&self) -> bool {
        let mut waiting = self.waiting.borrow_mut();
        if waiting.is_none() && !self.over.get() {
            match self.frames.try_recv() {
                Ok(frame) => {
                    *waiting = Some(frame);
                    let _ = self.nudge.send(());
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.over.set(true),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        waiting.is_some()
    }

    fn due(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    /// The next frame, once the one showing is over and it has been decoded.
    fn take(&mut self, now: Instant) -> Option<Vec<u8>> {
        if !self.due(now) || !self.ready() {
            return None;
        }
        let (pixels, delay) = self.waiting.get_mut().take()?;
        let delay = steady(delay);
        // From when it was due, so a late look does not slow the loop -- but
        // not after a spell off screen, which is not caught up on.
        let from = match self.until {
            Some(until) if now.saturating_duration_since(until) < delay => until,
            _ => now,
        };
        self.until = Some(from + delay);
        Some(pixels)
    }

    fn overdue(&self, now: Instant) -> bool {
        self.due(now) && self.ready()
    }

    fn next(&self, now: Instant) -> Option<Instant> {
        if let Some(until) = self.until.filter(|until| *until > now) {
            return Some(until);
        }
        let ready = self.ready();
        if self.over.get() {
            return None;
        }
        Some(match ready {
            true => now,
            false => now + BEHIND,
        })
    }

    fn bytes(&self) -> usize {
        // The frames queued, the one the thread holds for room, and the one
        // waiting here.
        self.width as usize * self.height as usize * 4 * (AHEAD + 2) + self.file
    }
}

impl Drop for Stream {
    /// Lets go of the frames before saying so, or the thread would wake to a
    /// queue still held and go back to sleep with the file.
    fn drop(&mut self) {
        let (_, gone) = std::sync::mpsc::sync_channel(0);
        drop(std::mem::replace(&mut self.frames, gone));
        let _ = self.nudge.send(());
    }
}

/// One picture that moves, held whole or played as it is decoded.
#[derive(Debug)]
enum Mover {
    Held(Reel),
    Played(Stream),
}

impl Mover {
    fn seen(&self) -> Instant {
        match self {
            Mover::Held(reel) => reel.seen,
            Mover::Played(stream) => stream.seen,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Mover::Held(reel) => reel.bytes(),
            Mover::Played(stream) => stream.bytes(),
        }
    }

    fn overdue(&self, now: Instant) -> bool {
        match self {
            Mover::Held(reel) => reel.at(now) != reel.shown,
            Mover::Played(stream) => stream.overdue(now),
        }
    }

    fn next(&self, now: Instant) -> Option<Instant> {
        match self {
            Mover::Held(reel) => reel.next(now),
            Mover::Played(stream) => stream.next(now),
        }
    }
}

/// Every picture that moves, by the key it is drawn under.
#[derive(Debug, Default)]
pub struct Moving {
    reels: std::collections::HashMap<String, Mover>,
    /// Dropped for room, and not yet asked for again.
    dropped: Vec<String>,
}

impl Moving {
    /// Takes a picture that moves, replacing whatever was under that key.
    ///
    /// Drops the least recently drawn ones when there is no room left, but
    /// never one on screen. A picture dropped stops on the frame it was left
    /// on, so it is asked for again when it is next drawn: left still, an
    /// emoji in a window open all day stopped moving for good.
    pub fn keep(&mut self, key: &str, reel: Reel) {
        self.put(key, Mover::Held(reel));
    }

    /// Takes a picture played as it is decoded, as `keep` takes one held.
    pub fn play(&mut self, key: &str, stream: Stream) {
        self.put(key, Mover::Played(stream));
    }

    fn put(&mut self, key: &str, mover: Mover) {
        self.reels.insert(key.to_string(), mover);
        self.dropped.retain(|dropped| dropped != key);
        let now = Instant::now();
        while self.reels.values().map(Mover::bytes).sum::<usize>() > ROOM {
            let Some(oldest) = self
                .reels
                .iter()
                .filter(|(held, mover)| {
                    held.as_str() != key && now.duration_since(mover.seen()) > ON_SCREEN
                })
                .min_by_key(|(_, mover)| mover.seen())
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.reels.remove(&oldest);
            if !self.dropped.contains(&oldest) {
                self.dropped.push(oldest);
            }
        }
    }

    /// The pictures dropped for room that are being drawn again, to be asked
    /// for again. Only those: one merely wanted -- the picker's whole grid,
    /// kept after it closed -- was asked for, decoded, dropped for room and
    /// asked for again, forever, reading the disk at 37 MB a second.
    pub fn dropped(&mut self, drawn: impl Fn(&str) -> bool) -> Vec<String> {
        let (again, still): (Vec<String>, Vec<String>) = std::mem::take(&mut self.dropped)
            .into_iter()
            .partition(|key| drawn(key));
        self.dropped = still;
        again
    }

    pub fn holds(&self, key: &str) -> bool {
        self.reels.contains_key(key)
    }

    /// One of them, to be played, paused or moved through.
    pub fn reel(&self, key: &str) -> Option<&Reel> {
        match self.reels.get(key) {
            Some(Mover::Held(reel)) => Some(reel),
            _ => None,
        }
    }

    pub fn reel_mut(&mut self, key: &str) -> Option<&mut Reel> {
        match self.reels.get_mut(key) {
            Some(Mover::Held(reel)) => Some(reel),
            _ => None,
        }
    }

    pub fn len(&self) -> usize {
        self.reels.len()
    }

    pub fn is_empty(&self) -> bool {
        self.reels.is_empty()
    }

    /// The frames that have come due, for whichever keys are still being
    /// drawn.
    ///
    /// `drawn` answers whether a key is on screen, which is the atlas's to
    /// say: a picture nobody is looking at must not cost an upload a frame.
    /// Marks what it hands over as seen, so what gets dropped under pressure
    /// is what nobody is looking at.
    pub fn due(
        &mut self,
        now: Instant,
        drawn: impl Fn(&str) -> bool,
    ) -> Vec<(String, u32, u32, Vec<u8>)> {
        let mut ready = Vec::new();
        for (key, mover) in &mut self.reels {
            if !drawn(key) {
                continue;
            }
            let reel = match mover {
                Mover::Held(reel) => reel,
                Mover::Played(stream) => {
                    stream.seen = now;
                    if let Some(frame) = stream.take(now) {
                        ready.push((key.clone(), stream.width, stream.height, frame));
                    }
                    continue;
                }
            };
            reel.seen = now;
            let want = reel.at(now);
            if want == reel.shown {
                continue;
            }
            let Some(frame) = reel.frames.get(want) else {
                continue;
            };
            reel.shown = want;
            ready.push((key.clone(), reel.width, reel.height, frame.clone()));
        }
        ready
    }

    /// Whether anything on screen is showing a frame that is no longer the
    /// right one.
    ///
    /// The question `wakes` cannot answer. `wakes` says when the frame showing
    /// runs out, so at the moment it fires the answer is the end of the *next*
    /// frame -- another tenth of a second away. A window that asked "is one due
    /// yet?" by comparing that against the clock was told no every single time:
    /// it woke on the timer, found nothing to do, and went back to sleep
    /// without drawing. The loop then only advanced when something else caused
    /// a frame, which is a pointer moving across the window.
    pub fn overdue(&self, now: Instant, drawn: impl Fn(&str) -> bool) -> bool {
        self.reels
            .iter()
            .any(|(key, mover)| drawn(key) && mover.overdue(now))
    }

    /// When the window next has to wake to keep something moving.
    ///
    /// `None` when nothing is moving, which is the ordinary case: the window
    /// then waits for something to happen rather than for a clock.
    pub fn wakes(&self, now: Instant, drawn: impl Fn(&str) -> bool) -> Option<Instant> {
        self.reels
            .iter()
            .filter(|(key, _)| drawn(key))
            .filter_map(|(_, mover)| mover.next(now))
            .min()
    }
}

#[cfg(test)]
mod played {
    use super::*;

    fn played(now: Instant) -> (std::sync::mpsc::SyncSender<(Vec<u8>, Duration)>, Stream) {
        let (into, frames) = std::sync::mpsc::sync_channel(AHEAD);
        let (nudge, _) = std::sync::mpsc::channel();
        (into, Stream::new(4, 4, frames, nudge, 0, now))
    }

    /// The shared thread is told when a frame is taken, which is room for
    /// the next, and when a picture is let go, after its queue is.
    #[test]
    fn the_thread_hears_of_room_and_of_letting_go() {
        let now = Instant::now();
        let (into, frames) = std::sync::mpsc::sync_channel(AHEAD);
        let (nudge, nudged) = std::sync::mpsc::channel();
        let mut stream = Stream::new(4, 4, frames, nudge, 0, now);
        into.send((vec![1; 64], Duration::from_millis(100)))
            .unwrap();
        assert!(nudged.try_recv().is_err(), "nothing taken yet");
        assert_eq!(stream.take(now), Some(vec![1; 64]));
        assert!(nudged.try_recv().is_ok(), "room for another");
        drop(stream);
        assert!(nudged.try_recv().is_ok(), "let go");
        assert!(matches!(
            into.try_send((vec![2; 64], Duration::ZERO)),
            Err(std::sync::mpsc::TrySendError::Disconnected(_))
        ));
    }

    /// Each frame lasts its delay from when it went up, and none goes up
    /// before it has been decoded.
    #[test]
    fn a_played_frame_lasts_its_delay() {
        let now = Instant::now();
        let (into, mut stream) = played(now);
        assert!(!stream.overdue(now), "nothing decoded yet");
        assert_eq!(
            stream.next(now),
            Some(now + BEHIND),
            "so it looks again soon"
        );
        into.send((vec![1; 64], Duration::from_millis(100)))
            .unwrap();
        into.send((vec![2; 64], Duration::from_millis(100)))
            .unwrap();
        assert!(stream.overdue(now));
        assert_eq!(stream.take(now), Some(vec![1; 64]));
        assert_eq!(stream.take(now + Duration::from_millis(50)), None);
        assert_eq!(stream.next(now), Some(now + Duration::from_millis(100)));
        let late = now + Duration::from_millis(110);
        assert_eq!(stream.take(late), Some(vec![2; 64]));
        // Timed from when it was due, so a late look does not slow the loop.
        assert_eq!(stream.until, Some(now + Duration::from_millis(200)));
    }

    /// A thread that has stopped asks for nothing more.
    #[test]
    fn a_stopped_thread_stops_the_wakes() {
        let now = Instant::now();
        let (into, stream) = played(now);
        drop(into);
        assert!(!stream.overdue(now));
        assert_eq!(stream.next(now), None);
    }

    /// Played pictures go through `Moving` like held ones, only while drawn,
    /// and have nothing to seek through.
    #[test]
    fn a_played_picture_moves_only_while_drawn() {
        let now = Instant::now();
        let (into, stream) = played(now);
        into.send((vec![1; 64], Duration::from_millis(100)))
            .unwrap();
        let mut moving = Moving::default();
        moving.play("file/gif", stream);
        assert!(moving.due(now, |_| false).is_empty());
        assert!(moving.reel("file/gif").is_none());
        assert_eq!(
            moving.due(now, |_| true),
            vec![("file/gif".to_string(), 4, 4, vec![1; 64])]
        );
    }
}

#[cfg(test)]
mod controls {
    use super::*;

    fn three(now: Instant) -> Reel {
        Reel::new(
            4,
            4,
            [100u64, 100, 100]
                .into_iter()
                .map(|ms| (vec![0u8; 64], Duration::from_millis(ms)))
                .collect(),
            now,
        )
    }

    /// Paused, it holds its frame however long it is left.
    #[test]
    fn a_paused_reel_holds_its_frame() {
        let start = Instant::now();
        let mut reel = three(start);
        reel.toggle(start + Duration::from_millis(150));
        assert!(!reel.playing());
        let held = reel.at(start + Duration::from_millis(150));
        assert_eq!(reel.at(start + Duration::from_secs(10)), held);
        assert_eq!(reel.next(start + Duration::from_secs(10)), None);
        // And carries on from that frame.
        reel.toggle(start + Duration::from_secs(10));
        assert_eq!(reel.at(start + Duration::from_secs(10)), held);
    }

    /// A step goes one frame, pauses there, and wraps at either end.
    #[test]
    fn a_step_moves_one_frame_and_wraps() {
        let start = Instant::now();
        let mut reel = three(start);
        reel.step(1, start);
        assert!(!reel.playing());
        assert_eq!(reel.at(start), 1);
        reel.step(-1, start);
        reel.step(-1, start);
        assert_eq!(reel.at(start), 2, "back from the first is the last");
    }

    /// Seeking goes through the whole loop, from nothing to one.
    #[test]
    fn seeking_lands_where_it_was_sent() {
        let start = Instant::now();
        let mut reel = three(start);
        reel.toggle(start);
        reel.seek(0.5, start);
        assert_eq!(reel.at(start), 1);
        reel.seek(1.0, start);
        assert_eq!(reel.at(start), 2, "the end is the last frame");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reel(now: Instant, delays: [u64; 3]) -> Reel {
        Reel::new(
            4,
            4,
            delays
                .into_iter()
                .map(|ms| (vec![0u8; 64], Duration::from_millis(ms)))
                .collect(),
            now,
        )
    }

    /// The frame is the one the clock asks for, and the loop comes round.
    #[test]
    fn the_clock_decides_which_frame() {
        let now = Instant::now();
        let reel = reel(now, [100, 100, 100]);
        assert_eq!(reel.at(now), 0);
        assert_eq!(reel.at(now + Duration::from_millis(50)), 0);
        assert_eq!(reel.at(now + Duration::from_millis(150)), 1);
        assert_eq!(reel.at(now + Duration::from_millis(250)), 2);
        // Round again, rather than stopping on the last frame.
        assert_eq!(reel.at(now + Duration::from_millis(350)), 0);
        // And an hour in is the same answer as a moment in.
        assert_eq!(reel.at(now + Duration::from_secs(3600)), 0);
    }

    /// A file that asks for no delay at all gets one anyway.
    ///
    /// A great many GIFs store zero, which meant "as fast as you can" on the
    /// hardware they were made for and means a strobe on this one.
    #[test]
    fn a_frame_that_asks_for_nothing_still_lasts() {
        let now = Instant::now();
        let unsaid = reel(now, [0, 0, 0]);
        assert_eq!(unsaid.round(), WHEN_UNSAID * 3);
        assert_eq!(unsaid.at(now + Duration::from_millis(50)), 0);
        assert_eq!(unsaid.at(now + Duration::from_millis(150)), 1);
        // And a delay that is merely very short is read the same way, which
        // is what a browser does with anything under two hundredths.
        assert_eq!(reel(now, [10, 10, 10]).round(), WHEN_UNSAID * 3);
        // A real delay is left alone.
        assert_eq!(reel(now, [40, 40, 40]).round(), Duration::from_millis(120));
    }

    /// The next wake is when the frame showing runs out, not a frame later.
    #[test]
    fn it_wakes_when_the_frame_runs_out() {
        let now = Instant::now();
        let reel = reel(now, [100, 100, 100]);
        let next = reel.next(now).expect("a frame is due");
        let waits = next.saturating_duration_since(now);
        assert!(
            waits > Duration::from_millis(90) && waits <= Duration::from_millis(100),
            "waited {waits:?}"
        );
        // Part way through a frame, only what is left of it.
        let part = now + Duration::from_millis(60);
        let waits = reel.next(part).expect("a frame is due") - part;
        assert!(waits <= Duration::from_millis(41), "waited {waits:?}");
    }

    /// What asks for a frame is a frame coming due, not a clock running out.
    ///
    /// The window wakes on a timer and then has to decide whether to draw.
    /// Asked "has the wake time passed", it is told no every time -- the wake
    /// is the end of the frame showing, so the moment it fires the answer is
    /// the end of the next one. The loop then only moved when something else
    /// caused a frame, which in a window drawn on demand means a pointer
    /// crossing it.
    #[test]
    fn a_frame_coming_due_is_what_asks_for_a_draw() {
        let now = Instant::now();
        let mut moving = Moving::default();
        moving.keep("emoji/wave", reel(now, [100, 100, 100]));
        assert!(
            moving.overdue(now, |_| true),
            "nothing is showing at all yet"
        );
        moving.due(now, |_| true);
        assert!(
            !moving.overdue(now, |_| true),
            "the first frame is up and current"
        );
        assert!(!moving.overdue(now + Duration::from_millis(50), |_| true));
        assert!(
            moving.overdue(now + Duration::from_millis(150), |_| true),
            "the second frame is due and the first is still showing"
        );
        // And nothing off screen ever is, however long it has been.
        assert!(!moving.overdue(now + Duration::from_secs(60), |_| false));
    }

    /// A picture of one frame is a picture, not an animation: nothing to wake
    /// for, ever.
    #[test]
    fn a_single_frame_never_asks_for_a_wake() {
        let now = Instant::now();
        let still = Reel::new(4, 4, vec![(vec![0u8; 64], Duration::from_millis(100))], now);
        assert!(still.next(now).is_none());
        let mut moving = Moving::default();
        moving.keep("emoji/one", still);
        assert!(moving.wakes(now, |_| true).is_none());
    }

    /// Only what is on screen moves, and only what moves is uploaded.
    #[test]
    fn nothing_off_screen_costs_anything() {
        let now = Instant::now();
        let mut moving = Moving::default();
        moving.keep("emoji/seen", reel(now, [100, 100, 100]));
        moving.keep("emoji/hidden", reel(now, [100, 100, 100]));

        let due = moving.due(now, |key| key == "emoji/seen");
        assert_eq!(due.len(), 1, "only the one being drawn");
        assert_eq!(due[0].0, "emoji/seen");
        // And the same frame is not sent twice.
        assert!(moving.due(now, |key| key == "emoji/seen").is_empty());
        // The one nobody is drawing asks for no wake either.
        let wake = moving.wakes(now, |key| key == "emoji/hidden");
        assert!(wake.is_some(), "it would wake if it were drawn");
        assert!(moving.wakes(now, |_| false).is_none());
    }

    /// The next frame goes up when its time comes.
    #[test]
    fn the_next_frame_goes_up_when_it_is_due() {
        let now = Instant::now();
        let mut moving = Moving::default();
        moving.keep("emoji/wave", reel(now, [100, 100, 100]));
        assert_eq!(moving.due(now, |_| true).len(), 1);
        assert!(
            moving
                .due(now + Duration::from_millis(50), |_| true)
                .is_empty()
        );
        assert_eq!(
            moving.due(now + Duration::from_millis(150), |_| true).len(),
            1
        );
    }

    /// A picture on screen is not dropped for room, and one that is dropped
    /// is said, so it can be asked for again. Dropped and forgotten, an emoji
    /// in a window open all day stood still on whatever frame it was left on.
    #[test]
    fn room_is_made_off_screen_and_what_went_is_said() {
        let now = Instant::now();
        let long_ago = now - Duration::from_secs(60);
        // A quarter of the room each.
        let big = |at: Instant| {
            let frame = vec![0u8; ROOM / 8];
            Reel::new(
                8,
                8,
                vec![(frame.clone(), Duration::from_millis(50)); 2],
                at,
            )
        };
        let mut moving = Moving::default();
        moving.keep("emoji/off", big(long_ago));
        moving.keep("emoji/on1", big(now));
        moving.keep("emoji/on2", big(now));
        moving.keep("emoji/on3", big(now));
        assert!(
            moving.dropped(|_| true).is_empty(),
            "dropped with room to spare"
        );
        moving.keep("emoji/new", big(now));
        assert!(!moving.holds("emoji/off"));
        // Not asked for again until it is drawn again.
        assert!(moving.dropped(|_| false).is_empty());
        assert_eq!(moving.dropped(|_| true), vec!["emoji/off".to_string()]);
        // Nothing left off screen: over the room rather than a picture on
        // screen standing still.
        moving.keep("emoji/more", big(now));
        assert!(moving.dropped(|_| true).is_empty());
        for key in [
            "emoji/on1",
            "emoji/on2",
            "emoji/on3",
            "emoji/new",
            "emoji/more",
        ] {
            assert!(moving.holds(key), "{key} was dropped while on screen");
        }
    }
}
