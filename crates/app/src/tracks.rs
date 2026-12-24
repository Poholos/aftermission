//! Tracks as the map draws them: each projected once, for as long as its
//! log is open, and for the view on screen thinned to a point apart, with
//! its straight runs drawn as one line, so that a dozen tracks cost little
//! to draw again, still or dragged.

use egui::{Pos2, Rect, Vec2};
use walkers::{MercatorProjection, Position, Projection as _, lat_lon};

use crate::model::{LogId, Track};

/// How far the line drawn may pass from a point it stands for.
const OFF_LINE: f32 = 0.5;
/// How far outside the view a track is still drawn and pointed at: past
/// the width of its line and the reach of the pointer.
const MARGIN: f32 = 16.0;

/// The view tracks are drawn in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub zoom: f64,
    pub center: Position,
    /// The map's place on screen.
    pub rect: Rect,
}

/// A point of a track on screen, by its place in the track.
pub type Point = (usize, Pos2);

/// A track in one view.
#[derive(Debug)]
pub struct OnScreen {
    view: View,
    /// The stretches of the track in and near the view, each in order.
    runs: Vec<Vec<Point>>,
    /// The line to draw for each of them.
    pub lines: Vec<Vec<Pos2>>,
    /// The track's first and last points; None for an empty one.
    pub ends: Option<[Pos2; 2]>,
}

impl OnScreen {
    /// The point of the track nearest `to`, of those a point apart.
    pub fn nearest(&self, to: Pos2) -> Option<Point> {
        self.runs
            .iter()
            .flatten()
            .copied()
            .min_by(|a, b| a.1.distance_sq(to).total_cmp(&b.1.distance_sq(to)))
    }

    /// Where the line drawn comes nearest `to`.
    pub fn passes(&self, to: Pos2) -> Option<Pos2> {
        self.lines
            .iter()
            .flat_map(|line| {
                let from = line.first().map(|&p| nearest_on([p, p], to));
                let on = line.windows(2).map(move |s| nearest_on([s[0], s[1]], to));
                from.into_iter().chain(on)
            })
            .min_by(|a, b| a.distance_sq(to).total_cmp(&b.distance_sq(to)))
    }

    /// The points of every stretch, for tests.
    #[cfg(test)]
    pub fn points(&self) -> impl Iterator<Item = Point> {
        self.runs.iter().flatten().copied()
    }
}

/// A log's track, kept from frame to frame.
#[derive(Debug)]
struct Kept {
    log: LogId,
    /// Its points on the map at zoom 0, where the world is 256 points
    /// wide.
    world: Vec<[f64; 2]>,
    drawn: Option<OnScreen>,
}

/// The tracks of the logs open, by log.
#[derive(Debug, Default)]
pub struct Tracks(Vec<Kept>);

impl Tracks {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Keep the tracks of `logs` alone, and work out what each is in
    /// `view`, where that has changed.
    pub fn draw_in<'a>(&mut self, view: View, logs: impl Iterator<Item = (LogId, &'a Track)>) {
        let mut before = std::mem::take(&mut self.0);
        for (log, track) in logs {
            let kept = before.iter().position(|kept| kept.log == log);
            let mut kept = kept.map_or_else(
                || Kept {
                    log,
                    world: project(track),
                    drawn: None,
                },
                |place| before.swap_remove(place),
            );
            if kept.drawn.as_ref().is_none_or(|drawn| drawn.view != view) {
                kept.drawn = Some(on_screen(&kept.world, view));
            }
            self.0.push(kept);
        }
    }

    /// The track of `log`, as [`Self::draw_in`] last worked it out.
    pub fn of(&self, log: LogId) -> Option<&OnScreen> {
        self.0
            .iter()
            .find(|kept| kept.log == log)
            .and_then(|kept| kept.drawn.as_ref())
    }

    /// Whose tracks are kept, for tests.
    #[cfg(test)]
    pub fn logs(&self) -> Vec<LogId> {
        self.0.iter().map(|kept| kept.log).collect()
    }
}

/// `position` on the map at zoom 0.
fn at_zoom_0(position: Position) -> [f64; 2] {
    let at = MercatorProjection.project(position, 0.0);
    [at.x(), at.y()]
}

fn project(track: &Track) -> Vec<[f64; 2]> {
    let degrees = track.lats.iter().zip(&track.lons);
    degrees
        .map(|(&lat, &lon)| at_zoom_0(lat_lon(lat, lon)))
        .collect()
}

/// The track through `world`, its points at zoom 0, in `view`.
fn on_screen(world: &[[f64; 2]], view: View) -> OnScreen {
    let scale = view.zoom.exp2();
    let [x, y] = at_zoom_0(view.center);
    let middle = view.rect.center();
    let at = |p: [f64; 2]| {
        // the difference first: at a close zoom a place on the map is past
        // what an f32 holds to the point
        middle + Vec2::new(((p[0] - x) * scale) as f32, ((p[1] - y) * scale) as f32)
    };
    let runs = runs(world.iter().map(|&p| at(p)), view.rect.expand(MARGIN));
    let lines = runs.iter().map(|run| straighten(run)).collect();
    let ends = world.first().zip(world.last());
    OnScreen {
        view,
        runs,
        lines,
        ends: ends.map(|(&first, &last)| [at(first), at(last)]),
    }
}

/// The stretches of a track that come near the view, `near` being the view
/// with a margin. In a stretch, points closer than one apart are dropped,
/// so a long track costs what it shows; its last is always kept.
fn runs(points: impl Iterator<Item = Pos2>, near: Rect) -> Vec<Vec<Point>> {
    /// End the stretch `run` at `last`, the point before the one that
    /// leaves the view.
    fn end(runs: &mut Vec<Vec<Point>>, run: &mut Vec<Point>, last: Option<Point>) {
        if let (Some(kept), Some(last)) = (run.last(), last) {
            if kept.0 != last.0 {
                run.push(last);
            }
            runs.push(std::mem::take(run));
        }
    }

    let mut runs = Vec::new();
    let mut run: Vec<Point> = Vec::new();
    let mut before: Option<Point> = None;
    for point in points.enumerate() {
        match before {
            // a track of one point has no line to come near
            None if near.contains(point.1) => run.push(point),
            Some(from) if near.intersects(Rect::from_two_pos(from.1, point.1)) => {
                if run.is_empty() {
                    run.push(from);
                }
                if run
                    .last()
                    .is_none_or(|kept| kept.1.distance_sq(point.1) >= 1.0)
                {
                    run.push(point);
                }
            }
            _ => end(&mut runs, &mut run, before),
        }
        before = Some(point);
    }
    end(&mut runs, &mut run, before);
    runs
}

/// A line through `points` that passes none of them by more than
/// [`OFF_LINE`], with as many of them left out as one pass finds.
fn straighten(points: &[Point]) -> Vec<Pos2> {
    let mut points = points.iter().map(|point| point.1);
    let Some(mut from) = points.next() else {
        return Vec::new();
    };
    let mut line = vec![from];
    let mut ahead = Ahead::default();
    let mut to = None;
    for point in points {
        if let Some(last) = to
            && !ahead.takes(point - from)
        {
            line.push(last);
            from = last;
            ahead = Ahead::default();
            ahead.takes(point - from);
        } else if to.is_none() {
            ahead.takes(point - from);
        }
        to = Some(point);
    }
    line.extend(to);
    line
}

/// Where a straight run may go on to from its first point, for every point
/// so far to stay within [`OFF_LINE`] of it.
#[derive(Debug, Default)]
struct Ahead {
    /// The way to the first of its points that is not at its start.
    toward: Option<Vec2>,
    /// The turns from there it may end at, in radians.
    least: f32,
    most: f32,
    /// How far it has got: it does not turn back.
    reach: f32,
}

impl Ahead {
    /// Whether the run may end at `to`, from its first point, and if so
    /// take that in.
    fn takes(&mut self, to: Vec2) -> bool {
        let distance = to.length();
        if distance < self.reach {
            return false;
        }
        let turn = self.toward.map_or(0.0, |toward| {
            let cross = toward.x * to.y - toward.y * to.x;
            cross.atan2(toward.dot(to))
        });
        if self.toward.is_some() && !(self.least..=self.most).contains(&turn) {
            return false;
        }
        self.reach = distance;
        // any line from the start passes a point this close to it
        if distance > OFF_LINE {
            let slack = (OFF_LINE / distance).asin();
            if self.toward.is_none() {
                self.toward = Some(to);
                (self.least, self.most) = (-slack, slack);
            } else {
                self.least = self.least.max(turn - slack);
                self.most = self.most.min(turn + slack);
            }
        }
        true
    }
}

/// The point of the segment nearest `to`.
fn nearest_on([a, b]: [Pos2; 2], to: Pos2) -> Pos2 {
    let along = b - a;
    let length_sq = along.length_sq();
    if length_sq == 0.0 {
        return a;
    }
    a + along * ((to - a).dot(along) / length_sq).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use walkers::{MapMemory, Projector};

    fn everywhere() -> Rect {
        Rect::from_center_size(Pos2::ZERO, Vec2::splat(1e6))
    }

    fn run_of(points: &[Pos2]) -> Vec<Point> {
        points.iter().copied().enumerate().collect()
    }

    /// Numbers from 0 to 1, the same each run.
    fn random(seed: u64) -> impl FnMut() -> f32 {
        let mut state = seed;
        move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % 10_000) as f32 / 10_000.0
        }
    }

    #[test]
    fn a_track_is_thinned_to_points_a_point_apart() {
        // ten to a point: one of each ten is kept, and the last
        let kept = runs(
            (0..100).map(|i| Pos2::new(i as f32 * 0.1, 0.0)),
            everywhere(),
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].len(), 11);
        assert_eq!(kept[0][0].0, 0);
        assert_eq!(kept[0][1].0, 10);
        assert_eq!(kept[0][10].0, 99);
        let spread = runs(
            (0..100).map(|i| Pos2::new(i as f32 * 5.0, 0.0)),
            everywhere(),
        );
        assert_eq!(spread[0].len(), 100);
        // a standstill, and a track of one point
        assert_eq!(
            runs([Pos2::ZERO; 9].into_iter(), everywhere()),
            [[(0, Pos2::ZERO), (8, Pos2::ZERO)]]
        );
        assert_eq!(
            runs([Pos2::ZERO].into_iter(), everywhere()),
            [[(0, Pos2::ZERO)]]
        );
        assert!(runs(std::iter::empty(), everywhere()).is_empty());
    }

    #[test]
    fn only_what_comes_near_the_view_is_kept() {
        let near = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        // through the view and back over it, one point of it inside
        let points = [
            (-900.0, 50.0),
            (-500.0, 50.0),
            (50.0, 50.0),
            (500.0, 50.0),
            (900.0, 50.0),
            (900.0, 80.0),
            (300.0, 80.0),
            (-300.0, 80.0),
            (-900.0, 80.0),
        ]
        .map(|(x, y)| Pos2::new(x, y));
        let kept = runs(points.into_iter(), near);
        let places: Vec<Vec<usize>> = kept
            .iter()
            .map(|run| run.iter().map(|point| point.0).collect())
            .collect();
        // the second crosses it between two points, both outside
        assert_eq!(places, [vec![1, 2, 3], vec![6, 7]]);
    }

    #[test]
    fn the_line_drawn_passes_every_point_within_half_a_point() {
        let mut random = random(0x2545_F491_4F6C_DD1D);
        // straight, with a wobble; a corner; a hairpin; a loop; a standstill
        let mut tracks: Vec<Vec<Pos2>> = vec![
            (0..500)
                .map(|i| Pos2::new(i as f32 * 1.5, random() * 0.6))
                .collect(),
            (0..100)
                .map(|i| Pos2::new(i.min(50) as f32 * 3.0, (i - i.min(50)) as f32 * 3.0))
                .collect(),
            (0..100)
                .map(|i: i32| Pos2::new(150.0 - ((i - 50).abs() * 3) as f32, i as f32 * 0.01))
                .collect(),
            (0..400)
                .map(|i| Pos2::ZERO + 40.0 * Vec2::angled(i as f32 * 0.05))
                .collect(),
            (0..300)
                .map(|_| Pos2::new(random() * 3.0, random() * 3.0))
                .collect(),
        ];
        // and walks that turn a little or a lot at each step
        for turn in [0.02, 0.2, 1.0, 6.3] {
            for _ in 0..40 {
                let (mut at, mut way) = (Pos2::ZERO, 0.0);
                tracks.push(
                    (0..400)
                        .map(|_| {
                            way += (random() - 0.5) * turn;
                            at += Vec2::angled(way) * random() * 6.0;
                            at
                        })
                        .collect(),
                );
            }
        }
        for points in &tracks {
            let line = straighten(&run_of(points));
            assert_eq!(line.first(), points.first());
            assert_eq!(line.last(), points.last());
            // each corner is one of the points, in their order, and the
            // points between two corners lie by the line between them
            let mut place = 0;
            for corners in line.windows(2) {
                let next = place
                    + 1
                    + points[place + 1..]
                        .iter()
                        .position(|p| *p == corners[1])
                        .expect("a corner is a point of the track");
                for p in &points[place..=next] {
                    let off = nearest_on([corners[0], corners[1]], *p).distance(*p);
                    assert!(off <= OFF_LINE + 1e-3, "{off} from {corners:?}");
                }
                place = next;
            }
        }
        // the straight one with a wobble is a few lines, the corner two
        let corners = |i: usize| straighten(&run_of(&tracks[i])).len();
        assert!(corners(0) < 30, "{}", corners(0));
        assert_eq!(corners(1), 3);
        assert_eq!(corners(2), 3);
        assert!(straighten(&[]).is_empty());
        assert_eq!(straighten(&[(0, Pos2::ZERO)]), [Pos2::ZERO]);
    }

    /// A track from 47 N 8 E north-east, `n` points.
    fn track(n: usize) -> Track {
        Track {
            times: (0..n).map(|i| i as f64).collect(),
            lats: (0..n).map(|i| 47.0 + i as f64 * 1e-4).collect(),
            lons: (0..n).map(|i| 8.0 + i as f64 * 1e-4).collect(),
            alts: vec![0.0; n],
            source: "POS",
            bounds: None,
        }
    }

    #[test]
    fn a_track_kept_is_where_the_map_puts_it() {
        let track = track(20);
        let rect = Rect::from_min_size(Pos2::new(30.0, 40.0), Vec2::new(700.0, 500.0));
        for zoom in [2.0, 12.3, 16.0, 21.7] {
            let center = lat_lon(47.000_41, 8.000_39);
            let mut memory = MapMemory::default();
            memory.center_at(center);
            memory.set_zoom(zoom).unwrap();
            let projector = Projector::new(rect, &MercatorProjection, &memory, center);
            let drawn = on_screen(&project(&track), View { zoom, center, rect });
            assert!(drawn.points().count() > 0);
            for (i, at) in drawn.points() {
                let there = projector.project(lat_lon(track.lats[i], track.lons[i]));
                let off = at.distance(there.to_pos2());
                assert!(off < 0.01, "{off} at zoom {zoom}");
            }
        }
    }

    #[test]
    fn a_track_is_kept_while_its_log_is_open_and_drawn_afresh_in_a_new_view() {
        use crate::model::{LoadedLog, testlog};

        let log = || {
            LoadedLog::build(
                dflog::Log::from_bytes(&testlog::bytes()),
                "test.bin".to_string(),
            )
        };
        let logs = [log(), log(), log()];
        let shown = |places: &[usize]| -> Vec<(LogId, &Track)> {
            places
                .iter()
                .map(|&i| (logs[i].id, &logs[i].track))
                .collect()
        };
        let mut tracks = Tracks::default();
        let view = View {
            zoom: 16.0,
            center: lat_lon(logs[0].track.lats[0], logs[0].track.lons[0]),
            rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 500.0)),
        };
        tracks.draw_in(view, shown(&[0, 1, 2]).into_iter());
        assert_eq!(tracks.logs(), [logs[0].id, logs[1].id, logs[2].id]);
        // what is kept is marked, to see whether it is worked out again
        let mark = Pos2::new(-1.0, -1.0);
        let marked =
            |tracks: &Tracks, i: usize| tracks.of(logs[i].id).unwrap().ends == Some([mark, mark]);
        for kept in &mut tracks.0 {
            kept.drawn.as_mut().unwrap().ends = Some([mark, mark]);
            kept.world[0] = [0.0, 0.0];
        }
        // the middle one closes: the others stay as they are
        tracks.draw_in(view, shown(&[0, 2]).into_iter());
        assert_eq!(tracks.logs(), [logs[0].id, logs[2].id]);
        assert!(marked(&tracks, 0) && marked(&tracks, 2));
        // in another view they are placed afresh, from the points projected
        // before
        let closer = View { zoom: 17.0, ..view };
        tracks.draw_in(closer, shown(&[0, 2]).into_iter());
        assert!(!marked(&tracks, 0) && !marked(&tracks, 2));
        assert!(tracks.0.iter().all(|kept| kept.world[0] == [0.0, 0.0]));
        // and one that opens again is projected again
        tracks.draw_in(closer, shown(&[0, 1]).into_iter());
        assert_ne!(tracks.0[1].world[0], [0.0, 0.0]);
        assert!(tracks.of(logs[2].id).is_none());
    }

    #[test]
    fn the_nearest_point_and_the_nearest_of_the_line_differ_between_two() {
        let points = [Pos2::new(0.0, 0.0), Pos2::new(100.0, 0.0)];
        let run = run_of(&points);
        let drawn = OnScreen {
            view: View {
                zoom: 1.0,
                center: lat_lon(0.0, 0.0),
                rect: everywhere(),
            },
            lines: vec![straighten(&run)],
            runs: vec![run],
            ends: None,
        };
        let to = Pos2::new(40.0, 5.0);
        assert_eq!(drawn.nearest(to), Some((0, points[0])));
        assert_eq!(drawn.passes(to), Some(Pos2::new(40.0, 0.0)));
    }
}
