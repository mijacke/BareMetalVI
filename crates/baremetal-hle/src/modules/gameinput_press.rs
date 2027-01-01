//! The memory of presses (#1245). The title reads its input once a frame, 14 to 18 times a second on a slow Mac, so a key
//! or mouse button can go down and up between two reads. Each change waits here, from the event in the window on, until
//! a read has shown it, and one read shows one change of a key: two quick taps are a press, a release, a press and a
//! release, in four reads. Each key waits by itself: two keys tapped one after the other between two reads are shown
//! together.
//!
//! The keys are kept as keys, before any layout, so a stick, a trigger and a key that acts once all get them. The title
//! reads the pad and the keyboard apart, so each has a memory of its own. Polls look at a memory; only a read changes
//! what it has shown.
//!
//! That a release the title has not seen comes before the next press is WinMac's rule for the triggers of its input latch
//! (WinMac commit 70b4d49d, December 2026; see NOTICE.md). Written anew here in January 2027, for keys and mouse
//! buttons; no code of it was copied.

use std::collections::BTreeSet;

use super::KeyState;
use super::slow::{LATCH_HOLD, LATCH_MAX};

/// The most presses of one key that wait, each with its release. On long frames a fast hand gets there, and the next
/// press is then part of the one before: a game that goes on shooting for seconds after the hand has stopped is worse
/// than one that drops the sixth click.
const MOST: u64 = 5;

/// One key, and what a reader has seen of it.
struct Key {
    state: KeyState,
    /// Whether it was down in the last reading.
    shown: bool,
    /// Its changes since then, to be shown in turn.
    waiting: u8,
    /// When `shown` last changed (µs).
    at: Option<u64>,
}

impl Key {
    /// Whether it is down now.
    fn down(&self) -> bool {
        self.shown ^ !self.waiting.is_multiple_of(2)
    }

    /// Whether a read now shows it down. Reads close together agree, so a title that reads twice in a frame sees a
    /// change in both.
    fn next(&self, now: u64) -> bool {
        self.shown ^ (self.waiting > 0 && !self.holds(now))
    }

    fn holds(&self, now: u64) -> bool {
        self.at
            .is_some_and(|at| now.saturating_sub(at) < LATCH_HOLD)
    }

    /// Presses not shown yet.
    fn unseen(&self) -> u64 {
        u64::from((self.waiting + u8::from(!self.shown)) / 2)
    }

    /// Drops the taps that wait, so that the next change shown is to what the key is now. Gives how many.
    fn settle(&mut self) -> u64 {
        let before = self.unseen();
        self.waiting %= 2;
        before - self.unseen()
    }
}

/// Presses and reads, for the log.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Counts {
    /// Presses made, and those of them that were over before the title read them.
    pub(super) seen: u64,
    pub(super) short: u64,
    /// Presses the title has read.
    pub(super) handed: u64,
    /// Presses dropped: as the window lost the keys or the mouse, and for any other reason (nobody read, too many
    /// waited, a controller took over from the mouse).
    pub(super) lost_focus: u64,
    pub(super) dropped: u64,
    /// Reads, the longest time between two (µs), and how often there was none for [`LATCH_MAX`].
    pub(super) reads: u64,
    pub(super) longest_gap: u64,
    pub(super) pauses: u64,
}

impl Counts {
    pub(super) const ZERO: Counts = Counts {
        seen: 0,
        short: 0,
        handed: 0,
        lost_focus: 0,
        dropped: 0,
        reads: 0,
        longest_gap: 0,
        pauses: 0,
    };

    pub(super) fn add(&mut self, other: Counts) {
        self.seen += other.seen;
        self.short += other.short;
        self.handed += other.handed;
        self.lost_focus += other.lost_focus;
        self.dropped += other.dropped;
        self.reads += other.reads;
        self.longest_gap = self.longest_gap.max(other.longest_gap);
        self.pauses += other.pauses;
    }

    pub(super) fn log(&self, when: &str) {
        tracing::info!(
            seen = self.seen,
            shorter_than_a_read = self.short,
            handed_out = self.handed,
            dropped_on_focus_loss = self.lost_focus,
            dropped_else = self.dropped,
            reads = self.reads,
            longest_gap_ms = self.longest_gap / 1000,
            pauses = self.pauses,
            "controls: presses {when}"
        );
    }
}

/// What one reader of the input has seen of the keys, and what it has still to see.
pub(super) struct Memory {
    keys: Vec<Key>,
    /// The last read (µs).
    read: Option<u64>,
    pub(super) counts: Counts,
}

impl Memory {
    pub(super) const fn new() -> Memory {
        Memory {
            keys: Vec::new(),
            read: None,
            counts: Counts::ZERO,
        }
    }

    /// `state`'s key is down, or up. Said again it changes nothing, so a key that repeats is one press.
    pub(super) fn set(&mut self, state: KeyState, down: bool) {
        let known = |key: &Key| key.state.virtual_key == state.virtual_key;
        if !self.keys.iter().any(known) {
            self.keys.push(Key {
                state,
                shown: false,
                waiting: 0,
                at: None,
            });
        }
        let Some(key) = self
            .keys
            .iter_mut()
            .find(|key| known(key) && key.down() != down)
        else {
            return;
        };
        if down {
            self.counts.seen += 1;
        } else if key.waiting > 0 {
            self.counts.short += 1;
        }
        key.waiting += 1;
        // Only a press gets here. It goes with the release before it, so the key ends as the hand has it.
        if key.unseen() > MOST {
            key.waiting -= 2;
            self.counts.dropped += 1;
        }
    }

    /// Drops the taps that wait.
    pub(super) fn settle(&mut self) {
        self.counts.dropped += self.keys.iter_mut().map(Key::settle).sum::<u64>();
    }

    /// The window lost the keys: those not held `elsewhere` are up, at once, and what waited is dropped.
    pub(super) fn forget(&mut self, elsewhere: impl Fn(u8) -> bool) {
        for key in &mut self.keys {
            if elsewhere(key.state.virtual_key) {
                continue;
            }
            key.waiting += u8::from(key.down());
            key.at = None;
            self.counts.lost_focus += key.settle();
        }
    }

    /// Whether nobody reads: the title has not begun to, or has not for [`LATCH_MAX`].
    pub(super) fn is_unread(&self, now: u64) -> bool {
        self.read
            .is_none_or(|at| now.saturating_sub(at) >= LATCH_MAX)
    }

    /// The keys a read at `now` would show. While nobody reads nothing waits, so that the title never finds a key stuck
    /// down, or the taps of a loading screen.
    pub(super) fn look(&mut self, now: u64) -> Vec<KeyState> {
        if self.is_unread(now) {
            self.settle();
        }
        self.keys
            .retain(|key| key.shown || key.waiting > 0 || key.holds(now));
        let shown = self.keys.iter().filter(|key| key.next(now));
        shown.map(|key| key.state).collect()
    }

    /// [`Self::look`]'s keys that are also down now.
    pub(super) fn held(&mut self, now: u64) -> Vec<KeyState> {
        let mut keys = self.look(now);
        keys.retain(|state| {
            self.keys
                .iter()
                .any(|key| key.state == *state && key.down())
        });
        keys
    }

    /// The title reads at `now`: the keys it is shown.
    pub(super) fn read(&mut self, now: u64) -> Vec<KeyState> {
        let shown = self.look(now);
        for key in &mut self.keys {
            if key.next(now) != key.shown {
                key.shown = !key.shown;
                key.waiting -= 1;
                key.at = Some(now);
                self.counts.handed += u64::from(key.shown);
            }
        }
        let gap = now.saturating_sub(self.read.unwrap_or(now));
        if gap >= LATCH_MAX {
            self.counts.pauses += 1;
        } else {
            self.counts.longest_gap = self.counts.longest_gap.max(gap);
        }
        self.counts.reads += 1;
        self.read = Some(now);
        shown
    }
}

/// The keys of the host, and what the title has seen of them by each of its two ways.
pub(super) struct Keys {
    /// Down in the host's window, by its events.
    live: BTreeSet<u8>,
    /// Down at the last poll, for a host that is asked and does not tell (a script's keys).
    polled: Vec<KeyState>,
    pub(super) pad: Memory,
    pub(super) keyboard: Memory,
}

impl Keys {
    pub(super) const fn new() -> Keys {
        Keys {
            live: BTreeSet::new(),
            polled: Vec::new(),
            pad: Memory::new(),
            keyboard: Memory::new(),
        }
    }

    fn set(&mut self, state: KeyState) {
        let vk = state.virtual_key;
        let down = self.live.contains(&vk) || self.polled.iter().any(|key| key.virtual_key == vk);
        self.pad.set(state, down);
        self.keyboard.set(state, down);
    }

    /// An event: a key went down or up in the host's window.
    pub(super) fn event(&mut self, state: KeyState, down: bool) {
        if down {
            self.live.insert(state.virtual_key);
        } else {
            self.live.remove(&state.virtual_key);
        }
        self.set(state);
    }

    /// A poll found `keys` down, beside the window's.
    pub(super) fn poll(&mut self, keys: Vec<KeyState>) {
        let before = std::mem::replace(&mut self.polled, keys.clone());
        for state in before.into_iter().chain(keys) {
            self.set(state);
        }
    }

    /// The window lost focus: none of its keys is down, and none waits.
    pub(super) fn release(&mut self) {
        self.live.clear();
        let polled = |vk: u8| self.polled.iter().any(|key| key.virtual_key == vk);
        self.pad.forget(polled);
        self.keyboard.forget(polled);
    }

    /// Whether the key is down in the window now, whatever waits.
    pub(super) fn is_down(&self, vk: u8) -> bool {
        self.live.contains(&vk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000;

    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            virtual_key,
            ..KeyState::default()
        }
    }

    fn codes(keys: Vec<KeyState>) -> Vec<u8> {
        keys.iter().map(|key| key.virtual_key).collect()
    }

    fn tap(memory: &mut Memory, vk: u8) {
        memory.set(key(vk), true);
        memory.set(key(vk), false);
    }

    /// Every press and every release is in a read of its own, in order, whatever the time between two reads, with
    /// polls in between and the key held or let go at any moment.
    #[test]
    fn each_press_and_release_is_read_once_at_any_frame_rate() {
        for frame in [16, 62, 170, 330] {
            for seed in 1..=8_u32 {
                let mut memory = Memory::new();
                let mut random = seed;
                let mut next = |below: u64| {
                    random ^= random << 13;
                    random ^= random >> 17;
                    random ^= random << 5;
                    u64::from(random) % below
                };
                memory.read(0);
                // 60 taps of 5 to 150 ms, as many as the title has the reads for, then time for what waits.
                let (mut down, mut change, mut presses) = (false, 20, 0);
                let (mut read, mut shown, mut changes) = (frame, false, 0);
                let mut ms = 0;
                while ms < change + 40 * frame {
                    ms += 1;
                    if ms == change && presses < 60 {
                        down = !down;
                        memory.set(key(b'E'), down);
                        presses += u32::from(!down);
                        change += if down {
                            5 + next(146)
                        } else {
                            20 + next(4 * frame)
                        };
                    }
                    if ms % 8 == 0 {
                        memory.look(ms * MS);
                    }
                    if ms == read {
                        let now = !memory.read(ms * MS).is_empty();
                        changes += u32::from(now != shown);
                        shown = now;
                        read += frame;
                    }
                }
                assert_eq!(
                    (presses, changes, shown),
                    (60, 120, false),
                    "{frame} ms, {seed}"
                );
                let counts = memory.counts;
                assert_eq!((counts.seen, counts.handed), (60, 60));
                assert_eq!((counts.dropped, counts.lost_focus), (0, 0));
                assert_eq!(counts.longest_gap, frame * MS);
            }
        }
    }

    #[test]
    fn reads_close_together_agree_and_a_poll_shows_what_the_next_read_will() {
        let mut memory = Memory::new();
        memory.read(0);
        tap(&mut memory, b'E');
        assert_eq!(codes(memory.look(8 * MS)), b"E");
        assert!(memory.held(8 * MS).is_empty(), "let go already");
        assert_eq!(codes(memory.read(20 * MS)), b"E");
        // The same frame.
        assert_eq!(codes(memory.look(22 * MS)), b"E");
        assert_eq!(codes(memory.read(22 * MS)), b"E");
        assert!(memory.look(36 * MS).is_empty());
        assert!(memory.read(82 * MS).is_empty());
        // Held, it is down in each read.
        memory.set(key(b'E'), true);
        for ms in [144, 206, 268] {
            assert_eq!(codes(memory.held(ms * MS)), b"E");
            assert_eq!(codes(memory.read(ms * MS)), b"E");
        }
        assert_eq!(memory.counts.handed, 2);
        assert_eq!(memory.counts.short, 1);
    }

    #[test]
    fn with_no_read_for_two_seconds_the_keys_are_as_they_are() {
        let mut memory = Memory::new();
        memory.read(0);
        memory.set(key(b'W'), true);
        assert_eq!(codes(memory.read(62 * MS)), b"W");
        memory.set(key(b'W'), false);
        tap(&mut memory, b'E');
        tap(&mut memory, b'E');
        memory.set(key(b'S'), true);
        assert_eq!(codes(memory.look(2_061 * MS)), b"ES", "not yet");
        assert_eq!(codes(memory.look(2_062 * MS)), b"S");
        // A tap while nobody reads does not wait for the title either.
        tap(&mut memory, b'E');
        assert_eq!(codes(memory.read(5_000 * MS)), b"S");
        // From that read on it remembers again.
        tap(&mut memory, b'E');
        assert_eq!(codes(memory.read(5_062 * MS)), b"SE");
        assert_eq!(codes(memory.read(5_124 * MS)), b"S");
        let counts = memory.counts;
        assert_eq!((counts.seen, counts.handed, counts.dropped), (6, 3, 3));
        assert_eq!((counts.pauses, counts.longest_gap), (1, 62 * MS));
    }

    #[test]
    fn before_the_first_read_the_keys_are_as_they_are() {
        let mut memory = Memory::new();
        tap(&mut memory, b'E');
        memory.set(key(b'W'), true);
        for ms in [0, 8, 16] {
            assert_eq!(codes(memory.look(ms * MS)), b"W");
        }
        tap(&mut memory, b'E');
        assert_eq!(codes(memory.read(24 * MS)), b"W");
        tap(&mut memory, b'E');
        assert_eq!(codes(memory.read(86 * MS)), b"WE");
    }

    #[test]
    fn losing_the_window_keeps_only_the_keys_held_elsewhere() {
        let mut keys = Keys::new();
        keys.pad.read(0);
        keys.poll(vec![key(0x0D)]);
        keys.event(key(b'W'), true);
        assert_eq!(codes(keys.pad.read(62 * MS)), [0x0D, b'W']);
        keys.event(key(b'E'), true);
        keys.event(key(b'E'), false);
        keys.event(key(b'W'), false);
        keys.event(key(b'W'), true);
        keys.release();
        // W is up at once, E never was down for the title; the script's key stays.
        assert_eq!(codes(keys.pad.read(63 * MS)), [0x0D]);
        assert_eq!(codes(keys.pad.read(125 * MS)), [0x0D]);
        assert_eq!(codes(keys.keyboard.read(125 * MS)), [0x0D]);
        assert_eq!(keys.pad.counts.lost_focus, 2);
        // Up in the window, a key the script holds is still down.
        keys.event(key(0x0D), true);
        keys.event(key(0x0D), false);
        assert_eq!(codes(keys.pad.read(187 * MS)), [0x0D]);
        keys.poll(Vec::new());
        assert!(keys.pad.read(249 * MS).is_empty());
    }

    /// What is dropped is a press with its release: whatever the hand did, the key ends as the hand has it, and after the
    /// reads of five presses it is over.
    #[test]
    fn however_many_changes_wait_the_key_ends_as_the_hand_has_it() {
        for shown in [false, true] {
            for changes in 0..40 {
                let mut memory = Memory::new();
                memory.set(key(b'E'), shown);
                memory.read(0);
                let mut down = shown;
                for _ in 0..changes {
                    down = !down;
                    memory.set(key(b'E'), down);
                }
                let reads: Vec<bool> = (1..=14)
                    .map(|frame| !memory.read(frame * 62 * MS).is_empty())
                    .collect();
                assert_eq!(reads[11..], [down; 3], "{shown}, {changes} changes");
                let presses = (changes + u64::from(!shown)) / 2;
                let counts = memory.counts;
                assert_eq!(counts.handed - u64::from(shown), presses.min(5));
                assert_eq!(counts.dropped, presses.saturating_sub(5));
            }
        }
    }

    #[test]
    fn a_key_that_clicks_by_itself_does_not_go_on_for_long() {
        let mut memory = Memory::new();
        memory.read(0);
        for _ in 0..500 {
            tap(&mut memory, b'E');
        }
        let presses = (1..=1000)
            .filter(|frame| !memory.read(frame * 62 * MS).is_empty())
            .count();
        assert_eq!(presses, 5);
        let counts = memory.counts;
        assert_eq!(
            counts.seen,
            counts.handed + counts.dropped,
            "none unaccounted for"
        );
    }
}
