//! What the open logs are called: A, the log under review, and B to L,
//! the ones beside it in the order they opened. A letter is a place in
//! that order, so when one closes the letters after it move up.

/// Which log an open fills, or whose item in a panel is meant: A, the log
/// under review, or another. In a panel the other is the one compared
/// with A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    A,
    Other,
}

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

    /// Which log an open under this letter fills.
    #[must_use]
    pub fn slot(self) -> Slot {
        if self == Letter::A {
            Slot::A
        } else {
            Slot::Other
        }
    }

    /// What a line about the log ends with: nothing for A, ` as C` for C,
    /// as in `Indexing flight.bin as C`.
    #[must_use]
    pub fn suffix(self) -> String {
        match self.slot() {
            Slot::A => String::new(),
            Slot::Other => format!(" as {self}"),
        }
    }

    /// What a row about one of the log's items starts with: nothing for
    /// A, `C ` for C, as in `C 0:12.30, 40.0 m`.
    #[must_use]
    pub fn prefix(self) -> String {
        match self.slot() {
            Slot::A => String::new(),
            Slot::Other => format!("{self} "),
        }
    }

    /// Why an open failed, naming a log other than A: `C: flight.bin: ...`.
    #[must_use]
    pub fn error(self, message: &str) -> String {
        match self.slot() {
            Slot::A => message.to_string(),
            Slot::Other => format!("{self}: {message}"),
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
        assert_eq!(Letter::B.slot(), Slot::Other);
        let c = Letter::of_other(1);
        assert_eq!(c.suffix(), " as C");
        assert_eq!(c.prefix(), "C ");
        assert_eq!(c.error("c.bin: gone"), "C: c.bin: gone");
        assert_eq!(Letter::A.suffix(), "");
        assert_eq!(Letter::A.prefix(), "");
        assert_eq!(Letter::A.error("a.bin: gone"), "a.bin: gone");
    }
}
