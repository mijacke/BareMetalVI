//! Map relative window mouse input to the stand-in gamepad (#611). The clicks wait for the title as the keys
//! do ([`super::press`], #1245).

use super::press::Memory;
use super::{KeyState, LEFT_SHOULDER, MOUSE_LEFT, MOUSE_RIGHT, PadState, RIGHT_SHOULDER};

pub(super) struct MouseLook {
    dx: f64,
    dy: f64,
    /// The buttons, each under its `GameInput` bit.
    clicks: Memory,
    wheel: u32,
    last_wheel: u32,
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
            wheel: 0,
            last_wheel: 0,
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

    pub(super) fn scroll(&mut self, dy: f64) {
        if dy > 0.0 {
            self.wheel |= LEFT_SHOULDER;
        } else if dy < 0.0 {
            self.wheel |= RIGHT_SHOULDER;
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
        let buttons = bits(&self.clicks.read(now));
        // A repeat of the same shoulder needs a released reading between presses.
        let wheel = self.wheel & !self.last_wheel;
        self.wheel &= !wheel;
        self.last_wheel = wheel;
        let pad = PadState {
            buttons: wheel,
            left_trigger: f32::from(u8::from(buttons & MOUSE_LEFT != 0)),
            right_trigger: f32::from(u8::from(buttons & MOUSE_RIGHT != 0)),
            right_x: (dx * sensitivity).clamp(-1.0, 1.0) as f32,
            right_y: (-dy * sensitivity).clamp(-1.0, 1.0) as f32,
            ..PadState::default()
        };
        (pad, buttons, (dx as f32, dy as f32))
    }

    fn drop_travel(&mut self) {
        (self.dx, self.dy, self.wheel) = (0.0, 0.0, 0);
    }

    /// A physical pad is in use: the mouse's travel and the clicks that wait are dropped, a button held stays held.
    pub(super) fn give_way(&mut self) {
        self.drop_travel();
        self.clicks.settle();
    }

    /// The window let go of the mouse: no button is held and nothing waits.
    pub(super) fn clear(&mut self) {
        self.drop_travel();
        self.clicks.forget(|_| false);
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
            Reader(MouseLook::new(), 0)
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
    }
}
