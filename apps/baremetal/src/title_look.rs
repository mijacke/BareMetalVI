//! The mouse as the camera (`gameinput::camera`): the title's look function fills a block with the heading and
//! pitch it read from the stick. The lift calls that function directly, so nothing can stand in for it; but as
//! its last step, with the stick at rest, it calls a method of one of two objects by pointer. A host function
//! stands in for both methods: called from that one place (the return address on the title's stack says so), it
//! adds the mouse's travel to the block, whose address is in `rsi` there, and answers "yes" so that the title
//! marks the block as looked with from the new values. The block's address is the title's, so it is checked to be
//! writable memory first, and read and written by the kernel, which refuses an address that is not there where a
//! plain access would end the program.
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use baremetal_core::switches::CONTROLS_FILE;
use baremetal_hle::modules::gameinput::{self, camera::Turn};
use baremetal_loader::native::NativeImage;
use baremetal_loader::resolution::{Patched, Place, matches};
use baremetal_platform::mem::{self, Protect};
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
/// The part of a look block that is read, and the two parts that are written: heading and pitch, and "looked with"
/// and its time.
const BLOCK_LEN: usize = 0x98;
const HEADING_PITCH: Range<usize> = 0..8;
const LOOKED: Range<usize> = 0x8c..0x94;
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
    static SEEN: AtomicBool = AtomicBool::new(false);
    if !SEEN.swap(true, Ordering::Relaxed) {
        tracing::info!(
            target: LOG_TARGET,
            "controls: the title asks for its look input; the mouse can turn the camera"
        );
    }
    // SAFETY: the title's clock, inside the mapped image ([`camera_unknown`]).
    let now_ms = unsafe { ((base + ENGINE_TIME_MS) as *const u32).read_unaligned() };
    let asked = || gameinput::camera::asked(block as usize, now_ms);
    let turn = match turn_camera(block, now_ms, asked) {
        Ok(Some(turn)) => turn,
        Ok(None) => return,
        Err(Refused) => {
            gameinput::camera::refused();
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    target: LOG_TARGET,
                    "controls: a look block is not in writable memory; the mouse does not turn that camera"
                );
            }
            return;
        }
    };
    static TURNED: AtomicBool = AtomicBool::new(false);
    if !TURNED.swap(true, Ordering::Relaxed) {
        tracing::info!(
            target: LOG_TARGET,
            dx = turn.dx,
            dy = turn.dy,
            speed = turn.speed,
            "controls: the mouse turned the camera"
        );
    }
    // "Yes": the title then marks the block as looked with if the heading or the pitch is past its threshold.
    // SAFETY: the title's registers, whose answer is in the first.
    unsafe { (*c).r[0] = ((*c).r[0] & !0xff) | 1 };
}

/// A look block that is not, or not whole, in memory that can be written.
#[derive(Debug, PartialEq)]
struct Refused;

/// Turns the camera whose look block is at the title's address `block` by what `asked` hands out, if anything. For a
/// refused block `asked` is not called, so the mouse goes to the right stick if no other camera asks.
fn turn_camera(
    block: u64,
    now_ms: u32,
    asked: impl FnOnce() -> Option<Turn>,
) -> Result<Option<Turn>, Refused> {
    if !writable(block, BLOCK_LEN) {
        return Err(Refused);
    }
    let bytes = read_block(block).ok_or(Refused)?;
    let Some(turn) = asked() else {
        return Ok(None);
    };
    // The memory can have gone since it was checked, so the write can be refused too.
    if write_block(block, turned(bytes, turn, now_ms)) {
        Ok(Some(turn))
    } else {
        Err(Refused)
    }
}

/// Whether all of the `len` bytes at `at` are mapped readable and writable now.
fn writable(at: u64, len: usize) -> bool {
    let wanted = Protect::READ_WRITE.0;
    let (mut at, end) = (at as usize, at as usize + len);
    while at < end {
        match mem::query(at) {
            Some(region) if region.protect.0 & wanted == wanted => at = region.base + region.len,
            _ => return false,
        }
    }
    true
}

/// The look block at the title's address `at`, if it can be read.
fn read_block(at: u64) -> Option<[u8; BLOCK_LEN]> {
    let mut bytes = [0; BLOCK_LEN];
    baremetal_gpu::native::safe_read(at as *const u8, &mut bytes).then_some(bytes)
}

/// Puts the parts of `bytes` that [`turned`] changes into the look block at the title's address `at`; whether all
/// of it could be written.
fn write_block(at: u64, bytes: [u8; BLOCK_LEN]) -> bool {
    [HEADING_PITCH, LOOKED]
        .into_iter()
        .all(|part| safe_write(at + part.start as u64, &bytes[part]))
}

/// Writes `bytes` at `at` in this process, false if they cannot be written: as [`baremetal_gpu::native::safe_read`],
/// the kernel checks and nothing faults.
fn safe_write(at: u64, bytes: &[u8]) -> bool {
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_read_overwrite(
            task: u32,
            address: u64,
            size: u64,
            data: u64,
            out_size: *mut u64,
        ) -> i32;
    }
    let mut written = 0;
    // SAFETY: `bytes` is readable for its length; the kernel checks the range it copies to, and refuses it if it
    // is not mapped writable.
    let result = unsafe {
        mach_vm_read_overwrite(
            mach_task_self_,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
            at,
            &mut written,
        )
    };
    result == 0 && written == bytes.len() as u64
}

/// The look block `bytes` with `turn` added to its heading (+0) and pitch (+4), each scaled by the block's own zoom
/// factor (+0x30, +0x34), and marked as a stick that moved does: +0x8c, and the time `now_ms` at +0x90.
fn turned(mut bytes: [u8; BLOCK_LEN], turn: Turn, now_ms: u32) -> [u8; BLOCK_LEN] {
    let float = |bytes: &[u8; BLOCK_LEN], at: usize| {
        f32::from_le_bytes(std::array::from_fn(|i| bytes[at + i]))
    };
    let sens = CAMERA_SENS * turn.speed;
    let zoom = |at: usize| {
        let z = float(&bytes, at);
        if z.is_finite() && (0.02..=2.0).contains(&z) {
            z
        } else {
            1.0
        }
    };
    // The mouse right turns clockwise (-heading), the mouse up raises the pitch.
    let dh = -turn.dx * sens * zoom(0x30);
    let dp = if turn.invert_y { turn.dy } else { -turn.dy } * sens * zoom(0x34);
    let (heading, pitch) = (float(&bytes, 0), float(&bytes, 4));
    let mut put = |at: usize, value: [u8; 4]| bytes[at..at + 4].copy_from_slice(&value);
    let sum = |from: f32, by: f32| if from.is_finite() { from + by } else { by };
    put(0, sum(heading, dh).to_le_bytes());
    put(4, sum(pitch, dp).to_le_bytes());
    put(0x8c, 1.0f32.to_le_bytes());
    put(0x90, now_ms.to_le_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float(block: &[u8; BLOCK_LEN], at: usize) -> f32 {
        f32::from_le_bytes(block[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn the_mouse_right_turns_clockwise_and_up_raises_the_pitch_by_the_blocks_zoom() {
        let mut block = [0u8; BLOCK_LEN];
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
        let block = turned(block, turn, 77);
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
        let block = turned(block, inverted, 78);
        assert!(float(&block, 4).abs() < 1e-6);
    }

    /// The angle is the travel's alone: one turn for a long frame, or one for each of many short ones.
    #[test]
    fn the_same_travel_turns_the_same_angle_in_one_frame_or_in_many() {
        let angle = |frames: u16| {
            let turn = Turn {
                dx: 1200.0 / f32::from(frames),
                dy: 240.0 / f32::from(frames),
                speed: 1.0,
                invert_y: false,
            };
            let block = (0..frames).fold([0; BLOCK_LEN], |block, _| turned(block, turn, 0));
            (float(&block, 0), float(&block, 4))
        };
        let once = angle(1);
        assert!((once.0 + 1.8).abs() < 1e-5 && (once.1 + 0.36).abs() < 1e-5);
        for frames in [4, 20, 75] {
            let many = angle(frames);
            assert!(
                (many.0 - once.0).abs() < 1e-4 && (many.1 - once.1).abs() < 1e-4,
                "{frames} frames: {many:?}, not {once:?}"
            );
        }
    }

    /// An address of the title's that cannot be written is refused whole, and the program goes on.
    #[test]
    fn a_look_block_that_is_not_writable_memory_is_refused() {
        let page = mem::page_size();
        // SAFETY: a fresh allocation, which only this test touches.
        let at = unsafe { mem::alloc(None, 2 * page, Protect::READ_WRITE) }.unwrap();
        // SAFETY: the allocation's second page, which nothing else uses.
        let second = |protect| unsafe {
            mem::protect((at as usize + page) as *mut u8, page, protect).unwrap();
        };
        // Across the two pages: heading and pitch in the first, the rest in the second.
        let block = (at as usize + page - 0x40) as u64;
        // SAFETY: inside the allocation.
        unsafe { (block as *mut u8).write_bytes(7, BLOCK_LEN) };
        let turn = Turn {
            dx: 100.0,
            dy: 0.0,
            speed: 1.0,
            invert_y: false,
        };
        let before = read_block(block).unwrap();
        assert_eq!(turn_camera(block, 5, || None), Ok(None));
        assert_eq!(read_block(block).unwrap(), before);
        assert_eq!(turn_camera(block, 5, || Some(turn)), Ok(Some(turn)));
        let after = read_block(block).unwrap();
        assert_eq!(after, turned(before, turn, 5));
        assert_eq!(after[8..0x8c], [7; 0x84], "the rest is the title's own");

        // Half of it read-only, then half of it gone: nothing is asked for, and the other half stays as it is.
        let unasked = || -> Option<Turn> { panic!("no camera may ask for the mouse") };
        second(Protect::READ);
        assert_eq!(turn_camera(block, 6, unasked), Err(Refused));
        assert_eq!(read_block(block).unwrap(), after);
        second(Protect::NO_ACCESS);
        assert_eq!(turn_camera(block, 6, unasked), Err(Refused));
        // Read-only, or gone, only after the check: the kernel refuses the write.
        for protect in [Protect::READ, Protect::NO_ACCESS] {
            second(Protect::READ_WRITE);
            let gone_meanwhile = || {
                second(protect);
                Some(turn)
            };
            assert_eq!(turn_camera(block, 7, gone_meanwhile), Err(Refused));
        }
        // SAFETY: the whole allocation, no longer used.
        unsafe { mem::release(at, 2 * page) }.unwrap();
        // Low addresses are never mapped.
        assert!(ptr_ok(0x1_0000));
        assert_eq!(turn_camera(0x1_0000, 8, unasked), Err(Refused));
        assert!(!write_block(0x1_0000, after));
    }
}
