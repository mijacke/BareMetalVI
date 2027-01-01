//! The mouse as the camera (`gameinput::camera`): the title's look function fills a block with the heading and
//! pitch it read from the stick. The lift calls that function directly, so nothing can stand in for it; but as
//! its last step, with the stick at rest, it calls a method of one of two objects by pointer. A host function
//! stands in for both methods: called from that one place (the return address on the title's stack says so), it
//! adds the mouse's travel to the block, whose address is in `rsi` there, and answers "yes" so that the title
//! marks the block as looked with from the new values.
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

use anyhow::Result;
use baremetal_core::switches::CONTROLS_FILE;
use baremetal_hle::modules::gameinput;
use baremetal_loader::native::NativeImage;
use baremetal_loader::resolution::{Patched, Place, matches};
use baremetal_rt::{Cpu, Lifted, is_lifted, replace};

use crate::title_controls::BASE;
use crate::title_state::ptr_ok;

/// The look function, up to its first return: the block in `rsi`, the getter's call and the call by pointer of
/// the method at +24 of the object's table, which returns to [`LOOK_RETURN`].
const LOOK: Place = Place {
    at: 0xe4_e3d0,
    what: "the look function",
    len: 0x1c3,
    sum: 0x0638_9776_df85_ede6,
};
const LOOK_RETURN: u64 = 0xe4_e559;
/// What the look function calls for the object: one of the two below, by a flag.
const LOOK_GETTER: Place = Place {
    at: 0x4e7_6200,
    what: "the look function's getter",
    len: 0x71,
    sum: 0xf868_34d0_4b34_d292,
};
/// (object, its table, the method at +24 of the table).
const LOOK_OBJECTS: [(usize, usize, u32); 2] = [
    (0x6ca_e570, 0x65a_df90, 0x500_fe40),
    (0x6ca_e578, 0x65a_e0b0, 0x416_7430),
];
const TABLE_METHOD_AT: usize = 24;
/// The title's clock in milliseconds, which the block's "looked lately" time is taken from. That it stands still within
/// a frame, so that it tells the cameras of one frame, is a guess (#1245); the camera's line in the log counts what
/// speaks against it.
const ENGINE_TIME_MS: usize = 0x0abb_ef40;
/// Radians a mouse count at speed 1.
const CAMERA_SENS: f32 = 0.0015;
const RSP: usize = 4;
const RSI: usize = 6;

/// The log's lines keep the name they have had.
const LOG_TARGET: &str = "baremetal::title_controls";

static LOOK_METHODS_OWN: OnceLock<[Lifted; 2]> = OnceLock::new();

/// For the title's main image, before its `unit` is attached, when [`crate::title_controls`] knows the build: the
/// mouse turns the camera itself, if the look function and what it calls are the expected ones.
pub(crate) fn install(unit: &Path, image: &NativeImage) -> Result<()> {
    // SAFETY: the image is mapped.
    match unsafe { camera_unknown(image) } {
        Some(what) => eprintln!(
            "baremetal: {}: {what} is not the one expected; the mouse stays the right stick",
            CONTROLS_FILE.name
        ),
        None if LOOK_OBJECTS.iter().all(|o| is_lifted(unit, o.2)) => {
            let _ = LOOK_METHODS_OWN.set([
                replace(unit, LOOK_OBJECTS[0].2, look_method::<0>)?,
                replace(unit, LOOK_OBJECTS[1].2, look_method::<1>)?,
            ]);
            gameinput::camera::hooked();
            println!("controls       the mouse turns the camera itself (option mouse_camera)");
        }
        None => eprintln!(
            "baremetal: {}: the lift lacks a method the look function calls; the mouse stays the right stick",
            CONTROLS_FILE.name
        ),
    }
    Ok(())
}

/// What of the look function's surroundings is not as expected, if anything: its code, its getter's, or the two
/// objects, their tables and methods.
///
/// # Safety
/// The image is mapped.
unsafe fn camera_unknown(image: &NativeImage) -> Option<&'static str> {
    let (base, size) = (image.base(), image.len());
    for place in [LOOK, LOOK_GETTER] {
        // SAFETY: the caller's mapped image.
        if unsafe { matches(base, size, place) } != Patched::Done {
            return Some(place.what);
        }
    }
    if ENGINE_TIME_MS + size_of::<u32>() > size {
        return Some("the title's clock");
    }
    let points = |at: usize, to: usize| {
        // SAFETY: inside the mapped image (checked first).
        at + 8 <= size
            && unsafe { ((base + at) as *const u64).read_unaligned() } == (base + to) as u64
    };
    LOOK_OBJECTS
        .iter()
        .any(|&(object, table, method)| {
            !points(object, table) || !points(table + TABLE_METHOD_AT, method as usize)
        })
        .then_some("an object of the look function")
}

/// In the place of each of the two methods. From the look function's call, the mouse's travel goes into the block.
unsafe extern "C" fn look_method<const I: usize>(c: *mut Cpu) {
    // SAFETY: the title's call: its return address is on its stack, and its own function goes on with the call.
    let (ret, block) = unsafe {
        let ret = ((*c).r[RSP] as *const u64).read_unaligned();
        let block = (*c).r[RSI];
        LOOK_METHODS_OWN
            .get()
            .expect("set before the unit is attached")[I](c);
        (ret, block)
    };
    let base = BASE.load(Ordering::Relaxed);
    if ret.wrapping_sub(base as u64) != LOOK_RETURN || !ptr_ok(block) {
        return;
    }
    static SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SEEN.swap(true, Ordering::Relaxed) {
        tracing::info!(
            target: LOG_TARGET,
            "controls: the title asks for its look input; the mouse can turn the camera"
        );
    }
    // SAFETY: the title's clock, inside the mapped image ([`camera_unknown`]).
    let now_ms = unsafe { ((base + ENGINE_TIME_MS) as *const u32).read_unaligned() };
    let Some(turn) = gameinput::camera::asked(block as usize, now_ms) else {
        return;
    };
    static TURNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !TURNED.swap(true, Ordering::Relaxed) {
        tracing::info!(
            target: LOG_TARGET,
            dx = turn.dx,
            dy = turn.dy,
            speed = turn.speed,
            "controls: the mouse turned the camera"
        );
    }
    // SAFETY: `block` is the look function's block, which it has just filled.
    unsafe {
        turn_block(block as *mut u8, turn, now_ms);
        // "Yes": the title then marks the block as looked with if the heading or the pitch is past its threshold.
        (*c).r[0] = ((*c).r[0] & !0xff) | 1;
    }
}

/// Adds `turn` to the heading (+0) and pitch (+4) of a look block, each scaled by the block's own zoom factor
/// (+0x30, +0x34), and marks it as a stick that moved does: +0x8c, and the time `now_ms` at +0x90.
///
/// # Safety
/// `block` is 0x98 writable bytes.
unsafe fn turn_block(block: *mut u8, turn: gameinput::camera::Turn, now_ms: u32) {
    let sens = CAMERA_SENS * turn.speed;
    // SAFETY: the caller's block.
    unsafe {
        let zoom = |at: usize| {
            let z = block.add(at).cast::<f32>().read_unaligned();
            if z.is_finite() && (0.02..=2.0).contains(&z) {
                z
            } else {
                1.0
            }
        };
        // The mouse right turns clockwise (-heading), the mouse up raises the pitch.
        let dh = -turn.dx * sens * zoom(0x30);
        let dp = if turn.invert_y { turn.dy } else { -turn.dy } * sens * zoom(0x34);
        let (heading, pitch) = (block.cast::<f32>(), block.add(4).cast::<f32>());
        let (h, p) = (heading.read_unaligned(), pitch.read_unaligned());
        heading.write_unaligned(if h.is_finite() { h + dh } else { dh });
        pitch.write_unaligned(if p.is_finite() { p + dp } else { dp });
        block.add(0x8c).cast::<f32>().write_unaligned(1.0);
        block.add(0x90).cast::<u32>().write_unaligned(now_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baremetal_hle::modules::gameinput::camera::Turn;

    #[test]
    fn the_mouse_right_turns_clockwise_and_up_raises_the_pitch_by_the_blocks_zoom() {
        let mut block = [0u8; 0x98];
        let float = |block: &[u8; 0x98], at: usize| {
            f32::from_le_bytes(block[at..at + 4].try_into().unwrap())
        };
        block[0..4].copy_from_slice(&0.5f32.to_le_bytes());
        block[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        block[0x30..0x34].copy_from_slice(&0.5f32.to_le_bytes());
        block[0x34..0x38].copy_from_slice(&9.0f32.to_le_bytes());
        let turn = Turn {
            dx: 100.0,
            dy: -10.0,
            speed: 2.0,
            invert_y: false,
        };
        // SAFETY: the block is the test's.
        unsafe { turn_block(block.as_mut_ptr(), turn, 77) };
        assert!((float(&block, 0) - (0.5 - 100.0 * 0.003 * 0.5)).abs() < 1e-6);
        // A pitch that was no number starts from 0; a zoom out of range counts as 1.
        assert!((float(&block, 4) - 10.0 * 0.003).abs() < 1e-6);
        assert_eq!(float(&block, 0x8c), 1.0);
        assert_eq!(
            u32::from_le_bytes(block[0x90..0x94].try_into().unwrap()),
            77
        );
        let inverted = Turn {
            invert_y: true,
            ..turn
        };
        // SAFETY: as above.
        unsafe { turn_block(block.as_mut_ptr(), inverted, 78) };
        assert!(float(&block, 4).abs() < 1e-6);
    }
}
