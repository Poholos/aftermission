//! The logs open beside A, in the order they opened, and which of them
//! the panels compare with A. Each keeps how it lines up with A, and an
//! offset set by hand over that.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::align::{self, Align, Lineup};
use crate::letter::Letter;
use crate::model::LoadedLog;

/// The most logs open at once, A included, which the letters A to L name.
pub const MAX_LOGS: usize = 12;

/// A log open beside A, and how it lines up with A.
#[derive(Debug)]
pub struct Other {
    pub log: Arc<LoadedLog>,
    /// The file it came from; None in the browser and for the demo.
    pub path: Option<PathBuf>,
    /// How it lines up under the alignment chosen: the offset worked out.
    pub lineup: Lineup,
    /// An offset set by hand, in seconds; None follows the lineup. It
    /// lasts until the log closes, a new A lands or an alignment is
    /// chosen.
    pub by_hand: Option<f64>,
}

impl Other {
    /// Seconds added to its times to put them on A's clock.
    #[must_use]
    pub fn offset(&self) -> f64 {
        self.by_hand.unwrap_or(self.lineup.offset)
    }
}

/// The log compared with A, as a panel is given it each frame.
#[derive(Debug, Clone, Copy)]
pub struct Compared<'a> {
    pub log: &'a LoadedLog,
    /// Seconds added to its times to put them on A's clock.
    pub offset: f64,
    /// What it is called on screen.
    pub letter: Letter,
}

/// The logs beside A.
#[derive(Debug, Default)]
pub struct Others {
    logs: Vec<Other>,
    /// The place of the log compared with A; means nothing while there
    /// are none.
    compared: usize,
}

impl Others {
    #[must_use]
    pub fn len(&self) -> usize {
        self.logs.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.logs.is_empty()
    }

    /// How many more logs may open beside A.
    #[must_use]
    pub fn room(&self) -> usize {
        MAX_LOGS.saturating_sub(self.logs.len() + 1)
    }

    /// Whether A and these are all that may be open at once.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.room() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Other> {
        self.logs.iter()
    }

    /// The log compared with A.
    #[must_use]
    pub fn compared(&self) -> Option<&Other> {
        self.logs.get(self.compared)
    }

    #[must_use]
    pub fn compared_mut(&mut self) -> Option<&mut Other> {
        self.logs.get_mut(self.compared)
    }

    /// The place of the log compared with A, among these.
    #[must_use]
    pub fn compared_place(&self) -> usize {
        self.compared
    }

    /// The letter of the log compared with A.
    #[must_use]
    pub fn letter(&self) -> Letter {
        Letter::of_other(self.compared)
    }

    /// The letter the next log to open beside A takes.
    #[must_use]
    pub fn next_letter(&self) -> Letter {
        Letter::of_other(self.logs.len())
    }

    /// Add a log at the end, and compare it with A.
    pub fn add(&mut self, other: Other) {
        self.compared = self.logs.len();
        self.logs.push(other);
    }

    /// Compare the log at `place` with A. Whether that is another log
    /// than before.
    pub fn pick(&mut self, place: usize) -> bool {
        let moves = place < self.logs.len() && place != self.compared;
        if moves {
            self.compared = place;
        }
        moves
    }

    /// Close the log compared with A: the one before it is compared next,
    /// or the new first when it was the first.
    pub fn close_compared(&mut self) -> Option<Other> {
        if self.compared >= self.logs.len() {
            return None;
        }
        let closed = self.logs.remove(self.compared);
        self.compared = self.compared.saturating_sub(1);
        Some(closed)
    }

    /// Close them all. Whether there were any.
    pub fn close_all(&mut self) -> bool {
        self.compared = 0;
        let any = !self.logs.is_empty();
        self.logs.clear();
        any
    }

    /// Line every log up with `a` under `align`, and drop the offsets set
    /// by hand.
    pub fn line_up(&mut self, a: &LoadedLog, align: Align) {
        for other in &mut self.logs {
            other.lineup = align::line_up(a, &other.log, align);
            other.by_hand = None;
        }
    }

    /// Exchange the log compared and `a`, from `path`: the old A takes its
    /// place and letter, so a second exchange undoes the first. Every log
    /// is lined up with the new A, and one with an offset set by hand
    /// stays where it was on screen.
    pub fn exchange(&mut self, a: &mut Arc<LoadedLog>, path: &mut Option<PathBuf>, align: Align) {
        let Some(compared) = self.logs.get_mut(self.compared) else {
            return;
        };
        // the new A's clock runs this far behind the old one's
        let moved = compared.offset();
        std::mem::swap(a, &mut compared.log);
        std::mem::swap(path, &mut compared.path);
        for (place, other) in self.logs.iter_mut().enumerate() {
            other.lineup = align::line_up(a, &other.log, align);
            other.by_hand = other.by_hand.map(|offset| {
                if place == self.compared {
                    -offset
                } else {
                    offset - moved
                }
            });
        }
    }
}

/// What to call each of `files`, a file's name and its path: the name, or
/// as much of the end of the path as tells it from the others of its
/// name, `v3/00000012.BIN`, since every vehicle numbers its own logs. One
/// without a path, or opened twice, keeps its name.
#[must_use]
pub fn names(files: &[(&str, Option<&Path>)]) -> Vec<String> {
    let end = |path: &Path, parts: usize| -> PathBuf {
        let skipped = path.components().count().saturating_sub(parts);
        path.components().skip(skipped).collect()
    };
    let name = |&(name, path): &(&str, Option<&Path>)| {
        let alike: Vec<&Path> = files
            .iter()
            .filter(|file| file.0 == name)
            .filter_map(|file| file.1)
            .filter(|other| Some(*other) != path)
            .collect();
        let Some(path) = path.filter(|_| !alike.is_empty()) else {
            return name.to_string();
        };
        let whole = path.components().count();
        let parts = (2..=whole)
            .find(|&parts| {
                let own = end(path, parts);
                alike.iter().all(|other| end(other, parts) != own)
            })
            .unwrap_or(whole);
        end(path, parts).display().to_string()
    };
    files.iter().map(name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A log of the synthetic flight called `name`.
    fn log(name: &str, bytes: &[u8]) -> Arc<LoadedLog> {
        Arc::new(LoadedLog::build(dflog::Log::from_bytes(bytes), name.into()))
    }

    fn flight(name: &str) -> Arc<LoadedLog> {
        log(name, &crate::model::testlog::bytes())
    }

    /// `names` beside `a`, lined up at arming.
    fn beside(a: &LoadedLog, names: &[&str]) -> Others {
        let mut others = Others::default();
        for name in names {
            let log = flight(name);
            others.add(Other {
                lineup: align::line_up(a, &log, Align::Arming),
                log,
                path: Some(format!("logs/{name}").into()),
                by_hand: None,
            });
        }
        others
    }

    /// The logs' names, and the one compared.
    fn state(others: &Others) -> (Vec<&str>, Option<&str>) {
        (
            others.iter().map(|o| o.log.name.as_str()).collect(),
            others.compared().map(|o| o.log.name.as_str()),
        )
    }

    #[test]
    fn a_log_added_is_compared_and_closing_one_moves_the_letters_up() {
        let a = flight("a");
        let mut others = beside(&a, &["b", "c", "d", "e"]);
        assert_eq!(state(&others), (vec!["b", "c", "d", "e"], Some("e")));
        assert_eq!(others.letter().to_string(), "E");
        assert_eq!(others.next_letter().to_string(), "F");

        // picked by place; the same one again, or none there, is no move
        assert!(others.pick(2));
        assert!(!others.pick(2) && !others.pick(4));
        assert_eq!(others.compared().unwrap().log.name, "d");
        // D closes: the one before it is compared, and E becomes D
        assert_eq!(others.close_compared().unwrap().log.name, "d");
        assert_eq!(state(&others), (vec!["b", "c", "e"], Some("c")));
        // B closes: the new first is
        assert!(others.pick(0));
        others.close_compared().unwrap();
        assert_eq!(state(&others), (vec!["c", "e"], Some("c")));
        assert_eq!(others.letter(), Letter::B);

        assert!(others.close_all());
        assert!(!others.close_all());
        assert!(others.close_compared().is_none() && others.compared().is_none());
    }

    #[test]
    fn eleven_beside_a_are_all_there_is_room_for() {
        let a = flight("a");
        let names = ["b", "c", "d", "e", "f", "g", "h", "i", "j", "k"];
        let mut others = beside(&a, &names);
        assert!(!others.is_full());
        others.add(Other {
            lineup: align::line_up(&a, &a, Align::Arming),
            log: Arc::clone(&a),
            path: None,
            by_hand: None,
        });
        assert!(others.is_full());
        assert_eq!(others.letter().to_string(), "L");
    }

    #[test]
    fn an_exchange_with_a_lines_every_log_up_again_and_a_second_undoes_it() {
        // the second flight has no arming and starts at 10 s, so the logs
        // armed at 2.03 s lie 7.97 s from it
        let mut a = flight("a");
        let mut path = Some(PathBuf::from("logs/a"));
        let mut others = beside(&a, &["b"]);
        let late = log("late", &crate::model::testlog::b_bytes());
        others.add(Other {
            lineup: align::line_up(&a, &late, Align::Arming),
            log: late,
            path: Some("logs/late".into()),
            by_hand: None,
        });
        others.add(Other {
            lineup: align::line_up(&a, &a, Align::Arming),
            log: flight("d"),
            path: Some("logs/d".into()),
            by_hand: Some(3.0),
        });
        others.pick(1);
        let offsets = |others: &Others| -> Vec<f64> { others.iter().map(Other::offset).collect() };
        let near = |found: Vec<f64>, wanted: [f64; 3]| {
            assert!(
                found.iter().zip(wanted).all(|(f, w)| (f - w).abs() < 1e-9),
                "{found:?}, not {wanted:?}"
            );
        };
        near(offsets(&others), [0.0, -7.97, 3.0]);

        others.exchange(&mut a, &mut path, Align::Arming);
        assert_eq!(
            (a.name.as_str(), path.as_deref()),
            ("late", Some(Path::new("logs/late")))
        );
        // the old A in C's place, compared, with its path
        assert_eq!(state(&others), (vec!["b", "a", "d"], Some("a")));
        assert_eq!(
            others.compared().unwrap().path.as_deref(),
            Some(Path::new("logs/a"))
        );
        // B lines up with the new A by itself; D, set by hand, stays where
        // it was on screen, 3 s after the old A
        near(offsets(&others), [7.97, 7.97, 10.97]);
        assert_eq!(others.compared().unwrap().by_hand, None);

        others.exchange(&mut a, &mut path, Align::Arming);
        assert_eq!(
            (a.name.as_str(), path.as_deref()),
            ("a", Some(Path::new("logs/a")))
        );
        assert_eq!(state(&others), (vec!["b", "late", "d"], Some("late")));
        near(offsets(&others), [0.0, -7.97, 3.0]);

        // the compared log's own offset, set by hand, turns round, and the
        // others set by hand follow it
        others.compared_mut().unwrap().by_hand = Some(-8.0);
        others.exchange(&mut a, &mut path, Align::Arming);
        near(offsets(&others), [7.97, 8.0, 11.0]);

        // a new alignment moves them all, and drops what the hand set
        others.line_up(&a, Align::Start);
        assert!(others.iter().all(|o| o.by_hand.is_none()));
        near(offsets(&others), [9.0, 9.0, 9.0]);
    }

    #[test]
    fn names_that_repeat_show_what_tells_them_apart() {
        let shown = |files: &[(&str, Option<&str>)]| -> Vec<String> {
            let files: Vec<(&str, Option<&Path>)> = files
                .iter()
                .map(|(name, path)| (*name, path.map(Path::new)))
                .collect();
            // as Unix writes a path, wherever the test runs
            names(&files)
                .into_iter()
                .map(|name| name.replace('\\', "/"))
                .collect()
        };
        // names of their own stay as they are
        assert_eq!(
            shown(&[("a.bin", Some("v1/a.bin")), ("b.bin", Some("v1/b.bin"))]),
            ["a.bin", "b.bin"]
        );
        // one folder is enough for the first two, the third needs another
        assert_eq!(
            shown(&[
                ("12.BIN", Some("may/v1/12.BIN")),
                ("other.bin", Some("may/v1/other.bin")),
                ("12.BIN", Some("may/v2/12.BIN")),
            ]),
            ["v1/12.BIN", "other.bin", "v2/12.BIN"]
        );
        assert_eq!(
            shown(&[
                ("12.BIN", Some("may/v1/12.BIN")),
                ("12.BIN", Some("june/v1/12.BIN")),
                ("12.BIN", Some("june/v2/12.BIN")),
            ]),
            ["may/v1/12.BIN", "june/v1/12.BIN", "v2/12.BIN"]
        );
        // one path the end of another: the whole of the short one
        assert_eq!(
            shown(&[("12.BIN", Some("12.BIN")), ("12.BIN", Some("v1/12.BIN"))]),
            ["12.BIN", "v1/12.BIN"]
        );
        // the same file twice, or no path, and the name is all there is
        assert_eq!(
            shown(&[("12.BIN", Some("v1/12.BIN")), ("12.BIN", Some("v1/12.BIN"))]),
            ["12.BIN", "12.BIN"]
        );
        assert_eq!(
            shown(&[
                ("12.BIN", None),
                ("12.BIN", None),
                ("12.BIN", Some("v1/12.BIN"))
            ]),
            ["12.BIN", "12.BIN", "12.BIN"]
        );
        // one in the root
        assert_eq!(
            shown(&[("12.BIN", Some("/x/12.BIN")), ("12.BIN", Some("/12.BIN"))]),
            ["x/12.BIN", "/12.BIN"]
        );
    }
}
