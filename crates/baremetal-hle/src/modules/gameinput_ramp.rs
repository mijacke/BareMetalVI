//! Steering by keys at the wheel: the stick that grows to full lock and back in place of a jump, so that a tap of a
//! key is a small correction (#1245). [`super::bound`] puts it after the layout and before the controller is added,
//! so a controller's own stick is never slowed.
//!
//! Origin: WinMac, `ramp_steer` in its `gameinput.rs`; changed here in January 2027 (see NOTICE.md): the way from one
//! lock to the other goes back to the middle first and then out at the slower rate, and no time passed is no move,
//! so the place depends on the time alone and not on how often it is asked for. And the ramp runs from the edge of the
//! dead zone and not from the middle, see [`EDGE`].

/// The time from the middle to full lock.
const LOCK_S: f32 = 0.11;
/// The time from full lock back to the middle.
const BACK_S: f32 = 0.06;
/// The most time one step counts: a key found down after a longer gap went down somewhere in it.
const LONGEST_S: f32 = 0.1;

/// Where the steering begins: the title's dead zone as the bindings have it (`past_dead_zone`; the title's own number
/// is not known, #1245). A press counts as seen at the first read that shows it, which can be a moment after it. At 15
/// frames a second a short tap is over by the next one, so the first has to steer.
const EDGE: f32 = 0.24;

/// The stick for a place `at` of the ramp: past the dead zone, or in the middle.
fn past_edge(at: f32) -> f32 {
    if at == 0.0 {
        0.0
    } else {
        // From full lock inwards, which is then exactly 1.
        at.signum() * (1.0 - (1.0 - EDGE) * (1.0 - at.abs()))
    }
}

/// The place of the ramp that [`past_edge`] makes `stick` of; the middle for a stick within the dead zone.
fn within_edge(stick: f32) -> f32 {
    stick.signum() * ((stick.abs() - EDGE) / (1.0 - EDGE)).max(0.0)
}

/// The place `dt_s` seconds after it stood at `cur`, with the keys asking for `target`.
fn ramp_steer(cur: f32, target: f32, dt_s: f32) -> f32 {
    if !dt_s.is_finite() || dt_s <= 0.0 {
        return cur;
    }
    // One straight way, `full_s` for its whole length of 1, and the time left at its end.
    let go = |from: f32, to: f32, full_s: f32, left: f32| {
        let needed = (to - from).abs() * full_s;
        if needed <= left {
            (to, left - needed)
        } else {
            (from + (to - from).signum() * left / full_s, 0.0)
        }
    };
    let back_to = if cur * target <= 0.0 {
        0.0
    } else if target.abs() < cur.abs() {
        target
    } else {
        cur
    };
    let (at, left) = go(cur, back_to, BACK_S, dt_s);
    go(at, target, LOCK_S, left).0.clamp(-1.0, 1.0)
}

/// The steering as the bindings last left it.
#[derive(Default)]
pub(super) struct Steer {
    /// The place on the ramp.
    at: f32,
    /// When that was, in microseconds.
    last: u64,
}

impl Steer {
    /// The left stick's x at `now` for the keys' `target`: ramped at the wheel, else `target` itself. That a tap shorter
    /// than a frame stays in `target` until a title read has seen it is the part of [`super::press`].
    pub(super) fn step(&mut self, target: f32, at_the_wheel: bool, now: u64) -> f32 {
        let dt_s = (now.saturating_sub(self.last) as f32 * 1e-6).min(LONGEST_S);
        self.last = now;
        if !at_the_wheel {
            self.at = within_edge(target);
            return target;
        }
        self.at = ramp_steer(self.at, within_edge(target), dt_s);
        past_edge(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The place on the ramp after `total_ms` in steps of `step_ms`, from `from`.
    fn after(from: f32, target: f32, step_ms: u64, total_ms: u64) -> f32 {
        let mut steer = Steer { at: from, last: 0 };
        for step in 1..=total_ms / step_ms {
            let before = past_edge(steer.at);
            let next = steer.step(target, true, step * step_ms * 1000);
            assert!((-1.0..=1.0).contains(&next), "{next}");
            assert!(
                (next - target).abs() <= (before - target).abs(),
                "only ever closer: {before} {next}"
            );
        }
        steer.at
    }

    #[test]
    fn steering_grows_to_full_lock_and_comes_back_faster() {
        // WinMac's own three cases.
        let first = ramp_steer(0.0, 1.0, 0.016);
        assert!(first > 0.1 && first < 0.3, "gradual: {first}");
        assert_eq!(ramp_steer(first, 1.0, 0.2), 1.0);
        let back = ramp_steer(1.0, 0.0, 0.03);
        assert!(back > 0.3 && back < 0.6, "faster back: {back}");
        // No time, no move; never past the target.
        assert_eq!(ramp_steer(0.4, 1.0, 0.0), 0.4);
        assert_eq!(ramp_steer(0.4, 1.0, f32::NAN), 0.4);
        assert_eq!(ramp_steer(1.0, 0.5, 1.0), 0.5);
    }

    #[test]
    fn the_steering_is_the_same_in_steps_of_8_ms_and_in_long_ones() {
        // Half the way to full lock, then the whole.
        assert!((after(0.0, 1.0, 8, 56) - 0.056 / 0.11).abs() < 1e-3);
        assert_eq!(after(0.0, 1.0, 8, 112), 1.0);
        // Steps of a slow frame's length: one is nearly the whole way, two are all of it, none goes past.
        let slow = after(0.0, 1.0, 170, 170);
        assert!(slow > 0.9 && slow < 1.0, "{slow}");
        assert_eq!(after(0.0, 1.0, 170, 340), 1.0);
        assert_eq!(after(-1.0, 0.0, 170, 170), 0.0);
        // From one lock to the other: back to the middle, then out, whatever the steps.
        for total in [32, 64, 96] {
            let fine = after(1.0, -1.0, 8, total);
            for step in [16, 32] {
                let coarse = after(1.0, -1.0, step, total);
                assert!((fine - coarse).abs() < 1e-3, "{total}: {fine} {coarse}");
            }
            let whole = after(1.0, -1.0, total, total);
            assert!((fine - whole).abs() < 1e-3, "{total}: {fine} {whole}");
        }
    }

    #[test]
    fn asking_more_often_does_not_steer_faster() {
        let mut steer = Steer::default();
        for step in 1..=5u64 {
            // A poll, and the title's read twice at the same moment.
            for _ in 0..3 {
                steer.step(1.0, true, step * 8000);
            }
        }
        assert!((steer.at - 0.040 / 0.11).abs() < 1e-3, "{}", steer.at);
    }

    #[test]
    fn the_steering_begins_past_the_dead_zone_and_ends_where_it_is_asked_to() {
        let mut steer = Steer::default();
        // A millisecond after the press the title is told to steer already, and a little.
        let first = steer.step(1.0, true, 1_000);
        assert!(first > EDGE && first < EDGE + 0.01, "{first}");
        assert_eq!(steer.step(0.0, true, 2_000), 0.0);
        // A stick held part of the way (a drag) ends there, and not further out.
        for held in [0.5, -0.5] {
            let mut at = 0.0;
            for step in 1..=20 {
                at = steer.step(held, true, 2_000 + step * 8_000);
            }
            assert!((at - held).abs() < 1e-6, "{at}");
            for step in 1..=20 {
                at = steer.step(0.0, true, 162_000 + step * 8_000);
            }
            assert_eq!(at, 0.0);
            steer = Steer::default();
        }
    }

    #[test]
    fn away_from_the_wheel_the_keys_are_the_stick() {
        let mut steer = Steer::default();
        assert_eq!(steer.step(1.0, false, 8_000), 1.0);
        assert_eq!(steer.step(0.0, false, 16_000), 0.0);
        // Taking the wheel with the key held: no ramp from the middle.
        assert_eq!(steer.step(-1.0, false, 24_000), -1.0);
        assert_eq!(steer.step(-1.0, true, 32_000), -1.0);
    }
}
