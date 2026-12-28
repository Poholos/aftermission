//! The plot: the chosen series against time, each on the left or the right
//! axis, over the flight mode bands, with a readout of every series at the
//! cursor, and the playhead that playback and every seek move. While
//! another log is compared with the one under review, A, every series
//! draws that log's samples of the field too, lighter and moved onto A's
//! clock, and the readout reads both. It is called B here, whichever
//! letter it goes by on screen.

use std::fmt::Write as _;
use std::hash::Hash;
use std::ops::RangeInclusive;
use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{Color32, Id, Pos2, Rect, Shape, Stroke, pos2};
use egui_plot::{
    AxisHints, Corner, GridMark, HPlacement, ItemId, Legend, Line, Plot, PlotBounds, PlotGeometry,
    PlotItem, PlotItemBase, PlotMemory, PlotPoint, PlotPoints, PlotTransform, Span,
};

use crate::legend;
use crate::letter::Letter;
use crate::model::{
    LoadedLog, LogId, ModeChange, Series, SeriesKey, extent, key_in, nearest_in_reach,
    nearest_index,
};
use crate::others::OpenLog;
use crate::pointer::clicked_at;
use crate::settings::Settings;
use crate::style::line_color;
use crate::timefmt;
use crate::timeline::Timeline;

/// Which vertical axis a series reads against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YAxis {
    Left,
    Right,
}

impl YAxis {
    fn flipped(self) -> Self {
        match self {
            YAxis::Left => YAxis::Right,
            YAxis::Right => YAxis::Left,
        }
    }
}

/// A series on the plot.
#[derive(Debug)]
pub struct Selected {
    pub key: SeriesKey,
    /// `IMU[1].GyrX (rad/s)`, as A names the field; as B names it for a
    /// series for B's side alone.
    pub title: String,
    pub axis: YAxis,
    pub color: Color32,
    pub data: Series,
    /// The lowest and highest value, found once; None for an empty series.
    extent: Option<(f64, f64)>,
    /// The field's unit in A.
    unit: Option<String>,
    /// B's samples of the field, on B's clock, while B is open; None where
    /// B lacks it.
    pub data_b: Option<Series>,
    /// B's lowest and highest value over the samples the whole-flight
    /// view draws; see [`PlotPanel::fit_b_extents`].
    extent_b: Option<(f64, f64)>,
    /// The window on B's clock `extent_b` was found over, by its bits;
    /// None until it is found.
    extent_b_over: Option<(u64, u64)>,
    /// The field's unit in B.
    unit_b: Option<String>,
    /// Where B's samples are those of another instance, which stands for
    /// A's: that instance's name, `GPS[0].Spd`.
    b_note: Option<String>,
    /// The key A's side was read by, which the side panel ticks: the
    /// series' own, or after a swap that of the instance standing for it
    /// in the new A (see [`key_in`]). None for a series for B's side
    /// alone: picked from what only B logs, or kept by a swap whose new A
    /// lacks the field.
    a_key: Option<SeriesKey>,
    /// The key B's side was read by, the mirror of `a_key`, which the side
    /// panel's list of what only B logs ticks: set with `data_b` and
    /// cleared with it. None while B is closed or lacks the field.
    b_key: Option<SeriesKey>,
    /// A's line as a frame last thinned it, and what for, given again to
    /// a frame that asks for the same; None until a frame thins it, and
    /// cleared with `data`. See [`Thinning`].
    thinned: Option<Thinning>,
    /// B's line's, cleared with `data_b`.
    thinned_b: Option<Thinning>,
    /// The blocks of `data`, built with it, so a view spanning many
    /// samples a pixel is thinned by the block; see [`Summary`].
    summary: Summary,
    /// The blocks of `data_b`, built with it.
    summary_b: Option<Summary>,
    /// A's line in the legend, and B's.
    legend_a: LegendLine,
    legend_b: LegendLine,
}

/// What the legend last said of one of a series' lines. The plot forgets
/// that a line is hidden as soon as a frame does not draw it, as when the
/// log compared next lacks the field, so the series remembers it for the
/// next log that has it.
#[derive(Debug, Default, Clone, Copy)]
struct LegendLine {
    hidden: bool,
    /// The last frame drew it, so the plot's memory tells whether it is
    /// hidden.
    drawn: bool,
}

impl Selected {
    fn new(key: SeriesKey, title: String, axis: YAxis, color: Color32, data: Series) -> Self {
        let a_key = Some(key.clone());
        Self {
            key,
            title,
            axis,
            color,
            extent: extent(data.ys.iter().copied()),
            summary: Summary::new(&data.ys),
            data,
            unit: None,
            data_b: None,
            extent_b: None,
            extent_b_over: None,
            unit_b: None,
            b_note: None,
            a_key,
            b_key: None,
            thinned: None,
            thinned_b: None,
            summary_b: None,
            legend_a: LegendLine::default(),
            legend_b: LegendLine::default(),
        }
    }

    /// Whether A lacks the field, and the series stands for B's side
    /// alone, which it goes with. B's side is missing too while the log
    /// picked to compare with A lacks the field as well.
    fn only_b(&self) -> bool {
        self.a_key.is_none()
    }

    fn replace_data(&mut self, data: Series) {
        self.extent = extent(data.ys.iter().copied());
        self.summary = Summary::new(&data.ys);
        self.data = data;
        self.thinned = None;
    }

    /// Take B's side of the series from `b`, by the check a new log's
    /// series pass, so a type logged in several instances is never read
    /// as one; see [`key_in`]. None clears it.
    fn extract_b(&mut self, b: Option<&LoadedLog>) {
        self.data_b = None;
        self.summary_b = None;
        self.thinned_b = None;
        self.extent_b = None;
        self.extent_b_over = None;
        self.unit_b = None;
        self.b_note = None;
        self.b_key = None;
        let Some((b, key)) = b.and_then(|b| Some((b, key_in(b, &self.key)?))) else {
            return;
        };
        let Ok(data) = b.series(&key) else {
            return;
        };
        if key.instance != self.key.instance {
            self.b_note = Some(key.label());
        }
        self.unit_b = unit(b, &key);
        self.extent_b = extent(data.ys.iter().copied());
        self.summary_b = Some(Summary::new(&data.ys));
        self.data_b = Some(data);
        // a series for B's side alone is named as this B names the field,
        // as one picked from what only B logs is, whichever B it is now
        if self.only_b() {
            self.title = title(b, &key);
        }
        self.b_key = Some(key);
    }

    /// The id of A's line and of B's, each with whether there is one to
    /// draw and what the legend last said of it.
    fn lines(&self) -> [(ItemId, bool, LegendLine); 2] {
        [
            (line_id(&self.key), !self.only_b(), self.legend_a),
            (line_id_b(&self.key), self.data_b.is_some(), self.legend_b),
        ]
    }

    /// Find B's extent over its samples within `window`, on B's clock,
    /// unless it was found over that window already.
    fn fit_b_extent(&mut self, window: (f64, f64)) {
        let over = (window.0.to_bits(), window.1.to_bits());
        if self.extent_b_over == Some(over) {
            return;
        }
        self.extent_b_over = Some(over);
        self.extent_b = self.data_b.as_ref().and_then(|data| {
            let (xs, ys) = (&data.xs, &data.ys);
            let from = xs.partition_point(|x| *x < window.0);
            let to = xs.partition_point(|x| *x <= window.1);
            // where the line crosses an edge, the point drawn on it, as
            // [`clip`] draws it, counts too: a sample just past an edge
            // sizes the axis by what shows of the line to it
            let crossing = |i: usize, x: f64| {
                (i > 0 && i < xs.len() && xs[i - 1] < x && x < xs[i]).then(|| {
                    ys[i - 1] + (ys[i] - ys[i - 1]) * (x - xs[i - 1]) / (xs[i] - xs[i - 1])
                })
            };
            let edges = [crossing(from, window.0), crossing(to, window.1)];
            extent(
                ys.get(from..to)?
                    .iter()
                    .copied()
                    .chain(edges.into_iter().flatten()),
            )
        });
    }

    /// Whether A and B give the field units that differ, so that their
    /// values do not compare. A heading is in degrees as any angle is,
    /// which firmware has logged under either unit.
    fn units_differ(&self) -> bool {
        fn kind(unit: &str) -> &str {
            if unit == "degheading" { "deg" } else { unit }
        }
        matches!((&self.unit, &self.unit_b), (Some(a), Some(b)) if kind(a) != kind(b))
    }

    /// What the chip says on hover while B is open, called `letter`: that
    /// A, B or neither has the field, which instance of B's stands for A's,
    /// and a unit of B's that is not A's, against which no difference is
    /// read.
    fn b_hover(&self, letter: Letter) -> Option<String> {
        match (self.only_b(), self.data_b.is_none()) {
            (true, true) => return Some(format!("not in A or {letter}")),
            (true, false) => return Some("not in A".to_string()),
            (false, true) => return Some(format!("not in {letter}")),
            (false, false) => {}
        }
        let unit = self
            .unit_b
            .as_deref()
            .filter(|_| self.units_differ())
            .map(|unit| format!("{letter} logs it in {unit}: no \u{394} is read"));
        let note = self
            .b_note
            .as_ref()
            .map(|note| format!("{letter}'s {note}"));
        match (note, unit) {
            (Some(note), Some(unit)) => Some(format!("{note}; {unit}")),
            (note, unit) => note.or(unit),
        }
    }

    /// Whether the field is an angle in degrees, whose difference goes the
    /// short way round: by A's unit, else B's.
    fn is_angle(&self) -> bool {
        matches!(
            self.unit.as_deref().or(self.unit_b.as_deref()),
            Some("deg" | "degheading")
        )
    }

    /// The lowest and highest value of both sides.
    fn extent_both(&self) -> Option<(f64, f64)> {
        match (self.extent, self.extent_b) {
            (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
            (one, other) => one.or(other),
        }
    }
}

/// One series' samples nearest the cursor: A's, and B's while B is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Readout {
    pub title: String,
    pub color: Color32,
    /// A's sample, its time since boot and its value. With B open, None
    /// reads as a dash: a hidden line, or a cursor its samples do not
    /// reach, by [`Moved::read`].
    pub a: Option<(f64, f64)>,
    /// B's sample nearest the cursor less the offset, its time on B's
    /// clock; None reads as a dash, and is all there is with no B open.
    pub b: Option<(f64, f64)>,
    /// A's value less B's, the short way round for an angle; None reads
    /// as a dash.
    pub difference: Option<f64>,
}

/// Log B as the plot holds it: the log, the seconds that move its times
/// onto A's clock, and what it is called on screen.
#[derive(Debug)]
pub struct PlotB {
    pub log: Arc<LoadedLog>,
    pub offset: f64,
    pub letter: Letter,
}

/// Who picked the series on the plot.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum PickedBy {
    /// The person, who keeps them from one log to the next.
    #[default]
    Person,
    /// The app, through [`PlotPanel::pick_default`], and the person has
    /// changed nothing about them: they go with the log they were picked
    /// for.
    App,
}

/// The plot's state: what is drawn, where the playhead is and what the
/// cursor is over.
#[derive(Debug, Default)]
pub struct PlotPanel {
    pub selected: Vec<Selected>,
    picked_by: PickedBy,
    next_color: usize,
    /// The samples at the cursor, one per series. The pointer leaving
    /// the plot leaves values in it, so they stay readable and the row
    /// keeps its height; empty until the cursor has been anywhere.
    pub readout: Vec<Readout>,
    /// Where playback is and goes on from, in board time: every seek
    /// moves it, and so does playing. None until the first of either on
    /// this log. Always at a time the timeline covers.
    playhead: Option<f64>,
    /// The time the open logs cover, which the playhead keeps to, set
    /// through [`Self::set_timeline`]; empty until then.
    timeline: Timeline,
    /// Board time the readout reads at, which the map marks and the
    /// events list highlights: the pointer's while it moves over the plot
    /// with playback paused, the playhead's otherwise. Before the first
    /// seek there is no playhead to go back to, and the cursor stays
    /// where the pointer last was.
    pub cursor: Option<f64>,
    /// Where the pointer was over the plot last frame, on screen. The
    /// cursor follows the pointer only as it moves there, so a pause, a
    /// step, or a view that pans under a resting pointer leaves the
    /// cursor at the playhead.
    hover: Option<Pos2>,
    /// The view paging last set, to tell it from one the user has set
    /// since.
    paged: Option<RangeInclusive<f64>>,
    /// The playhead at the end of the last frame played, to tell a
    /// playhead that left the view from a view moved off it; None while
    /// paused.
    last_played: Option<f64>,
    /// The playhead as the plot last drew it, to tell whether it moved
    /// while the plot was out of sight.
    drawn_playhead: Option<f64>,
    /// Why the last series could not be added.
    pub error: Option<String>,
    /// Show the whole of the data on the next frame: set when the log
    /// changes under the plot, whose zoom would otherwise carry over.
    reset_view: bool,
    /// The series hidden through the legend, by the id their line carries,
    /// as of the last frame; they stay out of the readout.
    hidden: Vec<ItemId>,
    /// A time to bring into view on the next frame.
    pending_seek: Option<f64>,
    /// A seek the events list has yet to bring into view: it may be on
    /// the other tab, or filtered empty, when the seek is made.
    follow: bool,
    /// Log B while it is open, set through [`Self::set_b`] and
    /// [`Self::pick_b`].
    b: Option<PlotB>,
    /// B changed: the lines hidden for the B before are shown again on
    /// the next frame, where the plot's memory is.
    show_b_lines: bool,
    /// A and B swapped: on the next frame, where the plot's memory is,
    /// the hidden lines swap sides and a zoomed view moves by these
    /// seconds onto the new A's clock.
    swapped: Option<f64>,
    /// Lines thinned afresh since the plot was made, a statistic the
    /// tests read: a frame whose view holds adds none.
    misses: usize,
}

/// The plot's id, fixed so its memory can be read back.
const PLOT_ID: &str = "aftermission_plot";

/// The least size the plot is laid out at, whatever room is left.
const MIN_SIZE: egui::Vec2 = egui::vec2(64.0, 48.0);

/// What the panel says while it has nothing better to say there.
#[derive(Debug, Clone, Copy)]
pub struct Hints<'a> {
    /// Where to pick a field, while none is on the plot.
    pub empty: &'a str,
    /// Whether to say what a click and a drag do, until there is a cursor
    /// to read the values at, and while the plot has the height to spare.
    pub gestures: bool,
}

/// The least height, for the plot and the line under it, that has room for
/// what [`Hints::gestures`] says: up to four lines beside a narrow plot.
const GESTURES_HEIGHT: f32 = 200.0;

/// The height the values at the cursor leave the plot and the mode names
/// over it, where there is that much: past it they scroll.
const VALUES_LEAVE: f32 = 150.0;
/// The height the values take however little that leaves: a line of them
/// and part of the next, which shows that there are more.
const VALUES_LEAST: f32 = 26.0;

/// What a series' line is hashed from into the id it carries. The plot
/// hashes it itself, so the line takes this, not the id.
fn line_source(key: &SeriesKey) -> impl Hash + '_ {
    key
}

/// What a series' line of B's is hashed from into its id.
fn line_source_b(key: &SeriesKey) -> impl Hash + '_ {
    (key, "B")
}

/// The id a series' line carries, which the legend hides it by.
fn line_id(key: &SeriesKey) -> ItemId {
    ItemId::new(line_source(key))
}

/// The id of a series' line of B's, which the legend hides by itself.
fn line_id_b(key: &SeriesKey) -> ItemId {
    ItemId::new(line_source_b(key))
}

/// How much of a series' color B's line keeps: half its opacity.
const B_OPACITY: f32 = 0.5;

/// Distinct hues for successive series.
const PALETTE: [Color32; 10] = [
    Color32::from_rgb(77, 148, 255),
    Color32::from_rgb(255, 140, 40),
    Color32::from_rgb(70, 200, 90),
    Color32::from_rgb(235, 70, 70),
    Color32::from_rgb(170, 120, 240),
    Color32::from_rgb(200, 150, 90),
    Color32::from_rgb(240, 120, 200),
    Color32::from_rgb(160, 160, 160),
    Color32::from_rgb(200, 200, 50),
    Color32::from_rgb(60, 200, 220),
];

impl PlotPanel {
    /// Whether A's field `key` is on the plot: a series whose A side was
    /// read by it, as after a swap one keyed by another instance's can be.
    #[must_use]
    pub fn is_selected(&self, key: &SeriesKey) -> bool {
        self.selected.iter().any(|s| s.a_key.as_ref() == Some(key))
    }

    /// Whether a field of A's type `name` is on the plot, in any instance.
    #[must_use]
    pub fn has_type(&self, name: &str) -> bool {
        self.selected
            .iter()
            .any(|s| s.a_key.as_ref().is_some_and(|key| key.type_name == name))
    }

    /// Add A's field `key` to the plot, or take it off when it is on, by
    /// the rule [`Self::is_selected`] ticks it by. A series that cannot be
    /// extracted leaves its reason in `error`.
    pub fn toggle(&mut self, key: SeriesKey, log: &LoadedLog) {
        if let Some(index) = self
            .selected
            .iter()
            .position(|s| s.a_key.as_ref() == Some(&key))
        {
            self.remove(index);
            return;
        }
        match log.series(&key) {
            Ok(data) => {
                let color = PALETTE[self.next_color % PALETTE.len()];
                self.next_color += 1;
                let title = title(log, &key);
                let unit = unit(log, &key);
                let mut s = Selected::new(key, title, YAxis::Left, color, data);
                s.unit = unit;
                s.extract_b(self.b.as_ref().map(|b| &*b.log));
                self.selected.push(s);
                self.picked_by = PickedBy::Person;
                self.error = None;
                self.refresh_readout();
            }
            Err(message) => self.error = Some(message),
        }
    }

    /// Whether B's field `key` is on the plot as a series for B's side
    /// alone: one whose B side was read by `key`, so a series a swap left
    /// in the other instance form of B's key ticks too. A compare per
    /// series, as the side panel asks it for every checkbox of what only
    /// B logs, every frame.
    #[must_use]
    pub fn is_selected_b(&self, key: &SeriesKey) -> bool {
        self.selected
            .iter()
            .any(|s| s.only_b() && s.b_key.as_ref() == Some(key))
    }

    /// Add B's field `key`, one A lacks, to the plot as a series for B's
    /// side alone, or take it off when it is on, by the rule
    /// [`Self::is_selected_b`] ticks it by. It is read from the B the plot
    /// holds, so it is read and ticked by the same B; without B, or where
    /// B lacks it, nothing changes.
    pub fn toggle_b(&mut self, key: SeriesKey) {
        if let Some(index) = self
            .selected
            .iter()
            .position(|s| s.only_b() && s.b_key.as_ref() == Some(&key))
        {
            self.remove(index);
            return;
        }
        let Some(b) = self.b.as_ref().map(|b| Arc::clone(&b.log)) else {
            return;
        };
        let color = PALETTE[self.next_color % PALETTE.len()];
        let title = title(&b, &key);
        let mut s = Selected::new(key, title, YAxis::Left, color, Series::default());
        // B's alone: no A side, so neither A's tree nor the CSV export
        // takes it for one of A's
        s.a_key = None;
        s.extract_b(Some(&b));
        if s.data_b.is_none() {
            return;
        }
        self.next_color += 1;
        self.selected.push(s);
        self.picked_by = PickedBy::Person;
        self.error = None;
        self.refresh_readout();
    }

    /// Whether any series on the plot has an A side, hidden through the
    /// legend or not: what tells a plot of B's lines alone, which no CSV
    /// export writes, from one whose A lines are hidden.
    #[must_use]
    pub fn has_a_series(&self) -> bool {
        self.selected.iter().any(|s| !s.only_b())
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.selected.len() {
            self.selected.remove(index);
            self.picked_by = PickedBy::Person;
            self.refresh_readout();
        }
    }

    /// Put A's fields `keys` on an empty plot, from the first color on; a
    /// plot with a series on it stays as it is. They go with the log, by
    /// [`Self::drop_default`], until the person adds a series, takes one
    /// off, moves one to the other axis or swaps the logs: from then on
    /// they are the person's own picks.
    pub fn pick_default(&mut self, keys: impl IntoIterator<Item = SeriesKey>, log: &LoadedLog) {
        if !self.selected.is_empty() {
            return;
        }
        self.clear();
        for key in keys {
            self.toggle(key, log);
        }
        self.picked_by = PickedBy::App;
    }

    /// Take the series [`Self::pick_default`] picked off again, unless the
    /// person has made them their own.
    pub fn drop_default(&mut self) {
        if self.picked_by == PickedBy::App {
            self.clear();
        }
    }

    /// The readout for the current series at the last cursor position.
    fn refresh_readout(&mut self) {
        let pair = self.b.as_ref().map(|b| {
            let a = Moved {
                offset: 0.0,
                range: self.timeline.of_a().cloned(),
            };
            let b = Moved {
                offset: b.offset,
                range: b.log.time_range_moved(b.offset),
            };
            [a, b]
        });
        self.readout = match self.cursor {
            Some(cursor) => readout_at(&self.selected, cursor, &self.hidden, pair.as_ref()),
            None => Vec::new(),
        };
    }

    /// Compare `b` with A, or nothing with None: B's side of every series
    /// is taken when the log changes, and the readout reads again, so a new
    /// offset shows at once. Another log here has just opened, or is what
    /// a close left, and the pair is set up afresh: B's lines all show, and
    /// a series neither log has goes. For one the person flips to, see
    /// [`Self::pick_b`].
    pub fn set_b(&mut self, b: Option<PlotB>) {
        let same = match (&self.b, &b) {
            (Some(old), Some(new)) => Arc::ptr_eq(&old.log, &new.log),
            (old, new) => old.is_none() && new.is_none(),
        };
        self.b = b;
        if !same {
            self.extract_b_sides();
            self.selected.retain(|s| !s.only_b() || s.data_b.is_some());
            // B's lines keep their ids from one B to the next
            self.show_b_lines = true;
            for s in &mut self.selected {
                s.legend_b = LegendLine::default();
            }
            let shown: Vec<ItemId> = self.selected.iter().map(|s| line_id_b(&s.key)).collect();
            self.hidden.retain(|id| !shown.contains(id));
        }
        self.refresh_readout();
    }

    /// Compare `b`, open already, with A in place of the log before it,
    /// and leave the plot as it is set up: a line hidden through the legend
    /// stays hidden, and a series only the log before had stays, empty,
    /// until a log that has it is compared again.
    pub fn pick_b(&mut self, b: PlotB) {
        self.b = Some(b);
        self.extract_b_sides();
        self.hide_remembered();
        self.refresh_readout();
    }

    /// Take B's side of every series from the B that is open now.
    fn extract_b_sides(&mut self) {
        let b = self.b.as_ref().map(|b| &*b.log);
        for s in &mut self.selected {
            s.extract_b(b);
        }
    }

    /// Hide the lines that came back to a series and were hidden when last
    /// drawn, so the readout leaves them out before the next frame puts
    /// them back into the plot's memory.
    fn hide_remembered(&mut self) {
        for s in &self.selected {
            for (id, _, legend) in s.lines().into_iter().filter(|(_, has, _)| *has) {
                if legend.hidden && !self.hidden.contains(&id) {
                    self.hidden.push(id);
                }
            }
        }
        // sorted, so the same set always compares equal
        self.hidden.sort_unstable_by_key(|id| id.value());
    }

    /// Swap A and B under the series, as the pair's Swap does: `a` is
    /// the new A, and `b`, moved onto its clock by its offset, the new B.
    /// Every series stays, A's side taken from `a`, or none where `a`
    /// lacks the field, so that a second swap brings back what the first
    /// took; one neither has, which another open log may, stays too. The
    /// lines hidden through the legend swap sides, and the playhead, the
    /// cursor and a zoomed view move by the offset onto the new A's clock,
    /// where the same moment is, the playhead kept to `timeline`, what the
    /// logs cover on that clock, and a zoomed view then panned onto it.
    /// Default picks are the person's from here on: they have compared two
    /// logs on them, and one of the two may be their own.
    pub fn swap(&mut self, a: &LoadedLog, b: PlotB, timeline: Timeline) {
        let offset = b.offset;
        self.picked_by = PickedBy::Person;
        for s in &mut self.selected {
            // A's side found as B's is, so the instance B drew a moment
            // ago for this series is A's now; the series keeps its key
            if let Some((Ok(data), key)) = key_in(a, &s.key).map(|key| (a.series(&key), key)) {
                s.replace_data(data);
                s.title = title(a, &key);
                s.unit = unit(a, &key);
                s.a_key = Some(key);
            } else {
                s.replace_data(Series::default());
                s.unit = None;
                s.a_key = None;
            }
            s.extract_b(Some(&b.log));
            std::mem::swap(&mut s.legend_a, &mut s.legend_b);
        }
        self.b = Some(b);
        // the readout reads the swapped sides until the next frame reads
        // the plot's memory, swapped the same way then
        self.hidden = self.hidden.iter().map(|id| self.other_side(*id)).collect();
        self.timeline = timeline;
        let moved = self.playhead.map(|time| time + offset);
        self.playhead = moved.and_then(|time| self.timeline.hold(time));
        // a zoomed view moves by the offset alone, so a playhead held to
        // the timeline can be off it, as where the other logs lie
        // elsewhere on the new A's clock: the view pans to it then, as to
        // a seek
        self.pending_seek = self.playhead.filter(|_| self.playhead != moved);
        self.cursor = self
            .cursor
            .and_then(|time| self.timeline.hold(time + offset));
        self.hover = None;
        self.paged = None;
        self.last_played = None;
        self.swapped = Some(offset);
        self.refresh_readout();
    }

    /// For a frame that does not draw the plot, which pages its view as it
    /// plays: a playhead that has moved since is brought into view when
    /// the plot is back. One that has not leaves the view alone.
    pub fn out_of_sight(&mut self) {
        if self.playhead != self.drawn_playhead {
            self.pending_seek = self.playhead;
        }
    }

    /// Take every series off; the next one picked takes the first color
    /// again. The playhead stays, the cursor goes back to it, and a seek
    /// the events list has yet to follow still waits for it.
    pub fn clear(&mut self) {
        self.selected.clear();
        self.picked_by = PickedBy::Person;
        self.next_color = 0;
        self.readout.clear();
        self.cursor = self.playhead;
    }

    /// The logs open, or where they lie on A's clock, have changed: from
    /// here on the playhead keeps to `timeline`, and one no log covers any
    /// more goes to the nearest moment one does.
    pub fn set_timeline(&mut self, timeline: Timeline) {
        self.timeline = timeline;
        let Some(playhead) = self.playhead else {
            return;
        };
        let held = self.timeline.hold(playhead);
        if held != Some(playhead)
            && let Some(held) = held
        {
            self.seek(held);
        }
    }

    /// The time the open logs cover, on A's clock.
    #[must_use]
    pub fn timeline(&self) -> &Timeline {
        &self.timeline
    }

    /// Where playback is and goes on from.
    #[must_use]
    pub fn playhead(&self) -> Option<f64> {
        self.playhead
    }

    /// Put the playhead and the cursor at `time`, or at the nearest moment
    /// the timeline covers, panning the view there when it is off screen:
    /// what a click on the plot, in the events list, on a parameter change
    /// or on the map does, and the transport's steps and slider. A time
    /// that is not finite, as a record logged before the first timed one
    /// has, is no place to go, and with no timeline there is none.
    pub fn seek(&mut self, time: f64) {
        let Some(time) = self.timeline.hold(time) else {
            return;
        };
        self.playhead = Some(time);
        self.cursor = Some(time);
        self.pending_seek = Some(time);
        self.follow = true;
        self.refresh_readout();
    }

    /// Move the playhead and the cursor to `time` as playing does, the
    /// view left to paging.
    pub fn play_to(&mut self, time: f64) {
        let Some(time) = self.timeline.hold(time) else {
            return;
        };
        self.playhead = Some(time);
        self.cursor = Some(time);
        self.refresh_readout();
    }

    /// Whether a seek waits for the events list to follow it, for the
    /// list to clear once it has.
    pub fn follow_mut(&mut self) -> &mut bool {
        &mut self.follow
    }

    /// Re-extract every series from a newly opened log, dropping those it
    /// does not have, so a plot set up on one flight carries to the next.
    /// A series is read by the key its A side was read by, the field on
    /// screen and ticked, then by its own, and takes the key found: B goes,
    /// as a new A closes it, and with it the reason the two differed. The
    /// view resets to the whole of the new log.
    pub fn reload(&mut self, log: &LoadedLog) {
        self.b = None;
        self.selected.retain_mut(|s| {
            s.extract_b(None);
            let found = [s.a_key.clone(), Some(s.key.clone())]
                .into_iter()
                .flatten()
                .find_map(|key| match log.series(&key) {
                    Ok(data) if log.has_series(&key) => Some((key, data)),
                    _ => None,
                });
            let Some((key, data)) = found else {
                return false;
            };
            s.replace_data(data);
            s.title = title(log, &key);
            s.unit = unit(log, &key);
            s.key = key.clone();
            s.a_key = Some(key);
            true
        });
        self.forget_position();
    }

    /// The log is closed: B goes with it, and the playhead, the cursor
    /// and the view forget it. The series stay picked, as they do from
    /// one A to the next, but give up their samples, which are most of
    /// what a plot holds in memory: the next log fills them again. Default
    /// picks go with the log.
    pub fn unload(&mut self) {
        self.drop_default();
        self.set_b(None);
        for s in &mut self.selected {
            s.replace_data(Series::default());
        }
        self.forget_position();
    }

    /// Forget where the log before was read and played: the next one
    /// starts with no playhead and the whole of its data in view.
    fn forget_position(&mut self) {
        self.readout.clear();
        self.playhead = None;
        self.cursor = None;
        self.hover = None;
        self.paged = None;
        self.last_played = None;
        self.follow = false;
        self.reset_view = true;
    }

    /// The series showing: the selected ones not hidden through the
    /// legend, as of the last frame. What the readout reads and the CSV
    /// export writes.
    pub fn showing(&self) -> impl Iterator<Item = &Selected> {
        self.selected
            .iter()
            .filter(|s| !s.only_b() && !self.hidden.contains(&line_id(&s.key)))
    }

    /// The time range in view while the plot is zoomed or panned; None
    /// while the view follows the data and shows all of it.
    #[must_use]
    pub fn zoomed_range(&self, ctx: &egui::Context) -> Option<RangeInclusive<f64>> {
        let memory = PlotMemory::load(ctx, Id::unique(PLOT_ID))?;
        (!memory.auto_bounds.x && !self.reset_view).then(|| memory.bounds().range_x())
    }

    /// Whether the next frame shows the whole of the data, for tests.
    #[cfg(test)]
    pub(crate) fn resets_view(&self) -> bool {
        self.reset_view
    }

    /// Zoom the view to `range` of time, the values fitting what it shows,
    /// as a box zoom drawn around the data does; for tests, once the plot
    /// has drawn.
    #[cfg(test)]
    pub(crate) fn zoom_to(ctx: &egui::Context, range: RangeInclusive<f64>) {
        let id = Id::unique(PLOT_ID);
        let mut memory = PlotMemory::load(ctx, id).expect("the plot has drawn");
        let [_, bottom] = memory.bounds().min();
        let [_, top] = memory.bounds().max();
        memory.set_bounds(egui_plot::PlotBounds::from_min_max(
            [*range.start(), bottom],
            [*range.end(), top],
        ));
        memory.auto_bounds = egui::Vec2b::new(false, true);
        memory.store(ctx, id);
    }

    /// Where the plot last drew its lines, for tests.
    #[cfg(test)]
    pub(crate) fn frame(ctx: &egui::Context) -> Rect {
        let memory = PlotMemory::load(ctx, Id::unique(PLOT_ID)).expect("the plot has drawn");
        *memory.transform().frame()
    }

    /// Thin every line afresh, hidden ones too, over the range and the
    /// width the plot's memory holds, and give the points' count: what a
    /// frame that has nothing kept pays to thin, for the frame-cost bench
    /// (`frame_cost` in the app's tests). Nothing while the plot has not
    /// drawn.
    #[cfg(test)]
    pub(crate) fn thin_all(&self, ctx: &egui::Context) -> usize {
        let Some(memory) = PlotMemory::load(ctx, Id::unique(PLOT_ID)) else {
            return 0;
        };
        let transform = memory.transform();
        let visible = transform.bounds().range_x();
        let b_offset = self.b.as_ref().map(|b| b.offset);
        let beyond_a = self.beyond_a();
        let (range, within_range) = lines_range(
            &self.selected,
            &self.hidden,
            b_offset,
            beyond_a.as_ref(),
            memory.auto_bounds.x,
            &visible,
        );
        let lines = Lines {
            map: AxisMap::new(&self.selected),
            range: &range,
            width: transform.frame().width(),
            b_offset,
            letter: self.b_letter(),
            within_range,
        };
        self.selected
            .iter()
            .map(|s| {
                let Thinned { b, a } = lines.thin(s);
                b.map_or(0, |points| points.len()) + a.map_or(0, |points| points.len())
            })
            .sum()
    }

    /// The series chips, the lanes of flight mode names, the plot and the
    /// cursor readout, for `log` as A, with the logs `beside` it, whose
    /// modes have lanes too. The readout takes a panel at the bottom sized
    /// to its lines, and the plot the rest. While `playing`, the pointer
    /// leaves the cursor alone and a zoomed view pages to keep the playhead
    /// on screen.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        log: &LoadedLog,
        beside: &[OpenLog],
        settings: &Settings,
        playing: bool,
        hints: Hints<'_>,
    ) {
        // With no room for it all, what is left over is cut off, not drawn
        // over the panels under this one, which would lose their clicks.
        clip_to_room(ui);
        self.series_bar(ui, hints.empty);
        let room = ui.available_height();
        let show_readout = if self.cursor.is_some() {
            room >= VALUES_LEAST
        } else {
            hints.gestures && room >= GESTURES_HEIGHT
        };
        if show_readout {
            egui::Panel::bottom("plot_readout")
                .resizable(false)
                .show_separator_line(false)
                .show(ui, |ui| {
                    // what the hint says is only there with room for it
                    let height = if self.cursor.is_some() {
                        (room - VALUES_LEAVE).max(VALUES_LEAST)
                    } else {
                        room
                    };
                    // the panel is as high as last frame's values were, and
                    // the scroll area would not grow past it by itself
                    ui.set_max_height(height);
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| self.readout_bar(ui, log, settings));
                });
        }
        // nor over the values: neither the mode names nor the legend shrink
        // with the plot
        clip_to_room(ui);
        let compared = self.b.as_ref().map(|b| b.log.id);
        let modes = settings
            .show_modes
            .then(|| ModeLanes::take(ui, log, beside, compared));
        // with no room it is laid out all the same, for the state it keeps
        let height = ui.available_height().max(MIN_SIZE.y);
        self.plot(ui, log, settings, height, playing, modes);
    }

    /// One chip per series: its color, name, axis and a way off the plot.
    /// While B is open, a chip whose field B lacks says so on hover, one
    /// whose B side is another instance names it, and one whose unit B
    /// gives otherwise says so. With no series, `empty_hint`, which says
    /// where to pick one.
    fn series_bar(&mut self, ui: &mut egui::Ui, empty_hint: &str) {
        if self.selected.is_empty() {
            ui.weak(empty_hint);
            return;
        }
        let b = self.b.as_ref().map(|b| b.letter);
        let dark = ui.visuals().dark_mode;
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            for (index, s) in self.selected.iter_mut().enumerate() {
                ui.colored_label(line_color(s.color, dark), "\u{25A0}");
                // a series for B's side alone is marked as B's, weaker,
                // so it does not read as one of A's; one neither log has
                // is weaker too, and marked as no one's
                let name = match b.filter(|_| s.data_b.is_some()) {
                    Some(letter) if s.only_b() => ui.weak(format!("{letter} {}", s.title)),
                    _ if s.only_b() => ui.weak(&s.title),
                    _ => ui.label(&s.title),
                };
                if let Some(text) = b.and_then(|letter| s.b_hover(letter)) {
                    name.on_hover_text(text);
                }
                let axis = match s.axis {
                    YAxis::Left => "L",
                    YAxis::Right => "R",
                };
                if ui
                    .small_button(axis)
                    .on_hover_text("Left or right axis")
                    .clicked()
                {
                    s.axis = s.axis.flipped();
                    self.picked_by = PickedBy::Person;
                }
                if ui.small_button("\u{d7}").on_hover_text("Remove").clicked() {
                    remove = Some(index);
                }
                ui.add_space(8.0);
            }
        });
        if let Some(index) = remove {
            self.remove(index);
        }
    }

    fn plot(
        &mut self,
        ui: &mut egui::Ui,
        log: &LoadedLog,
        settings: &Settings,
        height: f32,
        playing: bool,
        modes: Option<ModeLanes<'_>>,
    ) {
        let reset = self.ready_memory(ui.ctx());
        self.fit_b_extents();
        let map = AxisMap::new(&self.selected);
        let beyond_a = self.beyond_a();
        // with no line to fit, the view would be a moment at zero
        let flight = log.time_range().filter(|_| !self.shows_a_line());
        // the grid stays behind the lines: in the text's color, its
        // default, it would stand out as much as they do
        let mut plot = new_plot(log, settings, map, height, playing, reset)
            .grid_color(ui.visuals().weak_text_color());
        if let Some(stretch) = beyond_a.as_ref().or(flight.as_ref()) {
            // the whole of it, though no line may reach its ends, or any
            // of it where only a log not compared has data
            plot = plot.include_x(*stretch.start()).include_x(*stretch.end());
        }

        let letter = self.b_letter();
        let selected = &mut self.selected;
        let hidden = &self.hidden;
        let (playhead, cursor, last_hover) = (self.playhead, self.cursor, self.hover);
        let paged = self.paged.clone();
        let last_played = self.last_played;
        let seek = self.pending_seek.take();
        let timeline = &self.timeline;
        let b_offset = self.b.as_ref().map(|b| b.offset);
        let show_modes = settings.show_modes;
        let playhead_stroke = Stroke::new(1.5, ui.visuals().strong_text_color());
        let response = plot.show(ui, |plot_ui| {
            // Where the pointer is while it is over the plot, and its time.
            let response = plot_ui.response();
            let at = response.hover_pos();
            let pointer = plot_ui
                .pointer_coordinate()
                .filter(|_| at.is_some())
                .map(|p| p.x);
            // A double-click shows the whole log again, and nothing else
            // moves the view in its frame, which would turn the reset off.
            let resetting = response.double_clicked();
            // A click seeks, to a time a log covers, as the margins around
            // the data reach past them: not the second click of a
            // double-click. A drag, a box zoom and the legend's entries
            // are no click on the plot.
            let click = clicked_at(response)
                .filter(|_| !resetting)
                .map(|pos| plot_ui.plot_from_screen(pos).x)
                .and_then(|x| timeline.hold(x));
            let playhead = click.or(playhead);
            let cursor = if click.is_some() {
                click
            } else if let Some(x) = pointer.filter(|_| !playing && at != last_hover) {
                Some(x)
            } else if at.is_none() && last_hover.is_some() {
                // the pointer has left: back to the playhead
                playhead.or(cursor)
            } else {
                cursor
            };

            // the bounds follow the data, or will from this frame's reset
            let auto_x = plot_ui.auto_bounds().x || resetting;
            let mut paged = paged;
            let visible = if auto_x {
                plot_ui.plot_bounds().range_x()
            } else {
                let playing = playhead.filter(|_| playing);
                move_zoomed(plot_ui, seek, playing, last_played, &mut paged)
            };
            let (x_range, within_range) = lines_range(
                selected,
                hidden,
                b_offset,
                beyond_a.as_ref(),
                auto_x,
                &visible,
            );
            let width = plot_ui.transform().frame().width();

            if show_modes {
                // a view that follows the data moves after this closure,
                // to where last frame's window says nothing of
                let whole = f64::NEG_INFINITY..=f64::INFINITY;
                mode_bands(plot_ui, log, if auto_x { &whole } else { &visible });
            }
            let lines = Lines {
                map,
                range: &x_range,
                width,
                b_offset,
                letter,
                within_range,
            };
            let misses = lines.draw_all(plot_ui, selected, hidden);

            time_marks(plot_ui, cursor, playhead, playhead_stroke);
            Found {
                at,
                click,
                cursor,
                paged,
                misses,
            }
        });

        if let Some(modes) = modes {
            modes.draw(ui, &response.transform);
        }
        let found = response.inner;
        self.misses += found.misses;
        self.hover = found.at;
        self.paged = found.paged;
        if let Some(time) = found.click {
            self.seek(time);
        } else if found.cursor != self.cursor {
            self.cursor = found.cursor;
            self.refresh_readout();
        }
        self.last_played = self.playhead.filter(|_| playing);
        self.drawn_playhead = self.playhead;
    }

    /// Bring the plot's memory up to what happened since the last frame,
    /// before this one draws by it, and give whether the frame resets the
    /// plot, which rebuilds the memory with nothing hidden and the whole of
    /// the data in view.
    fn ready_memory(&mut self, ctx: &egui::Context) -> bool {
        let reset = std::mem::take(&mut self.reset_view);
        if std::mem::take(&mut self.show_b_lines) {
            self.show_b_lines_in_memory(ctx);
        }
        if let Some(offset) = self.swapped.take() {
            self.swap_in_memory(ctx, offset);
        }
        self.sync_hidden(ctx, reset);
        reset
    }

    /// The line on the other side of the one `id` names: B's line of the
    /// series whose A line it is, or the reverse; `id` itself where it is
    /// no line of a series on the plot. What a swap does to the hidden
    /// lines, in the readout's set and in the plot's memory alike.
    fn other_side(&self, id: ItemId) -> ItemId {
        for s in &self.selected {
            let (a, b) = (line_id(&s.key), line_id_b(&s.key));
            if id == a {
                return b;
            }
            if id == b {
                return a;
            }
        }
        id
    }

    /// Show the lines of B's the legend hid in the plot's memory, which
    /// the legend reads its ticks from.
    fn show_b_lines_in_memory(&self, ctx: &egui::Context) {
        let id = Id::unique(PLOT_ID);
        let Some(mut memory) = PlotMemory::load(ctx, id) else {
            return;
        };
        for s in &self.selected {
            memory.hidden_items.remove(&line_id_b(&s.key));
        }
        memory.store(ctx, id);
    }

    /// Swap the sides of the lines hidden through the legend in the
    /// plot's memory, and move a zoomed view by `offset` onto the new A's
    /// clock; a view that follows the data fits the new A by itself.
    fn swap_in_memory(&self, ctx: &egui::Context, offset: f64) {
        let id = Id::unique(PLOT_ID);
        let Some(mut memory) = PlotMemory::load(ctx, id) else {
            return;
        };
        let swapped = memory
            .hidden_items
            .drain()
            .map(|id| self.other_side(id))
            .collect();
        memory.hidden_items = swapped;
        if !memory.auto_bounds.x {
            let bounds = memory.bounds();
            let ([left, bottom], [right, top]) = (bounds.min(), bounds.max());
            memory.set_bounds(PlotBounds::from_min_max(
                [left + offset, bottom],
                [right + offset, top],
            ));
        }
        memory.store(ctx, id);
    }

    /// Whether any line has samples to draw and is not hidden through the
    /// legend.
    fn shows_a_line(&self) -> bool {
        let of_b = |b: &PlotB| full_range_b(&self.selected, &self.hidden, b.offset);
        full_range(&self.selected, &self.hidden).is_some()
            || self.b.as_ref().and_then(of_b).is_some()
    }

    /// The stretch of the timeline the whole view shows in place of A's
    /// lines: the one the playhead is in while it is outside A's own time.
    fn beyond_a(&self) -> Option<RangeInclusive<f64>> {
        self.timeline.outside_a(self.playhead?).cloned()
    }

    /// Fit B's side of each series' extent to what the whole-flight view
    /// draws of it, as [`Lines::thin_b`] clips it: its samples within the
    /// range of A's lines, or within the stretch shown in their place (see
    /// [`Self::beyond_a`]), moved onto B's clock, or all of them where A
    /// has none. A value of B's never drawn then sizes no axis. Lines
    /// hidden through the legend count as shown, as they do in
    /// [`AxisMap`], so a click on the legend moves no other line.
    fn fit_b_extents(&mut self) {
        let Some(offset) = self.b.as_ref().map(|b| b.offset) else {
            return;
        };
        let window = self
            .beyond_a()
            .or_else(|| full_range(&self.selected, &[]))
            .map_or((f64::NEG_INFINITY, f64::INFINITY), |range| {
                (range.start() - offset, range.end() - offset)
            });
        for s in &mut self.selected {
            s.fit_b_extent(window);
        }
    }

    /// What B is called; with none open, nothing asks.
    fn b_letter(&self) -> Letter {
        self.b.as_ref().map_or(Letter::B, |b| b.letter)
    }

    /// Take the lines hidden through the legend from the plot's memory, to
    /// leave them out of the readout too, and give it back those of a line
    /// the frame before did not draw and this one does; see
    /// [`LegendLine`]. On a `reset` frame the plot rebuilds its memory with
    /// nothing hidden, so what was hidden no longer holds. The id of a line
    /// not drawn, as of a series taken off while hidden, is dropped from
    /// the memory: the plot drops them only while its legend has an entry,
    /// and kept, it would hide the line again when the series comes back.
    fn sync_hidden(&mut self, ctx: &egui::Context, reset: bool) {
        let id = Id::unique(PLOT_ID);
        let memory = PlotMemory::load(ctx, id).filter(|_| !reset);
        let mut hidden = Vec::new();
        for s in &mut self.selected {
            let lines = s.lines();
            for ((id, has, _), legend) in lines.into_iter().zip([&mut s.legend_a, &mut s.legend_b])
            {
                let in_memory = memory
                    .as_ref()
                    .is_some_and(|memory| memory.hidden_items.contains(&id));
                let remembered = legend.hidden && !legend.drawn && !reset;
                legend.hidden = in_memory || remembered;
                legend.drawn = has;
                if has && legend.hidden {
                    hidden.push(id);
                }
            }
        }
        if let Some(mut memory) = memory {
            let held = &memory.hidden_items;
            if held.len() != hidden.len() || !hidden.iter().all(|id| held.contains(id)) {
                memory.hidden_items = hidden.iter().copied().collect();
                memory.store(ctx, id);
            }
        }
        // sorted, so the same set always compares equal
        hidden.sort_unstable_by_key(|id| id.value());
        if hidden != self.hidden {
            self.hidden = hidden;
            self.refresh_readout();
        }
    }

    /// Time and value of every series at the cursor, or a hint. While B
    /// is open, B's value and the difference follow A's; no time of B's
    /// shows, only how far off its sample lies.
    fn readout_bar(&self, ui: &mut egui::Ui, log: &LoadedLog, settings: &Settings) {
        ui.horizontal_wrapped(|ui| {
            let Some(cursor) = self.cursor else {
                ui.weak(
                    "Click to seek, drag or scroll to pan, Ctrl+scroll or pinch to zoom, \
                     right-drag a box to zoom into it, double-click to see the whole log.",
                );
                return;
            };
            ui.monospace(timefmt::stamp(log.wall_clock(settings.time_axis), cursor));
            let b = self.b.as_ref().map(|b| (b.letter, cursor - b.offset));
            for r in &self.readout {
                ui.colored_label(line_color(r.color, ui.visuals().dark_mode), "\u{25A0}");
                ui.label(readout_text(r, cursor, b));
            }
        });
    }
}

/// Keep what `ui` draws from here on above the bottom of the room it has.
fn clip_to_room(ui: &mut egui::Ui) {
    let mut clip = ui.clip_rect();
    clip.max.y = clip.max.y.min(ui.available_rect_before_wrap().bottom());
    ui.set_clip_rect(clip);
}

/// What the readout says for one series at `cursor`: `ATT.Roll (deg) =
/// 3.21`, and while B is open, called by its letter and read at the time
/// given with it, on B's clock, `B 2.87  Δ +0.34`, each side noting how far
/// off its sample lies.
fn readout_text(r: &Readout, cursor: f64, b: Option<(Letter, f64)>) -> String {
    let side = |sample: Option<(f64, f64)>, at: f64| match sample {
        Some((time, value)) => format!(
            "{}{}",
            egui_plot::format_number(value, 4),
            offset_note(time, at)
        ),
        None => DASH.to_string(),
    };
    let mut text = format!("{} = {}", r.title, side(r.a, cursor));
    if let Some((letter, b_at)) = b {
        let difference = r.difference.map_or_else(
            || DASH.to_string(),
            |d| {
                let sign = if d > 0.0 { "+" } else { "" };
                format!("{sign}{}", egui_plot::format_number(d, 4))
            },
        );
        let _ = write!(text, "  {letter} {}  \u{394} {difference}", side(r.b, b_at));
    }
    text
}

/// What stands for a value the readout cannot read.
const DASH: &str = "\u{2013}";

/// How a frame draws each series' lines.
struct Lines<'a> {
    map: Option<AxisMap>,
    /// The time the lines are thinned over, on A's clock.
    range: &'a RangeInclusive<f64>,
    /// The plot's width in points.
    width: f32,
    /// B's offset onto A's clock, while B is open.
    b_offset: Option<f64>,
    /// What the legend calls B.
    letter: Letter,
    /// Whether the lines keep within `range`, as they do while the bounds
    /// follow the data: A's own reach past it only where it is a stretch
    /// outside A's time.
    within_range: bool,
}

/// A series' lines thinned for a frame: B's, on A's clock, and A's;
/// None for a side the series lacks.
#[cfg(test)]
struct Thinned {
    b: Option<Vec<PlotPoint>>,
    a: Option<Vec<PlotPoint>>,
}

/// What a line hidden through the legend is drawn with: one point, so the
/// plot keeps the line, and its legend entry, while it hides it.
const HIDDEN_STAND_IN: &[PlotPoint] = &[PlotPoint { x: 0.0, y: 0.0 }];

/// A line's points as a frame last thinned them, kept on the series with
/// what they were thinned for, so the next frame asking for the same is
/// given them again instead of walking every sample in view.
#[derive(Debug)]
struct Thinning {
    key: ThinKey,
    points: Vec<PlotPoint>,
}

/// What a line's points were thinned for: anything else that changes them
/// (a new log, a new B, a reload, a swap) replaces the series' data and
/// clears the entry with it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ThinKey {
    /// The range's two ends, by their bits.
    range: (u64, u64),
    /// The plot's width, by its bits.
    width: u32,
    /// The axis map, for a series on the right axis, whose points it maps
    /// into the left axis; None for one on the left, which owes the map
    /// nothing, so a flip changes the key and a right-axis series coming
    /// or going leaves a left-axis line's alone.
    map: Option<AxisMap>,
    /// Whether the line is kept within the range.
    within_range: bool,
    /// For B's line: the offset onto A's clock, by its bits.
    b: Option<u64>,
}

impl Lines<'_> {
    /// What this frame thins a side of `s` for.
    fn key(&self, s: &Selected, b_side: bool) -> ThinKey {
        ThinKey {
            range: (self.range.start().to_bits(), self.range.end().to_bits()),
            width: self.width.to_bits(),
            map: self.map.filter(|_| s.axis == YAxis::Right),
            within_range: self.within_range,
            b: b_side.then(|| self.b_offset.map_or(0, f64::to_bits)),
        }
    }

    /// Thin both sides of `s` afresh, as a frame that has nothing kept
    /// does; what the bench measures.
    #[cfg(test)]
    fn thin(&self, s: &Selected) -> Thinned {
        Thinned {
            b: self.thin_b(s),
            a: self.thin_a(s),
        }
    }

    /// A's line of `s` thinned, None for a series A lacks.
    fn thin_a(&self, s: &Selected) -> Option<Vec<PlotPoint>> {
        (!s.only_b()).then(|| {
            self.kept(decimate_with(
                &s.data.xs,
                &s.data.ys,
                Some(&s.summary),
                self.range,
                self.width,
                |y| self.to_plot(s, y),
            ))
        })
    }

    /// `points`, cut to the range where the lines keep within it.
    fn kept(&self, points: Vec<PlotPoint>) -> Vec<PlotPoint> {
        if self.within_range {
            clip(&points, self.range)
        } else {
            points
        }
    }

    /// B's line of `s` thinned and moved onto A's clock, None while B is
    /// closed or lacks the field. Where the bounds follow the data, B is
    /// kept within A's range, or the stretch in its place, its samples past
    /// the edges left out too, so no B far off, or with a gap in its
    /// samples, widens the view A fills.
    fn thin_b(&self, s: &Selected) -> Option<Vec<PlotPoint>> {
        let (data, offset) = s.data_b.as_ref().zip(self.b_offset)?;
        let to_plot = |y| self.to_plot(s, y);
        let points = decimate_moved(
            &data.xs,
            &data.ys,
            s.summary_b.as_ref(),
            self.range,
            self.width,
            to_plot,
            offset,
        );
        Some(self.kept(points))
    }

    /// A value of `s` where the plot draws it: as it is, or mapped into
    /// the left axis for a series on the right one.
    fn to_plot(&self, s: &Selected, y: f64) -> f64 {
        match (s.axis, self.map) {
            (YAxis::Right, Some(m)) => m.to_left(y),
            _ => y,
        }
    }

    /// Thin the sides of `s` that no frame thinned for this range, width
    /// and map yet, and keep them on `s`; a line in `hidden` is left as
    /// it is, since nothing of it is drawn. The count of lines thinned.
    fn refresh(&self, s: &mut Selected, hidden: &[ItemId]) -> usize {
        let mut misses = 0;
        let key = self.key(s, false);
        if !hidden.contains(&line_id(&s.key))
            && s.thinned.as_ref().is_none_or(|t| t.key != key)
            && let Some(points) = self.thin_a(s)
        {
            s.thinned = Some(Thinning { key, points });
            misses += 1;
        }
        let key = self.key(s, true);
        if !hidden.contains(&line_id_b(&s.key))
            && s.thinned_b.as_ref().is_none_or(|t| t.key != key)
            && let Some(points) = self.thin_b(s)
        {
            s.thinned_b = Some(Thinning { key, points });
            misses += 1;
        }
        misses
    }

    /// Every series' lines: thinned where no frame thinned them for this
    /// view yet, then lent to the plot, so a frame whose view holds walks
    /// no samples and copies nothing. The count of lines thinned afresh.
    fn draw_all<'p>(
        &self,
        plot_ui: &mut egui_plot::PlotUi<'p>,
        selected: &'p mut [Selected],
        hidden: &[ItemId],
    ) -> usize {
        let mut misses = 0;
        for s in selected.iter_mut() {
            misses += self.refresh(s, hidden);
        }
        let selected: &'p [Selected] = selected;
        for s in selected {
            self.draw(plot_ui, s, hidden);
        }
        misses
    }

    /// B's line first, under A's, lighter, then A's, none for a series A
    /// lacks, so its legend has no entry that hides nothing. The points
    /// are those [`Self::refresh`] kept, lent to the plot. A line in
    /// `hidden` is given [`HIDDEN_STAND_IN`] instead: the plot drops it by
    /// its id before it sizes the view or draws, so its points never
    /// matter, but a line with none it drops at once (`PlotUi::line`),
    /// and with it the legend entry that would show the line again.
    fn draw<'p>(&self, plot_ui: &mut egui_plot::PlotUi<'p>, s: &'p Selected, hidden: &[ItemId]) {
        // The lines come thinned to about two points a pixel, which the
        // plot would merge into a filled band that leaves a spike faint:
        // each is drawn as the stroke it is.
        let points = |entry: &'p Option<Thinning>, id: ItemId| -> &'p [PlotPoint] {
            if hidden.contains(&id) {
                HIDDEN_STAND_IN
            } else {
                entry.as_ref().map_or(&[], |t| t.points.as_slice())
            }
        };
        let color = line_color(s.color, plot_ui.ctx().global_style().visuals.dark_mode);
        if s.data_b.is_some() && self.b_offset.is_some() {
            let id = line_id_b(&s.key);
            plot_ui.line(
                Line::new(
                    format!("{} ({})", s.title, self.letter),
                    PlotPoints::Borrowed(points(&s.thinned_b, id)),
                )
                .color(color.gamma_multiply(B_OPACITY))
                .allow_band(false)
                .id(line_source_b(&s.key)),
            );
        }
        if !s.only_b() {
            let id = line_id(&s.key);
            plot_ui.line(
                Line::new(
                    s.title.clone(),
                    PlotPoints::Borrowed(points(&s.thinned, id)),
                )
                .color(color)
                .allow_band(false)
                .id(line_source(&s.key)),
            );
        }
    }
}

/// The range the lines are thinned over, on A's clock, and whether they
/// are kept within it. With the bounds following the data (`auto_x`),
/// every point counts, so a reset zooms back out to the whole flight:
/// `beyond_a`, the stretch shown while the playhead is outside A's time, or
/// A's, B's lines kept within it, or B's while no line of A's shows;
/// otherwise the view, `visible`.
fn lines_range(
    selected: &[Selected],
    hidden: &[ItemId],
    b_offset: Option<f64>,
    beyond_a: Option<&RangeInclusive<f64>>,
    auto_x: bool,
    visible: &RangeInclusive<f64>,
) -> (RangeInclusive<f64>, bool) {
    if let Some(stretch) = beyond_a.filter(|_| auto_x) {
        return (stretch.clone(), true);
    }
    let data_range = full_range(selected, hidden);
    let b_range = b_offset.and_then(|offset| full_range_b(selected, hidden, offset));
    match (auto_x, data_range, b_range) {
        (true, Some(range), _) => (range, true),
        (true, None, Some(range)) => (range, false),
        _ => (visible.clone(), false),
    }
}

/// Every shown series' sample nearest to board time `cursor`; the series
/// whose line ids are in `hidden` are left out. With B open, `pair` is A's
/// place on A's clock and B's. A series shows while either side does then,
/// each read by [`Moved::read`], and a side reads as a dash where its line
/// is hidden, it has no data, or its samples do not reach the cursor; the
/// difference too where A and B log the field in units that differ.
fn readout_at(
    selected: &[Selected],
    cursor: f64,
    hidden: &[ItemId],
    pair: Option<&[Moved; 2]>,
) -> Vec<Readout> {
    selected
        .iter()
        .filter_map(|s| {
            let shown = !hidden.contains(&line_id(&s.key));
            let Some([of_a, of_b]) = pair else {
                let a = nearest(&s.data, cursor).filter(|_| shown)?;
                return Some(Readout {
                    title: s.title.clone(),
                    color: s.color,
                    a: Some(a),
                    b: None,
                    difference: None,
                });
            };
            let b_shown = s.data_b.is_some() && !hidden.contains(&line_id_b(&s.key));
            if !shown && !b_shown {
                return None;
            }
            let a = of_a.read(&s.data, cursor).filter(|_| shown);
            let b = s
                .data_b
                .as_ref()
                .and_then(|data| of_b.read(data, cursor))
                .filter(|_| b_shown);
            let difference = a
                .zip(b)
                .filter(|_| !s.units_differ())
                .map(|((_, a), (_, b))| difference(a, b, s.is_angle()));
            Some(Readout {
                title: s.title.clone(),
                color: s.color,
                a,
                b,
                difference,
            })
        })
        .collect()
}

/// Where a log of a pair is on A's clock: the seconds its times are moved
/// by, and its range moved so, None without a timed record.
struct Moved {
    offset: f64,
    range: Option<RangeInclusive<f64>>,
}

impl Moved {
    /// The sample of the log's `series` nearest to `x`, a time on A's
    /// clock, as it is, not moved; None where [`nearest_in_reach`] has none.
    fn read(&self, series: &Series, x: f64) -> Option<(f64, f64)> {
        let index = nearest_in_reach(&series.xs, x, self.offset, self.range.as_ref())?;
        Some((series.xs[index], series.ys[index]))
    }
}

/// `a` less `b`, the short way round the circle for an angle in degrees:
/// a yaw of 359 against 1 is -2, not 358.
fn difference(a: f64, b: f64, angle: bool) -> f64 {
    if !angle {
        return a - b;
    }
    let d = (a - b).rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

/// How far the sample shown lies from the cursor, when the readout's
/// millisecond resolution can tell: a sparse series answers with a sample
/// some way off, and the reader should know.
fn offset_note(sample_time: f64, cursor: f64) -> String {
    let offset = sample_time - cursor;
    if offset.abs() < 0.0005 {
        String::new()
    } else {
        format!(" ({offset:+.3} s)")
    }
}

/// `IMU[1].GyrX (rad/s)`
fn title(log: &LoadedLog, key: &SeriesKey) -> String {
    match unit(log, key) {
        Some(unit) => format!("{} ({unit})", key.label()),
        None => key.label(),
    }
}

/// The unit `log` gives the field `key` names, when it gives one.
fn unit(log: &LoadedLog, key: &SeriesKey) -> Option<String> {
    log.field_of(key)
        .and_then(|f| f.unit.clone())
        .filter(|u| !u.is_empty())
}

/// The earliest to the latest sample over the series shown, those whose
/// line ids are in `hidden` left out, as the plot leaves them out of the
/// bounds it fits.
fn full_range(selected: &[Selected], hidden: &[ItemId]) -> Option<RangeInclusive<f64>> {
    span(selected, hidden, 0.0, |s| (line_id(&s.key), Some(&s.data)))
}

/// The earliest to the latest sample of B's lines shown, moved onto A's
/// clock by `offset`.
fn full_range_b(
    selected: &[Selected],
    hidden: &[ItemId],
    offset: f64,
) -> Option<RangeInclusive<f64>> {
    span(selected, hidden, offset, |s| {
        (line_id_b(&s.key), s.data_b.as_ref())
    })
}

/// The earliest to the latest sample over one side of the series, the
/// line id and the samples `side` gives of each, those whose id is in
/// `hidden` or that have no samples left out, moved by `offset`.
fn span(
    selected: &[Selected],
    hidden: &[ItemId],
    offset: f64,
    side: impl Fn(&Selected) -> (ItemId, Option<&Series>),
) -> Option<RangeInclusive<f64>> {
    selected
        .iter()
        .map(side)
        .filter(|(id, _)| !hidden.contains(id))
        .filter_map(|(_, data)| {
            let xs = &data?.xs;
            Some((*xs.first()? + offset, *xs.last()? + offset))
        })
        .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
        .map(|(a, b)| a..=b)
}

/// Draws the right-axis series into the left axis's range, and labels the
/// right axis back in its own values.
#[derive(Debug, Clone, Copy, PartialEq)]
struct AxisMap {
    left: (f64, f64),
    right: (f64, f64),
    /// Whether both axes carry series, so the right one is shown.
    two_sided: bool,
}

impl AxisMap {
    /// None when nothing is on the right axis, which then needs no mapping.
    /// B's values count as A's do, so each axis covers both; a line hidden
    /// through the legend counts too, on either side, so hiding one moves
    /// no other.
    fn new(selected: &[Selected]) -> Option<AxisMap> {
        let extent = |axis: YAxis| {
            let range = selected
                .iter()
                .filter(|s| s.axis == axis)
                .filter_map(Selected::extent_both)
                .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)));
            range.map(|(a, b)| if a < b { (a, b) } else { (a - 1.0, b + 1.0) })
        };
        let right = extent(YAxis::Right)?;
        match extent(YAxis::Left) {
            Some(left) => Some(AxisMap {
                left,
                right,
                two_sided: true,
            }),
            None => Some(AxisMap {
                left: right,
                right,
                two_sided: false,
            }),
        }
    }

    fn to_left(self, y: f64) -> f64 {
        self.left.0
            + (y - self.right.0) * (self.left.1 - self.left.0) / (self.right.1 - self.right.0)
    }

    fn to_right(self, y: f64) -> f64 {
        self.right.0
            + (y - self.left.0) * (self.right.1 - self.right.0) / (self.left.1 - self.left.0)
    }
}

/// [`decimate_with`] over every sample, with no summary: the plain walk
/// the tests hold the blocks to.
#[cfg(test)]
pub fn decimate(
    xs: &[f64],
    ys: &[f64],
    range: &RangeInclusive<f64>,
    width: f32,
    map: impl Fn(f64) -> f64,
) -> Vec<PlotPoint> {
    decimate_with(xs, ys, None, range, width, map)
}

/// The points of a series within `range`, with one sample before and one
/// after it so the line runs off both edges, thinned to about two per pixel
/// of `width`: each bucket keeps its lowest and highest sample, in time
/// order, so no spike is lost. `xs` must be non-decreasing. With a
/// `summary`, each bucket is read as the blocks it holds whole and the
/// few samples around them (see [`extremes`]), the same points to the
/// bit, at a cost that follows the width rather than the samples in view.
pub fn decimate_with(
    xs: &[f64],
    ys: &[f64],
    summary: Option<&Summary>,
    range: &RangeInclusive<f64>,
    width: f32,
    map: impl Fn(f64) -> f64,
) -> Vec<PlotPoint> {
    let point = |i: usize| PlotPoint::new(xs[i], map(ys[i]));
    let len = xs.len().min(ys.len());
    let first_inside = xs[..len].partition_point(|x| x < range.start());
    let first_after = xs[..len].partition_point(|x| x <= range.end());
    // every sample on one side of the range: nothing crosses the view
    if first_inside == len || first_after == 0 {
        return Vec::new();
    }
    let lo = first_inside.saturating_sub(1);
    let hi = (first_after + 1).min(len);
    let buckets = (width.max(1.0) as usize).max(1);
    if hi - lo <= 2 * buckets {
        return (lo..hi).map(point).collect();
    }
    let x0 = xs[lo];
    let span = xs[hi - 1] - x0;
    if span.is_nan() || span <= 0.0 {
        return vec![point(lo), point(hi - 1)];
    }

    let mut ends = bucket_ends(&xs[lo..hi], buckets);
    for end in &mut ends {
        *end += lo;
    }
    bucket_points(xs, ys, lo, &ends, summary, map)
}

/// Where each of `buckets` equal spans of time over `xs` ends, as an index
/// one past its last sample; the last ends at `xs.len()`, taking the rest.
/// A sample on an edge belongs to the bucket before it.
fn bucket_ends(xs: &[f64], buckets: usize) -> Vec<usize> {
    let x0 = xs[0];
    let span = xs[xs.len() - 1] - x0;
    let mut ends: Vec<usize> = (1..buckets)
        .map(|bucket| {
            let edge = x0 + span * bucket as f64 / buckets as f64;
            xs.partition_point(|x| *x <= edge)
        })
        .collect();
    ends.push(xs.len());
    ends
}

/// The points of the buckets `lo..ends[0]`, `ends[0]..ends[1]` and so on:
/// each bucket's lowest and highest sample, in time order, an empty bucket
/// giving none; the extremes read through `summary` where there is one.
fn bucket_points(
    xs: &[f64],
    ys: &[f64],
    lo: usize,
    ends: &[usize],
    summary: Option<&Summary>,
    map: impl Fn(f64) -> f64,
) -> Vec<PlotPoint> {
    let point = |i: usize| PlotPoint::new(xs[i], map(ys[i]));
    let mut out = Vec::with_capacity(2 * ends.len());
    let mut start = lo;
    for &end in ends {
        let found = extremes(ys, start, end, summary);
        start = end;
        let Some((min_i, max_i)) = found else {
            continue;
        };
        let (first, second) = if min_i <= max_i {
            (min_i, max_i)
        } else {
            (max_i, min_i)
        };
        out.push(point(first));
        if second != first {
            out.push(point(second));
        }
    }
    out
}

/// The index of the lowest and of the highest of `ys[start..end]`, the
/// first of each where values tie; None for an empty span. With a
/// `summary`, the span is read as the largest blocks that fit it, aligned
/// to their size, from the smallest up and down again as a segment tree
/// is read, and sample by sample only before the first block and after
/// the last, so a span of thousands of samples costs a few dozen reads.
/// A tie still goes to the first sample: the blocks are met in order,
/// each holds the first of its own ties, and the comparisons are strict.
fn extremes(
    ys: &[f64],
    start: usize,
    end: usize,
    summary: Option<&Summary>,
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    let mut consider = |i: usize| {
        if let Some((min_i, max_i)) = &mut best {
            if ys[i] < ys[*min_i] {
                *min_i = i;
            }
            if ys[i] > ys[*max_i] {
                *max_i = i;
            }
        } else {
            best = Some((i, i));
        }
    };
    let Some(summary) = summary.filter(|s| !s.levels.is_empty()) else {
        (start..end).for_each(consider);
        return best;
    };
    let mut i = start;
    while i < end && !i.is_multiple_of(Summary::BASE) {
        consider(i);
        i += 1;
    }
    while i + Summary::BASE <= end {
        let (level, block) = summary.largest_block_at(i, end);
        let [min_i, max_i] = summary.levels[level][i / block];
        consider(min_i as usize);
        consider(max_i as usize);
        i += block;
    }
    (i..end).for_each(consider);
    best
}

/// The lowest and highest sample of each block of a series, by index, in
/// levels of [`Summary::BASE`], twice that, and so on up: a thinning
/// whose buckets span many samples reads the blocks a bucket holds whole
/// instead of every sample, so its cost follows the plot's width. About
/// a quarter of the samples in indices.
#[derive(Debug, Default)]
pub struct Summary {
    /// Level `i` has blocks of `BASE << i` samples, the last one short;
    /// each block's lowest sample's index and highest sample's index,
    /// the first of each where values tie, in block order.
    levels: Vec<Vec<[u32; 2]>>,
}

impl Summary {
    /// Samples a block on the first level.
    const BASE: usize = 16;

    /// The blocks of `ys`, a linear pass.
    #[must_use]
    pub fn new(ys: &[f64]) -> Summary {
        let lower = |a: u32, b: u32| {
            if ys[b as usize] < ys[a as usize] {
                b
            } else {
                a
            }
        };
        let higher = |a: u32, b: u32| {
            if ys[b as usize] > ys[a as usize] {
                b
            } else {
                a
            }
        };
        let mut levels = Vec::new();
        let mut level: Vec<[u32; 2]> = ys
            .chunks(Self::BASE)
            .enumerate()
            .map(|(block, chunk)| {
                let first = (block * Self::BASE) as u32;
                (first + 1..first + chunk.len() as u32).fold([first, first], |[min_i, max_i], i| {
                    [lower(min_i, i), higher(max_i, i)]
                })
            })
            .collect();
        while level.len() > 1 {
            let next = level
                .chunks(2)
                .map(|pair| match pair {
                    [a, b] => [lower(a[0], b[0]), higher(a[1], b[1])],
                    _ => pair[0],
                })
                .collect();
            levels.push(level);
            level = next;
        }
        if !level.is_empty() {
            levels.push(level);
        }
        Summary { levels }
    }

    /// The level with the largest block that starts at sample `i`, a
    /// multiple of [`Self::BASE`], and ends by `end`, and that block's
    /// size. A block of `BASE << level` starts at `i` while `level` is at
    /// most the trailing zeros of `i / BASE`, and ends by `end` while
    /// `1 << level` is at most `(end - i) / BASE`, so the level is the
    /// smaller of the two bounds, and of the top one. The first level's
    /// where `end` is under a block past `i`, or the summary has no
    /// level, which [`extremes`] rules out before it asks.
    fn largest_block_at(&self, i: usize, end: usize) -> (usize, usize) {
        let aligned = (i / Self::BASE).trailing_zeros() as usize;
        let room = end
            .checked_sub(i)
            .and_then(|room| (room / Self::BASE).checked_ilog2())
            .map_or(0, |room| room as usize);
        let top = self.levels.len().saturating_sub(1);
        let level = aligned.min(room).min(top);
        (level, Self::BASE << level)
    }
}

/// B's points for `range` on A's clock: B's samples thinned over the
/// range moved back by `offset`, onto B's clock, and the points moved
/// forward by it, so B is thinned where it shows and drawn on A's clock.
pub fn decimate_moved(
    xs: &[f64],
    ys: &[f64],
    summary: Option<&Summary>,
    range: &RangeInclusive<f64>,
    width: f32,
    map: impl Fn(f64) -> f64,
    offset: f64,
) -> Vec<PlotPoint> {
    let back = range.start() - offset..=range.end() - offset;
    let mut points = decimate_with(xs, ys, summary, &back, width, map);
    for p in &mut points {
        p.x += offset;
    }
    points
}

/// `points`, in time order, cut to `range`: those within it, and where
/// the line crosses an edge, a point on the edge, so a line runs to the
/// edges, even one with no point inside, without a point beyond them.
fn clip(points: &[PlotPoint], range: &RangeInclusive<f64>) -> Vec<PlotPoint> {
    let (start, end) = (*range.start(), *range.end());
    // the line from p to q where it reaches x, which lies between them
    let at = |p: &PlotPoint, q: &PlotPoint, x: f64| {
        PlotPoint::new(x, p.y + (q.y - p.y) * (x - p.x) / (q.x - p.x))
    };
    let mut out = Vec::with_capacity(points.len());
    for (i, q) in points.iter().enumerate() {
        if let Some(p) = i.checked_sub(1).map(|before| &points[before]) {
            if p.x < start && q.x > start {
                out.push(at(p, q, start));
            }
            if p.x < end && q.x > end {
                out.push(at(p, q, end));
            }
        }
        if range.contains(&q.x) {
            out.push(*q);
        }
    }
    out
}

/// The sample of `series` nearest in time to `x`.
fn nearest(series: &Series, x: f64) -> Option<(f64, f64)> {
    nearest_index(&series.xs, x).map(|i| (series.xs[i], series.ys[i]))
}

/// A mode's band: a hue per mode number, spread so neighboring numbers
/// differ.
fn mode_color(number: u8) -> Color32 {
    mode_shade(number, 0.9)
}

/// A mode's name and tick, in its band's hue: dark on the light theme,
/// where the band's own color is too pale to read.
fn mode_text_color(number: u8, dark_mode: bool) -> Color32 {
    if dark_mode {
        mode_color(number)
    } else {
        mode_shade(number, 0.16)
    }
}

fn mode_shade(number: u8, value: f32) -> Color32 {
    let hue = (f32::from(number) * 0.618_034).fract();
    egui::ecolor::Hsva::new(hue, 0.55, value, 1.0).into()
}

/// The mode bands that reach into `visible`: each mode from its change to
/// the next, the last one to the end of the log.
fn visible_bands<'a>(
    log: &'a LoadedLog,
    visible: &RangeInclusive<f64>,
) -> Vec<(&'a ModeChange, f64)> {
    let end_of_log = log.timeline.last().copied().unwrap_or(f64::NAN);
    log.modes
        .iter()
        .enumerate()
        .map(|(index, mode)| {
            let end = log
                .modes
                .get(index + 1)
                .map_or(end_of_log.max(mode.time), |next| next.time);
            (mode, end)
        })
        .filter(|(mode, end)| {
            mode.time.is_finite()
                && end.is_finite()
                && *end >= *visible.start()
                && mode.time <= *visible.end()
        })
        .collect()
}

fn mode_bands(plot_ui: &mut egui_plot::PlotUi<'_>, log: &LoadedLog, visible: &RangeInclusive<f64>) {
    for (mode, end) in visible_bands(log, visible) {
        plot_ui.span(
            Span::new("", mode.time..=end).fill(mode_color(mode.number).gamma_multiply(0.14)),
        );
    }
}

/// The plot before anything is drawn in it: its legend, its time axis
/// read through the clock `settings` choose, the right axis when `map`
/// puts series on both. No label formatter: the readout under the plot
/// stands in for the hover tooltip, which `egui_plot` only shows when
/// one is set. While `playing`, `egui_plot`'s rulers and its dot on the
/// sample nearest the pointer are off, so the one line that moves is the
/// playhead.
fn new_plot(
    log: &LoadedLog,
    settings: &Settings,
    map: Option<AxisMap>,
    height: f32,
    playing: bool,
    reset: bool,
) -> Plot<'static> {
    let time_base = log.wall_clock(settings.time_axis);
    let x_formatter = move |mark: GridMark, _: &RangeInclusive<f64>| {
        timefmt::clock(time_base, mark.value, mark.step_size)
    };
    let mut plot = Plot::new(PLOT_ID)
        .id(Id::unique(PLOT_ID))
        .height(height)
        .min_size(MIN_SIZE)
        .legend(Legend::default().position(Corner::LeftTop))
        .x_axis_formatter(x_formatter)
        .allow_boxed_zoom(true)
        .show_x(!playing)
        .show_y(!playing);
    if reset {
        plot = plot.reset();
    }
    if let Some(map) = map.filter(|m| m.two_sided) {
        plot = plot.custom_y_axes(vec![
            AxisHints::new_y(),
            AxisHints::new_y().placement(HPlacement::Right).formatter(
                move |mark: GridMark, _: &RangeInclusive<f64>| {
                    egui_plot::format_number(map.to_right(mark.value), 3)
                },
            ),
        ]);
    }
    plot
}

/// What the plot's closure found in a frame.
struct Found {
    /// Where the pointer is on screen, while it is over the plot.
    at: Option<Pos2>,
    /// The time of a click on the plot, to seek to.
    click: Option<f64>,
    cursor: Option<f64>,
    /// The view paging last set, this frame's when it paged.
    paged: Option<RangeInclusive<f64>>,
    /// How many lines the frame thinned afresh.
    misses: usize,
}

/// Move a zoomed view to where this frame shows it, and give the time it
/// covers: panned onto a time to `seek` that is off screen, its width kept,
/// and paged after the playhead while `playing`, as [`page`] says. After a
/// seek the playhead was last at the time sought, now in view, and playing
/// may have taken it out again already, as over the gap to the next log. A
/// move takes effect after the plot's closure, so what is drawn there
/// follows the window given here rather than last frame's.
fn move_zoomed(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    seek: Option<f64>,
    playing: Option<f64>,
    last_played: Option<f64>,
    paged: &mut Option<RangeInclusive<f64>>,
) -> RangeInclusive<f64> {
    let bounds = plot_ui.plot_bounds();
    let mut visible = bounds.range_x();
    if let Some(time) = seek.filter(|time| !visible.contains(time)) {
        let half = bounds.width() / 2.0;
        visible = time - half..=time + half;
        plot_ui.set_plot_bounds_x(visible.clone());
    }
    if let Some(time) = playing
        && let Some(page) = page(&visible, paged.as_ref(), seek.or(last_played), time)
    {
        plot_ui.set_plot_bounds_x(page.clone());
        visible = page.clone();
        *paged = Some(page);
    }
    visible
}

/// Where paging moves a zoomed view of `view` for the playhead at `time`,
/// if it moves it: a view paging set, `paged`, turns when the playhead
/// passes 95% of its width or falls before it; a view the user has set
/// since is left alone until the playhead leaves it, in it at
/// `last_played` and out of it now, both against this view, so a view
/// moved off the playhead stays where the hand put it. Play starts with
/// no `last_played`, as if the playhead had been in view, so a view it
/// is outside of pages to it at once. The new view keeps the width and
/// starts 5% of it before the playhead, however far a frame moved it.
fn page(
    view: &RangeInclusive<f64>,
    paged: Option<&RangeInclusive<f64>>,
    last_played: Option<f64>,
    time: f64,
) -> Option<RangeInclusive<f64>> {
    let (start, end) = (*view.start(), *view.end());
    let width = end - start;
    if width.is_nan() || width <= 0.0 {
        return None;
    }
    // the bounds come back as they were set; a hand's pan or zoom moves
    // them by a pixel's worth at least
    let same = |p: &RangeInclusive<f64>| {
        let tolerance = width * 1e-6;
        (p.start() - start).abs() <= tolerance && (p.end() - end).abs() <= tolerance
    };
    let turn = if paged.is_some_and(same) {
        time < start || time > start + 0.95 * width
    } else {
        last_played.is_none_or(|t| view.contains(&t)) && !view.contains(&time)
    };
    turn.then(|| {
        let start = time - 0.05 * width;
        start..=start + width
    })
}

/// The cursor where the pointer has moved it apart from the playhead,
/// and the playhead over it.
fn time_marks(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    cursor: Option<f64>,
    playhead: Option<f64>,
    playhead_stroke: Stroke,
) {
    if let Some(x) = cursor.filter(|&x| Some(x) != playhead) {
        let dark = plot_ui.ctx().global_style().visuals.dark_mode;
        let stroke = Stroke::new(1.0, line_color(Color32::from_gray(160), dark));
        plot_ui.add(TimeMark::new(x, stroke, false));
    }
    if let Some(x) = playhead {
        plot_ui.add(TimeMark::new(x, playhead_stroke, true));
    }
}

/// A line across the plot at a time: the playhead, with a mark at its
/// top, or the cursor. Its bounds are empty, so a view that follows the
/// data is never widened to take it in, and it shows wherever the view
/// takes in its time, whether or not a series is plotted there; among
/// the plot's items, it lies under the legend.
#[derive(Debug)]
struct TimeMark {
    base: PlotItemBase,
    time: f64,
    stroke: Stroke,
    head: bool,
}

impl TimeMark {
    fn new(time: f64, stroke: Stroke, head: bool) -> Self {
        Self {
            // unnamed, so the legend leaves it out
            base: PlotItemBase::new(String::new()),
            time,
            stroke,
            head,
        }
    }
}

impl PlotItem for TimeMark {
    fn shapes(&self, _ui: &egui::Ui, transform: &PlotTransform, shapes: &mut Vec<Shape>) {
        let frame = transform.frame();
        let x = transform.position_from_point_x(self.time);
        shapes.push(Shape::line_segment(
            [pos2(x, frame.top()), pos2(x, frame.bottom())],
            self.stroke,
        ));
        if self.head {
            let top = frame.top();
            shapes.push(Shape::convex_polygon(
                vec![pos2(x - 5.0, top), pos2(x + 5.0, top), pos2(x, top + 7.0)],
                self.stroke.color,
                Stroke::NONE,
            ));
        }
    }

    fn initialize(&mut self, _x_range: RangeInclusive<f64>) {}

    fn color(&self) -> Color32 {
        self.stroke.color
    }

    fn allow_hover(&self) -> bool {
        false
    }

    fn geometry(&self) -> PlotGeometry<'_> {
        PlotGeometry::None
    }

    fn bounds(&self) -> PlotBounds {
        PlotBounds::NOTHING
    }

    fn base(&self) -> &PlotItemBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut PlotItemBase {
        &mut self.base
    }
}

/// The most of the height left for the plot and the lanes over it that a
/// lane for every log may take.
const LANES_MOST: f32 = 0.25;

/// A log whose mode names have a lane.
#[derive(Debug, Clone, Copy)]
struct Lane<'a> {
    log: &'a LoadedLog,
    /// Seconds added to its times to put them on the plot's clock, A's.
    offset: f64,
    letter: Letter,
}

/// The lanes of mode names above the plot, where neither the legend nor
/// the data covers them. They are painted, not plot items, so they do not
/// enter the bounds the plot fits its data in.
#[derive(Debug)]
struct ModeLanes<'a> {
    /// From the top, in the order of their letters.
    lanes: Vec<Lane<'a>>,
    /// Whether each starts with its log's letter in its color.
    lettered: bool,
    /// Where they go, all of the same height.
    strip: Rect,
}

impl<'a> ModeLanes<'a> {
    /// Take the lanes from the top of `ui`'s room. With one log `beside` A,
    /// `log`, or none, A has a lane, and the other one under it where it
    /// has mode changes. With more, every log that has some gets a lane
    /// with its letter, or, where so many would leave the plot too little,
    /// only A and the log `compared` with it.
    fn take(
        ui: &mut egui::Ui,
        log: &'a LoadedLog,
        beside: &'a [OpenLog],
        compared: Option<LogId>,
    ) -> Self {
        let height = egui::TextStyle::Small.resolve(ui.style()).size + 4.0;
        let a = Lane {
            log,
            offset: 0.0,
            letter: Letter::A,
        };
        let others = beside.iter().map(|open| Lane {
            log: &open.log,
            offset: open.offset,
            letter: open.letter,
        });
        let lettered = beside.len() > 1;
        // A's stays without mode changes, as with no other log open, but
        // not among lanes with letters
        let mut lanes: Vec<Lane<'a>> = std::iter::once(a)
            .chain(others)
            .filter(|lane| !lane.log.modes.is_empty() || (lane.letter == Letter::A && !lettered))
            .collect();
        if height * lanes.len() as f32 > ui.available_height() * LANES_MOST {
            lanes.retain(|lane| lane.letter == Letter::A || compared == Some(lane.log.id));
        }
        let size = egui::vec2(ui.available_width(), height * lanes.len() as f32);
        Self {
            lanes,
            lettered,
            strip: ui.allocate_space(size).1,
        }
    }

    /// Draw the names over the plot last drawn with `transform`, with a
    /// tick at each change of a log other than A, whose bands show its own.
    fn draw(&self, ui: &egui::Ui, transform: &PlotTransform) {
        let height = self.strip.height() / self.lanes.len() as f32;
        for (place, lane) in self.lanes.iter().enumerate() {
            let top = self.strip.top() + height * place as f32;
            let mut names = Rect::from_x_y_ranges(transform.frame().x_range(), top..=top + height);
            if self.lettered {
                let at;
                (at, names) = beside_chip(self.strip.left(), names);
                legend::small_chip(ui.painter(), at, lane.letter);
            }
            mode_labels(ui, *lane, transform, names);
        }
    }
}

/// Where the middle of a lane's letter goes, and what of the lane is left
/// for its names: the letter in the margin that the axis' labels leave
/// between `left` and the lane, `names`, which is as wide as the plot's
/// frame; or, where that is too narrow, at the start of the lane, and the
/// names after it.
fn beside_chip(left: f32, names: Rect) -> (Pos2, Rect) {
    const GAP: f32 = 3.0;
    let half = legend::SMALL_CHIP / 2.0;
    let y = names.center().y;
    let beside = names.left() - GAP - half;
    if beside - half >= left {
        return (pos2(beside, y), names);
    }
    let inside = names.left() + GAP + half;
    let after = names.with_min_x(inside + half);
    (pos2(inside, y), after)
}

/// The place of a mode's name in a lane.
#[derive(Debug)]
struct LabelSpot<'a> {
    mode: &'a ModeChange,
    /// The name's top left corner.
    at: Pos2,
    /// The width up to the next change, or any width for the last mode,
    /// which has nothing after it.
    room: f32,
}

/// `name` in one line, shortened with an ellipsis where it is wider than
/// `room`, or nothing where fewer than three of its letters would be left.
fn fitted_name(
    painter: &egui::Painter,
    name: &str,
    font: egui::FontId,
    color: Color32,
    room: f32,
) -> Option<Arc<egui::Galley>> {
    /// How far a whole name may reach past its band: the next name starts
    /// two points after the change.
    const PAST: f32 = 1.0;
    /// How much wider than its limit the layout lets a line be.
    const LAYOUT_SLACK: f32 = 0.5;
    const LEAST_LETTERS: usize = 3;
    let whole = painter.layout_no_wrap(name.to_owned(), font.clone(), color);
    if whole.size().x <= room + PAST {
        return Some(whole);
    }
    let mut job = LayoutJob::simple_singleline(name.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width((room - LAYOUT_SLACK).max(0.0));
    let galley = painter.layout_job(job);
    // the ellipsis is one of the glyphs
    let glyphs: usize = galley.rows.iter().map(|row| row.glyphs.len()).sum();
    (!galley.elided || glyphs > LEAST_LETTERS).then_some(galley)
}

/// Where each visible band's mode name goes in `names`, the lane of `lane`
/// above the plot's frame: over the band's start, or at the lane's left
/// edge for a band that starts off it.
fn label_spots<'a>(lane: Lane<'a>, transform: &PlotTransform, names: Rect) -> Vec<LabelSpot<'a>> {
    let Lane { log, offset, .. } = lane;
    let view = transform.bounds().range_x();
    let back = view.start() - offset..=view.end() - offset;
    visible_bands(log, &back)
        .into_iter()
        .map(|(mode, end)| {
            let x = transform
                .position_from_point_x(mode.time + offset)
                .max(names.left() + 2.0);
            let at = pos2(x + 2.0, names.top() + 2.0);
            let last = log.modes.last().is_some_and(|m| std::ptr::eq(m, mode));
            let room = if last {
                f32::INFINITY
            } else {
                transform.position_from_point_x(end + offset) - at.x
            };
            LabelSpot { mode, at, room }
        })
        .collect()
}

/// Each visible band's mode name in `names`, the lane of `lane`, clipped
/// to it, and shortened or left out where it would run into the next; with
/// a short line at each change in view for a log other than A, in place of
/// bands.
fn mode_labels(ui: &egui::Ui, lane: Lane<'_>, transform: &PlotTransform, names: Rect) {
    let painter = ui.painter().with_clip_rect(names);
    let font = egui::TextStyle::Small.resolve(ui.style());
    for LabelSpot { mode, at, room } in label_spots(lane, transform, names) {
        let color = mode_text_color(mode.number, ui.visuals().dark_mode);
        if lane.letter != Letter::A {
            let x = transform.position_from_point_x(mode.time + lane.offset);
            painter.line_segment(
                [pos2(x, names.top() + 2.0), pos2(x, names.bottom())],
                Stroke::new(1.5, color),
            );
        }
        if let Some(name) = fitted_name(&painter, &mode.name, font.clone(), color, room) {
            painter.galley(at, name, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer::finger;
    use egui_kittest::kittest::Queryable as _;

    const HINTS: Hints<'_> = Hints {
        empty: "",
        gestures: true,
    };

    fn series(n: usize) -> Series {
        let xs: Vec<f64> = (0..n).map(|i| i as f64 * 0.01).collect();
        // a slow wave with one spike, to see the spike survive thinning
        let ys: Vec<f64> = (0..n)
            .map(|i| {
                if i == 5000 {
                    50.0
                } else {
                    (i as f64 * 0.001).sin()
                }
            })
            .collect();
        Series { xs, ys }
    }

    #[test]
    fn decimation_keeps_extremes_within_a_pixel_budget() {
        let s = series(20_000);
        let all = decimate(&s.xs, &s.ys, &(0.0..=1000.0), 800.0, |y| y);
        assert!(all.len() <= 1600, "{}", all.len());
        assert!(all.len() > 800);
        assert!(all.iter().any(|p| p.y > 49.0), "the spike is kept");
        assert!(all.windows(2).all(|w| w[0].x <= w[1].x), "in time order");
        assert_eq!(all.first().map(|p| p.x), Some(0.0));

        // a narrow window is not thinned at all, and carries one sample past each edge
        let window = decimate(&s.xs, &s.ys, &(10.0..=11.0), 800.0, |y| y);
        assert_eq!(window.len(), 103);
        assert!(window[0].x < 10.0 && window[102].x > 11.0);

        // the mapping applies to every value
        let mapped = decimate(&s.xs, &s.ys, &(0.0..=0.05), 800.0, |y| y * 2.0 + 1.0);
        assert!((mapped[0].y - 1.0).abs() < 1e-12);

        // a gap between two samples still draws the segment across it
        let gap = decimate(&[0.0, 10.0], &[1.0, 2.0], &(3.0..=4.0), 800.0, |y| y);
        assert_eq!(gap.len(), 2);

        // nothing in range on either side, and degenerate inputs
        assert!(decimate(&s.xs, &s.ys, &(500.0..=600.0), 800.0, |y| y).is_empty());
        assert!(decimate(&s.xs, &s.ys, &(-5.0..=-1.0), 800.0, |y| y).is_empty());
        assert!(decimate(&[], &[], &(0.0..=1.0), 800.0, |y| y).is_empty());
        let flat = decimate(
            &vec![1.0; 5000],
            &vec![0.0; 5000],
            &(0.0..=2.0),
            10.0,
            |y| y,
        );
        assert_eq!(flat.len(), 2);
    }

    #[test]
    fn the_nearest_sample_is_found_on_either_side() {
        let s = Series {
            xs: vec![0.0, 1.0, 2.0],
            ys: vec![10.0, 11.0, 12.0],
        };
        assert_eq!(nearest(&s, -5.0), Some((0.0, 10.0)));
        assert_eq!(nearest(&s, 0.4), Some((0.0, 10.0)));
        assert_eq!(nearest(&s, 0.6), Some((1.0, 11.0)));
        assert_eq!(nearest(&s, 1.0), Some((1.0, 11.0)));
        assert_eq!(nearest(&s, 9.0), Some((2.0, 12.0)));
        assert_eq!(nearest(&Series::default(), 1.0), None);
    }

    #[test]
    fn the_right_axis_maps_into_the_left_range_and_back() {
        let key = |field: &str| SeriesKey {
            type_name: "T".into(),
            field: field.into(),
            instance: None,
        };
        let pick = |field: &str, axis, ys: Vec<f64>| {
            let data = Series {
                xs: (0..ys.len()).map(|i| i as f64).collect(),
                ys,
            };
            Selected::new(key(field), field.into(), axis, Color32::WHITE, data)
        };
        assert_eq!(extent([]), None);
        assert_eq!(extent([3.0, -1.0, 2.0]), Some((-1.0, 3.0)));
        assert!(AxisMap::new(&[pick("a", YAxis::Left, vec![0.0, 10.0])]).is_none());

        let both = [
            pick("a", YAxis::Left, vec![0.0, 10.0]),
            pick("b", YAxis::Right, vec![100.0, 300.0]),
        ];
        let map = AxisMap::new(&both).unwrap();
        assert!(map.two_sided);
        assert!((map.to_left(100.0)).abs() < 1e-12);
        assert!((map.to_left(300.0) - 10.0).abs() < 1e-12);
        assert!((map.to_left(200.0) - 5.0).abs() < 1e-12);
        assert!((map.to_right(5.0) - 200.0).abs() < 1e-12);

        // right alone draws in its own values; a flat series gets a range
        let alone = AxisMap::new(&[pick("b", YAxis::Right, vec![7.0, 7.0])]).unwrap();
        assert!(!alone.two_sided);
        assert!((alone.to_left(7.0) - 7.0).abs() < 1e-12);
        assert_eq!(alone.right, (6.0, 8.0));
    }

    #[test]
    fn lines_and_mode_names_show_on_both_themes() {
        for visuals in crate::style::both_visuals() {
            let dark = visuals.dark_mode;
            for back in [visuals.panel_fill, visuals.extreme_bg_color] {
                for color in PALETTE.into_iter().chain([Color32::from_gray(160)]) {
                    let ratio = crate::style::contrast(line_color(color, dark), back);
                    assert!(ratio >= 3.0, "dark {dark}: {color:?} on {back:?}, {ratio}");
                }
                for number in 0..=u8::MAX {
                    let ratio = crate::style::contrast(mode_text_color(number, dark), back);
                    assert!(ratio >= 4.5, "dark {dark}: mode {number}, {ratio}");
                }
            }
        }
    }

    #[test]
    fn a_closed_log_leaves_its_picks_without_their_samples() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let mut plot = PlotPanel::default();
        let roll = SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        };
        plot.toggle(roll.clone(), &log);
        plot.set_b(Some(b_at(b_log(), 0.0)));
        plot.seek(1.0);
        assert!(plot.selected[0].data_b.is_some());

        plot.unload();
        assert!(plot.is_selected(&roll), "the pick stays");
        let kept = &plot.selected[0];
        assert!(kept.data.xs.is_empty() && kept.data.ys.is_empty());
        assert_eq!(kept.extent, None);
        assert!(kept.data_b.is_none() && kept.thinned.is_none());
        assert_eq!(plot.playhead(), None);
        assert!(plot.readout.is_empty() && plot.resets_view());

        // the next log fills the pick again
        plot.reload(&log);
        assert_eq!(plot.selected[0].data.ys.len(), 4);
        assert_eq!(plot.selected[0].title, "ATT.Roll (deg)");
    }

    #[test]
    fn selection_toggles_reloads_and_reports_errors() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let mut plot = PlotPanel::default();
        let roll = SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        };
        plot.toggle(roll.clone(), &log);
        assert!(plot.is_selected(&roll));
        assert_eq!(plot.selected[0].title, "ATT.Roll (deg)");
        assert_eq!(plot.selected[0].data.ys.len(), 4);

        let gyr = SeriesKey {
            type_name: "IMU".into(),
            field: "GyrX".into(),
            instance: Some(1),
        };
        plot.toggle(gyr.clone(), &log);
        assert_ne!(plot.selected[0].color, plot.selected[1].color);
        assert_eq!(plot.selected[1].title, "IMU[1].GyrX (rad/s)");

        let text = SeriesKey {
            type_name: "MSG".into(),
            field: "Message".into(),
            instance: None,
        };
        plot.toggle(text.clone(), &log);
        assert!(!plot.is_selected(&text));
        assert!(plot.error.as_deref().unwrap().contains("text"));

        // a log without IMU keeps Roll and drops the gyro, and the view resets
        assert!(!plot.resets_view());
        let other = LoadedLog::build(dflog::Log::from_bytes(&other_log()), "other.bin".into());
        plot.reload(&other);
        assert!(plot.is_selected(&roll));
        assert!(!plot.is_selected(&gyr));
        assert_eq!(plot.selected[0].data.ys, [1.0]);
        assert_eq!(
            plot.selected[0].extent,
            Some((1.0, 1.0)),
            "extent follows the data"
        );
        assert_eq!(plot.selected[0].title, "ATT.Roll", "no units in this log");
        assert!(plot.resets_view());

        plot.toggle(roll.clone(), &log);
        assert!(plot.selected.is_empty());
        plot.remove(3);

        // a cleared plot starts the palette again
        plot.toggle(gyr.clone(), &log);
        assert_ne!(plot.selected[0].color, PALETTE[0]);
        plot.clear();
        plot.toggle(gyr, &log);
        assert_eq!(plot.selected[0].color, PALETTE[0]);
    }

    /// A log with one ATT record and no units metadata.
    fn other_log() -> Vec<u8> {
        use dflog::access::Value;
        let mut w = dflog::write::LogWriter::new();
        w.define(6, "ATT", "Qc", &["TimeUS", "Roll"]).unwrap();
        w.record("ATT", &[Value::U64(1_000_000), Value::F64(1.0)])
            .unwrap();
        w.into_bytes()
    }

    /// Only the bands that reach into the view are drawn and labeled, so a
    /// mode that ended before the view does not pin its name to the edge.
    #[test]
    fn only_bands_in_view_are_drawn() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let names = |range: RangeInclusive<f64>| -> Vec<(&str, f64)> {
            visible_bands(&log, &range)
                .into_iter()
                .map(|(m, end)| (m.name.as_str(), end))
                .collect()
        };
        // Stabilize from 1.5 s to the Loiter change at 2.25 s, which runs to
        // the end of the log, also at 2.25 s
        assert_eq!(names(0.0..=10.0), [("Stabilize", 2.25), ("Loiter", 2.25)]);
        assert_eq!(names(1.0..=2.0), [("Stabilize", 2.25)]);
        assert_eq!(names(2.3..=3.0), []);
        assert_eq!(names(2.2..=3.0), [("Stabilize", 2.25), ("Loiter", 2.25)]);
        assert_eq!(names(0.0..=1.4), []);
    }

    #[test]
    fn the_readout_keeps_its_last_cursor_and_notes_sparse_samples() {
        let key = |field: &str| SeriesKey {
            type_name: "T".into(),
            field: field.into(),
            instance: None,
        };
        let dense = Selected::new(
            key("a"),
            "a".into(),
            YAxis::Left,
            Color32::WHITE,
            Series {
                xs: vec![0.0, 0.1, 0.2, 0.3],
                ys: vec![1.0, 2.0, 3.0, 4.0],
            },
        );
        let sparse = Selected::new(
            key("b"),
            "b".into(),
            YAxis::Left,
            Color32::WHITE,
            Series {
                xs: vec![0.0, 1.0],
                ys: vec![10.0, 20.0],
            },
        );
        let both = [dense, sparse];
        let readout = readout_at(&both, 0.21, &[], None);
        assert_eq!(readout.len(), 2);
        assert_eq!(readout[0].a, Some((0.2, 3.0)));
        assert_eq!(readout[1].a, Some((0.0, 10.0)));
        assert_eq!(readout[0].b, None);
        assert_eq!(readout_text(&readout[0], 0.21, None), "a = 3 (-0.010 s)");
        assert_eq!(offset_note(0.2, 0.21), " (-0.010 s)");
        assert_eq!(offset_note(0.0, 0.21), " (-0.210 s)");
        assert_eq!(offset_note(0.2, 0.2002), "");
        assert_eq!(offset_note(1.5, 1.0), " (+0.500 s)");

        // a series hidden through the legend leaves the readout
        let shown = readout_at(&both, 0.21, &[line_id(&key("b"))], None);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].title, "a");
        // and from the range the cursor line is kept within
        assert_eq!(full_range(&both, &[]), Some(0.0..=1.0));
        assert_eq!(full_range(&both, &[line_id(&key("b"))]), Some(0.0..=0.3));
        assert_eq!(
            full_range(&both, &[line_id(&key("a")), line_id(&key("b"))]),
            None
        );

        // removing a series refreshes the readout at the same cursor
        let mut plot = PlotPanel {
            cursor: Some(0.21),
            ..PlotPanel::default()
        };
        plot.refresh_readout();
        assert!(plot.readout.is_empty());
        plot.selected.push(Selected::new(
            key("c"),
            "c".into(),
            YAxis::Left,
            Color32::WHITE,
            Series {
                xs: vec![0.0],
                ys: vec![7.0],
            },
        ));
        plot.refresh_readout();
        assert_eq!(plot.readout.len(), 1);
        plot.remove(0);
        assert!(plot.readout.is_empty());
        assert_eq!(plot.cursor, Some(0.21), "the cursor stays");

        // a seek moves the playhead and the cursor, and reads out there
        plot.selected.extend(both);
        plot.set_timeline(Timeline::new(Some(0.0..=10.0), []));
        plot.seek(1.0);
        assert_eq!((plot.playhead, plot.cursor), (Some(1.0), Some(1.0)));
        assert_eq!(plot.pending_seek, Some(1.0));
        assert!(plot.follow);
        assert_eq!(plot.readout.len(), 2);
        assert_eq!(plot.readout[1].a, Some((1.0, 20.0)));

        // playing moves them too, and leaves the view and the events list
        // to paging and following
        plot.pending_seek = None;
        plot.follow = false;
        plot.play_to(0.21);
        assert_eq!((plot.playhead, plot.cursor), (Some(0.21), Some(0.21)));
        assert_eq!(plot.pending_seek, None);
        assert!(!plot.follow);
        assert_eq!(plot.readout[0].a, Some((0.2, 3.0)));

        // cleared, the plot keeps the playhead and puts the cursor on it
        plot.cursor = Some(0.5);
        plot.clear();
        assert_eq!((plot.playhead, plot.cursor), (Some(0.21), Some(0.21)));

        // a seek the events list has yet to follow still waits for it
        plot.seek(0.3);
        plot.clear();
        assert!(plot.follow);

        // a time that is not finite, as a record before the first timed
        // one has, moves nothing
        plot.seek(f64::NAN);
        assert_eq!((plot.playhead, plot.cursor), (Some(0.3), Some(0.3)));
    }

    #[test]
    fn paging_turns_a_view_it_set_at_95_percent_and_waits_for_the_users() {
        let view = 10.0..=20.0;
        let ours = Some(&view);
        // in the page, short of 95%: nothing
        assert_eq!(page(&view, ours, Some(19.3), 19.4), None);
        // past it: the next page starts 5% before the playhead
        assert_eq!(page(&view, ours, Some(19.4), 19.6), Some(19.1..=29.1));
        // a 60x step far past the end lands at 5% all the same
        assert_eq!(page(&view, ours, Some(19.4), 40.0), Some(39.5..=49.5));
        // and a seek back before the page
        assert_eq!(page(&view, ours, Some(19.4), 3.0), Some(2.5..=12.5));

        // a view panned by hand since is left alone while the playhead is
        // in it, past 95% included
        let panned = 12.0..=22.0;
        assert_eq!(page(&panned, ours, Some(21.7), 21.8), None);
        // until it leaves, at either side
        assert_eq!(page(&panned, ours, Some(21.8), 22.5), Some(22.0..=32.0));
        assert_eq!(page(&panned, ours, Some(12.5), 11.0), Some(10.5..=20.5));
        // a view moved off the playhead stays where the hand put it: the
        // playhead was not in it last frame either
        assert_eq!(page(&panned, ours, Some(29.9), 30.0), None);
        assert_eq!(page(&panned, None, Some(29.9), 30.0), None);
        // Play starting outside the view pages to the playhead at once
        assert_eq!(page(&panned, None, None, 30.0), Some(29.5..=39.5));
        assert_eq!(page(&panned, None, None, 15.0), None);

        // no width, no paging
        assert_eq!(page(&(5.0..=5.0), None, None, 9.0), None);
    }

    /// The plot of the test log's `ATT.Roll`, 2.0 s to 2.3 s, in a harness
    /// whose state says whether playback runs.
    fn roll_plot<'a>(
        log: &'a LoadedLog,
        settings: &'a Settings,
    ) -> egui_kittest::Harness<'a, (PlotPanel, bool)> {
        roll_plot_beside(log, &[], settings, 500.0)
    }

    /// The same with the logs `beside` it, in a window `height` high.
    fn roll_plot_beside<'a>(
        log: &'a LoadedLog,
        beside: &'a [OpenLog],
        settings: &'a Settings,
        height: f32,
    ) -> egui_kittest::Harness<'a, (PlotPanel, bool)> {
        let mut plot = PlotPanel::default();
        plot.toggle(
            SeriesKey {
                type_name: "ATT".into(),
                field: "Roll".into(),
                instance: None,
            },
            log,
        );
        plot.set_timeline(covered(log, None));
        // a twentieth of a second a frame, so two clicks a frame or two
        // apart make a double-click
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(800.0, height))
            .with_step_dt(0.05)
            .build_ui_state(
                move |ui, (plot, playing): &mut (PlotPanel, bool)| {
                    plot.show(ui, log, beside, settings, *playing, HINTS);
                },
                (plot, false),
            );
        harness.run();
        harness
    }

    /// The plot's frame on screen and its transform, as last drawn.
    fn transform(harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>) -> PlotTransform {
        PlotMemory::load(&harness.ctx, Id::unique(PLOT_ID))
            .expect("the plot has drawn")
            .transform()
    }

    /// The board time at `fraction` of the plot's width, and where that is
    /// on screen, halfway down.
    fn at(
        harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>,
        fraction: f32,
    ) -> (f64, egui::Pos2) {
        let transform = transform(harness);
        let frame = transform.frame();
        let pos = pos2(frame.left() + frame.width() * fraction, frame.center().y);
        (transform.value_from_position(pos).x, pos)
    }

    /// Press and let go at `pos`, with no move between.
    fn click_at(harness: &mut egui_kittest::Harness<'_, (PlotPanel, bool)>, pos: egui::Pos2) {
        harness.hover_at(pos);
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        harness.run();
    }

    #[test]
    fn the_pointer_moves_the_cursor_while_paused_and_a_click_seeks() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let state = |h: &egui_kittest::Harness<'_, (PlotPanel, bool)>| {
            (h.state().0.playhead, h.state().0.cursor)
        };

        // paused, the pointer moves the cursor and not the playhead; with
        // no playhead yet, the cursor stays when the pointer leaves
        let (t30, p30) = at(&harness, 0.3);
        harness.hover_at(p30);
        harness.run();
        assert_eq!(state(&harness), (None, Some(t30)));
        assert_eq!(harness.state().0.readout.len(), 1);
        harness.event(egui::Event::PointerGone);
        harness.run();
        assert_eq!(state(&harness), (None, Some(t30)));

        // a click seeks
        let (t60, p60) = at(&harness, 0.6);
        click_at(&mut harness, p60);
        assert_eq!(state(&harness), (Some(t60), Some(t60)));
        assert!(harness.state().0.follow, "the events list follows");

        // the pointer moves the cursor apart, and leaving brings it back
        let (t40, p40) = at(&harness, 0.4);
        harness.hover_at(p40);
        harness.run();
        assert_eq!(state(&harness), (Some(t60), Some(t40)));
        harness.event(egui::Event::PointerGone);
        harness.run();
        assert_eq!(state(&harness), (Some(t60), Some(t60)));

        // a pointer resting on the plot leaves a seek where it put the
        // cursor, as a step by a key does
        harness.hover_at(p40);
        harness.run();
        harness.state_mut().0.seek(t30);
        harness.run();
        assert_eq!(state(&harness), (Some(t30), Some(t30)));
        // and so does a seek that pans a zoomed view under it, which puts
        // another time under the resting pointer
        PlotPanel::zoom_to(&harness.ctx, 2.0..=2.1);
        harness.run();
        harness.state_mut().0.seek(2.25);
        harness.step();
        harness.step();
        let view = transform(&harness).bounds().range_x();
        assert!(view.contains(&2.25) && !view.contains(&2.05), "{view:?}");
        assert_eq!(state(&harness), (Some(2.25), Some(2.25)));
        harness.state_mut().0.seek(t30);
        harness.event(egui::Event::PointerGone);
        harness.run();
        harness.state_mut().0.reset_view = true;
        harness.run();

        // playing, the pointer moves neither
        harness.state_mut().1 = true;
        let (_, p50) = at(&harness, 0.5);
        harness.hover_at(p50);
        harness.step();
        assert_eq!(state(&harness), (Some(t30), Some(t30)));
        // and a click seeks
        let (t70, p70) = at(&harness, 0.7);
        click_at(&mut harness, p70);
        assert_eq!(state(&harness), (Some(t70), Some(t70)));
    }

    #[test]
    fn a_finger_moves_the_cursor_while_down_and_a_tap_seeks() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let state = |h: &egui_kittest::Harness<'_, (PlotPanel, bool)>| {
            (h.state().0.playhead, h.state().0.cursor)
        };
        let (t60, p60) = at(&harness, 0.6);
        finger::tap(&mut harness, p60);
        assert_eq!(state(&harness), (Some(t60), Some(t60)));
        assert!(harness.state().0.follow, "the events list follows");
        // the frame after has no finger to move the cursor back
        harness.run_steps(12);
        assert_eq!(state(&harness), (Some(t60), Some(t60)));

        // held down, it reads the values there; that long is no tap, and
        // lifted it leaves the playhead where it was
        let (t30, p30) = at(&harness, 0.3);
        finger::down(&mut harness, p30);
        assert_eq!(state(&harness), (Some(t60), Some(t30)));
        harness.run_steps(30);
        finger::up(&mut harness, p30);
        harness.step();
        assert_eq!(state(&harness), (Some(t60), Some(t60)));

        // a swipe moves the view, and is no tap
        finger::swipe(&mut harness, p30, p60);
        assert_eq!(state(&harness), (Some(t60), Some(t60)));
        harness.state_mut().0.reset_view = true;
        harness.run_steps(12);

        // the first of a double tap seeks, and the second shows it all
        PlotPanel::zoom_to(&harness.ctx, 2.0..=2.2);
        harness.run_steps(12);
        let whole = |h: &_| transform(h).bounds().range_x().contains(&2.25);
        assert!(!whole(&harness));
        let (t40, p40) = at(&harness, 0.4);
        finger::tap(&mut harness, p40);
        assert!(!whole(&harness));
        // a little beside the first, as a finger's is
        finger::tap(&mut harness, p40 + egui::vec2(3.0, 0.0));
        harness.run_steps(12);
        assert_eq!(state(&harness), (Some(t40), Some(t40)));
        assert!(whole(&harness));

        // playing, a tap seeks too
        harness.state_mut().1 = true;
        let (t70, p70) = at(&harness, 0.7);
        finger::tap(&mut harness, p70);
        assert_eq!(state(&harness), (Some(t70), Some(t70)));
    }

    #[test]
    fn a_pinch_zooms_and_leaves_the_playhead() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        for lift in finger::Lift::ALL {
            let mut harness = roll_plot(&log, &settings);
            harness.state_mut().0.seek(2.05);
            harness.run();
            let width = |h: &_| transform(h).bounds().width();
            let before = width(&harness);
            let (_, p60) = at(&harness, 0.6);
            finger::pinch(&mut harness, p60, egui::Vec2::splat(80.0), lift);
            assert!(width(&harness) < before * 0.8, "{lift:?}");
            assert_eq!(harness.state().0.playhead, Some(2.05), "{lift:?}");
            // and the next tap is one again
            let (t30, p30) = at(&harness, 0.3);
            finger::tap(&mut harness, p30);
            assert_eq!(harness.state().0.playhead, Some(t30), "{lift:?}");
        }
    }

    #[test]
    fn a_drag_and_a_click_on_the_legend_do_not_seek() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let (t50, p50) = at(&harness, 0.5);
        click_at(&mut harness, p50);
        assert_eq!(harness.state().0.playhead, Some(t50));

        // a drag pans the view and seeks nowhere
        let (_, from) = at(&harness, 0.3);
        harness.hover_at(from);
        harness.run();
        harness.drag_at(from);
        harness.run();
        for step in 1..=5u8 {
            harness.hover_at(from + egui::vec2(20.0 * f32::from(step), 0.0));
            harness.run();
        }
        harness.drop_at(from + egui::vec2(100.0, 0.0));
        harness.run();
        assert_eq!(harness.state().0.playhead, Some(t50));
        assert!(
            harness.state().0.zoomed_range(&harness.ctx).is_some(),
            "the drag panned"
        );

        // a click past the log's time, in the margin a view panned beyond
        // it shows, seeks to its end
        PlotPanel::zoom_to(&harness.ctx, 2.2..=2.6);
        harness.run();
        let (_, beyond) = at(&harness, 0.9);
        click_at(&mut harness, beyond);
        assert_eq!(harness.state().0.playhead, Some(2.33));
        harness.state_mut().0.seek(t50);
        harness.state_mut().0.reset_view = true;
        harness.run();

        // a click on the legend hides the series and seeks nowhere; the
        // series' chip above the plot carries its name too
        let frame = *transform(&harness).frame();
        let entry = harness
            .get_all_by_label("ATT.Roll (deg)")
            .map(|node| node.rect().center())
            .find(|center| frame.contains(*center))
            .expect("the legend names the series");
        click_at(&mut harness, entry);
        assert_eq!(harness.state().0.showing().count(), 0);
        assert_eq!(harness.state().0.playhead, Some(t50));
    }

    #[test]
    fn a_zoomed_view_pages_with_the_playhead_while_playing() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        // room past the log's end for a playhead off screen
        let timeline = Timeline::new(Some(1.0..=9.0), []);
        harness.state_mut().0.set_timeline(timeline);
        let range_x =
            |h: &egui_kittest::Harness<'_, (PlotPanel, bool)>| transform(h).bounds().range_x();
        PlotPanel::zoom_to(&harness.ctx, 2.0..=2.1);
        harness.state_mut().0.play_to(2.05);
        harness.state_mut().1 = true;
        harness.step();
        assert_eq!(range_x(&harness), 2.0..=2.1, "the playhead is in view");

        // a view zoomed by hand stays while the playhead is in it
        harness.state_mut().0.play_to(2.098);
        harness.step();
        assert_eq!(range_x(&harness), 2.0..=2.1);
        // and turns when it leaves, to start 5% of the width before it
        harness.state_mut().0.play_to(2.102);
        harness.step();
        let view = range_x(&harness);
        assert!((view.start() - 2.097).abs() < 1e-9, "{view:?}");
        assert!((view.end() - view.start() - 0.1).abs() < 1e-9, "{view:?}");
        // a view paging set turns at 95% of its width
        harness.state_mut().0.play_to(2.19);
        harness.step();
        assert_eq!(range_x(&harness), view);
        harness.state_mut().0.play_to(2.195);
        harness.step();
        let view = range_x(&harness);
        assert!((view.start() - 2.19).abs() < 1e-9, "{view:?}");

        // paused, nothing pages
        harness.state_mut().1 = false;
        harness.state_mut().0.play_to(2.35);
        harness.step();
        assert_eq!(range_x(&harness), view);

        // playing again with the playhead off screen pages to it at once
        harness.state_mut().1 = true;
        harness.step();
        let view = range_x(&harness);
        assert!((view.start() - 2.345).abs() < 1e-9, "{view:?}");

        // a view the hand moves off the playhead stays there, however far
        // the playhead goes on
        PlotPanel::zoom_to(&harness.ctx, 2.0..=2.1);
        harness.step();
        harness.state_mut().0.play_to(2.36);
        harness.step();
        assert_eq!(range_x(&harness), 2.0..=2.1);
    }

    #[test]
    fn a_double_click_shows_the_whole_log_though_a_page_would_turn() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        PlotPanel::zoom_to(&harness.ctx, 2.0..=2.1);
        harness.state_mut().0.play_to(2.05);
        harness.state_mut().1 = true;
        harness.step();

        // two clicks, one event a frame; before the second one lets go,
        // the playhead leaves the view, which would turn the page in the
        // frame the reset is made
        let (_, pos) = at(&harness, 0.5);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        harness.hover_at(pos);
        harness.step();
        for event in [button(true), button(false), button(true)] {
            harness.event(event);
            harness.step();
        }
        harness.state_mut().0.play_to(2.15);
        harness.event(button(false));
        harness.step();
        harness.step();
        assert!(
            harness.state().0.zoomed_range(&harness.ctx).is_none(),
            "{:?}",
            transform(&harness).bounds().range_x()
        );
    }

    /// The playhead and the cursor are lines across the plot that a view
    /// following the data never widens to take in.
    #[test]
    fn the_time_marks_never_widen_a_view_that_follows_the_data() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let before = transform(&harness).bounds().range_x();
        assert!(*before.start() < 2.0 && *before.end() > 2.3, "{before:?}");
        harness.state_mut().0.seek(100.0);
        harness.state_mut().0.cursor = Some(-50.0);
        harness.run();
        assert_eq!(transform(&harness).bounds().range_x(), before);
        assert!(harness.state().0.zoomed_range(&harness.ctx).is_none());
    }

    /// A series hidden through the legend is shown again when a new log
    /// resets the plot, from the reset frame on.
    #[test]
    fn a_reset_frame_reads_nothing_as_hidden() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let settings = Settings::default();
        let roll = SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        };
        let mut plot = PlotPanel::default();
        plot.toggle(roll.clone(), &log);
        let mut harness = egui_kittest::Harness::new_ui_state(
            |ui, plot: &mut PlotPanel| plot.show(ui, &log, &[], &settings, false, HINTS),
            plot,
        );
        harness.run();
        assert_eq!(harness.state().showing().count(), 1);
        assert!(
            harness.state().zoomed_range(&harness.ctx).is_none(),
            "the view follows the data"
        );

        // zoomed, the view is a range to export
        let id = Id::unique(PLOT_ID);
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.auto_bounds.x = false;
        memory.store(&harness.ctx, id);
        let range = harness.state().zoomed_range(&harness.ctx).unwrap();
        assert!(range.contains(&2.0) && range.contains(&2.3), "{range:?}");

        // hide the series as a click on its legend entry would
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id(&roll));
        memory.store(&harness.ctx, id);
        harness.step();
        assert_eq!(harness.state().hidden, [line_id(&roll)]);
        assert_eq!(harness.state().showing().count(), 0);

        // a reset shows everything and stops trusting the stored view
        harness.state_mut().reload(&log);
        assert!(harness.state().zoomed_range(&harness.ctx).is_none());
        harness.step();
        assert!(harness.state().hidden.is_empty(), "shown from the reset on");
        assert!(!harness.state().resets_view());
        harness.step();
        assert!(harness.state().hidden.is_empty(), "and after it");
        assert!(harness.state().zoomed_range(&harness.ctx).is_none());
    }

    /// The mode names sit in a lane of their own above the plot, clear of
    /// the legend in its top left corner, and the lane goes with the
    /// bands.
    #[test]
    fn the_mode_names_sit_above_the_plot() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let with = Settings::default();
        let without = Settings {
            show_modes: false,
            ..Settings::default()
        };
        let frame = |settings: &Settings| *transform(&roll_plot(&log, settings)).frame();
        let (frame, bare) = (frame(&with), frame(&without));
        let lane = frame.top() - bare.top();
        assert!(lane > 10.0, "the lane takes {lane}");

        let view = transform(&roll_plot(&log, &with));
        let strip = Rect::from_x_y_ranges(frame.x_range(), frame.top() - lane..=frame.top());
        let lane_of = |log, offset, letter| Lane {
            log,
            offset,
            letter,
        };
        let spots = label_spots(lane_of(&log, 0.0, Letter::A), &view, strip);
        let names: Vec<&str> = spots.iter().map(|s| s.mode.name.as_str()).collect();
        // Stabilize began before the view, so it is named at its left edge
        assert_eq!(names, ["Stabilize", "Loiter"]);
        assert!(spots.iter().all(|s| s.at.y < frame.top()));
        assert!((spots[0].at.x - (frame.left() + 4.0)).abs() < 1e-3);
        let loiter = view.position_from_point_x(2.25) + 2.0;
        assert!((spots[1].at.x - loiter).abs() < 1e-3);

        // B's names at their moved places, in a second lane, only with B
        // open and the bands on: the same log 0.05 s later
        let b_log = Arc::new(LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "b.bin".into(),
        ));
        let spots = label_spots(lane_of(&b_log, 0.05, Letter::B), &view, strip);
        let moved = view.position_from_point_x(2.3) + 2.0;
        assert!((spots[1].at.x - moved).abs() < 1e-3);
        let b = [OpenLog::at(1, Arc::clone(&b_log), 0.05)];
        let two_lanes = |settings: &Settings| {
            let harness = roll_plot_beside(&log, &b, settings, 500.0);
            assert_eq!(chips(&harness), [], "a pair has no letters");
            *transform(&harness).frame()
        };
        // a line of small text more, without the spacing the first brings
        let added = two_lanes(&with).top() - frame.top();
        assert!(added > 10.0 && added < lane, "{added} against {lane}");
        assert!((two_lanes(&without).top() - bare.top()).abs() < 1.0);
        // and none for a B that logs no mode changes
        let b = [OpenLog::at(1, no_modes(), 0.0)];
        let harness = roll_plot_beside(&log, &b, &with, 500.0);
        assert!((transform(&harness).frame().top() - frame.top()).abs() < 1.0);
    }

    #[test]
    fn a_mode_without_room_for_its_name_goes_unnamed() {
        let mut log = test_log();
        let end = *log.timeline.last().unwrap();
        let mode = |time, number, name: &str| ModeChange {
            time,
            number,
            name: name.into(),
        };
        log.modes = vec![
            mode(1.5, 0, "Stabilize"),
            mode(2.1, 5, "Loiter"),
            mode(2.105, 3, "Auto"),
            mode(end - 0.001, 6, "RTL"),
        ];
        // the names drawn over the plot, from the left
        let named = |harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>| -> Vec<String> {
            let frame = *transform(harness).frame();
            let mut names: Vec<(f32, String)> = Vec::new();
            for clipped in &harness.output().shapes {
                if let Shape::Text(text) = &clipped.shape
                    && log.modes.iter().any(|m| m.name == text.galley.text())
                    && text.pos.y < frame.top()
                {
                    names.push((text.pos.x, text.galley.text().to_owned()));
                }
            }
            names.sort_by(|a, b| a.0.total_cmp(&b.0));
            names.into_iter().map(|(_, name)| name).collect()
        };
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        // Loiter is a few points wide; RTL is too, but nothing follows it
        assert_eq!(named(&harness), ["Stabilize", "Auto", "RTL"]);

        // closer in, Loiter has room, and what is left of Stabilize has none
        PlotPanel::zoom_to(&harness.ctx, 2.0995..=2.12);
        harness.run();
        assert_eq!(named(&harness), ["Loiter", "Auto"]);
    }

    #[test]
    fn a_name_that_nearly_fits_stays_whole_or_is_shortened() {
        let settings = Settings::default();
        let whole = "Stabilize";
        // the first name as laid out, with the next change `room` points
        // after its start
        let first = |room: f32| -> Option<Arc<egui::Galley>> {
            let mut log = test_log();
            let view = transform(&roll_plot(&log, &settings));
            let left = view.frame().left() + 20.0;
            let time = |x: f32| view.value_from_position(pos2(x, 0.0)).x;
            log.modes = [(left, whole), (left + 2.0 + room, "Loiter")]
                .map(|(x, name)| ModeChange {
                    time: time(x),
                    number: 0,
                    name: name.into(),
                })
                .into();
            let harness = roll_plot(&log, &settings);
            let shapes = &harness.output().shapes;
            shapes.iter().find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == whole => Some(Arc::clone(&text.galley)),
                _ => None,
            })
        };
        let shown = |galley: &egui::Galley| -> String {
            let glyphs = &galley.rows[0].glyphs;
            glyphs.iter().map(|glyph| glyph.chr).collect()
        };
        let full = first(200.0).unwrap();
        assert_eq!(shown(&full), whole);
        let width = full.size().x;
        // it may reach a point into the gap before the next name
        assert_eq!(shown(&first(width - 0.9).unwrap()), whole);
        for step in 0..30 {
            let over = 1.5 + step as f32 * 0.25;
            let galley = first(width - over).unwrap();
            let shown = shown(&galley);
            let letters = shown.strip_suffix('…').expect("it is shortened");
            assert!(whole.starts_with(letters), "{shown}");
            assert!(letters.len() >= 3, "{shown}");
            // within its band, by its last letter, since the galley's width
            // is cut to its limit
            let end = galley.rows[0].glyphs.last().unwrap().max_x();
            assert!(end <= width - over, "{shown} ends at {end}");
        }
        // two letters and the ellipsis would have room
        assert_eq!(first(width * 0.6), None);
    }

    #[test]
    fn a_log_without_modes_keeps_an_empty_lane_alone_and_in_a_pair() {
        let with = Settings::default();
        let without = Settings {
            show_modes: false,
            ..Settings::default()
        };
        let top = |log: &LoadedLog, beside: &[OpenLog], settings: &Settings, height| {
            let harness = roll_plot_beside(log, beside, settings, height);
            transform(&harness).frame().top()
        };
        let bare_b = [OpenLog::at(1, no_modes(), 0.0)];
        let bare = no_modes();
        for others in [&[], &bare_b[..]] {
            let lane = top(&bare, others, &with, 500.0) - top(&bare, others, &without, 500.0);
            assert!(lane > 10.0, "{lane} with {} beside it", others.len());
        }
    }

    /// A log with no mode changes.
    fn no_modes() -> Arc<LoadedLog> {
        let log = dflog::Log::from_bytes(&crate::model::testlog::b_bytes());
        let log = LoadedLog::build(log, "b.bin".into());
        assert!(log.modes.is_empty());
        Arc::new(log)
    }

    /// The letters drawn at the lanes, by their color and the square they
    /// are on, from the top.
    fn chips(harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>) -> Vec<(Color32, Rect)> {
        let shapes = &harness.output().shapes;
        let mut chips: Vec<(Color32, Rect)> = shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Rect(shape)
                    if shape.rect.size() == egui::Vec2::splat(legend::SMALL_CHIP) =>
                {
                    Some((shape.fill, shape.rect))
                }
                _ => None,
            })
            .collect();
        chips.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
        chips
    }

    /// The logs beside A, `n` of them, with the test log's mode changes.
    fn beside(n: usize) -> Vec<OpenLog> {
        (1..=n)
            .map(|place| OpenLog::at(place, Arc::new(test_log()), 0.01 * place as f64))
            .collect()
    }

    #[test]
    fn from_three_logs_on_each_has_a_lane_with_its_letter() {
        let log = test_log();
        let settings = Settings::default();
        let bare = Settings {
            show_modes: false,
            ..Settings::default()
        };
        let mut logs = beside(3);
        // C has no mode changes to name
        logs[1] = OpenLog::at(2, no_modes(), 0.0);
        let one = transform(&roll_plot(&log, &settings)).frame().top();
        let mut harness = roll_plot_beside(&log, &logs, &settings, 500.0);
        let frame = *transform(&harness).frame();
        let drawn = chips(&harness);
        let colors: Vec<Color32> = drawn.iter().map(|(color, _)| *color).collect();
        let letters = [Letter::A, Letter::B, Letter::of_other(2)];
        assert_eq!(colors, letters.map(Letter::color));
        // in the margin beside the plot, a line of small text apart
        for (_, chip) in &drawn {
            assert!(
                chip.right() < frame.left() && chip.left() >= 0.0,
                "{chip:?}"
            );
            assert!(chip.bottom() <= frame.top());
        }
        let style = harness.ctx.global_style();
        let line = egui::TextStyle::Small.resolve(&style).size + 4.0;
        for pair in drawn.windows(2) {
            let step = pair[1].1.top() - pair[0].1.top();
            assert!((step - line).abs() < 0.1, "{step}");
        }
        assert!((frame.top() - one - 2.0 * line).abs() < 1.0);
        // each log's names are at its own places, the ticks at its changes
        let ticks: Vec<f32> = harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::LineSegment { points, .. }
                    if (points[0].x - points[1].x).abs() < 0.01 && points[1].y <= frame.top() =>
                {
                    Some(points[0].x)
                }
                _ => None,
            })
            .collect();
        let view = transform(&harness);
        for moved in [2.26, 2.28] {
            let x = view.position_from_point_x(moved);
            assert!(ticks.iter().any(|tick| (tick - x).abs() < 0.6), "{moved}");
        }

        // another log compared moves none
        for open in [&logs[2], &logs[0]] {
            let b = b_at(Arc::clone(&open.log), open.offset);
            harness.state_mut().0.set_b(Some(b));
            harness.run();
            assert_eq!(chips(&harness), drawn);
        }
        // and they go with the bands
        let hidden = roll_plot_beside(&log, &logs, &bare, 500.0);
        assert_eq!(chips(&hidden), []);

        // A has none either without mode changes
        let harness = roll_plot_beside(&logs[1].log, &logs, &settings, 500.0);
        let colors: Vec<Color32> = chips(&harness).iter().map(|(color, _)| *color).collect();
        assert_eq!(
            colors,
            letters[1..].iter().map(|l| l.color()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_plot_with_nothing_on_it_shows_a_s_flight_and_its_modes() {
        let log = test_log();
        let settings = Settings::default();
        let logs = beside(3);
        let flight = log.time_range().unwrap();
        for others in [&[], &logs[..1], logs.as_slice()] {
            let mut harness = roll_plot_beside(&log, others, &settings, 500.0);
            harness.state_mut().0.clear();
            harness.run();
            let view = transform(&harness).bounds().range_x();
            let margin = 0.1 * (flight.end() - flight.start());
            assert!((flight.start() - margin..=*flight.start()).contains(view.start()));
            assert!((*flight.end()..=flight.end() + margin).contains(view.end()));
            let letters = if others.len() > 1 { 4 } else { 0 };
            assert_eq!(chips(&harness).len(), letters);

            // it pans as any plot does, and the lanes stay
            let from = transform(&harness).frame().center();
            harness.hover_at(from);
            harness.run();
            harness.drag_at(from);
            harness.run();
            harness.hover_at(from + egui::vec2(60.0, 0.0));
            harness.run();
            harness.drop_at(from + egui::vec2(60.0, 0.0));
            harness.run();
            let panned = transform(&harness).bounds().range_x();
            assert!(panned.start() < view.start(), "{panned:?} from {view:?}");
            assert_eq!(chips(&harness).len(), letters);
        }
    }

    #[test]
    fn a_plot_with_every_line_hidden_shows_a_s_flight() {
        let log = test_log();
        let settings = Settings::default();
        let logs = beside(3);
        let mut harness = roll_plot_beside(&log, &logs, &settings, 500.0);
        let b = b_at(Arc::clone(&logs[0].log), logs[0].offset);
        harness.state_mut().0.set_b(Some(b));
        harness.run();
        let flight = log.time_range().unwrap();
        let shows_the_flight = |harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>| {
            let view = transform(harness).bounds().range_x();
            view.contains(flight.start()) && view.contains(flight.end())
        };
        // A's line does not reach the ends of the log
        assert!(!shows_the_flight(&harness));

        let lines = harness.state().0.selected[0].lines().map(|(id, ..)| id);
        let hide = |harness: &mut egui_kittest::Harness<'_, (PlotPanel, bool)>, ids: &[ItemId]| {
            let id = Id::unique(PLOT_ID);
            let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
            memory.hidden_items = ids.iter().copied().collect();
            memory.store(&harness.ctx, id);
            harness.run();
        };
        // one line left, of either log, is what the view fits
        for hidden in lines {
            hide(&mut harness, &[hidden]);
            assert!(!shows_the_flight(&harness));
        }
        hide(&mut harness, &lines);
        assert!(shows_the_flight(&harness));
        assert_eq!(chips(&harness).len(), 4);
    }

    #[test]
    fn with_too_little_room_only_a_and_the_log_compared_have_lanes() {
        let log = test_log();
        let settings = Settings::default();
        let logs = beside(11);
        // 12 lanes of 13 points take a quarter of 624
        let harness = roll_plot_beside(&log, &logs, &settings, 760.0);
        assert_eq!(chips(&harness).len(), 12);
        let mut harness = roll_plot_beside(&log, &logs, &settings, 640.0);
        for compared in [4, 9] {
            let open = &logs[compared];
            let b = b_at(Arc::clone(&open.log), open.offset);
            harness.state_mut().0.set_b(Some(b));
            harness.run();
            let colors: Vec<Color32> = chips(&harness).iter().map(|(color, _)| *color).collect();
            assert_eq!(colors, [Letter::A, open.letter].map(Letter::color));
        }
    }

    #[test]
    fn a_lane_s_letter_goes_inside_where_the_margin_is_too_narrow() {
        let lane = |left| Rect::from_x_y_ranges(left..=500.0, 100.0..=114.0);
        // in the margin, 3 points off the frame
        let whole = |at, left| (pos2(at, 107.0), lane(left));
        assert_eq!(beside_chip(20.0, lane(38.0)), whole(29.0, 38.0));
        // where it just fits, and where it does not: the names after it
        assert_eq!(beside_chip(20.0, lane(35.0)), whole(26.0, 35.0));
        assert_eq!(beside_chip(20.0, lane(34.0)), whole(43.0, 49.0));
    }

    /// The points a frame keeps are those a fresh thinning over its range
    /// and width gives, and frames whose view holds thin nothing again.
    #[test]
    fn a_hit_gives_the_points_a_fresh_thinning_gives() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        harness.run();
        let misses = harness.state().0.misses;
        assert!(misses >= 2, "both lines were thinned: {misses}");
        harness.step();
        harness.step();
        assert_eq!(harness.state().0.misses, misses, "the view holds");

        let width = transform(&harness).frame().width();
        let plot = &harness.state().0;
        let range = full_range(&plot.selected, &[]).unwrap();
        let s = &plot.selected[0];
        let fresh_a = decimate(&s.data.xs, &s.data.ys, &range, width, |y| y);
        assert_eq!(s.thinned.as_ref().unwrap().points, fresh_a);
        let b = s.data_b.as_ref().unwrap();
        let fresh_b = clip(
            &decimate_moved(&b.xs, &b.ys, None, &range, width, |y| y, -8.0),
            &range,
        );
        assert_eq!(s.thinned_b.as_ref().unwrap().points, fresh_b);
        assert_eq!(plot.thin_all(&harness.ctx), fresh_a.len() + fresh_b.len());
    }

    /// Every part of the key misses on its own, and only the lines it
    /// concerns: a left-axis line owes the axis map nothing, and B's
    /// offset and clipping are B's alone.
    #[test]
    fn each_part_of_the_key_misses_alone() {
        fn lines(
            map: Option<AxisMap>,
            range: &RangeInclusive<f64>,
            width: f32,
            offset: f64,
            within: bool,
        ) -> Lines<'_> {
            Lines {
                map,
                range,
                width,
                b_offset: Some(offset),
                letter: Letter::B,
                within_range: within,
            }
        }

        let mut s = pair("Roll", [0.0, 1.0, 0.0], [1.0, 2.0, 1.0], "deg");
        let full = 0.0..=2.0;
        let map = Some(AxisMap {
            left: (0.0, 1.0),
            right: (0.0, 2.0),
            two_sided: true,
        });
        let other_map = Some(AxisMap {
            left: (0.0, 1.0),
            right: (0.0, 4.0),
            two_sided: true,
        });
        let same = lines(None, &full, 100.0, 0.5, true);
        assert_eq!(same.refresh(&mut s, &[]), 2, "nothing kept yet");
        assert_eq!(same.refresh(&mut s, &[]), 0, "the same frame again");
        assert_eq!(
            lines(None, &full, 101.0, 0.5, true).refresh(&mut s, &[]),
            2,
            "the width"
        );
        assert_eq!(
            lines(None, &(0.0..=1.5), 101.0, 0.5, true).refresh(&mut s, &[]),
            2,
            "the range"
        );
        // the map is nothing to a left-axis line
        assert_eq!(
            lines(map, &(0.0..=1.5), 101.0, 0.5, true).refresh(&mut s, &[]),
            0
        );
        s.axis = YAxis::Right;
        assert_eq!(
            lines(map, &(0.0..=1.5), 101.0, 0.5, true).refresh(&mut s, &[]),
            2,
            "the axis"
        );
        assert_eq!(
            lines(other_map, &(0.0..=1.5), 101.0, 0.5, true).refresh(&mut s, &[]),
            2,
            "the map"
        );
        assert_eq!(
            lines(other_map, &(0.0..=1.5), 101.0, 0.6, true).refresh(&mut s, &[]),
            1,
            "B's offset"
        );
        assert_eq!(
            lines(other_map, &(0.0..=1.5), 101.0, 0.6, false).refresh(&mut s, &[]),
            2,
            "the clip"
        );
        // a hidden line is left as it is
        let a = line_id(&s.key);
        assert_eq!(
            lines(other_map, &full, 101.0, 0.6, false).refresh(&mut s, &[a]),
            1,
            "B alone"
        );
        assert_eq!(
            lines(other_map, &full, 101.0, 0.6, false).refresh(&mut s, &[]),
            1,
            "then A"
        );
    }

    #[test]
    fn a_reload_a_new_b_and_a_swap_clear_the_entries() {
        let log = test_log();
        let b = b_log();
        let mut plot = PlotPanel::default();
        plot.toggle(roll(), &log);
        plot.set_b(Some(b_at(Arc::clone(&b), -8.0)));
        let full = 0.0..=20.0;
        let lines = Lines {
            map: None,
            range: &full,
            width: 100.0,
            b_offset: Some(-8.0),
            letter: Letter::B,
            within_range: true,
        };
        let kept = |plot: &PlotPanel| {
            let s = &plot.selected[0];
            (s.thinned.is_some(), s.thinned_b.is_some())
        };
        assert_eq!(lines.refresh(&mut plot.selected[0], &[]), 2);
        assert_eq!(kept(&plot), (true, true));
        plot.set_b(Some(b_at(b_log(), -8.0)));
        assert_eq!(kept(&plot), (true, false), "a new B clears B's");
        lines.refresh(&mut plot.selected[0], &[]);
        plot.swap_pair(&b, b_at(Arc::new(test_log()), 8.0));
        assert_eq!(kept(&plot), (false, false), "a swap clears both");
        lines.refresh(&mut plot.selected[0], &[]);
        plot.reload(&log);
        assert_eq!(kept(&plot), (false, false), "a reload clears both");
    }

    /// The bounds of a zoomed view come back from the plot's memory as they
    /// were set, so a still view hits, and only a move thins again. A zoom
    /// takes a few frames to settle: the values fit the view anew, their
    /// labels can widen or narrow the plot, and the lines are thinned to
    /// the width of the frame before.
    #[test]
    fn a_still_zoomed_view_thins_nothing_again() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let misses = harness.state().0.misses;
        PlotPanel::zoom_to(&harness.ctx, 2.2..=2.6);
        harness.run_steps(3);
        let zoomed = harness.state().0.misses;
        assert!(zoomed > misses, "the new view was thinned");
        harness.step();
        harness.step();
        assert_eq!(harness.state().0.misses, zoomed, "the view holds");
        PlotPanel::zoom_to(&harness.ctx, 2.3..=2.7);
        harness.step();
        assert!(harness.state().0.misses > zoomed, "a pan thins again");
    }

    /// A line hidden through the legend is not thinned when the view
    /// moves, and its entry stays in the legend to show it again.
    #[test]
    fn a_hidden_line_is_not_thinned_and_its_legend_entry_stays() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        harness.run();
        let id = Id::unique(PLOT_ID);
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id(&roll()));
        memory.store(&harness.ctx, id);
        harness.run();
        assert_eq!(harness.state().0.hidden, [line_id(&roll())]);
        // with nothing kept for it either, as after a swap
        harness.state_mut().0.selected[0].thinned = None;
        let misses = harness.state().0.misses;
        PlotPanel::zoom_to(&harness.ctx, 2.2..=2.6);
        harness.step();
        assert_eq!(harness.state().0.misses, misses + 1, "B's line alone");
        assert!(harness.state().0.selected[0].thinned.is_none());
        harness.step();
        assert_eq!(harness.state().0.hidden, [line_id(&roll())], "still hidden");
        let frame = *transform(&harness).frame();
        assert!(
            harness
                .get_all_by_label("ATT.Roll (deg)")
                .any(|node| frame.contains(node.rect().center())),
            "the legend still names the hidden line"
        );
        // shown again, it is thinned for the view it missed
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.clear();
        memory.store(&harness.ctx, id);
        harness.step();
        assert_eq!(harness.state().0.misses, misses + 2);
        assert!(harness.state().0.hidden.is_empty());
    }

    /// Numbers in `0..1` from a fixed seed.
    fn random(seed: u64) -> impl FnMut() -> f64 {
        let mut state = seed;
        move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as f64 / f64::from(1u32 << 31)
        }
    }

    /// Samples at a jittered rate with random values and a spike every so
    /// often; with `sparse_half`, the second half a hundred times sparser,
    /// as a field logged at 400 Hz then 4 Hz is.
    fn jittered(n: usize, seed: u64, sparse_half: bool) -> Series {
        let mut next = random(seed);
        let mut x = 0.0;
        let mut xs = Vec::with_capacity(n);
        let mut ys = Vec::with_capacity(n);
        for i in 0..n {
            let step = if sparse_half && i >= n / 2 {
                100.0
            } else {
                1.0
            };
            x += (0.5 + next()) * step;
            xs.push(x);
            let spike = if i % 997 == 0 { 50.0 } else { 1.0 };
            ys.push((next() * 2.0 - 1.0) * spike);
        }
        Series { xs, ys }
    }

    /// Read through the blocks, a thinning gives the plain walk's points
    /// to the bit, whatever the view, the width or the rate: the same
    /// buckets, each bucket's extremes exact, ties to the first.
    #[test]
    fn the_blocks_give_the_walk_s_points_to_the_bit() {
        let identity = |y| y;
        for s in [jittered(50_000, 7, false), jittered(50_000, 11, true)] {
            let summary = Summary::new(&s.ys);
            let n = s.xs.len();
            let last = *s.xs.last().unwrap();
            let mut next = random(3);
            let mut read_by_blocks = 0;
            for _ in 0..60 {
                let (a, b) = (next() * last, next() * last);
                let range = a.min(b)..=a.max(b);
                let width = 1.0 + (next() * 400.0).floor() as f32;
                let plain = decimate(&s.xs, &s.ys, &range, width, identity);
                let summed = decimate_with(&s.xs, &s.ys, Some(&summary), &range, width, identity);
                assert_eq!(summed, plain, "{range:?} at {width}");
                // thinned at all: more samples in range than points kept
                let in_range = s.xs.partition_point(|x| x <= range.end())
                    - s.xs.partition_point(|x| x < range.start());
                if in_range > 2 * (width as usize) + 2 {
                    read_by_blocks += 1;
                    assert!(summed.len() <= 2 * (width as usize) + 2);
                }
            }
            assert!(read_by_blocks >= 50, "{read_by_blocks} views were thinned");
            // spans with partial blocks at either end, over the buckets
            // themselves
            for (lo, hi) in [(0, n), (37, n - 51), (1000, 9000), (5, 20), (16, 48)] {
                for buckets in [1, 7, 50, 156, 2000] {
                    let mut ends = bucket_ends(&s.xs[lo..hi], buckets);
                    for end in &mut ends {
                        *end += lo;
                    }
                    assert_eq!(*ends.last().unwrap(), hi);
                    let by_blocks =
                        bucket_points(&s.xs, &s.ys, lo, &ends, Some(&summary), identity);
                    let by_walk = bucket_points(&s.xs, &s.ys, lo, &ends, None, identity);
                    assert_eq!(by_blocks, by_walk, "lo {lo} hi {hi} buckets {buckets}");
                }
            }
        }
        // ties go to the first sample, across blocks and the samples
        // around them alike
        let flat = [2.0; 40];
        let summary = Summary::new(&flat);
        assert_eq!(extremes(&flat, 3, 40, Some(&summary)), Some((3, 3)));
        assert_eq!(extremes(&flat, 16, 40, Some(&summary)), Some((16, 16)));
        assert_eq!(extremes(&flat, 0, 40, Some(&summary)), Some((0, 0)));
        let mut ys = vec![0.0; 100];
        ys[20] = 5.0;
        ys[50] = -1.0;
        ys[70] = -1.0;
        ys[90] = 5.0;
        assert_eq!(
            extremes(&ys, 0, 100, Some(&Summary::new(&ys))),
            Some((50, 20))
        );
        assert_eq!(
            extremes(&ys, 60, 100, Some(&Summary::new(&ys))),
            Some((70, 90))
        );
        assert_eq!(extremes(&ys, 7, 7, Some(&Summary::new(&ys))), None);
    }

    /// The blocks hold the first lowest and first highest of their samples,
    /// level over level, the last block of each short; and a span is read
    /// by the largest aligned blocks that fit it.
    #[test]
    fn the_summary_s_levels_and_the_blocks_read() {
        let mut ys = vec![0.0; 40];
        ys[5] = -3.0;
        ys[9] = 7.0;
        ys[20] = -3.0;
        ys[30] = 9.0;
        ys[39] = -4.0;
        let summary = Summary::new(&ys);
        assert_eq!(summary.levels.len(), 3);
        assert_eq!(summary.levels[0], [[5, 9], [20, 30], [39, 32]]);
        assert_eq!(summary.levels[1], [[5, 30], [39, 32]], "the first of a tie");
        assert_eq!(summary.levels[2], [[39, 30]]);
        // at 0 with room for 64: the top level; at 0 with room for 40:
        // 32; at 16: 16, as 32 does not align there; at 32: 16
        assert_eq!(summary.largest_block_at(0, 64), (2, 64));
        assert_eq!(summary.largest_block_at(0, 40), (1, 32));
        assert_eq!(summary.largest_block_at(16, 40), (0, 16));
        assert_eq!(summary.largest_block_at(32, 48), (0, 16));
        // the same choice as trying every level from the top down
        let long = Summary::new(&vec![0.0; 5000]);
        let top = long.levels.len() - 1;
        for i in (0..5000_usize).step_by(16) {
            for end in i + 16..=5000 {
                let block = |level: &usize| Summary::BASE << level;
                let tried = (1..=top)
                    .rev()
                    .find(|level| i.is_multiple_of(block(level)) && i + block(level) <= end)
                    .unwrap_or(0);
                assert_eq!(
                    long.largest_block_at(i, end),
                    (tried, block(&tried)),
                    "{i} {end}"
                );
            }
        }
        // nothing to read: the first level, no panic
        assert_eq!(summary.largest_block_at(32, 40), (0, 16));
        assert_eq!(Summary::new(&[]).largest_block_at(0, 64), (0, 16));
        assert!(Summary::new(&[]).levels.is_empty());
        assert_eq!(Summary::new(&[1.0]).levels, [[[0, 0]]]);
    }

    /// A series carries the blocks of each side, built with the side.
    #[test]
    fn a_series_summarizes_both_sides_as_they_are_set() {
        let log = test_log();
        let mut plot = PlotPanel::default();
        plot.toggle(roll(), &log);
        let s = &plot.selected[0];
        assert_eq!(s.summary.levels[0].len(), s.data.ys.len().div_ceil(16));
        assert!(s.summary_b.is_none());
        plot.set_b(Some(b_at(b_log(), -8.0)));
        let s = &plot.selected[0];
        let b = s.data_b.as_ref().unwrap();
        assert_eq!(
            s.summary_b.as_ref().unwrap().levels[0].len(),
            b.ys.len().div_ceil(16)
        );
        plot.reload(&log);
        let s = &plot.selected[0];
        assert!(s.summary_b.is_none());
        assert_eq!(s.summary.levels[0].len(), s.data.ys.len().div_ceil(16));
    }

    #[test]
    fn a_clipped_line_runs_to_the_edges() {
        let p = |x: f64, y: f64| PlotPoint::new(x, y);
        let xy = |points: Vec<PlotPoint>| -> Vec<(f64, f64)> {
            points.iter().map(|q| (q.x, q.y)).collect()
        };
        // no point inside: the segment across the range still shows
        assert_eq!(
            xy(clip(&[p(0.0, 0.0), p(10.0, 10.0)], &(2.0..=4.0))),
            [(2.0, 2.0), (4.0, 4.0)]
        );
        // points inside kept, the line ended on each edge it crosses
        assert_eq!(
            xy(clip(
                &[p(0.0, 0.0), p(3.0, 6.0), p(5.0, 4.0), p(9.0, 0.0)],
                &(1.0..=7.0)
            )),
            [(1.0, 2.0), (3.0, 6.0), (5.0, 4.0), (7.0, 2.0)]
        );
        // all on one side: nothing
        assert!(clip(&[p(8.0, 1.0), p(9.0, 1.0)], &(1.0..=7.0)).is_empty());
    }

    fn roll() -> SeriesKey {
        SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        }
    }

    fn test_log() -> LoadedLog {
        LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        )
    }

    /// The time `a` and `b` cover, on `a`'s clock.
    fn covered(a: &LoadedLog, b: Option<&PlotB>) -> Timeline {
        let b = b.and_then(|b| b.log.time_range_moved(b.offset));
        Timeline::new(a.time_range(), b)
    }

    impl PlotPanel {
        /// [`Self::swap`] with these two alone open.
        fn swap_pair(&mut self, a: &LoadedLog, b: PlotB) {
            let timeline = covered(a, Some(&b));
            self.swap(a, b, timeline);
        }
    }

    /// `log` as B, moved onto A's clock by `offset`.
    fn b_at(log: Arc<LoadedLog>, offset: f64) -> PlotB {
        PlotB {
            log,
            offset,
            letter: Letter::B,
        }
    }

    fn b_log() -> Arc<LoadedLog> {
        Arc::new(LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::b_bytes()),
            "b.bin".into(),
        ))
    }

    #[test]
    fn a_series_takes_b_side_where_b_has_the_field() {
        let a = test_log();
        let b = b_log();
        let key = |type_name: &str, field: &str, instance| SeriesKey {
            type_name: type_name.into(),
            field: field.into(),
            instance,
        };
        let mut plot = PlotPanel::default();
        plot.toggle(roll(), &a);
        plot.toggle(key("ATT", "Pitch", None), &a);
        plot.toggle(key("IMU", "GyrX", Some(0)), &a);
        plot.toggle(key("IMU", "GyrX", Some(1)), &a);
        assert!(plot.selected.iter().all(|s| s.data_b.is_none()), "no B yet");

        // B has the roll, no pitch, and its one IMU stands for A's first
        plot.set_b(Some(b_at(Arc::clone(&b), -8.0)));
        plot.set_timeline(covered(&a, None));
        let sides: Vec<(bool, Option<&str>)> = plot
            .selected
            .iter()
            .map(|s| (s.data_b.is_some(), s.b_note.as_deref()))
            .collect();
        assert_eq!(
            sides,
            [
                (true, None),
                (false, None),
                (true, Some("IMU.GyrX")),
                (false, None)
            ]
        );
        assert_eq!(
            plot.selected[0].data_b.as_ref().unwrap().ys,
            [5.0, 6.0, 7.0, 8.0, 9.0]
        );

        // a seek, as the map's, reads both, B at the cursor less the offset
        plot.seek(2.1);
        let r = &plot.readout[0];
        assert_eq!((r.a, r.b), (Some((2.1, 1.5)), Some((10.1, 6.0))));
        assert!((r.difference.unwrap() + 4.5).abs() < 1e-9);
        // the pitch reads A alone, B's place a dash
        assert!(plot.readout[1].a.is_some() && plot.readout[1].b.is_none());
        // a new offset reads again at once, keeping the extracted sides
        let data = plot.selected[0].data_b.as_ref().unwrap().xs.as_ptr();
        plot.set_b(Some(b_at(Arc::clone(&b), -7.9)));
        assert_eq!(plot.readout[0].b, Some((10.0, 5.0)));
        assert_eq!(plot.selected[0].data_b.as_ref().unwrap().xs.as_ptr(), data);

        // a series picked while B is open takes its side at once
        plot.toggle(roll(), &a);
        plot.toggle(roll(), &a);
        assert!(plot.selected.last().unwrap().data_b.is_some());

        // closed, B's sides go, and the readout reads A alone
        plot.set_b(None);
        assert!(plot.selected.iter().all(|s| s.data_b.is_none()));
        assert!(plot.readout.iter().all(|r| r.b.is_none()));
        // a new A closes B
        plot.set_b(Some(b_at(Arc::clone(&b), -8.0)));
        plot.reload(&a);
        assert!(plot.b.is_none());
        assert!(plot.selected.iter().all(|s| s.data_b.is_none()));

        // the other way round: A logs the type as one instance, B as two
        let mut swapped = PlotPanel::default();
        swapped.toggle(key("IMU", "GyrX", None), &b);
        swapped.set_b(Some(b_at(Arc::new(test_log()), 0.0)));
        assert_eq!(swapped.selected[0].b_note.as_deref(), Some("IMU[0].GyrX"));
        assert_eq!(swapped.selected[0].data_b.as_ref().unwrap().ys[..1], [0.25]);
    }

    /// A selected series with `ys` on the left axis at 0, 1, 2 s, and B's
    /// `ys_b` at the same times, in `unit`.
    fn pair(field: &str, ys: [f64; 3], ys_b: [f64; 3], unit: &str) -> Selected {
        let xs = vec![0.0, 1.0, 2.0];
        let mut s = Selected::new(
            SeriesKey {
                type_name: "T".into(),
                field: field.into(),
                instance: None,
            },
            field.into(),
            YAxis::Left,
            Color32::WHITE,
            Series {
                xs: xs.clone(),
                ys: ys.to_vec(),
            },
        );
        s.unit = Some(unit.into());
        s.extent_b = extent(ys_b);
        s.summary_b = Some(Summary::new(&ys_b));
        s.data_b = Some(Series {
            xs,
            ys: ys_b.to_vec(),
        });
        s
    }

    /// A [`pair`] of logs that cover their samples and `more` seconds on
    /// either side of them, B moved by `offset`.
    fn moved(offset: f64, more: f64) -> [Moved; 2] {
        [0.0, offset].map(|offset| Moved {
            offset,
            range: Some(offset - more..=2.0 + offset + more),
        })
    }

    #[test]
    fn a_side_reads_one_gap_past_its_samples_while_its_log_goes_on() {
        // samples 1 s apart, from 0 to 2 s and, on A's clock, 10 to 12 s
        let both = [pair("alt", [10.0, 20.0, 30.0], [9.0, 18.0, 33.0], "m")];
        let read = |cursor: f64, more: f64| {
            let r = &readout_at(&both, cursor, &[], Some(&moved(10.0, more)))[0];
            (r.a, r.b)
        };
        for (cursor, a, b) in [
            (-1.1, None, None),
            (-0.9, Some((0.0, 10.0)), None),
            (2.9, Some((2.0, 30.0)), None),
            (3.1, None, None),
            (8.9, None, None),
            (9.1, None, Some((0.0, 9.0))),
            (12.9, None, Some((2.0, 33.0))),
            (13.1, None, None),
        ] {
            assert_eq!(read(cursor, 5.0), (a, b), "{cursor}");
            // no log is there any more
            assert_eq!(read(cursor, 0.05), (None, None), "{cursor}");
        }
        // a field logged once is there at that moment alone
        let mut once = pair("alt", [10.0; 3], [9.0; 3], "m");
        once.data.xs.truncate(1);
        once.data.ys.truncate(1);
        let a = |cursor: f64| {
            let once = std::slice::from_ref(&once);
            readout_at(once, cursor, &[], Some(&moved(0.0, 5.0)))[0].a
        };
        assert_eq!((a(0.0), a(0.1)), (Some((0.0, 10.0)), None));
    }

    #[test]
    fn the_readout_reads_both_sides_and_their_difference() {
        let alt = pair("alt", [10.0, 20.0, 30.0], [9.0, 18.0, 33.0], "m");
        let both = [alt];
        // B read 0.1 s before the cursor, on its own clock
        let r = &readout_at(&both, 1.0, &[], Some(&moved(-0.1, 0.0)))[0];
        assert_eq!(
            (r.a, r.b, r.difference),
            (Some((1.0, 20.0)), Some((1.0, 18.0)), Some(2.0))
        );
        assert_eq!(
            readout_text(r, 1.0, Some((Letter::B, 1.1))),
            "alt = 20  B 18 (-0.100 s)  \u{394} +2"
        );
        // outside a side's samples, that side is a dash, and so is the
        // difference; the places stay
        let r = &readout_at(&both, 2.5, &[], Some(&moved(0.6, 0.0)))[0];
        assert_eq!((r.a, r.b), (None, Some((2.0, 33.0))));
        assert_eq!(
            readout_text(r, 2.5, Some((Letter::of_other(1), 1.9))),
            "alt = \u{2013}  C 33 (+0.100 s)  \u{394} \u{2013}"
        );
        // a hidden line reads as a dash; with both hidden the row goes
        let key = both[0].key.clone();
        let r = &readout_at(&both, 1.0, &[line_id_b(&key)], Some(&moved(0.0, 0.0)))[0];
        assert_eq!((r.a.is_some(), r.b, r.difference), (true, None, None));
        let r = &readout_at(&both, 1.0, &[line_id(&key)], Some(&moved(0.0, 0.0)))[0];
        assert_eq!((r.a, r.b.is_some()), (None, true));
        assert!(
            readout_at(
                &both,
                1.0,
                &[line_id(&key), line_id_b(&key)],
                Some(&moved(0.0, 0.0))
            )
            .is_empty()
        );

        // a heading goes the short way round; a rate does not
        let yaw = [pair("yaw", [359.0; 3], [1.0; 3], "degheading")];
        assert_eq!(
            readout_at(&yaw, 1.0, &[], Some(&moved(0.0, 0.0)))[0].difference,
            Some(-2.0)
        );
        let back = [pair("yaw", [1.0; 3], [359.0; 3], "deg")];
        assert_eq!(
            readout_at(&back, 1.0, &[], Some(&moved(0.0, 0.0)))[0].difference,
            Some(2.0)
        );
        let rate = [pair("rate", [359.0; 3], [1.0; 3], "deg/s")];
        assert_eq!(
            readout_at(&rate, 1.0, &[], Some(&moved(0.0, 0.0)))[0].difference,
            Some(358.0)
        );

        // no difference across units, and the chip says why
        let mut alt = pair("alt", [10.0; 3], [900.0; 3], "m");
        alt.unit_b = Some("cm".into());
        assert_eq!(
            alt.b_hover(Letter::B).as_deref(),
            Some("B logs it in cm: no \u{394} is read")
        );
        let r = &readout_at(std::slice::from_ref(&alt), 1.0, &[], Some(&moved(0.0, 0.0)))[0];
        assert_eq!(
            (r.a, r.b, r.difference),
            (Some((1.0, 10.0)), Some((1.0, 900.0)), None)
        );
        alt.unit_b = Some("m".into());
        assert_eq!(alt.b_hover(Letter::B), None);
        // a heading is degrees, as an angle is
        let mut yaw = [pair("yaw", [359.0; 3], [1.0; 3], "deg")];
        yaw[0].unit_b = Some("degheading".into());
        assert_eq!(
            readout_at(&yaw, 1.0, &[], Some(&moved(0.0, 0.0)))[0].difference,
            Some(-2.0)
        );
        alt.data_b = None;
        assert_eq!(alt.b_hover(Letter::B).as_deref(), Some("not in B"));
        assert!((difference(10.0, 190.0, true) - 180.0).abs() < 1e-12);
    }

    #[test]
    fn b_is_thinned_where_it_shows_and_drawn_on_a_clock() {
        let s = series(20_000);
        // B's 10 s to 11 s drawn at 60 s to 61 s
        let moved = decimate_moved(&s.xs, &s.ys, None, &(60.0..=61.0), 800.0, |y| y, 50.0);
        let plain = decimate(&s.xs, &s.ys, &(10.0..=11.0), 800.0, |y| y);
        assert_eq!(moved.len(), plain.len());
        for (m, p) in moved.iter().zip(&plain) {
            assert!((m.x - p.x - 50.0).abs() < 1e-9 && (m.y - p.y).abs() < 1e-12);
        }
        assert!(moved[0].x < 60.0 && moved.last().unwrap().x > 61.0);
        // nowhere near: nothing
        assert!(decimate_moved(&s.xs, &s.ys, None, &(0.0..=1.0), 800.0, |y| y, 7200.0).is_empty());
    }

    #[test]
    fn a_swap_finds_a_side_as_b_side_is_found() {
        let a = test_log();
        let b = b_log();
        let gyr = |instance| SeriesKey {
            type_name: "IMU".into(),
            field: "GyrX".into(),
            instance,
        };
        // the title without its unit, which only the test log gives
        let name = |s: &Selected| s.title.split(' ').next().unwrap().to_string();
        let mut plot = PlotPanel::default();
        plot.toggle(gyr(Some(0)), &a);
        plot.toggle(gyr(Some(1)), &a);
        // B's one IMU stands for A's first
        plot.set_b(Some(b_at(Arc::clone(&b), -8.0)));
        assert_eq!(plot.selected[0].b_note.as_deref(), Some("IMU.GyrX"));

        // swapped, that IMU is A's side of the first, under its own name,
        // and the second, which the new A lacks, is B's alone
        plot.swap_pair(&b, b_at(Arc::new(test_log()), 8.0));
        let sides: Vec<(String, bool, bool)> = plot
            .selected
            .iter()
            .map(|s| (name(s), s.only_b(), s.data_b.is_some()))
            .collect();
        assert_eq!(
            sides,
            [
                ("IMU.GyrX".to_string(), false, true),
                ("IMU[1].GyrX".to_string(), true, true)
            ]
        );
        assert_eq!(plot.selected[0].data.ys, b.series(&gyr(None)).unwrap().ys);
        assert_eq!(
            plot.selected[0].key,
            gyr(Some(0)),
            "the series keeps its key"
        );
        // the side panel ticks the new A's field, and the second ticks none
        assert!(plot.is_selected(&gyr(None)));
        assert!(!plot.is_selected(&gyr(Some(0))) && !plot.is_selected(&gyr(Some(1))));

        // and back, as it was
        plot.swap_pair(&a, b_at(Arc::clone(&b), -8.0));
        let titles: Vec<String> = plot.selected.iter().map(name).collect();
        assert_eq!(titles, ["IMU[0].GyrX", "IMU[1].GyrX"]);
        assert!(plot.selected.iter().all(|s| !s.only_b()));
        assert!(plot.is_selected(&gyr(Some(0))) && !plot.is_selected(&gyr(None)));

        // swapped again, unticking the new A's field takes off the series
        // already there rather than adding a second
        plot.swap_pair(&b, b_at(Arc::new(test_log()), 8.0));
        plot.toggle(gyr(None), &b);
        let keys: Vec<&SeriesKey> = plot.selected.iter().map(|s| &s.key).collect();
        assert_eq!(keys, [&gyr(Some(1))]);
        assert!(!plot.is_selected(&gyr(None)));
    }

    #[test]
    fn a_field_only_b_has_plots_for_b_side_alone() {
        let a = test_log();
        let extra = Arc::new(LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::b_extra_bytes()),
            "c.bin".into(),
        ));
        let gyr2 = SeriesKey {
            type_name: "IMU".into(),
            field: "GyrX".into(),
            instance: Some(2),
        };
        let mut plot = PlotPanel::default();
        // without B, nothing
        plot.toggle_b(gyr2.clone());
        assert!(plot.selected.is_empty());

        plot.toggle(roll(), &a);
        plot.set_b(Some(b_at(Arc::clone(&extra), -10.0)));
        plot.toggle_b(gyr2.clone());
        assert_eq!(plot.selected.len(), 2);
        let s = &plot.selected[1];
        assert!(s.only_b() && s.data.xs.is_empty());
        assert_eq!(s.b_key.as_ref(), Some(&gyr2));
        assert_eq!(
            (s.unit.as_deref(), s.unit_b.as_deref()),
            (None, Some("rad/s"))
        );
        assert_eq!(s.title, "IMU[2].GyrX (rad/s)");
        assert_eq!(s.color, PALETTE[1], "the next color");
        assert_eq!(s.b_hover(Letter::B).as_deref(), Some("not in A"));
        // ticked as B's, not A's, and never written as one of A's
        assert!(plot.is_selected_b(&gyr2) && !plot.is_selected(&gyr2));
        assert_eq!(plot.showing().count(), 1);
        assert!(plot.has_a_series());
        // A's line hidden through the legend: still a series of A's
        plot.hidden = vec![line_id(&roll())];
        assert_eq!(plot.showing().count(), 0);
        assert!(plot.has_a_series());
        plot.hidden.clear();
        // A's series off: B's line alone, which no export writes
        plot.toggle(roll(), &a);
        assert!(!plot.has_a_series());
        // a second tick takes it off
        plot.toggle_b(gyr2.clone());
        assert!(plot.selected.is_empty() && !plot.is_selected_b(&gyr2));
        // a field B lacks puts nothing on
        plot.toggle_b(SeriesKey {
            field: "AccX".into(),
            ..gyr2.clone()
        });
        assert!(plot.selected.is_empty());

        // B's key is kept with B's side, and goes with it
        plot.toggle(roll(), &a);
        assert_eq!(plot.selected[0].b_key.as_ref(), Some(&roll()));
        plot.set_b(None);
        assert_eq!(plot.selected[0].b_key, None);
    }

    #[test]
    fn a_swap_left_series_ticks_by_b_key_in_its_other_instance_form() {
        let one = Arc::new(LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::b_bytes()),
            "one.bin".into(),
        ));
        let two = Arc::new(test_log());
        let mut w = dflog::write::LogWriter::new();
        w.define(6, "ATT", "Qc", &["TimeUS", "Roll"]).unwrap();
        w.record(
            "ATT",
            &[
                dflog::access::Value::U64(1_000_000),
                dflog::access::Value::F64(1.0),
            ],
        )
        .unwrap();
        let no_imu = Arc::new(LoadedLog::build(
            dflog::Log::from_bytes(&w.into_bytes()),
            "none.bin".into(),
        ));
        let gyr = |instance| SeriesKey {
            type_name: "IMU".into(),
            field: "GyrX".into(),
            instance,
        };
        // IMU.GyrX picked from a log of one IMU, the series keyed so
        let mut plot = PlotPanel::default();
        plot.toggle(gyr(None), &one);
        // swapped with a log of two, then compared with one of none, and
        // swapped again: B's alone, keyed IMU, B's side read as IMU[0]
        plot.set_b(Some(b_at(Arc::clone(&two), 0.0)));
        plot.swap_pair(&two, b_at(Arc::clone(&one), 0.0));
        plot.set_b(Some(b_at(Arc::clone(&no_imu), 0.0)));
        plot.swap_pair(&no_imu, b_at(Arc::clone(&two), 0.0));
        let s = &plot.selected[0];
        assert!(s.only_b());
        assert_eq!(
            (s.key.clone(), s.b_key.clone()),
            (gyr(None), Some(gyr(Some(0))))
        );
        // and named as B names it
        assert_eq!(s.title, "IMU[0].GyrX (rad/s)");
        // B's list names it IMU[0]: ticked, and a tick takes it off rather
        // than plotting it twice
        assert!(plot.is_selected_b(&gyr(Some(0))) && !plot.is_selected_b(&gyr(None)));
        plot.toggle_b(gyr(Some(0)));
        assert!(plot.selected.is_empty());
    }

    #[test]
    fn a_field_from_b_then_a_swap_is_a_s() {
        let a = test_log();
        let extra = Arc::new(LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::b_extra_bytes()),
            "c.bin".into(),
        ));
        let vibe = SeriesKey {
            type_name: "VIBE".into(),
            field: "VibeX".into(),
            instance: None,
        };
        let mut plot = PlotPanel::default();
        plot.set_b(Some(b_at(Arc::clone(&extra), 0.0)));
        plot.toggle_b(vibe.clone());
        // swapped, the field is the new A's, which A's tree ticks
        plot.swap_pair(&extra, b_at(Arc::new(test_log()), 0.0));
        assert!(!plot.selected[0].only_b());
        assert!(plot.is_selected(&vibe) && !plot.is_selected_b(&vibe));
        // swapped back, B's alone again
        plot.swap_pair(&a, b_at(Arc::clone(&extra), 0.0));
        assert!(plot.selected[0].only_b() && plot.is_selected_b(&vibe));
        // Close B drops it
        plot.set_b(None);
        assert!(plot.selected.is_empty());

        // picked from B, then a new A that logs the field: A's
        plot.set_b(Some(b_at(Arc::clone(&extra), 0.0)));
        plot.toggle_b(vibe.clone());
        let other = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::b_extra_bytes()),
            "d.bin".into(),
        );
        plot.reload(&other);
        let s = &plot.selected[0];
        assert!(!s.only_b() && !s.data.xs.is_empty());
        assert_eq!(s.key, vibe);
        assert!(plot.is_selected(&vibe));
    }

    #[test]
    fn a_new_a_reads_a_swapped_series_by_the_field_it_shows() {
        let a = test_log();
        let b = b_log();
        let gyr = |instance| SeriesKey {
            type_name: "IMU".into(),
            field: "GyrX".into(),
            instance,
        };
        let mut plot = PlotPanel::default();
        plot.toggle(gyr(Some(0)), &a);
        plot.toggle(gyr(Some(1)), &a);
        plot.set_b(Some(b_at(Arc::clone(&b), -8.0)));
        plot.swap_pair(&b, b_at(Arc::new(test_log()), 8.0));
        assert!(plot.is_selected(&gyr(None)));

        // another log of one IMU opened as A: the series showing its IMU
        // stays, keyed as that log keys it; the one B alone had goes with B
        plot.reload(&b_log());
        let keys: Vec<&SeriesKey> = plot.selected.iter().map(|s| &s.key).collect();
        assert_eq!(keys, [&gyr(None)]);
        assert!(plot.is_selected(&gyr(None)));
        assert!(plot.selected[0].data_b.is_none() && !plot.selected[0].only_b());

        // and a log of two IMUs then reads it as one no more, as before
        plot.reload(&a);
        assert!(plot.selected.is_empty());
    }

    #[test]
    fn a_swap_keeps_the_hidden_sides_and_the_moment_in_view() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let b = b_log();
        harness
            .state_mut()
            .0
            .set_b(Some(b_at(Arc::clone(&b), -8.0)));
        harness.run();
        // A's roll hidden, the view on 2 s to 3 s, the playhead at 2.1 s
        let id = Id::unique(PLOT_ID);
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id(&roll()));
        memory.store(&harness.ctx, id);
        PlotPanel::zoom_to(&harness.ctx, 2.0..=3.0);
        harness.state_mut().0.seek(2.1);
        harness.run();
        assert_eq!(harness.state().0.hidden, [line_id(&roll())]);

        // B the new A, and the test log B, 8 s on on its clock
        harness
            .state_mut()
            .0
            .swap_pair(&b, b_at(Arc::new(test_log()), 8.0));
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        harness.run();
        let memory = PlotMemory::load(&harness.ctx, id).unwrap();
        assert!(memory.hidden_items.contains(&line_id_b(&roll())));
        assert!(!memory.hidden_items.contains(&line_id(&roll())));
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        let view = transform(&harness).bounds().range_x();
        assert!(
            (view.start() - 10.0).abs() < 1e-6 && (view.end() - 11.0).abs() < 1e-6,
            "{view:?}"
        );
        let playhead = harness.state().0.playhead.unwrap();
        assert!((playhead - 10.1).abs() < 1e-9, "{playhead}");

        // swapped back with an offset that puts the moment where no log
        // is: the playhead is held at the end, and the view, moved by the
        // offset alone, pans onto it
        let end = *log.time_range().unwrap().end();
        let b = b_at(Arc::clone(&b), 30.0);
        harness.state_mut().0.swap(&log, b, covered(&log, None));
        harness.run();
        let playhead = harness.state().0.playhead.unwrap();
        assert!((playhead - end).abs() < 1e-9, "{playhead} at the end {end}");
        let view = transform(&harness).bounds().range_x();
        assert!(view.contains(&playhead), "{view:?} holds {playhead}");
        // panned, not reset: still the second the zoom set up
        assert!((view.end() - view.start() - 1.0).abs() < 1e-6, "{view:?}");
    }

    #[test]
    fn a_swap_pans_a_zoomed_view_onto_a_playhead_held_to_the_timeline() {
        let a = test_log();
        let b = b_log();
        let end = *a.time_range().unwrap().end();
        let mut plot = PlotPanel::default();
        plot.toggle(roll(), &a);
        plot.set_b(Some(b_at(Arc::clone(&b), 0.0)));
        // where a log is, the view moves with the playhead, past the new
        // A's end too
        plot.playhead = Some(1.0);
        plot.swap_pair(&a, b_at(Arc::clone(&b), 0.5));
        assert_eq!((plot.playhead, plot.pending_seek), (Some(1.5), None));
        plot.playhead = Some(10.2);
        plot.swap_pair(&a, b_at(Arc::clone(&b), 0.5));
        assert_eq!((plot.playhead, plot.pending_seek), (Some(10.7), None));
        // held back to the last covered moment, the view pans there
        plot.playhead = Some(end + 5.0);
        plot.swap(&a, b_at(b, 0.0), covered(&a, None));
        assert_eq!((plot.playhead, plot.pending_seek), (Some(end), Some(end)));
    }

    #[test]
    fn b_s_extent_takes_in_the_points_drawn_on_the_edges() {
        let mut s = pair("alt", [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], "m");
        // B's samples at 9.9 s and 10.5 s, 0 and 1000, A's range to 10 s:
        // the line is drawn to 10 s, up to about 167
        s.data_b = Some(Series {
            xs: vec![9.9, 10.5],
            ys: vec![0.0, 1000.0],
        });
        s.fit_b_extent((0.0, 10.0));
        let (low, high) = s.extent_b.unwrap();
        assert!(low == 0.0 && (high - 1000.0 / 6.0).abs() < 1e-9, "{high}");
        // a sample on the edge is drawn as it is, and no point beyond it
        s.fit_b_extent((0.0, 10.5));
        assert_eq!(s.extent_b, Some((0.0, 1000.0)));
        s.fit_b_extent((0.0, 9.9));
        assert_eq!(s.extent_b, Some((0.0, 0.0)));
        // no sample inside: the line across the range alone
        s.fit_b_extent((10.0, 10.2));
        let (low, high) = s.extent_b.unwrap();
        assert!((low - 1000.0 / 6.0).abs() < 1e-9 && (high - 500.0).abs() < 1e-9);
        s.fit_b_extent((20.0, 30.0));
        assert_eq!(s.extent_b, None);
    }

    #[test]
    fn each_axis_covers_both_sides_as_drawn() {
        let a = pair("a", [0.0, 5.0, 10.0], [-10.0, 0.0, 20.0], "m");
        let mut b = pair("b", [100.0, 200.0, 300.0], [50.0, 100.0, 100.0], "m");
        b.axis = YAxis::Right;
        let both = [a, b];
        let map = AxisMap::new(&both).unwrap();
        assert_eq!((map.left, map.right), ((-10.0, 20.0), (50.0, 300.0)));

        // B's samples the whole-flight view clips off size no axis: B 1 s
        // later than A on A's clock, A's 0 s to 2 s are B's -1 s to 1 s
        let mut plot = PlotPanel {
            selected: both.into(),
            b: Some(b_at(b_log(), 1.0)),
            ..PlotPanel::default()
        };
        plot.fit_b_extents();
        let map = AxisMap::new(&plot.selected).unwrap();
        assert_eq!((map.left, map.right), ((-10.0, 10.0), (50.0, 300.0)));
        assert_eq!(plot.selected[1].extent_b, Some((50.0, 100.0)));
        // hiding lines through the legend changes nothing of it, on either
        // side, so no other line moves
        let hidden: Vec<ItemId> = plot
            .selected
            .iter()
            .flat_map(|s| [line_id(&s.key), line_id_b(&s.key)])
            .collect();
        plot.hidden = hidden;
        plot.fit_b_extents();
        assert_eq!(plot.selected[1].extent_b, Some((50.0, 100.0)));
        assert_eq!(AxisMap::new(&plot.selected).unwrap(), map);
        // where A has no samples, all of B counts
        for s in &mut plot.selected {
            s.replace_data(Series::default());
        }
        plot.fit_b_extents();
        assert_eq!(plot.selected[0].extent_b, Some((-10.0, 20.0)));
    }

    #[test]
    fn the_legend_hides_b_line_alone_and_b_never_widens_the_whole_flight_view() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let alone = transform(&harness).bounds().range_x();

        // B lined up over A, with a sample past a gap far after A's end:
        // the view stays A's
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        harness.run();
        assert_eq!(transform(&harness).bounds().range_x(), alone);
        // and B flying two hours after A draws nothing in it
        harness.state_mut().0.set_b(Some(b_at(b_log(), 7200.0)));
        harness.run();
        assert_eq!(transform(&harness).bounds().range_x(), alone);

        // B's entry in the legend hides B's line alone
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        harness.run();
        let frame = *transform(&harness).frame();
        let entry = harness
            .get_all_by_label("ATT.Roll (deg) (B)")
            .map(|node| node.rect().center())
            .find(|center| frame.contains(*center))
            .expect("the legend names B's line");
        click_at(&mut harness, entry);
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        assert_eq!(harness.state().0.showing().count(), 1, "A's stays");
        harness.state_mut().0.seek(2.1);
        let r = &harness.state().0.readout[0];
        assert!(r.a.is_some() && r.b.is_none());
    }

    /// Whether the view shows the time from `start` to `end`, and no more
    /// than the margins around it.
    fn shows(view: &RangeInclusive<f64>, start: f64, end: f64) -> bool {
        let margin = (end - start) * 0.2;
        (start - margin..=start).contains(view.start()) && (end..=end + margin).contains(view.end())
    }

    #[test]
    fn past_the_end_of_a_the_whole_view_is_the_stretch_the_playhead_is_in() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let view = |harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>| {
            transform(harness).bounds().range_x()
        };
        let of_a = view(&harness);
        let open = |harness: &mut egui_kittest::Harness<'_, (PlotPanel, bool)>, offset: f64| {
            let b = b_at(b_log(), offset);
            let timeline = covered(&log, Some(&b));
            let plot = &mut harness.state_mut().0;
            plot.set_timeline(timeline);
            plot.set_b(Some(b));
            harness.run();
        };
        let seek = |harness: &mut egui_kittest::Harness<'_, (PlotPanel, bool)>, time: f64| {
            harness.state_mut().0.seek(time);
            harness.run();
            view(harness)
        };
        // the times A's line and B's are drawn over
        let drawn = |harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>| {
            let s = &harness.state().0.selected[0];
            [&s.thinned, &s.thinned_b].map(|side| {
                let points = &side.as_ref().unwrap().points;
                Some((points.first()?.x, points.last()?.x))
            })
        };

        // B from 9 s before A to its middle, and one overlapping its end:
        // A's view until the playhead leaves A, B's line cut to it, then
        // both logs whole
        for (offset, outside) in [(-18.0, -7.0), (-8.0, 11.5)] {
            open(&mut harness, offset);
            assert_eq!(view(&harness), of_a, "{offset}");
            assert_eq!(seek(&mut harness, 2.2), of_a, "{offset}");
            let whole = seek(&mut harness, outside);
            let (start, end) = (1f64.min(10.0 + offset), 2.33f64.max(20.0 + offset));
            assert!(shows(&whole, start, end), "{offset}: {whole:?}");
            let [a, b] = drawn(&harness);
            let (a, b) = (a.unwrap(), b.unwrap());
            assert!(a.0 >= 2.0 && a.1 <= 2.33, "{offset}: {a:?}");
            assert!((b.0 - 10.0 - offset).abs() < 1e-9, "{offset}: {b:?}");
            assert!((b.1 - 20.0 - offset).abs() < 1e-9, "{offset}: {b:?}");
            // back in A
            assert_eq!(seek(&mut harness, 2.1), of_a, "{offset}");
        }

        // two hours apart: A's view, then B's stretch without A's line
        open(&mut harness, 7200.0);
        assert_eq!(view(&harness), of_a);
        assert_eq!(drawn(&harness)[1], None);
        let whole = seek(&mut harness, 7215.0);
        assert!(shows(&whole, 7210.0, 7220.0), "{whole:?}");
        assert_eq!(drawn(&harness), [None, Some((7210.0, 7220.0))]);
        let r = &harness.state().0.readout[0];
        assert!(r.a.is_none() && r.b.is_some(), "a dash for A");
        assert_eq!(seek(&mut harness, 2.1), of_a);

        // a stretch of a log that is not compared shows whole too, though
        // no line is in it
        let third = Timeline::new(log.time_range(), [500.0..=600.0]);
        harness.state_mut().0.set_timeline(third);
        let whole = seek(&mut harness, 510.0);
        assert!(shows(&whole, 500.0, 600.0), "{whole:?}");

        // a zoomed view stays zoomed, and pans to the playhead
        PlotPanel::zoom_to(&harness.ctx, 2.0..=3.0);
        harness.run();
        let zoomed = seek(&mut harness, 550.0);
        assert!((zoomed.start() - 549.5).abs() < 1e-6, "{zoomed:?}");
        assert!((zoomed.end() - 550.5).abs() < 1e-6, "{zoomed:?}");
    }

    #[test]
    fn past_the_end_of_a_the_axes_cover_what_the_stretch_shows_of_b() {
        let mut plot = PlotPanel {
            selected: vec![pair("a", [0.0, 5.0, 10.0], [-10.0, 0.0, 20.0], "m")],
            b: Some(b_at(b_log(), 1.0)),
            timeline: Timeline::new(Some(0.0..=2.0), [1.0..=3.0]),
            ..PlotPanel::default()
        };
        // B's 0 s to 2 s are A's 1 s to 3 s, its last value past A's end
        plot.seek(1.0);
        plot.fit_b_extents();
        assert_eq!(plot.selected[0].extent_b, Some((-10.0, 0.0)));
        plot.seek(2.5);
        plot.fit_b_extents();
        assert_eq!(plot.selected[0].extent_b, Some((-10.0, 20.0)));
    }

    #[test]
    fn a_click_past_the_end_of_a_goes_where_another_log_is() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        // the click in the margin right of A's line: with A alone, its end
        let (time, pos) = at(&harness, 0.99);
        assert!(time > 2.3, "{time}");
        let held = covered(&log, None).hold(time).unwrap();
        click_at(&mut harness, pos);
        assert_eq!(harness.state().0.playhead, Some(held));

        // over a gap, the nearer edge of it
        let timeline = Timeline::new(log.time_range(), [100.0..=200.0]);
        harness.state_mut().0.set_timeline(timeline);
        PlotPanel::zoom_to(&harness.ctx, 0.0..=100.0);
        harness.run();
        for (fraction, edge) in [(0.3, 2.33), (0.8, 100.0)] {
            let (_, pos) = at(&harness, fraction);
            click_at(&mut harness, pos);
            assert_eq!(harness.state().0.playhead, Some(edge));
            PlotPanel::zoom_to(&harness.ctx, 0.0..=100.0);
            harness.run();
        }
    }

    #[test]
    fn with_no_line_of_a_shown_the_whole_flight_view_fits_b() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        let id = Id::unique(PLOT_ID);
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id(&roll()));
        memory.store(&harness.ctx, id);
        harness.run();
        // B's roll, 10.0 s to 20 s on its clock, 2.0 s to 12 s on A's
        let view = transform(&harness).bounds().range_x();
        assert!(*view.start() < 2.0 && *view.end() > 12.0, "{view:?}");
        assert!(*view.end() < 13.0, "the view settles on B: {view:?}");
        harness.run();
        assert_eq!(transform(&harness).bounds().range_x(), view);
    }

    #[test]
    fn a_line_hidden_stays_hidden_through_a_log_without_its_field() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let c = |log: &Arc<LoadedLog>| PlotB {
            letter: Letter::of_other(1),
            ..b_at(Arc::clone(log), -8.0)
        };
        let first = b_log();
        let mut w = dflog::write::LogWriter::new();
        w.define(6, "BAT", "Qf", &["TimeUS", "Volt"]).unwrap();
        w.record(
            "BAT",
            &[
                dflog::access::Value::U64(1_000_000),
                dflog::access::Value::F64(12.0),
            ],
        )
        .unwrap();
        let no_att = Arc::new(LoadedLog::build(
            dflog::Log::from_bytes(&w.into_bytes()),
            "none.bin".into(),
        ));
        harness.state_mut().0.set_b(Some(c(&first)));
        harness.run();
        let id = Id::unique(PLOT_ID);
        let held = |harness: &egui_kittest::Harness<'_, _>| {
            let memory = PlotMemory::load(&harness.ctx, id).unwrap();
            memory.hidden_items.contains(&line_id_b(&roll()))
        };
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id_b(&roll()));
        memory.store(&harness.ctx, id);
        harness.run();

        // a log without the field draws no line to hide
        harness.state_mut().0.pick_b(b_at(Arc::clone(&no_att), 0.0));
        harness.run();
        harness.run();
        assert!(harness.state().0.hidden.is_empty() && !held(&harness));
        // back: hidden at once in the readout, and in the legend
        harness.state_mut().0.pick_b(c(&first));
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        harness.state_mut().0.seek(2.1);
        assert!(harness.state().0.readout[0].b.is_none());
        harness.run();
        assert!(held(&harness));
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);

        // between two logs that both have it, it stays as it was, and
        // shown through the legend it stays shown
        harness.state_mut().0.pick_b(b_at(b_log(), 0.0));
        harness.run();
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.clear();
        memory.store(&harness.ctx, id);
        harness.run();
        for b in [&no_att, &first] {
            harness.state_mut().0.pick_b(c(b));
            harness.run();
            assert!(harness.state().0.hidden.is_empty() && !held(&harness));
        }

        // a log that lands in between starts with every line shown
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id_b(&roll()));
        memory.store(&harness.ctx, id);
        harness.run();
        harness.state_mut().0.pick_b(c(&no_att));
        harness.run();
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        harness.run();
        assert!(harness.state().0.hidden.is_empty() && !held(&harness));

        // hidden, then not drawn, it changes sides with its log in a swap:
        // the old A's line, B's now, shows
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id_b(&roll()));
        memory.store(&harness.ctx, id);
        harness.run();
        harness.state_mut().0.pick_b(b_at(Arc::clone(&no_att), 0.0));
        harness.run();
        let old_a = Arc::new(test_log());
        harness.state_mut().0.swap_pair(&no_att, b_at(old_a, 0.0));
        harness.run();
        assert!(harness.state().0.hidden.is_empty() && !held(&harness));
        // and a second swap brings it back, hidden where it was
        harness.state_mut().0.swap_pair(&log, b_at(no_att, 0.0));
        harness.run();
        harness.state_mut().0.pick_b(c(&first));
        harness.run();
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        assert!(held(&harness));
    }

    #[test]
    fn a_new_b_starts_with_its_lines_shown() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        let first = b_log();
        harness
            .state_mut()
            .0
            .set_b(Some(b_at(Arc::clone(&first), -8.0)));
        harness.run();
        let id = Id::unique(PLOT_ID);
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id_b(&roll()));
        memory.store(&harness.ctx, id);
        harness.run();
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        // a new offset for the same B keeps what the legend hid
        harness
            .state_mut()
            .0
            .set_b(Some(b_at(Arc::clone(&first), -7.0)));
        harness.run();
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        // another B, or the same log opened again, starts afresh, and so
        // does the readout
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        harness.state_mut().0.seek(2.1);
        assert!(harness.state().0.readout[0].b.is_some());
        harness.run();
        assert!(harness.state().0.hidden.is_empty());
        let memory = PlotMemory::load(&harness.ctx, id).unwrap();
        assert!(memory.hidden_items.is_empty());

        // B's line hidden and its series taken off, the legend is empty
        // and forgets nothing: the line's id goes from the memory all the
        // same, so the series picked again starts with B's line shown
        let mut memory = PlotMemory::load(&harness.ctx, id).unwrap();
        memory.hidden_items.insert(line_id_b(&roll()));
        memory.store(&harness.ctx, id);
        harness.run();
        assert_eq!(harness.state().0.hidden, [line_id_b(&roll())]);
        harness.state_mut().0.remove(0);
        harness.run();
        let memory = PlotMemory::load(&harness.ctx, id).unwrap();
        assert!(memory.hidden_items.is_empty());
        harness.state_mut().0.toggle(roll(), &log);
        harness.state_mut().0.seek(2.1);
        harness.run();
        assert!(harness.state().0.hidden.is_empty());
        assert!(harness.state().0.readout[0].b.is_some());
    }

    #[test]
    fn a_chip_says_what_b_has_of_it() {
        let log = test_log();
        let settings = Settings::default();
        let mut harness = roll_plot(&log, &settings);
        for key in [
            SeriesKey {
                type_name: "ATT".into(),
                field: "Pitch".into(),
                instance: None,
            },
            SeriesKey {
                type_name: "IMU".into(),
                field: "GyrX".into(),
                instance: Some(0),
            },
        ] {
            harness.state_mut().0.toggle(key, &log);
        }
        harness.state_mut().0.set_b(Some(b_at(b_log(), -8.0)));
        harness.run();
        let frame = *transform(&harness).frame();
        let chip = |harness: &egui_kittest::Harness<'_, (PlotPanel, bool)>, title: &str| {
            harness
                .get_all_by_label(title)
                .map(|node| node.rect().center())
                .find(|center| !frame.contains(*center))
                .expect("the series has a chip above the plot")
        };
        for (title, hover) in [
            ("ATT.Pitch (deg)", "not in B"),
            ("IMU[0].GyrX (rad/s)", "B's IMU.GyrX"),
        ] {
            harness.hover_at(chip(&harness, title));
            harness.run_steps(20);
            harness.get_by_label(hover);
        }
        // the roll, which B has as A does, says nothing
        harness.hover_at(chip(&harness, "ATT.Roll (deg)"));
        harness.run_steps(20);
        assert!(harness.query_by_label("not in B").is_none());
        assert!(harness.query_by_label_contains("B's ").is_none());
    }

    #[test]
    fn mode_colors_differ_for_neighbors() {
        assert_ne!(mode_color(0), mode_color(1));
        assert_ne!(mode_color(5), mode_color(6));
        assert_eq!(mode_color(3), mode_color(3));
    }
}
