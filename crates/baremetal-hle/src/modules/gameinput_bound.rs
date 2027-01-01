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
        self.make(down, pressed, PadState::default(), buttons, (0.0, 0.0), now)
    }

    /// The pad at a title read: as [`Self::poll`], with the mouse's `sample` (its stick, its clicks and its wheel)
    /// and its travel `motion` since the last read. Called once for each read, as the camera counts them.
    pub(super) fn pad(
        &mut self,
        down: &[u8],
        pressed: &[u8],
        mut sample: PadState,
        buttons: u32,
        motion: (f32, f32),
        now: u64,
    ) -> PadState {
        // While the mouse is the camera itself it is not the stick's.
        let taken = camera::takes(now);
        if taken {
            (sample.right_x, sample.right_y) = (0.0, 0.0);
        }
        let pad = self.make(down, pressed, sample, buttons, motion, now);
        camera::title_read(taken, (pad.right_x, pad.right_y), now);
        pad
    }

    fn make(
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
        let mouse = PadState {
            buttons: wheel,
            right_x: sample.right_x,
            right_y: sample.right_y,
            ..PadState::default()
        };
        let title = TITLE_STATE
            .get()
            .map_or_else(TitleState::default, |read| read());
        let (mut pad, look) = self
            .play
            .apply_pressed(mouse, &down, pressed, title, motion, now);
        let bindings = &self.play.bindings;
        let modes = bindings.option("title_modes") != 0.0;
        camera::set_look(
            bindings.option("mouse_camera") != 0.0,
            look.paused || (modes && !title.playing),
            look.speed,
            bindings.option("invert_y") != 0.0,
        );
        // On the map and in a menu the stick is no wheel, whatever seat the player is in.
        let at_the_wheel = modes && title.driving && title.playing && !title.map;
        pad.left_x = self.steer.step(pad.left_x, at_the_wheel, now);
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
    const MAP: u8 = 2;
    const MENUS: u8 = 4;
    static PLACE: AtomicU8 = AtomicU8::new(FOOT);

    fn title() -> TitleState {
        let place = PLACE.load(Ordering::Relaxed);
        TitleState {
            driving: place & WHEEL != 0,
            map: place & MAP != 0,
            playing: place & MENUS == 0,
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

    /// A title as far as the mouse knows it: it reads the pad at the start of each frame, and asks for its look input
    /// only if the right stick was at rest then and there is a camera in the scene.
    struct Title {
        bound: Bound,
        now: u64,
        /// The cameras in the scene, each with what it has turned.
        cameras: Vec<f32>,
        /// The mouse's travel since the last read.
        travel: f32,
        /// The furthest the right stick was off its middle.
        stick: f32,
    }

    impl Title {
        fn new(layout: &str) -> Title {
            camera::hooked();
            Title {
                bound: bound(layout),
                now: 1_000_000,
                cameras: vec![0.0],
                travel: 0.0,
                stick: 0.0,
            }
        }

        /// A frame of `ms`, with `keys` held and the hand moving right by `counts` every 4 ms.
        fn frame(&mut self, ms: u64, keys: &[u8], counts: u16) -> PadState {
            let travel = std::mem::take(&mut self.travel);
            let sample = PadState {
                right_x: (travel * 0.025).clamp(-1.0, 1.0),
                ..PadState::default()
            };
            let pad = self
                .bound
                .pad(keys, &[], sample, 0, (travel, 0.0), self.now);
            self.stick = self.stick.max(pad.right_x.hypot(pad.right_y));
            if (pad.right_x, pad.right_y) == (0.0, 0.0) {
                let title_ms = (self.now / 1000) as u32;
                for (i, turned) in self.cameras.iter_mut().enumerate() {
                    // The second camera of a frame asks long after the first.
                    let at = self.now + (1 + 15 * i as u64) * 1000;
                    *turned += camera::asked_at(0x1_0000 * (i + 1), title_ms, at)
                        .map_or(0.0, |turn| turn.dx * turn.speed);
                }
            }
            for _ in 0..ms {
                self.now += 1000;
                if self.now.is_multiple_of(4_000) {
                    camera::add_motion_at(f64::from(counts), 0.0, self.now);
                    self.travel += f32::from(counts);
                }
                if self.now.is_multiple_of(8_000) {
                    self.bound.poll(keys, &[], PadState::default(), 0, self.now);
                }
            }
            pad
        }

        /// The same sweep of the hand, 2,400 counts in 2.4 seconds, over frames of `lengths` in turn, and a few frames
        /// after it with the hand at rest. What each camera turned, and the furthest the stick was off its middle.
        fn sweep(&mut self, lengths: &[u64]) -> (Vec<f32>, f32) {
            self.cameras.fill(0.0);
            self.stick = 0.0;
            let mut left = 2_400;
            for &ms in lengths.iter().cycle() {
                let ms = ms.min(left);
                self.frame(ms, &[], 4);
                left -= ms;
                if left == 0 {
                    break;
                }
            }
            for _ in 0..3 {
                self.frame(60, &[], 0);
            }
            (self.cameras.clone(), self.stick)
        }
    }

    #[test]
    fn the_same_sweep_turns_the_camera_the_same_whatever_the_frames_last() {
        if !alone("the_same_sweep_turns_the_camera_the_same_whatever_the_frames_last") {
            return;
        }
        let mut title = Title::new("layout = pc");
        title.frame(60, &[], 0);
        for lengths in [
            &[16][..],
            &[60],
            &[62],
            &[100],
            &[170],
            &[330],
            // One long frame, and a few, while the hand goes on: textures stream in.
            &[
                60, 60, 60, 60, 60, 60, 60, 60, 300, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60,
                60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60,
            ],
            &[16, 16, 300, 16, 16, 330, 60, 170],
        ] {
            let (turned, stick) = title.sweep(lengths);
            assert_eq!(turned, [2_400.0], "frames of {lengths:?} ms");
            assert_eq!(stick, 0.0, "frames of {lengths:?} ms");
        }
        // Two cameras, as the title goes from one to the other: each turns as far.
        title.cameras.push(0.0);
        for lengths in [&[16][..], &[62], &[170], &[330]] {
            let (turned, stick) = title.sweep(lengths);
            assert_eq!(turned, [2_400.0; 2], "frames of {lengths:?} ms");
            assert_eq!(stick, 0.0, "frames of {lengths:?} ms");
        }
    }

    #[test]
    fn the_view_does_not_jump_after_a_menu_or_the_map() {
        if !alone("the_view_does_not_jump_after_a_menu_or_the_map") {
            return;
        }
        let mut title = Title::new("layout = pc");
        for _ in 0..10 {
            title.frame(64, &[], 4);
        }
        for place in [MENUS, MAP] {
            title.cameras.fill(0.0);
            title.stick = 0.0;
            PLACE.store(place, Ordering::Relaxed);
            for _ in 0..8 {
                title.frame(64, &[], 4);
            }
            assert_eq!(title.cameras, [0.0]);
            // In a menu the mouse is the stick, as it was; on the map it is neither.
            assert_eq!(title.stick, if place == MENUS { 1.0 } else { 0.0 });
            // Back in play with the hand still: nothing is left over.
            title.frame(64, &[], 0);
            PLACE.store(FOOT, Ordering::Relaxed);
            title.frame(64, &[], 0);
            title.frame(64, &[], 0);
            assert_eq!(title.cameras, [0.0]);
            // And the next move turns the camera, all of it.
            title.stick = 0.0;
            title.frame(64, &[], 4);
            title.frame(64, &[], 0);
            assert_eq!((title.cameras[0], title.stick), (64.0, 0.0));
        }
    }

    #[test]
    fn after_a_cutscene_a_moving_hand_has_the_camera_again() {
        if !alone("after_a_cutscene_a_moving_hand_has_the_camera_again") {
            return;
        }
        let mut title = Title::new("layout = pc");
        title.frame(64, &[], 4);
        title.cameras.clear();
        for _ in 0..30 {
            title.frame(64, &[], 4);
        }
        assert_eq!(title.stick, 1.0, "no camera asks: the stick has the mouse");
        title.cameras.push(0.0);
        for _ in 0..10 {
            title.frame(64, &[], 4);
        }
        title.cameras.fill(0.0);
        title.stick = 0.0;
        for _ in 0..10 {
            title.frame(64, &[], 4);
        }
        assert_eq!((title.cameras[0], title.stick), (640.0, 0.0));
    }

    #[test]
    fn the_camera_keys_held_leave_no_travel_behind() {
        if !alone("the_camera_keys_held_leave_no_travel_behind") {
            return;
        }
        // With the mouse flying (the default) I, J, K and L do nothing, on foot too.
        let mut title = Title::new("layout = pc\nflight_mouse = 0");
        title.frame(64, &[], 0);
        for _ in 0..20 {
            assert_eq!(title.frame(64, b"L", 4).right_x, 1.0);
        }
        title.frame(64, b"L", 0);
        title.stick = 0.0;
        // Let go: the mouse is the camera at the first read.
        title.frame(64, &[], 4);
        title.frame(64, &[], 0);
        assert_eq!((title.cameras[0], title.stick), (64.0, 0.0));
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
        assert!(right[0] > 0.24 && right[0] < 0.3, "no jump: {right:?}");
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

        // On the map and in a menu A and D are not the wheel, should the seat be known there too.
        for place in [WHEEL | MAP, WHEEL | MENUS] {
            PLACE.store(place, Ordering::Relaxed);
            assert_eq!(steer(&mut pc, b"D", none, 1, &mut now), [1.0], "{place}");
            assert_eq!(steer(&mut pc, &[], none, 1, &mut now), [0.0], "{place}");
        }
        PLACE.store(WHEEL, Ordering::Relaxed);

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

    /// A key's press as [`super::super::press`] hands it on: it stays down until a read has shown it, and each change
    /// stays as it was shown for 15 ms.
    #[derive(Default)]
    struct Press {
        shown: bool,
        waiting: u8,
        at: u64,
    }

    impl Press {
        fn change(&mut self) {
            self.waiting += 1;
        }

        /// Whether the key is down for a poll at `now`.
        fn look(&self, now: u64) -> bool {
            self.shown ^ (self.waiting > 0 && now.saturating_sub(self.at) >= 15_000)
        }

        /// The same for a title read, which has then seen it.
        fn read(&mut self, now: u64) -> bool {
            if self.look(now) != self.shown {
                self.shown = !self.shown;
                self.waiting -= 1;
                self.at = now;
            }
            self.shown
        }
    }

    /// Each tap of D, wherever in a frame it begins, steers in at least one of the title's reads, and ends.
    #[test]
    fn a_short_tap_at_the_wheel_always_steers() {
        if !alone("a_short_tap_at_the_wheel_always_steers") {
            return;
        }
        PLACE.store(WHEEL, Ordering::Relaxed);
        let mut pc = bound("layout = pc");
        let none = PadState::default();
        let mut now = 1_000_000;
        for frame in [60_000u64, 71_000, 100_000, 170_000] {
            for tap in [30_000, 50_000, 60_000, 80_000] {
                for begins in (500..frame).step_by(3_000) {
                    let mut press = Press::default();
                    let (down, up) = (now + begins, now + begins + tap);
                    let mut shown = Vec::new();
                    // Reads each `frame`, polls each 8 ms, in steps of half a millisecond.
                    for at in (0..5 * frame).step_by(500).map(|at| now + at) {
                        if at == down || at == up {
                            press.change();
                        }
                        if (at - now).is_multiple_of(frame) {
                            let keys: &[u8] = if press.read(at) { b"D" } else { &[] };
                            shown.push(pc.pad(keys, &[], none, 0, (0.0, 0.0), at).left_x);
                        } else if at.is_multiple_of(8_000) {
                            let keys: &[u8] = if press.look(at) { b"D" } else { &[] };
                            pc.poll(keys, &[], none, 0, at);
                        }
                    }
                    assert!(
                        shown.iter().any(|&x| x > 0.24) && shown.last() == Some(&0.0),
                        "{} ms from {} ms on, in frames of {} ms: {shown:?}",
                        tap / 1000,
                        begins / 1000,
                        frame / 1000
                    );
                    now += 5 * frame;
                }
            }
        }
    }
}
