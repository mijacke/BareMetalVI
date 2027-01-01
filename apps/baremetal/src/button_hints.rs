//! `BAREMETAL_BUTTON_HINTS`: the title's button prompts show keys and mouse buttons, a PlayStation pad's symbols or
//! Nintendo labels in place of its console pictures, and change while it runs (#1243; image offsets, title 1.0.2.1).
//!
//! The prompts are icons of one UI movie. `baremetal_game::prompts` redraws that movie in every look and decides
//! which one each icon shows; this puts it where the title loads the movie and where it looks an icon's class up:
//!
//! - the UI runtime asks one title function, through a pointer, for the address of every movie it loads. A host
//!   function goes into that pointer, runs the title's own and then answers for the icon movie with the redrawn one;
//! - a movie looks up each icon's class by name as it shows it, through a function the script runtime calls by a
//!   pointer in a table. A host function goes there too: for an icon class it looks up the class of the look picked
//!   now, and anything else goes to the title's own function. So prompts already on screen follow the choice.
//!
//! With a controls file the keys have a look for each place the player can be in (on foot, in menus and on the map,
//! at the wheel, flying), and the look picked follows the bindings (`gameinput::key_context`).
//!
//! No code is changed, so it works with every lift. Off (`xbox`, the default) nothing is placed.
//!
//! Method and the two places of the supported build: the prompt port of WinMac by sahib453 and the WinMac
//! contributors (https://github.com/sahib453/WinMac), by way of the Silvex engine (see NOTICE.md).
//!
//! Origin of the method: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::*};

use anyhow::Result;
use baremetal_core::button_hints::{self, Hints, Look};
use baremetal_core::pad::{PadControl, fallback_key};
use baremetal_core::switches::BUTTON_HINTS;
use baremetal_game::prompts::{self, KeyboardLabels, Style, hook};
use baremetal_gpu::native::safe_read;
use baremetal_hle::modules::gameinput::{self, KeyContext, KeyLabels};
use baremetal_loader::resolution::{Patched, Place, matches};
use baremetal_rt::Binding;

/// The function that builds a movie's address from a request, and the pointer the UI runtime calls it through.
const MOVIE_ADDRESS: Place = Place {
    at: 0x1a3_0040,
    what: "the movie address function",
    len: 0x40,
    sum: 0x2503_7aaa_0084_9a6d,
};
const MOVIE_ADDRESS_POINTER: usize = 0x62f_3388;
/// The function that assigns C text to a UI runtime string.
const STRING_ASSIGN: Place = Place {
    at: 0xeb_ba60,
    what: "the UI string assignment",
    len: 0x40,
    sum: 0x8bca_d1e3_3eb0_918c,
};
/// The script runtime's lookup of a class by name in a domain.
const CLASS_LOOKUP: Place = Place {
    at: 0x58f_2b90,
    what: "the class lookup",
    len: 0x40,
    sum: 0x0c35_26c6_d902_1a98,
};
/// The script method that takes the name out of its argument and calls [`CLASS_LOOKUP`], whole, and its entry in the
/// table of the domain's methods. The lifted code calls the lookup itself directly, so this is where a call is seen.
const LOOKUP_METHOD: Place = Place {
    at: 0x58f_2af0,
    what: "the class lookup's script method",
    len: 0x9a,
    sum: 0xbee7_fa3b_8ff4_f691,
};
const LOOKUP_METHOD_POINTER: usize = 0x672_9be0;

/// What [`LOOKUP_METHOD`] reads to make the lookup's arguments (read from its code): a script value's object at +0x10;
/// a string object's text at +0 and length at +0x20; the method's third argument leads to the virtual machine and the
/// domain.
const VALUE_OBJECT_AT: usize = 0x10;
const STRING_LENGTH_AT: usize = 0x20;
const CALLER_BUSY_AT: usize = 0xb8;
const TRAITS_AT: usize = 0x10;
const TRAITS_FILE_AT: usize = 0x28;
const TRAITS_DOMAIN_AT: usize = 0x40;
const FILE_VM_AT: usize = 0x98;
/// The longest class name the hook looks at.
const LONGEST_NAME: usize = 256;

static BASE: AtomicUsize = AtomicUsize::new(0);

/// Places the two host functions in the main image of `size` bytes at `base`, if the switch asks. Prints what was
/// refused.
///
/// # Safety
/// The image is mapped and writable, and no thread runs its code yet.
pub unsafe fn install(base: usize, size: usize) -> Result<()> {
    let hints = match BUTTON_HINTS.var() {
        Ok(value) => Hints::named(&value).unwrap_or_else(|| {
            eprintln!(
                "baremetal: {}={value:?} is none of auto, keyboard, playstation, nintendo, xbox",
                BUTTON_HINTS.name
            );
            Hints::Xbox
        }),
        Err(_) => Hints::Xbox,
    };
    if hints == Hints::Xbox {
        return Ok(());
    }
    // SAFETY: the caller's mapped image.
    if let Some(place) = unsafe { unknown(base, size) } {
        eprintln!(
            "baremetal: {}: {} at title+{:#x} is not the one expected (another build?); the title's own pictures stay",
            BUTTON_HINTS.name, place.what, place.at
        );
        return Ok(());
    }
    BASE.store(base, Release);
    button_hints::choose(hints);
    crate::mac_layout::use_letters();
    // The controls file's keys where there is one, else the fixed table's, which are the same everywhere.
    let from_file = gameinput::bound_keys();
    let follows = from_file.is_some();
    prompts::use_bound_keys(
        from_file.map_or_else(|| fixed_labels(gameinput::mouse_look_on()), labels_of),
    );
    if let Some(spin) = gameinput::spin_key() {
        prompts::use_spin_key(spin);
    }
    let pick = move || {
        let keys = if follows {
            keys_of(gameinput::key_context())
        } else {
            Style::KeyCaps
        };
        let look = button_hints::look();
        if look == Look::Keys {
            note_keys(keys);
        }
        style_of(look, keys)
    };
    let styles = styles(follows);
    // SAFETY: the three functions below have the arguments the hook calls them with; nothing runs yet.
    unsafe {
        hook::install(
            titles_movie_address as *const () as usize,
            titles_string_assign as *const () as usize,
            Some(titles_class_lookup as *const () as usize),
            styles,
            Box::new(pick),
        )?;
    }
    let movie = baremetal_rt::import_thunk(
        "button hints: movie address",
        Binding::Typed(movie_address as *const c_void, "iii>v"),
    )?;
    let lookup = baremetal_rt::import_thunk(
        "button hints: class lookup",
        Binding::Typed(lookup_method as *const c_void, "iiiiii>v"),
    )?;
    // SAFETY: in the image, whose code and pointers are the known ones.
    unsafe {
        AtomicUsize::from_ptr((base + MOVIE_ADDRESS_POINTER) as *mut usize)
            .store(movie as usize, Release);
        AtomicUsize::from_ptr((base + LOOKUP_METHOD_POINTER) as *mut usize)
            .store(lookup as usize, Release);
    }
    println!("button hints   {hints:?}: the prompts' pictures follow the View menu");
    if follows {
        println!(
            "button hints   the keys shown follow what the player does: on foot, in menus, driving, flying"
        );
    }
    Ok(())
}

/// The looks the icon movie is drawn in. Each costs a copy of it, so a place the keys do not differ in has none.
fn styles(follows: bool) -> Vec<Style> {
    let mut styles = vec![Style::KeyCaps, Style::PlayStation, Style::Nintendo];
    if follows {
        styles.extend([Style::MenuKeys, Style::DriveKeys, Style::FlightKeys]);
    }
    styles
}

/// The look with the keys that hold in `context`.
fn keys_of(context: KeyContext) -> Style {
    match context {
        KeyContext::Foot => Style::KeyCaps,
        KeyContext::Menu => Style::MenuKeys,
        KeyContext::Drive => Style::DriveKeys,
        KeyContext::Flight => Style::FlightKeys,
    }
}

/// The pictures for a choice; `keys` when it is the keyboard's.
fn style_of(look: Look, keys: Style) -> Option<Style> {
    match look {
        Look::Keys => Some(keys),
        Look::PlayStation => Some(Style::PlayStation),
        Look::Nintendo => Some(Style::Nintendo),
        Look::Xbox => None,
    }
}

/// Logs the keys an icon has just asked for when they are others than the last time: that the prompts do follow.
fn note_keys(keys: Style) {
    static LAST: AtomicU8 = AtomicU8::new(u8::MAX);
    // Asked each frame for each icon on screen, so it is written only when it changes.
    if LAST.load(Relaxed) != keys as u8 && LAST.swap(keys as u8, Relaxed) != keys as u8 {
        tracing::info!(?keys, "prompts: the keys shown changed");
    }
}

/// The first place that is not the one expected, if any: the four functions and the two pointers to them.
///
/// # Safety
/// The image is mapped.
unsafe fn unknown(base: usize, size: usize) -> Option<Place> {
    let points_to = |pointer: usize, place: Place| {
        // SAFETY: inside the mapped image (checked first).
        pointer + 8 <= size && unsafe { *((base + pointer) as *const usize) } == base + place.at
    };
    // SAFETY: the caller's mapped image; `matches` checks the bounds.
    [MOVIE_ADDRESS, STRING_ASSIGN, CLASS_LOOKUP, LOOKUP_METHOD]
        .into_iter()
        .find(|&place| unsafe { matches(base, size, place) } != Patched::Done)
        .or_else(|| (!points_to(MOVIE_ADDRESS_POINTER, MOVIE_ADDRESS)).then_some(MOVIE_ADDRESS))
        .or_else(|| (!points_to(LOOKUP_METHOD_POINTER, LOOKUP_METHOD)).then_some(LOOKUP_METHOD))
}

fn title(place: Place) -> u64 {
    (BASE.load(Acquire) + place.at) as u64
}

/// The title's own movie address function, for the hook.
unsafe extern "system" fn titles_movie_address(
    this: *mut c_void,
    out: *mut c_void,
    location: *const c_void,
) {
    baremetal_rt::call_guest(
        title(MOVIE_ADDRESS),
        &[this as u64, out as u64, location as u64],
        0,
    );
}

/// The title's own string assignment, for the hook.
unsafe extern "system" fn titles_string_assign(string: *mut c_void, text: *const c_char) {
    baremetal_rt::call_guest(title(STRING_ASSIGN), &[string as u64, text as u64], 0);
}

/// The title's own class lookup, for the hook.
unsafe extern "system" fn titles_class_lookup(
    vm: usize,
    domain: usize,
    out: *mut u32,
    name: *const u8,
    len: u32,
) {
    baremetal_rt::call_guest(
        title(CLASS_LOOKUP),
        &[
            vm as u64,
            domain as u64,
            out as u64,
            name as u64,
            u64::from(len),
        ],
        0,
    );
}

/// In the pointer the UI runtime calls the movie address function through.
unsafe extern "C" fn movie_address(this: u64, out: u64, location: u64) {
    // SAFETY: the title's own arguments.
    unsafe { hook::on_movie_address(this as usize, out as usize, location as usize) }
}

/// In the table entry of [`LOOKUP_METHOD`], with its six arguments: the fourth is where the answer goes, the fifth how
/// many values the script passed and the sixth the first of them, which names the class.
unsafe extern "C" fn lookup_method(
    a: u64,
    caller: u64,
    this: u64,
    out: u64,
    count: u64,
    name: u64,
) {
    if count as u32 == 0 {
        // Were every call like this one, no prompt would change and nothing else would say why.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("button hints: a class lookup names no class"));
    }
    let answered = ours(caller as usize, this as usize, count, name as usize).is_some_and(
        |(name, (vm, domain))| {
            let name = name.as_bytes();
            // SAFETY: the title's own arguments, and a name of ours that lives for the call.
            unsafe {
                let text = name.as_ptr() as usize;
                hook::on_class_lookup(vm, domain, out as usize, text, name.len() as u32)
            }
        },
    );
    if !answered {
        let arguments = [a, caller, this, out, count, name];
        baremetal_rt::call_guest(title(LOOKUP_METHOD), &arguments, 0);
    }
}

/// What the hook is asked with the arguments of [`lookup_method`]: the name, and the machine and the domain it is
/// looked up in. `None` for all else, which the title's own method answers.
fn ours(
    caller: usize,
    this: usize,
    count: u64,
    value: usize,
) -> Option<(ClassName, (usize, usize))> {
    // The count is 32 bits wide; what the rest of its place holds says nothing.
    let name = class_name(count as u32, value)?;
    if !hook::answers(name.as_bytes()) {
        return None;
    }
    Some((name, domain_of(caller, this)?))
}

/// `N` bytes of the title's at `at` + `offset`; `None` where nothing can be read. What its objects lead to is not
/// trusted: a value that is no string has a number where a string has its address.
fn read<const N: usize>(at: usize, offset: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    let from = at.checked_add(offset).filter(|_| at != 0)?;
    safe_read(from as *const u8, &mut bytes).then_some(bytes)
}

fn word(at: usize, offset: usize) -> Option<usize> {
    read(at, offset).map(usize::from_le_bytes)
}

/// The word at `offset` of an object's `bytes`, already read.
fn word_of(bytes: &[u8], offset: usize) -> Option<usize> {
    bytes
        .get(offset..)?
        .first_chunk()
        .map(|word| usize::from_le_bytes(*word))
}

/// A class name, copied from the title's.
struct ClassName {
    bytes: [u8; LONGEST_NAME],
    len: usize,
}

impl ClassName {
    fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or_default()
    }
}

/// The name a script passed at `value`, the first of `count` values, read as [`LOOKUP_METHOD`] reads it. `None` with
/// no value, for one that is no string, and for a name longer than any the hook answers.
fn class_name(count: u32, value: usize) -> Option<ClassName> {
    if count == 0 {
        return None;
    }
    // The text's address and its length, in one read.
    let string: [u8; STRING_LENGTH_AT + 4] = read(word(value, VALUE_OBJECT_AT)?, 0)?;
    let len = u32::from_le_bytes(*string.last_chunk()?) as usize;
    let mut name = ClassName {
        bytes: [0; LONGEST_NAME],
        len,
    };
    let into = name.bytes.get_mut(..len).filter(|into| !into.is_empty())?;
    let text = word_of(&string, 0).filter(|&text| text != 0)?;
    safe_read(text as *const u8, into).then_some(name)
}

/// The virtual machine and the domain the lookup is made in, as [`LOOKUP_METHOD`] finds them on its usual path from
/// its second and third arguments. `None` on its other path (a caller that is being unloaded), which stays the
/// method's own.
fn domain_of(caller: usize, this: usize) -> Option<(usize, usize)> {
    if read::<1>(caller, CALLER_BUSY_AT)? != [0] {
        return None;
    }
    let traits: [u8; TRAITS_DOMAIN_AT + 8] = read(word(this, TRAITS_AT)?, 0)?;
    let vm = word(word_of(&traits, TRAITS_FILE_AT)?, FILE_VM_AT)?;
    Some((vm, word_of(&traits, TRAITS_DOMAIN_AT)?))
}

/// The controls file's labels, as the prompts take them.
fn labels_of(keys: KeyLabels) -> KeyboardLabels {
    KeyboardLabels {
        right_drag: keys.right_drag,
        play: keys.play,
        menu: keys.menu,
        drive: keys.drive,
        flight: keys.flight,
    }
}

/// The fixed table's labels. Its keys do the same everywhere.
fn fixed_labels(mouse_look: bool) -> KeyboardLabels {
    let (play, menu) = bound_keys(mouse_look);
    KeyboardLabels {
        right_drag: None,
        drive: play.clone(),
        flight: play.clone(),
        play,
        menu,
    }
}

/// The keys the prompts show for each control: the stand-in pad's (`gameinput.rs`), and with mouse look the mouse
/// buttons on the triggers and the mouse itself (no key) on the right stick. In play and in menus alike.
fn bound_keys(mouse_look: bool) -> (Vec<(PadControl, Vec<u8>)>, Vec<(PadControl, Vec<u8>)>) {
    use PadControl as C;
    const LEFT_BUTTON: u8 = 1;
    const RIGHT_BUTTON: u8 = 2;
    let keys: Vec<_> = PadControl::ALL
        .iter()
        .map(|&control| {
            let key = fallback_key(control);
            let keys = match control {
                C::LeftTrigger if mouse_look => vec![LEFT_BUTTON, key],
                C::RightTrigger if mouse_look => vec![RIGHT_BUTTON, key],
                C::RightStickUp | C::RightStickDown | C::RightStickLeft | C::RightStickRight
                    if mouse_look =>
                {
                    vec![]
                }
                _ => vec![key],
            };
            (control, keys)
        })
        .collect();
    (keys.clone(), keys)
}

/// For the View menu (`launcher_settings.m`): the choice now, as [`Hints`]' number, or -1 when the prompts are the
/// title's own for this run.
#[unsafe(no_mangle)]
extern "C" fn bm_button_hints_get() -> i32 {
    if BASE.load(Acquire) == 0 {
        -1
    } else {
        button_hints::chosen() as i32
    }
}

/// For the View menu: the player's new choice.
#[unsafe(no_mangle)]
extern "C" fn bm_button_hints_set(choice: i32) {
    if let Some(hints) = Hints::ALL.into_iter().find(|&hints| hints as i32 == choice) {
        button_hints::choose(hints);
        tracing::info!(?hints, "button hints: chosen in the menu");
    }
}

/// For the View menu: the controls file's path as UTF-8 into `out` of `len` bytes, and its length; 0 without one.
#[unsafe(no_mangle)]
extern "C" fn bm_controls_file(out: *mut u8, len: usize) -> usize {
    let Some(path) = baremetal_hle::modules::gameinput::controls_file() else {
        return 0;
    };
    let path = path.to_string_lossy();
    if out.is_null() || path.len() > len {
        return 0;
    }
    // SAFETY: `out` holds `len` bytes, the caller's, and the path is no longer.
    unsafe { std::ptr::copy_nonoverlapping(path.as_ptr(), out, path.len()) };
    path.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_image_is_not_known() {
        // Zeroed, so it takes no memory.
        let image = vec![0u8; LOOKUP_METHOD_POINTER + 8];
        // SAFETY: the vector, whole and in part.
        unsafe {
            assert!(unknown(image.as_ptr() as usize, image.len()).is_some());
            assert!(unknown(image.as_ptr() as usize, MOVIE_ADDRESS.at).is_some());
        }
    }

    #[test]
    fn with_mouse_look_the_triggers_are_mouse_buttons_and_the_right_stick_the_mouse() {
        let of = |keys: &[(PadControl, Vec<u8>)], control| {
            keys.iter().find(|(c, _)| *c == control).unwrap().1.clone()
        };
        let (mouse, _) = bound_keys(true);
        assert_eq!(of(&mouse, PadControl::RightTrigger), [2, b'C']);
        assert_eq!(of(&mouse, PadControl::LeftTrigger), [1, b'Z']);
        assert!(of(&mouse, PadControl::RightStickUp).is_empty());
        let (keys, menu) = bound_keys(false);
        assert_eq!(of(&keys, PadControl::RightTrigger), [b'C']);
        assert_eq!(of(&keys, PadControl::RightStickUp), [b'I']);
        assert_eq!(keys, menu);
    }

    /// What the lookup's script method is called with: a value that names `Class`, and the objects `this` leads to.
    struct Call {
        words: Box<[usize; 64]>,
        caller: [u8; 256],
    }

    const TEXT: &[u8] = b"Class";

    impl Call {
        fn new() -> Call {
            Call::naming(TEXT)
        }

        fn naming(text: &'static [u8]) -> Call {
            let mut words = Box::new([0usize; 64]);
            let at = words.as_ptr() as usize;
            // A value at word 0 whose object is the string at word 8; `this` at word 16 leads to the traits at
            // word 24.
            words[2] = at + 8 * 8;
            words[8] = text.as_ptr() as usize;
            words[12] = text.len();
            words[16 + 2] = at + 24 * 8;
            words[24 + 5] = at + 40 * 8;
            words[24 + 8] = 0xd0;
            words[40 + 0x98 / 8] = 0x77;
            Call {
                words,
                caller: [0; 256],
            }
        }

        fn at(&self, word: usize) -> usize {
            self.words.as_ptr() as usize + word * 8
        }

        fn name(&self, count: u32) -> Option<Vec<u8>> {
            class_name(count, self.at(0)).map(|name| name.as_bytes().to_vec())
        }

        fn domain(&self) -> Option<(usize, usize)> {
            domain_of(self.caller.as_ptr() as usize, self.at(16))
        }
    }

    #[test]
    fn the_lookups_arguments_are_read_as_the_method_reads_them() {
        let mut call = Call::new();
        assert_eq!(call.name(1).as_deref(), Some(TEXT));
        assert_eq!(call.domain(), Some((0x77, 0xd0)));
        assert!(
            class_name(1, call.at(32)).is_none(),
            "a value with no string"
        );
        call.caller[CALLER_BUSY_AT] = 1;
        assert_eq!(call.domain(), None);
    }

    #[test]
    fn a_lookup_without_arguments_has_no_name() {
        let call = Call::new();
        assert_eq!(call.name(0), None, "what is at the address is not a value");
        assert_eq!(call.name(2).as_deref(), Some(TEXT));
    }

    #[test]
    fn an_address_that_cannot_be_read_gives_no_name_and_no_domain() {
        // The first page, which is never mapped; a number where a string has its address; the last one there is.
        for wild in [0x10, 100.5f64.to_bits() as usize, usize::MAX] {
            for word in [2, 8] {
                let mut call = Call::new();
                call.words[word] = wild;
                assert_eq!(call.name(1), None, "{wild:#x} at word {word}");
            }
            for word in [18, 29] {
                let mut call = Call::new();
                call.words[word] = wild;
                assert_eq!(call.domain(), None, "{wild:#x} at word {word}");
            }
            let call = Call::new();
            assert!(class_name(1, wild).is_none());
            assert_eq!(domain_of(wild, call.at(16)), None);
        }
        // A length that no class name has.
        for len in [0, LONGEST_NAME + 1, usize::MAX] {
            let mut call = Call::new();
            call.words[12] = len;
            assert_eq!(call.name(1), None, "{len}");
        }
    }

    /// What the live icons ask, and the first lookup of an icon. Each that is not ours goes to the title's own
    /// method, where the icon finds the title's picture (`an_icon_shows_a_look_only_once_it_was_picked`).
    #[test]
    fn a_question_that_is_not_understood_is_left_to_the_title() {
        for question in [
            &b"wm_look.Current"[..],
            b"wm_look.GaugeR",
            b"platform_xbsx.input_icons.Main_Button_30",
        ] {
            let mut call = Call::naming(question);
            let (this, value) = (call.at(16), call.at(0));
            let asked = |call: &Call, count, value| {
                ours(call.caller.as_ptr() as usize, this, count, value)
                    .map(|(name, domain)| (name.as_bytes().to_vec(), domain))
            };
            let answer = Some((question.to_vec(), (0x77, 0xd0)));
            assert_eq!(asked(&call, 1, value), answer);
            // Only the lower half of the fifth argument counts.
            assert_eq!(asked(&call, 0xffff_ffff_0000_0001, value), answer);
            assert_eq!(asked(&call, 0xffff_ffff_0000_0000, value), None);
            assert_eq!(asked(&call, 0, value), None);
            // Were the fifth the value and the sixth the count.
            assert_eq!(asked(&call, value as u64, 1), None);
            call.caller[CALLER_BUSY_AT] = 1;
            assert_eq!(asked(&call, 1, value), None);
        }
        let call = Call::new();
        assert!(ours(call.caller.as_ptr() as usize, call.at(16), 1, call.at(0)).is_none());
    }

    #[test]
    fn only_keyboard_prompts_change_with_context() {
        let contexts = [
            (KeyContext::Foot, Style::KeyCaps),
            (KeyContext::Menu, Style::MenuKeys),
            (KeyContext::Drive, Style::DriveKeys),
            (KeyContext::Flight, Style::FlightKeys),
        ];
        for (context, keys) in contexts {
            assert_eq!(keys_of(context), keys);
            assert_eq!(style_of(Look::Keys, keys), Some(keys));
            assert_eq!(style_of(Look::PlayStation, keys), Some(Style::PlayStation));
            assert_eq!(style_of(Look::Nintendo, keys), Some(Style::Nintendo));
            assert_eq!(style_of(Look::Xbox, keys), None);
            // What can be picked is drawn.
            assert!(styles(true).contains(&keys));
        }
        assert!(styles(false).contains(&Style::KeyCaps));
        assert!(!styles(false).contains(&Style::MenuKeys));
    }
}
