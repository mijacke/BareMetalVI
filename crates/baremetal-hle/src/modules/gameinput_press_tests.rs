//! The way of a press to the title: from the window's event, through the host's polls, to the title's reads (#1245).
//! Each test runs in a process of its own ([`alone`]), as the window's keys and mouse, the title's state and the
//! camera are the process's.

use std::sync::atomic::AtomicBool;

use super::*;
use baremetal_core::switches;

const PC: &str = "layout = pc\n";
const ESC: u8 = 0x1B;
const SHIFT: u8 = 0xA0;
const CAPS_LOCK: u8 = 0x14;
const F5: u8 = 0x74;
const BRACKET_RIGHT: u8 = 0xDD;
/// A notch of the wheel away from the player, towards the player.
const UP_NOTCH: u32 = LEFT;
const DOWN_NOTCH: u32 = RIGHT;

/// Runs `test` in a process of its own, with a controls file of the text `controls` if there is one, and with
/// `setting`, a switch and its value.
fn alone(
    name: &str,
    controls: Option<&str>,
    setting: Option<(switches::Switch, &str)>,
    test: fn(),
) {
    const CHILD: &str = "TEST_GAMEINPUT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return test();
    }
    let folder = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            &format!("modules::gameinput::press_tests::{name}"),
        ])
        .env(CHILD, "1");
    for switch in [
        switches::CONTROLS_FILE,
        switches::INPUT_LATCH,
        switches::KEYS,
        switches::KEYS_FILE,
        switches::MOUSE,
        switches::MOUSE_LOOK,
        switches::MOUSE_LOOK_SENSITIVITY,
        switches::STICK_DEADZONE,
    ] {
        child.env_remove(switch.name);
    }
    if let Some(text) = controls {
        let file = folder.path().join("controls.txt");
        std::fs::write(&file, text).unwrap();
        child.env(switches::CONTROLS_FILE.name, file);
    }
    if let Some((switch, value)) = setting {
        child.env(switch.name, value);
    }
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    // A name that no test has ends well too, with no test run.
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
}

static DRIVING: AtomicBool = AtomicBool::new(false);
static MAP: AtomicBool = AtomicBool::new(false);
static IN_MENU: AtomicBool = AtomicBool::new(false);

fn title_state() -> TitleState {
    TitleState {
        driving: DRIVING.load(Ordering::SeqCst),
        map: MAP.load(Ordering::SeqCst),
        playing: !IN_MENU.load(Ordering::SeqCst),
        ..TitleState::default()
    }
}

/// The host's input as in a run, apart from the thread that polls it, and a title that reads it.
struct Run(&'static Hub);

impl Run {
    fn new() -> Run {
        title_state_from(title_state);
        Run(Hub::open(host()))
    }

    /// A run in which the title has read once.
    fn started() -> Run {
        let run = Run::new();
        assert_eq!(run.frame(), PadState::default());
        run
    }

    /// A frame of the title goes by, with three polls (an odd number, so that what each poll would turn round shows),
    /// and the title reads the pad at its end.
    fn frame(&self) -> PadState {
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(6));
            self.0.poll();
        }
        self.read()
    }

    fn reading(&self, kind: u32, device: usize) -> *const Reading {
        let mut out = std::ptr::null();
        let hub = self.0;
        assert_eq!(
            current_reading(&hub.object, kind, &hub.devices[device], &mut out),
            S_OK
        );
        out.cast()
    }

    /// The polls of `ms` milliseconds without a read.
    fn polls(&self, ms: u64) {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_millis(ms) {
            std::thread::sleep(POLL);
            self.0.poll();
        }
    }

    fn read(&self) -> PadState {
        let reading = self.reading(GAMEPAD_KIND, FALLBACK);
        let mut pad = PadState::default();
        assert!(gamepad_state(reading, &mut pad));
        reading_release(reading);
        pad
    }

    /// The keyboard as the title reads it: virtual keys and scan codes.
    fn keyboard(&self) -> Vec<(u8, u32)> {
        let reading = self.reading(KEYBOARD_KIND, KEYBOARD);
        let mut keys = [KeyState::default(); 8];
        let count = key_state(reading, 8, keys.as_mut_ptr()) as usize;
        reading_release(reading);
        keys[..count]
            .iter()
            .map(|k| (k.virtual_key, k.scan_code))
            .collect()
    }

    fn look_speed(&self) -> f64 {
        self.0.state().bound.as_ref().unwrap().mouse_speed()
    }
}

fn tap(vk: u8) {
    set_live_key(vk, true);
    set_live_key(vk, false);
}

fn click(button: i64) {
    set_live_mouse_button(button, true);
    set_live_mouse_button(button, false);
}

/// What a real run does with a key that acts once a press: the poll or the read that sees it first tells the
/// bindings, and no later one does.
#[test]
fn polls_and_reads_tell_the_bindings_of_each_press_once() {
    alone(
        "polls_and_reads_tell_the_bindings_of_each_press_once",
        Some(PC),
        None,
        || {
            DRIVING.store(true, Ordering::SeqCst);
            // F5 is down at the first poll already: the on-foot keys come, once, however long it is held.
            set_live_key(F5, true);
            set_live_key(b'W', true);
            let run = Run::new();
            for frame in 0..4 {
                let pad = run.frame();
                assert_eq!((pad.left_y, pad.right_trigger), (1.0, 0.0), "frame {frame}");
            }
            set_live_key(F5, false);
            assert_eq!(run.frame().left_y, 1.0);
            // Two keys go down before one poll: both act, once each. W is the gas again.
            set_live_key(F5, true);
            set_live_key(BRACKET_RIGHT, true);
            for frame in 0..4 {
                let pad = run.frame();
                assert_eq!((pad.left_y, pad.right_trigger), (0.0, 1.0), "frame {frame}");
                assert!((run.look_speed() - 1.15).abs() < 1e-3, "frame {frame}");
            }
            for vk in [F5, BRACKET_RIGHT, b'W'] {
                set_live_key(vk, false);
            }
            // A number key held for longer than its run of the weapon wheel does not start another.
            DRIVING.store(false, Ordering::SeqCst);
            run.frame();
            set_live_key(b'3', true);
            assert_eq!(run.frame().buttons, LEFT_SHOULDER);
            let begun = Instant::now();
            while begun.elapsed() < Duration::from_millis(620) {
                run.frame();
            }
            assert_eq!(run.frame(), PadState::default());
        },
    );
}

#[test]
fn a_key_that_acts_once_acts_once_for_each_tap() {
    alone(
        "a_key_that_acts_once_acts_once_for_each_tap",
        Some(PC),
        None,
        || {
            DRIVING.store(true, Ordering::SeqCst);
            let run = Run::started();
            set_live_key(b'W', true);
            assert_eq!(run.frame().right_trigger, 1.0);
            tap(F5);
            for frame in 0..4 {
                assert_eq!(run.frame().right_trigger, 0.0, "frame {frame}");
            }
            // Two taps in one frame: there and back.
            tap(F5);
            tap(F5);
            let gas: Vec<f32> = (0..6).map(|_| run.frame().right_trigger).collect();
            assert_eq!(gas, [1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
            // A read that is the first to see a tap acts on it, and the polls after it do not.
            tap(F5);
            let gas = [run.read(), run.frame(), run.frame()].map(|pad| pad.right_trigger);
            assert_eq!(gas, [1.0, 1.0, 1.0]);
        },
    );
}

/// The down and the up of a tap with no poll between them, on the fixed table of keys.
fn one_tap() {
    let run = Run::started();
    tap(0x0D); // Enter
    assert_eq!(run.frame().buttons, A);
    assert_eq!(run.frame().buttons, 0);
    assert_eq!(run.frame().buttons, 0);
    // Nor does the title have to wait for a poll.
    std::thread::sleep(Duration::from_millis(20));
    tap(0x0D);
    assert_eq!(run.read().buttons, A);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(run.read().buttons, 0);
    // A tap that polls saw go by before the read.
    set_live_key(0x0D, true);
    run.0.poll();
    set_live_key(0x0D, false);
    assert_eq!(run.frame().buttons, A);
    assert_eq!(run.frame().buttons, 0);
}

#[test]
fn a_tap_between_two_reads_is_one_press() {
    alone("a_tap_between_two_reads_is_one_press", None, None, one_tap);
}

#[test]
fn a_tap_between_two_reads_is_one_press_with_a_controls_file() {
    alone(
        "a_tap_between_two_reads_is_one_press_with_a_controls_file",
        Some(PC),
        None,
        one_tap,
    );
}

#[test]
fn a_tap_reaches_the_title_with_the_mouse_look_off() {
    alone(
        "a_tap_reaches_the_title_with_the_mouse_look_off",
        Some(PC),
        Some((switches::MOUSE_LOOK, "0")),
        one_tap,
    );
}

/// The stick has no latch of its own: the memory is before the layout.
#[test]
fn a_tap_on_w_is_a_full_stick_in_one_read() {
    alone("a_tap_on_w_is_a_full_stick_in_one_read", None, None, || {
        let run = Run::started();
        tap(b'W');
        add_live_mouse_motion(20.0, 0.0);
        let pad = run.frame();
        assert_eq!((pad.left_y, pad.right_x), (1.0, 0.5));
        assert_eq!(run.frame(), PadState::default());
    });
}

#[test]
fn two_taps_between_two_reads_are_two_presses() {
    alone(
        "two_taps_between_two_reads_are_two_presses",
        Some(PC),
        None,
        || {
            let run = Run::started();
            tap(b'E');
            tap(b'E');
            let seen: Vec<u32> = (0..5).map(|_| run.frame().buttons).collect();
            assert_eq!(seen, [RIGHT, 0, RIGHT, 0, 0]);
            // Held when the title read it, let go and pressed again before the next read: the release comes first.
            set_live_key(b'E', true);
            assert_eq!(run.frame().buttons, RIGHT);
            set_live_key(b'E', false);
            set_live_key(b'E', true);
            let seen: Vec<u32> = (0..3).map(|_| run.frame().buttons).collect();
            assert_eq!(seen, [0, RIGHT, RIGHT]);
        },
    );
}

#[test]
fn a_held_key_that_repeats_is_one_press() {
    alone(
        "a_held_key_that_repeats_is_one_press",
        Some(PC),
        None,
        || {
            let run = Run::started();
            for _ in 0..4 {
                set_live_key(b'E', true);
                set_live_key(b'E', true);
                assert_eq!(run.frame().buttons, RIGHT);
            }
            set_live_key(b'E', false);
            for _ in 0..3 {
                assert_eq!(run.frame().buttons, 0);
            }
        },
    );
}

#[test]
fn two_clicks_between_two_reads_are_two_shots() {
    alone(
        "two_clicks_between_two_reads_are_two_shots",
        Some(PC),
        None,
        || {
            let run = Run::started();
            click(0);
            click(0);
            let seen: Vec<f32> = (0..5).map(|_| run.frame().right_trigger).collect();
            assert_eq!(seen, [1.0, 0.0, 1.0, 0.0, 0.0]);
            // Let go and pulled again between two reads.
            set_live_mouse_button(0, true);
            assert_eq!(run.frame().right_trigger, 1.0);
            set_live_mouse_button(0, false);
            set_live_mouse_button(0, true);
            let seen: Vec<f32> = (0..3).map(|_| run.frame().right_trigger).collect();
            assert_eq!(seen, [0.0, 1.0, 1.0]);
            // The middle and side buttons are remembered too.
            set_live_mouse_button(0, false);
            run.frame();
            click(2);
            assert_eq!(run.frame().buttons, RIGHT_STICK);
            click(4);
            assert_eq!(run.frame().buttons, RIGHT_SHOULDER);
            assert_eq!(run.frame(), PadState::default());
        },
    );
}

#[test]
fn each_notch_of_the_wheel_is_a_press_also_with_shift_held() {
    alone(
        "each_notch_of_the_wheel_is_a_press_also_with_shift_held",
        Some(PC),
        None,
        || {
            let run = Run::started();
            let frames = |n| (0..n).map(|_| run.frame().buttons).collect::<Vec<u32>>();
            add_live_mouse_wheel(0.0, 1.0, false);
            add_live_mouse_wheel(0.0, 1.0, false);
            assert_eq!(frames(5), [UP_NOTCH, 0, UP_NOTCH, 0, 0]);
            // In order, and never both at once.
            add_live_mouse_wheel(0.0, 1.0, false);
            add_live_mouse_wheel(0.0, -1.0, false);
            assert_eq!(frames(3), [UP_NOTCH, DOWN_NOTCH, 0]);
            set_live_key(SHIFT, true);
            assert_eq!(frames(1), [LEFT_STICK]);
            add_live_mouse_wheel(-1.0, 0.0, false);
            assert_eq!(frames(2), [LEFT_STICK | DOWN_NOTCH, LEFT_STICK]);
            set_live_key(SHIFT, false);
            assert_eq!(frames(1), [0]);
            // A fast swipe on a trackpad, over before the title reads, is one.
            for _ in 0..20 {
                add_live_mouse_swipe(0.0, 6.0, false);
            }
            assert_eq!(frames(4), [UP_NOTCH, 0, 0, 0]);
        },
    );
}

#[test]
fn an_escape_tap_in_play_opens_the_menu_and_does_not_close_it() {
    alone(
        "an_escape_tap_in_play_opens_the_menu_and_does_not_close_it",
        Some(PC),
        None,
        || {
            let run = Run::started();
            tap(ESC);
            assert_eq!(run.frame().buttons, MENU);
            // The title pauses on that.
            IN_MENU.store(true, Ordering::SeqCst);
            for _ in 0..3 {
                assert_eq!(run.frame().buttons, 0);
            }
            // The next tap is back.
            tap(ESC);
            assert_eq!(run.frame().buttons, B);
            IN_MENU.store(false, Ordering::SeqCst);
            assert_eq!(run.frame().buttons, 0);
            // Pressed again before the title has seen the release: still Menu, then back.
            tap(ESC);
            tap(ESC);
            assert_eq!(run.frame().buttons, MENU);
            IN_MENU.store(true, Ordering::SeqCst);
            assert_eq!(run.frame().buttons, 0);
            assert_eq!(run.frame().buttons, B);
            assert_eq!(run.frame().buttons, 0);
        },
    );
}

#[test]
fn losing_the_window_drops_what_waits_and_lets_go() {
    alone(
        "losing_the_window_drops_what_waits_and_lets_go",
        Some(PC),
        None,
        || {
            let run = Run::started();
            set_live_key(b'W', true);
            set_live_mouse_button(1, true);
            let pad = run.frame();
            assert_eq!((pad.left_y, pad.left_trigger), (1.0, 1.0));
            tap(b'E');
            tap(b'E');
            click(0);
            add_live_mouse_wheel(0.0, 1.0, false);
            set_live_key(b'W', false);
            set_live_key(b'W', true);
            release_live_keys();
            release_live_mouse();
            assert!(!is_live_key_down(b'W'));
            // At once, and for good.
            assert_eq!(run.read(), PadState::default());
            for _ in 0..3 {
                assert_eq!(run.frame(), PadState::default());
            }
            assert!(run.keyboard().is_empty());
        },
    );
}

/// Keys, clicks and the wheel, each more than once.
fn press_about() {
    for _ in 0..5 {
        tap(0x0D); // Enter
        tap(b'E');
        click(0);
        add_live_mouse_wheel(0.0, 1.0, false);
    }
}

/// The window is there minutes before the title asks for its input.
#[test]
fn what_was_pressed_before_the_title_began_to_read_does_not_arrive() {
    alone(
        "what_was_pressed_before_the_title_began_to_read_does_not_arrive",
        Some(PC),
        None,
        || {
            press_about();
            let run = Run::new();
            // Nor what is pressed between the host's start and the title's first read.
            run.polls(30);
            press_about();
            for frame in 0..12 {
                assert_eq!(run.frame(), PadState::default(), "frame {frame}");
                assert!(run.keyboard().is_empty(), "frame {frame}");
            }
            // From then on a tap waits.
            tap(b'E');
            assert_eq!(run.frame().buttons, RIGHT);
            assert_eq!(run.keyboard(), [(b'E', 0x12)]);
        },
    );
}

#[test]
fn what_was_pressed_while_the_title_did_not_read_for_two_seconds_does_not_arrive() {
    alone(
        "what_was_pressed_while_the_title_did_not_read_for_two_seconds_does_not_arrive",
        Some(PC),
        None,
        || {
            let run = Run::started();
            assert!(run.keyboard().is_empty());
            press_about();
            set_live_key(b'W', true);
            run.polls(2_050);
            for frame in 0..12 {
                // Only what is held.
                let walk = PadState {
                    left_y: 1.0,
                    ..PadState::default()
                };
                assert_eq!(run.frame(), walk, "frame {frame}");
                assert_eq!(run.keyboard(), [(b'W', 0x11)], "frame {frame}");
            }
        },
    );
}

#[test]
fn a_click_counts_right_after_a_controller_was_in_use() {
    alone(
        "a_click_counts_right_after_a_controller_was_in_use",
        Some(PC),
        None,
        || {
            let run = Run::started();
            set_live_pad(ControllerSnapshot {
                a: true,
                ..Default::default()
            });
            for _ in 0..115 {
                click(0);
                add_live_mouse_wheel(0.0, 1.0, false);
                let pad = run.frame();
                assert_eq!((pad.buttons, pad.right_trigger), (A, 0.0));
            }
            release_live_pad();
            click(0);
            add_live_mouse_wheel(0.0, 1.0, false);
            let pad = run.frame();
            assert_eq!((pad.buttons, pad.right_trigger), (UP_NOTCH, 1.0));
            assert_eq!(run.frame(), PadState::default());
        },
    );
}

/// The title reads the keyboard beside the pad: what one of them has seen still waits for the other.
#[test]
fn the_keyboard_and_the_pad_each_see_a_tap() {
    alone(
        "the_keyboard_and_the_pad_each_see_a_tap",
        Some(PC),
        None,
        || {
            let run = Run::started();
            assert!(run.keyboard().is_empty());
            tap(b'E');
            assert!(!is_live_key_down(b'E'), "the keys down now, not those kept");
            assert_eq!(run.frame().buttons, RIGHT);
            assert_eq!(run.frame().buttons, 0);
            assert_eq!(run.keyboard(), [(b'E', 0x12)]);
            run.frame();
            assert!(run.keyboard().is_empty());
            // Caps Lock comes as a press and a release in one.
            tap(CAPS_LOCK);
            assert_eq!(run.keyboard(), [(CAPS_LOCK, 0x3A)]);
            assert_eq!(run.frame().buttons, LEFT_STICK | RIGHT_STICK);
        },
    );
}

/// The window gives each change of Caps Lock as a press of 120 ms. Under about 8 frames a second that is over before the
/// title reads, here in the middle of a frame of 190 ms.
#[test]
fn a_change_of_caps_lock_is_one_press_at_five_frames_a_second() {
    alone(
        "a_change_of_caps_lock_is_one_press_at_five_frames_a_second",
        Some(PC),
        None,
        || {
            let run = Run::started();
            assert!(run.keyboard().is_empty());
            for _ in 0..2 {
                run.polls(30);
                set_live_key(CAPS_LOCK, true);
                run.polls(120);
                set_live_key(CAPS_LOCK, false);
                run.polls(40);
                assert_eq!(run.read().buttons, LEFT_STICK | RIGHT_STICK);
                assert_eq!(run.keyboard(), [(CAPS_LOCK, 0x3A)]);
                run.polls(190);
                assert_eq!(run.read(), PadState::default());
                assert!(run.keyboard().is_empty());
            }
        },
    );
}

/// On the map the bindings tell a click from a drag by how long the button was down, so what waits for the title
/// must not make a click longer or a second drag a click.
#[test]
fn on_the_map_a_click_is_a_and_a_second_drag_is_none() {
    alone(
        "on_the_map_a_click_is_a_and_a_second_drag_is_none",
        Some(PC),
        None,
        || {
            let run = Run::started();
            MAP.store(true, Ordering::SeqCst);
            run.frame();
            set_live_mouse_button(0, true);
            run.0.poll();
            set_live_mouse_button(0, false);
            let begun = Instant::now();
            let mut clicked = false;
            while begun.elapsed() < Duration::from_millis(250) {
                clicked |= run.frame().buttons == A;
            }
            assert!(clicked);
            assert_eq!(run.frame().buttons, 0);
            // At five frames a second too: the click ends with the hand, and its A begins then, not after the read. More
            // than one try, as the A lasts 120 ms and a busy Mac can be late for it.
            let slow_click = || {
                run.polls(20);
                set_live_mouse_button(0, true);
                run.polls(50);
                set_live_mouse_button(0, false);
                run.polls(20);
                let seen = run.read().buttons == A;
                run.polls(190);
                seen | (run.read().buttons == A)
            };
            assert!((0..3).any(|_| slow_click()));
            run.polls(190);
            assert_eq!(run.read().buttons, 0);
            // Dragged, let go and taken again within one frame.
            set_live_mouse_button(0, true);
            run.frame();
            add_live_mouse_motion(40.0, 0.0);
            assert!(run.frame().left_x < 0.0);
            set_live_mouse_button(0, false);
            set_live_mouse_button(0, true);
            for _ in 0..4 {
                assert_eq!(run.frame().buttons, 0);
            }
        },
    );
}

/// `BAREMETAL_INPUT_LATCH` is the controller's, also with a controls file.
#[test]
fn the_latch_keeps_a_controllers_tap_with_a_controls_file() {
    alone(
        "the_latch_keeps_a_controllers_tap_with_a_controls_file",
        Some(PC),
        Some((switches::INPUT_LATCH, "1")),
        || {
            let run = Run::started();
            set_live_pad(ControllerSnapshot {
                a: true,
                ..Default::default()
            });
            run.0.poll();
            release_live_pad();
            assert_eq!(run.frame().buttons, A);
            assert_eq!(run.frame().buttons, 0);
            // Together with the keys' own memory.
            tap(b'E');
            assert_eq!(run.frame().buttons, RIGHT);
            assert_eq!(run.frame().buttons, 0);
        },
    );
}
