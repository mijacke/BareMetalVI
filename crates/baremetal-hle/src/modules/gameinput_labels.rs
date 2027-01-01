//! The keys the on-screen prompts show (`BAREMETAL_BUTTON_HINTS`), as the controls file binds them (#1245).
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use super::{bind, mouse_look_on};

/// The keys the on-screen prompts show for each pad control, as the controls file binds them, first choice first:
/// in play, and in menus. `None` without the file. A right stick direction with no key is the mouse's.
pub fn bound_keys() -> Option<(PromptKeys, PromptKeys)> {
    bind::path()?;
    let bindings = bind::load();
    let mouse = mouse_look_on();
    Some((
        prompt_keys(&bindings, false, mouse),
        prompt_keys(&bindings, true, mouse),
    ))
}

/// The key of the hotwire's prompt (`spin`), if the controls file binds one.
pub fn spin_key() -> Option<u8> {
    bind::path()?;
    bind::load().keys("spin").first().copied()
}

pub type PromptKeys = Vec<(baremetal_core::pad::PadControl, Vec<u8>)>;

fn prompt_keys(bindings: &bind::Bindings, menu: bool, mouse: bool) -> PromptKeys {
    use baremetal_core::pad::PadControl as C;
    let of = |actions: &[&str]| {
        actions
            .iter()
            .flat_map(|a| bindings.keys(a))
            .copied()
            .collect::<Vec<u8>>()
    };
    let actions: [(C, &[&str]); 20] = [
        (C::Menu, &["menu", "pause"]),
        (C::View, &["view", "map"]),
        (
            C::A,
            if menu {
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
    if !mouse {
        for (_, bound) in &mut keys {
            bound.retain(|k| !matches!(*k, 1 | 2 | 4 | 5 | 6));
        }
    }
    for (control, action) in [
        (C::RightStickUp, "right_stick_up"),
        (C::RightStickDown, "right_stick_down"),
        (C::RightStickLeft, "right_stick_left"),
        (C::RightStickRight, "right_stick_right"),
    ] {
        keys.push((
            control,
            if mouse {
                Vec::new()
            } else {
                bindings.keys(action).to_vec()
            },
        ));
    }
    keys
}
