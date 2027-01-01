//! The mouse as the camera itself (the controls file's option `mouse_camera`, #1245): the mouse's travel waits here for
//! the title to ask for its look input, and the host adds it to the heading and pitch the title read from the
//! stick. Ported from the Silvex engine (GPL-3.0-or-later, see NOTICE.md), where it follows earlier GPL-3.0-or-later
//! projects.
//!
//! The title asks only with the right stick at rest. So who has the travel, the camera or the stick, is settled at each
//! title read of the pad ([`takes`], [`title_read`]) and not by the clock, as a frame may last a third of a second:
//! - In play the camera has it. The stick rests, and the travel waits through a long frame, up to [`KEPT_US`].
//! - After [`UNANSWERED_MOST`] such reads over [`KEPT_US`] that no camera asked after (a cutscene, a camera the mouse
//!   cannot turn) the stick has it. A moving hand then keeps the stick off rest, and so the title from asking. One
//!   read every [`RETRY_US`] leaves the stick at rest, and the camera gets the mouse back while the hand still moves.
//! - In a menu, on the map, and while the mouse is a wheel's or a stick's, the camera has nothing, then or later.
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// Travel older than this (microseconds) is dropped, so that the view does not jump after a menu or a loading screen.
/// The longest frames of a drive were a third of a second.
const KEPT_US: u64 = 500_000;
/// The mouse's moves within this time (microseconds) wait as one.
const MERGED_US: u64 = 8_000;
/// Title reads with the stick at rest and no ask, over at least [`KEPT_US`], after which the stick has the mouse. Neither
/// alone would do: one long frame takes the time, and a title that read the pad often in a frame would make the reads.
const UNANSWERED_MOST: u32 = 4;
/// While the stick has the mouse: the longest time (microseconds) the title goes without a read at rest.
const RETRY_US: u64 = 500_000;
/// A right stick this far off its middle is at rest for the title, whose dead zone is wider (`past_dead_zone`).
const REST: f32 = 0.2;
/// A second camera that asks this soon (microseconds) gets the same travel, whatever the title's clock says.
const BLEND_US: u64 = 1_500;
/// The log's line of counts comes this often (microseconds).
const SHOWN_US: u64 = 60_000_000;

/// Some of the mouse's travel, in the host's counts.
#[derive(Clone, Copy)]
struct Moved {
    at: u64,
    dx: f64,
    dy: f64,
    /// How far the hand went, both axes added up.
    length: f64,
}

/// One hand-out of the travel, which all cameras of a frame share (the title blends two while it goes from one to the
/// other).
#[derive(Default)]
struct Shared {
    cameras: Vec<usize>,
    /// The title's clock and the host's, and how many reads there had been.
    title_ms: u32,
    at: u64,
    reads: u64,
    travel: (f32, f32),
}

/// What the log tells of a run. Travel is in the host's counts.
#[derive(Clone, Copy, Default)]
struct Counts {
    /// Title reads of the pad, and those with the stick at rest that no camera asked after.
    reads: u64,
    unanswered: u64,
    /// Times the stick got the mouse because no camera asked.
    gave_up: u64,
    asks: u64,
    /// Cameras the title asked for whose block could not be written.
    refused: u64,
    /// The hand's travel, and where it went: to the camera; to the stick, with what had waited for a camera until then;
    /// to a menu, the map or a wheel; nowhere.
    moved: f64,
    turned: f64,
    stick: f64,
    elsewhere: f64,
    dropped: f64,
    /// Second cameras given the same travel.
    pairs: u64,
    /// That the title's clock stands still within a frame is a guess (#1245). Against it speak another camera that asked
    /// before the next title read at another time of that clock, and a camera that asked twice at the same time.
    clock_moved: u64,
    clock_stood: u64,
}

impl Counts {
    fn log(&self, what: &'static str) {
        tracing::info!(
            reads = self.reads,
            unanswered = self.unanswered,
            gave_up = self.gave_up,
            asks = self.asks,
            refused = self.refused,
            moved = self.moved.round() as u64,
            turned = self.turned.round() as u64,
            stick = self.stick.round() as u64,
            elsewhere = self.elsewhere.round() as u64,
            dropped = self.dropped.round() as u64,
            pairs = self.pairs,
            clock_moved = self.clock_moved,
            clock_stood = self.clock_stood,
            "{what}"
        );
    }
}

#[derive(Default)]
struct Camera {
    /// The host stands where the title asks.
    hooked: bool,
    /// What [`set_look`] said last.
    on: bool,
    paused: bool,
    speed: f32,
    invert_y: bool,
    /// The travel not yet handed out, the oldest first.
    waiting: VecDeque<Moved>,
    /// Title reads at rest since a camera last asked, and when the first of them was.
    unanswered: u32,
    since: u64,
    /// When the stick was last at rest at a title read.
    rested: u64,
    /// The stick has had the mouse since a camera last asked, as none did.
    gave_up: bool,
    shared: Shared,
    counts: Counts,
    /// When the log last told the counts; 0 never.
    shown: u64,
}

static CAMERA: LazyLock<Mutex<Camera>> = LazyLock::new(Mutex::default);

fn camera() -> MutexGuard<'static, Camera> {
    CAMERA.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The host stands where the title asks for its look input, and calls [`asked`] there.
pub fn hooked() {
    camera().hooked = true;
}

/// The mouse moved by (`dx`, `dy`) counts.
pub(super) fn add_motion(dx: f64, dy: f64) {
    add_motion_at(dx, dy, super::now());
}

pub(super) fn add_motion_at(dx: f64, dy: f64, now: u64) {
    camera().moved(dx, dy, now);
}

/// Drops the travel not yet given to the camera (the mouse was let go).
pub(super) fn drop_motion() {
    let mut camera = camera();
    let length = camera.clear();
    camera.counts.dropped += length;
}

/// What the bindings ask of the camera: `on` the file's option, `paused` while the mouse is on a wheel, a stick, the map
/// or in a menu, the look's `speed`, and whether up and down are swapped.
pub(super) fn set_look(on: bool, paused: bool, speed: f32, invert_y: bool) {
    let mut camera = camera();
    (camera.on, camera.paused) = (on, paused);
    (camera.speed, camera.invert_y) = (speed, invert_y);
}

/// Whether the mouse's travel is the camera's at a title read at `now`, and the stick is to rest; otherwise it goes to the
/// right stick. [`title_read`] follows with what came of it.
pub(super) fn takes(now: u64) -> bool {
    camera().takes(now)
}

/// The title has read the pad at `now`, with the right stick at `stick`. `taken` is what [`takes`] said.
pub(super) fn title_read(taken: bool, stick: (f32, f32), now: u64) {
    let counts = {
        let mut camera = camera();
        camera.title_read(taken, stick.0.hypot(stick.1) < REST, now);
        camera.counts_due(now)
    };
    if let Some(counts) = counts {
        counts.log("controls: the mouse camera so far");
    }
}

/// The log's line of counts at the end of a run, if there was a camera to count for.
pub fn log_totals() {
    let (on, counts) = {
        let camera = camera();
        (camera.hooked && camera.counts.reads != 0, camera.counts)
    };
    if on {
        counts.log("controls: the mouse camera at the end");
    }
}

/// What a camera is turned by: the mouse's travel in counts, right and down positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub dx: f32,
    pub dy: f32,
    /// The look's speed, over the title's own.
    pub speed: f32,
    pub invert_y: bool,
}

/// The title asks for its look input for the camera `block`, at `title_ms` of its own clock: the travel since the last
/// hand-out, if any.
pub fn asked(block: usize, title_ms: u32) -> Option<Turn> {
    asked_at(block, title_ms, super::now())
}

/// The title asked for a camera that the host cannot turn. It does not count as an ask.
pub fn refused() {
    camera().counts.refused += 1;
}

pub(super) fn asked_at(block: usize, title_ms: u32, now: u64) -> Option<Turn> {
    camera().asked(block, title_ms, now)
}

impl Camera {
    fn moved(&mut self, dx: f64, dy: f64, now: u64) {
        if !self.hooked || !self.on || !dx.is_finite() || !dy.is_finite() {
            return;
        }
        self.drop_old(now);
        let length = dx.abs() + dy.abs();
        self.counts.moved += length;
        match self.waiting.back_mut() {
            Some(last) if now.saturating_sub(last.at) < MERGED_US => {
                last.dx += dx;
                last.dy += dy;
                last.length += length;
            }
            _ => self.waiting.push_back(Moved {
                at: now,
                dx,
                dy,
                length,
            }),
        }
    }

    fn drop_old(&mut self, now: u64) {
        while let Some(oldest) = self.waiting.front()
            && now.saturating_sub(oldest.at) > KEPT_US
        {
            self.counts.dropped += oldest.length;
            self.waiting.pop_front();
        }
    }

    /// Takes all travel that waits away from the camera; how much it was.
    fn clear(&mut self) -> f64 {
        self.waiting.drain(..).map(|m| m.length).sum()
    }

    fn takes(&self, now: u64) -> bool {
        self.hooked
            && self.on
            && !self.paused
            && (!self.no_camera(now) || now.saturating_sub(self.rested) >= RETRY_US)
    }

    fn no_camera(&self, now: u64) -> bool {
        self.unanswered >= UNANSWERED_MOST && now.saturating_sub(self.since) >= KEPT_US
    }

    fn title_read(&mut self, taken: bool, at_rest: bool, now: u64) {
        if !self.hooked || !self.on {
            return;
        }
        self.counts.reads += 1;
        if at_rest {
            self.rested = now;
        }
        if self.paused {
            // A wheel, a stick, the map or a menu has had it. What comes after is tried afresh.
            let length = self.clear();
            self.counts.elsewhere += length;
            self.unanswered = 0;
        } else if !taken {
            let length = self.clear();
            self.counts.stick += length;
            if self.no_camera(now) && !self.gave_up {
                self.gave_up = true;
                self.counts.gave_up += 1;
            }
        } else if !at_rest {
            // Keys or a controller hold the stick, so the title does not ask. That says nothing of the camera, and
            // the travel is not kept for the moment they let go.
            let length = self.clear();
            self.counts.dropped += length;
        } else {
            if self.unanswered == 0 {
                self.since = now;
            } else {
                self.counts.unanswered += 1;
            }
            self.unanswered = self.unanswered.saturating_add(1);
        }
    }

    fn counts_due(&mut self, now: u64) -> Option<Counts> {
        if !self.hooked || !self.on {
            return None;
        }
        if self.shown == 0 {
            self.shown = now.max(1);
            return None;
        }
        (now.saturating_sub(self.shown) >= SHOWN_US).then(|| {
            self.shown = now;
            self.counts
        })
    }

    fn asked(&mut self, block: usize, title_ms: u32, now: u64) -> Option<Turn> {
        if !self.on {
            return None;
        }
        self.counts.asks += 1;
        self.unanswered = 0;
        self.gave_up = false;
        if self.paused {
            let length = self.clear();
            self.counts.elsewhere += length;
            return None;
        }
        let shared = &self.shared;
        // Not one from before a menu, in which the title's clock may stand.
        let recent = !shared.cameras.is_empty() && now.saturating_sub(shared.at) <= KEPT_US;
        let same_time = recent && shared.title_ms == title_ms;
        let another = recent && !shared.cameras.contains(&block);
        if another && !same_time && shared.reads == self.counts.reads {
            self.counts.clock_moved += 1;
        }
        if another && (same_time || now.saturating_sub(shared.at) < BLEND_US) {
            self.counts.pairs += 1;
            self.shared.cameras.push(block);
        } else {
            if same_time {
                self.counts.clock_stood += 1;
            }
            self.drop_old(now);
            let (dx, dy) = self
                .waiting
                .iter()
                .fold((0.0, 0.0), |sum, m| (sum.0 + m.dx, sum.1 + m.dy));
            let length = self.clear();
            self.counts.turned += length;
            self.shared.cameras.clear();
            self.shared.cameras.push(block);
            self.shared.title_ms = title_ms;
            self.shared.at = now;
            self.shared.reads = self.counts.reads;
            self.shared.travel = (dx as f32, dy as f32);
        }
        let (dx, dy) = self.shared.travel;
        (dx != 0.0 || dy != 0.0).then_some(Turn {
            dx,
            dy,
            speed: self.speed,
            invert_y: self.invert_y,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000;

    fn on() -> Camera {
        Camera {
            hooked: true,
            on: true,
            speed: 1.0,
            ..Camera::default()
        }
    }

    /// As much as the hand went is somewhere: nothing is counted twice or lost without a word.
    fn adds_up(camera: &Camera) {
        let c = &camera.counts;
        let waiting: f64 = camera.waiting.iter().map(|m| m.length).sum();
        let sum = c.turned + c.stick + c.elsewhere + c.dropped + waiting;
        assert!((c.moved - sum).abs() < 1e-6, "{} is not {sum}", c.moved);
    }

    fn read(camera: &mut Camera, now: u64) -> bool {
        let taken = camera.takes(now);
        camera.title_read(taken, true, now);
        taken
    }

    #[test]
    fn travel_waits_for_the_title_and_goes_to_each_camera_that_asks_together() {
        let mut camera = Camera::default();
        camera.moved(5.0, 5.0, 10);
        assert_eq!(
            camera.asked(0x1000, 1, 10),
            None,
            "off: nothing gathered, nothing handed out"
        );
        camera = Camera {
            speed: 2.0,
            invert_y: true,
            ..on()
        };
        assert!(
            read(&mut camera, 20),
            "the stick rests at once, or the title would never ask"
        );
        camera.moved(3.5, -1.0, 2_000);
        camera.moved(0.5, 0.0, 3_000);
        let turn = Turn {
            dx: 4.0,
            dy: -1.0,
            speed: 2.0,
            invert_y: true,
        };
        assert_eq!(camera.asked(0x1000, 1, 9_000), Some(turn));
        assert_eq!(
            camera.asked(0x2000, 2, 9_400),
            Some(turn),
            "the second camera of a blend, though the title's clock has moved"
        );
        assert_eq!(camera.asked(0x1000, 8, 17_000), None, "nothing since");
        // On a wheel or the map the travel is not the camera's.
        camera.paused = true;
        camera.moved(9.0, 9.0, 17_200);
        assert!(!read(&mut camera, 17_500));
        camera.moved(9.0, 9.0, 18_000);
        assert_eq!(camera.asked(0x1000, 16, 25_000), None);
        camera.paused = false;
        assert!(read(&mut camera, 32_000), "the camera's again at once");
        assert_eq!(camera.asked(0x1000, 24, 33_000), None);
        adds_up(&camera);
        assert_eq!(
            (camera.counts.pairs, camera.counts.clock_moved),
            (1, 1),
            "counted as a word against the clock"
        );
    }

    #[test]
    fn two_cameras_of_one_slow_frame_get_the_same_travel_once_each() {
        let mut camera = on();
        let mut now = 0;
        let mut turned = [0.0; 3];
        for frame in 0..20u32 {
            now += 62 * MS;
            read(&mut camera, now);
            camera.moved(10.0, 0.0, now + MS);
            // 20 ms apart by the host's clock, in either order; more travel comes in between.
            let order = if frame % 2 == 0 { [0, 1, 2] } else { [2, 0, 1] };
            for (i, which) in order.into_iter().enumerate() {
                let at = now + 2 * MS + i as u64 * 20 * MS;
                if let Some(turn) = camera.asked(0x1000 * (which + 1), frame * 62, at) {
                    turned[which] += turn.dx;
                }
                camera.moved(1.0, 0.0, at + MS);
            }
        }
        // Each frame hands out 10 counts, and the 3 that came while the last one's cameras asked.
        assert_eq!(turned, [257.0; 3]);
        adds_up(&camera);
        let c = camera.counts;
        assert_eq!((c.pairs, c.clock_moved, c.clock_stood), (40, 0, 0));
    }

    #[test]
    fn with_the_titles_clock_stopped_no_camera_turns_twice_by_the_same_travel() {
        let mut camera = on();
        let mut turned = [0.0; 2];
        for frame in 1..=10u64 {
            let now = frame * 62 * MS;
            read(&mut camera, now);
            camera.moved(10.0, 0.0, now);
            for (which, turned) in turned.iter_mut().enumerate() {
                let at = now + MS + which as u64 * 10 * MS;
                *turned += camera
                    .asked(0x1000 * (which + 1), 7, at)
                    .map_or(0.0, |turn| turn.dx);
            }
        }
        assert_eq!(turned, [100.0; 2]);
        assert_eq!((camera.counts.pairs, camera.counts.clock_stood), (10, 9));
        // A camera of another scene, much later, at the same stopped time: not that travel again.
        assert_eq!(camera.asked(0x9000, 7, 5_000 * MS), None);
        adds_up(&camera);
    }

    #[test]
    fn travel_waits_through_a_long_frame_and_not_longer() {
        let mut camera = on();
        let gather = |camera: &mut Camera, from: u64, ms: u64| {
            for at in 0..ms {
                camera.moved(1.0, 0.5, from + at * MS);
            }
            from + ms * MS
        };
        let now = gather(&mut camera, 0, 330);
        let turn = camera.asked(0x1000, 1, now).unwrap();
        assert_eq!((turn.dx, turn.dy), (330.0, 165.0), "all of it");
        // Nobody read or asked for three seconds (a loading screen): at most the last half second.
        let now = gather(&mut camera, now, 3_000);
        let turn = camera.asked(0x1000, 2, now).unwrap();
        assert!((490.0..=510.0).contains(&turn.dx), "{turn:?}");
        assert!(
            camera.waiting.is_empty() && camera.counts.dropped > 2_400.0 * 1.5,
            "the rest is gone"
        );
        adds_up(&camera);
    }

    /// The loop of #1245's first form: the stick off rest keeps the title from asking, and no ask gave the mouse to
    /// the stick.
    #[test]
    fn the_stick_gets_the_mouse_only_when_no_camera_asks_and_gives_it_back_to_a_moving_hand() {
        let mut camera = on();
        let mut now = 0;
        // (reads the stick had, travel turned) over `reads` frames of 62 ms with the hand moving all the time.
        // `asks`: whether there is a camera, which asks only if the stick was at rest.
        let mut play = |reads: u32, asks: bool| {
            let (mut stick, mut turned) = (0, 0.0);
            for _ in 0..reads {
                now += 62 * MS;
                camera.moved(10.0, 0.0, now - MS);
                let taken = camera.takes(now);
                camera.title_read(taken, taken, now);
                stick += u32::from(!taken);
                if taken && asks {
                    turned += camera
                        .asked(0x1000, (now / MS) as u32, now + MS)
                        .map_or(0.0, |turn| turn.dx);
                }
            }
            adds_up(&camera);
            (stick, turned)
        };
        assert_eq!(play(20, true), (0, 200.0));
        // One frame without an ask, and two: the stick still rests, and nothing is lost.
        assert_eq!(play(1, false), (0, 0.0));
        assert_eq!(play(2, true), (0, 30.0));
        assert_eq!(play(2, false), (0, 0.0));
        assert_eq!(play(2, true), (0, 40.0));
        // A cutscene of four seconds: the stick has the mouse but for the first half second and one read in nine after.
        let (stick, turned) = play(64, false);
        assert_eq!(turned, 0.0);
        assert!((45..55).contains(&stick), "{stick}");
        // It ends under a moving hand: the camera has the mouse again in about half a second, and keeps it.
        let (stick, turned) = play(20, true);
        assert!(stick <= 9, "{stick}");
        assert!(turned >= 110.0, "{turned}");
        assert_eq!(play(20, true), (0, 200.0));
        assert_eq!(camera.counts.gave_up, 1);
    }

    #[test]
    fn at_a_few_frames_a_second_four_reads_go_by_before_the_stick_has_the_mouse() {
        let mut camera = on();
        // The hand moves all the time, so the stick is off rest when it has the mouse.
        let taken: Vec<bool> = (1..=6)
            .map(|frame| {
                let now = frame * 330 * MS;
                let taken = camera.takes(now);
                camera.title_read(taken, taken, now);
                taken
            })
            .collect();
        assert_eq!(taken, [true, true, true, true, false, true]);
    }

    #[test]
    fn a_clock_that_moves_within_a_frame_shares_the_travel_and_doubles_none() {
        let mut camera = on();
        let mut turned = 0.0;
        for frame in 1..=10u64 {
            let now = frame * 62 * MS;
            read(&mut camera, now);
            camera.moved(10.0, 0.0, now);
            for which in 0..2u64 {
                let at = now + (1 + 10 * which) * MS;
                turned += camera
                    .asked(0x1000 * (which as usize + 1), (at / MS) as u32, at)
                    .map_or(0.0, |turn| turn.dx);
                camera.moved(1.0, 0.0, at + MS);
            }
        }
        // All but the last count, which still waits; and the log's word against the clock in each frame.
        assert_eq!(turned, 119.0);
        adds_up(&camera);
        assert_eq!((camera.counts.pairs, camera.counts.clock_moved), (0, 10));
    }

    #[test]
    fn keys_on_the_stick_neither_give_the_mouse_away_nor_store_it_up() {
        let mut camera = on();
        let mut now = 0;
        for _ in 0..50 {
            now += 62 * MS;
            camera.moved(10.0, 0.0, now - MS);
            let taken = camera.takes(now);
            assert!(taken, "the title cannot ask now, which says nothing");
            camera.title_read(taken, false, now);
        }
        now += 62 * MS;
        camera.moved(10.0, 0.0, now - MS);
        assert!(read(&mut camera, now));
        let turn = camera.asked(0x1000, 1, now + MS).unwrap();
        assert_eq!(turn.dx, 10.0, "only what came after the keys were let go");
        adds_up(&camera);
    }

    #[test]
    fn a_title_that_reads_often_in_a_long_frame_keeps_the_mouse_on_the_camera() {
        let mut camera = on();
        for frame in 1..=10 {
            for read_at in 0..40 {
                assert!(read(&mut camera, (frame * 330 + read_at * 8) * MS));
            }
            camera.asked(0x1000, frame as u32, (frame * 330 + 320) * MS);
        }
        assert_eq!((camera.counts.reads, camera.counts.gave_up), (400, 0));
    }

    #[test]
    fn the_counts_come_once_a_minute() {
        let mut camera = on();
        assert!(camera.counts_due(5 * MS).is_none(), "the first read");
        assert!(camera.counts_due(59_000 * MS).is_none());
        assert!(camera.counts_due(60_005 * MS).is_some());
        assert!(camera.counts_due(60_070 * MS).is_none());
        camera.on = false;
        assert!(
            camera.counts_due(600_000 * MS).is_none(),
            "no camera, no line"
        );
    }
}
