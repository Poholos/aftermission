//! What the open logs are called: A, the log under review, and B to L,
//! the ones beside it in the order they opened. A letter is a place in
//! that order, so when one closes the letters after it move up.

use egui::Color32;

/// Where an open lands: as A, the log under review, or beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    A,
    Beside,
}

/// The colors of B to L. The first seven stand apart from one another, for
/// color-blind readers too, and the rest are darker shades of four of
/// them; none is close to A's orange, nor to the green and red of the ends
/// of A's track. All show on light and dark backgrounds and on the map's
/// tiles.
const COLORS: [Color32; 11] = [
    Color32::from_rgb(0, 175, 250),
    Color32::from_rgb(175, 0, 125),
    Color32::from_rgb(50, 100, 25),
    Color32::from_rgb(0, 50, 250),
    Color32::from_rgb(200, 125, 175),
    Color32::from_rgb(150, 125, 50),
    Color32::from_rgb(0, 100, 175),
    Color32::from_rgb(0, 131, 188),
    Color32::from_rgb(0, 40, 200),
    Color32::from_rgb(110, 69, 96),
    Color32::from_rgb(82, 69, 28),
];

/// The letter a log goes by on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Letter(char);

impl Letter {
    /// The log under review.
    pub const A: Letter = Letter('A');
    /// The first log beside it.
    pub const B: Letter = Letter('B');

    /// The letter of the log at `place` among those beside A: B for 0.
    /// There are never enough of them to pass Z.
    #[must_use]
    pub fn of_other(place: usize) -> Letter {
        ('B'..='Z').nth(place).map_or(Letter('Z'), Letter)
    }

    /// The color of the log's own, where several are told apart by it:
    /// orange for A.
    #[must_use]
    pub fn color(self) -> Color32 {
        let place = (self.0 as usize).checked_sub('B' as usize);
        place.map_or(Color32::from_rgb(255, 140, 40), |place| {
            COLORS[place % COLORS.len()]
        })
    }

    /// Which log an open under this letter fills.
    #[must_use]
    pub fn slot(self) -> Slot {
        if self == Letter::A {
            Slot::A
        } else {
            Slot::Beside
        }
    }

    /// What a line about the log ends with: nothing for A, ` as C` for C,
    /// as in `Indexing flight.bin as C`.
    #[must_use]
    pub fn suffix(self) -> String {
        match self.slot() {
            Slot::A => String::new(),
            Slot::Beside => format!(" as {self}"),
        }
    }

    /// What a row about one of the log's items starts with: nothing for
    /// A, `C ` for C, as in `C 0:12.30, 40.0 m`.
    #[must_use]
    pub fn prefix(self) -> String {
        match self.slot() {
            Slot::A => String::new(),
            Slot::Beside => format!("{self} "),
        }
    }

    /// Why an open failed, naming a log other than A: `C: flight.bin: ...`.
    #[must_use]
    pub fn error(self, message: &str) -> String {
        match self.slot() {
            Slot::A => message.to_string(),
            Slot::Beside => format!("{self}: {message}"),
        }
    }
}

impl std::fmt::Display for Letter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_names_the_others_and_leaves_a_plain() {
        assert_eq!(Letter::of_other(0), Letter::B);
        assert_eq!(Letter::of_other(10).to_string(), "L");
        assert_eq!(Letter::A.slot(), Slot::A);
        assert_eq!(Letter::B.slot(), Slot::Beside);
        let c = Letter::of_other(1);
        assert_eq!(c.suffix(), " as C");
        assert_eq!(c.prefix(), "C ");
        assert_eq!(c.error("c.bin: gone"), "C: c.bin: gone");
        assert_eq!(Letter::A.suffix(), "");
        assert_eq!(Letter::A.prefix(), "");
        assert_eq!(Letter::A.error("a.bin: gone"), "a.bin: gone");
    }

    #[test]
    fn every_letter_has_a_color_that_shows_on_light_and_dark() {
        let luminance = |color: Color32| {
            let [r, g, b, _] = egui::Rgba::from(color).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let contrast = |a: Color32, b: Color32| {
            let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
            a.max(b) / a.min(b)
        };
        let letters = std::iter::once(Letter::A).chain((0..11).map(Letter::of_other));
        let colors: Vec<Color32> = letters.map(Letter::color).collect();
        for (i, color) in colors.iter().enumerate() {
            assert!(!colors[..i].contains(color), "{color:?} twice");
            // the panels', and the land and the water of the tiles
            for (ground, least) in [
                (egui::Visuals::dark().panel_fill, 1.7),
                (egui::Visuals::light().panel_fill, 2.0),
                (Color32::from_rgb(242, 239, 233), 1.8),
                (Color32::from_rgb(170, 211, 223), 1.2),
            ] {
                let there = contrast(*color, ground);
                assert!(there >= least, "{color:?} on {ground:?}: {there}");
            }
        }
    }
}
