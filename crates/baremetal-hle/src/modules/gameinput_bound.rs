//! The stand-in pad through the controls file (`BAREMETAL_CONTROLS_FILE`, #1245): the held keys, the mouse and the
//! host's controller go in, one pad comes out.
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use super::{
    LEFT, LEFT_SHOULDER, MOUSE_BUTTON4, MOUSE_BUTTON5, MOUSE_LEFT, MOUSE_MIDDLE, MOUSE_RIGHT,
    PadState, RIGHT, RIGHT_SHOULDER, TITLE_STATE, TitleState, bind, camera, merge_pad, play,
};

/// The stand-in pad through the controls file: its bindings, and what the last poll saw.
pub(super) struct Bound {
    play: play::Play,
    watcher: bind::Watcher,
    /// The host's controller at the last poll, past its dead zone and the file's `pad_*` lines.
    live: PadState,
}

impl Bound {
    pub(super) fn open() -> Option<Bound> {
        bind::path()?;
        Some(Bound {
            play: play::Play::with(bind::load()),
            watcher: bind::Watcher::default(),
            live: PadState::default(),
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
        let (pad, look) = self
            .play
            .apply_pressed(mouse, &down, pressed, title, motion, now);
        camera::set_look(camera, look.paused, look.speed, invert_y);
        merge_pad(self.live, pad)
    }

    /// The mouse look's speed, over the switch's.
    pub(super) fn mouse_speed(&self) -> f64 {
        f64::from(self.play.bindings.option("sensitivity")).clamp(0.05, 10.0)
    }
}
