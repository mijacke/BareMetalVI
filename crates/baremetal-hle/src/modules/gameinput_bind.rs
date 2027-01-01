//! The controls file: the keyboard and mouse bindings and options of the stand-in pad (`BAREMETAL_CONTROLS_FILE`, #1245).
//! Ported from the Silvex engine (GPL-3.0-or-later, see NOTICE.md), where the actions, their names and
//! the pc layout's defaults are the "Classic PC" profile of earlier GPL-3.0-or-later projects.
//!
//! A `layout` line picks the defaults: `classic` (the fixed table's keys, each action one pad control) or `pc`
//! (sprint on Space, the mouse buttons on the triggers, driving and flying keys). The file is written on the
//! first run, for `pc`, with every other line commented out. A line in it replaces that action's keys; `none`
//! unbinds. An edit is taken up while the title runs.
//!
//! What is read is a plain file of at most [`MOST_BYTES`], which a link may lead to. What is made is a new file
//! directly in the program's data folder, and nothing else ([`make`]).
//!
//! Origin: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027 (see NOTICE.md).

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

/// The defaults of a layout: its actions' keys, and the options it sets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Layout {
    /// The fixed table's keys.
    #[default]
    Classic,
    /// The pc layout.
    Pc,
}

impl Layout {
    fn defaults(self) -> &'static str {
        match self {
            Layout::Classic => include_str!("controls-classic.txt"),
            Layout::Pc => include_str!("controls-pc.txt"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Layout::Classic => "classic",
            Layout::Pc => "pc",
        }
    }

    /// The layout `text` names in its last `layout` line; classic without one.
    pub(super) fn of(text: &str) -> Layout {
        text.lines()
            .rev()
            .filter_map(|line| line.split(';').next()?.split_once('='))
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case("layout"))
            .filter_map(
                |(_, value)| match value.trim().to_ascii_lowercase().as_str() {
                    "classic" => Some(Layout::Classic),
                    "pc" => Some(Layout::Pc),
                    _ => None,
                },
            )
            .next()
            .unwrap_or_default()
    }
}

/// The layout of a file that the program writes, and the keys that hold when the file cannot be read.
const NEW: Layout = Layout::Pc;

fn is_option(name: &str) -> bool {
    OPTIONS.iter().any(|o| o.0 == name)
}

/// A defaults text's `name = value` lines.
fn lines_of(defaults: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    defaults
        .lines()
        .filter(|line| !line.starts_with(';'))
        .filter_map(|line| line.split_once(" = "))
}

// GameInput bits from MENU through RIGHT_STICK, in order.
const PAD: [&str; 14] = [
    "menu", "view", "a", "b", "x", "y", "up", "down", "left", "right", "lb", "rb", "l3", "r3",
];

fn button(name: &str) -> Option<usize> {
    PAD.iter().position(|b| b.eq_ignore_ascii_case(name))
}

/// (option, default).
pub(super) const OPTIONS: &[(&str, f32)] = &[
    ("sensitivity", 1.0),
    ("ads_sensitivity", 1.0),
    ("map_drag_speed", 1.0),
    ("invert_y", 0.0),
    ("wheel_invert", 0.0),
    ("keyboard_driving", 1.0),
    ("vehicle_auto_center", 1.0),
    ("walk_scale", 0.4),
    ("soft_trigger_scale", 0.45),
    ("lmb_melee", 1.0),
    ("wheel_radial_panels", 0.0),
    ("stick_drag_range", 400.0),
    ("flight_mouse", 1.0),
    ("scroll_zoom", 1.0),
    // `spin`: 0 turns the sticks up, left, down (anticlockwise), 1 the other way.
    ("spin_flip", 0.0),
    // 0: the title's state (at the wheel, flying, the map, a menu) changes nothing.
    ("title_modes", 1.0),
    // 1: the keys 1 to 8 pick a slot of the weapon wheel.
    ("number_keys", 1.0),
    // 1: the scroll wheel is the shoulder buttons; 0 the d-pad's left and right.
    ("wheel_shoulders", 0.0),
    // 1: in play the mouse turns the camera itself, on the build the host knows; 0: it is the right stick.
    ("mouse_camera", 1.0),
];

/// The virtual key of a binding's name; the mouse's buttons are the Windows codes 1, 2, 4, 5, 6.
pub(super) fn key_code(name: &str) -> Option<u8> {
    let name = name.trim().to_ascii_uppercase();
    if let [c] = name.as_bytes()
        && (c.is_ascii_alphanumeric())
    {
        return Some(*c);
    }
    if let Some(n) = name
        .strip_prefix("NUM")
        .and_then(|n| n.parse::<u8>().ok())
        .filter(|n| *n <= 9)
    {
        return Some(0x60 + n);
    }
    if let Some(n) = name
        .strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .filter(|n| (1..=12).contains(n))
    {
        return Some(0x6F + n);
    }
    Some(match name.as_str() {
        "MOUSE1" => 0x01,
        "MOUSE2" => 0x02,
        "MOUSE3" => 0x04,
        "MOUSE4" => 0x05,
        "MOUSE5" => 0x06,
        "BACKSPACE" => 0x08,
        "TAB" => 0x09,
        "ENTER" => 0x0D,
        "SHIFT" => 0x10,
        "CTRL" => 0x11,
        "ALT" => 0x12,
        "CAPSLOCK" => 0x14,
        "ESC" => 0x1B,
        "SPACE" => 0x20,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "END" => 0x23,
        "HOME" => 0x24,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "INSERT" => 0x2D,
        "DELETE" => 0x2E,
        "LSHIFT" => 0xA0,
        "RSHIFT" => 0xA1,
        "LCTRL" => 0xA2,
        "RCTRL" => 0xA3,
        "LALT" => 0xA4,
        "RALT" => 0xA5,
        "NUMMULTIPLY" => 0x6A,
        "NUMADD" => 0x6B,
        "NUMSUBTRACT" => 0x6D,
        "NUMDECIMAL" => 0x6E,
        "NUMDIVIDE" => 0x6F,
        _ => return None,
    })
}

/// Shift, Ctrl and Alt stand for either side's key.
fn codes(list: &str) -> Vec<u8> {
    list.split(',')
        .filter_map(key_code)
        .flat_map(|vk| match vk {
            0x10 => vec![0xA0, 0xA1],
            0x11 => vec![0xA2, 0xA3],
            0x12 => vec![0xA4, 0xA5],
            vk => vec![vk],
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(super) struct Bindings {
    pub(super) layout: Layout,
    keys: HashMap<&'static str, Vec<u8>>,
    buttons: [u32; PAD.len()],
    options: HashMap<&'static str, f32>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self::parse("")
    }
}

impl Bindings {
    /// The defaults with `text`'s lines over them.
    pub(super) fn parse(text: &str) -> Self {
        let layout = Layout::of(text);
        let mut keys: HashMap<_, _> = lines_of(layout.defaults())
            .filter(|(name, _)| !name.starts_with("pad_") && !is_option(name))
            .map(|(name, list)| (name, codes(list)))
            .collect();
        let mut buttons = std::array::from_fn(|i| 1 << i);
        let mut options: HashMap<&'static str, f32> = OPTIONS.iter().copied().collect();
        for (name, value) in lines_of(layout.defaults()) {
            if let (Some(&(option, _)), Ok(v)) =
                (OPTIONS.iter().find(|o| o.0 == name), value.parse::<f32>())
            {
                options.insert(option, v);
            }
        }
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.split(';').next().unwrap_or_default().trim();
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
            if let Some(index) = name.strip_prefix("pad_").and_then(button) {
                if value.eq_ignore_ascii_case("none") {
                    buttons[index] = 0;
                } else if let Some(to) = button(value) {
                    buttons[index] = 1 << to;
                }
            } else if let Some(action) = keys.get_mut(name.as_str()) {
                let found = codes(value);
                if !found.is_empty() || value.eq_ignore_ascii_case("none") {
                    *action = found;
                }
            } else if let Some(&(option, _)) = OPTIONS.iter().find(|o| o.0 == name)
                && let Ok(v) = value.parse::<f32>()
                && v.is_finite()
            {
                options.insert(option, v);
            }
        }
        Self {
            layout,
            keys,
            options,
            buttons,
        }
    }

    pub(super) fn remap(&self, mut bits: u32) -> u32 {
        let mut mapped = 0;
        while bits != 0 {
            mapped |= self.buttons[bits.trailing_zeros() as usize];
            bits &= bits - 1;
        }
        mapped
    }

    pub(super) fn keys(&self, action: &str) -> &[u8] {
        self.keys.get(action).map_or(&[], Vec::as_slice)
    }

    pub(super) fn held(&self, action: &str, down: &[u8]) -> bool {
        self.keys(action).iter().any(|vk| down.contains(vk))
    }

    pub(super) fn option(&self, name: &str) -> f32 {
        self.options.get(name).copied().unwrap_or(0.0)
    }

    pub(super) fn set_option(&mut self, name: &str, value: f32) {
        if let Some(&(option, _)) = OPTIONS.iter().find(|o| o.0 == name) {
            self.options.insert(option, value);
        }
    }

    /// The file's first text for `layout`: its `layout` line, then every option and action commented out.
    pub(super) fn template(layout: Layout) -> String {
        let mut text = format!(
            "; BareMetalVI controls. An edit is taken up while the game runs.\n\
             ; layout: classic (the keys BareMetalVI has always had) or pc (sprint on Space, the mouse buttons\n\
             ; shoot and aim, driving and flying keys). The lines below show the {0} layout's keys: remove\n\
             ; the ';' in front of one to change it.\n\
             ; Keys: letters, digits, NUM0-NUM9, NUMADD, NUMSUBTRACT, F1-F12, SPACE, SHIFT, CTRL, ALT, TAB, ENTER,\n\
             ; ESC, BACKSPACE, CAPSLOCK, UP, DOWN, LEFT, RIGHT, MOUSE1-MOUSE5. Several: F, E. Unbind: none.\n\
             ; The actions are named after what the pad button does on foot (sprint = A, crouch = L3, reload = B,\n\
             ; jump = X, enter_vehicle = Y, weapon_wheel = LB, cover = RB, look_behind = R3).\n\n\
             layout = {0}\n\n",
            layout.name()
        );
        let options = Self::parse(&format!("layout = {}", layout.name())).options;
        for (name, _) in OPTIONS {
            text.push_str(&format!("; {name} = {}\n", options[name]));
        }
        text.push('\n');
        for line in layout
            .defaults()
            .lines()
            .filter(|line| !is_option(line.split(" = ").next().unwrap_or_default()))
        {
            if !line.starts_with(';') {
                text.push_str(&format!("; {line}\n"));
            }
        }
        text
    }
}

/// The keyboard and mouse actions (not the pad mapping) of `layout`, in the defaults' order, with their keys.
#[cfg(test)]
fn actions(layout: Layout) -> impl Iterator<Item = (&'static str, &'static str)> {
    lines_of(layout.defaults()).filter(|(name, _)| !name.starts_with("pad_") && !is_option(name))
}

/// The controls file's path: `BAREMETAL_CONTROLS_FILE`'s; `None` when it is not set (the fixed table holds).
pub(super) fn path() -> Option<PathBuf> {
    let path = baremetal_core::switches::CONTROLS_FILE.var().ok()?;
    let path = path.trim();
    (!path.is_empty() && path != "0").then(|| PathBuf::from(path))
}

/// The largest controls file that is read. A new one has about 3,000 bytes.
const MOST_BYTES: u64 = 64 * 1024;

/// The text of the plain file that `path` names or that a link there leads to. Anything else is an error, and is
/// not opened: a pipe would hold up the start, a device like `/dev/zero` would fill the memory.
fn read_plain(path: &Path) -> io::Result<String> {
    let plain = |found: std::fs::Metadata| match found.is_file() {
        true => Ok(()),
        false => Err(io::Error::new(ErrorKind::InvalidInput, "not a plain file")),
    };
    plain(std::fs::metadata(path)?)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // Something else may have taken its place since: opening a pipe does not wait then, and the open file is asked.
    #[cfg(target_os = "macos")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path)?;
    plain(file.metadata()?)?;
    let mut bytes = Vec::new();
    file.take(MOST_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MOST_BYTES {
        let why = format!("larger than {MOST_BYTES} bytes");
        return Err(io::Error::new(ErrorKind::FileTooLarge, why));
    }
    String::from_utf8(bytes)
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "not plain text (UTF-8)"))
}

/// The one folder where the program makes the file by itself: its data folder (`BAREMETAL_DATA_DIR`, else the
/// config's, else the user's), which holds what the player keeps. The cache folder may be deleted at any time.
fn support_folder() -> Result<PathBuf, String> {
    baremetal_core::Config::load()
        .and_then(|config| config.data_subdir(""))
        .map_err(|e| format!("{e:#}"))
}

/// Writes the first text to `path`, where nothing is: only directly in the folder `support`, both without links,
/// and no folder is made. Never over what is there, and never through a link that leads nowhere.
fn make(path: &Path, support: &Path) -> Result<(), String> {
    let said = |e: io::Error| e.to_string();
    let name = path.file_name().ok_or("the path names no file")?;
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    let support = support.canonicalize().map_err(said)?;
    if folder.canonicalize().ok().as_ref() != Some(&support) {
        return Err(format!(
            "it is made only in the data folder, {}",
            support.display()
        ));
    }
    let file = support.join(name);
    let mut new = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .map_err(said)?;
    new.write_all(Bindings::template(NEW).as_bytes())
        .map_err(|e| {
            // Half a file could lack its `layout` line.
            let _ = std::fs::remove_file(&file);
            said(e)
        })
}

/// Whether `what` differs from the last call's: several parts of the host read the file at the start, and what
/// one of them has told is not told again.
fn is_news(what: &str) -> bool {
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let news = *last != what;
    what.clone_into(&mut last);
    news
}

/// Debounced hot-reload watcher for the controls file (polls mtime at most every 500 ms).
pub(super) struct Watcher {
    path: Option<PathBuf>,
    last_check: std::time::Instant,
    last_modified: Option<std::time::SystemTime>,
}

impl Default for Watcher {
    fn default() -> Self {
        Self::of(path())
    }
}

impl Watcher {
    fn of(path: Option<PathBuf>) -> Self {
        let last_modified = path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        Self {
            path,
            last_check: std::time::Instant::now(),
            last_modified,
        }
    }

    /// Checks for an updated controls file at most every 500 ms; returns freshly parsed `Bindings` when the
    /// file's modification time changes. A file that cannot be read leaves the bindings as they are.
    pub(super) fn poll(&mut self) -> Option<Bindings> {
        let path = self.path.as_ref()?;
        let now = std::time::Instant::now();
        if now.duration_since(self.last_check) < std::time::Duration::from_millis(500) {
            return None;
        }
        self.last_check = now;
        let modified = std::fs::metadata(path).ok()?.modified().ok()?;
        if self.last_modified == Some(modified) {
            return None;
        }
        self.last_modified = Some(modified);
        match read_plain(path) {
            Ok(text) => {
                tracing::info!(path = %path.display(), "controls: reloaded after edit");
                Some(Bindings::parse(&text))
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "controls: the edit was not read");
                None
            }
        }
    }
}

/// Reads the file, writing the template when there is none.
pub(super) fn load() -> Bindings {
    match path() {
        Some(path) => load_from(&path, support_folder),
        None => Bindings::default(),
    }
}

/// [`load`] for a path. Where there is no file to read, the keys of a new one hold, whether it can be made or not.
fn load_from(path: &Path, support: impl FnOnce() -> Result<PathBuf, String>) -> Bindings {
    let error = match read_plain(path) {
        Ok(text) => {
            tracing::info!(path = %path.display(), "controls: read");
            return Bindings::parse(&text);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            match support().and_then(|folder| make(path, &folder)) {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "controls: a new file was made");
                    return Bindings::parse(&Bindings::template(NEW));
                }
                Err(why) => format!("there is no file, and none was made: {why}"),
            }
        }
        Err(e) => e.to_string(),
    };
    if is_news(&error) {
        let layout = NEW.name();
        tracing::warn!(path = %path.display(), error, layout, "controls: not read, the layout's own keys hold");
    }
    Bindings::parse(&Bindings::template(NEW))
}

#[test]
fn controller_mapping_is_simultaneous_and_independent_of_keys() {
    use super::{A, B, LEFT_SHOULDER, MENU, RIGHT_STICK};
    let map = Bindings::parse("pad_a = B\npad_b = a\npad_lb = none\npad_menu = typo\nmove_up = I");
    assert_eq!(map.remap(A | LEFT_SHOULDER | MENU), B | MENU);
    assert_eq!(map.remap(B | RIGHT_STICK), A | RIGHT_STICK);
    assert!(map.held("move_up", b"I"));
    assert_eq!(Bindings::default().remap(0x3fff), 0x3fff);
}

#[test]
fn the_classic_layout_is_the_fixed_table() {
    use super::{
        A, B, FALLBACK_BUTTONS, LEFT_SHOULDER, LEFT_STICK, MENU, RIGHT_SHOULDER, RIGHT_STICK, VIEW,
        X, Y,
    };
    let map = Bindings::default();
    assert_eq!(map.layout, Layout::Classic);
    let action = |bit| match bit {
        MENU => "menu",
        VIEW => "view",
        A => "confirm",
        B => "cancel",
        X => "jump",
        Y => "enter_vehicle",
        LEFT_SHOULDER => "weapon_wheel",
        RIGHT_SHOULDER => "cover",
        LEFT_STICK => "crouch",
        RIGHT_STICK => "look_behind",
        super::UP => "dpad_up",
        super::DOWN => "dpad_down",
        super::LEFT => "dpad_left",
        super::RIGHT => "dpad_right",
        _ => unreachable!(),
    };
    for (vk, bit) in FALLBACK_BUTTONS {
        assert!(
            map.keys(action(bit)).contains(&vk),
            "{vk:#x} for {}",
            action(bit)
        );
    }
    assert_eq!(map.keys("aim_key"), [b'Z', 0x01]);
    assert_eq!(map.keys("shoot_key"), [b'C', 0x02]);
    assert!(map.keys("sprint").is_empty());
    assert_eq!(map.option("title_modes"), 0.0);
    assert_eq!(map.option("wheel_shoulders"), 1.0);
    assert_eq!(map.option("mouse_camera"), 0.0);
    // Every action of one layout is an action of the other.
    let names = |layout| actions(layout).map(|(name, _)| name).collect::<Vec<_>>();
    assert_eq!(names(Layout::Classic), names(Layout::Pc));
}

#[test]
fn a_layout_line_picks_the_defaults_and_the_files_lines_go_over_them() {
    let map =
        Bindings::parse("; mine\r\nlayout = PC ; as before\r\njump = X\r\nsensitivity = 2\r\n");
    assert_eq!(map.layout, Layout::Pc);
    assert_eq!(map.keys("sprint"), [0x20]);
    assert_eq!(map.keys("jump"), [b'X']);
    assert_eq!(map.keys("cover"), [b'Q', 0x06]);
    assert_eq!(
        (map.option("sensitivity"), map.option("title_modes")),
        (2.0, 1.0)
    );
    assert_eq!(Bindings::parse("layout = other").layout, Layout::Classic);
    // The first text reads back as the layout it was written for, with nothing else set.
    for layout in [Layout::Classic, Layout::Pc] {
        let text = Bindings::template(layout);
        let read = Bindings::parse(&text);
        assert_eq!(read.layout, layout);
        assert_eq!(
            text.lines()
                .filter(|line| !line.starts_with(';') && !line.is_empty())
                .count(),
            1
        );
        assert_eq!(
            read.keys("confirm"),
            Bindings::parse(&format!("layout = {}", layout.name())).keys("confirm")
        );
    }
}

/// What [`load_from`] gives for `path` with the data folder `data`; `None` if it still reads after 5 s.
#[cfg(test)]
fn loaded(path: &Path, data: &Path) -> Option<Bindings> {
    let (path, data) = (path.to_owned(), data.to_owned());
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tell.send(load_from(&path, || Ok(data)));
    });
    told.recv_timeout(std::time::Duration::from_secs(5)).ok()
}

/// A folder with the data folder `data` in it, and a name there where nothing is.
#[cfg(test)]
fn folders() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let file = data.join("controls.txt");
    (root, data, file)
}

#[test]
fn a_new_file_is_for_the_pc_layout_which_holds_at_once() {
    let (_root, data, file) = folders();
    for _ in 0..2 {
        // First made, then read.
        let read = loaded(&file, &data).unwrap();
        assert_eq!(read.layout, Layout::Pc);
        assert_eq!(read.keys("sprint"), [0x20]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, Bindings::template(Layout::Pc));
    }
}

#[test]
fn a_file_is_made_only_in_the_data_folder_and_never_over_another() {
    let (root, data, file) = folders();
    let root = root.path();
    std::fs::create_dir(data.join("saves")).unwrap();
    for elsewhere in [
        root.join("controls.txt"),
        data.join("../controls.txt"),
        data.join("saves/controls.txt"),
        root.join("new/folder/controls.txt"),
        data.join("new/controls.txt"),
    ] {
        let read = loaded(&elsewhere, &data).unwrap();
        assert!(!elsewhere.exists(), "{}", elsewhere.display());
        // The keys of a new file hold all the same.
        assert_eq!(read.layout, Layout::Pc);
    }
    assert!(!root.join("new").exists() && !data.join("new").exists());
    assert!(make(&data.join(".."), &data).is_err());
    // A file that is there is read wherever it lies, and stays as it is.
    for there in [root.join("mine.txt"), file.clone()] {
        std::fs::write(&there, "layout = classic\njump = Q\n").unwrap();
        let read = loaded(&there, &data).unwrap();
        assert_eq!(
            (read.layout, read.keys("jump")),
            (Layout::Classic, &b"Q"[..])
        );
        assert!(make(&there, there.parent().unwrap()).is_err());
        let text = std::fs::read_to_string(&there).unwrap();
        assert_eq!(text, "layout = classic\njump = Q\n");
    }
    // The data folder may be named through a link, or the file through another name of that folder.
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&data, root.join("link")).unwrap();
    loaded(&root.join("link/controls.txt"), &data).unwrap();
    assert!(file.is_file());
}

#[test]
fn a_link_is_read_through_but_no_file_is_made_through_one() {
    use std::os::unix::fs::symlink;
    let (root, data, file) = folders();
    let (target, nowhere) = (
        root.path().join("target.txt"),
        root.path().join("nowhere.txt"),
    );
    std::fs::write(&target, "jump = Q\n").unwrap();
    symlink(&target, &file).unwrap();
    assert_eq!(loaded(&file, &data).unwrap().keys("jump"), b"Q");
    std::fs::remove_file(&file).unwrap();
    symlink(&nowhere, &file).unwrap();
    let read = loaded(&file, &data).unwrap();
    assert!(!nowhere.exists() && file.is_symlink());
    assert_eq!(read.layout, Layout::Pc);
}

#[test]
fn only_a_plain_file_is_read() {
    let (_root, data, _) = folders();
    let (pipe, socket) = (data.join("pipe"), data.join("socket"));
    let made = std::process::Command::new("/usr/bin/mkfifo")
        .arg(&pipe)
        .status();
    assert!(made.unwrap().success());
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::os::unix::fs::symlink("/dev/null", data.join("link")).unwrap();
    for (what, path) in [
        ("pipe", pipe),
        ("folder", data.clone()),
        ("socket", socket),
        // A device that ends, so that a mistake here does not fill the memory.
        ("device", PathBuf::from("/dev/null")),
        ("link to a device", data.join("link")),
    ] {
        let read = loaded(&path, &data).unwrap_or_else(|| panic!("the {what} holds up the start"));
        assert_eq!(read.layout, Layout::Pc, "{what}");
        let said = read_plain(&path).unwrap_err().to_string();
        assert_eq!(said, "not a plain file", "{what}");
    }
}

#[test]
fn a_file_over_the_limit_or_without_text_is_not_read() {
    let (_root, data, file) = folders();
    let line = "layout = classic\njump = Q\n";
    let most = usize::try_from(MOST_BYTES).unwrap();
    let full = format!("{line}{}", ";".repeat(most - line.len()));
    std::fs::write(&file, &full).unwrap();
    assert_eq!(loaded(&file, &data).unwrap().keys("jump"), b"Q");
    for bytes in [
        format!("{full};").into_bytes(),
        [line.as_bytes(), &[0xFF]].concat(),
    ] {
        std::fs::write(&file, &bytes).unwrap();
        let read = loaded(&file, &data).unwrap();
        assert_eq!((read.layout, read.keys("jump")), (Layout::Pc, &b"B"[..]));
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn an_edit_is_taken_up_and_one_that_cannot_be_read_leaves_the_keys() {
    let (_root, _data, file) = folders();
    std::fs::write(&file, "jump = Q\n").unwrap();
    let mut watcher = Watcher::of(Some(file.clone()));
    let mut look = || {
        watcher.last_check -= std::time::Duration::from_secs(1);
        // The file's time may have gone on by less than the disk notes.
        watcher.last_modified = watcher
            .last_modified
            .map(|t| t - std::time::Duration::from_secs(1));
        watcher.poll()
    };
    assert_eq!(look().unwrap().keys("jump"), b"Q");
    std::fs::write(&file, "jump = E\n").unwrap();
    assert_eq!(look().unwrap().keys("jump"), b"E");
    std::fs::write(&file, ";".repeat(usize::try_from(MOST_BYTES).unwrap() + 1)).unwrap();
    assert!(look().is_none());
    std::fs::remove_file(&file).unwrap();
    assert!(look().is_none());
    std::fs::create_dir(&file).unwrap();
    assert!(look().is_none());
}

/// The whole way from the switches, in a program of its own, as the switches are the process's.
#[test]
fn the_switch_makes_a_file_in_the_data_folder_and_not_in_the_cache() {
    use baremetal_core::switches::{CACHE_DIR, CONFIG, CONTROLS_FILE, DATA_DIR};
    const INSIDE: &str = "CONTROLS_TEST_CHILD";
    if std::env::var_os(INSIDE).is_some() {
        return println!("layout={}", load().layout.name());
    }
    let (root, data, file) = folders();
    let cache = root.path().join("cache");
    std::fs::create_dir(&cache).unwrap();
    for (path, made) in [(cache.join("controls.txt"), false), (file, true)] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg(concat!(
                "modules::gameinput::bind::",
                "the_switch_makes_a_file_in_the_data_folder_and_not_in_the_cache"
            ))
            .env(INSIDE, "1")
            .env(CONTROLS_FILE.name, &path)
            .env(DATA_DIR.name, &data)
            .env(CACHE_DIR.name, &cache)
            .env_remove(CONFIG.name)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(said.contains("layout=pc"), "{said}");
        assert_eq!(path.exists(), made, "{}", path.display());
    }
}
