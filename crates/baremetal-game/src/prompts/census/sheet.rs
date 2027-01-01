//! A sheet of every key cap as an SVG picture: our own drawing and a font of the Mac, nothing of the title.

use std::collections::HashMap;

use baremetal_formats::gfx::{Contour, Edge};

use super::super::font::Fonts;
use super::super::mouse_icons::reverse_point_contour;
use super::super::{CELL_TWIPS, cap, key_label, label};

/// The caps in a row, and the room of one, in twips as in an icon's cell.
const COLUMNS: usize = 16;
const ROOM_TWIPS: [usize; 2] = [1500, 1900];
/// Twips to a pixel of the sheet, as in the title's movies.
const TWIPS_A_PIXEL: f64 = 20.0;
/// The room above a panel, for its title, in pixels.
const TITLE_PIXELS: f64 = 40.0;

/// One drawing of all caps.
struct Panel {
    title: &'static str,
    rule: &'static str,
    /// The letter is a hole in the cap, as where an icon has too few shapes for both.
    cut_out: bool,
    scale: f64,
}

/// A renderer may fill by direction or by turns, and the two agree only on clean letters. A cut-out letter also needs
/// its direction to be right, or it is not there. The small panel is a guess at a prompt's size on a 1080p screen: a
/// button picture of the title is some 32 pixels at 1440p.
const PANELS: [Panel; 4] = [
    Panel {
        title: "filled by direction (nonzero)",
        rule: "nonzero",
        cut_out: false,
        scale: 1.0,
    },
    Panel {
        title: "filled by turns (even-odd)",
        rule: "evenodd",
        cut_out: false,
        scale: 1.0,
    },
    Panel {
        title: "letters cut out of the cap (nonzero)",
        rule: "nonzero",
        cut_out: true,
        scale: 1.0,
    },
    Panel {
        title: "about the size on a 1080p screen",
        rule: "nonzero",
        cut_out: false,
        scale: 0.4,
    },
];

/// What the sheet shows: the label of every key, then the signs and the accented Latin letters a keyboard may print.
pub(super) fn labels() -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    let keys = (0..=u8::MAX).filter_map(key_label).map(str::to_owned);
    let signs = ('!'..='~').filter(char::is_ascii_punctuation);
    let letters = ('\u{C0}'..='\u{17F}').filter(|letter| letter.is_alphabetic());
    for label in keys.chain(signs.chain(letters).map(String::from)) {
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels
}

/// The sheet, and the labels that could not be drawn: those are empty red caps.
#[must_use]
pub fn key_cap_sheet() -> (String, Vec<String>) {
    let fonts = Fonts::open();
    let drawn: Vec<(String, Option<Vec<Contour>>)> = labels()
        .into_iter()
        .map(|text| {
            let glyphs: HashMap<_, _> = text
                .chars()
                .filter_map(|letter| Some((letter, fonts.glyph(letter)?)))
                .collect();
            let contours = label(&[text.as_str()], &glyphs);
            (text, contours)
        })
        .collect();
    let rows = drawn.len().div_ceil(COLUMNS);
    let pixels = |twips: usize| twips as f64 / TWIPS_A_PIXEL;
    let (width, height) = (
        pixels(COLUMNS * ROOM_TWIPS[0]),
        pixels(rows * ROOM_TWIPS[1]),
    );

    let (mut panels, mut top) = (String::new(), 0.0);
    for panel in &PANELS {
        let scale = panel.scale / TWIPS_A_PIXEL;
        let caps: String = drawn
            .iter()
            .enumerate()
            .map(|(index, (text, contours))| {
                let [x, y] = [index % COLUMNS, index / COLUMNS];
                let at = format!("{} {}", x * ROOM_TWIPS[0], y * ROOM_TWIPS[1]);
                format!(
                    "<g transform=\"translate({at})\">{}{}</g>\n",
                    one_cap(contours.as_deref(), panel),
                    caption(text)
                )
            })
            .collect();
        panels += &format!(
            "<text x=\"10\" y=\"{}\" font-size=\"20\">{}</text>\n\
             <g transform=\"translate(0 {}) scale({scale})\">\n{caps}</g>\n",
            top + TITLE_PIXELS * 0.7,
            panel.title,
            top + TITLE_PIXELS,
        );
        top += TITLE_PIXELS + height * panel.scale;
    }
    let sheet = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{top}\" font-family=\"sans-serif\">\n\
         <rect width=\"100%\" height=\"100%\" fill=\"#9a9a9a\"/>\n{panels}</svg>\n"
    );
    let missing = drawn.into_iter().filter(|(_, contours)| contours.is_none());
    (sheet, missing.map(|(text, _)| text).collect())
}

/// The cap with its label's `contours`, in the cell.
fn one_cap(contours: Option<&[Contour]>, panel: &Panel) -> String {
    let path = |fill: &str, contours: &[Contour]| {
        let (rule, data) = (panel.rule, path_data(contours));
        format!("<path fill=\"{fill}\" fill-rule=\"{rule}\" d=\"{data}\"/>")
    };
    match contours {
        None => path("#d02020", &[cap()]),
        Some(contours) if panel.cut_out => {
            let holes = contours.iter().map(reverse_point_contour);
            path(
                "#ffffff",
                &std::iter::once(cap()).chain(holes).collect::<Vec<_>>(),
            )
        }
        Some(contours) => path("#ffffff", &[cap()]) + &path("#000000", contours),
    }
}

/// The label in the viewer's own font under the cap, to compare. Written by number: it may be a sign of SVG's own.
fn caption(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|letter| format!("&#{};", u32::from(letter)))
        .collect();
    let (x, y) = (CELL_TWIPS / 2, CELL_TWIPS + 260);
    format!("<text x=\"{x}\" y=\"{y}\" font-size=\"300\" text-anchor=\"middle\">{text}</text>")
}

fn path_data(contours: &[Contour]) -> String {
    let edge = |edge: &Edge| match *edge {
        Edge::Line(to) => format!("L{} {}", to.x, to.y),
        Edge::Curve { control, to } => format!("Q{} {} {} {}", control.x, control.y, to.x, to.y),
    };
    let contour = |contour: &Contour| {
        let edges: String = contour.edges.iter().map(edge).collect();
        format!("M{} {}{edges}Z", contour.start.x, contour.start.y)
    };
    contours.iter().map(contour).collect()
}

#[cfg(test)]
mod tests {
    use super::{PANELS, key_cap_sheet, labels};

    #[test]
    fn the_sheet_has_every_cap_in_every_panel_and_none_empty() {
        let (sheet, missing) = key_cap_sheet();
        let caps = labels().len();

        assert_eq!(missing, [""; 0]);
        // A cap and its letter, or both in one where the letter is cut out.
        assert_eq!(
            sheet.matches("<path ").count(),
            PANELS
                .iter()
                .map(|p| if p.cut_out { caps } else { 2 * caps })
                .sum::<usize>()
        );
        for label in ["W", "Shift", "\u{21B5}", "1", "+", "\u{FD}"] {
            assert!(labels().iter().any(|l| l == label), "{label}");
        }
        assert!(sheet.is_ascii() && sheet.ends_with("</svg>\n"));
    }
}
