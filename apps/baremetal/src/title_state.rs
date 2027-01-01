//! What the readings of [`crate::title_controls`] say of the title. Nothing here reads the title, so all of it can be
//! tested without it (#1245).
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use baremetal_hle::modules::gameinput::TitleState;

/// The map counts as open this long after its last update.
const MAP_LIVE_US: u64 = 250_000;

/// Whether the map is open at `now`, last updated at `last_map` (0: never).
pub(crate) fn map_open(last_map: u64, now: u64) -> bool {
    last_map != 0 && now.saturating_sub(last_map) < MAP_LIVE_US
}

pub(crate) fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

/// The state for the bindings; `seat` is the player's at the controls of a vehicle, `Some(true)` an aircraft's.
pub(crate) fn state_of(map: bool, playing: bool, seat: Option<bool>, unarmed: bool) -> TitleState {
    TitleState {
        driving: seat == Some(false),
        flying: seat == Some(true),
        map,
        unarmed,
        playing,
    }
}
