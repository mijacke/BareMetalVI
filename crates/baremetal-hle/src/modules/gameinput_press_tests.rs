//! The way of a press to the title: from the window's event, through the host's polls, to the title's reads (#1245).
//! Each test runs in a process of its own ([`alone`]), as the window's keys and mouse, the title's state and the
//! camera are the process's.

use std::sync::atomic::AtomicBool;

use super::*;
use baremetal_core::switches;

const PC: &str = "layout = pc\n";
const F5: u8 = 0x74;
const BRACKET_RIGHT: u8 = 0xDD;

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

    fn read(&self) -> PadState {
        let reading = self.reading(GAMEPAD_KIND, FALLBACK);
        let mut pad = PadState::default();
        assert!(gamepad_state(reading, &mut pad));
        reading_release(reading);
        pad
    }

    fn look_speed(&self) -> f64 {
        self.0.state().bound.as_ref().unwrap().mouse_speed()
    }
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
