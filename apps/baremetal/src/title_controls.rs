//! What the controls file's bindings need to know of the running title (`BAREMETAL_CONTROLS_FILE`, option
//! `title_modes`): whether the player is at the wheel of a car, boat or bike or in a pilot's seat, holds no weapon,
//! is in a menu, or has the map open. Ported (reduced) from the Silvex engine (GPL-3.0-or-later, see NOTICE.md),
//! where it follows earlier GPL-3.0-or-later projects.
//!
//! For the one build whose map update is the expected code; on any other nothing is read and the keys act as on
//! foot. The places are the title's own data, read from the input thread while the title runs: every pointer is
//! checked for its shape before it is read through, and a wrong reading costs a key its meaning for one poll.
//! What each place means is a reading of the title's data, not a documented fact (#1245).
//! The map counts as open while the title runs its map update, which it calls by pointer: a host function stands
//! in for it, notes the time and goes on with the title's.
//!
//! What the readings mean is in [`crate::title_state`], the mouse as the camera in [`crate::title_look`].
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

use anyhow::Result;
use baremetal_core::switches::CONTROLS_FILE;
use baremetal_hle::modules::gameinput::{self, TitleState};
use baremetal_loader::native::NativeImage;
use baremetal_loader::resolution::{Patched, Place, matches};
use baremetal_rt::{Cpu, Lifted, is_lifted, replace};

use crate::title_state::{SeatHold, map_open, ptr_ok, state_of};

/// The map's update, run each frame the map is open.
const MAP_UPDATE: Place = Place {
    at: 0x232_2ea0,
    what: "the map's update",
    len: 0x40,
    sum: 0x11cf_1885_2b79_4138,
};

const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const SYS_PAUSE: usize = 0x0744_6278;
const LOCAL_PLAYER: usize = 0x0ab5_6e38;
const PED_COMP_STRIDE: usize = 0x0abb_eecc;
const PED_COMP_MAP: usize = 0x0abb_eed8;
const PED_COMP_POOLS: usize = 0x0abb_eee8;
const PED_COMP_VEH_ALT: usize = 0x46;
const PED_COMP_VEHICLE: usize = 0x47;
const PED_IN_VEHICLE_BIT: u32 = 0x20;
const PED_POOL: usize = 0x0abb_6918;
const ENTITY_POOL_PED: usize = 0x0abb_e7d8;
const GLOBAL_COMP_REGISTRY: usize = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: usize = 0x238;
const VEH_SEAT_COMP_SLOT_OFF: usize = 0x77;
const ENTITY_TYPE_VEHICLE: u8 = 2;
const ENTITY_TYPE_PED: u8 = 3;
const INVALID_HANDLE_IDX: u32 = 0x0001_ffff;
const PED_COMP_WEAPON: usize = 0x4b;
const WEAPON_UNARMED_HASH: u32 = 0xa271_9263;

/// The image, once it is known to be the expected build (zero until then).
pub(crate) static BASE: AtomicUsize = AtomicUsize::new(0);
static LAST_MAP_US: AtomicU64 = AtomicU64::new(0);
static SEAT: Mutex<SeatHold> = Mutex::new(SeatHold::new());
static MAP_UPDATE_OWN: OnceLock<Lifted> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

fn now_us() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1
}

/// For the title's main image, before its `unit` is attached: with a controls file, and on the expected build,
/// the bindings are told how the title stands.
pub fn install(unit: &Path, image: &NativeImage) -> Result<()> {
    if gameinput::controls_file().is_none() {
        return Ok(());
    }
    // SAFETY: the image is mapped.
    if unsafe { matches(image.base(), image.len(), MAP_UPDATE) } != Patched::Done {
        eprintln!(
            "baremetal: {}: {} at title+{:#x} is not the one expected (another build?); the keys act as on foot everywhere",
            CONTROLS_FILE.name, MAP_UPDATE.what, MAP_UPDATE.at
        );
        return Ok(());
    }
    if is_lifted(unit, MAP_UPDATE.at as u32) {
        let _ = MAP_UPDATE_OWN.set(replace(unit, MAP_UPDATE.at as u32, map_updated)?);
    } else {
        eprintln!(
            "baremetal: {}: the lift has no function at title+{:#x}; the mouse is as in play on the map",
            CONTROLS_FILE.name, MAP_UPDATE.at
        );
    }
    BASE.store(image.base(), Ordering::Release);
    crate::title_look::install(unit, image)?;
    gameinput::title_state_from(look);
    println!(
        "controls       the keys follow the title: at the wheel, flying, on the map and in menus"
    );
    Ok(())
}

unsafe extern "C" fn map_updated(c: *mut Cpu) {
    LAST_MAP_US.store(now_us(), Ordering::Relaxed);
    // SAFETY: the title's call, which its own function goes on with.
    unsafe {
        MAP_UPDATE_OWN
            .get()
            .expect("set before the unit is attached")(c)
    }
}

/// The title as it stands now.
fn look() -> TitleState {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return TitleState::default();
    }
    let now = now_us();
    let map = map_open(LAST_MAP_US.load(Ordering::Relaxed), now);
    // SAFETY: `base` is the verified image; every pointer is checked before it is read through.
    let (playing, seat, unarmed) = unsafe {
        let playing = in_play(base);
        if playing && !map {
            (true, Some(seat(base)), unarmed(base))
        } else {
            (playing, None, false)
        }
    };
    let seat = SEAT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update(seat, now);
    static SHOWN: AtomicU64 = AtomicU64::new(u64::MAX);
    let shown = u64::from(map)
        | u64::from(playing) << 1
        | u64::from(seat.is_some()) << 2
        | u64::from(seat == Some(true)) << 3;
    if SHOWN.swap(shown, Ordering::Relaxed) != shown {
        tracing::info!(
            map,
            playing,
            driving = seat == Some(false),
            flying = seat == Some(true),
            "controls: the title's state changed"
        );
    }
    state_of(map, playing, seat, unarmed)
}

/// # Safety
/// `base` is the verified image.
unsafe fn in_play(base: usize) -> bool {
    // SAFETY: `.data` globals of the image.
    unsafe {
        *((base + UI_FRONTEND_ACTIVE) as *const u8) == 0
            && *((base + USER_PAUSE) as *const u8) == 0
            && *((base + MENU_PAUSE) as *const u8) == 0
            && *((base + SYS_PAUSE) as *const u8) == 0
            && ((base + LOCAL_PLAYER) as *const u64).read_unaligned() != 0
    }
}

/// The component `comp_id` of entity `ent_idx` in a component table.
///
/// # Safety
/// `map` and `pools` may be any values.
unsafe fn component(
    ent_idx: usize,
    stride: usize,
    map: u64,
    pools: u64,
    comp_id: usize,
) -> Option<u64> {
    if ent_idx == INVALID_HANDLE_IDX as usize
        || !(1..=512).contains(&stride)
        || comp_id >= stride
        || !(map >= 0x1_0000 && (map >> 47) == 0 && (map & 1) == 0)
        || !ptr_ok(pools)
    {
        return None;
    }
    // SAFETY: pointer-shaped tables, the component below the stride.
    unsafe {
        let slot = (map as *const u16)
            .add(ent_idx * stride + comp_id)
            .read_unaligned();
        if slot == 0xffff {
            return None;
        }
        let pool = ((pools + (comp_id * 16) as u64) as *const u64).read_unaligned();
        let size = ((pools + (comp_id * 16 + 8) as u64) as *const u64).read_unaligned();
        if !ptr_ok(pool) || !(1..=0x4_0000).contains(&size) {
            return None;
        }
        let comp = pool.checked_add(u64::from(slot).checked_mul(size)?)?;
        ptr_ok(comp).then_some(comp)
    }
}

/// # Safety
/// `base` is the verified image.
unsafe fn ped_component(base: usize, handle: u32, comp_id: usize) -> Option<u64> {
    if (handle & 0x003e_0000) != 0x0006_0000 {
        return None;
    }
    // SAFETY: `.data` globals of the image.
    unsafe {
        let stride = ((base + PED_COMP_STRIDE) as *const u32).read_unaligned() as usize;
        let map = ((base + PED_COMP_MAP) as *const u64).read_unaligned();
        let pools = ((base + PED_COMP_POOLS) as *const u64).read_unaligned();
        component(
            (handle & INVALID_HANDLE_IDX) as usize,
            stride,
            map,
            pools,
            comp_id,
        )
    }
}

/// # Safety
/// `base` is the verified image.
unsafe fn ped_from_pool(base: usize, ped_ref: u32) -> Option<u64> {
    let idx = ped_ref & INVALID_HANDLE_IDX;
    if idx == INVALID_HANDLE_IDX {
        return None;
    }
    // SAFETY: the ped pool (a `.data` global), its fields pointer-checked.
    unsafe {
        let mut pool = ((base + PED_POOL) as *const u64).read_unaligned();
        if !ptr_ok(pool) {
            pool = ((base + ENTITY_POOL_PED) as *const u64).read_unaligned();
        }
        if !ptr_ok(pool) {
            return None;
        }
        let storage = (pool as *const u64).read_unaligned();
        let size = u64::from(((pool + 0x08) as *const u32).read_unaligned());
        let flags = ((pool + 0x28) as *const u64).read_unaligned();
        let mask = ((pool + 0x30) as *const u32).read_unaligned();
        if !ptr_ok(storage) || !ptr_ok(flags) || mask == 0 || !(1..=0x4_0000).contains(&size) {
            return None;
        }
        let flag = ((flags + u64::from(idx) * 4) as *const u32).read_unaligned();
        if (flag & mask) != mask || (flag & 0x07fe_0000) != (ped_ref & 0xfffe_0000) {
            return None;
        }
        let ped = storage.checked_add(u64::from(idx).checked_mul(size)?)?;
        (ptr_ok(ped) && ((ped + 0x30) as *const u8).read() == ENTITY_TYPE_PED).then_some(ped)
    }
}

/// The vehicle the local player is in.
///
/// # Safety
/// `base` is the verified image; `player` a checked pointer.
unsafe fn vehicle_of(base: usize, player: u64) -> Option<u64> {
    // SAFETY: the player checked a ped, then its vehicle components.
    unsafe {
        if ((player + 0x30) as *const u8).read() != ENTITY_TYPE_PED {
            return None;
        }
        let handle = ((player + 0x9c) as *const u32).read_unaligned();
        let is_vehicle =
            |veh: u64| ptr_ok(veh) && ((veh + 0x30) as *const u8).read() == ENTITY_TYPE_VEHICLE;
        if let Some(comp) = ped_component(base, handle, PED_COMP_VEHICLE) {
            let veh = ((comp + 0x898) as *const u64).read_unaligned();
            if ((comp + 0x10) as *const u32).read_unaligned() & PED_IN_VEHICLE_BIT != 0
                && is_vehicle(veh)
            {
                return Some(veh);
            }
        }
        if let Some(comp) = ped_component(base, handle, PED_COMP_VEH_ALT)
            && ((comp + 0xdb2) as *const u8).read() & 1 != 0
        {
            let veh = ((comp + 0xda0) as *const u64).read_unaligned();
            if is_vehicle(veh) {
                return Some(veh);
            }
        }
        None
    }
}

/// # Safety
/// `base` is the verified image; `veh` a checked vehicle.
unsafe fn is_driver(base: usize, veh: u64, player: u64) -> bool {
    // SAFETY: the vehicle's seat component from the registry, then its driver's ped.
    unsafe {
        let handle = ((veh + 0x9c) as *const u32).read_unaligned();
        if (handle & 0x003e_0000) != 0x0004_0000 {
            return false;
        }
        let reg =
            base + GLOBAL_COMP_REGISTRY + ((handle >> 17) & 0x1f) as usize * GLOBAL_COMP_REG_STRIDE;
        let stride = ((reg + 0x14) as *const u32).read_unaligned() as usize;
        let comp_slot = ((reg + VEH_SEAT_COMP_SLOT_OFF) as *const u8).read() as usize;
        if comp_slot == 0xff {
            return false;
        }
        let map = ((reg + 0x20) as *const u64).read_unaligned();
        let pools = ((reg + 0x30) as *const u64).read_unaligned();
        let Some(seats) = component(
            (handle & INVALID_HANDLE_IDX) as usize,
            stride,
            map,
            pools,
            comp_slot,
        ) else {
            return false;
        };
        let mgr = seats + 0x40;
        let driver = (mgr as *const u8).read() as usize;
        if driver > 0x0f {
            return false;
        }
        let ped = ((mgr + 0x44 + (driver * 4) as u64) as *const u32).read_unaligned();
        ped_from_pool(base, ped) == Some(player)
    }
}

/// Planes and helicopters keep the on-foot keys.
///
/// # Safety
/// `veh` is a checked vehicle.
unsafe fn is_aircraft(veh: u64) -> bool {
    // SAFETY: the vehicle's model info, pointer-checked.
    unsafe {
        let info = ((veh + 0x20) as *const u64).read_unaligned();
        if !ptr_ok(info) || ((info + 0x99) as *const u8).read() & 0x07 != 5 {
            return false;
        }
        let kind = ((info + 0x1dc) as *const u32).read_unaligned();
        kind <= 6 && (0x62u32 >> kind) & 1 != 0
    }
}

/// The player at the controls of a vehicle: `Some(true)` an aircraft's.
///
/// # Safety
/// `base` is the verified image.
unsafe fn seat(base: usize) -> Option<bool> {
    // SAFETY: the local player, each pointer checked before it is read through.
    unsafe {
        let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
        if !ptr_ok(player) {
            return None;
        }
        let veh = vehicle_of(base, player)?;
        is_driver(base, veh, player).then(|| is_aircraft(veh))
    }
}

/// # Safety
/// `base` is the verified image.
unsafe fn unarmed(base: usize) -> bool {
    // SAFETY: the local player's weapon component, pointer-checked.
    unsafe {
        let player = ((base + LOCAL_PLAYER) as *const u64).read_unaligned();
        if !ptr_ok(player) || ((player + 0x30) as *const u8).read() != ENTITY_TYPE_PED {
            return false;
        }
        let handle = ((player + 0x9c) as *const u32).read_unaligned();
        ped_component(base, handle, PED_COMP_WEAPON).is_some_and(|comp| {
            ((comp + 0x1714) as *const u32).read_unaligned() == WEAPON_UNARMED_HASH
        })
    }
}
