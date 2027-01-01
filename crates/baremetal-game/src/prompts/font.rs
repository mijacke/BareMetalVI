//! Glyph outlines from the Mac's fonts, for the key caps' labels. It reads outlines through
//! Core Text and draws nothing.
//!
//! Stands where the Windows GDI reader of the projects this was ported from stood (see
//! NOTICE.md): the same `Fonts` and `Glyph`, another source of outlines.
//!
//! Origin of the interface: WinMac, by way of the Silvex engine; changed here in December 2026 and January 2027
//! (see NOTICE.md).

use std::ffi::c_void;

use baremetal_formats::gfx::{Contour, Edge};

use super::{EmPoint, Glyph, census};

/// The faces asked for, by PostScript name, in order: a heavy face for letters, like the letters of
/// the title's own button pictures, and one for the arrows and the signs of Enter and Backspace
/// (Arial's arrows are half as thick, and Menlo's Backspace fills up when it is small); then faces
/// that have what these lack. All ship with macOS.
const FACES: [&str; 6] = [
    "HelveticaNeue-Bold",
    "LucidaGrande-Bold",
    "Arial-BoldMT",
    "AppleSymbols",
    "ArialUnicodeMS",
    "Menlo-Bold",
];
/// The size outlines are taken at.
const EM_POINTS: f64 = 1024.0;
/// The glyph Core Text gives a character the font lacks.
const MISSING_GLYPH: u16 = 0;
/// The straight lines a curve is taken as when a letter's directions are checked; nothing is drawn with them.
const CURVE_LINES: u32 = 4;
/// How far beside a line its two sides are looked at, and the shortest line that is, in ems. A font's own grid is
/// 2048 steps to the em at the finest.
const BESIDE_EMS: f64 = 1e-5;
const SHORTEST_LINE_EMS: f64 = 1e-4;
const UTF8: u32 = 0x0800_0100;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
struct PathElement {
    kind: i32,
    points: *const CgPoint,
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTFontCreateWithName(name: *const c_void, size: f64, matrix: *const c_void)
    -> *const c_void;
    fn CTFontCopyPostScriptName(font: *const c_void) -> *const c_void;
    fn CTFontGetGlyphsForCharacters(
        font: *const c_void,
        characters: *const u16,
        glyphs: *mut u16,
        count: isize,
    ) -> bool;
    fn CTFontCreatePathForGlyph(
        font: *const c_void,
        glyph: u16,
        matrix: *const c_void,
    ) -> *const c_void;
    fn CTFontGetAdvancesForGlyphs(
        font: *const c_void,
        orientation: u32,
        glyphs: *const u16,
        advances: *mut CgPoint,
        count: isize,
    ) -> f64;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPathApply(
        path: *const c_void,
        info: *mut c_void,
        each: unsafe extern "C" fn(*mut c_void, *const PathElement),
    );
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        external: u8,
    ) -> *const c_void;
    fn CFEqual(a: *const c_void, b: *const c_void) -> u8;
    fn CFRelease(object: *const c_void);
}

/// An object of Core Foundation that is released when dropped.
struct Owned(*const c_void);

impl Owned {
    fn new(object: *const c_void) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }

    fn text(text: &str) -> Option<Self> {
        // SAFETY: the bytes and their length; the string copies them.
        Self::new(unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                text.as_ptr(),
                text.len() as isize,
                UTF8,
                0,
            )
        })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: ours, and not used after this.
        unsafe { CFRelease(self.0) }
    }
}

/// The faces labels are drawn with, those the Mac has, in the order asked for.
pub(super) struct Fonts(Vec<Owned>);

// SAFETY: a Core Text font is immutable and may be used from any thread.
unsafe impl Send for Fonts {}
// SAFETY: as above.
unsafe impl Sync for Fonts {}

impl Fonts {
    pub(super) fn open() -> Self {
        Self(FACES.iter().filter_map(|face| open(face)).collect())
    }

    /// The character's outline, from the first face that has one the title's shapes can show
    /// ([`wound`]). Without any the census counts it, and its icons keep the title's pictures.
    pub(super) fn glyph(&self, character: char) -> Option<Glyph> {
        let found = self.0.iter().find_map(|font| glyph(font, character));
        if found.is_none() {
            census::letter_missing(character);
        }
        found
    }
}

/// The face of that name; `None` when the Mac lacks it and Core Text gave another in its place.
fn open(face: &str) -> Option<Owned> {
    let name = Owned::text(face)?;
    // SAFETY: a string of ours; no matrix.
    let font = Owned::new(unsafe { CTFontCreateWithName(name.0, EM_POINTS, std::ptr::null()) })?;
    // SAFETY: the font just made.
    let got = Owned::new(unsafe { CTFontCopyPostScriptName(font.0) })?;
    // SAFETY: two strings of ours.
    (unsafe { CFEqual(got.0, name.0) } != 0).then_some(font)
}

/// The character's outline; `None` when the font has no glyph for it, or one that [`wound`] refuses.
fn glyph(font: &Owned, character: char) -> Option<Glyph> {
    let (path, advance_ems) = path(font, character)?;
    let mut steps = Vec::new();
    // SAFETY: `each` gets `steps` back and reads each element's points while the path lives.
    unsafe { CGPathApply(path.0, (&raw mut steps).cast(), each) };
    Some(Glyph {
        contours: wound(contours(&steps)?)?,
        advance_ems,
    })
}

/// The character's path at [`EM_POINTS`], and its advance in ems; `None` when the font has no glyph for it.
fn path(font: &Owned, character: char) -> Option<(Owned, f64)> {
    let mut units = [0u16; 2];
    let [unit] = *character.encode_utf16(&mut units) else {
        return None;
    };
    let mut index = MISSING_GLYPH;
    // SAFETY: one UTF-16 unit in and one glyph out.
    let found = unsafe { CTFontGetGlyphsForCharacters(font.0, &raw const unit, &raw mut index, 1) };
    if !found || index == MISSING_GLYPH {
        return None;
    }
    // SAFETY: a glyph of this font; no matrix. A glyph without an outline (a space) has no path.
    let path = Owned::new(unsafe { CTFontCreatePathForGlyph(font.0, index, std::ptr::null()) })?;
    // SAFETY: one glyph in, its total advance out; no array of advances asked for.
    let advance =
        unsafe { CTFontGetAdvancesForGlyphs(font.0, 0, &raw const index, std::ptr::null_mut(), 1) };
    Some((path, advance / EM_POINTS))
}

/// A step of a path, its points in ems.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Move(EmPoint),
    Line(EmPoint),
    Curve(EmPoint, EmPoint),
    Cubic(EmPoint, EmPoint, EmPoint),
    Close,
}

unsafe extern "C" fn each(steps: *mut c_void, element: *const PathElement) {
    // SAFETY: the vector `glyph` passed, and an element with as many points as its kind has.
    unsafe {
        let steps = &mut *steps.cast::<Vec<Step>>();
        let point = |i: usize| {
            let p = *(*element).points.add(i);
            [p.x / EM_POINTS, p.y / EM_POINTS]
        };
        steps.push(match (*element).kind {
            0 => Step::Move(point(0)),
            1 => Step::Line(point(0)),
            2 => Step::Curve(point(0), point(1)),
            3 => Step::Cubic(point(0), point(1), point(2)),
            _ => Step::Close,
        });
    }
}

/// The contours of a path, each closed back to its start. The UI movie's shapes have lines and
/// curves of one control point, so a curve of two (a PostScript face's) becomes two of one,
/// split at its middle: close enough at a label's size.
fn contours(steps: &[Step]) -> Option<Vec<Contour<EmPoint>>> {
    let mid = |a: EmPoint, b: EmPoint| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
    let mut found: Vec<Contour<EmPoint>> = Vec::new();
    let mut open = false;
    let mut at = [0.0, 0.0];
    for &step in steps {
        if let Step::Move(start) = step {
            found.push(Contour {
                start,
                edges: Vec::new(),
            });
            (open, at) = (true, start);
            continue;
        }
        let contour = found.last_mut().filter(|_| open)?;
        match step {
            Step::Line(to) => contour.edges.push(Edge::Line(to)),
            Step::Curve(control, to) => contour.edges.push(Edge::Curve { control, to }),
            Step::Cubic(c1, c2, to) => {
                // de Casteljau at one half, each half's control where its two tangents meet.
                let (a, b, c) = (mid(at, c1), mid(c1, c2), mid(c2, to));
                let (d, e) = (mid(a, b), mid(b, c));
                let middle = mid(d, e);
                let lerp = |p: EmPoint, q: EmPoint, t: f64| {
                    [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]
                };
                contour.edges.push(Edge::Curve {
                    control: mid(lerp(at, a, 1.5), lerp(middle, d, 1.5)),
                    to: middle,
                });
                contour.edges.push(Edge::Curve {
                    control: mid(lerp(middle, e, 1.5), lerp(to, c, 1.5)),
                    to,
                });
            }
            Step::Close | Step::Move(_) => {
                if at != contour.start {
                    contour.edges.push(Edge::Line(contour.start));
                }
                (open, at) = (false, contour.start);
                continue;
            }
        }
        at = contour.edges.last().map_or(at, |edge| edge.points()[1]);
    }
    // A contour the path left open is closed too.
    if let Some(contour) = found.last_mut().filter(|_| open) {
        if at != contour.start {
            contour.edges.push(Edge::Line(contour.start));
        }
    }
    found.retain(|contour| !contour.edges.is_empty());
    Some(found)
}

/// `contours` as the title's shapes want them, outer ones clockwise and holes the other way
/// ([`baremetal_formats::gfx::shape`]). One face has letters that run either way round; the largest contour is an
/// outer one, so it tells which. `None` when there are none, or when they do not
/// [fill one way](fills_one_way) even so, as in a letter whose accent is laid over it: a renderer could leave out
/// the part drawn twice.
///
/// Here y is up. It turns over on the way into a shape, which mirrors the numbers and not the picture: what runs
/// clockwise to the eye stays so.
fn wound(contours: Vec<Contour<EmPoint>>) -> Option<Vec<Contour<EmPoint>>> {
    let largest = contours
        .iter()
        .map(area)
        .max_by(|a, b| a.abs().total_cmp(&b.abs()));
    let contours = if largest.is_some_and(|area| area > 0.0) {
        contours.iter().map(reversed).collect()
    } else {
        contours
    };
    (!contours.is_empty() && fills_one_way(&contours)).then_some(contours)
}

/// `contour` run the other way round.
fn reversed(contour: &Contour<EmPoint>) -> Contour<EmPoint> {
    let ends = contour.edges.iter().map(|edge| edge.points()[1]);
    let starts: Vec<EmPoint> = std::iter::once(contour.start).chain(ends).collect();
    let edges = contour.edges.iter().zip(&starts).rev();
    Contour {
        start: starts.last().copied().unwrap_or(contour.start),
        edges: edges
            .map(|(edge, &to)| match *edge {
                Edge::Line(_) => Edge::Line(to),
                Edge::Curve { control, .. } => Edge::Curve { control, to },
            })
            .collect(),
    }
}

/// A straight piece of a contour, from its first point to its second.
type Line = [EmPoint; 2];

/// The contour as straight lines, without those of no length.
fn lines(contour: &Contour<EmPoint>) -> Vec<Line> {
    let mut found = Vec::new();
    let mut from = contour.start;
    for edge in &contour.edges {
        let (control, to, parts) = match *edge {
            Edge::Line(to) => (to, to, 1),
            Edge::Curve { control, to } => (control, to, CURVE_LINES),
        };
        let start = from;
        for part in 1..=parts {
            let next = if part == parts {
                to
            } else {
                let t = f64::from(part) / f64::from(parts);
                let at = |axis: usize| {
                    (1.0 - t).powi(2) * start[axis]
                        + 2.0 * t * (1.0 - t) * control[axis]
                        + t * t * to[axis]
                };
                [at(0), at(1)]
            };
            if next != from {
                found.push([from, next]);
            }
            from = next;
        }
    }
    found
}

/// The area inside the contour: below zero when it runs clockwise, as y is up.
fn area(contour: &Contour<EmPoint>) -> f64 {
    lines(contour)
        .iter()
        .map(|[a, b]| (a[0] * b[1] - b[0] * a[1]) / 2.0)
        .sum()
}

/// How often `lines` run round `at`, clockwise ones counted below zero.
fn turns(lines: &[Line], at: EmPoint) -> i32 {
    lines
        .iter()
        .filter(|[a, b]| (a[1] <= at[1]) != (b[1] <= at[1]))
        .filter(|[a, b]| a[0] + (at[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) > at[0])
        .map(|[a, b]| if b[1] > a[1] { 1 } else { -1 })
        .sum()
}

/// Whether every rule a renderer may fill by gives one picture of `contours`: no line crosses another, and each has
/// ink on its right side and none on its left, where no other contour adds to it.
fn fills_one_way(contours: &[Contour<EmPoint>]) -> bool {
    let lines: Vec<Line> = contours.iter().flat_map(lines).collect();
    // Which side of the line from `a` to `b` a point is on, by its sign.
    let side =
        |[a, b]: Line, p: EmPoint| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let apart = |one: Line, other: Line| side(one, other[0]) * side(one, other[1]) >= 0.0;
    let crossed = lines.iter().enumerate().any(|(index, &one)| {
        lines[index + 1..]
            .iter()
            .any(|&other| !apart(one, other) && !apart(other, one))
    });
    !crossed
        && lines.iter().all(|[a, b]| {
            let (x, y) = (b[0] - a[0], b[1] - a[1]);
            let length = x.hypot(y);
            let beside = |by: f64| {
                [
                    (a[0] + b[0]) / 2.0 - y / length * by,
                    (a[1] + b[1]) / 2.0 + x / length * by,
                ]
            };
            length < SHORTEST_LINE_EMS
                || (turns(&lines, beside(BESIDE_EMS)) == 0
                    && turns(&lines, beside(-BESIDE_EMS)) == -1)
        })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::c_void;

    use baremetal_core::pad::fallback_key;
    use baremetal_formats::gfx::{Contour, Edge, Point};

    use super::super::{EmPoint, Glyph, ICONS, cap, key_label, label};
    use super::{
        CgPoint, EM_POINTS, Fonts, Line, Step, area, contours, fills_one_way, lines, path,
        reversed, turns, wound,
    };

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPathContainsPoint(
            path: *const c_void,
            matrix: *const c_void,
            point: CgPoint,
            even_odd: bool,
        ) -> bool;
    }

    /// The label of every key, so each one of the PC layout.
    fn labels() -> impl Iterator<Item = &'static str> {
        (0..=u8::MAX).filter_map(key_label)
    }

    /// Above zero for a contour that runs clockwise on the screen, where y is down.
    fn turning(contour: &Contour) -> i64 {
        let ends = contour.edges.iter().map(|edge| edge.points()[1]);
        let points: Vec<Point> = std::iter::once(contour.start).chain(ends).collect();
        points
            .windows(2)
            .map(|p| i64::from(p[0].x) * i64::from(p[1].y) - i64::from(p[1].x) * i64::from(p[0].y))
            .sum()
    }

    /// The contours of a label as it is drawn into an icon, each with how many others it lies in.
    fn drawn(fonts: &Fonts, text: &str) -> Vec<(Contour, usize)> {
        let glyphs: HashMap<char, Glyph> = text
            .chars()
            .map(|letter| (letter, fonts.glyph(letter).unwrap()))
            .collect();
        let contours = label(&[text], &glyphs).unwrap();
        let exact = |p: Point| [f64::from(p.x), f64::from(p.y)];
        let depth = |index: usize| {
            let start = exact(contours[index].start);
            let around = |other: &Contour| turns(&lines(&other.map(exact)), start) != 0;
            let others = contours.iter().enumerate().filter(|(i, _)| *i != index);
            others.filter(|(_, other)| around(other)).count()
        };
        let depths: Vec<usize> = (0..contours.len()).map(depth).collect();
        contours.into_iter().zip(depths).collect()
    }

    #[test]
    fn every_labels_outer_lines_run_as_the_cap_does_and_its_holes_the_other_way() {
        let fonts = Fonts::open();
        assert!(turning(&cap()) > 0);
        for text in labels() {
            let contours = drawn(&fonts, text);
            for (contour, depth) in &contours {
                assert_eq!(turning(contour) > 0, depth % 2 == 0, "{text}");
            }
            // The letters of one label do not touch each other, and rounding to twips spoils none.
            let up = |p: Point| [f64::from(p.x), -f64::from(p.y)];
            let whole: Vec<_> = contours.iter().map(|(c, _)| c.map(up)).collect();
            assert!(fills_one_way(&whole), "{text}");
        }
    }

    #[test]
    fn the_letters_with_holes_have_them() {
        let fonts = Fonts::open();
        for (text, outer, holes) in [
            ("O", 1, 1),
            ("A", 1, 1),
            ("B", 1, 2),
            ("D", 1, 1),
            ("R", 1, 1),
            ("P", 1, 1),
            ("Q", 1, 1),
            ("W", 1, 0),
            ("8", 1, 2),
            ("Tab", 3, 2),
            ("Caps", 4, 2),
            ("PgUp", 4, 3),
        ] {
            let runs = |clockwise: bool| {
                let contours = drawn(&fonts, text);
                contours
                    .iter()
                    .filter(|(contour, _)| (turning(contour) > 0) == clockwise)
                    .count()
            };
            assert_eq!((runs(true), runs(false)), (outer, holes), "{text}");
        }
    }

    /// Whether `at` is within a two hundredth of an em of a line, where a curve drawn as lines may differ.
    fn at_an_edge(lines: &[Line], at: EmPoint) -> bool {
        lines.iter().any(|[a, b]| {
            let (x, y) = (b[0] - a[0], b[1] - a[1]);
            let along = ((at[0] - a[0]) * x + (at[1] - a[1]) * y) / (x * x + y * y);
            let along = along.clamp(0.0, 1.0);
            (a[0] + along * x - at[0]).hypot(a[1] + along * y - at[1]) < 0.005
        })
    }

    #[test]
    fn every_letter_a_keyboard_prints_has_ink_where_the_mac_has_it_by_every_rule() {
        let fonts = Fonts::open();
        // The labels, every sign and letter without an accent, and the Latin letters with one.
        let letters = labels()
            .flat_map(str::chars)
            .chain('!'..='~')
            .chain(('\u{C0}'..='\u{17F}').filter(|letter| letter.is_alphabetic()));
        for letter in letters {
            let code = u32::from(letter);
            let (font, glyph) = fonts
                .0
                .iter()
                .find_map(|font| Some((font, super::glyph(font, letter)?)))
                .unwrap_or_else(|| panic!("no font gives {code:#x}"));
            assert_eq!(fonts.glyph(letter), Some(glyph.clone()), "{code:#x}");
            let (path, _) = path(font, letter).unwrap();
            let lines: Vec<Line> = glyph.contours.iter().flat_map(lines).collect();
            let mut inked = 0;
            for step in 0..40 * 40 {
                let at = [
                    f64::from(step % 40) * 0.0377 - 0.2,
                    f64::from(step / 40) * 0.0377 - 0.4,
                ];
                let point = CgPoint {
                    x: at[0] * EM_POINTS,
                    y: at[1] * EM_POINTS,
                };
                // SAFETY: a path that lives; no matrix.
                let ink = unsafe { CGPathContainsPoint(path.0, std::ptr::null(), point, false) };
                // Once round and clockwise, or not at all: by direction, by turns and by either
                // direction alone that is the same ink.
                let ours = turns(&lines, at);
                assert!(
                    ours == -i32::from(ink) || at_an_edge(&lines, at),
                    "{code:#x} at {at:?}: {ours}, and the Mac {ink}"
                );
                inked += u32::from(ink);
            }
            assert!(inked > 0, "{code:#x}");
        }
    }

    /// How thick the ink of a label is on its cap, in twips, where a line crosses it at `share` of its width (or of
    /// its height, for a level line).
    fn thickness(fonts: &Fonts, text: &str, share: f64, level: bool) -> f64 {
        let exact = |p: Point| [f64::from(p.x), f64::from(p.y)];
        let contours: Vec<_> = drawn(fonts, text)
            .iter()
            .map(|(c, _)| c.map(exact))
            .collect();
        let lines: Vec<Line> = contours.iter().flat_map(lines).collect();
        let bounds = |axis: usize| {
            let along = contours.iter().flat_map(Contour::points).map(|p| p[axis]);
            along.fold((f64::MAX, f64::MIN), |(low, high), at| {
                (low.min(at), high.max(at))
            })
        };
        let (fixed, along) = if level { (1, 0) } else { (0, 1) };
        let at = bounds(fixed).0 + share * (bounds(fixed).1 - bounds(fixed).0);
        let (low, high) = bounds(along);
        let step = (high - low) / 1000.0;
        let inked = (0..1000).filter(|&index| {
            let mut point = [at; 2];
            point[along] = low + (f64::from(index) + 0.5) * step;
            turns(&lines, point) != 0
        });
        inked.count() as f64 * step
    }

    #[test]
    fn an_arrow_is_no_hairline_beside_a_letter() {
        let fonts = Fonts::open();
        let stem = thickness(&fonts, "I", 0.5, true);
        // Each shaft near its tail.
        for (arrow, share, level) in [
            ("\u{2190}", 0.8, false),
            ("\u{2191}", 0.8, true),
            ("\u{2192}", 0.2, false),
            ("\u{2193}", 0.2, true),
        ] {
            let shaft = thickness(&fonts, arrow, share, level);
            assert!(shaft > 0.4 * stem, "{arrow}: {shaft} twips, a stem {stem}");
        }
    }

    /// A square with y up.
    fn square([left, bottom]: EmPoint, size: f64, clockwise: bool) -> Contour<EmPoint> {
        let (right, top) = (left + size, bottom + size);
        let found = Contour {
            start: [left, bottom],
            edges: [[left, top], [right, top], [right, bottom], [left, bottom]]
                .map(Edge::Line)
                .to_vec(),
        };
        if clockwise { found } else { reversed(&found) }
    }

    #[test]
    fn a_letter_that_runs_the_wrong_way_is_turned_round_with_its_holes() {
        let ring = |clockwise: bool| {
            vec![
                square([0.3, 0.3], 0.2, !clockwise),
                square([0.0, 0.0], 1.0, clockwise),
            ]
        };
        assert!(area(&square([0.0, 0.0], 1.0, true)) < 0.0);
        assert_eq!(wound(ring(false)), Some(ring(true)));
        assert_eq!(wound(ring(true)), Some(ring(true)));

        // A curve keeps its control point, and the contour still ends at its start.
        let half = Contour {
            start: [0.0, 0.0],
            edges: vec![
                Edge::Line([1.0, 0.0]),
                Edge::Curve {
                    control: [1.0, 1.0],
                    to: [0.5, 1.0],
                },
                Edge::Line([0.0, 0.0]),
            ],
        };
        assert_eq!(
            wound(vec![half]),
            Some(vec![Contour {
                start: [0.0, 0.0],
                edges: vec![
                    Edge::Line([0.5, 1.0]),
                    Edge::Curve {
                        control: [1.0, 1.0],
                        to: [1.0, 0.0],
                    },
                    Edge::Line([0.0, 0.0]),
                ],
            }])
        );
    }

    #[test]
    fn a_letter_that_could_lose_ink_is_refused() {
        let wide = |left: f64| Contour {
            start: [left, 0.0],
            edges: [
                [left, 1.0],
                [left + 2.0, 1.0],
                [left + 2.0, 0.0],
                [left, 0.0],
            ]
            .map(Edge::Line)
            .to_vec(),
        };
        let bow_tie = Contour {
            start: [0.0, 0.0],
            edges: [[1.0, 1.0], [1.0, 0.0], [0.0, 1.0], [0.0, 0.0]]
                .map(Edge::Line)
                .to_vec(),
        };
        for (what, contours) in [
            (
                "corners over each other",
                vec![square([0.0, 0.0], 1.0, true), square([0.7, 0.7], 1.0, true)],
            ),
            (
                "one in the other, the same way",
                vec![square([0.0, 0.0], 1.0, true), square([0.3, 0.3], 0.2, true)],
            ),
            (
                "two apart, one of them turned",
                vec![
                    square([0.0, 0.0], 1.0, true),
                    square([2.0, 0.0], 0.5, false),
                ],
            ),
            ("over each other along one line", vec![wide(0.0), wide(1.0)]),
            ("a line across itself", vec![bow_tie]),
            ("nothing", Vec::new()),
        ] {
            assert_eq!(wound(contours), None, "{what}");
        }
        let apart = vec![square([0.0, 0.0], 1.0, true), square([2.0, 0.0], 0.5, true)];
        assert_eq!(wound(apart.clone()), Some(apart));
    }

    #[test]
    fn the_signs_that_ran_the_right_way_stay_as_the_font_has_them() {
        let fonts = Fonts::open();
        for sign in "\u{2190}\u{2191}\u{2192}\u{2193}\u{21B5}\u{232B}".chars() {
            let first = fonts.0.iter().find_map(|font| {
                let (path, _) = path(font, sign)?;
                let mut steps = Vec::new();
                // SAFETY: `each` gets `steps` back, and the path lives.
                unsafe { super::CGPathApply(path.0, (&raw mut steps).cast(), super::each) };
                contours(&steps)
            });
            assert_eq!(
                fonts.glyph(sign).map(|glyph| glyph.contours),
                first,
                "{sign}"
            );
        }
    }

    #[test]
    fn the_host_font_has_every_nintendo_button_label() {
        let fonts = Fonts::open();
        for character in "BAYXLRZ+-".chars() {
            let glyph = fonts
                .glyph(character)
                .unwrap_or_else(|| panic!("{character}"));
            assert!(!glyph.contours.is_empty(), "{character}");
        }
    }

    #[test]
    fn the_host_font_outlines_every_label_character_within_its_advance() {
        let fonts = Fonts::open();
        let characters: Vec<char> = ICONS
            .iter()
            .flat_map(|(_, controls)| controls.iter())
            .filter_map(|&control| key_label(fallback_key(control)))
            .flat_map(str::chars)
            .collect();

        for character in characters {
            let glyph = fonts
                .glyph(character)
                .unwrap_or_else(|| panic!("{character}"));
            let advance = glyph.advance_ems;
            assert!(advance > 0.1 && advance < 1.5, "{character} {advance}");
            assert!(!glyph.contours.is_empty(), "{character}");
            // Ems, not the font's design units: the outline stays within the pen's advance and
            // about an em of height.
            for contour in &glyph.contours {
                for [x, y] in contour.points() {
                    assert!((-0.1..=advance + 0.1).contains(&x), "{character} x {x}");
                    assert!((-0.4..=1.2).contains(&y), "{character} y {y}");
                }
            }
        }
    }

    #[test]
    fn a_path_of_a_line_and_a_curve_is_closed_back_to_its_start() {
        let steps = [
            Step::Move([0.0, 0.0]),
            Step::Line([1.0, 0.0]),
            Step::Curve([1.0, 1.0], [0.5, 1.0]),
            Step::Close,
            Step::Move([2.0, 2.0]),
            Step::Line([3.0, 2.0]),
            Step::Line([2.0, 2.0]),
            Step::Close,
        ];
        assert_eq!(
            contours(&steps),
            Some(vec![
                Contour {
                    start: [0.0, 0.0],
                    edges: vec![
                        Edge::Line([1.0, 0.0]),
                        Edge::Curve {
                            control: [1.0, 1.0],
                            to: [0.5, 1.0]
                        },
                        Edge::Line([0.0, 0.0]),
                    ],
                },
                Contour {
                    start: [2.0, 2.0],
                    edges: vec![Edge::Line([3.0, 2.0]), Edge::Line([2.0, 2.0])]
                },
            ])
        );
    }

    #[test]
    fn a_curve_of_two_control_points_becomes_two_that_meet_at_its_middle() {
        // A quarter circle's usual cubic: its middle is on the circle within a thousandth.
        let k = 0.552_284_75;
        let steps = [
            Step::Move([1.0, 0.0]),
            Step::Cubic([1.0, k], [k, 1.0], [0.0, 1.0]),
            Step::Close,
        ];
        let found = contours(&steps).unwrap();
        let Edge::Curve { to, .. } = found[0].edges[0] else {
            panic!()
        };
        assert!((to[0].hypot(to[1]) - 1.0).abs() < 1e-3, "{to:?}");
        assert_eq!(found[0].edges.len(), 3);
    }

    #[test]
    fn a_step_before_any_start_is_refused() {
        assert_eq!(contours(&[Step::Line([1.0, 1.0])]), None);
    }
}
