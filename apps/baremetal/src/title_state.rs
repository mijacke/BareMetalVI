//! What the readings of [`crate::title_controls`] say of the title, and how long a reading holds when the next ones
//! fail. Nothing here reads the title, so all of it can be tested without it (#1245).
//!
//! Origin: WinMac, by way of the Silvex engine; [`SeatHold`] straight from WinMac (its commit `c8ce7540`); changed
//! here in December 2026 and January 2027 (see NOTICE.md).

use baremetal_hle::modules::gameinput::TitleState;

/// The map counts as open this long after its last update.
const MAP_LIVE_US: u64 = 250_000;

/// How long a seat outlives a read that misses it, in µs. The misses seen in WinMac last 130 to 200 ms; on the
/// on-foot keys the mouse buttons are the triggers, which a vehicle takes as gas and brake.
const SEAT_HOLD_US: u64 = 400_000;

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

/// The player's seat (`Some(true)` an aircraft's), kept through reads that miss it for a moment.
pub(crate) struct SeatHold {
    seat: Option<bool>,
    /// When the reads in play began to miss the seat.
    missed: Option<u64>,
}

impl SeatHold {
    pub(crate) const fn new() -> Self {
        Self {
            seat: None,
            missed: None,
        }
    }

    /// The seat to act on at `now`. `read` is this poll's read, `None` while a menu or the map is up: no seat is
    /// acted on there, but the last one is kept, so play goes on with it if the first reads after it miss.
    pub(crate) fn update(&mut self, read: Option<Option<bool>>, now: u64) -> Option<bool> {
        let Some(read) = read else {
            self.missed = None;
            return None;
        };
        if read.is_some() {
            *self = Self {
                seat: read,
                missed: None,
            };
        } else if now.saturating_sub(*self.missed.get_or_insert(now)) >= SEAT_HOLD_US {
            self.seat = None;
        }
        self.seat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAR: Option<bool> = Some(false);
    const PLANE: Option<bool> = Some(true);

    #[test]
    fn a_short_miss_keeps_the_seat() {
        let mut hold = SeatHold::new();
        assert_eq!(hold.update(Some(CAR), 1_000), CAR);
        assert_eq!(hold.update(Some(None), 10_000), CAR);
        assert_eq!(hold.update(Some(None), 200_000), CAR);
        assert_eq!(hold.update(Some(CAR), 210_000), CAR);
        // A later miss has the whole time again.
        assert_eq!(hold.update(Some(None), 500_000), CAR);
        assert_eq!(hold.update(Some(None), 500_000 + SEAT_HOLD_US - 1), CAR);
    }

    #[test]
    fn getting_out_ends_the_seat_after_the_hold() {
        let mut hold = SeatHold::new();
        hold.update(Some(PLANE), 0);
        assert_eq!(hold.update(Some(None), 10), PLANE);
        assert_eq!(hold.update(Some(None), 10 + SEAT_HOLD_US), None);
        assert_eq!(hold.update(Some(None), 20 + SEAT_HOLD_US), None);
    }

    #[test]
    fn menus_have_no_seat_and_play_goes_on_with_the_last_one() {
        let mut hold = SeatHold::new();
        hold.update(Some(CAR), 0);
        hold.update(Some(None), 100);
        // However long the pause, the hold starts with the first miss after it.
        assert_eq!(hold.update(None, 200), None);
        assert_eq!(hold.update(None, 60_000_000), None);
        assert_eq!(hold.update(Some(None), 60_000_100), CAR);
        assert_eq!(hold.update(Some(None), 60_000_100 + SEAT_HOLD_US), None);
    }

    #[test]
    fn a_seat_read_is_taken_at_once_and_on_foot_stays_on_foot() {
        let mut hold = SeatHold::new();
        assert_eq!(hold.update(Some(None), 0), None);
        assert_eq!(hold.update(None, 10), None);
        assert_eq!(hold.update(Some(None), 20), None);
        assert_eq!(hold.update(Some(CAR), 30), CAR);
        assert_eq!(hold.update(Some(PLANE), 40), PLANE);
    }
}
