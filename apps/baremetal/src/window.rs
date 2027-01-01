//! The window of the native macOS host: an `NSWindow` (1920x1080 content, "baremetal") whose view
//! is the `CAMetalLayer` the GPU presents into, driven by an AppKit event loop on the process
//! main thread while the title runs on its own threads. Closing the window ends the process.
//!
//! AppKit is reached through the Objective-C runtime (`objc2`'s `msg_send!`), with no binding
//! crate for it. The loop is `nextEventMatchingMask:` by hand rather than `[NSApp run]`, so the
//! title finishing is noticed without entering the application run loop.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// No binding crate links AppKit or GameController, so their classes would not be registered
// without this.
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSMenuDidEndTrackingNotification: &'static NSString;
}

#[link(name = "GameController", kind = "framework")]
unsafe extern "C" {}

/// `CGColorRef`'s target, opaque, encoded as Core Animation returns it.
#[cfg(test)]
#[repr(C)]
struct CGColor([u8; 0]);
// SAFETY: the encoding of a `CGColorRef` (`^{CGColor=}`).
#[cfg(test)]
unsafe impl objc2::encode::RefEncode for CGColor {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("CGColor", &[]));
}

#[repr(C)]
struct CGEvent([u8; 0]);
// SAFETY: the encoding of a `CGEventRef`.
unsafe impl objc2::encode::RefEncode for CGEvent {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("CGEvent", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
    fn CGEventGetDoubleValueField(event: *const CGEvent, field: u32) -> f64;
    fn CGEventSourceKeyState(source: i32, key: u16) -> bool;
}

use anyhow::{Context, Result};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObject, ProtocolObject};
use objc2::{ClassType, class, msg_send};
use objc2_foundation::{
    NSActivityOptions, NSNotificationCenter, NSObjectProtocol, NSPoint, NSProcessInfo, NSRect, NSSize, NSString,
};

/// Content size in points.
pub const WIDTH: usize = 1920;
pub const HEIGHT: usize = 1080;

/// A process activity for the lifetime of the windowed run. Idle system sleep is allowed.
struct WindowActivity {
    process: Retained<NSProcessInfo>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl WindowActivity {
    fn begin(enabled: bool) -> Option<Self> {
        enabled.then(|| autoreleasepool(|_| {
            let process = NSProcessInfo::processInfo();
            let token = process.beginActivityWithOptions_reason(
                NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
                    | NSActivityOptions::LatencyCritical,
                &NSString::from_str("baremetal windowed runtime"),
            );
            Self { process, token }
        }))
    }
}

impl Drop for WindowActivity {
    fn drop(&mut self) {
        // SAFETY: the activity token came from this NSProcessInfo instance.
        unsafe { self.process.endActivity(&self.token) };
    }
}

/// Shows a window over `layer` (a `CAMetalLayer`) and runs `title` on a thread of its own until
/// it returns, or the window is closed (then the process exits). Call on the main thread.
pub fn run<T: Send + 'static>(
    layer: *mut std::ffi::c_void,
    engagement_menu: Option<(usize, baremetal_game::EngagementMenu)>,
    title: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<Option<T>> {
    anyhow::ensure!(
        // SAFETY: a plain libc query.
        unsafe { pthread_main_np() } != 0,
        "the window needs the process main thread"
    );
    let frame_preference = SavedPreference::new(
        std::env::var_os("BAREMETAL_SETTINGS_WINDOW_FRAME_PATH").map(PathBuf::from),
        Instant::now(),
        enabled,
    );
    let hud_path = settings_hud_path(
        std::env::var_os("BAREMETAL_SETTINGS_HUD_PATH").map(PathBuf::from),
        std::env::var_os("BAREMETAL_SETTINGS_ICON_PATH").map(PathBuf::from),
    );
    let silent_preference = SavedPreference::new(
        hud_path.as_ref().map(|path| path.with_file_name("SilentMode")),
        Instant::now(),
        enabled,
    );
    let mute_switch = &baremetal_core::switches::MUTE;
    let mute_override = mute_switch.is_set().then(|| mute_switch.on());
    // SAFETY: AppKit calls on the main thread with objects of the right classes.
    let window = unsafe { open(layer, frame_preference.saved) }?;
    if mute_override.is_none() {
        baremetal_hle::posix::set_windowed_mute(silent_preference.saved);
    }
    let activity = WindowActivity::begin(baremetal_core::switches::NATIVE_NO_APPNAP.on());
    if engagement_menu.is_none() {
        baremetal_gpu::watch_first_window_drawable();
    }
    let done: Arc<Mutex<Option<Result<T>>>> = Arc::default();
    let slot = done.clone();
    std::thread::Builder::new()
        .name("title-launch".into())
        .spawn(move || {
            let result = title();
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
        })
        .context("starting the title")?;
    // SAFETY: as above.
    unsafe {
        event_loop(&window, engagement_menu, frame_preference, hud_path, silent_preference, mute_override, || {
            done.lock().is_ok_and(|d| d.is_some())
        })
    };
    log_totals();
    let finished = done.lock().unwrap_or_else(|e| e.into_inner()).take();
    match finished {
        Some(result) => result.map(Some),
        None => {
            // The window was closed.
            use std::io::Write;
            let _ = std::io::stdout().flush();
            crate::shutdown_gpu();
            drop(activity);
            std::process::exit(0);
        }
    }
}

#[test]
fn window_activity_is_opt_in_and_can_end_without_a_window() {
    assert!(WindowActivity::begin(false).is_none());
    let activity = WindowActivity::begin(true).expect("a process activity");
    drop(activity);
}

unsafe extern "C" {
    fn pthread_main_np() -> i32;
}

fn app_display_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        // SAFETY: the main bundle provides the display name from its Info.plist.
        let name: Option<Retained<NSString>> = unsafe {
            let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
            msg_send![bundle, objectForInfoDictionaryKey: &*NSString::from_str("CFBundleDisplayName")]
        };
        name.map_or_else(|| "baremetal".into(), |name| name.to_string())
    })
}

const GAME_WINDOW_FRAME: &str = "BareMetalVI Game Window";

fn set_frame_autosave(window: &AnyObject, remember: bool) {
    let name = NSString::from_str(if remember { GAME_WINDOW_FRAME } else { "" });
    // SAFETY: the caller owns the NSWindow on the main thread.
    unsafe {
        let registered: Bool = msg_send![window, setFrameAutosaveName: &*name];
        if remember && registered.as_bool() {
            let style: usize = msg_send![window, styleMask];
            // NSWindowStyleMaskFullScreen (1 << 14) uses separate geometry.
            if style & (1 << 14) == 0 {
                let _: () = msg_send![window, saveFrameUsingName: &*name];
            }
        }
    }
}

extern "C" fn shutdown_for_termination() {
    log_totals();
    crate::shutdown_gpu();
}

unsafe extern "C" fn release_mouse_on_deactivation(window: *const AnyObject) {
    // SAFETY: the AppKit delegate calls on the main thread with its live game window or null.
    if let Some(window) = unsafe { window.as_ref() } {
        unsafe { set_capture(window, false) };
    }
}

/// The application, its menu (Quit) and the window, shown.
unsafe fn open(layer: *mut std::ffi::c_void, remember_frame: bool) -> Result<Retained<AnyObject>> {
    // SAFETY: documented AppKit calls; every receiver is a class or an object just made.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        anyhow::ensure!(!app.is_null(), "no NSApplication");
        let _: () = msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: Bool::NO];
        let _: Bool = msg_send![app, setActivationPolicy: 0isize]; // regular: a Dock icon and menu
        let menubar: Retained<AnyObject> = msg_send![class!(NSMenu), new];
        let item: Retained<AnyObject> = msg_send![class!(NSMenuItem), new];
        let app_name = app_display_name();
        let _: () = msg_send![&*item, setTitle: &*NSString::from_str(app_name)];
        let _: () = msg_send![&*menubar, addItem: &*item];
        let menu: Retained<AnyObject> = msg_send![class!(NSMenu), new];
        let _: () = msg_send![&*menu, setTitle: &*NSString::from_str(app_name)];
        unsafe extern "C" {
            fn bm_settings_install_menus(
                menubar: *const AnyObject,
                app_menu: *const AnyObject,
                version: *const std::ffi::c_char,
                revision: *const std::ffi::c_char,
            );
        }
        bm_settings_install_menus(
            &*menubar,
            &*menu,
            concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
            concat!(env!("BAREMETAL_GIT_COMMIT"), "\0").as_ptr().cast(),
        );
        let quit: Retained<AnyObject> = msg_send![
            msg_send![class!(NSMenuItem), alloc],
            initWithTitle: &*NSString::from_str(&format!("Quit {app_name}")),
            action: objc2::sel!(terminate:),
            keyEquivalent: &*NSString::from_str("q")
        ];
        let _: () = msg_send![&*menu, addItem: &*quit];
        let _: () = msg_send![&*item, setSubmenu: &*menu];
        let _: () = msg_send![app, setMainMenu: &*menubar];

        let rect = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(WIDTH as f64, HEIGHT as f64),
        );
        // titled | closable | miniaturizable | resizable; buffered.
        let window: Retained<AnyObject> = msg_send![
            msg_send![class!(NSWindow), alloc],
            initWithContentRect: rect,
            styleMask: 15usize,
            backing: 2usize,
            defer: Bool::NO
        ];
        unsafe extern "C" {
            fn bm_game_install_termination_delegate(
                window: *const AnyObject,
                shutdown: extern "C" fn(),
                release_mouse: unsafe extern "C" fn(*const AnyObject),
            );
        }
        bm_game_install_termination_delegate(
            &*window,
            shutdown_for_termination,
            release_mouse_on_deactivation,
        );
        let title = live_title(None, &HostStats::UNAVAILABLE, None);
        let _: () = msg_send![&*window, setTitle: &*NSString::from_str(&title)];
        // NSWindowCollectionBehaviorFullScreenPrimary (1 << 7): enables Full Screen Spaces so
        // macOS Game Mode engages when the bundled host enters full screen (#29).
        let _: () = msg_send![&*window, setCollectionBehavior: 1usize << 7];
        // The view hosts our layer: set the layer first, then ask for layers.
        let view: *mut AnyObject = msg_send![&*window, contentView];
        let layer = layer.cast::<AnyObject>();
        let _: () = msg_send![layer, setFrame: rect];
        let _: () = msg_send![layer, setAutoresizingMask: 18u32]; // width and height sizable
        // Black bars, never a stretched picture, where the window has another shape.
        let _: () = msg_send![layer, setContentsGravity: &*NSString::from_str("resizeAspect")];
        let black: Retained<AnyObject> = msg_send![class!(NSColor), blackColor];
        let _: () = msg_send![&*window, setBackgroundColor: &*black];
        let _: () = msg_send![view, setLayer: layer];
        let _: () = msg_send![view, setWantsLayer: Bool::YES];
        let _: () = msg_send![&*window, center];
        if remember_frame {
            let name = NSString::from_str(GAME_WINDOW_FRAME);
            let _: Bool = msg_send![&*window, setFrameUsingName: &*name];
            set_frame_autosave(&window, true);
        }
        let _: () = msg_send![&*window, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
        let _: () = msg_send![app, finishLaunching];
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        let icon_path: Option<Retained<NSString>> = msg_send![
            bundle,
            pathForResource: &*NSString::from_str("AppIcon"),
            ofType: &*NSString::from_str("icns")
        ];
        if let Some(path) = icon_path {
            let icon: Option<Retained<AnyObject>> = msg_send![
                msg_send![class!(NSImage), alloc],
                initWithContentsOfFile: &*path
            ];
            if let Some(icon) = icon {
                let _: () = msg_send![app, setApplicationIconImage: &*icon];
            }
        }
        let _: () = msg_send![app, activateIgnoringOtherApps: Bool::YES];
        if std::env::var("BAREMETAL_SETTINGS_WINDOW_MODE").as_deref() == Ok("fullscreen") {
            let _: () = msg_send![&*window, toggleFullScreen: std::ptr::null::<AnyObject>()];
        }
        Ok(window)
    }
}

/// macOS Carbon virtual key code (`kVK_*`) to Windows virtual key (`VK_*`).
fn virtual_key(code: u16) -> Option<u8> {
    Some(match code {
        0 => b'A',
        1 => b'S',
        2 => b'D',
        3 => b'F',
        4 => b'H',
        5 => b'G',
        6 => b'Z',
        7 => b'X',
        8 => b'C',
        9 => b'V',
        11 => b'B',
        12 => b'Q',
        13 => b'W',
        14 => b'E',
        15 => b'R',
        16 => b'Y',
        17 => b'T',
        18 => b'1',
        19 => b'2',
        20 => b'3',
        21 => b'4',
        22 => b'6',
        23 => b'5',
        24 | 81 => 0xBB, // =, keypad =
        25 => b'9',
        26 => b'7',
        27 => 0xBD, // -
        28 => b'8',
        29 => b'0',
        30 => 0xDD, // ]
        31 => b'O',
        32 => b'U',
        33 => 0xDB, // [
        34 => b'I',
        35 => b'P',
        36 | 76 => 0x0D, // Return, keypad Enter
        37 => b'L',
        38 => b'J',
        39 => 0xDE, // '
        40 => b'K',
        41 => 0xBA, // ;
        42 => 0xDC, // \
        43 => 0xBC, // ,
        44 => 0xBF, // /
        45 => b'N',
        46 => b'M',
        47 => 0xBE, // .
        48 => 0x09, // Tab
        49 => 0x20, // Space
        51 => 0x08, // Delete (Backspace)
        53 => 0x1B, // Escape
        65 => 0x6E, // keypad .
        67 => 0x6A, // keypad *
        69 => 0x6B, // keypad +
        75 => 0x6F, // keypad /
        78 => 0x6D, // keypad -
        82 => 0x60, // keypad 0
        83 => 0x61,
        84 => 0x62,
        85 => 0x63,
        86 => 0x64,
        87 => 0x65,
        88 => 0x66,
        89 => 0x67,
        91 => 0x68,
        92 => 0x69, // keypad 9
        96 => 0x74, // F5
        97 => 0x75, // F6
        98 => 0x76, // F7
        99 => 0x72, // F3
        100 => 0x77, // F8
        101 => 0x78, // F9
        103 => 0x7A, // F11
        109 => 0x79, // F10
        111 => 0x7B, // F12
        114 => 0x2D, // Help, where a PC keyboard has Insert
        115 => 0x24, // Home
        116 => 0x21, // Page Up
        117 => 0x2E, // Forward Delete
        118 => 0x73, // F4
        119 => 0x23, // End
        120 => 0x71, // F2
        121 => 0x22, // Page Down
        122 => 0x70, // F1
        123 => 0x25, // Left Arrow
        124 => 0x27, // Right Arrow
        125 => 0x28, // Down Arrow
        126 => 0x26, // Up Arrow
        _ => return None,
    })
}

/// `NSEventModifierFlags` of a key event.
const SHIFT: usize = 1 << 17;
const CONTROL: usize = 1 << 18;
const OPTION: usize = 1 << 19;
const COMMAND: usize = 1 << 20;

/// The modifier keys: macOS Carbon key code (`kVK_*`), Windows virtual key, the key's own flag
/// (`NX_DEVICE...KEYMASK` in `IOLLEvent.h`), and the flag it shares with its twin on the other side.
const MODIFIERS: [(u16, u8, usize, usize); 6] = [
    (0x38, 0xA0, 0x2, SHIFT),      // Left Shift
    (0x3C, 0xA1, 0x4, SHIFT),      // Right Shift
    (0x3B, 0xA2, 0x1, CONTROL),    // Left Control
    (0x3E, 0xA3, 0x2000, CONTROL), // Right Control
    (0x3A, 0xA4, 0x20, OPTION),    // Left Option -> Left Alt
    (0x3D, 0xA5, 0x40, OPTION),    // Right Option -> Right Alt
];

/// Takes the modifier keys that are down from `flags`, of the flags-changed event of key `code`.
fn set_modifiers(code: u16, flags: usize) {
    use baremetal_hle::modules::gameinput as input;
    for (key, vk, own, shared) in MODIFIERS {
        let sides = MODIFIERS.iter().filter(|m| m.3 == shared).fold(0, |all, m| all | m.2);
        let down = if flags & shared == 0 {
            false
        } else if flags & sides != 0 {
            flags & own != 0
        } else if key == code {
            // An event that a program made may not say which side it means.
            true
        } else {
            continue;
        };
        if down != input::is_live_key_down(vk) {
            input::set_live_key(vk, down);
        }
    }
}

const CAPS_LOCK: u8 = 0x14;

/// How long a change of Caps Lock holds its key down. macOS sends one event when the lock goes on and one
/// when it goes off, not a press and a release (a guess from how other programs take it), so each is a tap.
const CAPS_LOCK_TAP: Duration = Duration::from_millis(120);

/// When the Caps Lock tap under way ends.
static CAPS_LOCK_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

fn tap_caps_lock(now: Instant) {
    baremetal_hle::modules::gameinput::set_live_key(CAPS_LOCK, true);
    *CAPS_LOCK_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) = Some(now + CAPS_LOCK_TAP);
}

/// Ends the Caps Lock tap when its time is over. Called at each turn of the window loop.
fn end_caps_lock_tap(now: Instant) {
    let mut until = CAPS_LOCK_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
    if until.is_some_and(|until| now >= until) {
        *until = None;
        baremetal_hle::modules::gameinput::set_live_key(CAPS_LOCK, false);
    }
}

/// How long key events waited until the window loop took them: what our own loop adds to a key's way.
#[derive(Clone, Copy, Debug, PartialEq)]
struct KeyWaits {
    events: u64,
    oldest_ms: f64,
    /// Events that waited longer than [`KeyWaits::LATE_MS`].
    late: u64,
}

impl KeyWaits {
    const NONE: Self = Self { events: 0, oldest_ms: 0.0, late: 0 };
    /// Two turns of a window loop with nothing else to do.
    const LATE_MS: f64 = 20.0;

    fn add(&mut self, waited_ms: f64) {
        self.events += 1;
        self.oldest_ms = self.oldest_ms.max(waited_ms);
        self.late += u64::from(waited_ms > Self::LATE_MS);
    }
}

/// The waits of this minute and of the whole run.
struct KeyWaitLog {
    minute: KeyWaits,
    run: KeyWaits,
    minute_ends: Option<Instant>,
}

static KEY_WAITS: Mutex<KeyWaitLog> =
    Mutex::new(KeyWaitLog { minute: KeyWaits::NONE, run: KeyWaits::NONE, minute_ends: None });

impl KeyWaitLog {
    fn add(&mut self, waited_ms: f64) {
        self.minute.add(waited_ms);
        self.run.add(waited_ms);
    }

    /// The counts of the minute that just ended, if a key event came in it.
    fn minute_over(&mut self, now: Instant) -> Option<KeyWaits> {
        let ends = *self.minute_ends.get_or_insert(now + Duration::from_secs(60));
        if now < ends {
            return None;
        }
        self.minute_ends = Some(now + Duration::from_secs(60));
        let minute = std::mem::replace(&mut self.minute, KeyWaits::NONE);
        (minute.events > 0).then_some(minute)
    }
}

/// Counts a key event that happened `at` seconds after the Mac started. A made-up event without a time has 0.
fn count_key_wait(at: f64) {
    if at > 0.0 {
        let waited = NSProcessInfo::processInfo().systemUptime() - at;
        KEY_WAITS.lock().unwrap_or_else(|e| e.into_inner()).add(waited.max(0.0) * 1000.0);
    }
}

/// One line a minute while keys are in use.
fn log_key_waits(now: Instant) {
    let minute = KEY_WAITS.lock().unwrap_or_else(|e| e.into_inner()).minute_over(now);
    if let Some(waits) = minute {
        tracing::info!(
            events = waits.events,
            oldest_ms = waits.oldest_ms.round(),
            late = waits.late,
            "keys: how long their events waited for the window, this minute"
        );
    }
}

/// The counters of the whole run, once, before the process ends: after the window loop, and when AppKit quits
/// the program from inside it (Cmd+Q). A counter of another module that wants a last line is called here; its lock must
/// be one that the title never holds for long, as the title still runs and the quit waits for it.
fn log_totals() {
    let run = KEY_WAITS.lock().unwrap_or_else(|e| e.into_inner()).run;
    tracing::info!(
        events = run.events,
        oldest_ms = run.oldest_ms.round(),
        late = run.late,
        "keys: how long their events waited for the window, whole run"
    );
    baremetal_hle::modules::gameinput::log_totals();
    crate::title_controls::log_totals();
    baremetal_hle::modules::gameinput::camera::log_totals();
    baremetal_game::prompts::census::log_totals();
}

/// How long after the Cmd+Q that let the mouse go the next ones do not quit either, in seconds: Q is tapped in
/// play, so a slip can be two presses.
const QUIT_WAIT: f64 = 1.0;

/// Until when Cmd+Q does not quit, in the time of the events: a loop that hangs does not shorten the wait.
static NO_QUIT_UNTIL: Mutex<f64> = Mutex::new(0.0);

/// Whether Cmd with this key is Quit. A menu's shortcut goes by the character, unlike the title's keys.
unsafe fn is_quit(event: *mut AnyObject) -> bool {
    // SAFETY: plain getters of a key event.
    let (typed, bare): (Option<Retained<NSString>>, Option<Retained<NSString>>) =
        unsafe { (msg_send![event, characters], msg_send![event, charactersIgnoringModifiers]) };
    [typed, bare].into_iter().flatten().any(|c| c.to_string().eq_ignore_ascii_case("q"))
}

/// Hands a key-down, key-up or modifier flags-changed event to `GameInput`, by the key's place and never by
/// the character it types. Returns `true` when it was a gameplay key-down/key-up (Command shortcuts
/// such as Cmd+Q and flags-changed events are left to AppKit), so the caller
/// does not forward it and AppKit does not beep.
///
/// What lets the mouse go: F6 and F12, Option+Esc, Cmd+Tab, the first Cmd+Q, and Esc unless a controls file is
/// on (`controls`), where it is the title's pause. F6 and F12 also take it again, if the pointer is
/// `over_picture`. `skip` gives up the shader preparation before the title.
unsafe fn key_event(
    event: *mut AnyObject,
    controls: bool,
    capture: impl Fn(bool),
    over_picture: impl Fn() -> bool,
    skip: impl Fn(),
) -> bool {
    use baremetal_hle::modules::gameinput as input;
    // SAFETY: `event` is a live NSEvent; `type` is valid for every event.
    let kind: usize = unsafe { msg_send![event, type] };
    if !matches!(kind, 10..=12) {
        return false;
    }
    // Only key events have a key code: NSEvent raises for any other kind.
    // SAFETY: a key-down, key-up or flags-changed NSEvent; these are its plain getters.
    let (code, flags, at): (u16, usize, f64) = unsafe {
        (msg_send![event, keyCode], msg_send![event, modifierFlags], msg_send![event, timestamp])
    };
    count_key_wait(at);
    if kind == 12 {
        // NSEventTypeFlagsChanged: modifier key pressed or released.
        set_modifiers(code, flags);
        if code == 57 {
            tap_caps_lock(Instant::now());
        }
        return false;
    }
    let down = kind == 10;
    // SAFETY: `isARepeat` is valid on key-down and key-up events.
    let first = down && !unsafe { msg_send![event, isARepeat] };
    if flags & COMMAND != 0 {
        if !down {
            // A shortcut is not the title's, but a key let go is up.
            if let Some(vk) = virtual_key(code) {
                input::set_live_key(vk, false);
            }
            return false;
        }
        if code == 48 {
            capture(false);
        }
        // SAFETY: a key-down event.
        if unsafe { is_quit(event) } {
            // Q is a key of the title and Cmd is next to Space. With the mouse held the first Cmd+Q only lets it
            // go, and a Q that repeats (held before Cmd came, or since) never quits.
            let held = CAPTURED.load(Ordering::Relaxed);
            let mut no_quit_until = NO_QUIT_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
            if held && first {
                capture(false);
                *no_quit_until = at + QUIT_WAIT;
                tracing::info!("window: Cmd+Q let the mouse go, one after {QUIT_WAIT} s quits");
            }
            return held || !first || at < *no_quit_until;
        }
        return false;
    }
    if code == 53 && first {
        let option = flags & OPTION != 0;
        if option || !controls {
            capture(false);
        }
        // With a controls file Option+Esc is there for the mouse alone.
        if !(option && controls) {
            skip();
        }
    }
    // F6 (kVK_F6) and F12 (kVK_F12) let the cursor go, or take it again. Held over another program's window it
    // would be hidden there, and that program would get the clicks.
    if matches!(code, 97 | 111) && first && (input::mouse_on() || input::mouse_look_on()) {
        if CAPTURED.load(Ordering::Relaxed) {
            capture(false);
        } else if over_picture() {
            capture(true);
        }
    }
    // A title that reads the mouse itself (`BAREMETAL_MOUSE`) does not get F12.
    if code == 111 && input::mouse_on() {
        return true;
    }
    // F9 (kVK_F9) opens a pass-trace window instead of reaching the title
    // (`BAREMETAL_TRACE_PASSES_KEY=1`, docs/native-host-2.md).
    if code == 101 && pass_key_on() {
        // A held key repeats its key-down: only the first opens a window.
        if first {
            baremetal_gpu::native::pass_key();
        }
        return true;
    }
    if let Some(vk) = virtual_key(code) {
        input::set_live_key(vk, down);
    }
    true
}

/// Lets go of each key that is not held any more. `is_held` takes the key's macOS key code.
fn release_keys_let_go(is_held: impl Fn(u16) -> bool) {
    use baremetal_hle::modules::gameinput as input;
    let keys = (0..128).filter_map(|code| Some((code, virtual_key(code)?)));
    let down: Vec<(u16, u8)> =
        keys.chain(MODIFIERS.map(|m| (m.0, m.1))).filter(|(_, vk)| input::is_live_key_down(*vk)).collect();
    // Two keys can be one to the title, as Return and the keypad's Enter.
    let held: Vec<u8> = down.iter().filter(|(code, _)| is_held(*code)).map(|(_, vk)| *vk).collect();
    for (_, vk) in down {
        if !held.contains(&vk) {
            input::set_live_key(vk, false);
        }
    }
}

/// Whether the key is down in this login session, whoever got its events.
fn key_is_held(code: u16) -> bool {
    const COMBINED_SESSION_STATE: i32 = 0;
    // SAFETY: a plain query by value.
    unsafe { CGEventSourceKeyState(COMBINED_SESSION_STATE, code) }
}

objc2::define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no state and no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "BareMetalMenuWatch"]
    struct MenuWatch;

    impl MenuWatch {
        // SAFETY: the signature that the notification centre calls.
        #[unsafe(method(menuClosed:))]
        fn menu_closed(&self, _notification: &AnyObject) {
            release_keys_let_go(key_is_held);
        }
    }
);

/// Watches for a menu that closes, as long as the result lives. An open menu runs a loop of AppKit's own, which
/// takes the key-ups, while the window stays the key window. When it ends, each key goes by what the keyboard
/// says: one let go in the menu comes up, and one still held stays down. Letting every key go instead, here or
/// when the menu opens, would lose those: only the key pressed last repeats.
fn watch_menus() -> Retained<MenuWatch> {
    // SAFETY: `new` of our own class; the centre drops the observer by itself when it is gone.
    unsafe {
        let watch: Retained<MenuWatch> = msg_send![MenuWatch::class(), new];
        let center = NSNotificationCenter::defaultCenter();
        let _: () = msg_send![
            &*center,
            addObserver: &*watch,
            selector: objc2::sel!(menuClosed:),
            name: NSMenuDidEndTrackingNotification,
            object: std::ptr::null::<AnyObject>()
        ];
        watch
    }
}

/// Whether the window holds the cursor: hidden, parted from the mouse, which then only
/// moves the title's view.
static CAPTURED: AtomicBool = AtomicBool::new(false);

/// Holds the cursor (`on`) or lets it go, with every mouse button.
unsafe fn set_capture(window: &AnyObject, on: bool) {
    if CAPTURED.load(Ordering::Relaxed) == on {
        return;
    }
    // SAFETY: AppKit calls on the main thread, with the live game window.
    unsafe {
        let status = CGAssociateMouseAndMouseCursorPosition(u32::from(!on));
        if status != 0 {
            tracing::warn!(status, capture = on, "could not change cursor association");
            if on {
                return;
            }
        }
        let _: () = msg_send![window, setAcceptsMouseMovedEvents: Bool::new(on)];
        if on {
            let _: () = msg_send![class!(NSCursor), hide];
        } else {
            let _: () = msg_send![class!(NSCursor), unhide];
        }
    }
    CAPTURED.store(on, Ordering::Relaxed);
    if !on {
        baremetal_hle::modules::gameinput::release_live_mouse();
    }
}

/// Hands a mouse event to `GameInput` while the window holds the cursor.
/// The click that takes the cursor is not passed on. Returns `true` when it took the event;
/// others (title bar, scroll bars, a free cursor) go to AppKit.
unsafe fn mouse_event(window: &AnyObject, event: *mut AnyObject) -> bool {
    use baremetal_hle::modules::gameinput as input;
    if !input::mouse_on() && !input::mouse_look_on() {
        return false;
    }
    // SAFETY: `event` is a live NSEvent; `type` is valid for every event.
    let kind: usize = unsafe { msg_send![event, type] };
    let held = CAPTURED.load(Ordering::Relaxed);
    match kind {
        // Left, right and other buttons down.
        1 | 3 | 25 => {
            if !held {
                // SAFETY: a mouse event, and the window has a content view.
                if kind != 1 || !unsafe { in_content(window, event) } {
                    return false;
                }
                // SAFETY: AppKit calls on the main thread.
                unsafe { set_capture(window, true) };
                return CAPTURED.load(Ordering::Relaxed);
            }
            // SAFETY: a mouse event.
            let button: i64 = unsafe { msg_send![event, buttonNumber] };
            input::set_live_mouse_button(button, true);
            true
        }
        // Buttons up.
        2 | 4 | 26 if held => {
            // SAFETY: a mouse event.
            let button: i64 = unsafe { msg_send![event, buttonNumber] };
            input::set_live_mouse_button(button, false);
            true
        }
        // Moved and dragged: the cursor is parted from the mouse, but the deltas still come.
        5 | 6 | 7 | 27 if held => {
            // SAFETY: a mouse event.
            let (dx, dy) = unsafe { mouse_motion(event) };
            input::add_live_mouse_motion(dx, dy);
            true
        }
        // Scroll wheel.
        22 if held => {
            // SAFETY: a scroll-wheel event.
            let (dx, dy, momentum): (f64, f64, usize) = unsafe {
                (msg_send![event, deltaX], msg_send![event, deltaY], msg_send![event, momentumPhase])
            };
            // SAFETY: the event is a scroll wheel event, which has this property.
            let precise: Bool = unsafe { msg_send![event, hasPreciseScrollingDeltas] };
            // A trackpad or a smooth mouse tells of a finger's way in many small events, a wheel of its notches.
            if precise.as_bool() {
                input::add_live_mouse_swipe(dx, dy, momentum != 0);
            } else {
                input::add_live_mouse_wheel(dx, dy, momentum != 0);
            }
            true
        }
        _ => false,
    }
}

/// Read unaccelerated relative motion when WindowServer supplies it.
unsafe fn mouse_motion(event: *mut AnyObject) -> (f64, f64) {
    const UNACCELERATED_X: u32 = 170;
    const UNACCELERATED_Y: u32 = 171;
    // SAFETY: a live NSEvent for mouse motion or drag; the CGEvent is borrowed.
    unsafe {
        let cg_event: *const CGEvent = msg_send![event, CGEvent];
        if !cg_event.is_null() {
            let dx = CGEventGetDoubleValueField(cg_event, UNACCELERATED_X);
            let dy = CGEventGetDoubleValueField(cg_event, UNACCELERATED_Y);
            if dx != 0.0 || dy != 0.0 {
                return (dx, dy);
            }
        }
        (msg_send![event, deltaX], msg_send![event, deltaY])
    }
}

/// Whether `event` lies in the window's content view and not its title bar.
unsafe fn in_content(window: &AnyObject, event: *mut AnyObject) -> bool {
    // SAFETY: `event` is a mouse event; the window has a content view.
    unsafe {
        let ours: *mut AnyObject = msg_send![event, window];
        if !std::ptr::eq(ours, window) {
            return false;
        }
        in_picture(window, msg_send![event, locationInWindow])
    }
}

/// Whether `at`, in the window's coordinates, lies in its content view.
unsafe fn in_picture(window: &AnyObject, at: NSPoint) -> bool {
    // SAFETY: the window has a content view.
    let size = unsafe {
        let view: *mut AnyObject = msg_send![window, contentView];
        let frame: NSRect = msg_send![view, frame];
        frame.size
    };
    at.x >= 0.0 && at.y >= 0.0 && at.x <= size.width && at.y <= size.height
}

/// Whether a click now would land in the window's content view, and not in a window above it or beside it.
unsafe fn pointer_over_picture(window: &AnyObject) -> bool {
    // SAFETY: AppKit queries on the main thread, with the live game window.
    unsafe {
        let at: NSPoint = msg_send![class!(NSEvent), mouseLocation];
        let hit: isize =
            msg_send![class!(NSWindow), windowNumberAtPoint: at, belowWindowWithWindowNumber: 0isize];
        let ours: isize = msg_send![window, windowNumber];
        hit == ours && in_picture(window, msg_send![window, convertPointFromScreen: at])
    }
}

/// `BAREMETAL_TRACE_PASSES_KEY=1`, read once.
fn pass_key_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| baremetal_core::switches::TRACE_PASSES_KEY.on())
}

/// The controller `poll_controller` read last (its address, 0 for none), so
/// that a change of controller is logged once.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// The `GCController` that drives the pad: the one used last
/// (`GCController.current`) when it has an extended gamepad, otherwise the
/// first connected one that has. Null when none is connected.
unsafe fn active_controller() -> *mut AnyObject {
    // SAFETY: documented GameController class methods and getters.
    unsafe {
        let current: *mut AnyObject = msg_send![class!(GCController), current];
        if !current.is_null() {
            let gp: *mut AnyObject = msg_send![current, extendedGamepad];
            if !gp.is_null() {
                return current;
            }
        }
        let controllers: *mut AnyObject = msg_send![class!(GCController), controllers];
        if controllers.is_null() {
            return std::ptr::null_mut();
        }
        let count: usize = msg_send![controllers, count];
        for i in 0..count {
            let ctrl: *mut AnyObject = msg_send![controllers, objectAtIndex: i];
            if ctrl.is_null() {
                continue;
            }
            let gp: *mut AnyObject = msg_send![ctrl, extendedGamepad];
            if !gp.is_null() {
                return ctrl;
            }
        }
        std::ptr::null_mut()
    }
}

/// Whether `gamepad` is a PlayStation profile (`GCDualShockGamepad` or
/// `GCDualSenseGamepad`), which add a touchpad to the extended gamepad.
unsafe fn has_touchpad(gamepad: *mut AnyObject) -> bool {
    // SAFETY: `respondsToSelector:` is valid on every NSObject.
    let responds: Bool =
        unsafe { msg_send![gamepad, respondsToSelector: objc2::sel!(touchpadButton)] };
    responds.as_bool()
}

/// Reads a `GCExtendedGamepad` (Xbox, DualShock 4, DualSense or MFi) into a
/// snapshot in the Xbox layout. On a DualShock 4, Cross/Circle/Square/Triangle
/// are A/B/X/Y, Options is Menu, and Share and the touchpad click are View.
unsafe fn snapshot_of(gp: *mut AnyObject) -> baremetal_hle::modules::gameinput::ControllerSnapshot {
    use baremetal_hle::modules::gameinput::ControllerSnapshot;
    // SAFETY: documented GameController getters on a live extended gamepad;
    // every element is checked for null before use.
    unsafe {
        let pressed = |btn: *mut AnyObject| -> bool {
            !btn.is_null() && {
                let b: Bool = msg_send![btn, isPressed];
                b.as_bool()
            }
        };
        let trigger = |btn: *mut AnyObject| -> f32 {
            if btn.is_null() { 0.0 } else { msg_send![btn, value] }
        };
        let axis = |dpad: *mut AnyObject| -> (f32, f32) {
            if dpad.is_null() {
                return (0.0, 0.0);
            }
            let x_axis: *mut AnyObject = msg_send![dpad, xAxis];
            let y_axis: *mut AnyObject = msg_send![dpad, yAxis];
            let x: f32 = if x_axis.is_null() { 0.0 } else { msg_send![x_axis, value] };
            let y: f32 = if y_axis.is_null() { 0.0 } else { msg_send![y_axis, value] };
            (x, y)
        };
        let dpad: *mut AnyObject = msg_send![gp, dpad];
        let (up, down, left, right) = if dpad.is_null() {
            (false, false, false, false)
        } else {
            (
                pressed(msg_send![dpad, up]),
                pressed(msg_send![dpad, down]),
                pressed(msg_send![dpad, left]),
                pressed(msg_send![dpad, right]),
            )
        };
        let (left_x, left_y) = axis(msg_send![gp, leftThumbstick]);
        let (right_x, right_y) = axis(msg_send![gp, rightThumbstick]);
        let touchpad = has_touchpad(gp) && pressed(msg_send![gp, touchpadButton]);
        ControllerSnapshot {
            a: pressed(msg_send![gp, buttonA]),
            b: pressed(msg_send![gp, buttonB]),
            x: pressed(msg_send![gp, buttonX]),
            y: pressed(msg_send![gp, buttonY]),
            up,
            down,
            left,
            right,
            left_shoulder: pressed(msg_send![gp, leftShoulder]),
            right_shoulder: pressed(msg_send![gp, rightShoulder]),
            left_stick: pressed(msg_send![gp, leftThumbstickButton]),
            right_stick: pressed(msg_send![gp, rightThumbstickButton]),
            menu: pressed(msg_send![gp, buttonMenu]),
            view: pressed(msg_send![gp, buttonOptions]),
            touchpad,
            left_trigger: trigger(msg_send![gp, leftTrigger]),
            right_trigger: trigger(msg_send![gp, rightTrigger]),
            left_x,
            left_y,
            right_x,
            right_y,
        }
    }
}

/// `s` (an `NSString`, or null) as text.
unsafe fn text(s: *mut AnyObject) -> String {
    if s.is_null() {
        return "unknown".into();
    }
    // SAFETY: the caller passes an NSString.
    unsafe { (*s.cast::<NSString>()).to_string() }
}

/// Logs, once per change, which controller now drives the pad, so a tester
/// can see in the run log that their controller was recognised.
unsafe fn note_controller(ctrl: *mut AnyObject) {
    let id = ctrl as usize;
    if ACTIVE.swap(id, Ordering::Relaxed) == id {
        return;
    }
    if ctrl.is_null() {
        tracing::info!("controller: none connected, the keyboard drives the pad");
        return;
    }
    // SAFETY: documented GCController getters on a live controller.
    unsafe {
        let gp: *mut AnyObject = msg_send![ctrl, extendedGamepad];
        let vendor = text(msg_send![ctrl, vendorName]);
        let category = text(msg_send![ctrl, productCategory]);
        let touchpad = !gp.is_null() && has_touchpad(gp);
        baremetal_core::button_hints::playstation_pad(touchpad);
        tracing::info!(vendor, category, touchpad, "controller: drives the pad");
    }
}

/// Polls the active `GCController` (see `active_controller`) and updates
/// `GameInput`. Releases controller state when no extended gamepad is
/// connected.
unsafe fn poll_controller() {
    // SAFETY: GameController queries on the main thread.
    unsafe {
        let ctrl = active_controller();
        note_controller(ctrl);
        if ctrl.is_null() {
            baremetal_hle::modules::gameinput::release_live_pad();
            return;
        }
        let gp: *mut AnyObject = msg_send![ctrl, extendedGamepad];
        baremetal_hle::modules::gameinput::set_live_pad(snapshot_of(gp));
    }
}

const FPS_REFRESH_SECONDS: f64 = 0.5;
const HOST_STATS_REFRESH: Duration = Duration::from_secs(1);

/// One sample of game presents for both the window title and the HUD.
struct FrameSample {
    /// Unavailable until the game has issued its first present.
    fps: Option<f64>,
    worst_ms: f64,
    /// Real and generated pictures presented a second, with `BAREMETAL_PRESENT_INTERPOLATION=on`.
    shown_fps: Option<f64>,
}

impl FrameSample {
    fn average_ms(&self) -> f64 {
        self.fps.filter(|&fps| fps > 0.0).map_or(f64::NAN, |fps| 1000.0 / fps)
    }

    fn reported_worst_ms(&self) -> f64 {
        if self.worst_ms > 0.0 { self.worst_ms } else { f64::NAN }
    }
}

#[derive(Default)]
struct FrameStats {
    since: Option<(std::time::Instant, u64, Option<u64>)>,
}

impl FrameStats {
    /// `read` gives the real frames presented so far, the worst frame time, and the generated
    /// pictures shown so far when interpolation is on.
    fn sample(&mut self, now: std::time::Instant, read: impl FnOnce() -> (u64, f64, Option<u64>)) -> Option<FrameSample> {
        if self.since.is_some_and(|(then, ..)| now.duration_since(then).as_secs_f64() < FPS_REFRESH_SECONDS) {
            // Reading the stats resets the worst frame time.
            return None;
        }
        let (frames, worst_ms, generated) = read();
        let (then, before, generated_before) = self.since.replace((now, frames, generated))?;
        let secs = now.duration_since(then).as_secs_f64();
        let fps = (frames > 0).then(|| (frames - before) as f64 / secs);
        let shown_fps = match (fps, generated, generated_before) {
            (Some(fps), Some(g), Some(b)) => Some(fps + g.saturating_sub(b) as f64 / secs),
            _ => None,
        };
        Some(FrameSample { fps, worst_ms, shown_fps })
    }
}

/// [`baremetal_gpu::native::frame_stats`] and the generated pictures shown.
fn frame_and_generated_stats() -> (u64, f64, Option<u64>) {
    let (frames, worst_ms) = baremetal_gpu::native::frame_stats();
    (frames, worst_ms, baremetal_gpu::native::generated_shown())
}

/// Keep this layout in sync with BMHostStats in stats_hud.m.
#[repr(C)]
struct HostStats {
    footprint_gb: f64,
    gpu_memory_gb: f64,
    cpu_percent: f64,
    gpu_percent: f64,
}

impl HostStats {
    const UNAVAILABLE: Self = Self {
        footprint_gb: f64::NAN,
        gpu_memory_gb: f64::NAN,
        cpu_percent: f64::NAN,
        gpu_percent: f64::NAN,
    };
}

fn live_title(frame: Option<&FrameSample>, host: &HostStats, prewarm: Option<&str>) -> String {
    title_text_for(
        app_display_name(),
        env!("BAREMETAL_GIT_COMMIT"),
        env!("BAREMETAL_GIT_BRANCH"),
        baremetal_hle::console::current(),
        frame,
        host,
        prewarm,
    )
}

fn title_text_for(
    name: &str,
    commit: &str,
    branch: &str,
    console: baremetal_hle::console::Console,
    frame: Option<&FrameSample>,
    host: &HostStats,
    prewarm: Option<&str>,
) -> String {
    use baremetal_hle::console::Console;
    let model = match console {
        Console::SeriesX => "Series X",
        Console::SeriesS => "Series S",
    };
    let fps = frame.and_then(|sample| sample.fps).unwrap_or(f64::NAN);
    let avg_ms = frame.map_or(f64::NAN, FrameSample::average_ms);
    let worst_ms = frame.map_or(f64::NAN, FrameSample::reported_worst_ms);
    let metric = |value: f64, precision: usize, suffix: &str| {
        if value.is_finite() {
            format!("{value:.precision$}{suffix}")
        } else {
            "—".to_owned()
        }
    };
    let shown = frame
        .and_then(|sample| sample.shown_fps)
        .map_or_else(String::new, |shown| format!(" ({} shown)", metric(shown, 1, "")));
    let activity = prewarm
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{} fps{shown}", metric(fps, 1, "")));
    let branch_suffix = if branch == "main" { String::new() } else { format!(" ({branch})") };
    let gpu_memory = if prewarm.is_some() {
        String::new()
    } else {
        format!(" (GPU {})", metric(host.gpu_memory_gb, 1, ""))
    };
    format!(
        "{name} | {commit}{branch_suffix} | {model} | {activity} | {} avg / {} worst | Mem {}{gpu_memory} | CPU {} / GPU {}",
        metric(avg_ms, 1, " ms"),
        metric(worst_ms, 1, " ms"),
        metric(host.footprint_gb, 1, " GB"),
        metric(host.cpu_percent, 0, "%"),
        metric(host.gpu_percent, 0, "%"),
    )
}

/// The prewarm before the title (`warm::PROGRESS`) drawn over the layer, before the title draws
/// anything: a line of text over a bar, as Core Animation sublayers of the `CAMetalLayer`.
struct Bar {
    track: Retained<AnyObject>,
    fill: Retained<AnyObject>,
    text: Retained<AnyObject>,
}

impl Bar {
    /// The bar's layers, added to `layer`.
    unsafe fn new(layer: &AnyObject) -> Bar {
        // SAFETY: Core Animation classes and setters, on the window thread.
        unsafe {
            let rounded_layer = || -> Retained<AnyObject> {
                let l: Retained<AnyObject> = msg_send![class!(CALayer), layer];
                let _: () = msg_send![&*l, setCornerRadius: 4.0f64];
                let _: () = msg_send![layer, addSublayer: &*l];
                l
            };
            let (track, fill) = (rounded_layer(), rounded_layer());
            let text: Retained<AnyObject> = msg_send![class!(CATextLayer), layer];
            let _: () = msg_send![&*text, setFontSize: 28.0f64];
            let _: () = msg_send![&*text, setAlignmentMode: &*NSString::from_str("center")];
            let _: () = msg_send![&*text, setContentsScale: 2.0f64];
            let _: () = msg_send![layer, addSublayer: &*text];
            Bar { track, fill, text }
        }
    }

    /// Shows `text` over a bar `fraction` full, in the middle of `layer`.
    unsafe fn show(&self, layer: &AnyObject, appearance: &AnyObject, text: &str, fraction: f64) {
        unsafe extern "C" {
            fn bm_prewarm_colors(
                appearance: *const AnyObject,
                track: *const AnyObject,
                fill: *const AnyObject,
                text: *const AnyObject,
            );
        }
        // SAFETY: as in `new`.
        unsafe {
            let bounds: NSRect = msg_send![layer, bounds];
            let (w, h) = (bounds.size.width, bounds.size.height);
            let rect = |x: f64, y: f64, width: f64, height: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
            let _: () = msg_send![class!(CATransaction), begin];
            let _: () = msg_send![class!(CATransaction), setDisableActions: Bool::YES];
            // CGColors are snapshots. Resolve them under the view's current appearance on update.
            bm_prewarm_colors(appearance, &*self.track, &*self.fill, &*self.text);
            let _: () = msg_send![&*self.track, setFrame: rect(w * 0.25, h * 0.45, w * 0.5, 8.0)];
            let _: () = msg_send![&*self.fill, setFrame: rect(w * 0.25, h * 0.45, w * 0.5 * fraction.clamp(0.0, 1.0), 8.0)];
            let _: () = msg_send![&*self.text, setFrame: rect(0.0, h * 0.45 + 24.0, w, 40.0)];
            let _: () = msg_send![&*self.text, setString: &*NSString::from_str(text)];
            let _: () = msg_send![class!(CATransaction), commit];
        }
    }

    unsafe fn remove(self) {
        for l in [&self.track, &self.fill, &self.text] {
            // SAFETY: a layer we added.
            let _: () = unsafe { msg_send![&**l, removeFromSuperlayer] };
        }
    }
}

const PREFERENCE_POLL: Duration = Duration::from_millis(100);

struct SavedPreference<T> {
    path: Option<PathBuf>,
    saved: T,
    next_poll: Instant,
    parse: fn(&str) -> T,
}

impl<T: Copy + PartialEq> SavedPreference<T> {
    fn new(path: Option<PathBuf>, now: Instant, parse: fn(&str) -> T) -> Self {
        let saved = Self::read(path.as_deref(), parse);
        Self { path, saved, next_poll: now + PREFERENCE_POLL, parse }
    }

    fn read(path: Option<&Path>, parse: fn(&str) -> T) -> T {
        let value = path.and_then(|path| std::fs::read_to_string(path).ok());
        parse(value.as_deref().unwrap_or("").trim())
    }

    fn change(&mut self, now: Instant, in_app: Option<T>) -> Option<T> {
        if let Some(value) = in_app {
            self.saved = value;
            return Some(value);
        }
        let path = self.path.as_deref()?;
        if now < self.next_poll {
            return None;
        }
        self.next_poll = now + PREFERENCE_POLL;
        let saved = Self::read(Some(path), self.parse);
        (std::mem::replace(&mut self.saved, saved) != saved).then_some(saved)
    }
}

fn enabled(value: &str) -> bool {
    value == "1"
}

// Match LauncherSettings.preferencePath so both sides use the same settings directory.
fn settings_hud_path(hud_path: Option<PathBuf>, icon_path: Option<PathBuf>) -> Option<PathBuf> {
    hud_path.filter(|path| !path.as_os_str().is_empty()).or_else(|| {
        icon_path
            .filter(|path| !path.as_os_str().is_empty())
            .map(|path| path.with_file_name("StatsHUD"))
    })
}

#[derive(Clone, Copy, PartialEq)]
#[repr(i32)]
// Keep the ordering in sync with the positions accepted by bm_stats_set_position.
enum HudCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl HudCorner {
    fn from_preference(value: &str) -> Self {
        match value {
            "top-right" => Self::TopRight,
            "bottom-left" => Self::BottomLeft,
            "bottom-right" => Self::BottomRight,
            _ => Self::TopLeft,
        }
    }
}

/// For the Settings window: whether what starts another program is refused.
#[unsafe(no_mangle)]
extern "C" fn bm_program_locked() -> std::ffi::c_int {
    baremetal_platform::lock::alone().into()
}

unsafe extern "C" {
    fn bm_settings_take_hud_change() -> std::ffi::c_int;
    fn bm_settings_take_hud_minimal_change() -> std::ffi::c_int;
    fn bm_settings_set_hud_state(visible: std::ffi::c_int);
    fn bm_settings_take_frame_time_change() -> std::ffi::c_int;
    fn bm_settings_set_frame_time_state(visible: std::ffi::c_int);
    fn bm_settings_take_silent_mode_change() -> std::ffi::c_int;
    fn bm_settings_set_silent_mode_state(enabled: std::ffi::c_int, can_change: std::ffi::c_int);
    fn bm_stats_attach(window: *const AnyObject) -> *mut AnyObject;
    fn bm_stats_sample_host(layer: *mut AnyObject, stats: *mut HostStats);
    fn bm_stats_update(view: *mut AnyObject, fps: f64, shown_fps: f64, host: *const HostStats);
    fn bm_stats_set_minimal(view: *mut AnyObject, minimal: std::ffi::c_int);
    fn bm_stats_set_position(view: *mut AnyObject, corner: std::ffi::c_int);
    fn bm_frame_time_attach(window: *const AnyObject) -> *mut AnyObject;
    fn bm_frame_time_update(view: *mut AnyObject, average_ms: f64, worst_ms: f64);
    fn bm_startup_loading_attach(window: *const AnyObject) -> *mut AnyObject;
    fn bm_startup_loading_set_hidden(view: *mut AnyObject, hidden: std::ffi::c_int);
}

fn hud_setting_change(value: std::ffi::c_int) -> Option<bool> {
    match value {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// The content view owns the panel. Keep it when hidden to preserve its display mode.
unsafe fn set_hud_visible(
    window: &AnyObject,
    hud: &mut Option<NonNull<AnyObject>>,
    visible: bool,
    minimal: bool,
    corner: HudCorner,
) {
    // SAFETY: the caller is on AppKit's main thread and owns the live window.
    unsafe {
        if visible && hud.is_none() {
            *hud = NonNull::new(bm_stats_attach(window));
        }
        if let Some(view) = hud {
            bm_stats_set_minimal(view.as_ptr(), i32::from(minimal));
            bm_stats_set_position(view.as_ptr(), corner as i32);
            let _: () = msg_send![view.as_ptr(), setHidden: Bool::new(!visible)];
        }
        bm_settings_set_hud_state(i32::from(visible));
    }
}

unsafe fn set_frame_time_visible(
    window: &AnyObject,
    overlay: &mut Option<NonNull<AnyObject>>,
    visible: bool,
) {
    // SAFETY: AppKit calls on the main thread with the live window and its retained overlay.
    unsafe {
        if visible && overlay.is_none() {
            *overlay = NonNull::new(bm_frame_time_attach(window));
        }
        if let Some(view) = overlay {
            let _: () = msg_send![view.as_ptr(), setHidden: Bool::new(!visible)];
        }
        bm_settings_set_frame_time_state(i32::from(visible));
    }
}

/// Runs the loop until `finished`, or the window is gone.
unsafe fn event_loop(
    window: &AnyObject,
    mut engagement_menu: Option<(usize, baremetal_game::EngagementMenu)>,
    mut frame_preference: SavedPreference<bool>,
    hud_path: Option<PathBuf>,
    mut silent_preference: SavedPreference<bool>,
    mute_override: Option<bool>,
    finished: impl Fn() -> bool,
) {
    let mode = NSString::from_str("kCFRunLoopDefaultMode"); // NSDefaultRunLoopMode
    let mut stats = FrameStats::default();
    // SAFETY: the window's content view hosts our layer (`open`).
    let (view, layer): (*mut AnyObject, *mut AnyObject) = unsafe {
        let view: *mut AnyObject = msg_send![window, contentView];
        (view, msg_send![view, layer])
    };
    let now = Instant::now();
    let mut host_stats = HostStats::UNAVAILABLE;
    let mut next_host_sample = now;
    let mut next_menu_check = now;
    let mut minimal_preference = SavedPreference::new(
        hud_path.as_ref().map(|path| path.with_file_name("StatsHUDMinimal")),
        now,
        enabled,
    );
    let mut corner_preference = SavedPreference::new(
        hud_path.as_ref().map(|path| path.with_file_name("StatsHUDCorner")),
        now,
        HudCorner::from_preference,
    );
    let mut frame_time_preference = SavedPreference::new(
        hud_path.as_ref().map(|path| path.with_file_name("FrameTimeHUD")),
        now,
        enabled,
    );
    let mut hud_preference = SavedPreference::new(hud_path, now, enabled);
    let mut hud_visible =
        baremetal_core::env_flag(baremetal_core::switches::STATS_HUD.name, hud_preference.saved);
    let mut hud_minimal = minimal_preference.saved;
    let mut hud_corner = corner_preference.saved;
    let mut hud = None;
    let mut frame_time_overlay = None;
    let mut frame_time_visible = frame_time_preference.saved;
    // SAFETY: the live window and its retained content view own the HUD throughout this loop.
    unsafe { set_hud_visible(window, &mut hud, hud_visible, hud_minimal, hud_corner) };
    // SAFETY: the window owns the overlay for the same lifetime as the stats HUD.
    unsafe { set_frame_time_visible(window, &mut frame_time_overlay, frame_time_visible) };
    let mut silent_mode = mute_override.unwrap_or(silent_preference.saved);
    let can_change_mute = mute_override.is_none();
    // SAFETY: the menu receives its initial checkmark on the AppKit thread.
    unsafe { bm_settings_set_silent_mode_state(i32::from(silent_mode), i32::from(can_change_mute)) };
    // SAFETY: AppKit owns the indicator as a subview of the game's window.
    let mut startup_loading = NonNull::new(unsafe { bm_startup_loading_attach(window) });
    let mut bar: Option<(Bar, std::time::Instant)> = None;
    let mut place = (false, std::ptr::null_mut());
    let controls = baremetal_hle::modules::gameinput::controls_file().is_some();
    let _menus = watch_menus();
    loop {
        let go_on = autoreleasepool(|_| {
            // SAFETY: AppKit calls on the main thread.
            unsafe {
                let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                let until: *mut AnyObject =
                    msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 0.01f64];
                let event: *mut AnyObject = msg_send![
                    app,
                    nextEventMatchingMask: u64::MAX,
                    untilDate: until,
                    inMode: &*mode,
                    dequeue: Bool::YES
                ];
                let keys = |event| {
                    let capture = |on| set_capture(window, on);
                    key_event(event, controls, capture, || pointer_over_picture(window), crate::warm::skip)
                };
                let game_is_key: Bool = msg_send![window, isKeyWindow];
                let app_is_active: Bool = msg_send![app, isActive];
                if !event.is_null()
                    && (!game_is_key.as_bool() || !app_is_active.as_bool()
                        || !(keys(event) || mouse_event(window, event)))
                {
                    let _: () = msg_send![app, sendEvent: event];
                }
                let now = Instant::now();
                end_caps_lock_tap(now);
                log_key_waits(now);
                if let Some(remember) = frame_preference.change(now, None) {
                    set_frame_autosave(window, remember);
                }
                let local_change = hud_setting_change(bm_settings_take_hud_change());
                let minimal_change = hud_setting_change(bm_settings_take_hud_minimal_change());
                let visible = hud_preference.change(now, local_change).unwrap_or(hud_visible);
                let minimal = minimal_preference.change(now, minimal_change).unwrap_or(hud_minimal);
                let corner = corner_preference.change(now, None).unwrap_or(hud_corner);
                if visible != hud_visible || minimal != hud_minimal || corner != hud_corner {
                    hud_visible = visible;
                    hud_minimal = minimal;
                    hud_corner = corner;
                    set_hud_visible(window, &mut hud, visible, minimal, corner);
                }
                let frame_time_change = hud_setting_change(bm_settings_take_frame_time_change());
                if let Some(visible) = frame_time_preference.change(now, frame_time_change)
                    && visible != frame_time_visible
                {
                    frame_time_visible = visible;
                    set_frame_time_visible(window, &mut frame_time_overlay, visible);
                }
                let silent_change = hud_setting_change(bm_settings_take_silent_mode_change());
                if can_change_mute
                    && let Some(enabled) = silent_preference.change(now, silent_change)
                    && enabled != silent_mode
                {
                    silent_mode = enabled;
                    baremetal_hle::posix::set_windowed_mute(enabled);
                    bm_settings_set_silent_mode_state(i32::from(enabled), 1);
                }
                let prewarm = crate::warm::PROGRESS.shown();
                if let Some(sample) = stats.sample(now, frame_and_generated_stats) {
                    let host_update = if now >= next_host_sample {
                        bm_stats_sample_host(layer, &mut host_stats);
                        next_host_sample = now + HOST_STATS_REFRESH;
                        &raw const host_stats
                    } else {
                        std::ptr::null()
                    };
                    if let (true, Some(view)) = (hud_visible, hud) {
                        let shown_fps = sample.shown_fps.unwrap_or(f64::NAN);
                        bm_stats_update(view.as_ptr(), sample.fps.unwrap_or(-1.0), shown_fps, host_update);
                    }
                    if let (true, Some(view)) = (frame_time_visible, frame_time_overlay) {
                        bm_frame_time_update(view.as_ptr(), sample.average_ms(), sample.reported_worst_ms());
                    }
                    let title = live_title(Some(&sample), &host_stats, prewarm.as_ref().map(|(text, _)| text.as_str()));
                    let _: () = msg_send![window, setTitle: &*NSString::from_str(&title)];
                }
                let key: Bool = msg_send![window, isKeyWindow];
                let active: Bool = msg_send![app, isActive];
                if !key.as_bool() || !active.as_bool() {
                    // A key-up or release sent to another window never reaches us.
                    baremetal_hle::modules::gameinput::release_live_keys();
                    baremetal_hle::modules::gameinput::release_live_pad();
                    set_capture(window, false);
                } else {
                    poll_controller();
                }
                let _: () = msg_send![app, updateWindows];
                let shown: Bool = msg_send![window, isVisible];
                let minimized: Bool = msg_send![window, isMiniaturized];
                // NSWindowOcclusionStateVisible (1 << 1): some of the window can be seen.
                let occlusion: usize = msg_send![window, occlusionState];
                baremetal_gpu::set_window_hidden(minimized.as_bool() || occlusion & 2 == 0);
                let style: usize = msg_send![window, styleMask];
                let screen: *mut AnyObject = msg_send![window, screen];
                // NSWindowStyleMaskFullScreen (1 << 14).
                let now_at = (style & (1 << 14) != 0, screen);
                if now_at != place && !screen.is_null() {
                    place = now_at;
                    let refresh: f64 = msg_send![screen, minimumRefreshInterval];
                    let step: f64 = msg_send![screen, displayUpdateGranularity];
                    baremetal_gpu::set_window_screen(place.0, refresh, step);
                }
                if let Some(indicator) = startup_loading {
                    if now >= next_menu_check
                        && prewarm.is_none()
                        && let Some((base, menu)) = engagement_menu
                    {
                        next_menu_check = now + Duration::from_millis(100);
                        if menu.is_engaged(base, |address| {
                            let mut bytes = [0; size_of::<usize>()];
                            baremetal_gpu::native::safe_read(address as *const u8, &mut bytes)
                                .then(|| usize::from_le_bytes(bytes))
                        }) {
                            engagement_menu = None;
                            baremetal_gpu::watch_first_window_drawable();
                            tracing::debug!("startup: engagement menu is interactive");
                        }
                    }
                    let presented = engagement_menu.is_none()
                        && baremetal_gpu::first_window_drawable_presented();
                    let preparing_shaders = prewarm.is_some() && !layer.is_null();
                    bm_startup_loading_set_hidden(indicator.as_ptr(), i32::from(presented || preparing_shaders));
                    if presented {
                        let _: () = msg_send![indicator.as_ptr(), removeFromSuperview];
                        startup_loading = None;
                        tracing::debug!("startup: first Metal drawable displayed, hiding loading indicator");
                    }
                }
                match (prewarm, layer.as_ref()) {
                    // Ten times a second: the counts change thousands of times.
                    (Some((text, fraction)), Some(layer)) => {
                        if bar.as_ref().is_none_or(|b| b.1.elapsed().as_millis() >= 100) {
                            let b = bar.take().map_or_else(|| Bar::new(layer), |b| b.0);
                            let appearance: Retained<AnyObject> = msg_send![view, effectiveAppearance];
                            b.show(layer, &appearance, &text, fraction);
                            bar = Some((b, std::time::Instant::now()));
                        }
                    }
                    _ => {
                        if let Some((b, _)) = bar.take() {
                            b.remove();
                        }
                    }
                }
                (shown.as_bool() || minimized.as_bool()) && !finished()
            }
        });
        if !go_on {
            // SAFETY: AppKit calls on the main thread.
            unsafe { set_capture(window, false) };
            baremetal_hle::modules::gameinput::release_live_keys();
            baremetal_hle::modules::gameinput::release_live_pad();
            // SAFETY: as above.
            let shown: Bool = unsafe { msg_send![window, isVisible] };
            if shown.as_bool() {
                // The title ended with the window still up: close it.
                // SAFETY: as above.
                unsafe {
                    let _: () = msg_send![window, close];
                }
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    /// The bar's layers go on a layer, take a text and a fraction, and come off again.
    #[test]
    fn the_prewarm_bar_draws_over_a_layer_and_comes_off() {
        use objc2::rc::Retained;
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGColorGetComponents(color: *const super::CGColor) -> *const f64;
        }
        // SAFETY: Core Animation calls on a layer of our own.
        unsafe {
            let layer: Retained<AnyObject> = msg_send![class!(CALayer), layer];
            let rect = objc2_foundation::NSRect::new(objc2_foundation::NSPoint::new(0.0, 0.0), objc2_foundation::NSSize::new(1920.0, 1080.0));
            let _: () = msg_send![&*layer, setFrame: rect];
            let bar = super::Bar::new(&layer);
            let appearance = |name| -> Retained<AnyObject> {
                msg_send![class!(NSAppearance), appearanceNamed: &*NSString::from_str(name)]
            };
            let foreground = || {
                let color: *const super::CGColor = msg_send![&*bar.text, foregroundColor];
                assert!(!color.is_null());
                *CGColorGetComponents(color)
            };
            let aqua = appearance("NSAppearanceNameAqua");
            let dark = appearance("NSAppearanceNameDarkAqua");
            bar.show(&layer, &aqua, "Preparing shaders: 1 / 4", 0.25);
            assert!(foreground() < 0.25, "dark text on the light background");
            bar.show(&layer, &dark, "Preparing shaders: 1 / 4", 0.25);
            assert!(foreground() > 0.75, "light text on the dark background");
            let fill: objc2_foundation::NSRect = msg_send![&*bar.fill, frame];
            assert_eq!((fill.origin.x, fill.size.width), (480.0, 240.0));
            let count = |l: &AnyObject| -> usize {
                let subs: *mut AnyObject = msg_send![l, sublayers];
                if subs.is_null() { 0 } else { msg_send![subs, count] }
            };
            assert_eq!(count(&layer), 3);
            bar.remove();
            assert_eq!(count(&layer), 0);
        }
    }

    #[test]
    fn title_shows_build_console_and_live_stats() {
        use baremetal_hle::console::Console;
        let frame = FrameSample { fps: Some(30.0), worst_ms: 50.0, shown_fps: None };
        let host = HostStats { footprint_gb: 12.3, gpu_memory_gb: 4.6, cpu_percent: 31.0, gpu_percent: 72.0 };
        let title = title_text_for("baremetal", "41d6563", "main", Console::SeriesS, Some(&frame), &host, None);
        assert_eq!(title.split(" | ").nth(1), Some("41d6563"));
        assert_eq!(
            title_text_for("baremetal", "41d6563", "feat/hud", Console::SeriesS, Some(&frame), &host, None),
            "baremetal | 41d6563 (feat/hud) | Series S | 30.0 fps | 33.3 ms avg / 50.0 ms worst | Mem 12.3 GB (GPU 4.6) | CPU 31% / GPU 72%"
        );
        assert_eq!(
            title_text_for("baremetal", "unknown", "detached", Console::SeriesX, None, &HostStats::UNAVAILABLE, None),
            "baremetal | unknown (detached) | Series X | — fps | — avg / — worst | Mem — (GPU —) | CPU — / GPU —"
        );
        let missing_gpu = HostStats { footprint_gb: 12.3, ..HostStats::UNAVAILABLE };
        let title = title_text_for("baremetal", "41d6563", "main", Console::SeriesS, None, &missing_gpu, None);
        assert_eq!(title.split(" | ").nth(5), Some("Mem 12.3 GB (GPU —)"));
        let stalled = FrameSample { fps: Some(0.0), worst_ms: 0.0, shown_fps: None };
        assert_eq!(
            title_text_for("baremetal", "41d6563", "feat/hud", Console::SeriesS, Some(&stalled), &host, None),
            "baremetal | 41d6563 (feat/hud) | Series S | 0.0 fps | — avg / — worst | Mem 12.3 GB (GPU 4.6) | CPU 31% / GPU 72%"
        );
    }

    /// With interpolation on the title says the presented total after the real fps; off and
    /// check (no count) leave it as it was.
    #[test]
    fn title_adds_the_shown_fps_when_interpolation_is_on() {
        use baremetal_hle::console::Console;
        let host = HostStats { footprint_gb: 18.9, gpu_memory_gb: 19.3, cpu_percent: 24.0, gpu_percent: 42.0 };
        let on = FrameSample { fps: Some(8.0), worst_ms: 144.3, shown_fps: Some(16.0) };
        let title = title_text_for("baremetal", "4826b16", "local/combo", Console::SeriesX, Some(&on), &host, None);
        assert_eq!(
            title,
            "baremetal | 4826b16 (local/combo) | Series X | 8.0 fps (16.0 shown) | 125.0 ms avg / 144.3 ms worst | Mem 18.9 GB (GPU 19.3) | CPU 24% / GPU 42%"
        );
        let off = FrameSample { shown_fps: None, ..on };
        let title = title_text_for("baremetal", "4826b16", "local/combo", Console::SeriesX, Some(&off), &host, None);
        assert_eq!(title.split(" | ").nth(3), Some("8.0 fps"));
    }

    #[test]
    fn the_shown_fps_count_real_and_generated_pictures_over_the_same_window() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut stats = FrameStats::default();
        assert!(stats.sample(start, || (0, 0.0, Some(0))).is_none());
        let s = stats.sample(at(1000), || (8, 125.0, Some(7))).unwrap();
        assert_eq!((s.fps, s.shown_fps), (Some(8.0), Some(15.0)));
        let s = stats.sample(at(1500), || (12, 125.0, Some(11))).unwrap();
        assert_eq!((s.fps, s.shown_fps), (Some(8.0), Some(16.0)));
        let mut off = FrameStats::default();
        assert!(off.sample(start, || (0, 0.0, None)).is_none());
        assert_eq!(off.sample(at(1000), || (8, 125.0, None)).unwrap().shown_fps, None);
    }

    #[test]
    fn title_replaces_fps_with_prewarm_progress() {
        use baremetal_hle::console::Console;
        let frame = FrameSample { fps: Some(30.0), worst_ms: 50.0, shown_fps: None };
        let host = HostStats { footprint_gb: 12.3, gpu_memory_gb: 4.6, ..HostStats::UNAVAILABLE };
        for progress in ["Preparing shaders: 1 / 4", "Compiling compute pipelines: 1 / 2"] {
            let title = title_text_for(
                "baremetal", "41d6563", "feat/hud", Console::SeriesS, Some(&frame),
                &host, Some(progress),
            );
            assert_eq!(title.split(" | ").nth(3), Some(progress));
            assert!(title.contains("33.3 ms avg / 50.0 ms worst"));
            assert_eq!(title.split(" | ").nth(5), Some("Mem 12.3 GB"));
        }
    }

    use super::*;

    #[test]
    fn hud_and_title_sample_game_presents_through_startup_playback_and_stalls() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let mut stats = FrameStats::default();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(stats.sample(start, || (0, 0.0, None)).is_none());
        assert!(stats.sample(at(499), || panic!("early read resets worst frame time")).is_none());
        assert_eq!(stats.sample(at(500), || (0, 0.0, None)).unwrap().fps, None);
        let playing = stats.sample(at(1000), || (15, 38.0, None)).unwrap();
        assert_eq!(playing.fps, Some(30.0));
        assert_eq!(playing.worst_ms, 38.0);
        assert_eq!(stats.sample(at(1500), || (15, 0.0, None)).unwrap().fps, Some(0.0));
        assert_eq!(stats.sample(at(2500), || (37, 50.0, None)).unwrap().fps, Some(22.0));
    }

    #[test]
    fn hud_settings_prefer_the_explicit_path_and_fall_back_to_the_icon_directory() {
        let icon = PathBuf::from("settings/AppIcon.icns");
        let explicit = PathBuf::from("other/CustomHUD");
        assert_eq!(settings_hud_path(Some(explicit.clone()), Some(icon.clone())), Some(explicit));
        assert_eq!(settings_hud_path(None, Some(icon.clone())), Some(PathBuf::from("settings/StatsHUD")));
        assert_eq!(settings_hud_path(Some(PathBuf::new()), Some(icon)), Some(PathBuf::from("settings/StatsHUD")));
        assert_eq!(settings_hud_path(None, None), None);
    }

    #[test]
    fn hud_preference_applies_in_app_changes_and_reads_launcher_updates() {
        let path = std::env::temp_dir().join(format!("baremetal-hud-preference-{}", std::process::id()));
        std::fs::write(&path, "0").unwrap();
        let start = Instant::now();
        let mut preference = SavedPreference::new(Some(path.clone()), start, enabled);
        let initially_on = preference.saved;
        std::fs::write(&path, "1").unwrap();
        let before_poll = preference.change(start, None);
        let external_on = preference.change(start + PREFERENCE_POLL, None);
        std::fs::write(&path, "0").unwrap();
        let local_off = preference.change(start + PREFERENCE_POLL, Some(false));
        let duplicate = preference.change(start + 2 * PREFERENCE_POLL, None);
        std::fs::remove_file(path).unwrap();
        assert!(!initially_on);
        assert_eq!(before_poll, None);
        assert_eq!(external_on, Some(true));
        assert_eq!(local_off, Some(false));
        assert_eq!(duplicate, None);
    }

    #[test]
    fn keys_map_to_the_pad_keys() {
        // Return, Space, Esc, Delete, Tab, Left; W (13), A (0), D (2), Q (12), E (14), Z (6), C (8).
        let got = [36, 49, 53, 51, 48, 123, 13, 0, 2, 12, 14, 6, 8].map(virtual_key);
        let want = [0x0D, 0x20, 0x1B, 0x08, 0x09, 0x25, b'W', b'A', b'D', b'Q', b'E', b'Z', b'C'];
        assert_eq!(got, want.map(Some));
        assert_eq!(virtual_key(10), None); // section sign: not mapped
        assert_eq!(virtual_key(50), None);
        // Full keyboard additions: digits, function keys, navigation, modifiers.
        assert_eq!(virtual_key(18), Some(b'1'));
        assert_eq!(virtual_key(122), Some(0x70)); // F1
        assert_eq!(virtual_key(117), Some(0x2E)); // Forward Delete
        assert_eq!(MODIFIERS[0], (0x38, 0xA0, 0x2, 1 << 17));
    }

    /// Exercises `key_event` with real AppKit `NSEvent` objects: key-down,
    /// key-up, Cmd+Q forwarding, `FlagsChanged` modifiers, and non-key events
    /// (verifying `keyCode` is never called on non-key events).
    #[test]
    fn real_nsevents_update_live_keys_and_ignore_non_key_events() {
        autoreleasepool(|_| {
            baremetal_hle::modules::gameinput::release_live_keys();
            let make_key = |kind: usize, flags: usize, code: u16| -> *mut AnyObject {
                let empty = NSString::from_str("");
                let null: *mut AnyObject = std::ptr::null_mut();
                // SAFETY: documented AppKit factory for synthetic key NSEvents.
                unsafe {
                    msg_send![
                        class!(NSEvent),
                        keyEventWithType: kind,
                        location: NSPoint::new(0.0, 0.0),
                        modifierFlags: flags,
                        timestamp: 0.0f64,
                        windowNumber: 0isize,
                        context: null,
                        characters: &*empty,
                        charactersIgnoringModifiers: &*empty,
                        isARepeat: Bool::NO,
                        keyCode: code
                    ]
                }
            };

            let capture = std::cell::Cell::new(None);
            // SAFETY: this test only passes events constructed by AppKit.
            let handle_key = |event| unsafe { key_event(event, false, |on| capture.set(Some(on)), || true, || ()) };

            // Gameplay key-down (Return = 36 -> 0x0D) is consumed (returns true).
            let ret_down = make_key(10, 0, 36);
            assert!(!ret_down.is_null());
            assert!(handle_key(ret_down));
            assert!(baremetal_hle::modules::gameinput::is_live_key_down(0x0D));

            // Key-up releases it.
            let ret_up = make_key(11, 0, 36);
            assert!(handle_key(ret_up));
            assert!(!baremetal_hle::modules::gameinput::is_live_key_down(0x0D));

            // Cmd+Q (code 12, Command = 1 << 20) is left to AppKit (returns false).
            let cmd_q = make_key(10, 1 << 20, 12);
            assert!(!handle_key(cmd_q));
            assert!(!baremetal_hle::modules::gameinput::is_live_key_down(b'Q'));
            assert_eq!(capture.get(), None);

            // Escape releases capture and stays a gameplay key.
            assert!(handle_key(make_key(10, 0, 53)));
            assert_eq!(capture.replace(None), Some(false));
            assert!(baremetal_hle::modules::gameinput::is_live_key_down(0x1B));

            // Cmd+Tab releases capture and goes on to AppKit.
            assert!(!handle_key(make_key(10, 1 << 20, 48)));
            assert_eq!(capture.replace(None), Some(false));

            // FlagsChanged for Left Shift (0x38 -> 0xA0) down then up.
            let shift_down = make_key(12, 1 << 17, 0x38);
            assert!(!handle_key(shift_down));
            assert!(baremetal_hle::modules::gameinput::is_live_key_down(0xA0));
            let shift_up = make_key(12, 0, 0x38);
            assert!(!handle_key(shift_up));
            assert!(!baremetal_hle::modules::gameinput::is_live_key_down(0xA0));

            // Non-key event (NSApplicationDefined = 15) must not raise on keyCode.
            // SAFETY: documented AppKit factory for synthetic other NSEvents.
            let other: *mut AnyObject = unsafe {
                msg_send![
                    class!(NSEvent),
                    otherEventWithType: 15usize,
                    location: NSPoint::new(0.0, 0.0),
                    modifierFlags: 0usize,
                    timestamp: 0.0f64,
                    windowNumber: 0isize,
                    context: std::ptr::null_mut::<AnyObject>(),
                    subtype: 0i16,
                    data1: 0isize,
                    data2: 0isize
                ]
            };
            assert!(!other.is_null());
            assert!(!handle_key(other));
            assert_eq!(capture.get(), None);

            baremetal_hle::modules::gameinput::release_live_keys();
        });
    }

    /// A made-up key event. `typed` is the character that the player's keyboard layout gives the key.
    #[derive(Clone, Copy)]
    struct Key<'a> {
        kind: usize,
        code: u16,
        flags: usize,
        typed: &'a str,
        repeat: bool,
        at: f64,
    }

    const DOWN: Key = Key { kind: 10, code: 0, flags: 0, typed: "", repeat: false, at: 0.0 };
    const UP: Key = Key { kind: 11, ..DOWN };
    /// A modifier key went down or up; `flags` are those after it.
    const CHANGED: Key = Key { kind: 12, ..DOWN };

    /// The window's keys without a window: whether it holds the mouse is `CAPTURED`, as in a run.
    struct Keys {
        controls: bool,
        over_picture: bool,
        skipped: std::cell::Cell<u32>,
    }

    impl Keys {
        /// With or without a controls file; no key is down.
        fn new(controls: bool, holds_mouse: bool) -> Self {
            baremetal_hle::modules::gameinput::release_live_keys();
            CAPTURED.store(holds_mouse, Ordering::Relaxed);
            *NO_QUIT_UNTIL.lock().unwrap() = 0.0;
            Self { controls, over_picture: true, skipped: std::cell::Cell::new(0) }
        }

        /// Whether the window kept the event from AppKit.
        fn send(&self, key: Key) -> bool {
            autoreleasepool(|_| {
                let typed = NSString::from_str(key.typed);
                // SAFETY: documented AppKit factory for synthetic key NSEvents, handled on this thread.
                unsafe {
                    let event: *mut AnyObject = msg_send![
                        class!(NSEvent),
                        keyEventWithType: key.kind,
                        location: NSPoint::new(0.0, 0.0),
                        modifierFlags: key.flags,
                        timestamp: key.at,
                        windowNumber: 0isize,
                        context: std::ptr::null_mut::<AnyObject>(),
                        characters: &*typed,
                        charactersIgnoringModifiers: &*typed,
                        isARepeat: Bool::new(key.repeat),
                        keyCode: key.code
                    ];
                    assert!(!event.is_null());
                    let capture = |on| CAPTURED.store(on, Ordering::Relaxed);
                    let skip = || self.skipped.set(self.skipped.get() + 1);
                    key_event(event, self.controls, capture, || self.over_picture, skip)
                }
            })
        }

        fn holds_mouse(&self) -> bool {
            CAPTURED.load(Ordering::Relaxed)
        }

        /// The virtual keys that are down.
        fn down(&self) -> Vec<u8> {
            (0..=255).filter(|vk| baremetal_hle::modules::gameinput::is_live_key_down(*vk)).collect()
        }
    }

    impl Drop for Keys {
        fn drop(&mut self) {
            baremetal_hle::modules::gameinput::release_live_keys();
            CAPTURED.store(false, Ordering::Relaxed);
        }
    }

    const ESC: Key = Key { code: 53, ..DOWN };

    #[test]
    fn escape_lets_the_mouse_go_only_without_a_controls_file() {
        for (controls, holds_mouse_after) in [(false, false), (true, true)] {
            let keys = Keys::new(controls, true);
            assert!(keys.send(ESC));
            assert_eq!(keys.holds_mouse(), holds_mouse_after, "controls file: {controls}");
            // It is a key of the title and gives up the shader preparation, either way.
            assert_eq!(keys.down(), [0x1B]);
            assert_eq!(keys.skipped.get(), 1);
            assert!(keys.send(Key { repeat: true, ..ESC }));
            assert_eq!(keys.skipped.get(), 1);
            assert!(keys.send(Key { code: 53, ..UP }));
            assert!(keys.down().is_empty());
        }
    }

    #[test]
    fn option_escape_lets_the_mouse_go_with_and_without_a_controls_file() {
        for controls in [false, true] {
            let keys = Keys::new(controls, true);
            assert!(keys.send(Key { flags: OPTION | 0x20, ..ESC }));
            assert!(!keys.holds_mouse(), "controls file: {controls}");
            assert_eq!(keys.down(), [0x1B]);
            // With a controls file it is the key for the mouse, and the shader preparation goes on.
            assert_eq!(keys.skipped.get(), u32::from(!controls));
        }
    }

    #[test]
    fn f6_and_f12_let_the_mouse_go_and_take_it_again() {
        for controls in [false, true] {
            for (code, vk) in [(97, 0x75), (111, 0x7B)] {
                let keys = Keys::new(controls, true);
                let key = Key { code, ..DOWN };
                assert!(keys.send(key));
                assert!(!keys.holds_mouse(), "key {code}");
                // Both are also keys that the controls file can name.
                assert_eq!(keys.down(), [vk]);
                // Held down it does not go on changing.
                assert!(keys.send(Key { repeat: true, ..key }));
                assert!(!keys.holds_mouse(), "key {code}");
                assert!(keys.send(Key { code, ..UP }));
                assert!(keys.down().is_empty() && !keys.holds_mouse());
                assert!(keys.send(key));
                assert!(keys.holds_mouse(), "key {code}");
            }
        }
    }

    #[test]
    fn f6_and_f12_take_the_mouse_only_over_the_picture() {
        for code in [97, 111] {
            let mut keys = Keys::new(true, false);
            keys.over_picture = false;
            assert!(keys.send(Key { code, ..DOWN }));
            assert!(!keys.holds_mouse(), "key {code}");
            // They let it go wherever it is.
            CAPTURED.store(true, Ordering::Relaxed);
            assert!(keys.send(Key { code, ..DOWN }));
            assert!(!keys.holds_mouse(), "key {code}");
        }
    }

    #[test]
    fn no_other_key_lets_the_mouse_go() {
        let keys = Keys::new(true, true);
        for code in (0..128).filter(|code| !matches!(code, 97 | 111)) {
            assert!(keys.send(Key { code, ..DOWN }));
            assert!(keys.holds_mouse(), "key {code}");
            assert!(keys.send(Key { code, ..UP }));
            assert!(keys.down().is_empty(), "key {code}");
        }
    }

    #[test]
    fn each_side_of_a_modifier_goes_down_and_up_by_itself() {
        // Left and right: key code, virtual key and own flag; then the flag they share.
        for (left, right, shared) in [
            ((0x38, 0xA0, 0x2), (0x3C, 0xA1, 0x4), SHIFT),
            ((0x3B, 0xA2, 0x1), (0x3E, 0xA3, 0x2000), CONTROL),
            ((0x3A, 0xA4, 0x20), (0x3D, 0xA5, 0x40), OPTION),
        ] {
            for (one, other) in [(left, right), (right, left)] {
                let keys = Keys::new(true, false);
                let change = |code, flags| assert!(!keys.send(Key { code, flags, ..CHANGED }));
                change(one.0, shared | one.2);
                assert_eq!(keys.down(), [one.1]);
                change(other.0, shared | one.2 | other.2);
                assert_eq!(keys.down(), [left.1, right.1]);
                change(one.0, shared | other.2);
                assert_eq!(keys.down(), [other.1]);
                change(other.0, 0);
                assert!(keys.down().is_empty());
            }
        }
    }

    #[test]
    fn modifiers_of_an_event_that_does_not_say_which_side() {
        let keys = Keys::new(true, false);
        keys.send(Key { code: 0x38, flags: SHIFT, ..CHANGED });
        keys.send(Key { code: 0x3C, flags: SHIFT, ..CHANGED });
        assert_eq!(keys.down(), [0xA0, 0xA1]);
        // Another modifier does not move them.
        keys.send(Key { code: 0x3B, flags: SHIFT | CONTROL | 0x1, ..CHANGED });
        assert_eq!(keys.down(), [0xA0, 0xA1, 0xA2]);
        keys.send(Key { code: 0x38, flags: CONTROL | 0x1, ..CHANGED });
        assert_eq!(keys.down(), [0xA2]);
    }

    #[test]
    fn a_key_let_go_while_command_is_down_is_up() {
        let keys = Keys::new(true, true);
        assert!(keys.send(Key { code: 13, typed: "w", ..DOWN }));
        assert_eq!(keys.down(), [b'W']);
        keys.send(Key { code: 0x37, flags: COMMAND | 0x8, ..CHANGED });
        assert_eq!(keys.down(), [b'W']);
        // AppKit gets it, as the rest of a shortcut.
        assert!(!keys.send(Key { code: 13, typed: "w", flags: COMMAND | 0x8, ..UP }));
        assert!(keys.down().is_empty());
        // A key that goes down with Cmd is not the title's.
        assert!(!keys.send(Key { code: 13, typed: "w", flags: COMMAND | 0x8, ..DOWN }));
        assert!(keys.down().is_empty() && keys.holds_mouse());
    }

    const CMD_Q: Key = Key { code: 12, typed: "q", flags: COMMAND | 0x8, ..DOWN };

    #[test]
    fn with_the_mouse_held_the_first_command_q_only_lets_it_go() {
        for controls in [false, true] {
            let keys = Keys::new(controls, true);
            assert!(keys.send(CMD_Q), "kept from AppKit, whose menu would quit");
            assert!(!keys.holds_mouse());
            // Still held down: it must not quit by itself.
            assert!(keys.send(Key { repeat: true, ..CMD_Q }));
            assert!(!keys.send(Key { kind: 11, ..CMD_Q }));
            assert!(!keys.send(Key { at: 2.0, ..CMD_Q }), "a later one is AppKit's");
            assert!(keys.down().is_empty());
        }
        // With a free mouse it is AppKit's at once.
        assert!(!Keys::new(true, false).send(CMD_Q));
    }

    #[test]
    fn a_second_command_q_quits_only_a_second_after_the_first() {
        let keys = Keys::new(true, true);
        let press = |after: f64| keys.send(Key { at: 5000.0 + after, ..CMD_Q });
        assert!(press(0.0));
        assert!(!keys.holds_mouse());
        assert!(press(0.05) && press(0.9), "kept from AppKit");
        assert!(!press(1.1));
        // The wait is the mouse's: one that the player let go otherwise quits at once.
        let keys = Keys::new(true, true);
        assert!(keys.send(Key { code: 97, at: 5000.0, ..DOWN }));
        assert!(!keys.send(Key { at: 5000.05, ..CMD_Q }));
    }

    #[test]
    fn command_that_comes_to_a_held_q_does_not_quit() {
        let keys = Keys::new(true, true);
        assert!(keys.send(Key { code: 12, typed: "q", ..DOWN }));
        assert!(keys.send(Key { repeat: true, ..CMD_Q }));
        assert!(keys.holds_mouse());
        assert_eq!(keys.down(), [b'Q']);
    }

    /// AppKit's menu goes by the character, so the key for Quit is where the layout has its Q.
    #[test]
    fn quit_is_the_key_that_types_q() {
        let keys = Keys::new(true, true);
        assert!(!keys.send(Key { typed: "a", ..CMD_Q }));
        assert!(keys.holds_mouse());
        assert!(keys.send(Key { code: 0, ..CMD_Q }));
        assert!(!keys.holds_mouse());
    }

    #[test]
    fn the_keypad_reaches_the_title() {
        let keys = Keys::new(true, false);
        let digits = [82, 83, 84, 85, 86, 87, 88, 89, 91, 92].into_iter().zip(0x60..);
        let signs = [(65, 0x6E), (67, 0x6A), (69, 0x6B), (75, 0x6F), (78, 0x6D), (76, 0x0D), (81, 0xBB)];
        for (code, vk) in digits.chain(signs) {
            // NSEventModifierFlagNumericPad comes with them.
            assert!(keys.send(Key { code, flags: 1 << 21, ..DOWN }));
            assert_eq!(keys.down(), [vk], "key {code}");
            assert!(keys.send(Key { code, flags: 1 << 21, ..UP }));
            assert!(keys.down().is_empty(), "key {code}");
        }
        assert_eq!(virtual_key(114), Some(0x2D)); // Insert
    }

    #[test]
    fn each_change_of_caps_lock_is_a_short_press() {
        let keys = Keys::new(true, true);
        // On, then off: one event each.
        for flags in [1 << 16, 0] {
            assert!(!keys.send(Key { code: 57, flags, ..CHANGED }));
            let now = Instant::now();
            assert_eq!(keys.down(), [CAPS_LOCK]);
            end_caps_lock_tap(now);
            assert_eq!(keys.down(), [CAPS_LOCK]);
            end_caps_lock_tap(now + CAPS_LOCK_TAP);
            assert!(keys.down().is_empty());
        }
        assert!(keys.holds_mouse());
    }

    /// The keys from 1 to 8 are weapon slots: by place, with and without Shift, whatever the layout types there.
    #[test]
    fn the_number_row_goes_by_place() {
        let keys = Keys::new(true, false);
        let row = [18, 19, 20, 21, 23, 22, 26, 28].into_iter().zip(b'1'..);
        for ((code, vk), typed) in row.zip(["&", "@", "\"", "'", "(", "-", "+", "_"]) {
            for typed in [typed, "1", "x", ""] {
                for flags in [0, SHIFT | 0x2, SHIFT | 0x4, 1 << 16] {
                    assert!(keys.send(Key { code, flags, typed, ..DOWN }));
                    assert_eq!(keys.down(), [vk], "key {code} typing {typed:?}");
                    assert!(keys.send(Key { code, flags, typed, ..UP }));
                    assert!(keys.down().is_empty());
                }
            }
        }
        assert_eq!([25, 29, 24, 27].map(virtual_key), [b'9', b'0', 0xBB, 0xBD].map(Some));
    }

    /// A letter is the key at that letter's place on a US keyboard.
    #[test]
    fn letters_go_by_place() {
        // The places that the key caps ask macOS about, so a cap and a binding mean the same key.
        let places = crate::mac_layout::PLACES;
        let keys = Keys::new(true, false);
        for (code, vk) in places.into_iter().zip(b'A'..=b'Z') {
            // What a layout with Y and Z swapped types, and one with Q and A.
            for typed in ["y", "z", "q", "a"] {
                assert!(keys.send(Key { code, typed, ..DOWN }));
                assert_eq!(keys.down(), [vk], "key {code} typing {typed:?}");
                assert!(keys.send(Key { code, typed, ..UP }));
            }
        }
    }

    #[test]
    fn key_events_are_counted_with_the_time_they_waited() {
        let keys = Keys::new(true, false);
        KEY_WAITS.lock().unwrap().run = KeyWaits::NONE;
        let now = NSProcessInfo::processInfo().systemUptime();
        keys.send(Key { code: 13, at: now - 90.0, ..DOWN });
        keys.send(Key { code: 0x38, at: now - 0.001, ..CHANGED });
        // Without a time it says nothing.
        keys.send(Key { code: 13, ..UP });
        let run = KEY_WAITS.lock().unwrap().run;
        assert_eq!((run.events, run.late), (2, 1));
        assert!((90_000.0..95_000.0).contains(&run.oldest_ms), "{run:?}");
    }

    #[test]
    fn the_key_counter_gives_one_line_a_minute_while_keys_are_used() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut log = KeyWaitLog { minute: KeyWaits::NONE, run: KeyWaits::NONE, minute_ends: None };
        assert_eq!(log.minute_over(start), None);
        log.add(3.04);
        log.add(41.0);
        assert_eq!(log.minute_over(at(59)), None);
        assert_eq!(log.minute_over(at(60)), Some(KeyWaits { events: 2, oldest_ms: 41.0, late: 1 }));
        assert_eq!(log.minute_over(at(61)), None);
        // No key, no line.
        assert_eq!(log.minute_over(at(120)), None);
        log.add(3.04);
        let minute = log.minute_over(at(180)).unwrap();
        assert_eq!((minute.events, minute.oldest_ms, minute.late), (1, 3.04, 0));
        assert_eq!(log.run, KeyWaits { events: 3, oldest_ms: 41.0, late: 1 });
    }

    /// Posts what AppKit posts when a menu closes. Keypad 5 is a key that nobody holds while the tests run.
    #[test]
    fn a_key_let_go_in_a_menu_is_up_when_it_closes() {
        let close_menu = || autoreleasepool(|_| {
            // SAFETY: a notification without an object; the observers run on this thread.
            unsafe {
                let none = std::ptr::null::<AnyObject>();
                let center = NSNotificationCenter::defaultCenter();
                let _: () = msg_send![&*center, postNotificationName: NSMenuDidEndTrackingNotification, object: none];
            }
        });
        let keys = Keys::new(true, false);
        let menus = watch_menus();
        keys.send(Key { code: 87, ..DOWN });
        assert_eq!(keys.down(), [0x65]);
        close_menu();
        assert!(keys.down().is_empty());
        // The watch ends with the loop.
        drop(menus);
        keys.send(Key { code: 87, ..DOWN });
        close_menu();
        assert_eq!(keys.down(), [0x65]);
    }

    #[test]
    fn keys_still_held_stay_down_when_a_menu_closes() {
        let keys = Keys::new(true, false);
        for code in [13, 2, 36] {
            keys.send(Key { code, ..DOWN });
        }
        keys.send(Key { code: 0x38, flags: SHIFT | 0x2, ..CHANGED });
        keys.send(Key { code: 0x3E, flags: SHIFT | 0x2 | CONTROL | 0x2000, ..CHANGED });
        assert_eq!(keys.down(), [0x0D, b'D', b'W', 0xA0, 0xA3]);
        // W, left Shift and the keypad's Enter are held; D, right Control and Return are not.
        release_keys_let_go(|code| [13, 0x38, 76].contains(&code));
        assert_eq!(keys.down(), [0x0D, b'W', 0xA0]);
        release_keys_let_go(|_| false);
        assert!(keys.down().is_empty());
    }

    /// Sets a button of a software gamepad (`controllerWithExtendedGamepad`).
    unsafe fn press(button: *mut AnyObject, value: f32) {
        assert!(!button.is_null());
        // SAFETY: `setValue:` is documented for snapshot controllers' elements.
        unsafe {
            let _: () = msg_send![button, setValue: value];
        }
    }

    /// Sets a stick or D-pad of a software gamepad.
    unsafe fn push(pad: *mut AnyObject, x: f32, y: f32) {
        assert!(!pad.is_null());
        // SAFETY: as in `press`.
        unsafe {
            let _: () = msg_send![pad, setValueForXAxis: x, yAxis: y];
        }
    }

    /// Reads a software extended gamepad, made without any hardware, through
    /// the same path a real Xbox pad or DualShock 4 takes. It has no
    /// touchpad, so `touchpad` stays up.
    #[test]
    fn snapshot_reads_a_software_extended_gamepad() {
        super::autoreleasepool(|_| {
            // SAFETY: documented GameController factory and getters; the
            // controller lives until the pool drains.
            unsafe {
                let ctrl: *mut AnyObject =
                    msg_send![class!(GCController), controllerWithExtendedGamepad];
                assert!(!ctrl.is_null());
                let gp: *mut AnyObject = msg_send![ctrl, extendedGamepad];
                assert!(!gp.is_null());
                assert!(!has_touchpad(gp));

                let idle = snapshot_of(gp);
                assert_eq!(idle, Default::default());

                press(msg_send![gp, buttonA], 1.0);
                press(msg_send![gp, buttonY], 1.0);
                press(msg_send![gp, rightShoulder], 1.0);
                press(msg_send![gp, buttonMenu], 1.0);
                press(msg_send![gp, leftTrigger], 0.5);
                push(msg_send![gp, leftThumbstick], -0.25, 0.75);
                push(msg_send![gp, rightThumbstick], 1.0, -1.0);
                push(msg_send![gp, dpad], 0.0, 1.0); // up

                let s = snapshot_of(gp);
                assert!(s.a && s.y && s.right_shoulder && s.menu && s.up);
                assert!(!s.b && !s.x && !s.left_shoulder && !s.down && !s.left && !s.right);
                assert!(!s.view && !s.touchpad);
                assert_eq!(s.left_trigger, 0.5);
                assert_eq!(s.right_trigger, 0.0);
                assert_eq!((s.left_x, s.left_y), (-0.25, 0.75));
                assert_eq!((s.right_x, s.right_y), (1.0, -1.0));
            }
        });
    }

    /// Smoke-tests linking `GameController.framework` and querying
    /// `[GCController controllers]` via `poll_controller` without panicking.
    #[test]
    fn poll_controller_queries_game_controller_framework_cleanly() {
        super::autoreleasepool(|_| {
            // SAFETY: plain GameController query.
            unsafe { super::poll_controller() };
            baremetal_hle::modules::gameinput::release_live_pad();
        });
    }

    #[test]
    fn staged_bundle_exposes_game_mode_info_dictionary_to_nsbundle() {
        let dir = std::env::temp_dir().join(format!("baremetal-bundle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("baremetal");
        std::fs::write(&bin, b"#!/bin/sh\nexit 0\n").unwrap();
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/macos/native-binary.sh");
        let out = std::process::Command::new("/bin/bash")
            .args([
                "-c",
                "chmod +x \"$1\" && source \"$2\" && stage_native_bundle \"$1\"",
                "bash",
                bin.to_str().unwrap(),
                script.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let bundle_path = dir.join("baremetal.app");
        super::autoreleasepool(|_| {
            // SAFETY: documented Foundation NSBundle queries on a real bundle folder on disk.
            unsafe {
                let ns_path = NSString::from_str(bundle_path.to_str().unwrap());
                let bundle: *mut AnyObject = msg_send![class!(NSBundle), bundleWithPath: &*ns_path];
                assert!(!bundle.is_null());
                let id: *mut NSString = msg_send![bundle, bundleIdentifier];
                assert_eq!((&*id).to_string(), "dev.baremetal.native");
                let cat_key = NSString::from_str("LSApplicationCategoryType");
                let cat: *mut NSString =
                    msg_send![bundle, objectForInfoDictionaryKey: &*cat_key];
                assert_eq!((&*cat).to_string(), "public.app-category.games");
                let gm_key = NSString::from_str("LSSupportsGameMode");
                let gm: *mut AnyObject = msg_send![bundle, objectForInfoDictionaryKey: &*gm_key];
                assert!(!gm.is_null());
                let gm_bool: Bool = msg_send![gm, boolValue];
                assert!(gm_bool.as_bool());
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
