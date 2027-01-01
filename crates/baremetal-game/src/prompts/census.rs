//! Counts of the title's prompt icons: which the icon movie has and which the title shows (#1243). Numbers only,
//! never a name or a byte of the movie. Nothing is counted yet.

/// `movie` is an icon movie, as the title handed it over. It can come more than once.
pub(super) fn movie_read(_movie: &[u8]) {}

/// The title looks up the icon class `name`, as it does for each icon it shows; it may end in any number or in none.
pub(super) fn icon_looked_up(_name: &[u8]) {}
