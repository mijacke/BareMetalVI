//! The stand-in pad through the controls file (`BAREMETAL_CONTROLS_FILE`, #1245): the held keys, the mouse and the
//! host's controller go in, one pad comes out.
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use super::{
    LEFT, LEFT_SHOULDER, MOUSE_BUTTON4, MOUSE_BUTTON5, MOUSE_LEFT, MOUSE_MIDDLE, MOUSE_RIGHT,
    PadState, RIGHT, RIGHT_SHOULDER, TITLE_STATE, TitleState, bind, camera, merge_pad, play, ramp,
};

/// The stand-in pad through the controls file: its bindings, and what the last poll saw.
pub(super) struct Bound {
    play: play::Play,
    watcher: bind::Watcher,
    /// The host's controller at the last poll, past its dead zone and the file's `pad_*` lines.
    live: PadState,
    /// The steering by keys, which grows in place of a jump.
    steer: ramp::Steer,
}

impl Bound {
    pub(super) fn open() -> Option<Bound> {
        bind::path()?;
        Some(Bound {
            play: play::Play::with(bind::load()),
            watcher: bind::Watcher::default(),
            live: PadState::default(),
            steer: ramp::Steer::default(),
        })
    }

    /// The pad at a poll: the controller with the keys `down` (virtual keys; `pressed` those that just went down)
    /// and the mouse buttons `buttons` (GameInput's bits) held.
    pub(super) fn poll(
        &mut self,
        down: &[u8],
        pressed: &[u8],
        live: PadState,
        buttons: u32,
        now: u64,
    ) -> PadState {
        if let Some(bindings) = self.watcher.poll() {
            self.play.bindings = bindings;
        }
        self.live = PadState {
            buttons: self.play.bindings.remap(live.buttons),
            ..live
        };
        self.pad(down, pressed, PadState::default(), buttons, (0.0, 0.0), now)
    }

    /// The pad at a title read: as [`Self::poll`], with the mouse's `sample` (its stick, its clicks and its wheel)
    /// and its travel `motion` since the last read.
    pub(super) fn pad(
        &mut self,
        down: &[u8],
        pressed: &[u8],
        sample: PadState,
        buttons: u32,
        motion: (f32, f32),
        now: u64,
    ) -> PadState {
        let mut down = down.to_vec();
        let clicks = (if sample.left_trigger > 0.0 {
            MOUSE_LEFT
        } else {
            0
        }) | (if sample.right_trigger > 0.0 {
            MOUSE_RIGHT
        } else {
            0
        });
        down.extend(
            [
                (MOUSE_LEFT, 0x01),
                (MOUSE_RIGHT, 0x02),
                (MOUSE_MIDDLE, 0x04),
                (MOUSE_BUTTON4, 0x05),
                (MOUSE_BUTTON5, 0x06),
            ]
            .into_iter()
            .filter(|b| (buttons | clicks) & b.0 != 0)
            .map(|b| b.1),
        );
        // The bindings take the wheel as the d-pad's left and right.
        let wheel = (if sample.buttons & LEFT_SHOULDER != 0 {
            LEFT
        } else {
            0
        }) | (if sample.buttons & RIGHT_SHOULDER != 0 {
            RIGHT
        } else {
            0
        });
        // While the title asks for its look input the mouse is the camera itself, and not the stick's.
        let bindings = &self.play.bindings;
        let (camera, invert_y) = (
            bindings.option("mouse_camera") != 0.0,
            bindings.option("invert_y") != 0.0,
        );
        let stick = if camera && camera::live(now) {
            (0.0, 0.0)
        } else {
            (sample.right_x, sample.right_y)
        };
        let mouse = PadState {
            buttons: wheel,
            right_x: stick.0,
            right_y: stick.1,
            ..PadState::default()
        };
        let title = TITLE_STATE
            .get()
            .map_or_else(TitleState::default, |read| read());
        let (mut pad, look) = self
            .play
            .apply_pressed(mouse, &down, pressed, title, motion, now);
        camera::set_look(camera, look.paused, look.speed, invert_y);
        let modes = self.play.bindings.option("title_modes") != 0.0;
        pad.left_x = self.steer.step(pad.left_x, modes && title.driving, now);
        merge_pad(self.live, pad)
    }

    /// The mouse look's speed, over the switch's.
    pub(super) fn mouse_speed(&self) -> f64 {
        f64::from(self.play.bindings.option("sensitivity")).clamp(0.05, 10.0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MENU, title_state_from};
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering};

    /// Runs the test `name` in a program of its own, and says whether this is that program: the camera's state and the
    /// title's are the process's, and other tests look at them.
    fn alone(name: &str) -> bool {
        const INSIDE: &str = "TEST_BOUND_INSIDE";
        if std::env::var_os(INSIDE).is_some() {
            title_state_from(title);
            return true;
        }
        let path = module_path!().split_once("::").unwrap().1;
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{path}::{name}")])
            .env(INSIDE, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        false
    }

    const FOOT: u8 = 0;
    const WHEEL: u8 = 1;
    static PLACE: AtomicU8 = AtomicU8::new(FOOT);

    fn title() -> TitleState {
        let place = PLACE.load(Ordering::Relaxed);
        TitleState {
            driving: place == WHEEL,
            ..TitleState::default()
        }
    }

    fn bound(text: &str) -> Bound {
        Bound {
            play: play::Play::with(bind::Bindings::parse(text)),
            watcher: bind::Watcher::default(),
            live: PadState::default(),
            steer: ramp::Steer::default(),
        }
    }

    #[test]
    fn the_keys_steer_softly_at_the_wheel_only() {
        if !alone("the_keys_steer_softly_at_the_wheel_only") {
            return;
        }
        let steer = |bound: &mut Bound, keys: &[u8], live: PadState, polls: u64, now: &mut u64| {
            (0..polls)
                .map(|_| {
                    *now += 8_000;
                    bound.poll(keys, &[], live, 0, *now).left_x
                })
                .collect::<Vec<f32>>()
        };
        let none = PadState::default();
        let mut now = 1_000_000;
        let mut pc = bound("layout = pc");
        PLACE.store(FOOT, Ordering::Relaxed);
        assert_eq!(steer(&mut pc, b"D", none, 1, &mut now), [1.0], "on foot");
        steer(&mut pc, &[], none, 1, &mut now);

        PLACE.store(WHEEL, Ordering::Relaxed);
        let right = steer(&mut pc, b"D", none, 14, &mut now);
        assert!(right[0] > 0.0 && right[0] < 0.1, "no jump: {right:?}");
        assert!(right.windows(2).all(|w| w[0] < w[1]), "{right:?}");
        assert!(right[12] < 1.0 && right[13] == 1.0, "110 ms: {right:?}");
        let back = steer(&mut pc, &[], none, 8, &mut now);
        assert!(back[6] > 0.0 && back[7] == 0.0, "60 ms: {back:?}");
        // W is the whole gas at once.
        now += 8_000;
        assert_eq!(pc.poll(b"W", &[], none, 0, now).right_trigger, 1.0);
        // The title's read between two polls sees the same ramp, a little further on.
        let held = steer(&mut pc, b"A", none, 6, &mut now)[5];
        let seen = pc.pad(b"A", &[], none, 0, (0.0, 0.0), now + 4_000).left_x;
        assert!(seen < held && seen > held - 0.05, "{held} {seen}");
        steer(&mut pc, &[], none, 10, &mut now);

        // A controller steers as it is turned.
        let stick = PadState {
            left_x: 0.7,
            buttons: MENU,
            ..none
        };
        let pad = steer(&mut pc, &[], stick, 1, &mut now);
        assert_eq!(pad, [0.7]);

        // The classic layout takes nothing from the title: its keys are as they were.
        let mut classic = bound("layout = classic");
        assert_eq!(steer(&mut classic, b"D", none, 1, &mut now), [1.0]);
    }
}
