//! Lining another log up with A: the offset that moves its times onto A's
//! clock, worked out from the two logs at their arming, at their start or
//! by the wall clock, and what the row above the plot says about it. A
//! time `t` of the other's is drawn at `t + offset` on A's clock.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::letter::Letter;
use crate::model::LoadedLog;

/// The least time, in seconds, two logs share on the wall clock for it to
/// line them up by itself. One vehicle's logs can follow each other
/// without a gap, and the GPS time in each is off by a fraction of a
/// second, so such a pair may seem to share a moment.
const LEAST_SHARED: f64 = 1.0;

/// How the logs beside A are asked to line up with it on the time axis:
/// the ways worked out from the logs. The way one did is its [`Way`]. An
/// offset set by hand lasts only while its log is open, and is not one of
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Align {
    /// By UTC a log that shares time with A, and at arming any other.
    #[default]
    Automatic,
    /// Each log's arming at the same moment.
    Arming,
    /// Each log's earliest time at the same moment.
    Start,
    /// The same moment on the wall clock, through the logs' GPS time.
    Utc,
}

impl Align {
    pub const ALL: [Align; 4] = [Align::Automatic, Align::Arming, Align::Start, Align::Utc];

    /// What the alignment's box lists it as.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Align::Automatic => "Automatic",
            Align::Arming => Way::Arming.label(),
            Align::Start => Way::Start.label(),
            Align::Utc => Way::Utc.label(),
        }
    }
}

/// The way a log lined up with A, whatever was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Each log's arming at the same moment.
    Arming,
    /// Each log's earliest time at the same moment.
    Start,
    /// The same moment on the wall clock, through the logs' GPS time.
    Utc,
}

impl Way {
    /// What the alignment's box says.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Way::Arming => "At arming",
            Way::Start => "At the start",
            Way::Utc => "By UTC",
        }
    }

    /// The same within a line: `by UTC, +12.0 s`.
    #[must_use]
    pub fn phrase(self) -> &'static str {
        match self {
            Way::Arming => "at arming",
            Way::Start => "at the start",
            Way::Utc => "by UTC",
        }
    }
}

/// How a log lines up with A.
#[derive(Debug, Clone, PartialEq)]
pub struct Lineup {
    /// Seconds added to its times to put them on A's clock.
    pub offset: f64,
    /// The way that took effect: the one chosen, or the one it came to.
    pub took: Way,
    /// The two times put together, each on its own log's clock, A's then
    /// the other's: the armings or the starts, or what stood in for them.
    /// None by UTC, and with nothing to line up.
    pub at: Option<(f64, f64)>,
    /// What stood in for what was asked, or why it did not hold.
    pub note: Option<Note>,
}

/// Which log of the two lacks what a lineup asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lacking {
    A,
    Other,
    Both,
}

impl Lacking {
    /// Whether A lacks it, and whether the other does; None when neither.
    fn of(a: bool, other: bool) -> Option<Self> {
        match (a, other) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::A),
            (false, true) => Some(Self::Other),
            (false, false) => None,
        }
    }

    /// `A`, the other's letter, or `either log` when both.
    fn whose(self, letter: Letter) -> String {
        match self {
            Self::A => Letter::A.to_string(),
            Self::Other => letter.to_string(),
            Self::Both => "either log".to_string(),
        }
    }
}

/// What a lineup had to do without. Kept as what it is and worded when it
/// shows, since the other log's letter changes as logs before it close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// Without an arming, the log's start stands in.
    Arming(Lacking),
    /// By UTC could not hold, so at arming took effect, perhaps without
    /// an arming.
    GpsTime {
        gps: Lacking,
        arming: Option<Lacking>,
    },
    /// There is nothing to line up by.
    TimedRecord(Lacking),
}

impl Note {
    /// The note as the row says it, the other log called `letter`.
    #[must_use]
    pub fn text(self, letter: Letter) -> String {
        match self {
            Self::Arming(Lacking::Both) => {
                "No arming in either log; their starts stand in".to_string()
            }
            Self::Arming(lacking) => {
                format!(
                    "No arming in {}; its start stands in",
                    lacking.whose(letter)
                )
            }
            Self::GpsTime { gps, arming } => {
                let why = format!("No GPS time in {}; lined up at arming", gps.whose(letter));
                match arming {
                    Some(lacking) => format!("{why}. {}", Self::Arming(lacking).text(letter)),
                    None => why,
                }
            }
            Self::TimedRecord(lacking) => {
                format!(
                    "No timed record in {}; nothing to line up",
                    lacking.whose(letter)
                )
            }
        }
    }
}

/// How `b` lines up with `a` under `align`. By itself, a log that shares
/// time with `a` lines up by UTC, and any other at arming: at its true
/// time it would lie outside `a`, with nothing to compare. At arming, a log
/// with no arming lines up at its start, and the note names it; by UTC, a
/// pair without a GPS time in both falls back to at arming, and the note
/// says why. A log with no timed record lines up at no offset.
#[must_use]
pub fn line_up(a: &LoadedLog, b: &LoadedLog, align: Align) -> Lineup {
    let start = |log: &LoadedLog| log.time_range().map(|range| *range.start());
    match align {
        // what stands in for a GPS time was not asked for, so there is no
        // note on the lack of one
        Align::Automatic => utc_offset(a, b)
            .filter(|&offset| shared(a, b, offset) > LEAST_SHARED)
            .map_or_else(|| line_up(a, b, Align::Arming), by_utc),
        Align::Utc => {
            if let Some(offset) = utc_offset(a, b) {
                return by_utc(offset);
            }
            let mut lineup = line_up(a, b, Align::Arming);
            // lined up at nothing, the lineup says so by itself
            if lineup.at.is_some()
                && let Some(gps) = Lacking::of(a.time_base.is_none(), b.time_base.is_none())
            {
                let arming = match lineup.note {
                    Some(Note::Arming(lacking)) => Some(lacking),
                    _ => None,
                };
                lineup.note = Some(Note::GpsTime { gps, arming });
            }
            lineup
        }
        Align::Arming => {
            let (Some(at_a), Some(at_b)) =
                (a.armed.or_else(|| start(a)), b.armed.or_else(|| start(b)))
            else {
                return untimed(a, b, Way::Arming);
            };
            let note = Lacking::of(a.armed.is_none(), b.armed.is_none()).map(Note::Arming);
            Lineup {
                offset: at_a - at_b,
                took: Way::Arming,
                at: Some((at_a, at_b)),
                note,
            }
        }
        Align::Start => {
            let (Some(at_a), Some(at_b)) = (start(a), start(b)) else {
                return untimed(a, b, Way::Start);
            };
            Lineup {
                offset: at_a - at_b,
                took: Way::Start,
                at: Some((at_a, at_b)),
                note: None,
            }
        }
    }
}

/// The offset that puts the wall clocks of the two together; None without
/// a GPS time in both.
fn utc_offset(a: &LoadedLog, b: &LoadedLog) -> Option<f64> {
    Some((b.boot_unix_ms()? - a.boot_unix_ms()?) as f64 / 1000.0)
}

/// The lineup by UTC, at `offset`.
fn by_utc(offset: f64) -> Lineup {
    Lineup {
        offset,
        took: Way::Utc,
        at: None,
        note: None,
    }
}

/// The seconds `a` and `b` share, `b` moved onto A's clock by `offset`:
/// below zero when they lie apart, and zero when a log has no timed record.
fn shared(a: &LoadedLog, b: &LoadedLog, offset: f64) -> f64 {
    let (Some(a), Some(b)) = (a.time_range(), b.time_range()) else {
        return 0.0;
    };
    a.end().min(b.end() + offset) - a.start().max(b.start() + offset)
}

/// No offset, for a pair one of whose logs has no timed record to line
/// up by.
fn untimed(a: &LoadedLog, b: &LoadedLog, took: Way) -> Lineup {
    let lacking = Lacking::of(a.time_range().is_none(), b.time_range().is_none());
    Lineup {
        offset: 0.0,
        took,
        at: None,
        note: lacking.map(Note::TimedRecord),
    }
}

/// What is said of a log that, moved onto A's clock by `offset`, shares no
/// time with A: which way and how far apart they lie, `starts 1 h 51 min
/// after A ends`. None when they overlap, or a log has no time.
#[must_use]
pub fn apart(
    a: Option<RangeInclusive<f64>>,
    b: Option<RangeInclusive<f64>>,
    offset: f64,
) -> Option<String> {
    let (a, b) = (a?, b?);
    let (b_start, b_end) = (b.start() + offset, b.end() + offset);
    if b_start > *a.end() {
        Some(format!("starts {} after A ends", span(b_start - a.end())))
    } else if b_end < *a.start() {
        Some(format!("ends {} before A starts", span(a.start() - b_end)))
    } else {
        None
    }
}

/// A gap, to the minute past a minute: `1 h 51 min`, `12 min`, `40 s`.
fn span(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    let (hours, minutes) = (whole / 3600, whole % 3600 / 60);
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else if minutes > 0 {
        format!("{minutes} min")
    } else {
        format!("{whole} s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dflog::Log;

    use crate::demo::{self, Flight};
    use crate::model::testlog;

    /// The log of [`testlog::timed_bytes`].
    fn log(times: &[f64], armed: Option<f64>, fix: Option<(f64, u64)>) -> LoadedLog {
        let bytes = testlog::timed_bytes(times, armed, fix);
        LoadedLog::build(Log::from_bytes(&bytes), "t.bin".into())
    }

    #[test]
    fn b_lines_up_at_arming_at_the_start_or_by_utc() {
        // A armed at 45 s of 10..500, B at 33 s of 5..520; B booted an hour
        // after A, both fixed a minute after boot
        let a = log(&[10.0, 500.0], Some(45.0), Some((60.0, 400_000_000)));
        let b = log(&[5.0, 520.0], Some(33.0), Some((60.0, 403_600_000)));
        let at_arming = line_up(&a, &b, Align::Arming);
        assert_eq!(
            at_arming,
            Lineup {
                offset: 12.0,
                took: Way::Arming,
                at: Some((45.0, 33.0)),
                note: None,
            }
        );
        let at_start = line_up(&a, &b, Align::Start);
        assert_eq!(at_start.at, Some((10.0, 5.0)));
        assert!((at_start.offset - 5.0).abs() < 1e-9);
        let by_utc = line_up(&a, &b, Align::Utc);
        assert_eq!((by_utc.offset, by_utc.took), (3600.0, Way::Utc));
        assert_eq!(by_utc.note, None);
    }

    #[test]
    fn by_itself_a_log_that_shares_time_lines_up_by_utc_and_any_other_at_arming() {
        // A of 10..500, armed at 45 s, its fix a minute after boot
        let fix = 400_000_000;
        let a = log(&[10.0, 500.0], Some(45.0), Some((60.0, fix)));
        // 5..520 armed at 33 s, booted `later` seconds after A
        let after = |later: f64| {
            let ms = fix.strict_add_signed((later * 1000.0) as i64);
            log(&[5.0, 520.0], Some(33.0), Some((60.0, ms)))
        };
        let auto = |a: &LoadedLog, b: &LoadedLog| {
            let lineup = line_up(a, b, Align::Automatic);
            assert_eq!(lineup.note, None);
            (lineup.took, lineup.offset)
        };
        assert_eq!(auto(&a, &after(100.0)), (Way::Utc, 100.0));
        assert_eq!(auto(&a, &after(-100.0)), (Way::Utc, -100.0));
        // B starts two seconds before A ends, then half a second before,
        // which GPS time cannot tell from not at all, then after it
        assert_eq!(auto(&a, &after(493.0)), (Way::Utc, 493.0));
        assert_eq!(auto(&a, &after(494.5)), (Way::Arming, 12.0));
        assert_eq!(auto(&a, &after(600.0)), (Way::Arming, 12.0));
        // and the same where B ends about when A starts
        assert_eq!(auto(&a, &after(-508.0)), (Way::Utc, -508.0));
        assert_eq!(auto(&a, &after(-509.5)), (Way::Arming, 12.0));
        assert_eq!(auto(&a, &after(-3600.0)), (Way::Arming, 12.0));

        // two that share time with each other and not with A go at arming
        // each, and by UTC once one of them is A
        let (c, d) = (after(3600.0), after(3660.0));
        assert_eq!(auto(&a, &c), (Way::Arming, 12.0));
        assert_eq!(auto(&a, &d), (Way::Arming, 12.0));
        assert_eq!(auto(&c, &d), (Way::Utc, 60.0));

        // without a GPS time in either: arming, with nothing said of it
        let no_fix = log(&[5.0, 520.0], Some(33.0), None);
        assert_eq!(auto(&a, &no_fix), (Way::Arming, 12.0));
        assert_eq!(auto(&no_fix, &a), (Way::Arming, -12.0));
        // and arming's own ways to do without
        let unarmed = log(&[5.0, 520.0], None, None);
        let lineup = line_up(&a, &unarmed, Align::Automatic);
        assert_eq!((lineup.took, lineup.at), (Way::Arming, Some((45.0, 5.0))));
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No arming in B; its start stands in")
        );
        let untimed = log(&[], None, None);
        assert_eq!(line_up(&a, &untimed, Align::Automatic).at, None);
    }

    /// What the row says of a lineup of B.
    fn said(lineup: &Lineup) -> Option<String> {
        lineup.note.map(|note| note.text(Letter::B))
    }

    #[test]
    fn a_log_that_lacks_what_is_asked_falls_back_and_says_so() {
        let armed = log(&[10.0, 500.0], Some(45.0), Some((60.0, 400_000_000)));
        let unarmed = log(&[5.0, 520.0], None, None);
        // no arming in B: its start stands in, named
        let lineup = line_up(&armed, &unarmed, Align::Arming);
        assert_eq!(lineup.at, Some((45.0, 5.0)));
        assert!((lineup.offset - 40.0).abs() < 1e-9);
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No arming in B; its start stands in")
        );
        // by the letter the log has when the note is read
        assert_eq!(
            lineup
                .note
                .map(|note| note.text(Letter::of_other(1)))
                .as_deref(),
            Some("No arming in C; its start stands in")
        );
        assert_eq!(
            said(&line_up(&unarmed, &unarmed, Align::Arming)).as_deref(),
            Some("No arming in either log; their starts stand in")
        );
        // and in A: A's start with B's arming
        let lineup = line_up(&unarmed, &armed, Align::Arming);
        assert_eq!(lineup.at, Some((5.0, 45.0)));
        assert!((lineup.offset + 40.0).abs() < 1e-9);
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No arming in A; its start stands in")
        );
        // no GPS time in B: at arming instead, and why
        let lineup = line_up(&armed, &unarmed, Align::Utc);
        assert_eq!((lineup.offset, lineup.took), (40.0, Way::Arming));
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No GPS time in B; lined up at arming. No arming in B; its start stands in")
        );
        let lineup = line_up(&armed, &armed, Align::Utc);
        assert_eq!((lineup.offset, lineup.took), (0.0, Way::Utc));

        // a log with no timed record lines up at nothing
        let untimed = log(&[], None, None);
        let lineup = line_up(&untimed, &armed, Align::Start);
        assert_eq!((lineup.offset, lineup.at), (0.0, None));
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No timed record in A; nothing to line up")
        );
        assert_eq!(
            said(&line_up(&armed, &untimed, Align::Arming)).as_deref(),
            Some("No timed record in B; nothing to line up")
        );
        // by UTC, the same, with no claim of a lineup at arming before it
        let lineup = line_up(&armed, &untimed, Align::Utc);
        assert_eq!((lineup.took, lineup.at), (Way::Arming, None));
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No timed record in B; nothing to line up")
        );
    }

    #[test]
    fn two_flights_that_share_no_time_say_how_far_apart_they_lie() {
        assert_eq!(apart(Some(0.0..=100.0), Some(0.0..=50.0), 20.0), None);
        assert_eq!(apart(Some(0.0..=100.0), Some(0.0..=50.0), 90.0), None);
        assert_eq!(
            apart(Some(0.0..=100.0), Some(0.0..=50.0), 140.0).as_deref(),
            Some("starts 40 s after A ends")
        );
        assert_eq!(
            apart(Some(100.0..=200.0), Some(0.0..=50.0), -900.0).as_deref(),
            Some("ends 15 min before A starts")
        );
        assert_eq!(apart(None, Some(0.0..=50.0), 0.0), None);
        assert_eq!(span(3.0 * 3600.0 + 59.9), "3 h 0 min");
    }

    #[test]
    fn the_demo_pair_by_utc_lies_apart_by_the_gap_its_ranges_give() {
        let flight =
            |f: Flight| LoadedLog::build(Log::from_source(demo::bytes(f).into()), f.name().into());
        let (a, b) = (flight(Flight::A), flight(Flight::B));
        // at arming, the two flights line up 12 s apart
        let lineup = line_up(&a, &b, Align::Arming);
        assert!((lineup.offset - 12.0).abs() < 1e-9, "{}", lineup.offset);
        // and so by itself, as they share no time
        assert_eq!(line_up(&a, &b, Align::Automatic), lineup);
        // by UTC, B booted two hours after A and flies after it ends
        let lineup = line_up(&a, &b, Align::Utc);
        assert!((lineup.offset - 7200.0).abs() < 1e-9, "{}", lineup.offset);
        let gap = b.time_range().unwrap().start() + 7200.0 - a.time_range().unwrap().end();
        let minutes = (gap / 60.0).floor() as u64;
        assert_eq!(
            apart(a.time_range(), b.time_range(), lineup.offset),
            Some(format!(
                "starts {} h {} min after A ends",
                minutes / 60,
                minutes % 60
            ))
        );
        assert_eq!(minutes / 60, 1, "{gap} s");
    }
}
