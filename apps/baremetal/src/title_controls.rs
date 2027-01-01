//! What the controls file's bindings need to know of the running title (`BAREMETAL_CONTROLS_FILE`, option
//! `title_modes`): whether the player is at the wheel of a car, boat or bike or in a pilot's seat, holds no weapon,
//! is in a menu, or has the map open. Ported (reduced) from the Silvex engine (GPL-3.0-or-later, see NOTICE.md),
//! where it follows earlier GPL-3.0-or-later projects.
//!
//! For the one build whose map update is the expected code; on any other nothing is read and the keys act as on
//! foot. The places are the title's own data, read from the input thread while the title runs and changes it, so
//! nothing found there is trusted. All of it is read by [`safe_read`], where the kernel checks that the memory is
//! there: a pointer that leads nowhere is a failed read and not the end of the run. Each value is read once and then
//! checked and used as it was read. What a thing is (a person, a vehicle) is checked at the thing itself. And a read
//! that fails is told apart from the title's word that the player is on foot, with what it says or fails at, as not
//! every miss holds the seat as long.
//! What each place means is a reading of the title's data, not a documented fact (#1245).
//! The map counts as open while the title runs its map update, which it calls by pointer: a host function stands
//! in for it, notes the time and goes on with the title's.
//!
//! What the readings mean is in [`crate::title_state`], the mouse as the camera in [`crate::title_look`].
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use anyhow::Result;
use baremetal_core::switches::CONTROLS_FILE;
use baremetal_gpu::native::safe_read;
use baremetal_hle::modules::gameinput::{self, TitleState};
use baremetal_loader::native::NativeImage;
use baremetal_loader::resolution::{Patched, Place, matches};
use baremetal_rt::{Cpu, Lifted, is_lifted, replace};

use crate::title_state::{Miss, Reads, Seat, Step, Watch, map_gap, map_open, ptr_ok};

/// The map's update, run each frame the map is open.
const MAP_UPDATE: Place = Place {
    at: 0x232_2ea0,
    what: "the map's update",
    len: 0x40,
    sum: 0x11cf_1885_2b79_4138,
};

// Places in the image.
const UI_FRONTEND_ACTIVE: u64 = 0x0984_8c01;
const USER_PAUSE: u64 = 0x0abb_e2e0;
const MENU_PAUSE: u64 = 0x0abb_e2e1;
const SYS_PAUSE: u64 = 0x0744_6278;
const LOCAL_PLAYER: u64 = 0x0ab5_6e38;
const PED_COMP_STRIDE: u64 = 0x0abb_eecc;
const PED_COMP_MAP: u64 = 0x0abb_eed8;
const PED_COMP_POOLS: u64 = 0x0abb_eee8;
const PED_POOL: u64 = 0x0abb_6918;
const ENTITY_POOL_PED: u64 = 0x0abb_e7d8;
const GLOBAL_COMP_REGISTRY: u64 = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: u64 = 0x238;

// Places in an entity (a person, a vehicle), its handle's fields, and a vehicle's model.
const ENTITY_MODEL: u64 = 0x20;
const ENTITY_TYPE: u64 = 0x30;
const ENTITY_HANDLE: u64 = 0x9c;
const INVALID_HANDLE_IDX: u32 = 0x0001_ffff;
const HANDLE_KIND: u32 = 0x003e_0000;
const MODEL_TYPE: u64 = 0x99;
const MODEL_TYPE_VEHICLE: u8 = 5;
const MODEL_VEHICLE_KIND: u64 = 0x1dc;
/// The kinds of vehicle that fly, a bit each.
const AIRCRAFT: u32 = 0x62;

// A kind's row of the registry of components.
const REG_STRIDE: u64 = 0x14;
const REG_MAP: u64 = 0x20;
const REG_POOLS: u64 = 0x30;
const REG_SEAT_COMP: u64 = 0x77;

// The vehicle's seat component: which seat is the driver's, and a reference to who sits in each.
const SEAT_DRIVER: u64 = 0x40;
const SEAT_PEDS: u64 = 0x84;
const SEATS: u8 = 16;

const PED_COMP_WEAPON: u64 = 0x4b;
const WEAPON_IN_HAND: u64 = 0x1714;
const WEAPON_UNARMED_HASH: u32 = 0xa271_9263;

/// F gets in and out of a vehicle. If the controls file gives that to another key, this one is no wish to get out and
/// the other is not known here (#1245).
const OUT_KEY: u8 = b'F';

/// What an entity has to be: its type, and its handle's kind.
struct Kind(u8, u32);
const PED: Kind = Kind(3, 0x0006_0000);
const VEHICLE: Kind = Kind(2, 0x0004_0000);

/// A component of a person that names the vehicle it is in: the component, where its "in a vehicle" bit is and which,
/// and where the vehicle's pointer.
struct InVehicle {
    step: Step,
    comp_id: u64,
    flag_at: u64,
    flag: u8,
    vehicle_at: u64,
}
const IN_VEHICLE: [InVehicle; 2] = [
    InVehicle {
        step: Step::InVehicle,
        comp_id: 0x47,
        flag_at: 0x10,
        flag: 0x20,
        vehicle_at: 0x898,
    },
    InVehicle {
        step: Step::InVehicleAlt,
        comp_id: 0x46,
        flag_at: 0xdb2,
        flag: 1,
        vehicle_at: 0xda0,
    },
];

/// The image, once it is known to be the expected build (zero until then).
pub(crate) static BASE: AtomicUsize = AtomicUsize::new(0);
static LAST_MAP_US: AtomicU64 = AtomicU64::new(0);
/// The longest time between two of the map's updates.
static MAP_GAP_US: AtomicU64 = AtomicU64::new(0);
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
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
    let now = now_us();
    if let Some(gap) = map_gap(LAST_MAP_US.swap(now, Ordering::Relaxed), now) {
        MAP_GAP_US.fetch_max(gap, Ordering::Relaxed);
    }
    // SAFETY: the title's call, which its own function goes on with.
    unsafe {
        MAP_UPDATE_OWN
            .get()
            .expect("set before the unit is attached")(c)
    }
}

fn watch() -> MutexGuard<'static, Option<Watch>> {
    WATCH.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The title as it stands now.
fn look() -> TitleState {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return TitleState::default();
    }
    let (last_map, now) = (LAST_MAP_US.load(Ordering::Relaxed), now_us());
    let mut watch = watch();
    let seen = watch.get_or_insert_default();
    let read = |at: u64, out: &mut [u8]| safe_read(at as *const u8, out);
    let out_key = gameinput::is_live_key_down(OUT_KEY);
    let state = look_at(seen, base as u64, &read, last_map, out_key, now);
    let due = seen.looked(now, now_us());
    drop(watch);
    if due {
        log_totals();
    }
    state
}

/// The counts of the reads, the seat and the map so far, as one line of the log: each minute, and for the end of a
/// run. Nothing if the title was never looked at.
pub(crate) fn log_totals() {
    if let Some(seen) = &*watch() {
        seen.log(MAP_GAP_US.load(Ordering::Relaxed));
    }
}

/// How the memory of the title is read: false where it cannot be.
type ReadAt<'a> = &'a dyn Fn(u64, &mut [u8]) -> bool;

/// The title at `now` as `read` shows it, its image at `base` and its map last updated at `last_map`, with the key that
/// gets out of a vehicle down or not.
fn look_at(
    watch: &mut Watch,
    base: u64,
    read: ReadAt<'_>,
    last_map: u64,
    out_key: bool,
    now: u64,
) -> TitleState {
    let map = map_open(last_map, now);
    let mut title = Title {
        base,
        read,
        reads: &mut watch.reads,
    };
    let player = title.player();
    let playing = player.is_some();
    let (mut seat, mut unarmed) = (None, false);
    if let Some(player) = player.filter(|_| !map) {
        match player.and_then(|at| title.ped(at)) {
            Ok(ped) => {
                (seat, unarmed) = (Some(title.seat(&ped)), title.unarmed(&ped));
                watch.plays(ped.entity.at);
            }
            Err(miss) => seat = Some(Err(miss)),
        }
    }
    watch.out_key(out_key, playing, now);
    watch.state(map, playing, seat, unarmed, now)
}

/// The title's memory for one look: every read goes through `read` and is counted.
struct Title<'a> {
    base: u64,
    read: ReadAt<'a>,
    reads: &'a mut Reads,
}

/// A person or a vehicle, as read once.
struct Entity {
    at: u64,
    handle: u32,
    model: u64,
}

/// A person, and the table of persons' components.
struct Ped {
    entity: Entity,
    comps: Comps,
}

/// A kind's table of components: `stride` slots an entity at `map`, and a pool for each component at `pools`.
struct Comps {
    stride: u64,
    map: u64,
    pools: u64,
}

fn u32_in(bytes: &[u8], at: u64) -> u32 {
    let at = at as usize;
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u64_in(bytes: &[u8], at: u64) -> u64 {
    u64::from(u32_in(bytes, at)) | u64::from(u32_in(bytes, at + 4)) << 32
}

impl Title<'_> {
    /// `N` bytes at `at`, which may be any number.
    fn bytes<const N: usize>(&mut self, step: Step, at: u64) -> Result<[u8; N], Miss> {
        let mut out = [0; N];
        self.reads.made += 1;
        if (self.read)(at, &mut out) {
            Ok(out)
        } else {
            self.reads.refused.add(step);
            Err(Miss::Unread(step))
        }
    }

    fn byte(&mut self, step: Step, at: u64) -> Result<u8, Miss> {
        self.bytes(step, at).map(|[byte]| byte)
    }

    fn u32(&mut self, step: Step, at: u64) -> Result<u32, Miss> {
        self.bytes(step, at).map(u32::from_le_bytes)
    }

    fn u64(&mut self, step: Step, at: u64) -> Result<u64, Miss> {
        self.bytes(step, at).map(u64::from_le_bytes)
    }

    /// What was read is not what belongs there.
    fn unexpected(&mut self, step: Step) -> Miss {
        self.reads.unexpected.add(step);
        Miss::Unread(step)
    }

    fn expect(&mut self, step: Step, holds: bool) -> Result<(), Miss> {
        if holds {
            Ok(())
        } else {
            Err(self.unexpected(step))
        }
    }

    /// The local player's pointer; `None` in the front end, in a pause menu and while there is no player. A flag
    /// that cannot be read counts as not set.
    fn player(&mut self) -> Option<Result<u64, Miss>> {
        let flags = [UI_FRONTEND_ACTIVE, USER_PAUSE, MENU_PAUSE, SYS_PAUSE];
        if flags
            .into_iter()
            .any(|at| self.byte(Step::Flags, self.base + at).is_ok_and(|f| f != 0))
        {
            return None;
        }
        let player = self.u64(Step::Player, self.base + LOCAL_PLAYER);
        (player != Ok(0)).then_some(player)
    }

    /// The entity at `at`, if it is of this kind.
    fn entity(&mut self, step: Step, at: u64, kind: Kind) -> Result<Entity, Miss> {
        self.expect(step, ptr_ok(at))?;
        let head: [u8; 0x80] = self.bytes(step, at + ENTITY_MODEL)?;
        let handle = u32_in(&head, ENTITY_HANDLE - ENTITY_MODEL);
        let is = head[(ENTITY_TYPE - ENTITY_MODEL) as usize] == kind.0;
        self.expect(step, is && handle & HANDLE_KIND == kind.1)?;
        Ok(Entity {
            at,
            handle,
            model: u64_in(&head, 0),
        })
    }

    fn ped(&mut self, at: u64) -> Result<Ped, Miss> {
        let entity = self.entity(Step::Player, at, PED)?;
        let table: [u8; 0x24] = self.bytes(Step::Comps, self.base + PED_COMP_STRIDE)?;
        let comps = self.comps(
            Step::Comps,
            u32_in(&table, 0),
            u64_in(&table, PED_COMP_MAP - PED_COMP_STRIDE),
            u64_in(&table, PED_COMP_POOLS - PED_COMP_STRIDE),
        )?;
        Ok(Ped { entity, comps })
    }

    fn comps(&mut self, step: Step, stride: u32, map: u64, pools: u64) -> Result<Comps, Miss> {
        // The slots are of two bytes, so their table need not be aligned as a pointer's target is.
        let map_ok = ptr_ok(map & !2);
        self.expect(step, (1..=512).contains(&stride) && map_ok && ptr_ok(pools))?;
        Ok(Comps {
            stride: u64::from(stride),
            map,
            pools,
        })
    }

    /// The component `comp_id` of an entity; `None` if it has none.
    fn component(
        &mut self,
        step: Step,
        of: &Entity,
        comps: &Comps,
        comp_id: u64,
    ) -> Result<Option<u64>, Miss> {
        let index = of.handle & INVALID_HANDLE_IDX;
        self.expect(step, index != INVALID_HANDLE_IDX && comp_id < comps.stride)?;
        // None of these sums can overflow: the pointers are below 2^47, the index below 2^17, the stride and the
        // component at most 2^9, the slot below 2^16 and the size at most 2^18.
        let slot_at = comps.map + 2 * (u64::from(index) * comps.stride + comp_id);
        let slot = self.bytes(step, slot_at).map(u16::from_le_bytes)?;
        if slot == 0xffff {
            return Ok(None);
        }
        let pool: [u8; 16] = self.bytes(step, comps.pools + 16 * comp_id)?;
        let (pool, size) = (u64_in(&pool, 0), u64_in(&pool, 8));
        self.expect(step, ptr_ok(pool) && (1..=0x4_0000).contains(&size))?;
        let comp = pool + u64::from(slot) * size;
        self.expect(step, ptr_ok(comp))?;
        Ok(Some(comp))
    }

    /// The vehicle that one of the person's components names.
    fn vehicle_by(&mut self, ped: &Ped, by: &InVehicle) -> Result<Entity, Miss> {
        let Some(comp) = self.component(by.step, &ped.entity, &ped.comps, by.comp_id)? else {
            return Err(Miss::OnFoot(Step::NoComponent));
        };
        if self.byte(by.step, comp + by.flag_at)? & by.flag == 0 {
            return Err(Miss::OnFoot(Step::NotIn));
        }
        match self.u64(by.step, comp + by.vehicle_at)? {
            0 => Err(Miss::OnFoot(Step::NoVehicle)),
            at => self.entity(Step::Vehicle, at, VEHICLE),
        }
    }

    /// The vehicle the person is in. On foot only if neither component names one and both could be read; why, the
    /// first one says.
    fn vehicle_of(&mut self, ped: &Ped) -> Result<Entity, Miss> {
        let [first, other] = &IN_VEHICLE;
        let miss = match self.vehicle_by(ped, first) {
            Ok(vehicle) => return Ok(vehicle),
            Err(miss) => miss,
        };
        match (miss, self.vehicle_by(ped, other)) {
            (_, Ok(vehicle)) => Ok(vehicle),
            (Miss::OnFoot(_), Err(unread @ Miss::Unread(_))) => Err(unread),
            _ => Err(miss),
        }
    }

    /// The reference to who sits in the driver's seat.
    fn driver_of(&mut self, vehicle: &Entity) -> Result<u32, Miss> {
        let kind = u64::from((vehicle.handle & HANDLE_KIND) >> 17);
        let row_at = self.base + GLOBAL_COMP_REGISTRY + kind * GLOBAL_COMP_REG_STRIDE + REG_STRIDE;
        let row: [u8; 0x64] = self.bytes(Step::Seats, row_at)?;
        let comps = self.comps(
            Step::Seats,
            u32_in(&row, 0),
            u64_in(&row, REG_MAP - REG_STRIDE),
            u64_in(&row, REG_POOLS - REG_STRIDE),
        )?;
        let comp_id = u64::from(row[(REG_SEAT_COMP - REG_STRIDE) as usize]);
        self.expect(Step::Seats, comp_id != 0xff)?;
        let Some(seats) = self.component(Step::Seats, vehicle, &comps, comp_id)? else {
            return Err(self.unexpected(Step::Seats));
        };
        let seat = self.byte(Step::Driver, seats + SEAT_DRIVER)?;
        if seat == 0xff {
            return Err(Miss::OnFoot(Step::NoDriverSeat));
        }
        self.expect(Step::Driver, seat < SEATS)?;
        let ped = self.u32(Step::Driver, seats + SEAT_PEDS + 4 * u64::from(seat))?;
        if ped & INVALID_HANDLE_IDX == INVALID_HANDLE_IDX {
            return Err(Miss::OnFoot(Step::SeatEmpty));
        }
        Ok(ped)
    }

    /// Where the person of a reference is, if the pool still has it.
    fn ped_from_pool(&mut self, ped_ref: u32) -> Result<u64, Miss> {
        let mut pool = self.u64(Step::Peds, self.base + PED_POOL)?;
        if !ptr_ok(pool) {
            pool = self.u64(Step::Peds, self.base + ENTITY_POOL_PED)?;
        }
        self.expect(Step::Peds, ptr_ok(pool))?;
        let head: [u8; 0x34] = self.bytes(Step::Peds, pool)?;
        let (storage, size) = (u64_in(&head, 0), u64::from(u32_in(&head, 0x08)));
        let (flags, mask) = (u64_in(&head, 0x28), u32_in(&head, 0x30));
        self.expect(
            Step::Peds,
            ptr_ok(storage) && ptr_ok(flags) && mask != 0 && (1..=0x4_0000).contains(&size),
        )?;
        let index = u64::from(ped_ref & INVALID_HANDLE_IDX);
        let flag = self.u32(Step::Peds, flags + 4 * index)?;
        let same = (flag & 0x07fe_0000) == (ped_ref & 0xfffe_0000);
        self.expect(Step::Peds, flag & mask == mask && same)?;
        // Below 2^47 + 2^35, as above.
        Ok(storage + index * size)
    }

    /// Whether the vehicle flies; `None` if its model does not say.
    fn is_aircraft(&mut self, vehicle: &Entity) -> Option<bool> {
        let model = vehicle.model;
        self.expect(Step::Model, ptr_ok(model)).ok()?;
        let of = self.byte(Step::Model, model + MODEL_TYPE).ok()? & 0x07;
        self.expect(Step::Model, of == MODEL_TYPE_VEHICLE).ok()?;
        let kind = self.u32(Step::Model, model + MODEL_VEHICLE_KIND).ok()?;
        Some(kind <= 6 && (AIRCRAFT >> kind) & 1 != 0)
    }

    /// Whether the person is at the controls of a vehicle, and of which kind.
    fn seat(&mut self, ped: &Ped) -> Seat {
        let vehicle = self.vehicle_of(ped)?;
        let driver = self.driver_of(&vehicle)?;
        let driver = self.ped_from_pool(driver)?;
        if driver != ped.entity.at {
            // Somebody else drives, if it is somebody.
            self.entity(Step::Peds, driver, PED)?;
            return Err(Miss::OnFoot(Step::OtherDriver));
        }
        Ok(self.is_aircraft(&vehicle))
    }

    /// Whether the person holds no weapon; not if that cannot be read.
    fn unarmed(&mut self, ped: &Ped) -> bool {
        let comp = self.component(Step::Weapon, &ped.entity, &ped.comps, PED_COMP_WEAPON);
        comp.ok().flatten().is_some_and(|comp| {
            self.u32(Step::Weapon, comp + WEAPON_IN_HAND) == Ok(WEAPON_UNARMED_HASH)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    use baremetal_platform::mem::{Protect, alloc, protect};

    use super::*;

    // A made-up title: the globals the reads begin at, and every thing they lead to in a page of its own, so that one
    // can be taken away. All places are from the image's base on. No value is the title's.
    const PAGE: u64 = 0x1_0000;
    const PERSONS: u64 = 0x0c00_0000;
    const PLAYER: u64 = PERSONS + 9 * PAGE;
    const OTHER: u64 = PERSONS + 4 * PAGE;
    const PED_SLOTS: u64 = 0x0c10_0000;
    const PED_POOLS: u64 = 0x0c11_0000;
    const IN_VEHICLE_COMPS: u64 = 0x0c12_0000;
    const IN_VEHICLE_ALT_COMPS: u64 = 0x0c13_0000;
    const WEAPON_COMPS: u64 = 0x0c14_0000;
    const CAR: u64 = 0x0c15_0000;
    const MODEL: u64 = 0x0c16_0000;
    const SEAT_SLOTS: u64 = 0x0c17_0000;
    const SEAT_POOLS: u64 = 0x0c18_0000;
    const SEAT_COMPS: u64 = 0x0c19_0000;
    const PERSON_POOL: u64 = 0x0c1a_0000;
    const PERSON_FLAGS: u64 = 0x0c1b_0000;
    const END: u64 = 0x0c1c_0000;

    const PED_COMPS: u64 = 0x60;
    const SEAT_COMP: u8 = 3;
    const CAR_ROW: u64 = GLOBAL_COMP_REGISTRY + 2 * GLOBAL_COMP_REG_STRIDE;
    /// Each component is the second of its pool.
    const COMP: u64 = 0x2000;
    const ALIVE: u32 = 1;
    const GENERATION: u32 = 0x0044_0000;
    /// References to the player and to the other person.
    const TO_PLAYER: u32 = GENERATION | 9;
    const TO_OTHER: u32 = GENERATION | 4;

    /// The pages of a made-up title whose image is at `base`.
    #[derive(Clone)]
    struct Made {
        base: u64,
        pages: BTreeMap<u64, Vec<u8>>,
    }

    impl Made {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            let (page, at) = (at / PAGE * PAGE, (at % PAGE) as usize);
            let page = self
                .pages
                .entry(page)
                .or_insert_with(|| vec![0; PAGE as usize]);
            page[at..at + bytes.len()].copy_from_slice(bytes);
        }

        fn put_u32(&mut self, at: u64, value: u32) {
            self.put(at, &value.to_le_bytes());
        }

        fn put_u64(&mut self, at: u64, value: u64) {
            self.put(at, &value.to_le_bytes());
        }

        fn point(&mut self, at: u64, to: u64) {
            self.put_u64(at, self.base + to);
        }

        fn entity(&mut self, at: u64, kind: &Kind, index: u32) {
            self.put(at + ENTITY_TYPE, &[kind.0]);
            self.put_u32(at + ENTITY_HANDLE, kind.1 | index);
        }

        /// Entity `index` has component `comp_id` in the pool at `pool`.
        fn component(&mut self, slots: u64, stride: u64, index: u64, pools: u64, comp: (u64, u64)) {
            let (comp_id, pool) = comp;
            self.put(slots + 2 * (index * stride + comp_id), &1u16.to_le_bytes());
            self.point(pools + 16 * comp_id, pool);
            self.put_u64(pools + 16 * comp_id + 8, COMP);
        }

        /// The player drives a car and holds a weapon.
        fn at_the_wheel(base: u64) -> Made {
            let mut m = Made {
                base,
                pages: BTreeMap::new(),
            };
            for flag in [UI_FRONTEND_ACTIVE, USER_PAUSE, MENU_PAUSE, SYS_PAUSE] {
                m.put(flag, &[0]);
            }
            m.point(LOCAL_PLAYER, PLAYER);
            m.entity(PLAYER, &PED, 5);
            m.entity(OTHER, &PED, 6);
            m.entity(CAR, &VEHICLE, 7);
            m.point(CAR + ENTITY_MODEL, MODEL);
            m.put(MODEL + MODEL_TYPE, &[MODEL_TYPE_VEHICLE]);

            m.put_u32(PED_COMP_STRIDE, PED_COMPS as u32);
            m.point(PED_COMP_MAP, PED_SLOTS);
            m.point(PED_COMP_POOLS, PED_POOLS);
            m.put(PED_SLOTS, &[0xff; 2 * 8 * PED_COMPS as usize]);
            for comp in [(0x47, IN_VEHICLE_COMPS), (0x4b, WEAPON_COMPS)] {
                m.component(PED_SLOTS, PED_COMPS, 5, PED_POOLS, comp);
            }
            m.put(IN_VEHICLE_COMPS + COMP + 0x10, &[0x20]);
            m.point(IN_VEHICLE_COMPS + COMP + 0x898, CAR);
            m.put_u32(WEAPON_COMPS + COMP + WEAPON_IN_HAND, 0x1234);

            m.put_u32(CAR_ROW + REG_STRIDE, 8);
            m.point(CAR_ROW + REG_MAP, SEAT_SLOTS);
            m.point(CAR_ROW + REG_POOLS, SEAT_POOLS);
            m.put(CAR_ROW + REG_SEAT_COMP, &[SEAT_COMP]);
            let comp = (u64::from(SEAT_COMP), SEAT_COMPS);
            m.component(SEAT_SLOTS, 8, 7, SEAT_POOLS, comp);
            m.put(SEAT_COMPS + COMP + SEAT_DRIVER, &[1]);
            m.driver(TO_PLAYER);

            m.point(PED_POOL, PERSON_POOL);
            m.point(PERSON_POOL, PERSONS);
            m.put_u32(PERSON_POOL + 8, PAGE as u32);
            m.point(PERSON_POOL + 0x28, PERSON_FLAGS);
            m.put_u32(PERSON_POOL + 0x30, ALIVE);
            for index in [4, 9] {
                m.put_u32(PERSON_FLAGS + 4 * index, ALIVE | GENERATION);
            }
            m
        }

        fn driver(&mut self, person: u32) {
            self.put_u32(SEAT_COMPS + COMP + SEAT_PEDS + 4, person);
        }

        fn with(&self, change: impl Fn(&mut Made)) -> Made {
            let mut made = self.clone();
            change(&mut made);
            made
        }

        fn without(&self, page: u64) -> Made {
            self.with(|m| assert!(m.pages.remove(&page).is_some()))
        }

        fn read(&self, at: u64, out: &mut [u8]) -> bool {
            let Some(at) = at.checked_sub(self.base) else {
                return false;
            };
            let Some(page) = self.pages.get(&(at / PAGE * PAGE)) else {
                return false;
            };
            let from = (at % PAGE) as usize;
            let Some(there) = page.get(from..from + out.len()) else {
                return false;
            };
            out.copy_from_slice(there);
            true
        }
    }

    const IMAGE: u64 = 0x1_4000_0000;
    const START: u64 = 1_000_000;

    fn car() -> Made {
        Made::at_the_wheel(IMAGE)
    }

    fn see(watch: &mut Watch, made: &Made, now: u64) -> TitleState {
        look_at(
            watch,
            made.base,
            &|at, out| made.read(at, out),
            0,
            false,
            now,
        )
    }

    /// What the reads say of the seat, before anything is held.
    fn seat_of(made: &Made) -> Seat {
        let mut title = Title {
            base: made.base,
            read: &|at, out| made.read(at, out),
            reads: &mut Reads::default(),
        };
        let player = title.player().expect("in play");
        let ped = player.and_then(|at| title.ped(at))?;
        title.seat(&ped)
    }

    /// In a car that only the other one of the two components names.
    fn by_the_other_component() -> Made {
        car().with(|m| {
            m.put(IN_VEHICLE_COMPS + COMP + 0x10, &[0]);
            let comp = (0x46, IN_VEHICLE_ALT_COMPS);
            m.component(PED_SLOTS, PED_COMPS, 5, PED_POOLS, comp);
            m.put(IN_VEHICLE_ALT_COMPS + COMP + 0xdb2, &[1]);
            m.point(IN_VEHICLE_ALT_COMPS + COMP + 0xda0, CAR);
        })
    }

    /// At the wheel at [`START`], then `made` a poll later.
    fn then(made: &Made) -> (Watch, TitleState) {
        let mut watch = Watch::default();
        assert!(see(&mut watch, &car(), START).driving);
        watch.reads = Reads::default();
        let state = see(&mut watch, made, START + 8_000);
        (watch, state)
    }

    const AT_THE_WHEEL: TitleState = TitleState {
        driving: true,
        flying: false,
        map: false,
        unarmed: false,
        playing: true,
    };
    const ON_FOOT: TitleState = TitleState {
        driving: false,
        ..AT_THE_WHEEL
    };
    const IN_A_MENU: TitleState = TitleState {
        playing: false,
        ..ON_FOOT
    };

    #[test]
    fn the_title_is_read_as_it_stands() {
        let first = |made: &Made| {
            let mut watch = Watch::default();
            let state = see(&mut watch, made, START);
            assert_eq!(watch.reads.refused.to_string(), "none");
            assert_eq!(watch.reads.unexpected.to_string(), "none");
            state
        };
        assert_eq!(first(&car()), AT_THE_WHEEL);
        for kind in 0..9 {
            let made = car().with(|m| m.put_u32(MODEL + MODEL_VEHICLE_KIND, kind));
            let flying = [1, 5, 6].contains(&kind);
            let state = first(&made);
            assert_eq!((state.driving, state.flying), (!flying, flying), "{kind}");
        }
        let no_seat: [(Step, &dyn Fn(&mut Made)); 6] = [
            (Step::NoComponent, &|m| {
                m.put(PED_SLOTS + 2 * (5 * PED_COMPS + 0x47), &[0xff; 2])
            }),
            (Step::NotIn, &|m| {
                m.put(IN_VEHICLE_COMPS + COMP + 0x10, &[0xdf])
            }),
            (Step::NoVehicle, &|m| {
                m.put_u64(IN_VEHICLE_COMPS + COMP + 0x898, 0)
            }),
            (Step::NoDriverSeat, &|m| {
                m.put(SEAT_COMPS + COMP + SEAT_DRIVER, &[0xff])
            }),
            (Step::SeatEmpty, &|m| m.driver(0xffff_ffff)),
            (Step::OtherDriver, &|m| m.driver(TO_OTHER)),
        ];
        for (why, change) in no_seat {
            let made = car().with(change);
            assert_eq!(first(&made), ON_FOOT, "{why:?}");
            assert_eq!(seat_of(&made), Err(Miss::OnFoot(why)));
        }
        // The other component that can name the vehicle, when the first does not.
        let other_way = by_the_other_component();
        assert_eq!(first(&other_way), AT_THE_WHEEL);
        // The other pool of persons, when the first is not there.
        let other_pool = car().with(|m| {
            m.put_u64(PED_POOL, 0);
            m.point(ENTITY_POOL_PED, PERSON_POOL);
        });
        assert_eq!(first(&other_pool), AT_THE_WHEEL);
        let unarmed =
            car().with(|m| m.put_u32(WEAPON_COMPS + COMP + WEAPON_IN_HAND, WEAPON_UNARMED_HASH));
        assert!(first(&unarmed).unarmed);
        for flag in [UI_FRONTEND_ACTIVE, USER_PAUSE, MENU_PAUSE, SYS_PAUSE] {
            assert_eq!(first(&car().with(|m| m.put(flag, &[1]))), IN_A_MENU);
        }
        let nobody = car().with(|m| m.put_u64(LOCAL_PLAYER, 0));
        assert_eq!(first(&nobody), IN_A_MENU);
    }

    /// Each thing the reads lead to, with the step that reads it.
    const THINGS: [(Step, u64); 11] = [
        (Step::Player, PLAYER),
        (Step::InVehicle, PED_SLOTS),
        (Step::InVehicle, PED_POOLS),
        (Step::InVehicle, IN_VEHICLE_COMPS),
        (Step::Vehicle, CAR),
        (Step::Seats, SEAT_SLOTS),
        (Step::Seats, SEAT_POOLS),
        (Step::Driver, SEAT_COMPS),
        (Step::Peds, PERSON_POOL),
        (Step::Peds, PERSON_FLAGS),
        (Step::Model, MODEL),
    ];

    #[test]
    fn a_thing_that_is_not_there_keeps_the_seat_for_a_time_and_is_counted() {
        for (step, page) in THINGS {
            let gone = car().without(page);
            let (mut watch, state) = then(&gone);
            assert_eq!(state, AT_THE_WHEEL, "{step:?} {page:#x}");
            assert_eq!(watch.reads.refused.of(step), 1, "{step:?} {page:#x}");
            assert_eq!(
                seat_of(&gone).err().unwrap_or(Miss::Unread(Step::Model)),
                Miss::Unread(step)
            );
            // Before the title has named a vehicle nothing says that the player is in one still. A car whose kind
            // cannot be read stays one.
            let most = match step {
                Step::Player | Step::InVehicle => 400_000,
                _ => 2_000_000,
            };
            let missed = START + 8_000;
            assert!(see(&mut watch, &gone, missed + most - 1).driving);
            let later = see(&mut watch, &gone, missed + most);
            assert_eq!(later.driving, step == Step::Model, "{step:?} {page:#x}");
        }
        // The other component: the first one says "not in a vehicle", but that is half an answer.
        let gone = by_the_other_component().without(IN_VEHICLE_ALT_COMPS);
        assert_eq!(seat_of(&gone), Err(Miss::Unread(Step::InVehicleAlt)));
        let gone = by_the_other_component().without(CAR);
        assert_eq!(seat_of(&gone), Err(Miss::Unread(Step::Vehicle)));
        // The driver is somebody else, who is not there.
        let (watch, state) = then(&car().with(|m| m.driver(TO_OTHER)).without(OTHER));
        assert_eq!(
            (state, watch.reads.refused.of(Step::Peds)),
            (AT_THE_WHEEL, 1)
        );
        // The weapon is nothing the seat needs.
        let (watch, state) = then(&car().without(WEAPON_COMPS));
        assert_eq!(
            (state, watch.reads.refused.of(Step::Weapon)),
            (AT_THE_WHEEL, 1)
        );
        // Nothing at all is there: in play, and on foot if there was no seat.
        let nothing = Made {
            base: IMAGE,
            pages: BTreeMap::new(),
        };
        assert_eq!(then(&nothing).1, AT_THE_WHEEL);
        assert_eq!(see(&mut Watch::default(), &nothing, START), ON_FOOT);
    }

    #[test]
    fn what_cannot_be_a_pointer_is_not_read_through() {
        let pointers = [
            (Step::Player, LOCAL_PLAYER),
            (Step::Comps, PED_COMP_MAP),
            (Step::Comps, PED_COMP_POOLS),
            (Step::InVehicle, PED_POOLS + 16 * 0x47),
            (Step::Vehicle, IN_VEHICLE_COMPS + COMP + 0x898),
            (Step::Seats, CAR_ROW + REG_MAP),
            (Step::Seats, CAR_ROW + REG_POOLS),
            (Step::Seats, SEAT_POOLS + 16 * SEAT_COMP as u64),
            (Step::Peds, PED_POOL),
            (Step::Peds, PERSON_POOL),
            (Step::Peds, PERSON_POOL + 0x28),
            (Step::Model, CAR + ENTITY_MODEL),
        ];
        for (step, at) in pointers {
            // Odd, below the first 64 KB, past the top of the address space, and all ones.
            for value in [IMAGE + 1, 0x8, 1 << 47, u64::MAX] {
                let (watch, state) = then(&car().with(|m| m.put_u64(at, value)));
                let what = format!("{step:?} {at:#x} {value:#x}");
                assert_eq!(state, AT_THE_WHEEL, "{what}");
                assert_eq!(watch.reads.unexpected.of(step), 1, "{what}");
                assert_eq!(watch.reads.refused.to_string(), "none", "{what}");
            }
        }
    }

    #[test]
    fn a_thing_of_another_kind_or_a_number_out_of_range_is_not_used() {
        let changes: [(Step, &str, &dyn Fn(&mut Made)); 16] = [
            (Step::Player, "a vehicle", &|m| m.point(LOCAL_PLAYER, CAR)),
            (Step::Player, "the handle's kind", &|m| {
                m.put_u32(PLAYER + ENTITY_HANDLE, 5)
            }),
            (Step::Comps, "no components", &|m| {
                m.put_u32(PED_COMP_STRIDE, 0)
            }),
            (Step::Comps, "too many", &|m| {
                m.put_u32(PED_COMP_STRIDE, 513)
            }),
            (Step::InVehicle, "the handle's index", &|m| {
                m.entity(PLAYER, &PED, INVALID_HANDLE_IDX)
            }),
            (Step::InVehicle, "past the stride", &|m| {
                m.put_u32(PED_COMP_STRIDE, 0x40)
            }),
            (Step::InVehicle, "components of no size", &|m| {
                m.put_u64(PED_POOLS + 16 * 0x47 + 8, 0)
            }),
            (Step::InVehicle, "of too great a size", &|m| {
                m.put_u64(PED_POOLS + 16 * 0x47 + 8, u64::MAX)
            }),
            (Step::Vehicle, "a person", &|m| {
                m.point(IN_VEHICLE_COMPS + COMP + 0x898, OTHER)
            }),
            (Step::Seats, "no seats in the registry", &|m| {
                m.put(CAR_ROW + REG_SEAT_COMP, &[0xff])
            }),
            (Step::Seats, "no seats in the vehicle", &|m| {
                m.put(SEAT_SLOTS + 2 * (7 * 8 + 3), &[0xff; 2])
            }),
            (Step::Driver, "a seat past the last", &|m| {
                m.put(SEAT_COMPS + COMP + SEAT_DRIVER, &[SEATS])
            }),
            (Step::Peds, "a person who is gone", &|m| {
                m.put_u32(PERSON_FLAGS + 4 * 9, GENERATION)
            }),
            (Step::Peds, "another one in the place", &|m| {
                m.put_u32(PERSON_FLAGS + 4 * 9, ALIVE | 0x0046_0000)
            }),
            (Step::Peds, "no person", &|m| {
                m.driver(TO_OTHER);
                m.put(OTHER + ENTITY_TYPE, &[9]);
            }),
            (Step::Model, "no vehicle's model", &|m| {
                m.put(MODEL + MODEL_TYPE, &[4])
            }),
        ];
        for (step, what, change) in changes {
            let (watch, state) = then(&car().with(change));
            assert!(state.driving, "{step:?}: {what}");
            assert!(watch.reads.unexpected.of(step) > 0, "{step:?}: {what}");
            assert_eq!(watch.reads.refused.to_string(), "none", "{step:?}: {what}");
        }
    }

    #[test]
    fn no_place_is_read_twice_and_a_look_is_some_twenty_reads() {
        for made in [car(), car().with(|m| m.driver(TO_OTHER))] {
            let places = RefCell::new(Vec::new());
            let read = |at: u64, out: &mut [u8]| {
                places.borrow_mut().push((at, at + out.len() as u64));
                made.read(at, out)
            };
            let mut watch = Watch::default();
            look_at(&mut watch, IMAGE, &read, 0, false, START);
            let mut places = places.into_inner();
            assert_eq!(places.len() as u64, watch.reads.made);
            assert!(places.len() <= 30, "{}", places.len());
            places.sort_unstable();
            for two in places.windows(2) {
                assert!(two[0].1 <= two[1].0, "{two:x?}");
            }
        }
    }

    /// The title changes its memory while it is read: from any read on it is gone, or holds something else.
    #[test]
    fn a_title_that_changes_under_the_reads_costs_no_more_than_a_miss() {
        let made = car();
        let mut watch = Watch::default();
        see(&mut watch, &made, START);
        let reads = watch.reads.made;
        for from in 0..reads {
            let count = Cell::new(0);
            let vanishes = |at: u64, out: &mut [u8]| {
                count.set(count.get() + 1);
                count.get() <= from && made.read(at, out)
            };
            let mut watch = Watch::default();
            see(&mut watch, &made, START);
            let state = look_at(&mut watch, IMAGE, &vanishes, 0, false, START + 8_000);
            assert_eq!(state, AT_THE_WHEEL, "gone from read {from} on");
        }
        // Words of all kinds in the place of the real ones, by a fixed rule: no sum overflows and no index is out of
        // range, whatever the title holds.
        let seed = Cell::new(1u64);
        let next = || {
            seed.set(
                seed.get()
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407),
            );
            seed.get() >> 24
        };
        let word = || {
            let any = (next() << 24) ^ next();
            match next() % 6 {
                0 => 0,
                1 => u64::MAX,
                2 => (IMAGE + any % END) & !3,
                3 => (1 << 47) - 4,
                4 => any & 0x0f0f,
                _ => any,
            }
        };
        let mut driving = 0;
        for _ in 0..50_000 {
            let odds = next() % 24 + 2;
            let read = |at: u64, out: &mut [u8]| {
                if next() % odds != 0 {
                    return made.read(at, out);
                }
                for bytes in out.chunks_mut(8) {
                    bytes.copy_from_slice(&word().to_le_bytes()[..bytes.len()]);
                }
                true
            };
            let state = look_at(&mut Watch::default(), IMAGE, &read, 0, false, START);
            driving += u32::from(state.driving);
        }
        assert!(driving > 0, "some looks still find the seat");
    }

    #[test]
    fn a_passenger_gives_the_seat_up_as_one_who_got_out_does() {
        let passenger = car().with(|m| m.driver(TO_OTHER));
        let (mut watch, state) = then(&passenger);
        assert_eq!(state, AT_THE_WHEEL);
        assert!(see(&mut watch, &passenger, START + 400_000).driving);
        assert_eq!(see(&mut watch, &passenger, START + 408_000), ON_FOOT);
    }

    #[test]
    fn another_person_to_play_is_not_in_the_last_ones_seat() {
        // The first one drives, the other one stands beside the car.
        let other = car().with(|m| m.point(LOCAL_PLAYER, OTHER));
        assert_eq!(seat_of(&other), Err(Miss::OnFoot(Step::NoComponent)));
        assert_eq!(then(&other).1, ON_FOOT);
    }

    #[test]
    fn the_seat_outlives_a_pause_and_the_map_and_the_misses_after_them() {
        let paused = car().with(|m| m.put(USER_PAUSE, &[1]));
        let (mut watch, state) = then(&paused);
        assert_eq!(state, IN_A_MENU);
        assert_eq!(see(&mut watch, &paused, START + 60_000_000), IN_A_MENU);
        let unread = car().without(CAR);
        assert_eq!(see(&mut watch, &unread, START + 60_008_000), AT_THE_WHEEL);

        // On the map the player is not looked for.
        let (made, now) = (car(), START + 61_000_000);
        let read = |at: u64, out: &mut [u8]| made.read(at, out);
        let state = look_at(&mut watch, IMAGE, &read, now - 330_000, false, now);
        assert_eq!((state.map, state.driving), (true, false));
        let on_foot = car().with(|m| m.driver(TO_OTHER));
        assert_eq!(see(&mut watch, &on_foot, now + 200_000), AT_THE_WHEEL);
    }

    /// The map counts as open for half a second after the title has closed it. F pressed in that time gets out all the
    /// same, so the seat is not held and W is no trigger on foot.
    #[test]
    fn getting_out_with_f_right_after_the_map_ends_the_seat_at_once() {
        let out = car().with(|m| m.driver(0xffff_ffff));
        for (f, driving) in [(true, false), (false, true)] {
            let mut watch = Watch::default();
            let mut look = |made: &Made, last_map: u64, f: bool, now: u64| {
                let read = |at: u64, out: &mut [u8]| made.read(at, out);
                look_at(&mut watch, IMAGE, &read, last_map, f, now)
            };
            assert_eq!(look(&car(), 0, false, START), AT_THE_WHEEL);
            let closed = START + 1_000_000;
            assert!(look(&car(), closed, false, closed).map);
            assert!(look(&car(), closed, f, closed + 300_000).map);
            assert!(look(&car(), closed, false, closed + 400_000).map);
            let state = look(&out, closed, false, closed + 508_000);
            assert_eq!((state.map, state.driving), (false, driving), "F: {f}");
        }
    }

    /// F tapped at the wheel and then the map opened, for however long: he is on foot as it closes, and W is no trigger.
    #[test]
    fn getting_out_with_f_and_the_map_opened_then_ends_the_seat_at_once() {
        let out = car().with(|m| m.driver(0xffff_ffff));
        for open_s in [1, 4, 6, 20] {
            let mut watch = Watch::default();
            let mut look = |made: &Made, last_map: u64, f: bool, now: u64| {
                let read = |at: u64, out: &mut [u8]| made.read(at, out);
                look_at(&mut watch, IMAGE, &read, last_map, f, now)
            };
            assert_eq!(look(&car(), 0, false, START), AT_THE_WHEEL);
            assert_eq!(look(&car(), 0, true, START + 8_000), AT_THE_WHEEL);
            let closed = START + open_s * 1_000_000;
            for now in (START + 100_000..=closed).step_by(100_000) {
                assert!(look(&out, now, false, now).map);
            }
            assert!(look(&out, closed, false, closed + 499_000).map);
            let state = look(&out, closed, false, closed + 508_000);
            assert_eq!((state.map, state.driving), (false, false), "{open_s} s");
        }
    }

    /// Runs the test `name` in a process of its own, with `value` in [`CHILD`].
    fn child(name: &str, value: &str) -> std::process::Output {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg(format!("title_controls::tests::{name}"))
            .env(CHILD, value)
            .env("NO_COLOR", "1")
            .env_remove("RUST_LOG")
            .env_remove(baremetal_core::switches::LOG.name)
            .output()
            .unwrap()
    }
    const CHILD: &str = "TEST_TITLE_CONTROLS_CHILD";

    /// The made-up title in real memory, as this process's title: its base.
    fn in_real_memory() -> *mut u8 {
        // SAFETY: fresh memory of this process, which ends with the test; the writes are inside it.
        unsafe {
            let base = alloc(None, END as usize, Protect::READ_WRITE).unwrap();
            for (at, bytes) in Made::at_the_wheel(base as u64).pages {
                base.add(at as usize)
                    .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            }
            BASE.store(base as usize, Ordering::Release);
            base
        }
    }

    /// The made-up title in real memory, a thing at a time made unreadable: the process goes on, and the log's line
    /// names the step. A process for each, as the image's place and the numbers are the process's, and a read that
    /// is not checked ends it.
    #[test]
    fn an_unreadable_pointer_does_not_end_the_run() {
        let Ok(thing) = std::env::var(CHILD) else {
            for (i, (step, page)) in THINGS.iter().enumerate() {
                let out = child("an_unreadable_pointer_does_not_end_the_run", &i.to_string());
                let said = String::from_utf8_lossy(&out.stderr);
                assert!(
                    out.status.success(),
                    "{step:?} {page:#x}: {}\n{said}",
                    out.status
                );
                let name = Miss::Unread(*step).to_string();
                let counted = format!("refused={}:1", name.strip_prefix("unread:").unwrap());
                assert!(said.contains(&counted), "{counted}: {said}");
            }
            return;
        };
        let page = THINGS[thing.parse::<usize>().unwrap()].1;
        baremetal_core::logging::init("info");
        log_totals();
        assert_eq!(look(), TitleState::default(), "the title is not known yet");
        let base = in_real_memory();
        assert!(look().driving);
        // SAFETY: inside the test's own memory.
        unsafe { protect(base.add(page as usize), PAGE as usize, Protect::NO_ACCESS) }.unwrap();
        assert!(look().driving);
        log_totals();
    }

    /// The key as the window hands it over. In a process of its own, as the keys are the process's, too.
    #[test]
    fn getting_out_with_f_ends_the_seat_at_once() {
        if std::env::var_os(CHILD).is_none() {
            let out = child("getting_out_with_f_ends_the_seat_at_once", "1");
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{said}");
            return;
        }
        let base = in_real_memory();
        let driver = |person: u32| {
            let at = (SEAT_COMPS + COMP + SEAT_PEDS + 4) as usize;
            // SAFETY: inside the test's own memory.
            unsafe { base.add(at).cast::<u32>().write_unaligned(person) };
        };
        assert!(look().driving);
        driver(0xffff_ffff);
        assert!(look().driving, "without the key it may be a gap");
        driver(TO_PLAYER);
        // The key itself and not the constant, so that another key there fails.
        gameinput::set_live_key(b'F', true);
        assert!(look().driving);
        gameinput::set_live_key(b'F', false);
        assert!(look().driving);
        driver(0xffff_ffff);
        assert!(!look().driving);
    }
}
