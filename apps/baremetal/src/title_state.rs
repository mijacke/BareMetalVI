//! What the readings of [`crate::title_controls`] say of the title, and how long a reading holds when the next ones
//! fail. Nothing here reads the title, so all of it can be tested without it (#1245).
//!
//! Origin: WinMac, by way of the Silvex engine; [`SeatHold`] straight from WinMac (its commit `c8ce7540`); changed
//! here in December 2026 and January 2027 (see NOTICE.md).

use std::fmt;

use baremetal_hle::modules::gameinput::TitleState;

/// The map counts as open this long after its last update.
const MAP_LIVE_US: u64 = 250_000;

/// How long a seat outlives the title's word that the player is not at the controls, in µs. The misses seen in
/// WinMac last 130 to 200 ms; on the on-foot keys the mouse buttons are the triggers, which a vehicle takes as gas
/// and brake.
const SEAT_HOLD_US: u64 = 400_000;
/// How long a seat outlives reads that could not be made and so say nothing of the player. No measurement stands
/// behind it (#1245): too short, and W stops being the throttle in a long gap; too long, and after getting out W is
/// still the right trigger, which shoots.
const SEAT_UNREAD_US: u64 = 2_000_000;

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

/// What a read of the title is for, in the order of the reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The flags of the menus.
    Flags,
    /// The local player.
    Player,
    /// The table of persons' components.
    Comps,
    /// The player's component that names the vehicle, and the other one that can.
    InVehicle,
    InVehicleAlt,
    Vehicle,
    /// The vehicle's list of seats.
    Seats,
    /// Who sits in the driver's.
    Driver,
    /// The pool the driver is looked up in.
    Peds,
    /// What kind of vehicle it is.
    Model,
    /// The weapon in hand.
    Weapon,
}

/// The steps' names in the log, in their order.
const STEPS: [&str; Step::Weapon as usize + 1] = [
    "flags",
    "player",
    "comps",
    "in_vehicle",
    "in_vehicle_alt",
    "vehicle",
    "seats",
    "driver",
    "peds",
    "model",
    "weapon",
];

/// Why a poll's reads do not show the player at the controls of a vehicle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Miss {
    /// The title says that the player is not: the step is where it says so.
    OnFoot(Step),
    /// The step could not be read, or holds what it cannot hold. That says nothing of the player.
    Unread(Step),
}

impl fmt::Display for Miss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, step) = match *self {
            Miss::OnFoot(step) => ("on_foot", step),
            Miss::Unread(step) => ("unread", step),
        };
        write!(f, "{what}:{}", STEPS[step as usize])
    }
}

/// One poll's read of the seat: at the controls, of an aircraft (`Some(true)`), of another vehicle (`Some(false)`)
/// or of one whose kind could not be read.
pub(crate) type Seat = Result<Option<bool>, Miss>;

/// The player's seat (`Some(true)` an aircraft's), kept through reads that miss it for a moment.
#[derive(Default)]
struct SeatHold {
    seat: Option<bool>,
    /// When the reads in play began to miss the seat.
    missed: Option<u64>,
    /// When the title first said since then that the player is on foot.
    on_foot: Option<u64>,
}

impl SeatHold {
    /// The seat to act on at `now`. `read` is this poll's read, `None` while a menu or the map is up: no seat is
    /// acted on there, but the last one is kept, so play goes on with it if the first reads after it miss.
    fn update(&mut self, read: Option<Seat>, now: u64) -> Option<bool> {
        let Some(read) = read else {
            (self.missed, self.on_foot) = (None, None);
            return None;
        };
        match read {
            // Of an unknown kind: the seat it was, or else a car's.
            Ok(aircraft) => {
                *self = Self {
                    seat: Some(aircraft.or(self.seat).unwrap_or(false)),
                    ..Self::default()
                }
            }
            Err(miss) => {
                self.missed.get_or_insert(now);
                if let Miss::OnFoot(_) = miss {
                    self.on_foot.get_or_insert(now);
                }
                let over = |since: Option<u64>, most| {
                    since.is_some_and(|since| now.saturating_sub(since) >= most)
                };
                if over(self.on_foot, SEAT_HOLD_US) || over(self.missed, SEAT_UNREAD_US) {
                    self.seat = None;
                }
            }
        }
        self.seat
    }
}

/// A count a step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PerStep([u64; STEPS.len()]);

impl PerStep {
    pub(crate) fn add(&mut self, step: Step) {
        self.0[step as usize] += 1;
    }

    #[cfg(test)]
    pub(crate) fn of(&self, step: Step) -> u64 {
        self.0[step as usize]
    }
}

/// `driver:3,peds:1`: the steps with a count, `none` if there is no such step.
impl fmt::Display for PerStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut between = "";
        for (name, count) in STEPS.iter().zip(self.0).filter(|s| s.1 != 0) {
            write!(f, "{between}{name}:{count}")?;
            between = ",";
        }
        if between.is_empty() {
            f.write_str("none")?;
        }
        Ok(())
    }
}

/// The reads of the title since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reads {
    pub(crate) made: u64,
    /// The memory was not there: each of these would have ended the run if it were read through the pointer.
    pub(crate) refused: PerStep,
    /// A pointer that is none, or a thing that is not what the step looks for.
    pub(crate) unexpected: PerStep,
}

/// The title from poll to poll: what holds over a failed read.
#[derive(Default)]
pub(crate) struct Watch {
    hold: SeatHold,
    shown: Option<(bool, bool, Option<bool>)>,
    pub(crate) reads: Reads,
}

impl Watch {
    /// The state for the bindings at `now`; `seat` is this poll's read of it, `None` in a menu and on the map.
    pub(crate) fn state(
        &mut self,
        map: bool,
        playing: bool,
        seat: Option<Seat>,
        unarmed: bool,
        now: u64,
    ) -> TitleState {
        let why = seat.and_then(Result::err);
        let seat = self.hold.update(seat, now);
        if self.shown.replace((map, playing, seat)) != Some((map, playing, seat)) {
            tracing::info!(
                map,
                playing,
                driving = seat == Some(false),
                flying = seat == Some(true),
                why = %why.filter(|_| seat.is_none()).map_or_else(|| "-".into(), |why| why.to_string()),
                "controls: the title's state changed"
            );
        }
        state_of(map, playing, seat, unarmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAR: Option<bool> = Some(false);
    const PLANE: Option<bool> = Some(true);
    const IN_CAR: Option<Seat> = Some(Ok(CAR));
    const IN_PLANE: Option<Seat> = Some(Ok(PLANE));
    const ON_FOOT: Option<Seat> = Some(Err(Miss::OnFoot(Step::Driver)));
    const UNREAD: Option<Seat> = Some(Err(Miss::Unread(Step::Vehicle)));

    // The four tests of WinMac's `c8ce7540`, where every miss was "on foot".

    #[test]
    fn a_short_miss_keeps_the_seat() {
        let mut hold = SeatHold::default();
        assert_eq!(hold.update(IN_CAR, 1_000), CAR);
        assert_eq!(hold.update(ON_FOOT, 10_000), CAR);
        assert_eq!(hold.update(ON_FOOT, 200_000), CAR);
        assert_eq!(hold.update(IN_CAR, 210_000), CAR);
        // A later miss has the whole time again.
        assert_eq!(hold.update(ON_FOOT, 500_000), CAR);
        assert_eq!(hold.update(ON_FOOT, 500_000 + SEAT_HOLD_US - 1), CAR);
    }

    #[test]
    fn getting_out_ends_the_seat_after_the_hold() {
        let mut hold = SeatHold::default();
        hold.update(IN_PLANE, 0);
        assert_eq!(hold.update(ON_FOOT, 10), PLANE);
        assert_eq!(hold.update(ON_FOOT, 10 + SEAT_HOLD_US), None);
        assert_eq!(hold.update(ON_FOOT, 20 + SEAT_HOLD_US), None);
    }

    #[test]
    fn menus_have_no_seat_and_play_goes_on_with_the_last_one() {
        let mut hold = SeatHold::default();
        hold.update(IN_CAR, 0);
        hold.update(ON_FOOT, 100);
        // However long the pause, the hold starts with the first miss after it.
        assert_eq!(hold.update(None, 200), None);
        assert_eq!(hold.update(None, 60_000_000), None);
        assert_eq!(hold.update(ON_FOOT, 60_000_100), CAR);
        assert_eq!(hold.update(ON_FOOT, 60_000_100 + SEAT_HOLD_US), None);
    }

    #[test]
    fn a_seat_read_is_taken_at_once_and_on_foot_stays_on_foot() {
        let mut hold = SeatHold::default();
        assert_eq!(hold.update(ON_FOOT, 0), None);
        assert_eq!(hold.update(None, 10), None);
        assert_eq!(hold.update(ON_FOOT, 20), None);
        assert_eq!(hold.update(IN_CAR, 30), CAR);
        assert_eq!(hold.update(IN_PLANE, 40), PLANE);
    }

    #[test]
    fn what_cannot_be_read_keeps_the_seat_longer_but_not_for_ever() {
        let mut hold = SeatHold::default();
        assert_eq!(
            hold.update(UNREAD, 0),
            None,
            "no seat comes from a failed read"
        );
        hold.update(IN_CAR, 1_000);
        assert_eq!(hold.update(UNREAD, 10_000), CAR);
        assert_eq!(hold.update(UNREAD, 10_000 + SEAT_HOLD_US), CAR);
        assert_eq!(hold.update(UNREAD, 10_000 + SEAT_UNREAD_US - 1), CAR);
        assert_eq!(hold.update(UNREAD, 10_000 + SEAT_UNREAD_US), None);
        assert_eq!(hold.update(UNREAD, 20_000 + SEAT_UNREAD_US), None);
    }

    #[test]
    fn a_failed_read_between_does_not_put_off_getting_out() {
        let mut hold = SeatHold::default();
        hold.update(IN_CAR, 0);
        assert_eq!(hold.update(UNREAD, 100_000), CAR);
        assert_eq!(hold.update(ON_FOOT, 200_000), CAR);
        assert_eq!(hold.update(UNREAD, 300_000), CAR);
        assert_eq!(hold.update(ON_FOOT, 200_000 + SEAT_HOLD_US - 1), CAR);
        // The title has said "on foot" for the hold's time, and no seat since: what this read fails at is no matter.
        assert_eq!(hold.update(UNREAD, 200_000 + SEAT_HOLD_US), None);
    }

    #[test]
    fn a_vehicle_of_an_unknown_kind_is_the_one_it_was_or_else_a_car() {
        let mut hold = SeatHold::default();
        assert_eq!(hold.update(Some(Ok(None)), 0), CAR);
        hold.update(IN_PLANE, 10);
        assert_eq!(hold.update(Some(Ok(None)), 20), PLANE);
        assert_eq!(hold.update(IN_CAR, 30), CAR);
    }
}
