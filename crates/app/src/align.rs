//! Lining the other logs up with A: the offset that moves the times of each
//! onto A's clock, worked out at arming, at the start or by the wall clock,
//! and what the row above the plot says about it. A time `t` of another's
//! is drawn at `t + offset` on A's clock.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::letter::Letter;
use crate::model::{LoadedLog, LogId};

/// The time, in seconds, two logs share on the wall clock at the least to
/// be linked by it. One vehicle's logs can follow each other without a gap,
/// and the GPS time in each is off by a fraction of a second, so such a
/// pair may seem to share a moment.
const LEAST_SHARED: f64 = 1.0;

/// How the logs beside A are asked to line up with it on the time axis:
/// the ways worked out from the logs. The way one did is its [`Way`]. An
/// offset set by hand lasts only while its log is open, and is not one of
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Align {
    /// By UTC the logs that share time, also through one another, and at
    /// arming a group of them apart from A's; see [`together`].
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
    /// The arming of one log of its group with that of one of A's group,
    /// and the wall clock within each. Where the two are this log and A,
    /// it is [`Way::Arming`].
    Group,
}

impl Way {
    /// What the alignment's box says.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Way::Arming => "At arming",
            Way::Start => "At the start",
            Way::Utc => "By UTC",
            Way::Group => "By group",
        }
    }

    /// The same within a line: `by UTC, +12.0 s`.
    #[must_use]
    pub fn phrase(self) -> &'static str {
        match self {
            Way::Arming => "at arming",
            Way::Start => "at the start",
            Way::Utc => "by UTC",
            Way::Group => "by group",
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
    /// The two times put together, on A's clock and on the other's: the
    /// armings or the starts, or what stood in for them, by group those of
    /// the two logs that stand for the groups. None by UTC, and with
    /// nothing to line up.
    pub at: Option<(f64, f64)>,
    /// What stood in for what was asked, or why it did not hold.
    pub note: Option<Note>,
}

impl Lineup {
    /// No offset, for a log not lined up yet, or one there is nothing to
    /// line up by.
    pub const NONE: Lineup = Lineup {
        offset: 0.0,
        took: Way::Arming,
        at: None,
        note: None,
    };

    /// The lineup by UTC, at `offset`.
    fn utc(offset: f64) -> Lineup {
        Lineup {
            offset,
            took: Way::Utc,
            ..Lineup::NONE
        }
    }
}

/// Which log of the two, or which one's group, lacks what a lineup asks
/// for.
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
    /// Without an arming in the whole of a group, a start in it stands in.
    GroupArming(Lacking),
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
            Self::GroupArming(Lacking::Both) => {
                "No arming in either group; their starts stand in".to_string()
            }
            Self::GroupArming(lacking) => {
                format!(
                    "No arming in {}'s group; a start stands in",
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

/// How each of `others` lines up with `a` under `align`, in their order.
/// Automatic takes them as a set, as [`together`] says; the other choices
/// take each with `a` alone. At arming, a log with no arming lines up at its
/// start, and the note names it; by UTC, a pair without a GPS time in both
/// falls back to at arming, and the note says why. A log with no timed
/// record lines up at no offset.
#[must_use]
pub fn line_up(
    a: &LoadedLog,
    others: &[&LoadedLog],
    opened_as_a: LogId,
    align: Align,
) -> Vec<Lineup> {
    let each = |way: fn(&LoadedLog, &LoadedLog) -> Lineup| {
        others.iter().map(|other| way(a, other)).collect()
    };
    match align {
        Align::Automatic => together(a, others, opened_as_a),
        Align::Arming => each(at_arming),
        Align::Start => each(at_start),
        Align::Utc => each(by_utc),
    }
}

/// How `others` line up with `a` as a set. Logs that share time on the wall
/// clock, each with the next if not all with one, form a group, and one
/// that shares none is a group by itself. Within a group UTC holds, so
/// every log keeps its true distance from the others. Two groups go by
/// their anchors, whose armings meet: at its true time a group apart from
/// A's would lie outside `a`, with nothing to compare. Which logs those are,
/// as [`Anchor::of`] says, depends on the logs and on `opened_as_a`, the
/// one that was opened as A, and not on which of them `a` is, so another
/// log made A moves none of them.
///
/// What stands in for a GPS time was not asked for, so there is no note on
/// the lack of one.
fn together(a: &LoadedLog, others: &[&LoadedLog], opened_as_a: LogId) -> Vec<Lineup> {
    let logs: Vec<&LoadedLog> = std::iter::once(a).chain(others.iter().copied()).collect();
    let groups = groups(&logs);
    let anchor_of = |group: usize| {
        let members = logs.iter().zip(&groups).filter(|(_, g)| **g == group);
        let members: Vec<&LoadedLog> = members.map(|(log, _)| *log).collect();
        Anchor::of(&members, opened_as_a)
    };
    let of_a = anchor_of(groups[0]);
    let line_up = |(b, &group): (&&LoadedLog, &usize)| {
        if group == groups[0]
            && let Some(offset) = utc_offset(a, b)
        {
            return Lineup::utc(offset);
        }
        match (&of_a, anchor_of(group)) {
            (Some(of_a), Some(of_b)) if of_a.log.id != a.id || of_b.log.id != b.id => {
                let at = (of_a.on_clock_of(a), of_b.on_clock_of(b));
                Lineup {
                    offset: at.0 - at.1,
                    took: Way::Group,
                    at: Some(at),
                    note: Lacking::of(of_a.is_start, of_b.is_start).map(Note::GroupArming),
                }
            }
            // the two are the anchors, or one of them has no time
            _ => at_arming(a, b),
        }
    };
    others.iter().zip(&groups[1..]).map(line_up).collect()
}

/// The group each of `logs` is in, as a number the logs of one share: two
/// logs are in one when they share more than [`LEAST_SHARED`] on the wall
/// clock, or when others in it link them.
fn groups(logs: &[&LoadedLog]) -> Vec<usize> {
    // each on the wall clock, so a pair is linked or not whichever of the
    // two comes first
    let covered: Vec<Option<RangeInclusive<f64>>> = logs
        .iter()
        .map(|log| log.time_range_moved(log.boot_unix_ms()? as f64 / 1000.0))
        .collect();
    let linked = |i: usize, j: usize| {
        covered[i]
            .as_ref()
            .zip(covered[j].as_ref())
            .is_some_and(|(x, y)| x.end().min(*y.end()) - x.start().max(*y.start()) > LEAST_SHARED)
    };
    let mut groups: Vec<usize> = (0..logs.len()).collect();
    for i in 1..logs.len() {
        for j in 0..i {
            if linked(i, j) {
                let (from, to) = (groups[i], groups[j]);
                for group in groups.iter_mut().filter(|group| **group == from) {
                    *group = to;
                }
            }
        }
    }
    groups
}

/// The log that stands for its group, and the moment of it that meets the
/// other groups'.
struct Anchor<'a> {
    log: &'a LoadedLog,
    /// The moment, on the log's own clock: its arming or its start.
    at: f64,
    /// Whether it is a start, as no log of the group has an arming.
    is_start: bool,
}

impl<'a> Anchor<'a> {
    /// The anchor of `group`: of the logs that armed, or of all where none
    /// did, the one opened as A if it is among them, else the first to arm,
    /// or to start. None without a timed record.
    fn of(group: &[&'a LoadedLog], opened_as_a: LogId) -> Option<Self> {
        let first = |time: fn(&LoadedLog) -> Option<f64>| {
            group
                .iter()
                .filter_map(|&log| Some((log, time(log)?)))
                .min_by(|(x, at_x), (y, at_y)| {
                    // a log without a GPS time is alone in its group
                    let wall = |log: &LoadedLog, at: f64| {
                        log.boot_unix_ms().map_or(at, |ms| ms as f64 / 1000.0 + at)
                    };
                    let after = |log: &LoadedLog| log.id != opened_as_a;
                    after(x)
                        .cmp(&after(y))
                        .then(wall(x, *at_x).total_cmp(&wall(y, *at_y)))
                })
        };
        let anchor = |is_start: bool| move |(log, at)| Anchor { log, at, is_start };
        first(|log| log.armed)
            .map(anchor(false))
            .or_else(|| first(start).map(anchor(true)))
    }

    /// The moment on the clock of `log`, one of the same group.
    fn on_clock_of(&self, log: &LoadedLog) -> f64 {
        // none only in a group of one, whose anchor is the log
        self.at + utc_offset(log, self.log).unwrap_or(0.0)
    }
}

/// How `b` lines up with `a` at their armings, the start of one without an
/// arming standing in.
fn at_arming(a: &LoadedLog, b: &LoadedLog) -> Lineup {
    let (Some(at_a), Some(at_b)) = (a.armed.or_else(|| start(a)), b.armed.or_else(|| start(b)))
    else {
        return untimed(a, b, Way::Arming);
    };
    Lineup {
        offset: at_a - at_b,
        took: Way::Arming,
        at: Some((at_a, at_b)),
        note: Lacking::of(a.armed.is_none(), b.armed.is_none()).map(Note::Arming),
    }
}

/// How `b` lines up with `a` at their starts.
fn at_start(a: &LoadedLog, b: &LoadedLog) -> Lineup {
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

/// How `b` lines up with `a` by UTC, or at arming where one of them has no
/// GPS time.
fn by_utc(a: &LoadedLog, b: &LoadedLog) -> Lineup {
    if let Some(offset) = utc_offset(a, b) {
        return Lineup::utc(offset);
    }
    let mut lineup = at_arming(a, b);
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

/// The log's earliest time.
fn start(log: &LoadedLog) -> Option<f64> {
    log.time_range().map(|range| *range.start())
}

/// The offset that puts the wall clocks of the two together; None without
/// a GPS time in both.
fn utc_offset(a: &LoadedLog, b: &LoadedLog) -> Option<f64> {
    Some((b.boot_unix_ms()? - a.boot_unix_ms()?) as f64 / 1000.0)
}

/// No offset, for a pair one of whose logs has no timed record to line
/// up by.
fn untimed(a: &LoadedLog, b: &LoadedLog, took: Way) -> Lineup {
    let lacking = Lacking::of(start(a).is_none(), start(b).is_none());
    Lineup {
        took,
        note: lacking.map(Note::TimedRecord),
        ..Lineup::NONE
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

    /// How `b` lines up with `a`, the two alone open.
    fn pair(a: &LoadedLog, b: &LoadedLog, align: Align) -> Lineup {
        line_up(a, &[b], a.id, align).remove(0)
    }

    #[test]
    fn b_lines_up_at_arming_at_the_start_or_by_utc() {
        // A armed at 45 s of 10..500, B at 33 s of 5..520; B booted an hour
        // after A, both fixed a minute after boot
        let a = log(&[10.0, 500.0], Some(45.0), Some((60.0, 400_000_000)));
        let b = log(&[5.0, 520.0], Some(33.0), Some((60.0, 403_600_000)));
        let at_arming = pair(&a, &b, Align::Arming);
        assert_eq!(
            at_arming,
            Lineup {
                offset: 12.0,
                took: Way::Arming,
                at: Some((45.0, 33.0)),
                note: None,
            }
        );
        let at_start = pair(&a, &b, Align::Start);
        assert_eq!(at_start.at, Some((10.0, 5.0)));
        assert!((at_start.offset - 5.0).abs() < 1e-9);
        let by_utc = pair(&a, &b, Align::Utc);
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
            let lineup = pair(a, b, Align::Automatic);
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

        // without a GPS time in either: arming, with nothing said of it
        let no_fix = log(&[5.0, 520.0], Some(33.0), None);
        assert_eq!(auto(&a, &no_fix), (Way::Arming, 12.0));
        assert_eq!(auto(&no_fix, &a), (Way::Arming, -12.0));
        // and arming's own ways to do without
        let unarmed = log(&[5.0, 520.0], None, None);
        let lineup = pair(&a, &unarmed, Align::Automatic);
        assert_eq!((lineup.took, lineup.at), (Way::Arming, Some((45.0, 5.0))));
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No arming in B; its start stands in")
        );
        let untimed = log(&[], None, None);
        assert_eq!(pair(&a, &untimed, Align::Automatic).at, None);
    }

    /// A log from 10 s to 500 s after its boot, which was `boot` seconds
    /// after a day's start on the wall clock, armed at `armed`.
    fn vehicle(boot: f64, armed: Option<f64>) -> LoadedLog {
        let ms = 400_000_000_u64.strict_add_signed((boot * 1000.0) as i64);
        log(&[10.0, 500.0], armed, Some((20.0, ms)))
    }

    /// How the logs after the first line up with it by themselves, the one
    /// at `opened` the one opened as A: each one's way and offset.
    fn set(logs: &[&LoadedLog], opened: usize) -> Vec<(Way, f64)> {
        line_up(logs[0], &logs[1..], logs[opened].id, Align::Automatic)
            .into_iter()
            .map(|lineup| {
                // what is put together is what the offset comes from
                let at = lineup.at.map(|(of_a, of_b)| of_a - of_b);
                assert!(at.is_none_or(|offset| offset.to_bits() == lineup.offset.to_bits()));
                (lineup.took, lineup.offset)
            })
            .collect()
    }

    #[test]
    fn logs_linked_through_one_another_go_by_utc_until_the_link_closes() {
        // each shares time with the one before it alone
        let a = vehicle(0.0, Some(30.0));
        let b = vehicle(400.0, Some(40.0));
        let c = vehicle(800.0, Some(50.0));
        let by_utc = [(Way::Utc, 400.0), (Way::Utc, 800.0)];
        assert_eq!(set(&[&a, &b, &c], 0), by_utc);
        assert_eq!(set(&[&a, &c, &b], 0), [by_utc[1], by_utc[0]]);
        assert_eq!(
            set(&[&c, &b, &a], 0),
            [(Way::Utc, -400.0), (Way::Utc, -800.0)]
        );
        // without the one between them, at arming, each its own
        assert_eq!(set(&[&a, &c], 0), [(Way::Arming, -20.0)]);

        // the first and the last joined at last by the log after them both
        let d = vehicle(1200.0, None);
        assert_eq!(
            set(&[&a, &d, &b, &c], 0),
            [(Way::Utc, 1200.0), (Way::Utc, 400.0), (Way::Utc, 800.0)]
        );
    }

    #[test]
    fn a_group_apart_keeps_step_and_its_first_arming_meets_a_s() {
        let a = vehicle(0.0, Some(30.0));
        // an hour on, 100 s apart; the one that booted last armed first
        let b = vehicle(3600.0, Some(210.0));
        let c = vehicle(3700.0, Some(100.0));
        // C's 100 s is B's 200 s
        let both = [(Way::Group, 30.0 - 200.0), (Way::Arming, 30.0 - 100.0)];
        assert_eq!(set(&[&a, &b, &c], 0), both);
        assert_eq!(set(&[&a, &c, &b], 0), [both[1], both[0]]);
        let lineups = line_up(&a, &[&b, &c], a.id, Align::Automatic);
        assert_eq!(lineups[0].at, Some((30.0, 200.0)));
        assert_eq!(lineups[0].note, None);
        // each at its own arming where that is what was asked
        let armings = line_up(&a, &[&b, &c], a.id, Align::Arming);
        assert_eq!(armings[0].offset, 30.0 - 210.0);

        // A without a GPS time is alone, and the two keep step beside it
        let alone = log(&[10.0, 500.0], Some(30.0), None);
        assert_eq!(set(&[&alone, &b, &c], 0), both);
        // and so is another log without one
        assert_eq!(
            set(&[&a, &b, &alone, &c], 0),
            [both[0], (Way::Arming, 0.0), both[1]]
        );
    }

    #[test]
    fn a_flight_of_another_day_meets_the_arming_of_the_log_opened_as_a() {
        // six launched in turn, three minutes apart, the last opened as A
        let mission: Vec<LoadedLog> = (0..6)
            .map(|i| vehicle(180.0 * f64::from(i), Some(30.0 + f64::from(i))))
            .collect();
        let other_day = vehicle(86_400.0, Some(50.0));
        let mut logs = vec![&mission[5], &other_day];
        logs.extend(&mission[..5]);
        let lined = set(&logs, 0);
        assert_eq!(lined[0], (Way::Arming, 35.0 - 50.0));
        for (i, lineup) in lined[1..].iter().enumerate() {
            assert_eq!(*lineup, (Way::Utc, -180.0 * (5.0 - i as f64)));
        }
        // the first of them made A: the flight's arming still meets that of
        // the last, the log opened as A, and not the new A's
        logs.swap(0, 2);
        let lined = set(&logs, 2);
        assert_eq!(lined[0], (Way::Group, 5.0 * 180.0 + 35.0 - 50.0));
        assert_eq!(lined[1], (Way::Utc, 5.0 * 180.0));
        // chosen afresh, the armings of the two meet
        assert_eq!(set(&logs, 0)[0], (Way::Arming, 30.0 - 50.0));
    }

    #[test]
    fn a_start_stands_in_for_a_group_in_which_no_log_armed() {
        let said = |logs: &[&LoadedLog]| -> Vec<_> {
            let lineups = line_up(logs[0], &logs[1..], logs[0].id, Align::Automatic);
            (0..)
                .map(Letter::of_other)
                .zip(lineups)
                .map(|(letter, l)| (l.took, l.at, l.note.map(|note| note.text(letter))))
                .collect()
        };
        let armed = vehicle(0.0, Some(30.0));
        let [b, c] = [3700.0, 3600.0].map(|boot| vehicle(boot, None));
        // C started first, at 10 s on its clock, 90 s before B booted
        assert_eq!(
            said(&[&armed, &b, &c]),
            [
                (
                    Way::Group,
                    Some((30.0, -90.0)),
                    Some("No arming in B's group; a start stands in".into())
                ),
                (
                    Way::Arming,
                    Some((30.0, 10.0)),
                    Some("No arming in C; its start stands in".into())
                ),
            ]
        );
        // A without an arming, and a log of its group with one, 100 s on
        let a = vehicle(0.0, None);
        let with_a = vehicle(100.0, Some(40.0));
        let alone = vehicle(9000.0, Some(60.0));
        assert_eq!(
            said(&[&a, &with_a, &alone]),
            [
                (Way::Utc, None, None),
                (Way::Group, Some((140.0, 60.0)), None),
            ]
        );
        // none in A's group: A's start, though another started before it
        let before = vehicle(-100.0, None);
        assert_eq!(
            said(&[&a, &before, &alone])[1],
            (
                Way::Arming,
                Some((10.0, 60.0)),
                Some("No arming in A; its start stands in".into())
            )
        );
        // nor in the other
        assert_eq!(
            said(&[&a, &before, &b, &c])[1],
            (
                Way::Group,
                Some((10.0, -90.0)),
                Some("No arming in either group; their starts stand in".into())
            )
        );
        // A of another group than the log opened as A, which its first
        // start stands for
        let lineup = &line_up(&b, &[&c, &alone], alone.id, Align::Automatic)[1];
        assert_eq!((lineup.took, lineup.at), (Way::Group, Some((-90.0, 60.0))));
        assert_eq!(
            lineup.note.map(|note| note.text(Letter::B)).as_deref(),
            Some("No arming in A's group; a start stands in")
        );
        // a log with no timed record goes nowhere, and holds up no other
        let untimed = log(&[], None, None);
        let with_one = said(&[&armed, &untimed, &c]);
        assert_eq!(with_one[0].1, None);
        assert_eq!(with_one[1].1, Some((30.0, 10.0)));
        let nothing = "No timed record in A; nothing to line up";
        for (took, at, why) in said(&[&untimed, &b, &c]) {
            assert_eq!(
                (took, at, why.as_deref()),
                (Way::Arming, None, Some(nothing))
            );
        }
    }

    #[test]
    fn another_log_made_a_moves_none_whatever_logs_are_open() {
        // two chains, a flight alone, and logs that lack a clock, an arming
        // or both
        let pool = [
            vehicle(0.0, Some(50.0)),
            vehicle(400.0, None),
            vehicle(800.0, Some(12.5)),
            vehicle(7200.0, Some(300.0)),
            vehicle(7300.0, Some(40.25)),
            vehicle(20_000.0, None),
            log(&[5.0, 300.0], Some(33.0), None),
            log(&[7.0, 90.0], None, None),
        ];
        let mut moved = 0;
        for open in 1_u32..1 << pool.len() {
            let logs: Vec<&LoadedLog> = (0..pool.len())
                .filter(|i| open >> i & 1 == 1)
                .map(|i| &pool[i])
                .collect();
            for opened in 0..logs.len() {
                // where each log lies on the clock of the one opened as A,
                // and then, on its own, with another as A
                let place = |a: usize| -> Vec<f64> {
                    let mut order = logs.clone();
                    order.swap(0, a);
                    let opened = order.iter().position(|log| log.id == logs[opened].id);
                    let mut offsets = vec![0.0];
                    offsets.extend(
                        set(&order, opened.unwrap())
                            .iter()
                            .map(|(_, offset)| offset),
                    );
                    offsets.swap(0, a);
                    offsets
                };
                let before = place(opened);
                for a in 0..logs.len() {
                    let after = place(a);
                    for (x, y) in before.iter().zip(&after) {
                        assert!((x - before[a] - y).abs() < 1e-6, "{open:b} {opened} {a}");
                        moved += 1;
                    }
                }
            }
        }
        assert!(moved > 10_000, "{moved}");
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
        let lineup = pair(&armed, &unarmed, Align::Arming);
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
            said(&pair(&unarmed, &unarmed, Align::Arming)).as_deref(),
            Some("No arming in either log; their starts stand in")
        );
        // and in A: A's start with B's arming
        let lineup = pair(&unarmed, &armed, Align::Arming);
        assert_eq!(lineup.at, Some((5.0, 45.0)));
        assert!((lineup.offset + 40.0).abs() < 1e-9);
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No arming in A; its start stands in")
        );
        // no GPS time in B: at arming instead, and why
        let lineup = pair(&armed, &unarmed, Align::Utc);
        assert_eq!((lineup.offset, lineup.took), (40.0, Way::Arming));
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No GPS time in B; lined up at arming. No arming in B; its start stands in")
        );
        let lineup = pair(&armed, &armed, Align::Utc);
        assert_eq!((lineup.offset, lineup.took), (0.0, Way::Utc));

        // a log with no timed record lines up at nothing
        let untimed = log(&[], None, None);
        let lineup = pair(&untimed, &armed, Align::Start);
        assert_eq!((lineup.offset, lineup.at), (0.0, None));
        assert_eq!(
            said(&lineup).as_deref(),
            Some("No timed record in A; nothing to line up")
        );
        assert_eq!(
            said(&pair(&armed, &untimed, Align::Arming)).as_deref(),
            Some("No timed record in B; nothing to line up")
        );
        // by UTC, the same, with no claim of a lineup at arming before it
        let lineup = pair(&armed, &untimed, Align::Utc);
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
        let lineup = pair(&a, &b, Align::Arming);
        assert!((lineup.offset - 12.0).abs() < 1e-9, "{}", lineup.offset);
        // and so by itself, as they share no time
        assert_eq!(pair(&a, &b, Align::Automatic), lineup);
        // by UTC, B booted two hours after A and flies after it ends
        let lineup = pair(&a, &b, Align::Utc);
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
