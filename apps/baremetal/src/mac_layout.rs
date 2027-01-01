//! The letters of the active keyboard layout, for the key caps of the prompts (#1243).
//!
//! A binding means the place of a key, and names the place by its letter on a US keyboard. Another keyboard may
//! have another letter printed there, and the cap on screen must show that one. So macOS is asked once, at the
//! start, what the 26 letter places type on the player's layout. Only the caps follow the answer, never a binding.
//! The number row is not asked for: a digit's cap shows the digit on every layout.

use std::ffi::c_void;

use baremetal_game::prompts;

/// The key codes of A to Z on a US keyboard (`HIToolbox/Events.h`, `kVK_ANSI_A` to `kVK_ANSI_Z`), the places that
/// the window reads as these letters.
pub(crate) const PLACES: [u16; 26] = [
    0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6,
];
/// What a US keyboard has there, and a cap shows where the layout gives no letter.
const US: [u8; 26] = *b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Tells the prompts which letter each key shows. Call it before their hook is placed, on the main thread.
pub(crate) fn use_letters() {
    if !wanted(layout_letters()) {
        tracing::info!("controls: letters stay those of a US keyboard (layout_letters = 0)");
        return;
    }
    let Some(letters) = active_layout_letters() else {
        tracing::warn!(
            "controls: macOS gave no keyboard layout, letters stay those of a US keyboard"
        );
        return;
    };
    if prompts::use_printed_letters(letters) {
        tracing::info!(
            "controls: letters follow the macOS layout, changed: {}",
            changed(&letters)
        );
    }
}

/// The option `layout_letters` of the controls file; `None` where there is no file or no such option.
fn layout_letters() -> Option<f32> {
    baremetal_hle::modules::gameinput::controls_option("layout_letters")
}

/// Whether the caps follow the layout: unless the option is 0, for a player whose setting in macOS is not the
/// layout printed on the keys.
fn wanted(option: Option<f32>) -> bool {
    option != Some(0.0)
}

/// The letter for the cap of each of [`PLACES`], where `typed` says what a place types alone (UTF-16).
fn letters(typed: impl Fn(u16) -> Vec<u16>) -> [u8; 26] {
    std::array::from_fn(|i| letter(&typed(PLACES[i])).unwrap_or(US[i]))
}

/// The capital of the one letter that a key types. A cap can show A to Z only, so there is none for a key that
/// types anything else, nothing, or more than one character.
fn letter(typed: &[u16]) -> Option<u8> {
    let &[one] = typed else { return None };
    let mut capital = char::from_u32(one.into())?.to_uppercase();
    match (capital.next(), capital.next()) {
        (Some(c @ 'A'..='Z'), None) => u8::try_from(c).ok(),
        _ => None,
    }
}

/// The places whose letter is not the US one, for the log: `Y>Z Z>Y`.
fn changed(letters: &[u8; 26]) -> String {
    let pairs: Vec<String> = US
        .iter()
        .zip(letters)
        .filter(|(us, printed)| us != printed)
        .map(|(&us, &printed)| format!("{}>{}", char::from(us), char::from(printed)))
        .collect();
    if pairs.is_empty() {
        "none".into()
    } else {
        pairs.join(" ")
    }
}

/// [`letters`] of the layout that is active now; `None` where macOS gives no layout, or may not be asked.
fn active_layout_letters() -> Option<[u8; 26]> {
    // SAFETY: no arguments. Input sources are asked for on the main thread only (`TextInputSources.h`).
    if unsafe { pthread_main_np() } == 0 {
        return None;
    }
    // SAFETY: on the main thread. The answer is ours to release, and null without a layout.
    let source = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
    if source.is_null() {
        return None;
    }
    // SAFETY: a live input source and a key of the same framework. The data, null without a table, is the source's.
    let data = unsafe { TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) };
    let table = if data.is_null() {
        std::ptr::null()
    } else {
        // SAFETY: the property's value is a `CFData`.
        unsafe { CFDataGetBytePtr(data) }
    };
    let letters = (!table.is_null()).then(|| {
        // SAFETY: no arguments.
        let keyboard = unsafe { LMGetKbdType() };
        // SAFETY: the table of a live source, which is released only below.
        letters(|place| unsafe { typed_alone(table, place, keyboard.into()) })
    });
    // SAFETY: the copy made above, released once.
    unsafe { CFRelease(source) };
    letters
}

/// What the key at `place` types without modifiers by the layout `table`; nothing if macOS refuses. An accent that
/// waits for a letter (a dead key) counts as typed alone.
///
/// # Safety
/// `table` is a whole `uchr` table, which macOS checks no further.
unsafe fn typed_alone(table: *const c_void, place: u16, keyboard: u32) -> Vec<u16> {
    /// `kUCKeyActionDisplay`: what a key cap shows.
    const DISPLAY: u16 = 3;
    /// `kUCKeyTranslateNoDeadKeysMask`.
    const NO_DEAD_KEYS: u32 = 1;
    let (mut dead, mut length, mut text) = (0u32, 0usize, [0u16; 4]);
    // SAFETY: the caller's table, and live places for the answers, `text` with its size.
    let refused = unsafe {
        UCKeyTranslate(
            table,
            place,
            DISPLAY,
            0,
            keyboard,
            NO_DEAD_KEYS,
            &mut dead,
            text.len(),
            &mut length,
            text.as_mut_ptr(),
        )
    };
    if refused != 0 {
        return Vec::new();
    }
    text.get(..length).unwrap_or_default().to_vec()
}

unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        table: *const c_void,
        place: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        room: usize,
        length: *mut usize,
        text: *mut u16,
    ) -> i32;
    fn CFDataGetBytePtr(data: *const c_void) -> *const c_void;
    fn CFRelease(object: *const c_void);
    fn pthread_main_np() -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key codes of the four rows of a keyboard, from left to right.
    const NUMBERS: [u16; 10] = [18, 19, 20, 21, 23, 22, 26, 28, 25, 29];
    const TOP: [u16; 10] = [12, 13, 14, 15, 17, 16, 32, 34, 31, 35];
    const HOME: [u16; 9] = [0, 1, 2, 3, 5, 4, 38, 40, 37];
    const BOTTOM: [u16; 7] = [6, 7, 8, 9, 11, 45, 46];

    const DIGITS: &str = "1234567890";
    /// A number row that types accented letters, and the digits only with Shift.
    const ACCENTS: &str = "+\u{13e}\u{161}\u{10d}\u{165}\u{17e}\u{fd}\u{e1}\u{ed}\u{e9}";

    /// The caps on a made-up keyboard whose rows type these characters. Every other key types nothing.
    fn caps(numbers: &str, top: &str, home: &str, bottom: &str) -> [u8; 26] {
        let keys: Vec<(u16, char)> = (NUMBERS.into_iter().zip(numbers.chars()))
            .chain(TOP.into_iter().zip(top.chars()))
            .chain(HOME.into_iter().zip(home.chars()))
            .chain(BOTTOM.into_iter().zip(bottom.chars()))
            .collect();
        letters(|place| {
            let key = keys.iter().find(|(code, _)| *code == place);
            key.map_or(Vec::new(), |(_, c)| c.encode_utf16(&mut [0; 2]).to_vec())
        })
    }

    /// The letter shown for the place that is `us` on a US keyboard.
    fn cap(caps: &[u8; 26], us: char) -> char {
        char::from(caps[usize::from(us as u8 - b'A')])
    }

    #[test]
    fn a_us_keyboard_changes_nothing() {
        let caps = caps(DIGITS, "qwertyuiop", "asdfghjkl", "zxcvbnm");
        assert_eq!(caps, US);
        assert_eq!(changed(&caps), "none");
    }

    /// Whatever the number row types.
    #[test]
    fn y_and_z_swapped_on_the_keys_are_swapped_on_the_caps() {
        for numbers in [DIGITS, ACCENTS] {
            let caps = caps(numbers, "qwertzuiop", "asdfghjkl", "yxcvbnm");
            assert_eq!((cap(&caps, 'Z'), cap(&caps, 'Y')), ('Y', 'Z'));
            assert_eq!(changed(&caps), "Y>Z Z>Y");
        }
    }

    /// The place of M types a comma there: no letter, so it stays M.
    #[test]
    fn an_azerty_keyboard_shows_its_own_letters() {
        let numbers = "&\u{e9}\"'(\u{a7}\u{e8}!\u{e7}\u{e0}";
        let caps = caps(numbers, "azertyuiop", "qsdfghjkl", "wxcvbn,");
        assert_eq!(
            caps.map(char::from).iter().collect::<String>(),
            "QBCDEFGHIJKLMNOPARSTUVZXYW"
        );
        assert_eq!(changed(&caps), "A>Q Q>A W>Z Z>W");
    }

    /// Also a number row of letters changes no cap: nobody asks what it types.
    #[test]
    fn digits_are_not_asked_for() {
        let caps = caps("zyxwvutsrq", "qwertyuiop", "asdfghjkl", "zxcvbnm");
        assert_eq!(caps, US);
        assert!(NUMBERS.iter().all(|digit| !PLACES.contains(digit)));
    }

    #[test]
    fn a_place_without_a_latin_letter_keeps_the_us_one() {
        // Letters of another script, and one of them that reads the same.
        let caps = caps(DIGITS, "\u{439}\u{446}\u{443}\u{43a}", "\u{444}", "\u{44f}");
        assert_eq!(caps, US);
        // No answer; two characters, in one key and in one sign; an accent alone; a letter with an accent, or whose
        // capital is two letters; half of a pair; a digit and a control character.
        for typed in [
            &[][..],
            &[0x69, 0x6a],
            &[0xfb01],
            &[0x5e],
            &[0xe9],
            &[0xdf],
            &[0xd83d],
            &[0x31],
            &[0x10],
        ] {
            assert_eq!(letter(typed), None, "{typed:x?}");
        }
        // Small, capital, and the small letter without a dot, whose capital is the plain one.
        for (typed, shown) in [(0x7a, b'Z'), (0x5a, b'Z'), (0x131, b'I')] {
            assert_eq!(letter(&[typed]), Some(shown));
        }
    }

    /// Off the main thread macOS is not asked, which stands for every missing answer: the prompts are told nothing.
    #[test]
    fn without_an_answer_the_caps_are_left_alone() {
        let asked = std::thread::spawn(|| {
            use_letters();
            active_layout_letters()
        });
        assert_eq!(asked.join().unwrap(), None);
        // Letters are taken once in a process, so nobody gave any before.
        assert!(prompts::use_printed_letters(US));
    }

    #[test]
    fn only_a_zero_in_the_controls_file_keeps_the_us_letters() {
        assert!(wanted(None) && wanted(Some(1.0)));
        assert!(!wanted(Some(0.0)));
    }

    /// From the line in the file to the word in the log, in a process of its own, as the switch and the log are the
    /// process's. A test's thread is not the main one, so with the option on macOS is asked for and gives nothing.
    #[test]
    fn the_controls_files_option_is_read() {
        use baremetal_core::switches::{CONTROLS_FILE, LOG};
        const CHILD: &str = "TEST_MAC_LAYOUT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            baremetal_core::logging::init("info");
            return use_letters();
        }
        let file = std::env::temp_dir().join(format!("baremetal-caps-{}.txt", std::process::id()));
        for (line, said) in [
            ("layout_letters = 0", "(layout_letters = 0)"),
            ("layout_letters = 1", "macOS gave no keyboard layout"),
            ("", "macOS gave no keyboard layout"),
        ] {
            std::fs::write(&file, format!("layout = pc\n{line}\n")).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture"])
                .arg("mac_layout::tests::the_controls_files_option_is_read")
                .env(CHILD, "1")
                .env(CONTROLS_FILE.name, &file)
                .env_remove("RUST_LOG")
                .env_remove(LOG.name)
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && log.contains(said), "{line}: {log}");
        }
        std::fs::remove_file(file).unwrap();
    }
}
