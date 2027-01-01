//! What the readings of [`crate::title_controls`] say of the title, and how long a reading holds when the next ones
//! fail. Nothing here reads the title, so all of it can be tested without it (#1245).
//!
//! Origin: WinMac, by way of the Silvex engine; [`SeatHold`] straight from WinMac (its commit `c8ce7540`); changed
//! here in December 2026 and January 2027 (see NOTICE.md).

use std::fmt;

use baremetal_hle::modules::gameinput::TitleState;

/// The map counts as open this long after its last update. The title updates it once a frame, and the longest frame
/// of a drive was 330 ms; shorter than a frame, the map would close and open again at each.
const MAP_LIVE_US: u64 = 500_000;
/// A map that opens again this soon was closed by [`MAP_LIVE_US`], not by the player.
const MAP_FLIP_US: u64 = 1_000_000;

// How long a seat outlives the reads that miss it, in µs. Too short, and W stops being the throttle in a gap; too
// long, and after getting out W is still the right trigger, which shoots. The shot is the worse fault, so the seat is
// held only as long as something speaks for it (#1245).

/// When nothing says that the player is in a vehicle: the title says that he is not at the controls, or the read fails
/// before it names one. The misses seen in WinMac last 130 to 200 ms.
const SEAT_HOLD_US: u64 = 400_000;
/// When the title still names the vehicle he is in, and only who drives it could not be read. No measurement stands
/// behind it.
const SEAT_UNREAD_US: u64 = 2_000_000;
/// This long after the key that gets out was down at the controls, the first miss ends the seat.
const GETTING_OUT_US: u64 = 5_000_000;
/// A seat read again this long after the first miss counts as the same seat, in the log's numbers only.
const SEAT_BACK_US: u64 = 10_000_000;

/// How often the numbers go to the log.
const LOG_EVERY_US: u64 = 60_000_000;

/// Whether the map is open at `now`, last updated at `last_map` (0: never).
pub(crate) fn map_open(last_map: u64, now: u64) -> bool {
    last_map != 0 && now.saturating_sub(last_map) < MAP_LIVE_US
}

/// The time between two of the map's updates, if the map was open all along; the longest one says whether
/// [`MAP_LIVE_US`] is long enough.
pub(crate) fn map_gap(last_map: u64, now: u64) -> Option<u64> {
    let gap = now.saturating_sub(last_map);
    (last_map != 0 && gap < MAP_LIVE_US + MAP_FLIP_US).then_some(gap)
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

/// What a read of the title is for, in the order of the reads; then what the title says when the player is not at the
/// controls.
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
    /// The player has no component that could name a vehicle, it says that he is in none, or it names none.
    NoComponent,
    NotIn,
    NoVehicle,
    /// The vehicle has no driver's seat, nobody sits in it, or somebody else does.
    NoDriverSeat,
    SeatEmpty,
    OtherDriver,
}

/// The steps' names in the log, in their order.
const STEPS: [&str; Step::OtherDriver as usize + 1] = [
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
    "no_component",
    "not_in",
    "no_vehicle",
    "no_driver_seat",
    "seat_empty",
    "other_driver",
];

/// Why a poll's reads do not show the player at the controls of a vehicle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Miss {
    /// The title says that the player is not, and this is how.
    OnFoot(Step),
    /// The step could not be read, or holds what it cannot hold.
    Unread(Step),
}

impl Miss {
    /// Whether the title has named the vehicle that the player is in, before the read failed.
    fn in_a_vehicle(self) -> bool {
        use Step::{Driver, Peds, Seats, Vehicle};
        matches!(self, Miss::Unread(Vehicle | Seats | Driver | Peds))
    }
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

/// The key that gets out of a vehicle, which is also the one that gets in.
#[derive(Default)]
struct OutKey {
    down: bool,
    /// The press that goes on, or the last one, began at the controls.
    out: bool,
    /// When such a press was last seen down.
    asked: Option<u64>,
}

impl OutKey {
    /// The key is `down` or not at `now`; `seated` is whether there is a seat to get out of, `None` in a menu.
    fn look(&mut self, down: bool, seated: Option<bool>, now: u64) {
        if down && !self.down {
            self.out = seated == Some(true);
            if seated == Some(false) {
                // He gets in again.
                self.asked = None;
            }
        }
        self.down = down;
        if down && self.out {
            self.asked = Some(now);
        }
    }

    fn getting_out(&self, now: u64) -> bool {
        self.asked
            .is_some_and(|at| now.saturating_sub(at) < GETTING_OUT_US)
    }
}

/// The player's seat (`Some(true)` an aircraft's), kept through reads that miss it for a moment.
#[derive(Default)]
struct SeatHold {
    seat: Option<bool>,
    /// When the reads in play began to miss the seat.
    missed: Option<u64>,
    /// When, since then, the first read came that does not say that the player is in a vehicle.
    no_vehicle: Option<u64>,
    out_key: OutKey,
}

impl SeatHold {
    /// The seat to act on at `now`. `read` is this poll's read, `None` while a menu or the map is up: no seat is
    /// acted on there, but the last one is kept, so play goes on with it if the first reads after it miss.
    fn update(&mut self, read: Option<Seat>, now: u64) -> Option<bool> {
        let Some(read) = read else {
            (self.missed, self.no_vehicle) = (None, None);
            // In a menu and on the map the time stands still for him who is getting out.
            if self.out_key.getting_out(now) {
                self.out_key.asked = Some(now);
            }
            return None;
        };
        match read {
            // Of an unknown kind: the seat it was, or else a car's.
            Ok(aircraft) => {
                self.seat = Some(aircraft.or(self.seat).unwrap_or(false));
                (self.missed, self.no_vehicle) = (None, None);
            }
            Err(miss) => {
                self.missed.get_or_insert(now);
                if !miss.in_a_vehicle() {
                    self.no_vehicle.get_or_insert(now);
                }
                let over = |since: Option<u64>, most| {
                    since.is_some_and(|since| now.saturating_sub(since) >= most)
                };
                if self.out_key.getting_out(now)
                    || over(self.no_vehicle, SEAT_HOLD_US)
                    || over(self.missed, SEAT_UNREAD_US)
                {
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

/// What became of the seat since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SeatCounts {
    /// The reads began to miss a seat, ...
    lost: u64,
    /// ... and read it again while it was held, ...
    kept: u64,
    /// ... or the hold ran out, ...
    ended: u64,
    /// ... and then it was read again all the same: the keys were the on-foot ones in between.
    back: u64,
    /// The longest time until a seat was read again, held or not.
    longest_us: u64,
    /// The first miss of each loss.
    on_foot: PerStep,
    unread: PerStep,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MapCounts {
    opened: u64,
    /// Opened again within [`MAP_FLIP_US`].
    flips: u64,
}

/// The title from poll to poll: what holds over a failed read, and the numbers for the log.
#[derive(Default)]
pub(crate) struct Watch {
    hold: SeatHold,
    /// The loss that goes on: when it began, and with what.
    gap: Option<(u64, Miss)>,
    /// Whose seat it is: the local player's place in the title.
    player: u64,
    unarmed: bool,
    map: bool,
    map_closed: Option<u64>,
    shown: Option<(bool, bool, Option<bool>)>,
    pub(crate) reads: Reads,
    looks: u64,
    spent_us: u64,
    longest_look_us: u64,
    logged: u64,
    seats: SeatCounts,
    maps: MapCounts,
}

impl Watch {
    /// The local player is the one at `at`. Another one than before (the other character, or the one of a save just
    /// loaded) has not been in the seat that is held.
    pub(crate) fn plays(&mut self, at: u64) {
        if at != self.player {
            self.player = at;
            self.hold.seat = None;
            self.gap = None;
        }
    }

    /// The key that gets in and out of a vehicle is `down` or not at `now`, `in_play` or in a menu. The map is play
    /// here: it counts as open for a moment after the title has closed it, and the title has the key by then.
    pub(crate) fn out_key(&mut self, down: bool, in_play: bool, now: u64) {
        let seated = in_play.then_some(self.hold.seat.is_some());
        self.hold.out_key.look(down, seated, now);
    }

    /// The state for the bindings at `now`; `seat` is this poll's read of it, `None` in a menu and on the map.
    pub(crate) fn state(
        &mut self,
        map: bool,
        playing: bool,
        seat: Option<Seat>,
        unarmed: bool,
        now: u64,
    ) -> TitleState {
        self.count_map(map, now);
        self.unarmed = unarmed;
        let why = seat.and_then(Result::err);
        let seat = self.seat(seat, now);
        if self.shown.replace((map, playing, seat)) != Some((map, playing, seat)) {
            tracing::info!(
                map,
                playing,
                driving = seat == Some(false),
                flying = seat == Some(true),
                unarmed,
                why = %why.filter(|_| seat.is_none()).map_or_else(|| "-".into(), |why| why.to_string()),
                "controls: the title's state changed"
            );
        }
        state_of(map, playing, seat, unarmed)
    }

    /// The seat to act on, its losses counted.
    fn seat(&mut self, read: Option<Seat>, now: u64) -> Option<bool> {
        let before = self.hold.seat;
        let seat = self.hold.update(read, now);
        match read {
            None => self.gap = None,
            Some(Err(miss)) => {
                if before.is_some() && self.gap.is_none() {
                    self.gap = Some((now, miss));
                    self.seats.lost += 1;
                    match miss {
                        Miss::OnFoot(step) => self.seats.on_foot.add(step),
                        Miss::Unread(step) => self.seats.unread.add(step),
                    }
                }
                self.seats.ended += u64::from(before.is_some() && seat.is_none());
            }
            Some(Ok(_)) => {
                if let Some((since, miss)) = self.gap.take() {
                    let gap = now.saturating_sub(since);
                    if before.is_some() {
                        self.seats.kept += 1;
                    } else if gap < SEAT_BACK_US {
                        self.seats.back += 1;
                        tracing::info!(
                            gap_ms = gap / 1000,
                            first = %miss,
                            "controls: the seat is read again, after it was given up"
                        );
                    }
                    if gap < SEAT_BACK_US {
                        self.seats.longest_us = self.seats.longest_us.max(gap);
                    }
                }
            }
        }
        seat
    }

    fn count_map(&mut self, map: bool, now: u64) {
        if map == self.map {
            return;
        }
        self.map = map;
        if map {
            self.maps.opened += 1;
            let closed = self.map_closed.map(|at| now.saturating_sub(at));
            self.maps.flips += u64::from(closed.is_some_and(|closed| closed < MAP_FLIP_US));
        } else {
            self.map_closed = Some(now);
        }
    }

    /// One look at the title, begun at `begun` and done at `done`. Whether the numbers are due in the log.
    pub(crate) fn looked(&mut self, begun: u64, done: u64) -> bool {
        self.looks += 1;
        let spent = done.saturating_sub(begun);
        self.spent_us += spent;
        // The first look also sets up what the reads use, which takes some milliseconds and would hide the rest.
        if self.looks > 1 {
            self.longest_look_us = self.longest_look_us.max(spent);
        }
        let due = done.saturating_sub(self.logged) >= LOG_EVERY_US;
        if due {
            self.logged = done;
        }
        due
    }

    /// The numbers since the start, in one line; `map_gap_us` is the longest [`map_gap`].
    pub(crate) fn log(&self, map_gap_us: u64) {
        let (reads, seats, maps) = (&self.reads, &self.seats, &self.maps);
        tracing::info!(
            looks = self.looks,
            reads = reads.made,
            spent_ms = self.spent_us / 1000,
            longest_look_us = self.longest_look_us,
            refused = %reads.refused,
            unexpected = %reads.unexpected,
            seat_lost = seats.lost,
            seat_kept = seats.kept,
            seat_ended = seats.ended,
            seat_back = seats.back,
            seat_longest_ms = seats.longest_us / 1000,
            seat_on_foot = %seats.on_foot,
            seat_unread = %seats.unread,
            unarmed = self.unarmed,
            map_opened = maps.opened,
            map_flips = maps.flips,
            map_gap_ms = map_gap_us / 1000,
            "controls: the title's state since the start"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAR: Option<bool> = Some(false);
    const PLANE: Option<bool> = Some(true);
    const IN_CAR: Option<Seat> = Some(Ok(CAR));
    const IN_PLANE: Option<Seat> = Some(Ok(PLANE));
    const ON_FOOT: Option<Seat> = Some(Err(Miss::OnFoot(Step::SeatEmpty)));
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

    /// The limits as numbers, so that a change of one shows here.
    #[test]
    fn what_cannot_be_read_keeps_the_seat_longer_only_if_a_vehicle_is_named() {
        use Step::*;
        for (steps, most) in [
            ([Player, Comps, InVehicle, InVehicleAlt], 400_000),
            ([Vehicle, Seats, Driver, Peds], 2_000_000),
        ] {
            for step in steps {
                let unread = Some(Err(Miss::Unread(step)));
                let mut hold = SeatHold::default();
                assert_eq!(hold.update(unread, 0), None, "no seat comes from it");
                hold.update(IN_CAR, 1_000);
                assert_eq!(hold.update(unread, 10_000), CAR, "{step:?}");
                assert_eq!(hold.update(unread, 10_000 + most - 1), CAR, "{step:?}");
                assert_eq!(hold.update(unread, 10_000 + most), None, "{step:?}");
                assert_eq!(hold.update(unread, 20_000 + most), None, "{step:?}");
            }
        }
        let mut hold = SeatHold::default();
        hold.update(IN_CAR, 0);
        assert_eq!(hold.update(ON_FOOT, 10), CAR);
        assert_eq!(hold.update(ON_FOOT, 400_009), CAR);
        assert_eq!(hold.update(ON_FOOT, 400_010), None);
    }

    /// At the wheel until `1_000_000`, with the key that gets out down from then on for 100 ms.
    fn asks_out() -> Watch {
        let mut watch = Watch::default();
        for (now, down) in [(0, false), (1_000_000, true), (1_100_000, true)] {
            watch.out_key(down, true, now);
            assert_eq!(watch.seat(IN_CAR, now), CAR);
        }
        watch.out_key(false, true, 1_108_000);
        watch
    }

    #[test]
    fn getting_out_with_the_key_ends_the_seat_at_the_first_miss() {
        // Whatever the miss is; and as long as the title says that he is at the wheel, he is.
        for miss in [ON_FOOT, UNREAD, Some(Err(Miss::Unread(Step::Player)))] {
            let mut watch = asks_out();
            assert_eq!(watch.seat(IN_CAR, 2_000_000), CAR);
            assert_eq!(watch.seat(miss, 2_008_000), None, "{miss:?}");
            // The title takes it back for a moment: the next miss is the last one again.
            assert_eq!(watch.seat(IN_CAR, 2_016_000), CAR);
            assert_eq!(watch.seat(miss, 2_024_000), None, "{miss:?}");
        }
        // Five seconds after the key came up he has stayed.
        assert_eq!(asks_out().seat(ON_FOOT, 6_099_999), None);
        assert_eq!(asks_out().seat(ON_FOOT, 6_100_000), CAR);
    }

    #[test]
    fn a_press_that_gets_in_is_none_that_gets_out() {
        // Pressed on foot, and still down when the seat is his.
        let mut watch = Watch::default();
        watch.out_key(true, true, 0);
        watch.seat(ON_FOOT, 0);
        watch.out_key(true, true, 1_000_000);
        watch.seat(IN_CAR, 1_000_000);
        watch.out_key(true, true, 1_008_000);
        assert_eq!(watch.seat(ON_FOOT, 1_008_000), CAR);
        // Out, and in again at once.
        let mut watch = asks_out();
        assert_eq!(watch.seat(ON_FOOT, 1_200_000), None);
        watch.out_key(true, true, 2_000_000);
        watch.out_key(false, true, 2_100_000);
        watch.seat(IN_CAR, 3_000_000);
        assert_eq!(watch.seat(ON_FOOT, 3_008_000), CAR);
        // In a menu the key is no wish to get out.
        let mut watch = Watch::default();
        watch.seat(IN_CAR, 0);
        watch.out_key(true, false, 1_000_000);
        watch.seat(None, 1_000_000);
        watch.out_key(true, true, 2_000_000);
        assert_eq!(watch.seat(ON_FOOT, 2_000_000), CAR);
    }

    #[test]
    fn a_pause_while_getting_out_does_not_bring_the_seat_back() {
        // In a menu, and on the map, which is play.
        for in_play in [false, true] {
            let mut watch = asks_out();
            for now in (2_000_000..60_000_000).step_by(1_000_000) {
                watch.out_key(false, in_play, now);
                assert_eq!(watch.seat(None, now), None);
            }
            watch.out_key(false, true, 60_000_000);
            assert_eq!(watch.seat(ON_FOOT, 60_000_000), None, "{in_play}");
        }
    }

    #[test]
    fn another_player_has_no_seat_of_the_last_one() {
        let mut watch = Watch::default();
        watch.plays(0x1000);
        watch.seat(IN_CAR, 0);
        watch.plays(0x1000);
        assert_eq!(watch.seat(ON_FOOT, 8_000), CAR);
        watch.plays(0x2000);
        assert_eq!(watch.seat(ON_FOOT, 16_000), None);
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

    #[test]
    fn the_map_stays_open_from_one_slow_frame_to_the_next() {
        assert!(!map_open(0, 1_000));
        assert!(map_open(1_000, 500_999));
        assert!(!map_open(1_000, 501_000));
        let mut watch = Watch::default();
        for frame in 0..10 {
            let drawn = 1_000_000 + frame * 330_000;
            for poll in (0..330_000).step_by(8_000) {
                let now = drawn + poll;
                let map = map_open(drawn, now);
                assert!(map, "{poll} us after the frame");
                watch.state(map, true, None, false, now);
            }
            assert_eq!(map_gap(drawn, drawn + 330_000), Some(330_000));
        }
        assert_eq!((watch.maps.opened, watch.maps.flips), (1, 0));
        let closed = 1_000_000 + 9 * 330_000 + MAP_LIVE_US;
        assert!(!map_open(closed - MAP_LIVE_US, closed));
        // A frame longer than the limit is a flip; a map opened anew some time later is not, and its time apart
        // from the last one is no frame.
        watch.state(false, true, None, false, closed);
        watch.state(true, true, None, false, closed + 300_000);
        assert_eq!((watch.maps.opened, watch.maps.flips), (2, 1));
        watch.state(false, true, None, false, closed + 900_000);
        watch.state(true, true, None, false, closed + 5_000_000);
        assert_eq!((watch.maps.opened, watch.maps.flips), (3, 1));
        assert_eq!(map_gap(1_000_000, 6_000_000), None);
        assert_eq!(map_gap(0, 1_000), None);
    }

    #[test]
    fn each_loss_of_the_seat_is_counted_with_what_it_began_with() {
        let mut watch = Watch::default();
        // On foot nothing is lost.
        watch.seat(ON_FOOT, 0);
        watch.seat(UNREAD, 10);
        assert_eq!(watch.seats, SeatCounts::default());
        // Held over 130 ms.
        watch.seat(IN_CAR, 1_000_000);
        watch.seat(UNREAD, 1_010_000);
        watch.seat(ON_FOOT, 1_100_000);
        watch.seat(IN_CAR, 1_140_000);
        // Given up, and read again three seconds after the first miss.
        watch.seat(ON_FOOT, 2_000_000);
        watch.seat(ON_FOOT, 2_500_000);
        watch.seat(ON_FOOT, 4_000_000);
        watch.seat(IN_CAR, 5_000_000);
        // Got out, and into the next car a minute later.
        watch.seat(ON_FOOT, 6_000_000);
        watch.seat(ON_FOOT, 7_000_000);
        watch.seat(IN_CAR, 66_000_000);
        // A pause in the middle of a miss ends the loss, whatever comes after.
        watch.seat(UNREAD, 67_000_000);
        watch.seat(None, 67_010_000);
        watch.seat(IN_CAR, 90_000_000);
        let counts = watch.seats;
        assert_eq!(
            (counts.lost, counts.kept, counts.ended, counts.back),
            (4, 1, 2, 1)
        );
        assert_eq!(counts.longest_us, 3_000_000);
        assert_eq!(counts.on_foot.to_string(), "seat_empty:2");
        assert_eq!(counts.unread.to_string(), "vehicle:2");
    }

    #[test]
    fn the_numbers_are_due_once_a_minute() {
        let mut watch = Watch::default();
        watch.looked(0, 90_000);
        let due: Vec<u64> = (2..=150)
            .map(|second| second * 1_000_000)
            .filter(|&now| watch.looked(now - 30, now))
            .collect();
        assert_eq!(due, [60_000_000, 120_000_000]);
        assert_eq!((watch.looks, watch.spent_us), (150, 90_000 + 149 * 30));
        watch.looked(151_000_000, 151_050_000);
        watch.looked(152_000_000, 152_000_010);
        assert_eq!(watch.longest_look_us, 50_000);
        assert_eq!(PerStep::default().to_string(), "none");
        assert_eq!(Miss::Unread(Step::Weapon).to_string(), "unread:weapon");
        assert_eq!(
            Miss::OnFoot(Step::OtherDriver).to_string(),
            "on_foot:other_driver"
        );
    }
}
