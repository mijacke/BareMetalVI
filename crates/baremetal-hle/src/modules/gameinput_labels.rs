//! The keys the on-screen prompts show (`BAREMETAL_BUTTON_HINTS`), as the controls file binds them (#1245).
//!
//! A control has one list of keys for each place the player can be in ([`KeyLabels`]), and [`key_context`] says
//! which list holds now. Every key of a list sends its control there: the lists follow what [`super::play`] does.
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::sync::atomic::{AtomicU8, Ordering};

pub use super::play::Context as KeyContext;
use super::{bind, mouse_look_on, play};

/// The keys the on-screen prompts show for each pad control, first choice first, in each [`KeyContext`]. A right
/// stick direction with an empty list is the mouse's; any other control without a key that has a label keeps its
/// pad picture.
pub struct KeyLabels {
    /// The key that, held, gives the right stick to the mouse (`right_stick_drag`).
    pub right_drag: Option<u8>,
    pub play: PromptKeys,
    pub menu: PromptKeys,
    pub drive: PromptKeys,
    pub flight: PromptKeys,
}

pub type PromptKeys = Vec<(baremetal_core::pad::PadControl, Vec<u8>)>;

/// What the prompts show, as the controls file binds it. `None` without the file.
pub fn bound_keys() -> Option<KeyLabels> {
    bind::path()?;
    Some(key_labels(&bind::load(), mouse_look_on()))
}

fn key_labels(bindings: &bind::Bindings, mouse: bool) -> KeyLabels {
    let keys = |context| prompt_keys(bindings, context, mouse);
    KeyLabels {
        // Without the mouse the key gives the stick to nothing.
        right_drag: bindings
            .keys("right_stick_drag")
            .first()
            .copied()
            .filter(|_| mouse),
        play: keys(KeyContext::Foot),
        menu: keys(KeyContext::Menu),
        drive: keys(KeyContext::Drive),
        flight: keys(KeyContext::Flight),
    }
}

/// The key of the hotwire's prompt (`spin`), if the controls file binds one.
pub fn spin_key() -> Option<u8> {
    bind::path()?;
    bind::load().keys("spin").first().copied()
}

/// The option `name` as the controls file sets it, else its layout's. `None` without the file, and for a name that
/// is no option.
pub fn controls_option(name: &str) -> Option<f32> {
    bind::path()?;
    bind::OPTIONS
        .iter()
        .any(|(option, _)| *option == name)
        .then(|| bind::load().option(name))
}

/// The set of keys the last read of the bindings went by; the front end's until the first. The prompts ask for it
/// each frame, on the title's own threads, so it is one atomic and no lock.
static CONTEXT: AtomicU8 = AtomicU8::new(KeyContext::Menu as u8);

pub(super) fn set_key_context(context: KeyContext) {
    CONTEXT.store(context as u8, Ordering::Relaxed);
}

/// Which keys do what they do now: on foot, in menus and on the map, at the wheel or flying.
pub fn key_context() -> KeyContext {
    let now = CONTEXT.load(Ordering::Relaxed);
    [KeyContext::Menu, KeyContext::Drive, KeyContext::Flight]
        .into_iter()
        .find(|&context| context as u8 == now)
        .unwrap_or(KeyContext::Foot)
}

/// Stands for no key, in a list that must be neither empty (the mouse's) nor name a key that does nothing there.
const NO_KEY: u8 = 0;

/// Each control's keys in `context`. `mouse`: the mouse is on the pad.
fn prompt_keys(bindings: &bind::Bindings, context: KeyContext, mouse: bool) -> PromptKeys {
    use KeyContext::{Drive, Flight, Foot, Menu};
    use baremetal_core::pad::PadControl as C;
    let of = |actions: &[&str]| {
        actions
            .iter()
            .flat_map(|a| bindings.keys(a))
            .copied()
            .collect::<Vec<u8>>()
    };
    // Without its modes the layout has one set of keys.
    let context = if bindings.option("title_modes") == 0.0
        || (context == Drive && bindings.option("keyboard_driving") == 0.0)
    {
        Foot
    } else {
        context
    };
    let actions: [(C, &[&str]); 20] = [
        (C::Menu, &["menu", "pause"]),
        (C::View, &["view", "map"]),
        (
            C::A,
            if context == Menu {
                &["confirm", "sprint"]
            } else {
                &["sprint", "confirm"]
            },
        ),
        (C::B, &["cancel", "reload"]),
        (C::X, &["jump", "melee"]),
        (C::Y, &["enter_vehicle"]),
        (C::Up, &["dpad_up"]),
        (C::Down, &["dpad_down"]),
        (C::Left, &["dpad_left"]),
        (C::Right, &["dpad_right", "interact"]),
        (C::LeftShoulder, &["weapon_wheel"]),
        (C::RightShoulder, &["cover"]),
        (C::LeftStick, &["crouch", "focus"]),
        (C::RightStick, &["look_behind", "focus"]),
        (C::LeftTrigger, &["aim_key"]),
        (C::RightTrigger, &["shoot_key"]),
        (C::LeftStickUp, &["move_up"]),
        (C::LeftStickDown, &["move_down"]),
        (C::LeftStickLeft, &["move_left"]),
        (C::LeftStickRight, &["move_right"]),
    ];
    let mut keys: PromptKeys = actions
        .into_iter()
        .map(|(control, names)| (control, of(names)))
        .collect();
    // As the bindings have it once the vehicle has claimed its keys: Q is the radio at the wheel, though it is also
    // on `cover`.
    let claimed = play::claimed_keys(bindings, context == Drive, context == Flight);
    let mouse_flies = bindings.option("flight_mouse") != 0.0;
    // With the mouse flying, I / J / K / L are not the stick.
    let stick = |action: &str| {
        let mut keys = of(&[action]);
        keys.retain(|key| !(mouse_flies && b"IJKL".contains(key)));
        keys
    };
    for (control, bound) in &mut keys {
        bound.retain(|key| !claimed.contains(key));
        let and_on_foot = |mut keys: Vec<u8>| {
            keys.extend_from_slice(bound);
            keys
        };
        *bound = match (context, *control) {
            (Drive, C::Left) => and_on_foot(of(&["radio_wheel"])),
            (Drive, C::RightShoulder) => and_on_foot(vec![play::MOUSE_LEFT]),
            (Drive, C::RightTrigger) => of(&["drive_gas", "move_up"]),
            (Drive, C::LeftTrigger) => of(&["drive_brake", "move_down"]),
            (Drive, C::LeftStickLeft) => of(&["drive_left", "move_left"]),
            (Drive, C::LeftStickRight) => of(&["drive_right", "move_right"]),
            (Drive, C::LeftStickUp) => vec![0xA0],
            (Drive, C::LeftStickDown) => vec![0xA2],
            (Drive, C::A) => of(&["handbrake"]),
            (Drive, C::X) => of(&["headlights"]),
            (Drive, C::LeftStick) => and_on_foot(of(&["horn"])),
            (Flight, C::LeftStick) => and_on_foot(of(&["flight_gear"])),
            (Flight, C::LeftStickUp) => stick("flight_pitch_down"),
            (Flight, C::LeftStickDown) => stick("flight_pitch_up"),
            (Flight, C::LeftStickLeft) => stick("flight_roll_left"),
            (Flight, C::LeftStickRight) => stick("flight_roll_right"),
            (Flight, C::RightTrigger) => of(&["flight_throttle_up"]),
            (Flight, C::LeftTrigger) => of(&["flight_throttle_down"]),
            (Flight, C::X) => of(&["flight_yaw_left"]),
            (Flight, C::B) => of(&["flight_yaw_right"]),
            (Flight, C::RightShoulder) => of(&["flight_fire"]),
            // In a menu the menu key is back, and `reload` does nothing.
            (Menu, C::Menu) => of(&["pause"]),
            (Menu, C::B) => of(&["cancel", "menu"]),
            // The map shares these labels, and there the scroll wheel has the triggers.
            (Menu, C::LeftTrigger | C::RightTrigger) => Vec::new(),
            _ => continue,
        };
    }
    // On the map the mouse's buttons are not what the file binds them to.
    if !mouse || context == Menu {
        for (_, bound) in &mut keys {
            bound.retain(|key| !is_mouse_button(*key));
        }
    }
    for (control, action) in [
        (C::RightStickUp, "right_stick_up"),
        (C::RightStickDown, "right_stick_down"),
        (C::RightStickLeft, "right_stick_left"),
        (C::RightStickRight, "right_stick_right"),
    ] {
        let bound = match (context, mouse) {
            // On the map nothing is the right stick.
            (Menu, _) => vec![NO_KEY],
            // The mouse is the stick that flies, and the keys are not read.
            (Flight, _) if mouse_flies || !mouse => vec![NO_KEY],
            (_, true) => Vec::new(),
            (_, false) => match stick(action) {
                idle if idle.is_empty() => vec![NO_KEY],
                keys => keys,
            },
        };
        keys.push((control, bound));
    }
    keys
}

fn is_mouse_button(key: u8) -> bool {
    matches!(key, 1 | 2 | 4 | 5 | 6)
}

#[cfg(test)]
mod tests {
    use baremetal_core::pad::PadControl as C;
    use bind::Bindings;
    use play::{MOUSE_LEFT, Play, Title};

    use super::super::{
        A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
        RIGHT_STICK, UP, VIEW, X, Y, now, title_state_from,
    };
    use super::*;

    const FOOT: Title = Title {
        driving: false,
        flying: false,
        map: false,
        unarmed: false,
        playing: true,
    };
    const WHEEL: Title = Title {
        driving: true,
        ..FOOT
    };
    const PILOT: Title = Title {
        flying: true,
        ..FOOT
    };
    const MAP: Title = Title { map: true, ..FOOT };
    const FRONT_END: Title = Title {
        playing: false,
        ..FOOT
    };

    fn pc(text: &str) -> Bindings {
        Bindings::parse(&format!("layout = pc\n{text}"))
    }

    fn keys_of(labels: &PromptKeys, control: C) -> &[u8] {
        &labels.iter().find(|(c, _)| *c == control).unwrap().1
    }

    /// The pad with `key` alone held.
    fn held(bindings: &Bindings, title: Title, key: u8) -> PadState {
        Play::with(bindings.clone())
            .apply(PadState::default(), &[key], title, (0.0, 0.0), 0)
            .0
    }

    /// Whether `pad` has `control` pressed, or its stick pushed that way.
    fn has(pad: &PadState, control: C) -> bool {
        let button = |bit| pad.buttons & bit != 0;
        match control {
            C::Menu => button(MENU),
            C::View => button(VIEW),
            C::A => button(A),
            C::B => button(B),
            C::X => button(X),
            C::Y => button(Y),
            C::Up => button(UP),
            C::Down => button(DOWN),
            C::Left => button(LEFT),
            C::Right => button(RIGHT),
            C::LeftShoulder => button(LEFT_SHOULDER),
            C::RightShoulder => button(RIGHT_SHOULDER),
            C::LeftStick => button(LEFT_STICK),
            C::RightStick => button(RIGHT_STICK),
            C::LeftTrigger => pad.left_trigger > 0.5,
            C::RightTrigger => pad.right_trigger > 0.5,
            C::LeftStickUp => pad.left_y > 0.5,
            C::LeftStickDown => pad.left_y < -0.5,
            C::LeftStickLeft => pad.left_x < -0.5,
            C::LeftStickRight => pad.left_x > 0.5,
            C::RightStickUp => pad.right_y > 0.5,
            C::RightStickDown => pad.right_y < -0.5,
            C::RightStickLeft => pad.right_x < -0.5,
            C::RightStickRight => pad.right_x > 0.5,
        }
    }

    #[test]
    fn menu_prompts_prefer_confirm_and_fall_back_to_gameplay() {
        let first = |text, context| keys_of(&prompt_keys(&pc(text), context, true), C::A)[0];
        assert_eq!(first("", KeyContext::Foot), 0x20);
        assert_eq!(first("", KeyContext::Menu), 0x0D);
        assert_eq!(first("confirm = none", KeyContext::Menu), 0x20);
        assert_eq!(first("sprint = none", KeyContext::Foot), 0x0D);
    }

    #[test]
    fn prompts_follow_the_enabled_keyboard_and_mouse_bindings() {
        // I / J / K / L are the right stick only where the mouse does not fly.
        let on_foot = |mouse| prompt_keys(&pc("flight_mouse = 0"), KeyContext::Foot, mouse);
        let (keys, mouse) = (on_foot(false), on_foot(true));
        assert_eq!(keys_of(&keys, C::Y), [b'F']);
        assert_eq!(keys_of(&keys, C::Right), [0x27, b'E']);
        assert_eq!(keys_of(&keys, C::RightStick)[0], b'C');
        assert_eq!(keys_of(&mouse, C::RightStick)[..2], [b'C', 4]);
        assert!(keys_of(&keys, C::LeftTrigger).is_empty());
        assert_eq!(keys_of(&mouse, C::LeftTrigger), [2]);
        assert!(keys_of(&keys, C::RightTrigger).is_empty());
        assert_eq!(keys_of(&mouse, C::RightTrigger), [1]);
        for (control, key) in [
            (C::RightStickUp, b'I'),
            (C::RightStickDown, b'K'),
            (C::RightStickLeft, b'J'),
            (C::RightStickRight, b'L'),
        ] {
            assert_eq!(keys_of(&keys, control), [key]);
            assert!(keys_of(&mouse, control).is_empty());
        }
        let custom = pc("enter_vehicle = J\nright_stick_up = O\n");
        let remapped = prompt_keys(&custom, KeyContext::Foot, false);
        assert_eq!(keys_of(&remapped, C::Y), [b'J']);
        assert_eq!(keys_of(&remapped, C::RightStickUp), [b'O']);
    }

    #[test]
    fn driving_labels_respect_rebindings_and_mouse_filter() {
        let map = pc("drive_gas = I\ncover = Q, K\nhandbrake = J");
        let labels = prompt_keys(&map, KeyContext::Drive, false);
        assert_eq!(keys_of(&labels, C::RightShoulder), [b'K']);
        assert_eq!(keys_of(&labels, C::RightTrigger), [b'I', b'W']);
        assert_eq!(keys_of(&labels, C::A), [b'J']);
    }

    #[test]
    fn vehicle_labels_match_the_buttons_actually_sent() {
        let map = pc("");
        for (title, context, control, expected) in [
            (WHEEL, KeyContext::Drive, C::RightShoulder, RIGHT_SHOULDER),
            (WHEEL, KeyContext::Drive, C::Left, LEFT),
            (WHEEL, KeyContext::Drive, C::A, A),
            (WHEEL, KeyContext::Drive, C::X, X),
            (WHEEL, KeyContext::Drive, C::LeftStick, LEFT_STICK),
            (PILOT, KeyContext::Flight, C::A, A),
            (PILOT, KeyContext::Flight, C::X, X),
            (PILOT, KeyContext::Flight, C::B, B),
            (PILOT, KeyContext::Flight, C::RightShoulder, RIGHT_SHOULDER),
        ] {
            let labels = prompt_keys(&map, context, true);
            let key = keys_of(&labels, control)[0];
            let sent = held(&map, title, key).buttons;
            assert_eq!(sent & expected, expected, "{control:?}");
        }
        assert_eq!(held(&map, WHEEL, b'Q').buttons, LEFT);
        assert_eq!(held(&map, FOOT, b'Q').buttons, RIGHT_SHOULDER);
        // The first key of each: what the prompt shows.
        let first = |context, control| keys_of(&prompt_keys(&map, context, true), control)[0];
        for (control, on_foot, driving) in [
            (C::RightTrigger, MOUSE_LEFT, b'W'),
            (C::LeftTrigger, 2, b'S'),
            (C::RightShoulder, b'Q', MOUSE_LEFT),
            (C::X, b'B', b'H'),
            (C::LeftStick, 0xA0, b'N'),
            (C::Left, 0x25, b'Z'),
        ] {
            assert_eq!(first(KeyContext::Foot, control), on_foot, "{control:?}");
            assert_eq!(first(KeyContext::Drive, control), driving, "{control:?}");
        }
    }

    /// Whichever key of a list has a label is the one shown, so each has to do what the prompt says.
    #[test]
    fn every_key_of_every_list_sends_its_control_in_that_place() {
        let places = [
            (FOOT, KeyContext::Foot),
            (FRONT_END, KeyContext::Menu),
            (MAP, KeyContext::Menu),
            (WHEEL, KeyContext::Drive),
            (PILOT, KeyContext::Flight),
        ];
        let mut checked = 0;
        for text in [
            "layout = pc",
            "layout = pc\nflight_mouse = 0",
            "layout = pc\ncancel = none\nconfirm = none\npause = none",
            "layout = pc\nhandbrake = J\nhorn = Q\nradio_wheel = X\ndrive_gas = I\nheadlights = none",
            "layout = pc\naim_key = T, MOUSE2\nshoot_key = U, MOUSE1\nenter_vehicle = MOUSE4, F",
            "layout = pc\ncancel = MOUSE4, BACKSPACE\npause = MOUSE5\nright_stick_up = O, I",
            "layout = pc\nkeyboard_driving = 0",
            "layout = pc\ntitle_modes = 0",
            "layout = classic",
        ] {
            let bindings = Bindings::parse(text);
            // Without the mouse the right stick's keys are shown too.
            for (mouse, (title, context)) in [true, false]
                .into_iter()
                .flat_map(|mouse| places.map(|place| (mouse, place)))
            {
                for (control, keys) in prompt_keys(&bindings, context, mouse) {
                    for key in keys.into_iter().filter(|&key| key != NO_KEY) {
                        let pad = held(&bindings, title, key);
                        assert!(
                            has(&pad, control),
                            "{text:?} {title:?}, mouse {mouse}: {key:#x} is not {control:?}"
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 2000, "{checked}");
    }

    #[test]
    fn what_no_key_does_has_no_key_and_is_not_the_mouses_either() {
        let labels = |text, context, mouse| prompt_keys(&pc(text), context, mouse);
        // The mouse flies: it is no camera, and I / J / K / L are not the stick.
        let flight = labels("", KeyContext::Flight, true);
        assert_eq!(keys_of(&flight, C::RightStickUp), [NO_KEY]);
        assert_eq!(keys_of(&flight, C::LeftStickUp), [0x68]);
        let by_keys = labels("flight_mouse = 0", KeyContext::Flight, true);
        assert!(keys_of(&by_keys, C::RightStickUp).is_empty());
        assert_eq!(keys_of(&by_keys, C::LeftStickUp), [0x68, b'I']);
        // The map shares the menu's labels, and there the triggers are the scroll wheel.
        let menu = labels("", KeyContext::Menu, true);
        assert!(keys_of(&menu, C::LeftTrigger).is_empty());
        assert!(keys_of(&menu, C::RightTrigger).is_empty());
        assert_eq!(keys_of(&menu, C::Menu), [b'P']);
        assert_eq!(keys_of(&menu, C::B), [0x08, 0x1B]);
        // Nor is anything the right stick there: neither the mouse, whose picture an empty list is, nor a key.
        for (text, mouse) in [("", true), ("", false), ("flight_mouse = 0", false)] {
            let menu = labels(text, KeyContext::Menu, mouse);
            assert_eq!(keys_of(&menu, C::RightStickUp), [NO_KEY], "{text} {mouse}");
        }
        // Without the mouse, and with it set to fly, I / J / K / L do nothing on foot and at the wheel either.
        for context in [KeyContext::Foot, KeyContext::Drive] {
            assert_eq!(
                keys_of(&labels("", context, false), C::RightStickUp),
                [NO_KEY]
            );
        }
        // The drag key needs the mouse.
        assert_eq!(key_labels(&pc(""), true).right_drag, Some(b'R'));
        assert_eq!(key_labels(&pc(""), false).right_drag, None);
    }

    /// The bindings as the host has them: the controls file, and the title's state read at each poll. In a process
    /// of its own, as the switch, the state's reader and the camera are the process's.
    #[test]
    fn the_prompts_learn_which_keys_hold_from_each_poll() {
        use std::sync::Mutex;
        const CHILD: &str = "TEST_KEY_CONTEXT_CHILD";
        const NAME: &str =
            "modules::gameinput::labels::tests::the_prompts_learn_which_keys_hold_from_each_poll";
        static TITLE: Mutex<Title> = Mutex::new(FOOT);
        let file = baremetal_core::switches::CONTROLS_FILE;
        if std::env::var_os(CHILD).is_none() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("controls.txt");
            std::fs::write(&path, "layout = pc\nsensitivity = 2\ncover = T\n").unwrap();
            for set in [true, false] {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child.args(["--exact", NAME]).env(CHILD, "1");
                if set {
                    child.env(file.name, &path);
                } else {
                    child.env_remove(file.name);
                }
                let out = child.output().unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(out.status.success(), "with the file: {set}: {text}");
                assert!(text.contains("1 passed"), "{text}");
            }
            return;
        }
        if !file.is_set() {
            assert!(bound_keys().is_none());
            assert_eq!(controls_option("sensitivity"), None);
            return;
        }
        assert_eq!(controls_option("sensitivity"), Some(2.0));
        assert_eq!(controls_option("walk_scale"), Some(0.4));
        // Not an option: nothing, and not a 0 that reads as off.
        assert_eq!(controls_option("cover"), None);
        assert_eq!(controls_option("no_such_option"), None);
        assert_eq!(
            keys_of(&bound_keys().unwrap().play, C::RightShoulder),
            *b"T"
        );

        title_state_from(|| *TITLE.lock().unwrap());
        assert_eq!(key_context(), KeyContext::Menu, "the front end comes first");
        let mut bound = super::super::Bound::open().unwrap();
        for (title, context) in [
            (FOOT, KeyContext::Foot),
            (WHEEL, KeyContext::Drive),
            (MAP, KeyContext::Menu),
            (PILOT, KeyContext::Flight),
            (FRONT_END, KeyContext::Menu),
            (WHEEL, KeyContext::Drive),
            (FOOT, KeyContext::Foot),
        ] {
            *TITLE.lock().unwrap() = title;
            bound.poll(&[], &[], PadState::default(), 0, now());
            assert_eq!(key_context(), context, "{title:?}");
        }
    }
}
