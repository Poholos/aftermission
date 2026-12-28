//! The logs open beside A, in the order they opened, and which of them
//! the panels compare with A. Each keeps how it lines up with A, which any
//! log that opens or closes can change, and an offset set by hand over
//! that.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::align::{self, Align, Lineup};
use crate::letter::Letter;
use crate::model::{LoadedLog, LogId};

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

/// A log open, A or one beside it, as the panels that show every log are
/// given it each frame. It borrows nothing from the app, which a panel can
/// so change while it draws.
#[derive(Debug, Clone)]
pub struct OpenLog {
    pub log: Arc<LoadedLog>,
    /// Seconds added to its times to put them on A's clock; none for A.
    pub offset: f64,
    /// What it is called on screen.
    pub letter: Letter,
    /// Its name, with a folder where names repeat.
    pub name: String,
    /// The file it came from; None in the browser and for the demo.
    pub path: Option<PathBuf>,
}

#[cfg(test)]
impl OpenLog {
    /// `log` as it is given at `place`, A's being 0, from no file.
    pub(crate) fn at(place: usize, log: Arc<LoadedLog>, offset: f64) -> OpenLog {
        OpenLog {
            offset,
            letter: place.checked_sub(1).map_or(Letter::A, Letter::of_other),
            name: log.name.clone(),
            path: None,
            log,
        }
    }
}

/// The log compared with A, as the parameter table is given it each frame.
#[derive(Debug, Clone, Copy)]
pub struct Compared<'a> {
    pub log: &'a LoadedLog,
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
    /// The log that was opened as A, kept from the first time another is
    /// made A, so that what the groups of logs line up by stays the same.
    /// None stands for the A there is.
    opened_as_a: Option<LogId>,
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

    /// Add `log`, from `path`, at the end, and compare it with `a`. Every
    /// log is lined up again under `align`, as it may link some.
    pub fn add(&mut self, a: &LoadedLog, log: Arc<LoadedLog>, path: Option<PathBuf>, align: Align) {
        self.compared = self.logs.len();
        self.logs.push(Other {
            log,
            path,
            lineup: Lineup::NONE,
            by_hand: None,
        });
        self.work_out(a, align);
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

    /// Close the log compared with `a`: the one before it is compared next,
    /// or the new first when it was the first. Every log is lined up again
    /// under `align`, as the one closed may have linked some.
    pub fn close_compared(&mut self, a: &LoadedLog, align: Align) -> Option<Other> {
        if self.compared >= self.logs.len() {
            return None;
        }
        let closed = self.logs.remove(self.compared);
        self.compared = self.compared.saturating_sub(1);
        if self.opened_as_a == Some(closed.log.id) {
            self.opened_as_a = None;
        }
        self.work_out(a, align);
        Some(closed)
    }

    /// Close them all. Whether there were any.
    pub fn close_all(&mut self) -> bool {
        self.compared = 0;
        self.opened_as_a = None;
        let any = !self.logs.is_empty();
        self.logs.clear();
        any
    }

    /// Line every log up afresh with `a` under `align`, an alignment just
    /// chosen: the offsets set by hand go, and `a` is from here on the log
    /// opened as A.
    pub fn line_up(&mut self, a: &LoadedLog, align: Align) {
        self.opened_as_a = None;
        for other in &mut self.logs {
            other.by_hand = None;
        }
        self.work_out(a, align);
    }

    /// Work out how every log lines up with `a` under `align`. The offsets
    /// set by hand stay over it.
    fn work_out(&mut self, a: &LoadedLog, align: Align) {
        let logs: Vec<&LoadedLog> = self.logs.iter().map(|other| &*other.log).collect();
        let lineups = align::line_up(a, &logs, self.opened_as_a.unwrap_or(a.id), align);
        for (other, lineup) in self.logs.iter_mut().zip(lineups) {
            other.lineup = lineup;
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
        self.opened_as_a.get_or_insert(a.id);
        // the new A's clock runs this far behind the old one's
        let moved = compared.offset();
        std::mem::swap(a, &mut compared.log);
        std::mem::swap(path, &mut compared.path);
        for (place, other) in self.logs.iter_mut().enumerate() {
            other.by_hand = other.by_hand.map(|offset| {
                if place == self.compared {
                    -offset
                } else {
                    offset - moved
                }
            });
        }
        self.work_out(a, align);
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
    use crate::align::Way;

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
            let path = PathBuf::from(format!("logs/{name}"));
            others.add(a, flight(name), Some(path), Align::Arming);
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
        let close = |others: &mut Others| others.close_compared(&a, Align::Arming);
        assert_eq!(close(&mut others).unwrap().log.name, "d");
        assert_eq!(state(&others), (vec!["b", "c", "e"], Some("c")));
        // B closes: the new first is
        assert!(others.pick(0));
        close(&mut others).unwrap();
        assert_eq!(state(&others), (vec!["c", "e"], Some("c")));
        assert_eq!(others.letter(), Letter::B);

        assert!(others.close_all());
        assert!(!others.close_all());
        assert!(close(&mut others).is_none() && others.compared().is_none());
    }

    #[test]
    fn eleven_beside_a_are_all_there_is_room_for() {
        let a = flight("a");
        let names = ["b", "c", "d", "e", "f", "g", "h", "i", "j", "k"];
        let mut others = beside(&a, &names);
        assert!(!others.is_full());
        others.add(&a, Arc::clone(&a), None, Align::Arming);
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
        others.add(&a, late, Some("logs/late".into()), Align::Arming);
        others.add(&a, flight("d"), Some("logs/d".into()), Align::Arming);
        others.compared_mut().unwrap().by_hand = Some(3.0);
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

    /// A log from 10 s to 500 s after its boot, which was `later` seconds
    /// after another's, armed at `armed`.
    fn vehicle(name: &str, later: u64, armed: f64) -> Arc<LoadedLog> {
        let fix = Some((60.0, 400_000_000 + 1000 * later));
        let bytes = crate::model::testlog::timed_bytes(&[10.0, 500.0], Some(armed), fix);
        log(name, &bytes)
    }

    #[test]
    fn the_log_opened_as_a_stands_for_its_group_until_it_closes_or_an_alignment_is_chosen() {
        let of_the_day = |others: &Others| {
            let day = others.iter().last().unwrap();
            (day.lineup.took, day.offset())
        };
        // C, of the same mission as A and B, armed before B; the other log
        // is a flight of another day
        let add_two = |others: &mut Others, a: &LoadedLog| {
            for log in [vehicle("c", 90, 20.0), vehicle("day", 86_400, 30.0)] {
                others.add(a, log, None, Align::Automatic);
            }
        };
        let open = || {
            let mut a = vehicle("a", 0, 50.0);
            let mut others = Others::default();
            others.add(&a, vehicle("b", 100, 20.0), None, Align::Automatic);
            add_two(&mut others, &a);
            assert_eq!(of_the_day(&others), (Way::Arming, 50.0 - 30.0));
            others.pick(0);
            others.exchange(&mut a, &mut None, Align::Automatic);
            // the arming of the log opened as A is 50 s before B's boot
            assert_eq!(state(&others), (vec!["a", "c", "day"], Some("a")));
            assert_eq!(of_the_day(&others), (Way::Group, -50.0 - 30.0));
            (a, others)
        };
        let by_b = (Way::Arming, 20.0 - 30.0);

        let (b, mut others) = open();
        others.close_compared(&b, Align::Automatic).unwrap();
        assert_eq!(of_the_day(&others), by_b);
        let (b, mut others) = open();
        others.line_up(&b, Align::Automatic);
        assert_eq!(of_the_day(&others), by_b);

        // another that closes leaves it, and so does one that lands
        let (b, mut others) = open();
        others.add(&b, vehicle("d", 200, 60.0), None, Align::Automatic);
        others.close_compared(&b, Align::Automatic).unwrap();
        assert_eq!(of_the_day(&others), (Way::Group, -50.0 - 30.0));
        // with all of them closed, the next go by the A there is
        others.close_all();
        add_two(&mut others, &b);
        assert_eq!(of_the_day(&others), by_b);
    }

    #[test]
    fn an_offset_set_by_hand_stays_when_a_log_opens_or_closes() {
        let a = vehicle("a", 0, 50.0);
        let mut others = Others::default();
        let offsets = |others: &Others| -> Vec<f64> { others.iter().map(Other::offset).collect() };
        for (name, later) in [("far", 800), ("hand", 850)] {
            others.add(&a, vehicle(name, later, 50.0), None, Align::Automatic);
        }
        assert_eq!(offsets(&others), [0.0, 50.0]);
        others.compared_mut().unwrap().by_hand = Some(3.0);
        // one that links them to A moves the other alone
        others.add(&a, vehicle("link", 400, 50.0), None, Align::Automatic);
        assert_eq!(offsets(&others), [800.0, 3.0, 400.0]);
        assert_eq!(others.iter().nth(1).unwrap().lineup.offset, 850.0);
        others.close_compared(&a, Align::Automatic).unwrap();
        assert_eq!(offsets(&others), [0.0, 3.0]);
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
