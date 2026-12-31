//! Whether the map's tiles come. walkers reports no failure and never asks
//! again for a tile that failed, so a wrong address or a lost connection
//! would leave a blank map without a word. This counts what the map asks
//! for and gets, and says when to put a line on it.

use walkers::sources::Attribution;
use walkers::{Stats, TileId, TilePiece, Tiles};

/// How long the map goes without a tile before it says so, in seconds.
const PATIENCE: f64 = 3.0;
/// How long no download has to have run before none is said to be coming,
/// in seconds. Between a tile that failed and the one a level above it, and
/// right after a downloader starts, none runs for a moment.
const QUIET: f64 = 1.0;
/// How often to look again while tiles may still come, in seconds. walkers
/// asks for a frame just before it counts a download as ended, so that
/// frame may not see it.
const LOOK_AGAIN: f64 = 0.25;
/// How much of the time since the last frame counts as waiting, in seconds.
/// In a browser's tab left in the background no frame is drawn, and what
/// came meanwhile takes a moment to draw. A page drawn only once a second
/// still gets there, just later.
const AT_MOST: f64 = 0.5;
/// How many levels up a tile may come from and still count, each one twice
/// as wide: 16 times. A tile kept from a look at a whole country would
/// otherwise cover a field in one flat color and pass for a map.
const LEVELS_UP: u8 = 4;

/// What the line on the map says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// Downloads are still running.
    Waiting,
    /// None is, and none came.
    NoTiles,
}

/// What a frame of the map asked for and got.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Seen {
    asked: usize,
    /// Tiles that count, being no wider than [`LEVELS_UP`] allows.
    drawn: usize,
    /// Downloads running.
    running: usize,
}

/// Hands on a downloader's tiles, and counts them.
pub struct Counted<'a> {
    tiles: &'a mut dyn Tiles,
    /// The server's deepest zoom level, past which wider tiles are what
    /// there is.
    deepest: u8,
    /// Whether tiles too wide to count are kept off the map.
    hold_back: bool,
    seen: Seen,
}

impl<'a> Counted<'a> {
    pub fn new(tiles: &'a mut dyn Tiles, deepest: u8, hold_back: bool) -> Self {
        Self {
            tiles,
            deepest,
            hold_back,
            seen: Seen::default(),
        }
    }

    /// What was asked for and got since [`Self::new`].
    pub fn seen(&self) -> Seen {
        Seen {
            running: self.tiles.stats().in_progress,
            ..self.seen
        }
    }
}

impl Tiles for Counted<'_> {
    fn at(&mut self, tile_id: TileId) -> Option<TilePiece> {
        self.seen.asked += 1;
        let piece = self.tiles.at(tile_id)?;
        // the part of the tile in use halves with each level it is up
        let up = -piece.uv.width().log2().round();
        let past = tile_id.zoom.saturating_sub(self.deepest);
        if up <= f32::from(past.saturating_add(LEVELS_UP)) {
            self.seen.drawn += 1;
        } else if self.hold_back {
            return None;
        }
        Some(piece)
    }

    fn attribution(&self) -> Attribution {
        self.tiles.attribution()
    }

    fn tile_size(&self) -> u32 {
        self.tiles.tile_size()
    }

    fn stats(&self) -> Stats {
        self.tiles.stats()
    }
}

/// How long the map has been without tiles. Times are egui's, in seconds:
/// the system's clock does not run in the browser.
#[derive(Debug, Default)]
pub struct Arrivals {
    /// Since when it has asked for tiles and drawn none, moved on by the
    /// time that does not count.
    without: Option<f64>,
    /// Since when no download has been seen to run.
    quiet: Option<f64>,
    line: Option<Line>,
    /// When the last frame was.
    frame: Option<f64>,
    /// The pass the map was last drawn in.
    pass: Option<u64>,
}

impl Arrivals {
    /// The line the last frame ended with.
    pub fn line(&self) -> Option<Line> {
        self.line
    }

    /// Wait afresh, for tiles that were not asked for until now.
    pub fn start_over(&mut self) {
        *self = Self {
            pass: self.pass,
            ..Self::default()
        };
    }

    /// Take a new downloader of the same tiles into account: its downloads
    /// are about to start. The line stays until a tile is drawn.
    pub fn asked_again(&mut self) {
        self.quiet = None;
    }

    /// The map is about to be drawn in `pass`. After a while out of sight it
    /// waits afresh, since what came meanwhile takes a moment to draw.
    pub fn drawn_in(&mut self, pass: u64) {
        if self.pass.is_some_and(|last| pass > last.saturating_add(1)) {
            self.start_over();
        }
        self.pass = Some(pass);
    }

    /// Take in what a frame at `now` saw. Returns in how many seconds the
    /// line may change with nothing else to draw a frame for it.
    pub fn take(&mut self, now: f64, seen: Seen) -> Option<f64> {
        let before = self.line;
        let last = self.frame.replace(now).unwrap_or(now);
        if let Some(since) = &mut self.without {
            *since += (now - last - AT_MOST).max(0.0);
        }
        if seen.running > 0 {
            self.quiet = None;
        } else {
            self.quiet.get_or_insert(now);
        }
        if seen.asked == 0 || seen.drawn > 0 {
            self.without = None;
            self.line = None;
        } else {
            let since = *self.without.get_or_insert(now);
            let quiet = self.quiet.is_some_and(|quiet| now - quiet >= QUIET);
            self.line = (now - since >= PATIENCE).then_some(if quiet {
                Line::NoTiles
            } else {
                Line::Waiting
            });
        }
        if before.is_some() != self.line.is_some() {
            // tiles too wide to count come off the map, or go back on it
            return Some(0.0);
        }
        (self.without.is_some() && self.line != Some(Line::NoTiles)).then_some(LOOK_AGAIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(asked: usize, drawn: usize, running: usize) -> Seen {
        Seen {
            asked,
            drawn,
            running,
        }
    }

    /// The line at `to`, with frames between `from` and it as often as the
    /// map asks for them, all with `running` downloads and no tile.
    fn after(arrivals: &mut Arrivals, from: f64, to: f64, running: usize) -> Option<Line> {
        let mut now = from;
        while now < to {
            arrivals.take(now, seen(4, 0, running));
            now += LOOK_AGAIN;
        }
        arrivals.take(to, seen(4, 0, running));
        arrivals.line()
    }

    #[test]
    fn no_tiles_is_said_after_three_seconds_and_until_one_is_drawn() {
        let mut arrivals = Arrivals::default();
        for now in [10.0, 10.5, 11.0, 11.5, 12.0, 12.5, 12.9] {
            assert_eq!(arrivals.take(now, seen(4, 0, 0)), Some(LOOK_AGAIN));
            assert_eq!(arrivals.line(), None, "{now}");
        }
        assert_eq!(arrivals.take(13.0, seen(4, 0, 0)), Some(0.0));
        assert_eq!(arrivals.line(), Some(Line::NoTiles));
        // then nothing changes by itself
        assert_eq!(arrivals.take(13.1, seen(4, 0, 0)), None);
        assert_eq!(arrivals.take(300.0, seen(4, 0, 0)), None);
        assert_eq!(arrivals.line(), Some(Line::NoTiles));

        assert_eq!(arrivals.take(301.0, seen(4, 1, 2)), Some(0.0));
        assert_eq!(arrivals.line(), None);
        assert_eq!(arrivals.take(302.0, seen(4, 4, 0)), None);
        // the next wait is counted from its own start
        arrivals.take(303.0, seen(4, 0, 0));
        assert_eq!(arrivals.line(), None);

        // a map with no room for a tile asks for none, and misses none
        let mut arrivals = Arrivals::default();
        for now in [0.0, 9.0] {
            assert_eq!(arrivals.take(now, seen(0, 0, 0)), None);
            assert_eq!(arrivals.line(), None);
        }
    }

    #[test]
    fn while_downloads_run_and_a_second_after_it_waits() {
        let mut arrivals = Arrivals::default();
        let mut at = |now: f64, running: usize| {
            arrivals.take(now, seen(4, 0, running));
            arrivals.line()
        };
        for now in [0.0, 0.5, 1.0, 1.5, 2.0, 2.5] {
            assert_eq!(at(now, 4), None);
        }
        assert_eq!(at(3.0, 4), Some(Line::Waiting));
        // half a second without one, twice, as between two levels
        assert_eq!(at(4.0, 0), Some(Line::Waiting));
        assert_eq!(at(4.5, 0), Some(Line::Waiting));
        assert_eq!(at(4.6, 1), Some(Line::Waiting));
        assert_eq!(at(5.0, 0), Some(Line::Waiting));
        assert_eq!(at(5.9, 0), Some(Line::Waiting));
        assert_eq!(at(6.0, 0), Some(Line::NoTiles));
        assert_eq!(at(40.0, 1), Some(Line::Waiting), "one runs again");
        assert_eq!(at(41.0, 0), Some(Line::Waiting));
        assert_eq!(at(42.0, 0), Some(Line::NoTiles));

        // a new downloader's first second
        arrivals.asked_again();
        assert_eq!(arrivals.take(50.0, seen(4, 0, 0)), Some(LOOK_AGAIN));
        assert_eq!(arrivals.line(), Some(Line::Waiting));
        arrivals.take(51.0, seen(4, 0, 0));
        assert_eq!(arrivals.line(), Some(Line::NoTiles));
    }

    #[test]
    fn time_in_which_no_frame_was_drawn_is_not_waited() {
        // as in a browser's tab left in the background
        let mut arrivals = Arrivals::default();
        arrivals.take(0.0, seen(4, 0, 4));
        arrivals.take(60.0, seen(4, 0, 0));
        assert_eq!(arrivals.line(), None);
        assert_eq!(after(&mut arrivals, 60.0, 62.4, 0), None);
        assert_eq!(after(&mut arrivals, 62.4, 62.5, 0), Some(Line::NoTiles));
        // and the line stays, with no frame asked for
        arrivals.take(300.0, seen(4, 0, 0));
        assert_eq!(arrivals.line(), Some(Line::NoTiles));
    }

    #[test]
    fn a_page_drawn_once_a_second_gets_the_line_too() {
        // as browsers slow one down that they take to be in the background
        let mut arrivals = Arrivals::default();
        for now in 0..6 {
            arrivals.take(f64::from(now) * 1.03, seen(4, 0, 0));
            assert_eq!(arrivals.line(), None, "{now}");
        }
        for now in 6..9 {
            arrivals.take(f64::from(now) * 1.03, seen(4, 0, 0));
        }
        assert_eq!(arrivals.line(), Some(Line::NoTiles));
    }

    #[test]
    fn a_map_out_of_sight_or_with_other_tiles_waits_afresh() {
        let mut arrivals = Arrivals::default();
        let mut frame = |pass: u64, now: f64| {
            arrivals.drawn_in(pass);
            after(&mut arrivals, now, now + 0.9, 0)
        };
        frame(7, 0.0);
        frame(8, 1.0);
        frame(9, 2.0);
        assert_eq!(frame(10, 3.0), Some(Line::NoTiles));
        assert_eq!(frame(12, 4.0), None);
        frame(13, 5.0);
        frame(14, 6.0);
        assert_eq!(frame(15, 7.0), Some(Line::NoTiles));
        arrivals.start_over();
        assert_eq!(arrivals.line(), None);
        assert_eq!(after(&mut arrivals, 8.0, 10.5, 0), None);
        // out of sight for a moment, right after it has started over
        arrivals.drawn_in(20);
        assert_eq!(after(&mut arrivals, 11.0, 13.0, 0), None);
    }
}
