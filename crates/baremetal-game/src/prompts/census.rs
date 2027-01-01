//! Counts of the title's prompt icons (#1243): which the icon movie has, which of them can be drawn anew and why the
//! others keep their gamepad picture, and which the title shows. The log then names every prompt that still shows a
//! gamepad button, and when it was first on screen. Numbers only, never a name or a byte of the movie.
//!
//! [`key_cap_sheet`] draws the key caps without the title, to look at their letters.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};

use baremetal_formats::gfx::{Change, Movie, Sprite};

use super::{ICON_CLASS, Style, controls, icon_number, read_icons, still_shapes, uses};

mod sheet;

pub use sheet::key_cap_sheet;

/// The most movies, icon numbers and letters kept and logged, far more than the title has.
const MOST_KEPT: usize = 256;
/// The highest icon number the hook can answer with a live class; it logs the lookups up to it itself.
const HIGHEST_LIVE: u32 = u64::BITS - 1;

/// Why an icon keeps the title's gamepad picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    /// Its picture changes over frames.
    Moves,
    /// One of its shapes is a mask over others.
    Masks,
    /// Two of its shapes are at one depth.
    SharesADepth,
    /// It is fewer than two shapes: no room for a cap and a label.
    FewShapes,
    /// A shape of it is drawn elsewhere too, or is not one shape of the movie.
    SharesAShape,
    /// Its class is not a sprite of the movie.
    NoSprite,
    /// The movie places something that is not read, so none of its icons is drawn.
    UnreadMovie,
    /// No gamepad control is known for its number.
    UnknownNumber,
    /// The drawing takes another class for its number, or its sprite for another number.
    TakenForAnother,
    /// No key look drew it: its control has no key in any, or a letter without an outline.
    LeftByEveryKeyLook,
    /// No icon movie read so far has its number.
    NotInTheMovie,
}

/// An icon of a movie.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Icon {
    /// Whether a gamepad control is known for its number.
    known: bool,
    /// Whether it is one still picture without a mask.
    still: bool,
    /// The different shapes it places.
    shapes: BTreeSet<u16>,
    /// Why it keeps its picture; `None` when it can be drawn anew.
    why: Option<Why>,
}

/// The icons of a movie by number, the first class of a number counting; and how many of its classes are no numbered
/// icon. `None` when the movie cannot be read.
fn icons(bytes: &[u8]) -> Option<(BTreeMap<u32, Icon>, usize)> {
    let movie = Movie::parse(bytes)?;
    let sprites = movie.sprites()?;
    // How often each shape is drawn; `None` when something is placed that is not read.
    let uses = uses(&sprites, &movie.timeline()?).filter(|_| !movie.defines_buttons());
    let own = |shape: &u16| {
        uses.as_ref()
            .is_some_and(|uses| uses.get(shape) == Some(&1))
            && movie.shape_counts().get(shape) == Some(&1)
    };
    let sprites: HashMap<u16, &Sprite> = sprites.iter().map(|s| (s.id, s)).collect();
    // What the drawing takes each number for, which goes by more than the title's own classes.
    let taken = read_icons(bytes).map_or(Vec::new(), |read| read.icons);
    let taken: HashMap<u32, BTreeSet<u16>> = taken
        .into_iter()
        .map(|(number, shapes)| (number, shapes.into_iter().collect()))
        .collect();
    let (mut icons, mut others) = (BTreeMap::new(), 0);
    for (id, name) in movie.classes()? {
        let number = name.strip_prefix(ICON_CLASS).and(icon_number(name));
        let Some(number) = number.filter(|_| icons.len() < MOST_KEPT) else {
            others += 1;
            continue;
        };
        icons.entry(number).or_insert_with(|| {
            let sprite = sprites.get(&id).copied();
            let still = sprite.and_then(still_shapes);
            let known = controls(number).is_some();
            let shapes = sprite.map(placed).unwrap_or_default();
            Icon {
                known,
                still: still.is_some(),
                why: match (sprite, still) {
                    _ if uses.is_none() => Some(Why::UnreadMovie),
                    (None, _) => Some(Why::NoSprite),
                    (Some(sprite), None) => Some(why_not_still(sprite)),
                    (_, Some(shapes)) if shapes.len() < 2 => Some(Why::FewShapes),
                    (_, Some(shapes)) if !shapes.iter().all(own) => Some(Why::SharesAShape),
                    _ if !known => Some(Why::UnknownNumber),
                    _ => (taken.get(&number) != Some(&shapes)).then_some(Why::TakenForAnother),
                },
                shapes,
            }
        });
    }
    Some((icons, others))
}

/// The different characters a sprite places.
fn placed(sprite: &Sprite) -> BTreeSet<u16> {
    sprite
        .placements
        .iter()
        .filter_map(|placement| match placement.change {
            Change::Place(id) | Change::Mask(id) | Change::Replace(id) => Some(id),
            Change::Modify | Change::Remove | Change::Unread => None,
        })
        .collect()
}

/// Why [`still_shapes`] gave nothing for the sprite.
fn why_not_still(sprite: &Sprite) -> Why {
    let placements = &sprite.placements;
    if placements.iter().any(|placement| {
        placement.frame > 0 || !matches!(placement.change, Change::Place(_) | Change::Mask(_))
    }) {
        Why::Moves
    } else if placements
        .iter()
        .any(|placement| matches!(placement.change, Change::Mask(_)))
    {
        Why::Masks
    } else {
        Why::SharesADepth
    }
}

/// The icons of `movie` that can be drawn anew, and that look in `redrawn` as they did.
fn left(movie: &[u8], redrawn: &[u8]) -> BTreeSet<u32> {
    let (Some((icons, _)), Some(movie), Some(redrawn)) =
        (icons(movie), Movie::parse(movie), Movie::parse(redrawn))
    else {
        return BTreeSet::new();
    };
    icons
        .into_iter()
        .filter(|(_, icon)| icon.why.is_none())
        .filter(|(_, icon)| {
            icon.shapes
                .iter()
                .all(|&shape| movie.shape_look(shape) == redrawn.shape_look(shape))
        })
        .map(|(number, _)| number)
        .collect()
}

/// What a run has seen of the title's icons.
#[derive(Debug)]
struct Census {
    /// The icon movies read, as hashes, so that each counts once.
    movies: BTreeSet<u64>,
    /// Their icons by number.
    icons: BTreeMap<u32, Icon>,
    /// The key looks drawn.
    looks: Vec<Style>,
    /// The icons that could be drawn anew and that key looks left as they were, with those looks.
    left: BTreeMap<u32, Vec<Style>>,
    /// The icons the title looked up, so the ones it showed.
    shown: BTreeSet<u32>,
    /// Lookups of a number above [`HIGHEST_LIVE`], and of a class that ends in no number.
    lookups_above: u64,
    lookups_without_number: u64,
    /// The letters no font gave.
    missing_letters: BTreeSet<char>,
}

/// What a lookup was, for the log: each icon is logged when it is first shown.
#[derive(Debug, PartialEq, Eq)]
enum Lookup {
    FirstOfAnIcon(u32),
    FirstWithoutNumber,
    SeenBefore,
}

impl Census {
    const fn new() -> Self {
        Self {
            movies: BTreeSet::new(),
            icons: BTreeMap::new(),
            looks: Vec::new(),
            left: BTreeMap::new(),
            shown: BTreeSet::new(),
            lookups_above: 0,
            lookups_without_number: 0,
            missing_letters: BTreeSet::new(),
        }
    }

    /// Whether `movie` was not read before.
    fn is_new(&mut self, movie: &[u8]) -> bool {
        let mut hasher = DefaultHasher::new();
        movie.hash(&mut hasher);
        self.movies.len() < MOST_KEPT && self.movies.insert(hasher.finish())
    }

    /// Counts a lookup of the icon class `name`.
    fn looked_up(&mut self, name: &[u8]) -> Lookup {
        let Some(number) = icon_number(name) else {
            self.lookups_without_number += 1;
            return match self.lookups_without_number {
                1 => Lookup::FirstWithoutNumber,
                _ => Lookup::SeenBefore,
            };
        };
        if number > HIGHEST_LIVE {
            self.lookups_above += 1;
        }
        if self.shown.len() < MOST_KEPT && self.shown.insert(number) {
            Lookup::FirstOfAnIcon(number)
        } else {
            Lookup::SeenBefore
        }
    }

    /// Notes a key look drawn, and the icons it left as they were.
    fn look_drawn(&mut self, style: Style, left: &BTreeSet<u32>) {
        let note = |looks: &mut Vec<Style>| {
            if !looks.contains(&style) {
                looks.push(style);
            }
        };
        note(&mut self.looks);
        for &number in left {
            note(self.left.entry(number).or_default());
        }
    }

    /// Why the icon keeps its gamepad picture in every key look, as far as known now; `None` when one draws it.
    fn why(&self, number: u32) -> Option<Why> {
        let Some(icon) = self.icons.get(&number) else {
            return Some(Why::NotInTheMovie);
        };
        let left = self.left.get(&number);
        let by_every = left.is_some_and(|looks| looks.len() == self.looks.len());
        icon.why
            .or_else(|| by_every.then_some(Why::LeftByEveryKeyLook))
    }

    /// The key looks that left the icon as it was while another drew it.
    fn left_by(&self, number: u32) -> &[Style] {
        match (self.why(number), self.left.get(&number)) {
            (None, Some(looks)) => looks,
            _ => &[],
        }
    }

    /// The icons shown that keep their gamepad picture in every key look.
    fn shown_and_kept(&self) -> BTreeMap<u32, Why> {
        let shown = self.shown.iter();
        shown
            .filter_map(|&number| Some((number, self.why(number)?)))
            .collect()
    }

    /// The icons shown that only some key looks left as they were, with those looks.
    fn shown_and_left(&self) -> BTreeMap<u32, &[Style]> {
        let shown = self.shown.iter().map(|&n| (n, self.left_by(n)));
        shown.filter(|(_, looks)| !looks.is_empty()).collect()
    }
}

static CENSUS: Mutex<Census> = Mutex::new(Census::new());

/// Held only to count: never across a call into the title or a log line.
fn census() -> MutexGuard<'static, Census> {
    CENSUS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `movie` is an icon movie, as the title handed it over. It can come more than once; it is logged once, a line for
/// each icon.
pub(super) fn movie_read(movie: &[u8]) {
    if !census().is_new(movie) {
        return;
    }
    let Some((icons, other_classes)) = icons(movie) else {
        tracing::warn!("prompts: the icon movie cannot be read, and keeps its gamepad pictures");
        return;
    };
    for (number, icon) in &icons {
        let Icon { known, still, .. } = *icon;
        let shapes = icon.shapes.len();
        match icon.why {
            None => tracing::info!(
                number,
                shapes,
                "prompts: icon in the movie, can be drawn anew"
            ),
            Some(why) => tracing::info!(
                number,
                known,
                still,
                shapes,
                ?why,
                "prompts: icon in the movie, keeps its gamepad picture"
            ),
        }
    }
    tracing::info!(
        icons = icons.len(),
        drawable = icons.values().filter(|icon| icon.why.is_none()).count(),
        other_classes,
        "prompts: icons in the movie"
    );
    let mut census = census();
    for (number, icon) in icons {
        census.icons.entry(number).or_insert(icon);
    }
}

/// `redrawn` is `movie` drawn in `style`. Logs the icons that a key look could draw and left as they were: it has no
/// key for their control, or a letter is missing, which has a line of its own. A pad's look is not counted. It leaves
/// sticks and others on purpose, as the title's pictures of them are a pad's too.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the hook calls it where a look was drawn; that line comes with the join"
    )
)]
pub(super) fn look_drawn(style: Style, movie: &[u8], redrawn: &[u8]) {
    if matches!(style, Style::PlayStation | Style::Nintendo) {
        return;
    }
    let left = left(movie, redrawn);
    let mut census = census();
    census.look_drawn(style, &left);
    let missing_letters = census.missing_letters.len();
    drop(census);
    if !left.is_empty() {
        tracing::info!(
            look = ?style,
            icons = ?left,
            missing_letters,
            "prompts: a key look leaves icons as they were"
        );
    }
}

/// The title looks up the icon class `name`, as it does for each icon it shows; it may end in any number or in none.
pub(super) fn icon_looked_up(name: &[u8]) {
    let mut census = census();
    let lookup = census.looked_up(name);
    let (why, looks) = match lookup {
        Lookup::FirstOfAnIcon(number) => (census.why(number), census.left_by(number).to_vec()),
        Lookup::FirstWithoutNumber | Lookup::SeenBefore => (None, Vec::new()),
    };
    drop(census);
    match lookup {
        Lookup::FirstOfAnIcon(number) => {
            if number > HIGHEST_LIVE {
                tracing::info!(number, "prompts: icon first shown");
            }
            if let Some(why) = why {
                tracing::info!(
                    number,
                    ?why,
                    "prompts: icon shown that keeps its gamepad picture"
                );
            } else if !looks.is_empty() {
                tracing::info!(
                    number,
                    left_by = ?looks,
                    "prompts: icon shown that some key looks leave as it was"
                );
            }
        }
        Lookup::FirstWithoutNumber => {
            tracing::info!("prompts: icon without a number shown, which keeps its gamepad picture");
        }
        Lookup::SeenBefore => {}
    }
}

/// No font has an outline of `letter` that the title's shapes can show, so a label with it is not drawn.
pub(super) fn letter_missing(letter: char) {
    let mut census = census();
    let new = census.missing_letters.len() < MOST_KEPT && census.missing_letters.insert(letter);
    drop(census);
    if new {
        tracing::warn!(
            letter = %format_args!("U+{:04X}", u32::from(letter)),
            "prompts: no font gives this letter, its icons keep their gamepad pictures"
        );
    }
}

/// Logs what the run counted, for its end; nothing when the title never came to its icons.
pub fn log_totals() {
    let census = census();
    if census.movies.is_empty() && census.shown.is_empty() {
        return;
    }
    let (movies, icons, shown) = (census.movies.len(), census.icons.len(), census.shown.len());
    let (above, without_number) = (census.lookups_above, census.lookups_without_number);
    let missing_letters = census.missing_letters.len();
    let keep = census.shown_and_kept();
    let left = format!("{:?}", census.shown_and_left());
    let never_shown: BTreeSet<u32> = census.icons.keys().copied().collect();
    let never_shown = &never_shown - &census.shown;
    drop(census);
    tracing::info!(
        movies,
        icons,
        shown,
        keep_gamepad_picture = ?keep,
        left_in_looks = %left,
        lookups_above_63 = above,
        lookups_without_number = without_number,
        missing_letters,
        ?never_shown,
        "prompts: icons counted"
    );
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use baremetal_formats::gfx::{self, Movie};

    use super::super::fixtures::{
        FIRST_SPRITE, PLACE_OBJECT_3, Parts, SHOW_FRAME, known_icons, mask, parts, place, tag,
    };
    use super::super::playstation::tests::title_like;
    use super::super::{Style, font::Fonts, read_icons};
    use super::{Census, Icon, Lookup, Why, census, icons, left, look_drawn, movie_read};

    fn class(number: &str) -> Vec<u8> {
        format!("platform_xbsx.input_icons.Main_Button_{number}").into_bytes()
    }

    /// The sprite of the icon `number` of [`parts`].
    fn sprite(number: u32) -> usize {
        known_icons()
            .iter()
            .position(|&(n, _)| n == number)
            .unwrap()
    }

    /// A movie of every known icon and two unknown ones, in which the ones named in
    /// [`what_keeps_a_picture`] cannot be drawn anew.
    fn made_up() -> Parts {
        let mut icons = known_icons();
        icons.push((43, vec![4300, 4301]));
        icons.push((57, vec![5700, 5701]));
        let mut made = parts(&icons);
        let last = made.sprites.len() - 1;
        made.sprites[sprite(4)].1.insert(2, tag(SHOW_FRAME, &[]));
        made.sprites[last].1.insert(1, tag(SHOW_FRAME, &[]));
        made.sprites[sprite(5)].1[2] = mask(3, 502);
        made.sprites[sprite(6)].1[2] = place(2, 602);
        made.sprites[sprite(7)].1.truncate(1);
        // A sprite without a class draws a shape of icon 8 too.
        made.sprites.push((100, vec![place(1, 800)]));
        // Icon 9 is a class of no sprite, and icon 10 places no shape of the movie.
        made.classes[sprite(9)].0 = 101;
        made.shapes.retain(|&shape| shape != 1001);
        made.classes.push((100, "other.Class".to_owned()));
        made.classes.push((100, "other.Class_12".to_owned()));
        made.classes
            .push((100, "platform_xbsx.input_icons.Main_Button_Wide".to_owned()));
        // Icon 14 has the sprite of icon 13, and another class has number 15 first.
        made.classes[sprite(14)].0 = made.classes[sprite(13)].0;
        made.classes.insert(0, (100, "other.Class_15".to_owned()));
        made
    }

    fn what_keeps_a_picture() -> BTreeMap<u32, Why> {
        BTreeMap::from([
            (4, Why::Moves),
            (5, Why::Masks),
            (6, Why::SharesADepth),
            (7, Why::FewShapes),
            (8, Why::SharesAShape),
            (9, Why::NoSprite),
            (10, Why::SharesAShape),
            (14, Why::TakenForAnother),
            (15, Why::TakenForAnother),
            (43, Why::UnknownNumber),
            (57, Why::Moves),
        ])
    }

    #[test]
    fn each_icon_of_a_movie_says_why_it_keeps_its_picture() {
        let (icons, others) = icons(&made_up().movie()).unwrap();

        assert_eq!(icons.len(), known_icons().len() + 2);
        assert_eq!(others, 4);
        let kept: BTreeMap<u32, Why> = icons
            .iter()
            .filter_map(|(&number, icon)| Some((number, icon.why?)))
            .collect();
        assert_eq!(kept, what_keeps_a_picture());
        // A moving icon of a number nobody knows says both.
        assert_eq!(
            icons[&57],
            Icon {
                known: false,
                still: false,
                shapes: BTreeSet::from([5700, 5701]),
                why: Some(Why::Moves),
            }
        );
        assert!(!icons[&43].known && icons[&43].still);
        assert!(icons[&30].known && icons[&30].still);
        assert_eq!(icons[&30].shapes.len(), 3);
    }

    #[test]
    fn the_icons_that_can_be_drawn_anew_are_those_the_drawing_takes() {
        let movie = made_up().movie();
        let taken: BTreeSet<u32> = read_icons(&movie)
            .ok()
            .unwrap()
            .icons
            .iter()
            .filter(|(_, shapes)| shapes.len() >= 2)
            .map(|&(number, _)| number)
            .collect();

        let (icons, _) = icons(&movie).unwrap();
        let drawable: BTreeSet<u32> = icons
            .into_iter()
            .filter(|(_, icon)| icon.why.is_none())
            .map(|(number, _)| number)
            .collect();

        assert!(drawable.len() > 20);
        assert_eq!(drawable, taken);
    }

    #[test]
    fn a_movie_with_a_placement_that_is_not_read_keeps_every_picture() {
        let mut made = made_up();
        made.sprites
            .push((102, vec![tag(PLACE_OBJECT_3, &[0, 0, 1, 0])]));

        let (icons, _) = icons(&made.movie()).unwrap();

        assert!(icons.values().all(|i| i.why == Some(Why::UnreadMovie)));
        // What moves is known all the same.
        assert!(!icons[&4].still && icons[&30].still);
    }

    #[test]
    fn a_second_class_of_a_number_and_bytes_that_are_no_movie_count_for_nothing() {
        let mut made = parts(&known_icons());
        made.classes
            .push((FIRST_SPRITE, String::from_utf8(class("30")).unwrap()));
        let (icons, _) = icons(&made.movie()).unwrap();
        assert_eq!(icons[&30].shapes, BTreeSet::from([3000, 3001, 3002]));

        let movie = made.movie();
        for cut in [0, 7, 8, 13, 200, movie.len() - 1] {
            assert_eq!(super::icons(&movie[..cut]), None, "{cut}");
        }
    }

    #[test]
    fn an_icon_is_logged_the_first_time_it_is_shown_and_says_what_it_shows() {
        let mut census = Census::new();
        census.icons = icons(&made_up().movie()).unwrap().0;

        for (number, why) in [
            (30, None),
            (4, Some(Why::Moves)),
            (43, Some(Why::UnknownNumber)),
            (63, Some(Why::NotInTheMovie)),
            (64, Some(Why::NotInTheMovie)),
        ] {
            let name = class(&number.to_string());
            assert_eq!(census.looked_up(&name), Lookup::FirstOfAnIcon(number));
            assert_eq!(census.why(number), why, "{number}");
            assert_eq!(census.looked_up(&name), Lookup::SeenBefore);
        }
        assert_eq!(census.looked_up(&class("")), Lookup::FirstWithoutNumber);
        assert_eq!(census.looked_up(&class("Wide")), Lookup::SeenBefore);

        let kept = |census: &Census| -> Vec<u32> { census.shown_and_kept().into_keys().collect() };
        assert_eq!(kept(&census), [4, 43, 63, 64]);
        // Twice 64, and twice a class without a number.
        assert_eq!(census.lookups_above, 2);
        assert_eq!(census.lookups_without_number, 2);
    }

    #[test]
    fn the_numbers_kept_have_a_limit_and_the_counts_do_not() {
        let mut census = Census::new();
        for number in 0..1000 {
            census.looked_up(&class(&number.to_string()));
        }
        assert_eq!(census.shown.len(), super::MOST_KEPT);
        assert_eq!(census.lookups_above, 1000 - 64);
    }

    #[test]
    fn an_icon_a_look_did_not_draw_is_named() {
        let movie = made_up().movie();
        // A look that draws icon 30 only, and of icon 31 the back shape.
        let bodies = [3000, 3001, 3002, 3100].map(|id| gfx::shape(id, [0xFF; 4], &[]).unwrap());
        let redrawn = Movie::parse(&movie)
            .unwrap()
            .replace_shapes(&bodies)
            .unwrap();

        let left = left(&movie, &redrawn);

        assert!(!left.contains(&30) && !left.contains(&31));
        // Those that no look can draw are not the look's fault.
        let all = known_icons().len();
        let never = what_keeps_a_picture().len() - 2;
        assert_eq!(left.len(), all - never - 2);
        assert!(left.contains(&32) && !left.contains(&4));
    }

    #[test]
    fn an_icon_that_one_key_look_leaves_is_told_apart_from_one_that_none_draws() {
        let mut census = Census::new();
        census.icons = icons(&parts(&known_icons()).movie()).unwrap().0;
        for number in [17, 30, 35, 39] {
            census.looked_up(&class(&number.to_string()));
        }
        // The second movie of a look counts with the first.
        census.look_drawn(Style::KeyCaps, &BTreeSet::from([39]));
        census.look_drawn(Style::KeyCaps, &BTreeSet::from([39]));
        census.look_drawn(Style::MenuKeys, &BTreeSet::from([35, 37, 39]));

        assert_eq!(census.why(35), None);
        assert_eq!(census.left_by(35), [Style::MenuKeys]);
        assert_eq!(census.why(39), Some(Why::LeftByEveryKeyLook));
        assert_eq!(census.left_by(39), []);
        assert!(census.why(17).is_none() && census.left_by(17).is_empty());
        // 37 was left too, and never shown.
        assert_eq!(
            format!(
                "{:?} {:?}",
                census.shown_and_kept(),
                census.shown_and_left()
            ),
            "{39: LeftByEveryKeyLook} {35: [MenuKeys]}"
        );
    }

    #[test]
    fn a_key_look_that_leaves_an_icon_is_counted_and_a_pads_look_is_not() {
        let fonts = Fonts::open();
        let movie = title_like();
        // The pads' looks leave the sticks at least; the keys on foot draw every icon.
        for (style, leaves) in [
            (Style::PlayStation, true),
            (Style::Nintendo, true),
            (Style::KeyCaps, false),
        ] {
            let redrawn = style.redraw(&movie, &|c| fonts.glyph(c)).unwrap();
            assert_eq!(left(&movie, &redrawn).contains(&17), leaves, "{style:?}");
            look_drawn(style, &movie, &redrawn);
        }
        // A look for the menus that has no key for icon 35.
        let but_35: Vec<_> = known_icons()
            .into_iter()
            .filter(|&(number, _)| number != 35)
            .map(|(_, shapes)| gfx::shape(shapes[0], [0xFF; 4], &[]).unwrap())
            .collect();
        let menu = Movie::parse(&movie)
            .unwrap()
            .replace_shapes(&but_35)
            .unwrap();
        look_drawn(Style::MenuKeys, &movie, &menu);

        // The count is the process's, so only what no other test can undo.
        let census = census();
        let pads = [Style::PlayStation, Style::Nintendo];
        assert!(!census.looks.iter().any(|look| pads.contains(look)));
        let mut left = census.left.values().flatten();
        assert!(!left.any(|look| pads.contains(look)));
        assert!(census.looks.contains(&Style::KeyCaps));
        assert!(census.left[&35].contains(&Style::MenuKeys));
    }

    #[test]
    fn a_movie_counts_once_and_only_its_numbers_are_kept() {
        let (one, two) = (made_up().movie(), parts(&known_icons()).movie());
        let mut counted = Census::new();
        assert!(counted.is_new(&one));
        assert!(!counted.is_new(&one));
        assert!(counted.is_new(&two));

        movie_read(&one);
        movie_read(&one);
        let kept = format!("{:?}", *census());
        assert!(kept.contains("UnknownNumber"));
        assert!(!kept.contains("Button") && !kept.contains("platform"));
    }

    #[test]
    fn a_letter_no_font_gives_is_counted() {
        // A character of private use: no font of ours has one.
        let fonts = Fonts::open();
        assert_eq!(fonts.glyph('\u{E000}'), None);
        assert!(fonts.glyph('A').is_some());
        let census = census();
        assert!(census.missing_letters.contains(&'\u{E000}'));
        assert!(!census.missing_letters.contains(&'A'));
    }
}
