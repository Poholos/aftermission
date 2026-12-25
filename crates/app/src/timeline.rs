//! The time the open logs cover together, on A's clock, which playback, the
//! steps and the slider run through. Time no log covers is left out, so two
//! flights hours apart play one after the other.

use std::ops::RangeInclusive;

/// Logs no farther apart than this, in seconds, count as one stretch.
const JOIN: f64 = 1.0;

/// The time the open logs cover on A's clock: stretches in order, more than
/// [`JOIN`] between them. Empty while A has no timed record, whatever the
/// others have: there is no clock to put them on.
///
/// A *place* is how far into the covered time a moment is, in seconds, with
/// the gaps left out: 0 is the start of the first stretch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timeline {
    /// A's own range.
    a: Option<RangeInclusive<f64>>,
    stretches: Vec<RangeInclusive<f64>>,
}

impl Timeline {
    /// The timeline of A's range and the `others`', moved onto A's clock.
    pub fn new(
        a: Option<RangeInclusive<f64>>,
        others: impl IntoIterator<Item = RangeInclusive<f64>>,
    ) -> Self {
        let Some(own) = a.clone() else {
            return Self::default();
        };
        let mut ranges: Vec<_> = others.into_iter().chain([own]).collect();
        ranges.sort_by(|x, y| x.start().total_cmp(y.start()));
        let mut stretches: Vec<RangeInclusive<f64>> = Vec::with_capacity(ranges.len());
        for range in ranges {
            match stretches.last_mut() {
                Some(last) if *range.start() <= last.end() + JOIN => {
                    *last = *last.start()..=last.end().max(*range.end());
                }
                _ => stretches.push(range),
            }
        }
        Self { a, stretches }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stretches.is_empty()
    }

    /// A's own range.
    #[must_use]
    pub fn of_a(&self) -> Option<&RangeInclusive<f64>> {
        self.a.as_ref()
    }

    /// A's first time: where playing starts, though another log may start
    /// before it.
    #[must_use]
    pub fn start(&self) -> Option<f64> {
        self.a.as_ref().map(|a| *a.start())
    }

    /// The last place, which is how many seconds are covered.
    #[must_use]
    pub fn length(&self) -> f64 {
        self.stretches.iter().map(length).sum()
    }

    /// The place of `time`; of one no log covers, that of the gap it is in.
    #[must_use]
    pub fn place(&self, time: f64) -> f64 {
        let mut before = 0.0;
        for stretch in &self.stretches {
            if time <= *stretch.end() {
                return before + (time - stretch.start()).max(0.0);
            }
            before += length(stretch);
        }
        before
    }

    /// The time at `place`, held within the places there are; None while
    /// the timeline is empty. The place a stretch's end shares with the
    /// start of the next is the start, and the last is the last stretch's
    /// end exactly.
    #[must_use]
    pub fn time(&self, place: f64) -> Option<f64> {
        let place = place.max(0.0);
        // summed as `length` sums them, so the last place is past them all
        let mut before = 0.0;
        for stretch in &self.stretches {
            let after = before + length(stretch);
            if place < after {
                return Some((stretch.start() + (place - before)).min(*stretch.end()));
            }
            before = after;
        }
        self.stretches.last().map(|last| *last.end())
    }

    /// The covered moment nearest to `time`; None while the timeline is
    /// empty, and for a `time` that is not finite, as a record logged before
    /// the first timed one has. A covered time comes back as it is, to the
    /// bit, so an event sought by its time counts as reached.
    #[must_use]
    pub fn hold(&self, time: f64) -> Option<f64> {
        if !time.is_finite() {
            return None;
        }
        self.stretches
            .iter()
            .map(|stretch| time.clamp(*stretch.start(), *stretch.end()))
            .min_by(|x, y| (x - time).abs().total_cmp(&(y - time).abs()))
    }

    /// Where Play starts: at `playhead`, or at A's first time when there is
    /// none yet or it stands at the end, where the last playing stopped.
    #[must_use]
    pub fn play_from(&self, playhead: Option<f64>) -> Option<f64> {
        playhead
            .filter(|&time| self.place(time) < self.length())
            .or_else(|| self.start())
    }

    /// The stretch `time` is in, when it is covered and outside A's own
    /// range; None within that.
    #[must_use]
    pub fn outside_a(&self, time: f64) -> Option<&RangeInclusive<f64>> {
        if self.a.as_ref()?.contains(&time) {
            return None;
        }
        self.stretches
            .iter()
            .find(|stretch| stretch.contains(&time))
    }
}

/// How long a stretch is, in seconds.
fn length(stretch: &RangeInclusive<f64>) -> f64 {
    stretch.end() - stretch.start()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A from 100 s to 200 s, a log from 50 s to 150 s, and one from 1000 s
    /// to 1030 s.
    fn apart() -> Timeline {
        Timeline::new(Some(100.0..=200.0), [1000.0..=1030.0, 50.0..=150.0])
    }

    #[test]
    fn logs_that_meet_share_a_stretch() {
        let one = Timeline::new(Some(1.0..=9.0), []);
        assert_eq!(one.stretches, [1.0..=9.0]);
        assert_eq!(apart().stretches, [50.0..=200.0, 1000.0..=1030.0]);
        // a log within another adds nothing
        let within = Timeline::new(Some(0.0..=10.0), [2.0..=3.0]);
        assert_eq!(within.stretches, [0.0..=10.0]);
        // a second apart is one stretch, more is two
        let near = |start: f64| Timeline::new(Some(0.0..=10.0), [start..=20.0]).stretches;
        assert_eq!(near(11.0), [0.0..=20.0]);
        assert_eq!(near(11.5), [0.0..=10.0, 11.5..=20.0]);
        // the third joins the first two
        let joined = Timeline::new(Some(0.0..=10.0), [20.0..=30.0, 8.0..=22.0]);
        assert_eq!(joined.stretches, [0.0..=30.0]);
    }

    #[test]
    fn without_a_timed_record_in_a_there_is_no_timeline() {
        let none = Timeline::new(None, [0.0..=10.0]);
        assert!(none.is_empty());
        assert_eq!(none.start(), None);
        assert_eq!(none.hold(5.0), None);
        assert_eq!(none.time(0.0), None);
        assert_eq!(none.play_from(Some(5.0)), None);
        assert_eq!(none.outside_a(5.0), None);
        assert_eq!((none.length(), none.place(5.0)), (0.0, 0.0));
    }

    #[test]
    fn places_leave_the_gaps_out() {
        let line = apart();
        assert_eq!(line.length(), 180.0);
        let places = [(50.0, 0.0), (100.0, 50.0), (200.0, 150.0), (1010.0, 160.0)];
        for (time, place) in places {
            assert_eq!(line.place(time), place, "{time}");
        }
        // before, between and after the stretches
        assert_eq!(line.place(0.0), 0.0);
        assert_eq!(line.place(700.0), 150.0);
        assert_eq!(line.place(5000.0), 180.0);

        assert_eq!(line.time(0.0), Some(50.0));
        assert_eq!(line.time(149.0), Some(199.0));
        assert_eq!(line.time(150.0), Some(1000.0), "the shared place");
        assert_eq!(line.time(160.0), Some(1010.0));
        assert_eq!(line.time(-5.0), Some(50.0));
        assert_eq!(line.time(500.0), Some(1030.0));
    }

    #[test]
    fn the_last_place_is_the_last_time_exactly() {
        // lengths that no sum of them comes back from exactly
        let line = Timeline::new(Some(0.1..=0.7), [3.3..=9.7, 100.1..=1234.567]);
        assert_eq!(line.time(line.length()), Some(1234.567));
        assert_eq!(line.place(1234.567), line.length());
    }

    #[test]
    fn a_covered_time_is_held_as_it_is_and_another_goes_to_the_nearest() {
        let line = Timeline::new(Some(0.1..=0.7), [3.3..=9.7]);
        for time in [0.1, 0.1 + 0.2, 0.7, 3.3, 7.123_456_789, 9.7] {
            assert_eq!(line.hold(time), Some(time));
        }
        assert_eq!(line.hold(-4.0), Some(0.1));
        assert_eq!(line.hold(1.0), Some(0.7));
        assert_eq!(line.hold(3.0), Some(3.3));
        assert_eq!(line.hold(50.0), Some(9.7));
        assert_eq!(line.hold(f64::NAN), None);
        assert_eq!(line.hold(f64::INFINITY), None);
    }

    #[test]
    fn play_starts_at_a_and_starts_over_there() {
        let line = apart();
        assert_eq!(line.play_from(None), Some(100.0));
        assert_eq!(line.play_from(Some(60.0)), Some(60.0));
        // the end of a stretch that is not the last goes on
        assert_eq!(line.play_from(Some(200.0)), Some(200.0));
        assert_eq!(line.play_from(Some(1030.0)), Some(100.0));
    }

    #[test]
    fn a_time_outside_a_is_in_its_stretch() {
        let line = apart();
        for time in [100.0, 150.0, 200.0, 500.0] {
            assert_eq!(line.outside_a(time), None, "{time}");
        }
        assert_eq!(line.outside_a(60.0), Some(&(50.0..=200.0)));
        assert_eq!(line.outside_a(1000.0), Some(&(1000.0..=1030.0)));
    }
}
