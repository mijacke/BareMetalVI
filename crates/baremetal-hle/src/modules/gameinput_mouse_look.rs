//! Map relative window mouse input to the stand-in gamepad (#611). The clicks and the wheel's notches wait for the title
//! as the keys do ([`super::press`], #1245).

use std::collections::VecDeque;

use super::press::{Counts, Memory};
use super::slow::LATCH_HOLD;
use super::{KeyState, LEFT_SHOULDER, MOUSE_LEFT, MOUSE_RIGHT, PadState, RIGHT_SHOULDER};

/// The most notches of the wheel that wait. Each takes the title two reads, so a wheel left spinning stops about half
/// a second after the hand does.
const NOTCHES: usize = 5;
/// How far a finger goes for one notch, in AppKit's `deltaY`. A guess (#1245).
const SWIPE: f64 = 5.0;

pub(super) struct MouseLook {
    dx: f64,
    dy: f64,
    /// The buttons, each under its `GameInput` bit.
    clicks: Memory,
    /// The notches the title has not read, in turn: the shoulder each presses.
    wheel: VecDeque<u32>,
    /// The notch in the last reading, 0 for none, and since when (µs).
    notch: u32,
    notch_at: Option<u64>,
    /// A finger's way since the last notch it made.
    swipe: f64,
}

fn bits(buttons: &[KeyState]) -> u32 {
    buttons
        .iter()
        .fold(0, |all, button| all | u32::from(button.virtual_key))
}

impl MouseLook {
    pub(super) const fn new() -> Self {
        Self {
            dx: 0.0,
            dy: 0.0,
            clicks: Memory::new(),
            wheel: VecDeque::new(),
            notch: 0,
            notch_at: None,
            swipe: 0.0,
        }
    }

    pub(super) fn motion(&mut self, dx: f64, dy: f64) {
        if dx.is_finite() && dy.is_finite() {
            self.dx += dx;
            self.dy += dy;
        }
    }

    /// The button of the `GameInput` bit `button` went down or up.
    pub(super) fn button(&mut self, button: u32, down: bool) {
        let state = KeyState {
            virtual_key: button as u8,
            ..KeyState::default()
        };
        self.clicks.set(state, down);
    }

    /// The wheel turned by a notch, away from the player if `dy` is over 0. macOS makes `dy` larger the faster the
    /// wheel turns, and smaller than 1 for a slow one: an event is one notch.
    pub(super) fn scroll(&mut self, dy: f64) {
        let shoulder = if dy > 0.0 {
            LEFT_SHOULDER
        } else if dy < 0.0 {
            RIGHT_SHOULDER
        } else {
            return;
        };
        self.clicks.counts.seen += 1;
        if self.wheel.len() < NOTCHES {
            self.wheel.push_back(shoulder);
        } else {
            self.clicks.counts.dropped += 1;
        }
    }

    /// A finger on a trackpad or a smooth mouse moved by `dy`, in many small events: a notch for each [`SWIPE`]. Only
    /// if none waits, as a fast swipe has more of them than the title has reads, and the wheel is to stop with the
    /// finger.
    pub(super) fn swipe(&mut self, dy: f64) {
        if !dy.is_finite() {
            return;
        }
        if dy * self.swipe < 0.0 {
            self.swipe = 0.0;
        }
        self.swipe += dy;
        if self.swipe.abs() >= SWIPE {
            if self.wheel.is_empty() {
                self.scroll(self.swipe);
            }
            self.swipe %= SWIPE;
        }
    }

    /// The buttons for a poll: those the title's next read shows down, without the clicks that are over. The bindings
    /// tell a click on the map from a drag by how long the button was down, and that is the hand's time, not the title's.
    pub(super) fn held(&mut self, now: u64) -> u32 {
        bits(&self.clicks.held(now))
    }

    /// The title reads at `now`: the mouse as a pad, its buttons, and its travel since the last read.
    pub(super) fn sample(&mut self, now: u64, sensitivity: f64) -> (PadState, u32, (f32, f32)) {
        let dx = std::mem::take(&mut self.dx);
        let dy = std::mem::take(&mut self.dy);
        if self.clicks.is_unread(now) {
            self.clicks.counts.dropped += self.drop_notches();
        }
        let buttons = bits(&self.clicks.read(now));
        let pad = PadState {
            buttons: self.turn(now),
            left_trigger: f32::from(u8::from(buttons & MOUSE_LEFT != 0)),
            right_trigger: f32::from(u8::from(buttons & MOUSE_RIGHT != 0)),
            right_x: (dx * sensitivity).clamp(-1.0, 1.0) as f32,
            right_y: (-dy * sensitivity).clamp(-1.0, 1.0) as f32,
            ..PadState::default()
        };
        (pad, buttons, (dx as f32, dy as f32))
    }

    /// The wheel's shoulder for a read at `now`. Two notches the same way need a released reading between them.
    fn turn(&mut self, now: u64) -> u32 {
        let holds = |at: u64| now.saturating_sub(at) < LATCH_HOLD;
        if self.notch_at.is_some_and(holds) {
            return self.notch;
        }
        let next = self.wheel.front().copied().unwrap_or(0);
        let next = if next == self.notch { 0 } else { next };
        if next != 0 {
            self.wheel.pop_front();
            self.clicks.counts.handed += 1;
        }
        if next != self.notch {
            self.notch = next;
            self.notch_at = Some(now);
        }
        next
    }

    fn drop_travel(&mut self) -> u64 {
        (self.dx, self.dy) = (0.0, 0.0);
        self.drop_notches()
    }

    /// Drops the notches that wait, and a finger's way to its next. Gives how many.
    fn drop_notches(&mut self) -> u64 {
        self.swipe = 0.0;
        let waiting = self.wheel.len() as u64;
        self.wheel.clear();
        waiting
    }

    /// A physical pad is in use: the mouse's travel, clicks and notches are dropped, a button held stays held.
    pub(super) fn give_way(&mut self) {
        self.clicks.counts.dropped += self.drop_travel();
        self.clicks.settle();
    }

    /// The window let go of the mouse: no button is held and nothing waits.
    pub(super) fn clear(&mut self) {
        self.clicks.counts.lost_focus += self.drop_travel();
        self.clicks.forget(|_| false);
        self.notch_at = None;
    }

    /// The clicks and notches since this was last asked. The title's reads are the keys' to count.
    pub(super) fn take_counts(&mut self) -> Counts {
        Counts {
            reads: 0,
            longest_gap: 0,
            pauses: 0,
            ..std::mem::take(&mut self.clicks.counts)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: u64 = 62_000;

    /// A title that reads the mouse once a frame.
    struct Reader(MouseLook, u64);

    impl Reader {
        fn new() -> Reader {
            let mut mouse = MouseLook::new();
            mouse.sample(0, 0.0);
            Reader(mouse, 0)
        }

        fn sample(&mut self, sensitivity: f64) -> PadState {
            self.1 += FRAME;
            self.0.sample(self.1, sensitivity).0
        }

        fn shoulders<const N: usize>(&mut self) -> [u32; N] {
            std::array::from_fn(|_| self.sample(0.025).buttons)
        }

        fn click(&mut self, button: u32) {
            self.0.button(button, true);
            self.0.button(button, false);
        }
    }

    #[test]
    fn sums_fractional_motion_and_centres_on_the_next_poll() {
        let mut mouse = Reader::new();
        mouse.0.motion(2.5, -4.25);
        mouse.0.motion(-0.5, 1.25);
        let pad = mouse.sample(0.125);
        assert_eq!((pad.right_x, pad.right_y), (0.25, 0.375));
        assert_eq!(mouse.sample(0.125), PadState::default());
    }

    #[test]
    fn clamps_after_accumulation_and_keeps_appkit_y_direction() {
        let mut mouse = Reader::new();
        mouse.0.motion(12.0, 3.0);
        mouse.0.motion(-9.0, 10.0);
        let pad = mouse.sample(0.25);
        assert_eq!((pad.right_x, pad.right_y), (0.75, -1.0));
        mouse.0.motion(-10.0, -10.0);
        let pad = mouse.sample(0.25);
        assert_eq!((pad.right_x, pad.right_y), (-1.0, 1.0));
    }

    #[test]
    fn latches_a_click_and_releases_between_scroll_pulses() {
        let mut mouse = Reader::new();
        mouse.0.button(MOUSE_RIGHT, true);
        mouse.click(MOUSE_LEFT);
        mouse.0.scroll(1.0);
        let pad = mouse.sample(0.025);
        assert_eq!((pad.left_trigger, pad.right_trigger), (1.0, 1.0));
        assert_eq!(pad.buttons, LEFT_SHOULDER);

        mouse.0.scroll(1.0);
        let pad = mouse.sample(0.025);
        assert_eq!((pad.left_trigger, pad.right_trigger), (0.0, 1.0));
        assert_eq!(pad.buttons, 0);
        assert_eq!(mouse.shoulders(), [LEFT_SHOULDER]);
        mouse.0.scroll(-1.0);
        assert_eq!(mouse.shoulders(), [RIGHT_SHOULDER]);
    }

    #[test]
    fn two_clicks_between_two_reads_are_two() {
        let mut mouse = Reader::new();
        mouse.click(MOUSE_LEFT);
        mouse.click(MOUSE_LEFT);
        let shots: [f32; 5] = std::array::from_fn(|_| mouse.sample(0.025).left_trigger);
        assert_eq!(shots, [1.0, 0.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn every_notch_is_read_in_turn_and_a_spinning_wheel_stops() {
        let mut mouse = Reader::new();
        for dy in [1.0, 0.1, 3.5, -1.0] {
            mouse.0.scroll(dy);
        }
        let (up, down) = (LEFT_SHOULDER, RIGHT_SHOULDER);
        assert_eq!(mouse.shoulders(), [up, 0, up, 0, up, down, 0]);
        // A title that reads twice in a frame sees the notch in both, and still once.
        mouse.0.scroll(1.0);
        mouse.0.scroll(1.0);
        let at = mouse.1 + FRAME;
        let seen = [0, 2, 62, 64, 124, 126, 186]
            .map(|ms| mouse.0.sample(at + ms * 1_000, 0.025).0.buttons);
        assert_eq!(seen, [up, up, 0, 0, up, up, 0]);
        mouse.1 = at + 186_000;
        for _ in 0..100 {
            mouse.0.scroll(-1.0);
        }
        let turns: [u32; 40] = mouse.shoulders();
        assert_eq!(turns.iter().filter(|&&turn| turn == down).count(), NOTCHES);
        let counts = mouse.0.take_counts();
        assert_eq!((counts.seen, counts.handed, counts.dropped), (106, 11, 95));
        assert_eq!(mouse.0.take_counts(), Counts::default());
    }

    /// A swipe of 20 events, 10 ms apart: the notches the title reads while the finger moves, and after it.
    fn swipe(dy: f64) -> (usize, usize) {
        let mut mouse = Reader::new();
        let mut notches = [0, 0];
        for ms in 1..=1_500 {
            if ms % 10 == 0 && ms <= 200 {
                mouse.0.swipe(dy);
            }
            if ms % 62 == 0 && mouse.sample(0.025).buttons != 0 {
                notches[usize::from(ms > 200)] += 1;
            }
        }
        (notches[0], notches[1])
    }

    #[test]
    fn a_swipe_is_a_notch_for_its_length_and_stops_with_the_finger() {
        assert_eq!(swipe(0.2), (0, 0));
        assert_eq!(swipe(0.4), (1, 0));
        // At most the one that the title has not read yet comes after the finger.
        assert_eq!(swipe(0.5), (1, 1));
        for dy in [2.0, 6.0, -6.0, 60.0] {
            assert_eq!(swipe(dy), (2, 1), "{dy}");
        }
        // Back again the way starts anew.
        let mut mouse = Reader::new();
        mouse.0.swipe(3.0);
        mouse.0.swipe(-4.0);
        assert_eq!(mouse.shoulders(), [0]);
        mouse.0.swipe(-1.0);
        assert_eq!(mouse.shoulders(), [RIGHT_SHOULDER, 0]);
    }

    /// As with a click, a notch of a loading screen is not for the title. The mouse's way is no press: it is the camera's
    /// to judge.
    #[test]
    fn notches_wait_only_for_a_title_that_reads() {
        let mut mouse = MouseLook::new();
        mouse.scroll(1.0);
        mouse.swipe(4.0);
        mouse.motion(9.0, 9.0);
        let (pad, _, way) = mouse.sample(0, 0.025);
        assert_eq!((pad.buttons, way), (0, (9.0, 9.0)), "before the first read");
        mouse.swipe(4.0);
        for dy in [1.0, 1.0, -1.0] {
            mouse.scroll(dy);
        }
        assert_eq!(mouse.sample(1_999_999, 0.025).0.buttons, LEFT_SHOULDER);
        mouse.motion(9.0, 9.0);
        let (pad, _, way) = mouse.sample(3_999_999, 0.025);
        assert_eq!((pad.buttons, way), (0, (9.0, 9.0)));
        assert_eq!(mouse.sample(4_061_999, 0.025).0, PadState::default());
        let counts = mouse.take_counts();
        assert_eq!((counts.seen, counts.handed, counts.dropped), (4, 1, 3));
    }

    #[test]
    fn a_pad_in_use_drops_the_clicks_that_wait_and_a_lost_window_the_held_ones_too() {
        let mut mouse = Reader::new();
        mouse.0.button(MOUSE_RIGHT, true);
        mouse.click(MOUSE_LEFT);
        mouse.0.scroll(1.0);
        mouse.0.motion(9.0, 9.0);
        mouse.0.give_way();
        let aim = PadState {
            right_trigger: 1.0,
            ..PadState::default()
        };
        assert_eq!(mouse.sample(0.025), aim);
        mouse.click(MOUSE_LEFT);
        mouse.0.scroll(1.0);
        mouse.0.motion(9.0, 9.0);
        mouse.0.clear();
        assert_eq!(mouse.0.sample(mouse.1 + 1, 0.025).0, PadState::default());
        let counts = mouse.0.take_counts();
        assert_eq!((counts.seen, counts.handed), (5, 1));
        assert_eq!((counts.dropped, counts.lost_focus), (2, 2));
    }
}
