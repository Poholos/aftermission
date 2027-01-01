//! The application: menus, the side panel with the log's types, the plot,
//! the map, the bottom panel with the events list and the parameter
//! table, the transport that plays the log back, the ways a log gets
//! opened, the logs compared with it, and the exports.
//!
//! The log under review is A. Others open beside it through Compare with…
//! and close when a new A lands, so what is on screen was always chosen
//! together. The panels compare one of them with A at a time; within a
//! panel that one is B, whichever letter it goes by on screen.

#[cfg(any(target_arch = "wasm32", test))]
use std::collections::VecDeque;
#[cfg(not(target_arch = "wasm32"))]
use std::io::BufWriter;
use std::io::Write;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Align2, Color32, Context};

use crate::align::{self, Align, Way};
use crate::csv::{self, Column, Digits, Export};
use crate::demo::DemoSet;
use crate::events::EventsPanel;
use crate::filter::Filter;
use crate::formats::Wanted;
use crate::letter::{Letter, Slot};
use crate::map::{self, Fit, MapPanel, OnView};
use crate::model::{LoadedLog, LogId, Scale};
#[cfg(not(target_arch = "wasm32"))]
use crate::order;
use crate::others::{self, MAX_LOGS, OpenLog, Other, Others};
use crate::paramfile::{self, ParamFile};
use crate::params::ParamsPanel;
#[cfg(feature = "parquet")]
use crate::parquetdir;
#[cfg(any(target_arch = "wasm32", test))]
use crate::picks::{Choices, Group, Outcome, Picks, ReadFile, Via};
use crate::platform::Platform;
use crate::playback::{Playback, Speed, Step};
use crate::plot::{Hints, PlotB, PlotPanel};
use crate::settings::{BottomTab, Settings, TimeAxis};
use crate::style;
use crate::tileserver::{self, Answer, TileWindow};
use crate::timefmt;
use crate::timeline::Timeline;
use crate::trackfile::{self, Contents, Format, Spacing, TrackFile};
use crate::tree;
#[cfg(any(target_arch = "wasm32", test))]
use crate::worker::NotOpened;
use crate::worker::{self, Done, Failure, Job, Kind, Opened, OpenedSet, Origin};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The commit CI built from, which the About dialog names beside the
/// version, so a page deployed between releases says which `main` it is.
const COMMIT: Option<&str> = option_env!("AFTERMISSION_COMMIT");

/// The About dialog's first line: the version, and the commit when CI
/// built it.
fn version_line(commit: Option<&str>) -> String {
    match commit {
        Some(commit) => format!("Aftermission {VERSION} ({commit})"),
        None => format!("Aftermission {VERSION}"),
    }
}

/// The export dialogs' button: a save dialog natively, a download in the
/// browser.
#[cfg(not(target_arch = "wasm32"))]
const SAVE_LABEL: &str = "Save as\u{2026}";
#[cfg(target_arch = "wasm32")]
const SAVE_LABEL: &str = "Download";

/// How an export's summary starts. Natively the file is in place when the
/// job ends; in the browser the page has handed it over, and whether the
/// browser saved it, or the user canceled a prompt for where, the page
/// cannot tell.
#[cfg(not(target_arch = "wasm32"))]
const DONE_VERB: &str = "Wrote";
#[cfg(target_arch = "wasm32")]
const DONE_VERB: &str = "Downloaded";

/// A log to open, waiting for its label to be painted before the scan
/// holds the page: the frame that arms it asks for a repaint, the next
/// counts down, the one after starts the job, so the label has been
/// presented when the page holds. It is presented twice when the arming
/// comes before the status line draws, as a menu item's or a pick's
/// does, and once when it comes after, as the start screen's button's
/// does. Frames are counted by egui's frame number, since a frame can
/// run the window several passes over, none of them presented.
#[cfg(any(target_arch = "wasm32", test))]
struct Armed {
    /// Frames still to paint before the scan starts.
    frames_left: u8,
    /// The frame the count last moved in.
    counted_frame: u64,
    pending: Pending,
}

/// What an armed scan opens.
#[cfg(any(target_arch = "wasm32", test))]
enum Pending {
    /// A file the browser read, and the letter it opens under.
    Bytes {
        name: String,
        bytes: Vec<u8>,
        letter: Letter,
        /// Its place among the files opening together, and how many they
        /// are; None for one alone.
        place: Option<(usize, usize)>,
    },
    /// A demo's flights, generated once the scan starts, so that too runs
    /// under the label rather than in the frame that asked for it.
    Demo(DemoSet),
}

#[cfg(any(target_arch = "wasm32", test))]
impl Pending {
    /// What the status line says while it waits and while it runs.
    fn label(&self) -> String {
        match self {
            Self::Bytes {
                name,
                bytes,
                letter,
                place,
            } => {
                let place = place.map_or_default(|(place, of)| format!(", {place} of {of}"));
                worker::indexing_label(name, Some(bytes.len() as u64)) + &letter.suffix() + &place
            }
            Self::Demo(set) => set.label().to_string(),
        }
    }

    /// The slot the scan opens into; a demo opens from A.
    fn slot(&self) -> Slot {
        match self {
            Self::Bytes { letter, .. } => letter.slot(),
            Self::Demo(_) => Slot::A,
        }
    }
}

/// The files the browser read together, opening one after another. The
/// page holds while a log is indexed, so each is armed by itself, with its
/// label painted first, and a log lands as soon as it is modeled: the logs
/// it replaces are freed before the next one's model is built.
///
/// While there is a queue a scan is armed or a job runs, so nothing else
/// opens or closes a log until it ends.
#[cfg(any(target_arch = "wasm32", test))]
#[derive(Debug)]
struct Queue {
    /// The files still to open, in order.
    files: VecDeque<ReadFile>,
    /// How many there were.
    total: usize,
    /// What the next one opens into: for a group that opens anew, A until
    /// one has opened.
    slot: Slot,
    opened: usize,
    failed: Vec<NotOpened>,
    /// How many more were chosen than there was room for.
    left: usize,
    via: Via,
}

/// What the page opens as it starts, as its address asks.
#[cfg(any(target_arch = "wasm32", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Startup {
    Nothing,
    /// The demo flight for `?demo`, the pair for `?compare` and the fleet
    /// for `?fleet`.
    Demo(DemoSet),
}

/// What only B logs, worked out once for a pair, by the ids of its two
/// logs ([`LoadedLog::id`] never repeats), and kept between frames:
/// owned, since the logs are reached through `Arc`s cloned each frame.
#[derive(Debug)]
struct OnlyInB {
    pair: (LogId, LogId),
    types: Vec<tree::OnlyType>,
}

/// What the user asks of the logs open in the row above the plot, applied
/// once the panels have drawn, so no frame draws half with one pair and
/// half with another.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PairAction {
    /// Compare the log at this place beside A.
    Pick(usize),
    /// Close the log compared.
    Close,
    /// Line every log up the worked-out way chosen, which the settings
    /// keep.
    Align(Align),
    /// An offset set by hand for the log compared, in seconds.
    ByHand(f64),
    /// Back from an offset set by hand to the one worked out.
    Reset,
    /// Review the log compared as A, and A in its place.
    Swap,
}

#[cfg(any(target_arch = "wasm32", test))]
impl std::fmt::Debug for Armed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Armed")
            .field("frames_left", &self.frames_left)
            .field("counted_frame", &self.counted_frame)
            .field("pending", &self.pending.label())
            .finish()
    }
}

/// A line in the menu bar: the last job's outcome, or why one could not
/// start.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Notice {
    text: String,
    error: bool,
}

/// The choices made before a CSV export.
#[derive(Debug, Default)]
struct CsvDialog {
    /// Only the time range the plot shows.
    visible_only: bool,
}

/// The choices made before a `.param` export.
#[derive(Debug, Default)]
struct ParamDialog {
    /// The values at boot rather than the last ones in the log.
    boot: bool,
}

/// The choices made before a track export.
#[derive(Debug)]
struct TrackDialog {
    format: Format,
    /// The track of every open log that has one, as the map shows them,
    /// rather than A's alone.
    every_log: bool,
    /// Only the time range the plot shows.
    visible_only: bool,
    /// About one point a second rather than every one.
    thinned: bool,
}

impl Default for TrackDialog {
    fn default() -> Self {
        Self {
            format: Format::default(),
            every_log: true,
            visible_only: false,
            thinned: false,
        }
    }
}

/// The choices made before a Parquet export.
#[cfg(feature = "parquet")]
#[derive(Debug, Default)]
struct ParquetDialog {
    /// One file per instance value of a type with instances.
    split: bool,
}

/// A panel beside the plot that a narrow window has no room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    /// The side panel, where fields are picked.
    Side,
    Map,
}

/// What the window has room for, by its width alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Room {
    /// Whatever the settings show.
    All,
    /// The plot and one pane beside it.
    Two,
    /// The plot or one pane, as on a phone.
    One,
}

impl Room {
    /// On the desktop a window is sized by the person, and so are its
    /// panels, so a narrow one keeps them all, down to a width where the
    /// side panel would leave no plot. Only a zoomed window gets there.
    fn of(platform: Platform, width: f32) -> Self {
        if one_pane(width) {
            Self::One
        } else if platform == Platform::Browser && width < SIDE_WIDTH + PLOT_WIDTH + MAP_WIDTH {
            Self::Two
        } else {
            Self::All
        }
    }
}

/// The pane beside the plot in [`Room::Two`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Beside {
    /// The first the settings show, the side panel before the map, since
    /// without it nothing can be picked to plot.
    #[default]
    FromSettings,
    /// What the person asked for this session, or neither.
    Asked(Option<Pane>),
}

/// Where a demo has the map in front of the pane that shows otherwise, by
/// how much room there is; with room for every panel the settings say. It
/// is apart from what the person asked for, which shows again once the
/// demo closes or another log opens as A. It ends where they pick a pane,
/// and everywhere when they put the map away from beside the plot.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct MapFirst {
    /// Beside the plot, in [`Room::Two`].
    beside: bool,
    /// Alone, in [`Room::One`].
    alone: bool,
}

impl MapFirst {
    /// As the demo `set` opens.
    fn of(set: DemoSet) -> Self {
        let first = set.map_first();
        Self {
            beside: first,
            alone: first,
        }
    }
}

/// Whether the window has the height for the events under the plot.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Height {
    #[default]
    Tall,
    /// Not even at the height their panel starts out with, as on a phone
    /// held sideways.
    Short,
}

impl Height {
    /// On the desktop the person sizes the window and its panels, so no
    /// window counts as short there.
    fn of(platform: Platform, height: f32) -> Self {
        if platform == Platform::Browser && height < SHORT_HEIGHT {
            Self::Short
        } else {
            Self::Tall
        }
    }
}

/// What a window too short for both shows of the plot and the events.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Turn {
    #[default]
    Plot,
    Events,
}

#[derive(Debug, Default)]
pub struct AftermissionApp {
    settings: Settings,
    /// The pane a window with room for two shows.
    beside: Beside,
    /// The pane that has the window in [`Room::One`]; the plot has it when
    /// none does. Apart from `beside`, so that a phone turned upright
    /// shows the plot and not the pane that was beside it.
    alone: Option<Pane>,
    /// Where the demo fleet has the map in front of what `beside` and
    /// `alone` have.
    map_first: MapFirst,
    /// The window's height, as [`Self::measure_height`] last took it in.
    height: Height,
    /// Whose turn it is in a short window.
    turn: Turn,
    /// A, the log under review. Shared with an export job that reads the
    /// whole log on a worker.
    log: Option<Arc<LoadedLog>>,
    /// The file A came from; None in the browser and for the demo.
    log_path: Option<PathBuf>,
    /// The logs open beside A, one of them compared with it.
    others: Others,
    /// What only B logs, which the side panel lists under A's types,
    /// kept for the pair it was worked out for.
    only_in_b: Option<OnlyInB>,
    /// The one job running: an open or an export.
    job: Option<Job>,
    /// Why the last open failed, until the next one starts, the log on
    /// screen is closed or the line above the plot is dismissed.
    error: Option<Failure>,
    /// Where the error scrolls to when next drawn: a new one to its start.
    error_scroll: Option<f32>,
    /// Until the next job starts.
    notice: Option<Notice>,
    /// The CSV export's confirmation window, while it is open.
    csv_dialog: Option<CsvDialog>,
    /// The `.param` export's confirmation window, while it is open.
    param_dialog: Option<ParamDialog>,
    /// The track export's confirmation window, while it is open.
    track_dialog: Option<TrackDialog>,
    /// The Parquet export's confirmation window, while it is open.
    #[cfg(feature = "parquet")]
    parquet_dialog: Option<ParquetDialog>,
    plot: PlotPanel,
    /// Whether the log plays; the playhead is the plot's.
    playback: Playback,
    map: MapPanel,
    events: EventsPanel,
    params: ParamsPanel,
    /// The side panel's type and field filter.
    filter: String,
    /// Whether the filter was in use last frame: the headers it unfolded
    /// fold again when it is cleared.
    filter_was_active: bool,
    about_open: bool,
    /// The window that names the map's tile server, while it is open.
    tile_window: Option<TileWindow>,
    /// A close was held while an export ran; the next one closes.
    close_held: bool,
    /// The files the browser hands the page, picked or dropped.
    #[cfg(any(target_arch = "wasm32", test))]
    picks: Picks,
    /// A log about to be indexed: one the browser read, or the demo.
    #[cfg(any(target_arch = "wasm32", test))]
    armed: Option<Armed>,
    /// The files read together that wait for their turn to be indexed.
    #[cfg(any(target_arch = "wasm32", test))]
    queue: Option<Queue>,
    /// The scopes of the window's `Ui` and the central panel's, as last
    /// drawn: a panel stores its state under the scope it is shown in.
    #[cfg(test)]
    scopes: Option<(egui::Id, egui::Id)>,
}

impl AftermissionApp {
    /// The app with its saved settings, opening `initial`, the logs the
    /// command line named, in the order they were typed.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Vec<PathBuf>) -> Self {
        let mut app = Self::with_settings(cc);
        app.open_paths(initial, &cc.egui_ctx);
        app
    }

    /// The app with its saved settings; the page has no command line,
    /// but its address can ask for one of the demos.
    #[cfg(target_arch = "wasm32")]
    pub fn new(cc: &eframe::CreationContext<'_>, startup: Startup) -> Self {
        let mut app = Self::with_settings(cc);
        match startup {
            Startup::Nothing => {}
            Startup::Demo(set) => app.arm(Pending::Demo(set), &cc.egui_ctx),
        }
        app
    }

    fn with_settings(cc: &eframe::CreationContext<'_>) -> Self {
        let app = Self {
            settings: Settings::load(cc.storage),
            ..Self::default()
        };
        // Our setting outranks the preference eframe restored with egui's memory.
        cc.egui_ctx.set_theme(app.settings.theme);
        crate::style::apply(&cc.egui_ctx);
        app
    }

    /// Start opening `paths`, in their order: the first that opens as A
    /// and the rest beside it. The logs on screen stay until the new ones
    /// are ready, and close when they land. Refused while a job runs.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, ctx: &Context) {
        self.start_open(paths, Slot::A, ctx);
    }

    /// Start opening `paths` beside A, in their order, to compare with it;
    /// the logs open stay. Refused while a job runs, without an A to
    /// compare them with, and when no more logs may open.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn compare_paths(&mut self, paths: Vec<PathBuf>, ctx: &Context) {
        if self.log.is_some() && !self.others.is_full() {
            self.start_open(paths, Slot::Beside, ctx);
        }
    }

    /// Start the job that opens `paths`, the first into `slot`. One alone
    /// is called by its name and its letter while it opens and when it
    /// fails; several are counted.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_open(&mut self, mut paths: Vec<PathBuf>, slot: Slot, ctx: &Context) {
        if paths.is_empty() || !self.may_start() {
            return;
        }
        self.job = Some(if paths.len() == 1 {
            Job::open(paths.remove(0), self.letter_for(slot), ctx.clone())
        } else {
            let room = match slot {
                Slot::A => MAX_LOGS,
                Slot::Beside => self.others.room(),
            };
            Job::open_set(paths, slot, room, ctx.clone())
        });
    }

    /// The letter of the log an open into `slot` fills.
    fn letter_for(&self, slot: Slot) -> Letter {
        match slot {
            Slot::A => Letter::A,
            Slot::Beside => self.others.next_letter(),
        }
    }

    /// Whether an open may start: not while a job runs or a scan is
    /// armed, which [`Self::busy`] says with a notice. One that may
    /// clears the last open's error.
    fn may_start(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        self.error = None;
        true
    }

    /// Start opening the demo `set`: natively as a job, so the window
    /// never waits for it; in the browser armed like a picked file, so
    /// its label paints before the page holds. Refused while a job runs.
    fn open_demo(&mut self, set: DemoSet, ctx: &Context) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.may_start() {
            self.job = Some(Job::open_demo(set, ctx.clone()));
        }
        #[cfg(target_arch = "wasm32")]
        self.arm(Pending::Demo(set), ctx);
    }

    /// Close the log compared with A, as the button above the plot and
    /// File > Close B do; one of the others, if any, is compared next. Not
    /// while a job runs or a file is read, as none opens then either.
    fn close_compared(&mut self, ctx: &Context) {
        if self.pair_busy().is_some() {
            return;
        }
        let Some(a) = &self.log else {
            return;
        };
        if let Some(closed) = self.others.close_compared(a, self.settings.align) {
            tracing::info!(name = %closed.log.name, "a log beside A closed");
            self.b_changed(Fit::Always);
            self.retitle(ctx);
        }
    }

    /// Close every log but A, as File > Close the others does, and no more
    /// while a job runs than [`Self::close_compared`] does.
    fn close_others(&mut self, ctx: &Context) {
        if self.pair_busy().is_none() && self.others.close_all() {
            tracing::info!("the logs beside A closed");
            self.b_changed(Fit::Always);
            self.retitle(ctx);
        }
    }

    /// Compare the log at `place` beside A, open already, with it. The
    /// person flips from one log to the next, so the screen stays as it
    /// is: the map's view, the series and what the legend hides. It waits
    /// for no job, since nothing opens or closes.
    fn pick(&mut self, place: usize, ctx: &Context) {
        if self.others.pick(place)
            && let Some(b) = self.plot_b()
        {
            self.plot.pick_b(b);
            self.retitle(ctx);
        }
    }

    /// Close the log, and the others with it, as File > Close does: the
    /// window is back at the start screen, and what the logs held in memory
    /// is free, the samples on the plot included. The series stay picked
    /// for the next log, unless they are the demo's own. Not while a job
    /// runs or a file is read: an export reads the log, and one on its way
    /// to be compared would land beside no A.
    fn close(&mut self, ctx: &Context) {
        if self.pair_busy().is_some() || self.log.take().is_none() {
            return;
        }
        tracing::info!("log closed");
        self.log_path = None;
        self.others.close_all();
        self.only_in_b = None;
        self.start_over();
        self.map_first = MapFirst::default();
        self.plot.unload();
        self.sync_timeline();
        // an error beside a log was about one beside it, or one that did
        // not open in its place; with the log closed it explains nothing
        self.error = None;
        self.retitle(ctx);
    }

    /// What follows a log's arrival beside A or its departure, which sets
    /// up afresh the pair compared: each series takes B's side or loses it,
    /// the map's view takes in the tracks there are now, as `fit` says, and
    /// the list of what only B logs is worked out anew for the pair, or
    /// goes.
    fn b_changed(&mut self, fit: Fit) {
        self.sync_b();
        self.map.refit(fit);
        self.only_in_b = None;
    }

    /// Seek to a time of the log `id`, on its own clock: A's as it is, and
    /// another's moved onto A's clock by its offset. What a click on a
    /// track or on an event asks.
    fn seek_to(&mut self, id: LogId, time: f64) {
        let time = if self.log.as_ref().is_some_and(|a| a.id == id) {
            time
        } else {
            let other = self.others.iter().find(|other| other.log.id == id);
            let Some(other) = other else {
                return;
            };
            time + other.offset()
        };
        self.plot.seek(time);
    }

    /// Give the plot B and its offset as they are now, so the readout it
    /// refreshes before it draws reads them, and the time the logs cover,
    /// which any of the offsets changes.
    fn sync_b(&mut self) {
        self.sync_timeline();
        let b = self.plot_b();
        self.plot.set_b(b);
    }

    /// Give the plot the time the open logs cover now, which holds the
    /// playhead to it.
    fn sync_timeline(&mut self) {
        let timeline = self.timeline();
        self.plot.set_timeline(timeline);
    }

    /// The time the open logs cover, on A's clock.
    fn timeline(&self) -> Timeline {
        let others = self
            .others
            .iter()
            .filter_map(|other| other.log.time_range_moved(other.offset()));
        let a = self.log.as_ref().and_then(|log| log.time_range());
        Timeline::new(a, others)
    }

    /// The log compared with A, as the plot holds it.
    fn plot_b(&self) -> Option<PlotB> {
        self.others.compared().map(|b| PlotB {
            log: Arc::clone(&b.log),
            offset: b.offset(),
            letter: self.others.letter(),
        })
    }

    /// Do what the row above the plot asked, once the panels have drawn.
    fn apply(&mut self, action: PairAction, ctx: &Context) {
        match action {
            PairAction::Pick(place) => self.pick(place, ctx),
            PairAction::Close => self.close_compared(ctx),
            PairAction::Swap => self.swap(ctx),
            PairAction::Align(chosen) => {
                self.settings.align = chosen;
                if let Some(a) = &self.log {
                    self.others.line_up(a, chosen);
                }
                self.sync_b();
            }
            // a typed inf or NaN is no offset: the field shows the last one
            PairAction::ByHand(offset) if !offset.is_finite() => {}
            PairAction::ByHand(offset) => {
                if let Some(b) = self.others.compared_mut() {
                    b.by_hand = Some(offset);
                }
                self.sync_b();
            }
            PairAction::Reset => {
                if let Some(b) = self.others.compared_mut() {
                    b.by_hand = None;
                }
                self.sync_b();
            }
        }
    }

    /// Why no log may open beside A or close now, for the items that wait:
    /// while a job runs or a file is being read, one could land under a
    /// letter that changed meaning under it. None when one may.
    fn pair_busy(&self) -> Option<&'static str> {
        #[cfg(any(target_arch = "wasm32", test))]
        let reading = self.picks.reading().map_or(0, |(names, _)| names.len());
        #[cfg(not(any(target_arch = "wasm32", test)))]
        let reading = 0;
        if self.running().is_some() {
            return Some(WAIT_JOB);
        }
        match reading {
            0 => None,
            1 => Some("Wait for the file being read"),
            _ => Some("Wait for the files being read"),
        }
    }

    /// What to call each open log, A first and the others in order: its
    /// file's name, with its folder where two share one.
    fn names(&self) -> Vec<String> {
        let a = self
            .log
            .iter()
            .map(|log| (log.name.as_str(), self.log_path.as_deref()));
        let others = self
            .others
            .iter()
            .map(|other| (other.log.name.as_str(), other.path.as_deref()));
        others::names(&a.chain(others).collect::<Vec<_>>())
    }

    /// The window's title: the logs open, or the app's name alone once
    /// they are closed.
    fn title(&self) -> String {
        let names = self.names();
        let Some((a, others)) = names.split_first() else {
            return APP_NAME.into();
        };
        let compared = others.get(self.others.compared_place());
        window_title(
            a,
            compared.map(String::as_str),
            others.len().saturating_sub(1),
        )
    }

    /// Name the window after what is open.
    fn retitle(&self, ctx: &Context) {
        set_title(ctx, &self.title());
    }

    /// Arm a scan: the job starts two frames on, its label shown from
    /// this frame or the next; see [`Armed`]. Refused while a job runs or
    /// a scan is armed, as an open by path is. A scan for A drops any
    /// file the browser is still reading: it is the newer choice, as a
    /// newer pick is, and one to compare would land beside the wrong A.
    #[cfg(any(target_arch = "wasm32", test))]
    fn arm(&mut self, pending: Pending, ctx: &Context) {
        if !self.may_start() {
            return;
        }
        if pending.slot() == Slot::A {
            self.picks.drop_reading();
        }
        self.arm_now(pending, ctx);
    }

    /// Arm a scan that may start: what [`Self::arm`] does once it has
    /// looked, and the queue for each of its files.
    #[cfg(any(target_arch = "wasm32", test))]
    fn arm_now(&mut self, pending: Pending, ctx: &Context) {
        self.armed = Some(Armed {
            frames_left: 2,
            counted_frame: ctx.cumulative_frame_nr(),
            pending,
        });
        ctx.request_repaint();
    }

    /// One job at a time: while one runs, the next is refused with a
    /// notice beside the spinner, not queued; the notice goes when the job
    /// does. A job that may start clears the last notice.
    fn busy(&mut self) -> bool {
        if let Some(label) = self.running() {
            // the files of a queue go by while the notice stays
            #[cfg(any(target_arch = "wasm32", test))]
            let label = match &self.queue {
                Some(queue) if queue.total > 1 => format!("Indexing {} logs", queue.total),
                _ => label,
            };
            // a held close keeps its warning, which the refusal would hide
            if !self.close_held {
                self.notice = Some(Notice {
                    text: format!("Still busy: {label}\u{2026}"),
                    error: false,
                });
            }
            return true;
        }
        self.notice = None;
        false
    }

    /// The label of the work under way, a job's or an armed scan's, which
    /// the status line shows and the next job waits on.
    fn running(&self) -> Option<String> {
        if let Some(job) = &self.job {
            return Some(job.label.clone());
        }
        #[cfg(any(target_arch = "wasm32", test))]
        if let Some(armed) = &self.armed {
            return Some(armed.pending.label());
        }
        None
    }

    /// Act on what a pick or a drop came to: open the files read, or say
    /// why there are none.
    #[cfg(any(target_arch = "wasm32", test))]
    fn poll_picks(&mut self, ctx: &Context) {
        // a choice made while a job runs is refused as a drop is, before
        // any of it is read
        let choices = if self.running().is_some() {
            Choices::Refused
        } else {
            Choices::Taken
        };
        let Some(outcome) = self.picks.poll(choices) else {
            return;
        };
        // one outcome a frame: another message may wait behind this one,
        // and the repaint its sender asked for was spent on this frame. A
        // message shown usually asks egui for a frame anyway; this does not
        // rely on the screen changing.
        ctx.request_repaint();
        match outcome {
            Outcome::Files { group, slot } => self.open_group(group, slot, ctx),
            Outcome::Late => {
                self.busy();
            }
            Outcome::Refused { slot } => {
                let what = match slot {
                    Slot::A => String::new(),
                    Slot::Beside => format!(" for {}", self.others.next_letter()),
                };
                self.fail(
                    format!("The browser did not open the file chooser{what}. Try again.").into(),
                );
            }
        }
    }

    /// Open the files the browser read together, the first that opens into
    /// `slot`. One alone is called by its name and its letter while it
    /// opens and when it fails; several are counted, as on the desktop.
    #[cfg(any(target_arch = "wasm32", test))]
    fn open_group(&mut self, group: Group, slot: Slot, ctx: &Context) {
        let Group {
            mut files,
            mut left,
            via,
        } = group;
        // there may be less room than when the chooser opened
        let room = match slot {
            Slot::A => MAX_LOGS,
            Slot::Beside => self.others.room(),
        };
        let alone = files.len() == 1 && left == 0;
        if room == 0 {
            let what = match files.as_slice() {
                [file] if alone => file.name.clone(),
                _ => format!("{} files", files.len() + left),
            };
            self.fail(format!("{what} did not open. {}", full_text()).into());
            return;
        }
        if alone && let Some(ReadFile { name, bytes }) = files.pop() {
            let letter = self.letter_for(slot);
            match bytes {
                Some(bytes) => self.arm(
                    Pending::Bytes {
                        name,
                        bytes,
                        letter,
                        place: None,
                    },
                    ctx,
                ),
                None => self.fail(letter.error(&unreadable(&name, via)).into()),
            }
            return;
        }
        if !self.may_start() {
            return;
        }
        left += files.len().saturating_sub(room);
        files.truncate(room);
        self.queue = Some(Queue {
            total: files.len(),
            files: files.into(),
            slot,
            opened: 0,
            failed: Vec::new(),
            left,
            via,
        });
        self.open_next(ctx);
    }

    /// Arm the next of the files opening one after another, or end the
    /// queue and say what did not open. The one before has landed in this
    /// same step, so nothing else can start in between.
    #[cfg(any(target_arch = "wasm32", test))]
    fn open_next(&mut self, ctx: &Context) {
        while let Some(queue) = &mut self.queue {
            let Some(ReadFile { name, bytes }) = queue.files.pop_front() else {
                let trouble = worker::trouble(queue.opened, &queue.failed);
                // some that were read may have failed, and the logs open
                // be fewer than the most
                let unread = (queue.left > 0).then(|| {
                    if self.others.is_full() {
                        unread_text(queue.left)
                    } else {
                        cut_text(queue.left, queue.total)
                    }
                });
                self.queue = None;
                // a refusal made while they opened is over with them
                self.notice = None;
                self.report(trouble, unread);
                return;
            };
            let Some(bytes) = bytes else {
                let why = unreadable(&name, queue.via).into();
                queue.failed.push(NotOpened { name, why });
                continue;
            };
            let place = (queue.total - queue.files.len(), queue.total);
            let slot = queue.slot;
            let pending = Pending::Bytes {
                name,
                bytes,
                letter: self.letter_for(slot),
                place: (place.1 > 1).then_some(place),
            };
            self.arm_now(pending, ctx);
            return;
        }
    }

    /// Take in what came of the queue's file `name`, and go on to the next.
    /// The first log of the group beside A is the one compared, as when
    /// they land together. One after it leaves the screen as it is, and the
    /// compared log too, which the person may have picked meanwhile. Two
    /// things can still change: the compared log's offset, since a log that
    /// lands can move any other, and the map's view, which takes in the new
    /// track unless the map was moved.
    #[cfg(any(target_arch = "wasm32", test))]
    fn land_queued(&mut self, name: String, result: Result<Done, Failure>, ctx: &Context) {
        let Some(queue) = &mut self.queue else {
            return;
        };
        match result {
            Ok(Done::Opened(mut set)) => {
                // each job reads one file
                if let Some(opened) = set.logs.pop() {
                    let slot = std::mem::replace(&mut queue.slot, Slot::Beside);
                    let first = queue.opened == 0 || self.others.is_empty();
                    // the first to land fits the map; the person may have
                    // moved it by the time another does
                    let fit = if queue.opened == 0 {
                        Fit::Always
                    } else {
                        Fit::IfUnmoved
                    };
                    queue.opened += 1;
                    if slot == Slot::A {
                        self.land_a(opened);
                    } else if first {
                        self.land_beside(std::iter::once(opened), fit);
                    } else {
                        let compared = self.others.compared_place();
                        self.add_beside(opened);
                        self.others.pick(compared);
                        self.sync_b();
                        self.map.refit(fit);
                    }
                }
            }
            // an open exports nothing
            Ok(Done::Exported { .. }) => {}
            Err(why) => {
                tracing::warn!(%why, "cannot open one of the logs");
                queue.failed.push(NotOpened { name, why });
            }
        }
        self.retitle(ctx);
        self.open_next(ctx);
    }

    /// Count the armed scan down and start it once its label has been
    /// painted; see [`Armed`].
    #[cfg(any(target_arch = "wasm32", test))]
    fn tick_armed(&mut self, ctx: &Context) {
        let Some(armed) = &mut self.armed else {
            return;
        };
        let frame = ctx.cumulative_frame_nr();
        if frame == armed.counted_frame {
            // another pass of the frame already counted
            ctx.request_repaint();
            return;
        }
        armed.counted_frame = frame;
        if armed.frames_left > 1 {
            armed.frames_left -= 1;
            ctx.request_repaint();
            return;
        }
        let Some(Armed { pending, .. }) = self.armed.take() else {
            return;
        };
        let label = pending.label();
        self.job = Some(match pending {
            Pending::Bytes {
                name,
                bytes,
                letter,
                ..
            } => Job::open_bytes(name, bytes, letter.slot(), label, ctx.clone()),
            Pending::Demo(set) => Job::open_demo(set, ctx.clone()),
        });
    }

    /// Whether to hold a request to close the window. Ending the process
    /// while an export writes would leave its Parquet folder unfinished, or
    /// the `.tmp` file of any other export beside its target and the target
    /// not written, so the first request is held with a notice; a second
    /// closes anyway, so an export that never ends cannot keep the window
    /// open. Opening a log writes nothing and never holds it.
    fn hold_close(&mut self) -> bool {
        let Some(job) = &self.job else {
            return false;
        };
        if job.kind != Kind::Export || self.close_held {
            return false;
        }
        self.close_held = true;
        self.notice = Some(Notice {
            text: format!("{}\u{2026} Close again to quit anyway", job.label),
            error: true,
        });
        true
    }

    /// Why the last open failed, for tests.
    #[cfg(test)]
    fn error_text(&self) -> Option<&str> {
        self.error.as_ref().map(|failure| failure.text.as_str())
    }

    /// The loaded log, for tests.
    #[cfg(test)]
    pub(crate) fn log(&self) -> Option<&LoadedLog> {
        self.log.as_deref()
    }

    /// The log compared with A, for tests.
    #[cfg(test)]
    pub(crate) fn log_b(&self) -> Option<&LoadedLog> {
        self.others.compared().map(|b| &*b.log)
    }

    #[cfg(test)]
    pub(crate) fn plot(&self) -> &PlotPanel {
        &self.plot
    }

    /// Put `key` on the plot, as a click in the tree does; for tests.
    #[cfg(test)]
    pub(crate) fn toggle_series(&mut self, key: crate::model::SeriesKey) {
        if let Some(log) = &self.log {
            self.plot.toggle(key, log);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_filter(&mut self, filter: &str) {
        self.filter = filter.to_string();
    }

    #[cfg(test)]
    pub(crate) fn params_mut(&mut self) -> &mut ParamsPanel {
        &mut self.params
    }

    #[cfg(test)]
    pub(crate) fn events_mut(&mut self) -> &mut EventsPanel {
        &mut self.events
    }

    /// Take the result of a finished job.
    pub fn poll(&mut self, ctx: &Context) {
        let Some(job) = &mut self.job else {
            return;
        };
        let Some(result) = job.poll() else {
            return;
        };
        #[cfg(any(target_arch = "wasm32", test))]
        if self.queue.is_some() {
            let name = std::mem::take(&mut job.subject);
            self.job = None;
            self.land_queued(name, result, ctx);
            return;
        }
        let kind = job.kind;
        self.job = None;
        // the next close during another export is held again
        self.close_held = false;
        // a refusal made while the job ran is over with it
        self.notice = None;
        match result {
            Ok(Done::Opened(set)) => {
                let slot = match kind {
                    Kind::Open(slot) => slot,
                    // an export opens none
                    Kind::Export => Slot::A,
                };
                self.land(set, slot);
                self.retitle(ctx);
            }
            Ok(Done::Exported { path, summary }) => {
                tracing::info!(%summary, "export done");
                // a folder that took a file is where the next dialog opens
                if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    self.settings.export_dir = Some(dir.to_path_buf());
                }
                self.notice = Some(Notice {
                    text: summary,
                    error: false,
                });
            }
            Err(failure) => match kind {
                // the logs on screen stay as they were
                Kind::Open(slot) => {
                    tracing::warn!(%failure, ?slot, "cannot open the log");
                    let text = self.letter_for(slot).error(&failure.text);
                    self.fail(Failure { text, ..failure });
                }
                Kind::Export => {
                    tracing::warn!(%failure, "the export failed");
                    self.notice = Some(Notice {
                        text: failure.text,
                        error: true,
                    });
                }
            },
        }
    }

    /// Show `failure` as why the last open failed.
    fn fail(&mut self, failure: Failure) {
        self.error = Some(failure);
        self.error_scroll = Some(0.0);
    }

    /// Take in what a job opened: the first log into `slot` and the rest
    /// beside A, and say which files did not open and how many were left.
    /// When none opened, the logs on screen stay as they were.
    fn land(&mut self, set: OpenedSet, slot: Slot) {
        // a job reads on until as many logs are open as may be
        let unread = (set.unread > 0).then(|| unread_text(set.unread));
        self.report(set.trouble(), unread);
        // only a log that opened from a file is worth offering again: the
        // browser's have no path, and the demo needs none
        let paths: Vec<PathBuf> = set.logs.iter().filter_map(|o| o.path.clone()).collect();
        let mut logs = set.logs.into_iter();
        if slot == Slot::A
            && let Some(a) = logs.next()
        {
            self.land_a(a);
        }
        self.land_beside(logs, Fit::Always);
        self.settings.remember_together(&paths);
    }

    /// Say which of the files opened together did not open, as `trouble`
    /// has it, and which were left unread, as `unread` does.
    fn report(&mut self, trouble: Option<Failure>, unread: Option<String>) {
        if let Some(failure) = trouble {
            tracing::warn!(%failure, "not every file opened");
            self.fail(failure);
        }
        if let Some(text) = unread {
            self.notice = Some(Notice { text, error: false });
        }
    }

    /// A new A, opened: every panel starts over on it, and the others
    /// close, so the logs open were chosen together. A demo fills an empty
    /// plot with its default picks, which the next log drops again, another
    /// demo's as well as the person's own, and the fleet puts the map in
    /// front where there is no room for every panel.
    fn land_a(&mut self, Opened { origin, path, log }: Opened) {
        tracing::info!(name = %log.name, records = log.records(), "log opened");
        self.start_over();
        self.plot.drop_default();
        self.plot.reload(&log);
        self.map_first = match origin {
            Origin::Demo(set) => {
                self.plot.pick_default(set.picks(), &log);
                MapFirst::of(set)
            }
            Origin::Person => MapFirst::default(),
        };
        self.log = Some(Arc::from(log));
        self.log_path = path;
        self.others.close_all();
        self.only_in_b = None;
        self.sync_timeline();
    }

    /// Every panel but the plot starts over on a new A: playback pauses,
    /// the map fits the tracks again, the parameters forget what they held,
    /// and an export set up before goes. The events list sees by itself
    /// that the logs it lists are others. Which panels show stays, since
    /// the new A may be a log that was open beside the last.
    fn start_over(&mut self) {
        // the log that played is gone
        self.playback.pause();
        self.map.reload();
        self.params.reload();
        // an export set up on the log before would write the wrong one
        self.csv_dialog = None;
        self.param_dialog = None;
        self.track_dialog = None;
        #[cfg(feature = "parquet")]
        self.parquet_dialog.take();
    }

    /// Logs opened beside A: the first of them is the one compared from
    /// here on, and the others stay open. The playhead, the plot's view and
    /// the series stay as they were, and each series takes the compared
    /// log's side. The map fits the tracks as `fit` says.
    fn land_beside(&mut self, logs: impl Iterator<Item = Opened>, fit: Fit) {
        let first = self.others.len();
        for opened in logs {
            self.add_beside(opened);
        }
        if self.others.len() > first {
            self.others.pick(first);
            self.b_changed(fit);
        }
    }

    /// Put a log at the end of those beside A, all of them lined up with it
    /// the way the settings keep. That can move any of them, and the log
    /// compared is another: the caller settles which it is, and gives the
    /// plot what it comes to.
    fn add_beside(&mut self, Opened { path, log, .. }: Opened) {
        let Some(a) = self.log.as_ref().filter(|_| !self.others.is_full()) else {
            // nothing opens one without an A to compare it with, nor past
            // the most there may be
            tracing::warn!(name = %log.name, "no place beside A for a log; dropped");
            return;
        };
        tracing::info!(name = %log.name, records = log.records(), "a log opened beside A");
        self.others
            .add(a, Arc::from(log), path, self.settings.align);
        self.events.opened(self.others.len() + 1);
    }

    /// Review the log compared as A, and A in its place, as the row's Swap
    /// and Make A do. The other panels start over on the new A, as on any
    /// new A; the plot keeps its series and its moment in view. Every log
    /// is lined up with the new A, an offset set by hand kept, so a second
    /// swap undoes the first. Not while a job runs or a file is read, as no
    /// log opens or closes then either.
    fn swap(&mut self, ctx: &Context) {
        if self.pair_busy().is_some() || self.others.is_empty() {
            return;
        }
        let Some(a) = &mut self.log else {
            return;
        };
        self.others
            .exchange(a, &mut self.log_path, self.settings.align);
        let a = Arc::clone(a);
        tracing::info!(a = %a.name, "the log compared is A now");
        self.start_over();
        let timeline = self.timeline();
        if let Some(b) = self.plot_b() {
            self.plot.swap(&a, b, timeline);
        }
        self.retitle(ctx);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn handle_drop(&mut self, ctx: &Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        self.open_paths(order::by_name(dropped), ctx);
    }

    /// A drop in the browser is files to read, not paths: together they
    /// become a numbered pick for A, read in the background. Refused while
    /// a job runs, before any is read.
    #[cfg(target_arch = "wasm32")]
    fn handle_drop(&mut self, ctx: &Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() && !self.busy() {
            let (pick, tx) = self.picks.start(Slot::A, MAX_LOGS);
            crate::picks::read_dropped(pick, dropped, &tx, ctx);
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if self.open_key(ctx) {
            self.open_dialog(ctx);
        }
        if self.close_key(Platform::HERE, ctx) {
            self.close(ctx);
        }
        self.transport_keys(ctx);
    }

    /// Whether Ctrl+O asks for the open dialog: pressed, and no job runs,
    /// as File > Open waits, since a job on a large log runs for minutes
    /// and a choice refused after its dialog is lost. The key is taken
    /// either way.
    fn open_key(&self, ctx: &Context) -> bool {
        ctx.input_mut(|i| i.consume_shortcut(&OPEN_SHORTCUT)) && self.running().is_none()
    }

    /// Whether Ctrl+W asks to close the log, which [`Self::close`] may
    /// still refuse. Not in a text field, where the key deletes a word,
    /// nor under an export's window, the tile server's or About, which the
    /// key would seem to be for. In the browser it closes the tab, so there
    /// it is not the app's.
    fn close_key(&self, platform: Platform, ctx: &Context) -> bool {
        platform == Platform::Desktop
            && !self.exporting()
            && !self.about_open
            && self.tile_window.is_none()
            && !ctx.text_edit_focused()
            && ctx.input_mut(|i| i.consume_shortcut(&CLOSE_SHORTCUT))
    }

    /// Space plays and pauses, Left and Right step a second back and
    /// forward, ten with Shift, and `[` and `]` step the speed down and
    /// up, while no widget has the keyboard. egui gives it only to a text
    /// field that is clicked and to a widget reached with Tab, which take
    /// Space and the arrows as their own: a focused Play button plays by
    /// Space as its click. Not under an export's window either, where
    /// playback holds still.
    fn transport_keys(&mut self, ctx: &Context) {
        use egui::{Key, Modifiers};

        if self.plot.timeline().is_empty() || self.exporting() || ctx.egui_wants_keyboard_input() {
            return;
        }
        // Shift first: a key asked for without it matches with it too
        let step = |i: &mut egui::InputState, key| {
            if i.consume_key(Modifiers::SHIFT, key) {
                10.0
            } else if i.consume_key(Modifiers::NONE, key) {
                1.0
            } else {
                0.0
            }
        };
        let (toggle, back, on, slower, faster) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Space),
                step(i, Key::ArrowLeft),
                step(i, Key::ArrowRight),
                i.consume_key(Modifiers::NONE, Key::OpenBracket),
                i.consume_key(Modifiers::NONE, Key::CloseBracket),
            )
        });
        if toggle {
            self.toggle_playback();
        }
        if back + on != 0.0 {
            self.step_playhead(on - back);
        }
        if slower {
            self.settings.speed = self.settings.speed.slower();
        }
        if faster {
            self.settings.speed = self.settings.speed.faster();
        }
    }

    /// Whether an export's window is open. Playback holds still under
    /// it, so the time range in view that the CSV and track exports offer
    /// stays the one the user saw.
    fn exporting(&self) -> bool {
        #[cfg(feature = "parquet")]
        let parquet = self.parquet_dialog.is_some();
        #[cfg(not(feature = "parquet"))]
        let parquet = false;
        self.csv_dialog.is_some()
            || self.param_dialog.is_some()
            || self.track_dialog.is_some()
            || parquet
    }

    /// Play or pause. Play goes on from the playhead, or starts at A's
    /// first time when nothing has been played or sought yet, or when
    /// playing last ran to the end. Nothing without a log or a timed
    /// record in A.
    fn toggle_playback(&mut self) {
        let Some(from) = self.plot.timeline().play_from(self.plot.playhead()) else {
            return;
        };
        if self.playback.is_playing() {
            self.playback.pause();
            return;
        }
        if self.plot.playhead() != Some(from) {
            self.plot.seek(from);
        }
        self.playback.play();
    }

    /// Where the playhead is, or A's first time when it has not moved yet;
    /// None without a timeline.
    fn playhead_or_start(&self) -> Option<f64> {
        self.plot
            .playhead()
            .or_else(|| self.plot.timeline().start())
    }

    /// Move the playhead `seconds` forward, or back when negative, within
    /// the time the logs cover and over a gap in it, playing or paused;
    /// from A's first time when it has not moved yet.
    fn step_playhead(&mut self, seconds: f64) {
        let timeline = self.plot.timeline();
        let to = self
            .playhead_or_start()
            .and_then(|from| timeline.time(timeline.place(from) + seconds));
        if let Some(to) = to {
            self.plot.seek(to);
        }
    }

    /// While playing, move the playhead by the time since the last frame,
    /// straight over a gap no log covers, and ask for the next one; under
    /// an export's window, pause.
    fn advance_playback(&mut self, ctx: &Context) {
        if !self.playback.is_playing() {
            return;
        }
        let timeline = self.plot.timeline();
        let playhead = self
            .plot
            .playhead()
            .filter(|_| !timeline.is_empty() && !self.exporting());
        let Some(playhead) = playhead else {
            self.playback.pause();
            return;
        };
        let now = ctx.input(|i| i.time);
        let frame = ctx.cumulative_frame_nr();
        let step = self.playback.advance(
            self.settings.speed,
            now,
            frame,
            timeline.place(playhead),
            &(0.0..=timeline.length()),
        );
        if let Some(Step::Moved(place) | Step::Ended(place)) = step
            && let Some(time) = timeline.time(place)
        {
            self.plot.play_to(time);
        }
        if self.playback.is_playing() {
            ctx.request_repaint();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_dialog(&mut self, ctx: &Context) {
        let paths = choose_logs(rfd::FileDialog::new());
        self.open_paths(paths, ctx);
    }

    /// The browser's file chooser, as a numbered pick; what it yields
    /// arrives through [`Self::poll_picks`].
    #[cfg(target_arch = "wasm32")]
    fn open_dialog(&mut self, ctx: &Context) {
        let (pick, tx) = self.picks.start(Slot::A, MAX_LOGS);
        crate::picks::pick_files(pick, &tx, ctx);
    }

    /// Ask for the logs to open beside A.
    #[cfg(not(target_arch = "wasm32"))]
    fn compare_dialog(&mut self, ctx: &Context) {
        let paths = choose_logs(rfd::FileDialog::new().set_title("Compare with"));
        self.compare_paths(paths, ctx);
    }

    /// The browser's file chooser for them, as a numbered pick.
    #[cfg(target_arch = "wasm32")]
    fn compare_dialog(&mut self, ctx: &Context) {
        let (pick, tx) = self.picks.start(Slot::Beside, self.others.room());
        crate::picks::pick_files(pick, &tx, ctx);
    }

    /// Whether `pane` shows, where there is `room`.
    fn pane_shown(&self, pane: Pane, room: Room) -> bool {
        let settings = &self.settings;
        match room {
            Room::All => match pane {
                Pane::Side => settings.side_panel,
                Pane::Map => settings.show_map,
            },
            Room::Two if self.map_first.beside => pane == Pane::Map,
            Room::Two => match self.beside {
                Beside::Asked(asked) => asked == Some(pane),
                Beside::FromSettings => match pane {
                    Pane::Side => settings.side_panel,
                    Pane::Map => settings.show_map && !settings.side_panel,
                },
            },
            Room::One => self.has_window() == Some(pane),
        }
    }

    /// The pane that has the window in [`Room::One`], None for the plot.
    fn has_window(&self) -> Option<Pane> {
        if self.map_first.alone {
            Some(Pane::Map)
        } else {
            self.alone
        }
    }

    /// Show `pane` or put it away, as the person asks. With room for all,
    /// that is a choice to save. With less, the panes take turns, and
    /// which one shows is a way around the window: the settings keep what
    /// the person chose for a wide one, and the choice outlasts the demo
    /// that put the map first.
    fn set_pane(&mut self, pane: Pane, shown: bool, room: Room) {
        let asked = shown.then_some(pane);
        // a map put away from beside the plot is not wanted, however the
        // window is turned; one that had the window made way for the plot
        if pane == Pane::Map && !shown && room != Room::One {
            self.map_first = MapFirst::default();
        }
        match room {
            Room::All => match pane {
                Pane::Side => self.settings.side_panel = shown,
                Pane::Map => self.settings.show_map = shown,
            },
            Room::Two => {
                self.beside = Beside::Asked(asked);
                self.map_first.beside = false;
            }
            Room::One => {
                self.alone = asked;
                self.map_first.alone = false;
                self.turn = Turn::Plot;
            }
        }
    }

    /// Whether the events and parameters show, where there is `room`: under
    /// the plot, or in a short window in its place.
    fn events_shown(&self, room: Room) -> bool {
        match self.height {
            Height::Tall => self.settings.show_bottom,
            Height::Short => {
                self.turn == Turn::Events && (room != Room::One || self.has_window().is_none())
            }
        }
    }

    /// Show the events and parameters or put them away, as the person asks.
    /// In a short window they take turns with the plot, which the settings
    /// do not keep, as in [`Self::set_pane`].
    fn set_events(&mut self, shown: bool, room: Room) {
        match self.height {
            Height::Tall => self.settings.show_bottom = shown,
            Height::Short => {
                self.turn = if shown { Turn::Events } else { Turn::Plot };
                if room == Room::One {
                    self.alone = None;
                    self.map_first.alone = false;
                }
            }
        }
    }

    /// Take in the window's height. While a text field has the focus the
    /// last answer stands: some phones make the page shorter by the
    /// keyboard they show for it, and the field would go with the events it
    /// filters.
    fn measure_height(&mut self, platform: Platform, ctx: &Context) {
        if !ctx.text_edit_focused() {
            self.height = Height::of(platform, ctx.content_rect().height());
        }
    }

    /// In a window too narrow or too short for every panel, a button beside
    /// the menus for each that takes turns, in sight where the View menu's
    /// items are not.
    fn pane_buttons(&mut self, ui: &mut egui::Ui, room: Room) {
        let panes = [
            (Pane::Side, FIELDS_LABEL, "Show or hide the side panel"),
            (Pane::Map, "Map", "Show or hide the map"),
        ];
        for (pane, name, hint) in panes.into_iter().filter(|_| room != Room::All) {
            let shown = self.pane_shown(pane, room);
            if ui
                .selectable_label(shown, name)
                .on_hover_text(hint)
                .clicked()
            {
                self.set_pane(pane, !shown, room);
            }
        }
        if self.height == Height::Short {
            let shown = self.events_shown(room);
            if ui
                .selectable_label(shown, EVENTS_LABEL)
                .on_hover_text("Show the events and parameters or the plot")
                .clicked()
            {
                self.set_events(!shown, room);
            }
        }
    }

    /// The whole window.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.show_on(Platform::HERE, ui);
    }

    /// The whole window, with the panes it has room for on `platform`.
    fn show_on(&mut self, platform: Platform, ui: &mut egui::Ui) {
        #[cfg(test)]
        let window_scope = ui.scope_id();
        let ctx = ui.ctx().clone();
        // A context the app did not make, as a test's, gets the sizes and
        // colors here, this frame included.
        if !crate::style::is_applied(ui.style()) {
            crate::style::apply(&ctx);
            ui.set_style(ctx.global_style());
        }
        self.poll(&ctx);
        #[cfg(any(target_arch = "wasm32", test))]
        self.tick_armed(&ctx);
        #[cfg(any(target_arch = "wasm32", test))]
        self.poll_picks(&ctx);
        if ctx.input(|i| i.viewport().close_requested()) && self.hold_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.handle_drop(&ctx);
        self.shortcuts(&ctx);
        debug_assert_eq!(
            *self.plot.timeline(),
            self.timeline(),
            "a change to the open logs gave the plot no new timeline"
        );
        self.advance_playback(&ctx);
        let room = Room::of(platform, ctx.content_rect().width());
        self.measure_height(platform, &ctx);

        egui::Panel::top("menu_bar").show(ui, |ui| {
            let buttons = self.log.is_some() && (room != Room::All || self.height == Height::Short);
            // the buttons leave a phone's menu row no room for the status,
            // and other narrow windows' not always enough
            let mut status_below = buttons && room == Room::One;
            egui::MenuBar::new().ui(ui, |ui| {
                self.file_menu(ui);
                self.view_menu(ui, platform, room);
                self.help_menu(ui);
                ui.separator();
                if buttons {
                    self.pane_buttons(ui, room);
                    status_below |= self.status_width(ui) > ui.available_width();
                }
                if !status_below {
                    self.status(ui);
                }
            });
            if status_below && (self.notice.is_some() || !self.work().is_empty()) {
                ui.horizontal_wrapped(|ui| self.status(ui));
            }
        });
        // With no log the panel would be empty, and the start screen has
        // the window to itself.
        let side = self
            .log
            .clone()
            .filter(|_| self.pane_shown(Pane::Side, room));
        let side_alone = side.clone().filter(|_| room == Room::One);
        if let Some(log) = &side
            && side_alone.is_none()
        {
            egui::Panel::left(pane_id(room, "side_panel", "side_panel_narrow"))
                .default_size(SIDE_WIDTH)
                .max_size(pane_limit(room, ui.available_width()))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.side_ui(ui, log));
                });
        }
        // Above the plot and not in the side panel, which may be hidden or
        // scrolled: the log on screen stays, so with the line out of sight
        // a file that did not open would seem to have done nothing.
        if self.log.is_some() && self.error.is_some() {
            egui::Panel::top("open_error").show(ui, |ui| self.error_line(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            #[cfg(test)]
            let _ = self.scopes.replace((window_scope, ui.scope_id()));
            if let Some(log) = &side_alone {
                self.plot.out_of_sight();
                let action = self.open_logs(log).menu_alone(ui);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| self.side_ui(ui, log));
                if let Some(action) = action {
                    self.apply(action, &ctx);
                }
            } else {
                self.central_ui(ui, room);
            }
        });
        self.about_ui(&ctx);
        self.tile_window_ui(&ctx, platform);
        self.csv_dialog_ui(&ctx);
        self.track_dialog_ui(&ctx);
        self.param_dialog_ui(&ctx);
        #[cfg(feature = "parquet")]
        self.parquet_dialog_ui(&ctx);
        Self::drop_overlay(&ctx);
    }

    fn file_menu(&mut self, ui: &mut egui::Ui) {
        // Nothing opens while a job runs: the job would refuse it after the
        // dialog, with the choice lost. One to compare waits for a file
        // being read too.
        let idle = self.running().is_none();
        let pair_busy = self.pair_busy();
        let has_log = self.log.is_some();
        let full = self.others.is_full();
        ui.menu_button("File", |ui| {
            if ui
                .add_enabled(
                    idle,
                    egui::Button::new("Open\u{2026}")
                        .shortcut_text(ui.ctx().format_shortcut(&OPEN_SHORTCUT)),
                )
                .on_disabled_hover_text(WAIT_JOB)
                .clicked()
            {
                ui.close();
                self.open_dialog(ui.ctx());
            }
            if ui
                .add_enabled(
                    has_log && !full && pair_busy.is_none(),
                    egui::Button::new("Compare with\u{2026}"),
                )
                .on_hover_text(compare_hint(self.others.next_letter()))
                .on_disabled_hover_text(match pair_busy {
                    Some(why) => why.to_string(),
                    None if full => full_text(),
                    None => NEED_LOG.to_string(),
                })
                .clicked()
            {
                ui.close();
                self.compare_dialog(ui.ctx());
            }
            if ui
                .add_enabled(idle, egui::Button::new("Open demo log"))
                .on_disabled_hover_text(WAIT_JOB)
                .clicked()
            {
                ui.close();
                self.open_demo(DemoSet::One, ui.ctx());
            }
            for (item, hint, set) in [
                ("Open demo pair", DEMO_PAIR_HINT, DemoSet::Pair),
                ("Open demo fleet", DEMO_FLEET_HINT, DemoSet::Fleet),
            ] {
                if ui
                    .add_enabled(idle, egui::Button::new(item))
                    .on_hover_text(hint)
                    .on_disabled_hover_text(WAIT_JOB)
                    .clicked()
                {
                    ui.close();
                    self.open_demo(set, ui.ctx());
                }
            }
            // the browser has no path to offer again
            #[cfg(not(target_arch = "wasm32"))]
            let recent = self.settings.recent.clone();
            #[cfg(not(target_arch = "wasm32"))]
            ui.add_enabled_ui(!recent.is_empty() && idle, |ui| {
                ui.menu_button("Open recent", |ui| {
                    for path in &recent {
                        if ui.button(path.display().to_string()).clicked() {
                            ui.close();
                            self.open_paths(vec![path.clone()], ui.ctx());
                        }
                    }
                    ui.separator();
                    if ui.button("Clear list").clicked() {
                        ui.close();
                        self.settings.recent.clear();
                    }
                });
            });
            self.close_items(ui);
            ui.separator();
            self.export_menu(ui, idle);
            // a page has no window to close
            #[cfg(not(target_arch = "wasm32"))]
            {
                ui.separator();
                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        });
    }

    /// The File menu's ways to close: the log compared, all the others when
    /// there are more, and the log with every one beside it.
    fn close_items(&mut self, ui: &mut egui::Ui) {
        let pair_busy = self.pair_busy();
        let close_item = |ui: &mut egui::Ui, text: String| {
            ui.add_enabled(pair_busy.is_none(), egui::Button::new(text))
                .on_disabled_hover_text(pair_busy.unwrap_or_default())
                .clicked()
        };
        if !self.others.is_empty() && close_item(ui, format!("Close {}", self.others.letter())) {
            ui.close();
            self.close_compared(ui.ctx());
        }
        if self.others.len() > 1 && close_item(ui, "Close the others".to_string()) {
            ui.close();
            self.close_others(ui.ctx());
        }
        let mut close = egui::Button::new("Close");
        if Platform::HERE == Platform::Desktop {
            close = close.shortcut_text(ui.ctx().format_shortcut(&CLOSE_SHORTCUT));
        }
        if ui
            .add_enabled(self.log.is_some() && pair_busy.is_none(), close)
            .on_hover_text(CLOSE_HINT)
            .on_disabled_hover_text(pair_busy.unwrap_or(NEED_LOG))
            .clicked()
        {
            ui.close();
            self.close(ui.ctx());
        }
    }

    /// Why the CSV export has nothing to write: B's lines alone are
    /// plotted, which no export writes, or no line of A's shows. A series
    /// neither log has, kept from another log compared, draws no line.
    fn unplotted(&self) -> String {
        let b_drawn = self.plot.selected.iter().any(|s| s.data_b.is_some());
        if b_drawn && !self.plot.has_a_series() {
            format!("{}'s lines are not exported", self.others.letter())
        } else {
            "Plot a series first".to_string()
        }
    }

    /// The exports, of A but for the track's, which takes every log open;
    /// none while a job runs: the export would be refused after the save
    /// dialog, with the chosen path lost.
    fn export_menu(&mut self, ui: &mut egui::Ui, idle: bool) {
        let plotted = self.log.is_some() && self.plot.showing().next().is_some();
        let unplotted = self.unplotted();
        let others = self.others.iter().map(|other| &other.log);
        let has_track = self
            .log
            .iter()
            .chain(others)
            .any(|log| !log.track.is_empty());
        let trackless = if self.others.is_empty() {
            "The log has no track"
        } else {
            "No open log has a track"
        };
        let has_params = self.log.as_ref().is_some_and(|l| !l.params.is_empty());
        #[cfg(feature = "parquet")]
        let has_records = self.log.as_ref().is_some_and(|l| l.parquet_counts().1 > 0);
        let has_log = self.log.is_some();
        let why = |reason: &str| disabled_reason(idle, has_log, reason).to_string();
        ui.menu_button("Export", |ui| {
            if ui
                .add_enabled(
                    plotted && idle,
                    egui::Button::new("Plotted series as CSV\u{2026}"),
                )
                .on_disabled_hover_text(why(&unplotted))
                .clicked()
            {
                ui.close();
                self.csv_dialog = Some(CsvDialog::default());
            }
            if ui
                .add_enabled(
                    has_track && idle,
                    egui::Button::new("Track as GPX or KML\u{2026}"),
                )
                .on_disabled_hover_text(why(trackless))
                .clicked()
            {
                ui.close();
                self.track_dialog = Some(TrackDialog::default());
            }
            if ui
                .add_enabled(
                    has_params && idle,
                    egui::Button::new("Parameters as .param\u{2026}"),
                )
                .on_disabled_hover_text(why("The log has no parameters"))
                .clicked()
            {
                ui.close();
                self.param_dialog = Some(ParamDialog::default());
            }
            #[cfg(feature = "parquet")]
            if ui
                .add_enabled(
                    has_records && idle,
                    egui::Button::new("Whole log as Parquet\u{2026}"),
                )
                .on_disabled_hover_text(why("The log has no records"))
                .clicked()
            {
                ui.close();
                self.parquet_dialog = Some(ParquetDialog::default());
            }
        });
    }

    fn view_menu(&mut self, ui: &mut egui::Ui, platform: Platform, room: Room) {
        ui.menu_button("View", |ui| {
            ui.menu_button("Theme", |ui| {
                use egui::ThemePreference;
                for (theme, name) in [
                    (ThemePreference::Dark, "Dark"),
                    (ThemePreference::Light, "Light"),
                    (ThemePreference::System, "System"),
                ] {
                    if ui
                        .radio_value(&mut self.settings.theme, theme, name)
                        .changed()
                    {
                        ui.ctx().set_theme(theme);
                    }
                }
            });
            // What shows only beside a log waits for one: on the start
            // screen a choice here would change nothing in sight. The
            // theme shows there, and the map's tiles are to turn off, or
            // their server to name, before a log asks for any.
            let has_log = self.log.is_some();
            ui.add_enabled_ui(has_log, |ui| {
                ui.menu_button("Time axis", |ui| {
                    ui.radio_value(&mut self.settings.time_axis, TimeAxis::Boot, "Since boot");
                    ui.radio_value(&mut self.settings.time_axis, TimeAxis::Utc, "UTC")
                        .on_hover_text(
                            "Through the first GPS fix; since boot when the log has none",
                        );
                })
                .response
            })
            .inner
            .on_disabled_hover_text(NEED_LOG);
            let item = |ui: &mut egui::Ui, shown: &mut bool, name: &str| {
                ui.add_enabled(has_log, egui::Checkbox::new(shown, name))
                    .on_disabled_hover_text(NEED_LOG)
                    .changed()
            };
            item(ui, &mut self.settings.show_modes, "Mode bands");
            for (pane, name) in [(Pane::Side, "Side panel"), (Pane::Map, "Map")] {
                let mut shown = self.pane_shown(pane, room);
                if item(ui, &mut shown, name) {
                    self.set_pane(pane, shown, room);
                }
            }
            let mut shown = self.events_shown(room);
            if item(ui, &mut shown, "Events and parameters") {
                self.set_events(shown, room);
            }
            self.tile_items(ui, platform);
            ui.separator();
            if ui.button("Clear plot").clicked() {
                ui.close();
                self.plot.clear();
            }
        });
    }

    /// The View menu's items for the map's tiles.
    fn tile_items(&mut self, ui: &mut egui::Ui, platform: Platform) {
        let server = self.settings.tile_server.server(platform);
        let item = tiles_item(&self.settings.tile_server.name(platform));
        ui.checkbox(&mut self.settings.online_tiles, item)
            .on_hover_text("Off, the track draws on a plain background and nothing is downloaded");
        if ui
            .button(format!("{}\u{2026}", tileserver::TITLE))
            .on_hover_text("Where the map's tiles come from")
            .clicked()
        {
            ui.close();
            // one that is open keeps what was typed in it
            self.tile_window
                .get_or_insert_with(|| TileWindow::new(&self.settings.tile_server));
        }
        let held = if self.log.is_none() {
            Some(NEED_LOG)
        } else if !self.settings.online_tiles {
            Some("The map's tiles are off")
        } else if server.is_err() {
            Some(map::NOT_USABLE)
        } else {
            None
        };
        if ui
            .add_enabled(held.is_none(), egui::Button::new(RELOAD_TILES))
            .on_hover_text(RELOAD_TILES_HINT)
            .on_disabled_hover_text(held.unwrap_or_default())
            .clicked()
        {
            ui.close();
            self.map.reload_tiles();
        }
    }

    fn help_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Help", |ui| {
            if ui.button("About Aftermission").clicked() {
                ui.close();
                self.about_open = true;
            }
        });
    }

    /// A spinner while a job runs, and the notice: a refusal beside the
    /// spinner, or the last job's outcome.
    fn status(&self, ui: &mut egui::Ui) {
        for label in self.work() {
            ui.spinner();
            ui.label(label);
        }
        if let Some(notice) = &self.notice {
            if notice.error {
                ui.colored_label(ui.visuals().error_fg_color, &notice.text);
            } else {
                ui.label(&notice.text);
            }
        }
    }

    /// The width [`Self::status`] takes in one row.
    fn status_width(&self, ui: &egui::Ui) -> f32 {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let spacing = ui.spacing();
        let gap = spacing.item_spacing.x;
        let width = |text: String| {
            let galley =
                ui.painter()
                    .layout_no_wrap(text, font.clone(), egui::Color32::PLACEHOLDER);
            galley.size().x + gap
        };
        let spinner = spacing.interact_size.y + gap;
        let work: f32 = self
            .work()
            .into_iter()
            .map(|label| spinner + width(label))
            .sum();
        let notice = self.notice.as_ref();
        work + notice.map_or(0.0, |notice| width(notice.text.clone()))
    }

    /// The work under way, as the status line and the start screen word
    /// it: the job running or armed, and the files the browser reads.
    fn work(&self) -> Vec<String> {
        let mut work = Vec::new();
        if let Some(label) = self.running() {
            work.push(format!("{label}\u{2026}"));
        }
        #[cfg(any(target_arch = "wasm32", test))]
        if let Some((names, slot)) = self.picks.reading() {
            let what = match names {
                [name] => format!("{name}{}", self.letter_for(slot).suffix()),
                _ => format!("{} files", names.len()),
            };
            work.push(format!("Reading {what}\u{2026}"));
        }
        work
    }

    /// Keep the list of what only B logs for the pair on screen: worked
    /// out when the pair's ids are not those it was worked out for, as
    /// after a swap, another log compared or a new A, and gone with B.
    fn keep_only_in_b(&mut self) {
        let (Some(a), Some(b)) = (&self.log, self.others.compared()) else {
            self.only_in_b = None;
            return;
        };
        let pair = (a.id, b.log.id);
        if self.only_in_b.as_ref().is_none_or(|kept| kept.pair != pair) {
            self.only_in_b = Some(OnlyInB {
                pair,
                types: tree::only_in(&b.log, a),
            });
        }
    }

    /// Why the last open failed, in red, on the start screen, and where to
    /// ask for a format that does not open. Whether there was anything to
    /// say.
    fn error_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(error) = &self.error else {
            return false;
        };
        error_text(ui, &error.text, self.error_scroll.take());
        ask(ui, &error.wanted);
        true
    }

    /// Why the last open failed, in red, above the plot of the log that
    /// stayed, with a button that dismisses it, and where to ask for a
    /// format that does not open.
    fn error_line(&mut self, ui: &mut egui::Ui) {
        let Some(error) = &self.error else {
            return;
        };
        let scroll_to = self.error_scroll.take();
        let dismissed = ui
            .horizontal_top(|ui| {
                let button = ui.small_button("\u{d7}").on_hover_text("Dismiss");
                ui.vertical(|ui| {
                    error_text(ui, &error.text, scroll_to);
                    if !error.wanted.is_empty() {
                        ui.horizontal_wrapped(|ui| ask(ui, &error.wanted));
                    }
                });
                button.clicked()
            })
            .inner;
        if dismissed {
            self.error = None;
        }
    }

    /// The side panel, for `log`, the A on screen.
    fn side_ui(&mut self, ui: &mut egui::Ui, log: &LoadedLog) {
        // one scope wherever the panel is drawn, so that what is unfolded
        // stays so as the window is resized
        let scope = egui::UiBuilder::new().scope_id(egui::Id::unique("side_ui"));
        ui.scope_builder(scope, |ui| self.fields_ui(ui, log));
    }

    fn fields_ui(&mut self, ui: &mut egui::Ui, log: &LoadedLog) {
        self.keep_only_in_b();
        tree::summary(ui, log, &self.settings);
        ui.separator();
        ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text("Filter types and fields")
                .desired_width(f32::INFINITY),
        );
        if let Some(error) = &self.plot.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let filter = Filter::new(&self.filter);
        let filtering = !filter.is_blank();
        let open = if filtering {
            Some(true)
        } else if self.filter_was_active {
            Some(false)
        } else {
            None
        };
        self.filter_was_active = filtering;
        let shown = tree::types(ui, log, &mut self.plot, &filter, open);
        let shown_b = self.only_in_b.as_ref().map_or(0, |only| {
            let letter = self.others.letter();
            tree::b_types(ui, &only.types, letter, &mut self.plot, &filter, open)
        });
        if shown + shown_b == 0 {
            ui.weak("Nothing matches the filter.");
        }
    }

    /// The start screen, in the middle of the window until a log opens:
    /// what the app is, the ways to open a log, what to know before
    /// opening one, the open under way and why the last one failed.
    fn start_ui(&mut self, ui: &mut egui::Ui) {
        let pane = ui.available_rect_before_wrap();
        // The column's height is known only once it is laid out, so it is
        // placed by the height it had on the frame before.
        let height_id = ui.scope_id().with("start_height");
        let last: Option<f32> = ui.data(|data| data.get_temp(height_id));
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                // A little above the middle, where a page's title sits.
                let top = last.map_or(pane.height() / 5.0, |height| (pane.height() - height) * 0.4);
                ui.add_space(top.max(START_MARGIN));
                let inner = ui.max_rect();
                let width = inner.width().min(START_WIDTH);
                let column = egui::Rect::from_min_size(
                    egui::pos2(inner.center().x - width / 2.0, ui.cursor().top()),
                    egui::vec2(width, 0.0),
                );
                let builder = egui::UiBuilder::new()
                    .max_rect(column)
                    .layout(egui::Layout::top_down(egui::Align::Center));
                let height = ui
                    .scope_builder(builder, |ui| self.start_column(ui))
                    .response
                    .rect
                    .height();
                ui.add_space(START_MARGIN);
                if last != Some(height) {
                    ui.data_mut(|data| data.insert_temp(height_id, height));
                    ui.ctx().request_repaint();
                }
            });
    }

    /// The start screen's column: the name, the buttons and the text.
    fn start_column(&mut self, ui: &mut egui::Ui) {
        // Nothing opens while a job runs, as in the File menu.
        let idle = self.running().is_none();
        ui.label(
            egui::RichText::new(APP_NAME)
                .size(START_TITLE_SIZE)
                .strong(),
        );
        ui.label(TAGLINE);
        ui.add_space(16.0);
        // The line above the plot, which has the error beside a log, is away.
        if self.error_ui(ui) {
            ui.add_space(8.0);
        }

        // One main action, and the demos side by side under it at the
        // same width; in a window too narrow for that they stack.
        let gap = ui.spacing().item_spacing.x;
        let demos = [
            (DEMO_LABEL, DEMO_HINT, DemoSet::One),
            (DEMO_PAIR_LABEL, DEMO_PAIR_HINT, DemoSet::Pair),
            (DEMO_FLEET_LABEL, DEMO_FLEET_HINT, DemoSet::Fleet),
        ];
        let count = demos.len() as f32;
        let block = count * START_BUTTON_WIDTH + (count - 1.0) * gap;
        let available = ui.available_width();
        let open_text = egui::RichText::new(OPEN_LABEL)
            .heading()
            .color(ui.visuals().strong_text_color());
        let open = egui::Button::new(open_text)
            .fill(ui.visuals().selection.bg_fill)
            .min_size(egui::vec2(block.min(available), START_BUTTON_HEIGHT));
        if ui
            .add_enabled(idle, open)
            .on_disabled_hover_text(WAIT_JOB)
            .clicked()
        {
            self.open_dialog(ui.ctx());
        }
        for line in open_lines(Platform::HERE, &self.settings) {
            ui.label(line);
        }
        ui.add_space(12.0);

        let size = egui::vec2(
            START_BUTTON_WIDTH.min(available),
            ui.spacing().interact_size.y,
        );
        let mut asked = None;
        let mut buttons = |ui: &mut egui::Ui| {
            for (label, hint, set) in demos {
                if ui
                    .add_enabled(idle, egui::Button::new(label).min_size(size))
                    .on_hover_text(hint)
                    .on_disabled_hover_text(WAIT_JOB)
                    .clicked()
                {
                    asked = Some(set);
                }
            }
        };
        if block <= available {
            ui.horizontal(|ui| {
                ui.add_space((available - block) / 2.0);
                buttons(ui);
            });
        } else {
            buttons(ui);
        }
        if let Some(set) = asked {
            self.open_demo(set, ui.ctx());
        }
        // The open under way shows here too, where the eyes are: the
        // status line is small and in a corner.
        for label in self.work() {
            ui.add_space(8.0);
            ui.spinner();
            ui.label(label);
        }
        ui.add_space(16.0);

        // The key as this system names it.
        ui.label(drop_hint(
            Platform::HERE,
            &ui.ctx().format_shortcut(&OPEN_SHORTCUT),
        ));
        ui.add_space(4.0);
        // not twice, when the error above asks already
        if self.error.as_ref().is_none_or(|e| e.wanted.is_empty()) {
            ui.label(FORMATS_HINT);
            for format in Wanted::ALL {
                ui.add(style::link(ask_label(format), format.url()))
                    .on_hover_text(format.url());
            }
            ui.add_space(4.0);
        }
    }

    /// The logs open, `log` as A first, each with how far it is moved onto
    /// A's clock, for the panels that show them all.
    fn every_log(&self, log: &Arc<LoadedLog>) -> Vec<OpenLog> {
        let mut names = self.names().into_iter();
        let a = OpenLog {
            log: Arc::clone(log),
            offset: 0.0,
            letter: Letter::A,
            name: names.next().unwrap_or_default(),
            path: self.log_path.clone(),
        };
        let others = self.others.iter().zip(names).enumerate();
        let others = others.map(|(place, (other, name))| OpenLog {
            log: Arc::clone(&other.log),
            offset: other.offset(),
            letter: Letter::of_other(place),
            name,
            path: other.path.clone(),
        });
        std::iter::once(a).chain(others).collect()
    }

    /// The map of `logs`. The log asked for in the legend is returned, to
    /// compare once the panels have drawn.
    fn map_ui(&mut self, ui: &mut egui::Ui, logs: &[OpenLog], room: Room) -> Option<PairAction> {
        let server = self.settings.tile_server.server(Platform::HERE);
        let view = OnView {
            logs,
            compared: self.others.compared().map(|b| b.log.id),
            cursor: self.plot.cursor,
            axis: self.settings.time_axis,
            tiles: self.settings.online_tiles.then_some(&server),
            platform: Platform::HERE,
            alone: room == Room::One,
        };
        match self.map.show(ui, &view, &mut self.settings.follow_map)? {
            map::Asked::Seek(id, time) => {
                self.seek_to(id, time);
                None
            }
            map::Asked::Compare(id) => {
                let place = self.others.iter().position(|other| other.log.id == id);
                place.map(PairAction::Pick)
            }
        }
    }

    /// The logs open, `log` as A, for the row above the plot.
    fn open_logs<'a>(&'a self, log: &'a LoadedLog) -> OpenLogs<'a> {
        OpenLogs {
            a: log,
            a_path: self.log_path.as_deref(),
            others: &self.others,
            names: self.names(),
            align: self.settings.align,
            busy: self.pair_busy(),
            axis: self.settings.time_axis,
        }
    }

    /// The start screen, or the plot, the map and the events of the log,
    /// with the panes there is `room` for.
    fn central_ui(&mut self, ui: &mut egui::Ui, room: Room) {
        // a handle of its own, so the transport can play and seek while
        // the panels read the log
        let Some(log) = self.log.clone() else {
            self.start_ui(ui);
            return;
        };
        let logs = self.every_log(&log);
        let (log, logs) = (&log, logs.as_slice());
        let playing = self.playback.is_playing();
        // The map to the right and the events or parameters below share
        // the width and height with the plot, which takes what is left;
        // the transport sits between the plot and the events. With no
        // room for both, the map takes the plot's place, or the events do.
        let map = self.pane_shown(Pane::Map, room);
        let map_alone = map && room == Room::One;
        // what the map's legend asked for: the panels all draw the same pair
        let mut from_map = None;
        if map && !map_alone {
            from_map = egui::Panel::right(pane_id(room, "map_panel", "map_panel_narrow"))
                .default_size(MAP_WIDTH)
                .max_size(pane_limit(room, ui.available_width()))
                .show(ui, |ui| self.map_ui(ui, logs, room))
                .inner;
            // A toolbar or a time too long for the column widens its panel,
            // whose edge, to see and to drag, would reach over the map.
            let mut clip = ui.clip_rect();
            clip.max.x = clip.max.x.min(ui.available_rect_before_wrap().right());
            ui.set_clip_rect(clip);
        }
        let events = self.events_shown(room);
        if events && self.height == Height::Tall {
            egui::Panel::bottom("bottom_panel")
                .default_size(180.0)
                .resizable(true)
                .show(ui, |ui| {
                    let rows = if room == Room::One {
                        ToolbarRows::Wrapped
                    } else {
                        ToolbarRows::One
                    };
                    self.events_ui(ui, logs, rows);
                });
        }
        egui::Panel::bottom("transport")
            .resizable(false)
            .show(ui, |ui| self.transport_ui(ui, log));
        let events_instead = events && self.height == Height::Short;
        if map_alone || events_instead {
            // without the whole row: the plot takes in one swap a frame it
            // is drawn in
            self.plot.out_of_sight();
            let action = self.open_logs(log).menu_alone(ui);
            if map_alone {
                from_map = self.map_ui(ui, logs, room);
            } else {
                self.events_ui(ui, logs, ToolbarRows::Wrapped);
            }
            if let Some(action) = action.or(from_map) {
                self.apply(action, ui.ctx());
            }
            return;
        }
        let action = self.open_logs(log).row(ui);
        let beside = logs.get(1..).unwrap_or_default();
        let hints = Hints {
            empty: pick_hint(self.pane_shown(Pane::Side, room), room),
            // two or three lines, for a mouse mostly: a phone on its side
            // has better use for them
            gestures: self.height == Height::Tall
                || ui.ctx().content_rect().height() >= HINT_HEIGHT,
        };
        self.plot
            .show(ui, log, beside, &self.settings, playing, hints);
        if let Some(action) = action.or(from_map) {
            self.apply(action, ui.ctx());
        }
    }

    /// The events of `logs`, or their parameters, under their tabs. Whose
    /// events are listed, and which logs' parameters are compared with A's,
    /// is chosen on the tabs' row, where three logs or more are open: the
    /// row of toggles under it has no room for the menu in a window of the
    /// size the app opens at.
    fn events_ui(&mut self, ui: &mut egui::Ui, logs: &[OpenLog], rows: ToolbarRows) {
        let compared = self.others.compared().map(|b| b.log.id);
        let tab = &mut self.settings.bottom_tab;
        ui.horizontal(|ui| {
            ui.selectable_value(tab, BottomTab::Events, EVENTS_LABEL);
            ui.selectable_value(tab, BottomTab::Parameters, "Parameters");
            match *tab {
                BottomTab::Events => self.events.whose_menu(ui, logs, compared),
                BottomTab::Parameters => self.params.against_menu(ui, logs, compared),
            }
        });
        match *tab {
            BottomTab::Events => {
                let cursor = self.plot.cursor;
                let playing = self.playback.is_playing();
                let follow = self.plot.follow_mut();
                let settings = &self.settings;
                let seek = self
                    .events
                    .show(ui, logs, compared, settings, cursor, follow, playing, rows);
                if let Some((id, time)) = seek {
                    // the clicked row is in view: the list does not follow
                    // its own click, which would scroll to the last of rows
                    // sharing its time
                    self.seek_to(id, time);
                    *self.plot.follow_mut() = false;
                }
            }
            BottomTab::Parameters => {
                let settings = &self.settings;
                if let Some(time) = self.params.show(ui, logs, compared, settings, rows) {
                    self.plot.seek(time);
                }
            }
        }
    }

    /// The transport: play and pause, a step back and one forward, how far
    /// the playhead is into the time the logs cover and how long that is,
    /// the time of day on the UTC axis, a slider to scrub, and the speed.
    /// Where the slider would have no room among them, it goes under them,
    /// with the speed and Follow.
    /// Disabled for a log without a timed record, and under an export's
    /// window.
    fn transport_ui(&mut self, ui: &mut egui::Ui, log: &LoadedLog) {
        let at = self.playhead_or_start();
        let length = self.plot.timeline().length();
        let clock = log.wall_clock(self.settings.time_axis);
        // By the width alone, and not by what the row leaves: the time
        // grows a digit as it passes ten minutes, and a slider that moved
        // under a drag would lose it.
        let needs = TRANSPORT_WIDTH + if clock.is_some() { CLOCK_WIDTH } else { 0.0 };
        let width = ui.available_width();
        let slider_below = width < needs;
        ui.add_enabled_ui(at.is_some() && !self.exporting(), |ui| {
            ui.horizontal(|ui| {
                let (icon, tip) = if self.playback.is_playing() {
                    ("\u{23F8}", "Pause (Space)")
                } else {
                    ("\u{23F5}", "Play (Space)")
                };
                if ui.button(icon).on_hover_text(tip).clicked() {
                    self.toggle_playback();
                }
                let by = if ui.input(|i| i.modifiers.shift) {
                    10.0
                } else {
                    1.0
                };
                if ui
                    .button("\u{23EA}")
                    .on_hover_text("Back 1 s, with Shift 10 s (Left)")
                    .clicked()
                {
                    self.step_playhead(-by);
                }
                if ui
                    .button("\u{23E9}")
                    .on_hover_text("Forward 1 s, with Shift 10 s (Right)")
                    .clicked()
                {
                    self.step_playhead(by);
                }
                let Some(at) = at else {
                    ui.weak("No timed records");
                    return;
                };
                ui.monospace(format!(
                    "{} / {}",
                    timefmt::boot_time(self.plot.timeline().place(at), 0.1),
                    timefmt::boot_time(length, 0.1)
                ));
                if let Some(base) = clock {
                    ui.monospace(timefmt::utc_time(base.wall_clock_unix_ms(at * 1000.0), 1.0));
                }
                if !slider_below {
                    self.seek_row(ui);
                }
            });
            if slider_below && at.is_some() {
                ui.horizontal(|ui| {
                    // A time too long for the row above widens what is
                    // available, and would push Follow out of sight. A
                    // sliver of a transport keeps a slider all the same.
                    ui.set_max_width(width.max(SEEK_ROW_WIDTH));
                    self.seek_row(ui);
                });
            }
        });
    }

    /// Follow and the speed at the right end of a row, and the slider
    /// across the rest.
    fn seek_row(&mut self, ui: &mut egui::Ui) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.checkbox(&mut self.settings.follow_map, "Follow")
                .on_hover_text(
                    "Keep the vehicle in view on the map; moving the map by hand turns it off",
                );
            egui::ComboBox::from_id_salt("playback_speed")
                .width(60.0)
                .selected_text(self.settings.speed.label())
                .show_ui(ui, |ui| {
                    for speed in Speed::all() {
                        ui.selectable_value(&mut self.settings.speed, speed, speed.label());
                    }
                })
                .response
                .on_hover_text("Speed ([ and ])");
            self.seek_slider(ui);
        });
    }

    /// The slider that seeks through the time the logs cover, as wide as
    /// there is room; a gap no log covers takes none of it.
    fn seek_slider(&mut self, ui: &mut egui::Ui) {
        let timeline = self.plot.timeline();
        let Some(at) = self.playhead_or_start() else {
            return;
        };
        let mut place = timeline.place(at);
        ui.spacing_mut().slider_width = ui.available_width();
        let slider = ui
            .add(
                egui::Slider::new(&mut place, 0.0..=timeline.length())
                    .show_value(false)
                    .trailing_fill(true),
            )
            .on_hover_text(if self.others.is_empty() {
                "Seek through the log"
            } else {
                "Seek through the logs"
            });
        let to = slider.changed().then(|| timeline.time(place)).flatten();
        // a drag pauses while it lasts; a click seeks
        if slider.drag_started() {
            self.playback.begin_scrub();
        }
        if let Some(to) = to {
            self.plot.seek(to);
        }
        if slider.drag_stopped() {
            self.playback.end_scrub();
        }
    }

    fn about_ui(&mut self, ctx: &Context) {
        egui::Window::new("About Aftermission")
            .open(&mut self.about_open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(version_line(COMMIT));
                ui.label("Post-mission review of ArduPilot dataflash logs.");
                ui.label("Copyright 2026 Poholos. Licensed under the AGPL-3.0-only; commercial licenses available.");
                ui.add(style::link(REPOSITORY, REPOSITORY));
            });
    }

    /// The window that names the map's tile server. Applying a change to
    /// the server in use turns the tiles on, since that is what it was
    /// named for; one to its credit, or to an address kept for later,
    /// leaves tiles that are off as they are.
    fn tile_window_ui(&mut self, ctx: &Context, platform: Platform) {
        let Some(window) = &mut self.tile_window else {
            return;
        };
        match window.show(ctx, platform, &self.settings.tile_server) {
            Answer::Open => {}
            Answer::Cancel => self.tile_window = None,
            Answer::Apply(server) => {
                if !server.asks_as(&self.settings.tile_server) {
                    self.settings.online_tiles = true;
                }
                self.settings.tile_server = server;
                self.tile_window = None;
            }
        }
    }

    /// The choices before a CSV export, then the save dialog.
    fn csv_dialog_ui(&mut self, ctx: &Context) {
        // a job started underneath, by a dropped file, would refuse the export
        if self.running().is_some() {
            self.csv_dialog = None;
        }
        let b_open = !self.others.is_empty();
        let letter = self.others.letter();
        let (Some(dialog), Some(log)) = (&mut self.csv_dialog, &self.log) else {
            return;
        };
        let zoomed = self.plot.zoomed_range(ctx);
        if zoomed.is_none() {
            // the view shows everything again: the choice no longer applies
            dialog.visible_only = false;
        }
        let range = zoomed.clone().filter(|_| dialog.visible_only);
        // the plot may have lost its series since the window opened
        let showing = self.plot.showing().next().is_some();
        let header = csv::header(
            log.time_base.is_some(),
            self.plot.showing().map(|s| s.title.as_str()),
        );
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("Export CSV")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                from_a(ui, b_open, log);
                ui.label("Columns:");
                for name in &header {
                    ui.monospace(name);
                }
                if b_open {
                    ui.weak(format!(
                        "{letter}'s lines are left out: the file holds A's series"
                    ));
                }
                ui.add_enabled(
                    zoomed.is_some(),
                    egui::Checkbox::new(&mut dialog.visible_only, "Only the time range in view"),
                )
                .on_disabled_hover_text("Zoom the plot to narrow the range");
                ui.horizontal(|ui| {
                    save = ui
                        .add_enabled(showing, egui::Button::new(SAVE_LABEL))
                        .on_disabled_hover_text("Nothing is showing on the plot")
                        .clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if !open || cancel {
            self.csv_dialog = None;
        }
        if save {
            let export = csv_export(log, &self.plot, range.clone());
            let name = csv::file_name(log, range.as_ref());
            self.csv_dialog = None;
            if let Some(path) = self.save_dialog("CSV", "csv", name) {
                self.export_csv_to(export, path, ctx);
            }
        }
    }

    /// The choices before a track export, then the save dialog.
    fn track_dialog_ui(&mut self, ctx: &Context) {
        // a job started underneath, by a dropped file, would refuse the export
        if self.running().is_some() {
            self.track_dialog = None;
        }
        let (Some(_), Some(log)) = (&self.track_dialog, &self.log) else {
            return;
        };
        let logs = self.every_log(log);
        let Some(dialog) = &mut self.track_dialog else {
            return;
        };
        let zoomed = self.plot.zoomed_range(ctx);
        if zoomed.is_none() {
            // the view shows everything again: the choice no longer applies
            dialog.visible_only = false;
        }
        let a_has_track = logs.first().is_some_and(|a| !a.log.track.is_empty());
        let others_have = logs.iter().skip(1).any(|other| !other.log.track.is_empty());
        let several_open = logs.len() > 1;
        // ahead of the choices, as the first line goes by it: one made in
        // this frame counts in the next, which the click brings
        let file = track_export(logs, dialog, zoomed.clone());
        let contents = file.contents();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("Export track")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                if let Some(only) = contents.only_log().filter(|_| several_open) {
                    ui.label(format!("From {}: {}", only.letter, only.name));
                }
                for (format, text) in [
                    (
                        Format::Gpx,
                        "GPX, with times, for QGIS and most map programs",
                    ),
                    (Format::Kml, "KML, the path alone, for Google Earth"),
                ] {
                    ui.radio_value(&mut dialog.format, format, text);
                }
                if others_have {
                    // ticked to begin with, and so for as long as A has
                    // none: another A closes the window
                    ui.add_enabled(
                        a_has_track,
                        egui::Checkbox::new(&mut dialog.every_log, "Every open log with a track"),
                    )
                    .on_disabled_hover_text("A has no track");
                }
                ui.add_enabled(
                    zoomed.is_some(),
                    egui::Checkbox::new(&mut dialog.visible_only, "Only the time range in view"),
                )
                .on_disabled_hover_text("Zoom the plot to narrow the range");
                ui.checkbox(
                    &mut dialog.thinned,
                    "One point a second, for a smaller file",
                );
                ui.label(track_size(&contents));
                if let Some(text) = timeless_text(&contents) {
                    ui.label(text);
                }
                ui.horizontal(|ui| {
                    save = ui
                        .add_enabled(contents.points() > 0, egui::Button::new(SAVE_LABEL))
                        .on_disabled_hover_text("No point is left to write")
                        .clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if !open || cancel {
            self.track_dialog = None;
        }
        if let Some(name) = contents.file_name().filter(|_| save) {
            self.track_dialog = None;
            let (kind, extension) = (file.format.name(), file.format.extension());
            if let Some(path) = self.save_dialog(kind, extension, name) {
                self.export_track_to(file, path, ctx);
            }
        }
    }

    /// The choices before a `.param` export, then the save dialog.
    fn param_dialog_ui(&mut self, ctx: &Context) {
        // a job started underneath, by a dropped file, would refuse the export
        if self.running().is_some() {
            self.param_dialog = None;
        }
        let b_open = !self.others.is_empty();
        let (Some(dialog), Some(log)) = (&mut self.param_dialog, &self.log) else {
            return;
        };
        // counted as the file will have them
        let (mut written, mut changed) = (0, 0);
        for p in paramfile::exportable(&log.params) {
            written += 1;
            changed += usize::from(!p.changes.is_empty());
        }
        let left_out = log.params.len() - written;
        if changed == 0 {
            dialog.boot = false;
        }
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("Export parameters")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                from_a(ui, b_open, log);
                ui.label(format!(
                    "{written} parameters, {changed} changed after boot"
                ));
                if left_out > 0 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!("Left out, with a name no loader can read: {left_out}"),
                    );
                }
                ui.add_enabled(
                    changed > 0,
                    egui::Checkbox::new(&mut dialog.boot, "Boot values instead of last values"),
                )
                .on_disabled_hover_text("No parameter changed after boot");
                ui.horizontal(|ui| {
                    save = ui
                        .add_enabled(written > 0, egui::Button::new(SAVE_LABEL))
                        .on_disabled_hover_text("No parameter has a name a loader can read")
                        .clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        let boot = dialog.boot;
        if !open || cancel {
            self.param_dialog = None;
        }
        if save {
            let file = ParamFile::new(&log.name, &log.params, boot);
            let name = paramfile::file_name(&log.name, boot);
            self.param_dialog = None;
            if let Some(path) = self.save_dialog("Parameter file", "param", name) {
                self.export_params_to(file, path, ctx);
            }
        }
    }

    /// The choices before a Parquet export, then the folder picker.
    #[cfg(feature = "parquet")]
    fn parquet_dialog_ui(&mut self, ctx: &Context) {
        // a job started underneath, by a dropped file, would refuse the export
        if self.running().is_some() {
            self.parquet_dialog = None;
        }
        let b_open = !self.others.is_empty();
        let (Some(dialog), Some(log)) = (&mut self.parquet_dialog, &self.log) else {
            return;
        };
        // with no type logged as two instances, splitting would only rename
        // the files of types with an instance field, `GPS` to `GPS_0`
        let instanced = log.types.iter().any(|t| !t.instances.is_empty());
        if !instanced {
            dialog.split = false;
        }
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("Export Parquet")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                from_a(ui, b_open, log);
                let (types, records) = log.parquet_counts();
                ui.label(format!("{types} message types, {records} records"));
                ui.label(format!(
                    "One file per type, in a new folder {} in the folder you choose, numbered when the name is taken",
                    parquetdir::folder_name(&log.name)
                ));
                ui.add_enabled(
                    instanced,
                    egui::Checkbox::new(&mut dialog.split, "One file per instance"),
                )
                .on_disabled_hover_text("No message type has more than one instance");
                ui.horizontal(|ui| {
                    save = ui.button("Save to folder\u{2026}").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        let split = dialog.split;
        if !open || cancel {
            self.parquet_dialog = None;
        }
        if save {
            self.parquet_dialog = None;
            if let Some(parent) = self.folder_dialog() {
                self.export_parquet_to(parent, split, ctx);
            }
        }
    }

    /// Ask for the folder a Parquet export makes its own folder in,
    /// starting in the last export folder.
    #[cfg(feature = "parquet")]
    fn folder_dialog(&self) -> Option<PathBuf> {
        let mut picker = rfd::FileDialog::new().set_title("Choose where the Parquet folder goes");
        if let Some(dir) = &self.settings.export_dir {
            picker = picker.set_directory(dir);
        }
        picker.pick_folder()
    }

    /// Write every message type of the log into a new folder in `parent`,
    /// on a worker, which shares the log rather than copying it. Refused
    /// while a job runs.
    #[cfg(feature = "parquet")]
    pub(crate) fn export_parquet_to(&mut self, parent: PathBuf, split: bool, ctx: &Context) {
        let Some(log) = &self.log else {
            return;
        };
        let log = Arc::clone(log);
        if self.busy() {
            return;
        }
        let label = format!("Writing Parquet files for {}", log.name);
        self.job = Some(Job::run(
            Kind::Export,
            parent.display().to_string(),
            label,
            ctx.clone(),
            move || Ok(parquetdir::export(&log, &parent, split)?),
        ));
    }

    /// Ask where to save a file named `name`, starting in the last export
    /// folder.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_dialog(&self, kind: &str, extension: &str, name: String) -> Option<PathBuf> {
        let mut picker = rfd::FileDialog::new()
            .add_filter(kind, &[extension])
            .set_file_name(name);
        if let Some(dir) = &self.settings.export_dir {
            picker = picker.set_directory(dir);
        }
        picker.save_file()
    }

    /// In the browser the file is a download: the name is the whole of
    /// the answer, and the browser asks where it goes if its settings say
    /// to.
    #[cfg(target_arch = "wasm32")]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the same call as the native dialog, which starts in the last export folder and can be canceled"
    )]
    fn save_dialog(&self, _kind: &str, _extension: &str, name: String) -> Option<PathBuf> {
        Some(PathBuf::from(name))
    }

    /// Write `export` to `path` on a worker.
    pub(crate) fn export_csv_to(&mut self, export: Export, path: PathBuf, ctx: &Context) {
        self.write_file(path, ctx, move |mut out, name| {
            let rows = export.write(&mut out)?;
            Ok(format!(
                "{DONE_VERB} {name}: {rows} rows, {} series",
                export.columns.len()
            ))
        });
    }

    /// Write `file` to `path` on a worker, which shares the logs rather
    /// than copying their tracks.
    pub(crate) fn export_track_to(&mut self, file: TrackFile, path: PathBuf, ctx: &Context) {
        self.write_file(path, ctx, move |mut out, name| {
            let contents = file.contents();
            contents.write(&mut out)?;
            Ok(format!("{DONE_VERB} {name}: {}", tracks_text(&contents)))
        });
    }

    /// Write `file` to `path` on a worker.
    pub(crate) fn export_params_to(&mut self, file: ParamFile, path: PathBuf, ctx: &Context) {
        self.write_file(path, ctx, move |mut out, name| {
            file.write(&mut out)?;
            Ok(format!(
                "{DONE_VERB} {name}: {} parameters",
                file.values.len()
            ))
        });
    }

    /// Write `path` through `write` on a worker: into a new file beside it,
    /// `flight.csv.k3Yx0a.tmp`, synced to disk and moved over `path` once
    /// `write` is done. A failure part way leaves the file that was there,
    /// and the new one goes. A process ended mid-write, by a second close,
    /// a kill or a power loss, leaves the file that was there too, with
    /// the `.tmp` file beside it. `write` is given the file's name and
    /// returns the summary the menu bar shows. Refused while a job runs.
    ///
    /// The move replaces what is at `path` rather than writing into it: a
    /// symbolic link there is replaced, not written through; on Unix a
    /// read-only file is replaced as well, while on Windows the move fails
    /// on one, as writing in place would; and a folder the user cannot make
    /// files in fails, even when the file in it is writable. On Windows the
    /// move takes no long-path prefix, so a target path near 260 characters
    /// fails where writing it in place would not. The sync is a hard
    /// failure on a mount without one, and the move has no retry against
    /// a program holding the just-closed file for a moment.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_file(
        &mut self,
        path: PathBuf,
        ctx: &Context,
        write: impl FnOnce(&mut dyn Write, &str) -> std::io::Result<String> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let name = worker::file_name(&path);
        let label = format!("Writing {name}");
        let subject = path.display().to_string();
        self.job = Some(Job::run(
            Kind::Export,
            subject,
            label,
            ctx.clone(),
            move || {
                let describe = |e: std::io::Error| format!("{}: {e}", path.display());
                let dir = path
                    .parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let prefix = format!("{name}.");
                let mut builder = tempfile::Builder::new();
                builder.prefix(&prefix).suffix(".tmp");
                // a temporary file is owner-only by default; an export is an
                // ordinary file, so it asks for everything and the umask
                // takes its usual share
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    builder.permissions(std::fs::Permissions::from_mode(0o666))
                };
                // `temp` removes the file on any return before the move
                let (file, temp) = builder.tempfile_in(dir).map_err(describe)?.into_parts();
                let mut out = BufWriter::new(file);
                let summary = write(&mut out, &name).map_err(describe)?;
                let file = out.into_inner().map_err(|e| describe(e.into_error()))?;
                // on disk before it takes the place of the file that was
                // there, and a late write error reported, not lost at close
                file.sync_all().map_err(describe)?;
                drop(file);
                temp.persist(&path).map_err(|e| describe(e.error))?;
                Ok(Done::Exported { path, summary })
            },
        ));
    }

    /// In the browser, write through `write` into memory and hand the
    /// bytes to the browser as a download named after `path`, as a job
    /// that runs to its end at once, so the outcome reaches the menu bar
    /// the way a native export's does. Refused while a job runs or a scan
    /// is armed. Nothing is replaced: the browser names a second download
    /// of the same name itself, `flight (1).csv`.
    #[cfg(target_arch = "wasm32")]
    fn write_file(
        &mut self,
        path: PathBuf,
        ctx: &Context,
        write: impl FnOnce(&mut dyn Write, &str) -> std::io::Result<String> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let name = worker::file_name(&path);
        let label = format!("Downloading {name}");
        self.job = Some(Job::run(
            Kind::Export,
            path.display().to_string(),
            label,
            ctx.clone(),
            move || {
                let mut bytes = Vec::new();
                let summary = write(&mut bytes, &name).map_err(|e| format!("{name}: {e}"))?;
                crate::download::download(&name, &bytes).map_err(|e| format!("{name}: {e}"))?;
                Ok(Done::Exported { path, summary })
            },
        ));
    }

    /// A shade over the window while a file is being dragged over it, and
    /// what dropping it does.
    fn drop_overlay(ctx: &Context) {
        let files = ctx.input(|i| i.raw.hovered_files.len());
        if files == 0 {
            return;
        }
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("drop_overlay"),
        ));
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(140));
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            drop_text(files),
            egui::FontId::proportional(24.0),
            Color32::WHITE,
        );
    }
}

/// The series showing on `plot`, as the CSV writes them, each column's
/// digits chosen by its field's type and scaling; see [`Digits::of`].
fn csv_export(log: &LoadedLog, plot: &PlotPanel, range: Option<RangeInclusive<f64>>) -> Export {
    Export {
        columns: plot
            .showing()
            .map(|s| {
                let field = log.field_of(&s.key);
                Column {
                    title: s.title.clone(),
                    data: s.data.clone(),
                    digits: Digits::of(
                        field.is_some_and(|f| f.code == 'f'),
                        Scale::of(field.and_then(|f| f.multiplier)),
                    ),
                }
            })
            .collect(),
        time_base: log.time_base,
        range,
    }
}

/// The tracks of `logs`, those open, as the choices in `dialog` have them
/// written, `zoomed` being the time range in view.
fn track_export(
    mut logs: Vec<OpenLog>,
    dialog: &TrackDialog,
    zoomed: Option<RangeInclusive<f64>>,
) -> TrackFile {
    if !dialog.every_log {
        logs.truncate(1);
    }
    TrackFile {
        logs,
        format: dialog.format,
        range: zoomed.filter(|_| dialog.visible_only),
        spacing: if dialog.thinned {
            Spacing::Second
        } else {
            Spacing::Every
        },
    }
}

/// What the track export's window says of the file:
/// `29364 points, 6 tracks, about 3.2 MB`.
fn track_size(contents: &Contents<'_>) -> String {
    let count = tracks_text(contents);
    if contents.points() == 0 {
        return count;
    }
    let size = trackfile::size_text(contents.about_bytes());
    format!("{count}, about {size}")
}

/// `29364 points, 6 tracks`, or `4832 points` of a track alone.
fn tracks_text(contents: &Contents<'_>) -> String {
    let points = contents.points();
    let s = if points == 1 { "" } else { "s" };
    match contents.logs().len() {
        0 | 1 => format!("{points} point{s}"),
        tracks => format!("{points} point{s}, {tracks} tracks"),
    }
}

/// What the track export's window says of the logs that have no time of
/// day to write; None when each has one, and for a KML, which has no
/// times.
fn timeless_text(contents: &Contents<'_>) -> Option<String> {
    let timeless: Vec<&OpenLog> = contents.timeless().collect();
    match timeless.as_slice() {
        [] => None,
        [log] => Some(format!(
            "{} has no GPS clock: its points carry no times",
            contents.track_name(log)
        )),
        several => Some(format!(
            "{} logs have no GPS clock: their points carry no times",
            several.len()
        )),
    }
}

/// The logs open, for the row above the plot and the menu in it.
struct OpenLogs<'a> {
    a: &'a LoadedLog,
    a_path: Option<&'a Path>,
    others: &'a Others,
    /// What to call each, A first and the others in order.
    names: Vec<String>,
    /// How the others were asked to line up with A.
    align: Align,
    /// Why nothing may close or swap now, while something is on its way.
    busy: Option<&'static str>,
    axis: TimeAxis,
}

impl OpenLogs<'_> {
    /// The row above the plot while a log is compared with A: the two
    /// names, that log's a menu of the logs open when there are more, a
    /// button that closes it and one that swaps the two, and how it lines
    /// up: the alignment, which is for every log beside A, the offset,
    /// which a drag sets by hand and a reset takes back, the two times put
    /// together on each log's clock, what stood in for what was asked, and
    /// when the two share no time. What the user asks is returned, to
    /// apply once the panels have drawn.
    fn row(&self, ui: &mut egui::Ui) -> Option<PairAction> {
        let b = self.others.compared()?;
        let letter = self.others.letter();
        let several = self.others.len() > 1;
        let mut action = None;
        // wrapped, so long names leave the controls on screen
        ui.horizontal_wrapped(|ui| {
            ui.strong("A");
            let name = ui.label(self.name(0));
            hover(name, about(self.a, self.a_path));
            ui.add_space(12.0);
            if several {
                action = self.menu(ui);
            } else {
                ui.strong(letter.to_string());
                let name = ui.label(self.name(self.others.compared_place() + 1));
                hover(name, about(&b.log, b.path.as_deref()));
            }
            if ui
                .add_enabled(self.busy.is_none(), egui::Button::new("\u{d7}").small())
                .on_hover_text(format!("Close {letter}"))
                .on_disabled_hover_text(self.busy.unwrap_or_default())
                .clicked()
            {
                action = Some(PairAction::Close);
            }
            let (swap, swaps) = if several {
                (
                    "Make A",
                    format!("Review {letter} as A, and A in its place"),
                )
            } else {
                ("Swap", format!("Review {letter} as A, and A as {letter}"))
            };
            if ui
                .add_enabled(self.busy.is_none(), egui::Button::new(swap).small())
                .on_hover_text(swaps)
                .on_disabled_hover_text(self.busy.unwrap_or_default())
                .clicked()
            {
                action = Some(PairAction::Swap);
            }
            ui.separator();
            if let Some(chosen) = self.lineup(ui, b, letter) {
                action = Some(chosen);
            }
        });
        action
    }

    /// The rest of the row: how `b`, called `letter`, lines up with A.
    fn lineup(&self, ui: &mut egui::Ui, b: &Other, letter: Letter) -> Option<PairAction> {
        let mut action = None;
        let by_hand = b.by_hand.is_some();
        let several = self.others.len() > 1;
        let shown = if by_hand {
            "By hand"
        } else {
            b.lineup.took.label()
        };
        let hint = if several {
            format!("How the logs beside A line up with it on the time axis\n{AUTOMATIC_HINT}")
        } else {
            format!("How {letter} lines up with A on the time axis\n{AUTOMATIC_PAIR_HINT}")
        };
        egui::ComboBox::from_id_salt("pair_align")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for align in Align::ALL {
                    // the one asked for, not the way it came to, which the
                    // closed box says. With this log set by hand, it still
                    // holds for the others.
                    let current = self.align == align && (several || !by_hand);
                    if ui.selectable_label(current, align.label()).clicked() {
                        action = Some(PairAction::Align(align));
                    }
                }
            })
            .response
            .on_hover_text(hint);
        let mut offset = b.offset();
        if ui
            .add(
                egui::DragValue::new(&mut offset)
                    .speed(0.1)
                    .max_decimals(3)
                    .suffix(" s"),
            )
            .on_hover_text(format!(
                "Seconds added to {letter}'s times; drag or type to set by hand"
            ))
            .changed()
        {
            action = Some(PairAction::ByHand(offset));
        }
        if ui
            .add_enabled(by_hand, egui::Button::new("Reset").small())
            .on_hover_text("Back to the offset worked out")
            .clicked()
        {
            action = Some(PairAction::Reset);
        }
        if let Some((at_a, at_b)) = b.lineup.at.filter(|_| !by_hand) {
            ui.weak(format!(
                "A {} with {letter} {}",
                timefmt::clock(self.a.wall_clock(self.axis), at_a, 0.01),
                timefmt::clock(b.log.wall_clock(self.axis), at_b, 0.01)
            ));
        }
        if let Some(note) = b.lineup.note.filter(|_| !by_hand) {
            ui.weak(note.text(letter));
        }
        if let Some(apart) = align::apart(self.a.time_range(), b.log.time_range(), b.offset()) {
            // Automatic puts a log there on purpose, in step with others
            let on_purpose = self.align == Align::Automatic && !by_hand;
            let visuals = ui.visuals();
            let color = if on_purpose {
                visuals.weak_text_color()
            } else {
                visuals.warn_fg_color
            };
            ui.colored_label(color, format!("{letter} {apart}; nothing overlaps"));
        }
        action
    }

    /// The menu by itself, for a pane that has the window to itself: with
    /// two or more logs beside A there is one to pick there too.
    fn menu_alone(&self, ui: &mut egui::Ui) -> Option<PairAction> {
        if self.others.len() > 1 {
            self.menu(ui)
        } else {
            None
        }
    }

    /// The name of the log compared, as a button that lists every log open
    /// and compares the one clicked.
    fn menu(&self, ui: &mut egui::Ui) -> Option<PairAction> {
        let b = self.others.compared()?;
        let mut action = None;
        let title = format!(
            "{} {} \u{23f7}",
            self.others.letter(),
            self.name(self.others.compared_place() + 1)
        );
        let window = ui.ctx().content_rect().size();
        // a click on A's row, which picks nothing, leaves the menu open
        let config = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let (button, _) = egui::containers::menu::MenuButton::new(title)
            .config(config)
            .ui(ui, |ui| {
                // as wide as the rows need where the window has the room
                ui.set_max_width((window.x - 32.0).min(720.0));
                ui.style_mut().override_text_style = Some(egui::TextStyle::Monospace);
                egui::ScrollArea::vertical()
                    .max_height(window.y * 0.7)
                    .show(ui, |ui| {
                        let rows = self.menu_rows();
                        let compared = self.others.compared_place();
                        let mut rows = rows.into_iter();
                        if let Some(text) = rows.next() {
                            // there is nothing to compare A with in A
                            let row = egui::Button::selectable(false, text)
                                .stroke(egui::Stroke::NONE)
                                .wrap()
                                .sense(egui::Sense::hover());
                            hover(ui.add(row), about(self.a, self.a_path));
                        }
                        for (place, (text, other)) in rows.zip(self.others.iter()).enumerate() {
                            let row = egui::Button::selectable(place == compared, text).wrap();
                            let row = hover(ui.add(row), about(&other.log, other.path.as_deref()));
                            if row.clicked() {
                                action = Some(PairAction::Pick(place));
                                ui.close();
                            }
                        }
                    });
            });
        hover(button, about(&b.log, b.path.as_deref()));
        action
    }

    /// The rows of the menu, A first: letter, ID, name, how the log lines
    /// up, and where it lies when it shares no time with A. Padded into
    /// columns, for a font whose characters are all as wide.
    fn menu_rows(&self) -> Vec<String> {
        let id = |log: &LoadedLog| log.sysid().map_or_default(|id| format!("ID {id}"));
        let logs = std::iter::once(self.a).chain(self.others.iter().map(|other| &*other.log));
        let ids: Vec<String> = logs.map(id).collect();
        let widest = |texts: &[String]| texts.iter().map(|s| s.chars().count()).max();
        let id_width = widest(&ids).unwrap_or_default();
        let name_width = widest(&self.names).unwrap_or_default();
        let hows = std::iter::once(String::new()).chain(self.others.iter().map(|other| {
            let apart = align::apart(self.a.time_range(), other.log.time_range(), other.offset());
            match apart {
                Some(apart) => format!("{}   {apart}", placed(other)),
                None => placed(other),
            }
        }));
        let letters = std::iter::once(Letter::A).chain((0..).map(Letter::of_other));
        letters
            .zip(&ids)
            .zip(&self.names)
            .zip(hows)
            .map(|(((letter, id), name), how)| {
                // no column of IDs when no log has one
                let id = if id_width == 0 {
                    String::new()
                } else {
                    format!("{id:id_width$}   ")
                };
                format!("{letter}   {id}{name:name_width$}   {how}")
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// What the log at `place` is called, A at 0.
    fn name(&self, place: usize) -> &str {
        self.names.get(place).map_or("", String::as_str)
    }
}

/// How a log beside A was placed, as the menu says it: `by UTC, +12.0 s`.
fn placed(other: &Other) -> String {
    let how = match other.by_hand {
        Some(_) => "by hand",
        // By UTC puts no two times together, and needs none
        None if other.lineup.at.is_none() && other.lineup.took != Way::Utc => {
            return "nothing to line up".to_string();
        }
        None => other.lineup.took.phrase(),
    };
    // to the tenth, and no minus on a zero
    let tenths = (other.offset() * 10.0).round() / 10.0 + 0.0;
    format!("{how}, {tenths:+.1} s")
}

/// What a hover on a log's name adds to it: the whole path, and the
/// vehicle's ID. None when neither is known.
fn about(log: &LoadedLog, path: Option<&Path>) -> Option<String> {
    let path = path.map(|path| path.display().to_string());
    let id = log.sysid().map(|id| format!("MAVLink system ID {id}"));
    let lines: Vec<String> = path.into_iter().chain(id).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// `response` with a hover that says `text`, if there is any.
fn hover(response: egui::Response, text: Option<String>) -> egui::Response {
    match text {
        Some(text) => response.on_hover_text(text),
        None => response,
    }
}

/// The line an export's window starts with while B is open: the log it
/// writes is A.
fn from_a(ui: &mut egui::Ui, b_open: bool, log: &LoadedLog) {
    if b_open {
        ui.label(format!("From A: {}", log.name));
    }
}

/// `error` in red, in a quarter of the window's height at most, past which
/// it scrolls: it names every file that did not open, which for a folder of
/// hundreds would leave the plot or the start screen's buttons no room.
/// It stays where it is scrolled to unless `scroll_to` moves it.
fn error_text(ui: &mut egui::Ui, error: &str, scroll_to: Option<f32>) {
    let text = egui::RichText::new(error).color(ui.visuals().error_fg_color);
    let most = ui.ctx().content_rect().height() / 4.0;
    let mut area = egui::ScrollArea::vertical()
        .max_height(most)
        // the panel above the plot offers the height it had with the last
        // text, which must not hold a longer one down
        .min_scrolled_height(most)
        .auto_shrink([false, true]);
    if let Some(offset) = scroll_to {
        area = area.vertical_scroll_offset(offset);
    }
    area.show(ui, |ui| ui.add(egui::Label::new(text).wrap()));
}

/// That the formats `wanted`, which files that did not open have, may open
/// one day, and a link to where to ask for each. Under the error, and not
/// in what scrolls there, so that a long list of files does not hide it;
/// and in one line above the plot, whose room it takes.
fn ask(ui: &mut egui::Ui, wanted: &[Wanted]) {
    let Some(considered) = considered(wanted) else {
        return;
    };
    ui.label(considered);
    for &format in wanted {
        let label = match wanted {
            [_] => ASK_LABEL.to_string(),
            _ => ask_label(format),
        };
        ui.add(style::link(label, format.url()))
            .on_hover_text(format.url());
    }
}

/// What an error says of the formats that may open one day, None without
/// one: `Support for .tlog and .ulg is being considered.`.
fn considered(wanted: &[Wanted]) -> Option<String> {
    let names: Vec<String> = wanted
        .iter()
        .map(|format| format!(".{}", format.extension()))
        .collect();
    (!names.is_empty()).then(|| format!("Support for {} is being considered.", names.join(" and ")))
}

/// The link after [`considered`] for a format alone.
const ASK_LABEL: &str = "Ask for it on GitHub";

/// The link for a format beside others, and on the start screen under
/// [`FORMATS_HINT`].
fn ask_label(format: Wanted) -> String {
    format!("Ask for .{} on GitHub", format.extension())
}

/// Ask `dialog` for one or more logs, in the order of their names. None
/// chosen when it is canceled.
#[cfg(not(target_arch = "wasm32"))]
fn choose_logs(dialog: rfd::FileDialog) -> Vec<PathBuf> {
    let chosen = dialog
        .add_filter("Dataflash log", &["bin", "BIN"])
        .pick_files();
    order::by_name(chosen.unwrap_or_default())
}

/// Why a file the browser handed over did not open: a dropped folder
/// arrives as an entry with no file behind it, where the chooser takes
/// files only.
#[cfg(any(target_arch = "wasm32", test))]
fn unreadable(name: &str, via: Via) -> String {
    let hint = match via {
        Via::Drop => " A folder cannot be opened; drop the log file itself.",
        Via::Chooser => "",
    };
    format!("{name}: the browser could not read it.{hint}")
}

/// What the shade over the window says while `files` are dragged over
/// it.
fn drop_text(files: usize) -> &'static str {
    if files > 1 {
        "Drop the logs to compare them: the first by name as A"
    } else {
        "Drop the log to open it"
    }
}

/// The hover text of File > Compare with…, whose next log is `letter`.
fn compare_hint(letter: Letter) -> String {
    format!("Open another log as {letter}, beside this one, or several at once")
}

/// The window's title: `flight.bin - Aftermission`, with another log
/// `compared` `flight.bin vs baseline.bin - Aftermission`, and with `more`
/// open besides `flight.bin vs baseline.bin and 2 more - Aftermission`.
fn window_title(a: &str, compared: Option<&str>, more: usize) -> String {
    match compared {
        Some(b) if more > 0 => format!("{a} vs {b} and {more} more - Aftermission"),
        Some(b) => format!("{a} vs {b} - Aftermission"),
        None => format!("{a} - Aftermission"),
    }
}

/// Name the window after the logs.
#[cfg(not(target_arch = "wasm32"))]
fn set_title(ctx: &Context, title: &str) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.to_string()));
}

/// Name the tab after the logs. eframe's web runner acts on no viewport
/// command but the screenshot, and warns about each other one, so the
/// title goes to the document itself.
#[cfg(target_arch = "wasm32")]
fn set_title(_ctx: &Context, title: &str) {
    if let Some(document) = web_sys::window().and_then(|w| w.document()) {
        document.set_title(title);
    }
}

/// The side panel's width, until it is dragged.
const SIDE_WIDTH: f32 = 320.0;
/// The map's width, until it is dragged.
const MAP_WIDTH: f32 = 420.0;
/// The least width a plot is of use in.
const PLOT_WIDTH: f32 = 240.0;
/// The button that shows the side panel in a narrow window.
const FIELDS_LABEL: &str = "Fields";
/// The events' tab, and the button that shows them in a short window.
const EVENTS_LABEL: &str = "Events";
/// The height under which the events have no room below the plot, where
/// their panel is as high as it starts out and two logs are compared.
const SHORT_HEIGHT: f32 = 550.0;
/// The height from which a short window still says what the mouse does on
/// the plot, as a small laptop's browser is.
const HINT_HEIGHT: f32 = 450.0;

/// Whether a window `width` points wide has room for only one of the side
/// panel, the plot and the map, as a phone's has.
fn one_pane(width: f32) -> bool {
    width < SIDE_WIDTH + PLOT_WIDTH
}

/// The widest a pane may be where it and the plot share `width` points:
/// where the panes take turns, one leaves the plot its least width, also
/// when it was dragged wider in a wider window.
fn pane_limit(room: Room, width: f32) -> f32 {
    match room {
        Room::Two => width - PLOT_WIDTH,
        Room::All | Room::One => f32::INFINITY,
    }
}

/// The id a pane's width is kept under: where the panes take turns it has
/// one of its own, so that the limit there does not narrow the pane in a
/// wide window.
fn pane_id(room: Room, wide: &'static str, narrow: &'static str) -> &'static str {
    if room == Room::Two { narrow } else { wide }
}

/// The toggles and the filter above the events or the parameters. In one
/// row or wrapped, as `rows` says.
pub(crate) fn toolbar(ui: &mut egui::Ui, rows: ToolbarRows, add: impl FnOnce(&mut egui::Ui)) {
    match rows {
        ToolbarRows::One => ui.horizontal(add),
        ToolbarRows::Wrapped => ui.horizontal_wrapped(add),
    };
}

/// How [`toolbar`] lays out what a narrow panel has no room for in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolbarRows {
    /// In one row, whose end is cut off: under the plot, more rows would
    /// take the list's height.
    One,
    /// In as many rows as it takes: where the list has the plot's place it
    /// has the height for them, and where one pane has the window, no panel
    /// can be made wider to reach the end of the row.
    Wrapped,
}

/// Where to pick a field, for an empty plot.
fn pick_hint(side_shown: bool, room: Room) -> &'static str {
    if side_shown {
        "Pick fields in the panel on the left to plot them."
    } else if room != Room::All {
        "Press Fields above to pick what to plot."
    } else {
        "Turn on View > Side panel to pick fields to plot."
    }
}

/// The width the transport takes in one row, with about a hundred points
/// of slider.
const TRANSPORT_WIDTH: f32 = 520.0;
/// The least width of the row that holds the slider, the speed and Follow
/// when the transport takes two: 80 points of slider.
const SEEK_ROW_WIDTH: f32 = 216.0;
/// What the time of day adds to [`TRANSPORT_WIDTH`] on the UTC axis.
const CLOCK_WIDTH: f32 = 80.0;

/// What the start screen says under the name.
const TAGLINE: &str =
    "Post-mission review of ArduPilot logs: plots, the map, events and parameters.";
/// The start screen's main button.
const OPEN_LABEL: &str = "Open log\u{2026}";
/// What the start screen's main button is for, said under it.
const OPEN_FOR: &str = "For a dataflash .bin log from an ArduPilot flight controller.";
/// Where the file goes, for the browser, where picking a file can look
/// like sending it.
const PRIVACY: &str = "Your log stays on this device. It is read in this browser tab and is not \
                       uploaded.";
/// The View menu's item that starts the tiles over.
const RELOAD_TILES: &str = "Reload map tiles";
/// The hover text of [`RELOAD_TILES`].
const RELOAD_TILES_HINT: &str =
    "Asks again for tiles that did not come. Tiles kept on disk are not asked for again.";
/// The start screen's button for the demo flight.
const DEMO_LABEL: &str = "Try the demo";
/// The hover text of [`DEMO_LABEL`].
const DEMO_HINT: &str = "An invented survey flight, generated here";
/// The start screen's button for the demo pair.
const DEMO_PAIR_LABEL: &str = "Try a comparison";
/// The hover text of what opens the demo pair: [`DEMO_PAIR_LABEL`] and
/// File > Open demo pair.
const DEMO_PAIR_HINT: &str = "The demo flight as A, and a second sortie as B to compare it with";
/// The start screen's button for the demo fleet.
const DEMO_FLEET_LABEL: &str = "Try a fleet";
/// The hover text of what opens the demo fleet: [`DEMO_FLEET_LABEL`] and
/// File > Open demo fleet.
const DEMO_FLEET_HINT: &str =
    "Six invented vehicles on one mission, one of which turned back early";
/// What Automatic does with several logs beside A, in the hover text of the
/// alignment's box: on the choice itself it would cover the one under it.
const AUTOMATIC_HINT: &str = "Automatic: logs that share time go by UTC, also through one another; \
                              a group apart from A goes at arming";
/// The same with one log beside A, where there is no group to speak of.
const AUTOMATIC_PAIR_HINT: &str =
    "Automatic: by UTC a log that shares time with A, at arming any other";
/// What does not open, said where the open button is, for whoever has
/// both kinds of log from a flight.
const FORMATS_HINT: &str = "Telemetry logs (.tlog) and PX4 logs (.ulg) do not open here. \
                            Support for them is being considered.";
/// The app's page, which About links to.
const REPOSITORY: &str = "https://github.com/Poholos/aftermission";
/// The app's name, on the start screen and as the title of a window with
/// no log.
const APP_NAME: &str = "Aftermission";
/// Why an item that works on a log is disabled without one.
const NEED_LOG: &str = "Open a log first";
/// File > Open's key: Ctrl+O, or Cmd+O on a Mac.
const OPEN_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
/// File > Close's key on the desktop: Ctrl+W, or Cmd+W on a Mac.
const CLOSE_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::W);
/// The hover text of File > Close.
const CLOSE_HINT: &str = "Close the log, and any beside it, and go back to the start screen";
/// The widest the start screen's column of text gets, in points: about
/// 70 characters a line at the body size, past which a centered
/// paragraph is hard to read.
const START_WIDTH: f32 = 480.0;
/// Width of each of the start screen's demo buttons, in points. The main
/// button spans them all.
const START_BUTTON_WIDTH: f32 = 150.0;
/// Height of the start screen's main button, in points: twice a menu row,
/// so that it is the first thing seen.
const START_BUTTON_HEIGHT: f32 = 40.0;
/// Size of the name on the start screen, in points: half as large again
/// as a heading, so the screen reads as a title page.
const START_TITLE_SIZE: f32 = 28.0;
/// The least space kept above and below the start screen's column, in
/// points.
const START_MARGIN: f32 = 12.0;

/// The View menu's item for the map's tiles, which come from `server`.
fn tiles_item(server: &str) -> String {
    format!("Map tiles from {server}")
}

/// What does leave the browser once a log is open, said with [`PRIVACY`]
/// so that line does not promise more than it keeps: the tiles asked for
/// show their `server` where the vehicle was. Not said once the tiles are
/// off, when it would no longer be true.
fn tiles_note(server: &str) -> String {
    let item = tiles_item(server);
    format!("The map does ask {server} for tiles of the area flown. View > {item} turns that off.")
}

/// The lines under the start screen's main button. In the browser the
/// privacy lines come next, in view when the file chooser opens: where
/// the log goes, and what the map asks for while its tiles are on.
fn open_lines(platform: Platform, settings: &Settings) -> Vec<String> {
    let mut lines = vec![OPEN_FOR.to_string()];
    if platform == Platform::Browser {
        lines.push(PRIVACY.to_string());
        if settings.online_tiles {
            lines.push(tiles_note(&settings.tile_server.name(platform)));
        }
    }
    lines
}

/// The line that opens the start screen's text, under its buttons, with
/// the open dialog's key as `shortcut` names it.
fn drop_hint(platform: Platform, shortcut: &str) -> String {
    let onto = match platform {
        Platform::Browser => "page",
        Platform::Desktop => "window",
    };
    format!(
        "Or drop a log onto the {onto}, or press {shortcut}. Several dropped or chosen \
         together open to compare."
    )
}

/// What is said of `files` left unread because as many logs opened as may.
/// It outlasts them: the notice stays when logs close.
fn unread_text(files: usize) -> String {
    let left = left_unread(files);
    format!("{left}: no more than {MAX_LOGS} logs open at once")
}

/// What is said of `files` left unread where the browser read `read`, as
/// many as there was room for, and too few of them opened to fill it.
#[cfg(any(target_arch = "wasm32", test))]
fn cut_text(files: usize, read: usize) -> String {
    let left = left_unread(files);
    let are = if read == 1 { "is" } else { "are" };
    format!("{left}: no more than {read} {are} read at once")
}

fn left_unread(files: usize) -> String {
    if files == 1 {
        "1 file left unread".to_string()
    } else {
        format!("{files} files left unread")
    }
}

/// Why no more logs open beside A.
fn full_text() -> String {
    format!("{MAX_LOGS} logs are open, as many as may be: close one first.")
}

/// What an item that waits for a job says while it waits.
const WAIT_JOB: &str = "Wait for the running job";

/// Why an export item is disabled: a running job comes first, then no log
/// to export from, then what the item itself lacks.
fn disabled_reason(idle: bool, has_log: bool, reason: &str) -> &str {
    if !idle {
        WAIT_JOB
    } else if !has_log {
        "Open a log first"
    } else {
        reason
    }
}

impl eframe::App for AftermissionApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.save(storage);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::demo;
    use crate::picks::Picked;
    use crate::picks::testpicks::{chosen, dropped, files};
    use crate::tileserver::{Chosen, TileServer};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    /// Write the synthetic log, open it and wait for the model.
    fn opened(dir: &Path) -> AftermissionApp {
        let path = dir.join("flight.bin");
        std::fs::write(&path, crate::model::testlog::bytes()).unwrap();
        let mut app = AftermissionApp::default();
        // tests draw the map without downloading anything
        app.settings.online_tiles = false;
        reopen(&mut app, &path);
        assert_eq!(app.settings.recent, [path]);
        app
    }

    /// Open `path` in `app` and wait until the job is done.
    fn reopen(app: &mut AftermissionApp, path: &Path) {
        let ctx = Context::default();
        app.open_paths(vec![path.to_path_buf()], &ctx);
        assert!(app.job.is_some(), "the open runs in the background");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.job.is_some() {
            assert!(std::time::Instant::now() < deadline, "{:?}", app.error);
            app.poll(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // a failed open keeps the log before, so the error is what tells
        assert!(app.error.is_none(), "{:?}", app.error);
        assert!(app.log().is_some());
    }

    /// The app in a window with room for every panel.
    fn harness(app: &mut AftermissionApp) -> Harness<'_> {
        Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui(|ui| app.show(ui))
    }

    /// Run a frame of the app and look at it.
    fn with_ui(app: &mut AftermissionApp, check: impl FnOnce(&mut Harness<'_>)) {
        let mut harness = harness(app);
        harness.run();
        check(&mut harness);
    }

    /// [`with_ui`] while a job runs: the spinner asks for frames without
    /// end, so the run stops at the step limit rather than when the window
    /// is still.
    fn with_busy_ui(app: &mut AftermissionApp, check: impl FnOnce(&mut Harness<'_>)) {
        let mut harness = harness(app);
        harness.run_ok();
        check(&mut harness);
    }

    /// Start an export of `path` that runs until the returned sender fires,
    /// so what the window shows while a job runs can be checked with no
    /// race against the job's end. It ends with the summary "Released".
    fn hold_job(app: &mut AftermissionApp, ctx: &Context, path: PathBuf) -> mpsc::Sender<()> {
        let (release, held) = mpsc::channel::<()>();
        let label = format!("Writing {}", worker::file_name(&path));
        app.job = Some(Job::run(
            Kind::Export,
            path.display().to_string(),
            label,
            ctx.clone(),
            move || {
                let _ = held.recv();
                Ok(Done::Exported {
                    path,
                    summary: "Released".into(),
                })
            },
        ));
        release
    }

    #[test]
    fn the_about_dialog_names_the_commit_ci_built() {
        assert_eq!(
            version_line(Some("49d52b1")),
            format!("Aftermission {VERSION} (49d52b1)")
        );
        assert_eq!(version_line(None), format!("Aftermission {VERSION}"));
    }

    #[test]
    fn without_a_log_the_window_says_how_to_open_one() {
        let mut app = AftermissionApp::default();
        with_ui(&mut app, |harness| {
            // with no side panel beside it, the screen is centered in
            // the window
            let title = harness.get_by_label(APP_NAME).rect();
            let window = harness.ctx.content_rect();
            assert!(
                (title.center().x - window.center().x).abs() < 1.0,
                "{title:?} in {window:?}"
            );
            harness.get_by_label(TAGLINE);
            harness.get_by_label(OPEN_LABEL);
            harness.get_by_label_contains("Or drop a log onto the window, or press ");
            let lines = open_lines(Platform::Desktop, &Settings::default());
            for line in lines.iter().map(String::as_str).chain([FORMATS_HINT]) {
                harness.get_by_label(line);
            }
            for (label, format) in [
                ("Ask for .tlog on GitHub", Wanted::Telemetry),
                ("Ask for .ulg on GitHub", Wanted::Px4),
            ] {
                assert_eq!(opens(harness, label), format.url());
            }
        });
    }

    /// The page that a click on the link `label` opens, in a new tab.
    fn opens(harness: &mut Harness<'_>, label: &str) -> String {
        harness.get_by_label(label).click();
        // one frame a step, since the next one's output replaces it
        for _ in 0..4 {
            harness.step();
            for command in &harness.output().platform_output.commands {
                if let egui::OutputCommand::OpenUrl(open) = command {
                    assert!(open.new_tab, "{label} leaves the page");
                    return open.url.clone();
                }
            }
        }
        panic!("{label} opens nothing");
    }

    #[test]
    fn a_format_that_does_not_open_comes_with_where_to_ask_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let [tlog, ulg, ulg2, notes] = ["a.tlog", "b.ulg", "c.ulg", "d.txt"].map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"no log").unwrap();
            path
        });
        let considered = "Support for .ulg is being considered.";
        // on the start screen, and above the plot of the log that stayed
        for mut app in [AftermissionApp::default(), opened(dir.path())] {
            app.settings.online_tiles = false;
            app.open_paths(vec![ulg.clone()], &ctx);
            wait(&mut app, &ctx);
            with_ui(&mut app, |harness| {
                harness.get_by_label_contains("b.ulg is a PX4 log");
                harness.get_by_label(considered);
                assert!(harness.query_by_label(FORMATS_HINT).is_none());
                assert_eq!(opens(harness, ASK_LABEL), Wanted::Px4.url());
            });

            // of several files each format once, in their order
            app.open_paths(vec![tlog.clone(), ulg.clone(), ulg2.clone()], &ctx);
            wait(&mut app, &ctx);
            with_ui(&mut app, |harness| {
                harness.get_by_label("Support for .tlog and .ulg is being considered.");
                assert!(harness.query_by_label(ASK_LABEL).is_none());
                for format in Wanted::ALL {
                    assert_eq!(opens(harness, &ask_label(format)), format.url());
                }
            });

            // and none for a file of another kind
            app.open_paths(vec![notes.clone()], &ctx);
            wait(&mut app, &ctx);
            with_ui(&mut app, |harness| {
                assert!(harness.query_by_label(ASK_LABEL).is_none());
            });
        }

        // beside A the error names the letter, and asks as well
        let mut app = opened(dir.path());
        app.compare_paths(vec![tlog.clone()], &ctx);
        wait(&mut app, &ctx);
        assert!(app.error_text().unwrap().starts_with("B: a.tlog is a "));
        assert_eq!(app.error.unwrap().wanted, [Wanted::Telemetry]);
    }

    #[test]
    fn about_links_to_the_app_without_leaving_the_page() {
        let mut app = AftermissionApp {
            about_open: true,
            ..AftermissionApp::default()
        };
        with_ui(&mut app, |harness| {
            assert_eq!(opens(harness, REPOSITORY), REPOSITORY);
        });
    }

    #[test]
    fn the_browser_is_told_where_the_log_goes_and_what_the_map_asks_for() {
        let tiles_on = Settings::default();
        assert!(tiles_on.online_tiles);
        let tiles_off = Settings {
            online_tiles: false,
            ..Settings::default()
        };
        assert_eq!(
            open_lines(Platform::Browser, &tiles_on),
            [
                OPEN_FOR,
                PRIVACY,
                "The map does ask OpenStreetMap for tiles of the area flown. View > Map \
                 tiles from OpenStreetMap turns that off."
            ]
        );
        // it names the server chosen, and nothing of a key in its address
        for (address, name) in [
            ("https://example.com?key=abc&at={z}/{x}/{y}", "example.com"),
            ("https://example.com/abc/{z}/{x}", "another server"),
            ("https://abc@example.com/{z}/{x}/{y}", "another server"),
        ] {
            let elsewhere = Settings {
                tile_server: another(address),
                ..Settings::default()
            };
            let lines = open_lines(Platform::Browser, &elsewhere);
            assert_eq!(lines[2], tiles_note(name));
            assert!(lines[2].contains(&tiles_item(name)));
            assert!(!lines[2].contains("abc"));
        }
        // with the tiles off the map asks for nothing, and nothing says it does
        assert_eq!(
            open_lines(Platform::Browser, &tiles_off),
            [OPEN_FOR, PRIVACY]
        );
        for settings in [&tiles_on, &tiles_off] {
            assert_eq!(open_lines(Platform::Desktop, settings), [OPEN_FOR]);
        }
        assert_eq!(
            drop_hint(Platform::Browser, "Ctrl+O"),
            "Or drop a log onto the page, or press Ctrl+O. Several dropped or chosen \
             together open to compare."
        );
        assert_eq!(
            drop_hint(Platform::Desktop, "Ctrl+O"),
            "Or drop a log onto the window, or press Ctrl+O. Several dropped or chosen \
             together open to compare."
        );
        // the item is there to untick before a log is open
        let mut app = AftermissionApp::default();
        with_ui(&mut app, |harness| {
            harness.get_by_label("View").click();
            harness.run();
            assert!(
                !harness
                    .get_by_label("Map tiles from OpenStreetMap")
                    .accesskit_node()
                    .is_disabled()
            );
        });
    }

    fn another(address: &str) -> TileServer {
        TileServer {
            chosen: Chosen::Another,
            address: address.to_string(),
            ..TileServer::default()
        }
    }

    const ADDRESS: &str = "https://example.com/{z}/{x}/{y}.png";

    /// The app at `platform`, which a page's tests can look at too.
    fn on_platform(platform: Platform, app: AftermissionApp) -> Harness<'static, AftermissionApp> {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_ui_state(
                move |ui, app: &mut AftermissionApp| app.show_on(platform, ui),
                app,
            );
        harness.run();
        harness
    }

    /// Open View > Tile server.
    fn open_tile_window(harness: &mut Harness<'_, AftermissionApp>) {
        press(harness, "View");
        press(harness, "Tile server\u{2026}");
        assert!(harness.state().tile_window.is_some());
    }

    /// Type `text` in the window's field called `field`, in place of what
    /// is there.
    fn retype(harness: &mut Harness<'_, AftermissionApp>, field: &str, text: &str) {
        let node = |harness: &Harness<'_, AftermissionApp>| {
            harness
                .get_by_role_and_label(egui::accesskit::Role::TextInput, field)
                .rect()
                .center()
        };
        let at = node(harness);
        click_at(harness, at);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.key_press(egui::Key::Backspace);
        harness.run();
        harness
            .get_by_role_and_label(egui::accesskit::Role::TextInput, field)
            .type_text(text);
        harness.run();
    }

    fn held(harness: &Harness<'_, AftermissionApp>, button: &str) -> bool {
        harness.get_by_label(button).accesskit_node().is_disabled()
    }

    const CREDIT: &str = "Credit, shown in the map's corner";

    #[test]
    fn a_tile_server_is_named_from_the_start_screen_on() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let mut harness = on_platform(Platform::Desktop, app);
        open_tile_window(&mut harness);
        // nothing has changed yet, and looking changes nothing
        assert!(held(&harness, "Apply"));
        // the other server's fields are for when it is chosen
        assert!(
            harness
                .get_by_role_and_label(egui::accesskit::Role::TextInput, "Address")
                .accesskit_node()
                .is_disabled()
        );
        press(&mut harness, "Cancel");
        assert!(harness.state().tile_window.is_none());
        assert!(!harness.state().settings.online_tiles);
        // its close button is a Cancel too
        open_tile_window(&mut harness);
        press(&mut harness, "Another server");
        retype(&mut harness, "Address", ADDRESS);
        // asked for again, the open window keeps what was typed; the strip
        // of the menu's button above the window is what can be clicked
        let view = harness.get_by_label("View").rect();
        click_at(&mut harness, view.center_top() + egui::vec2(0.0, 3.0));
        harness.run();
        press(&mut harness, "Tile server\u{2026}");
        assert!(!held(&harness, "Apply"));
        assert!(harness.query_all_by_value(ADDRESS).count() > 0);
        press(&mut harness, "Close window");
        assert!(harness.state().tile_window.is_none());
        assert_eq!(harness.state().settings.tile_server, TileServer::default());

        open_tile_window(&mut harness);
        press(&mut harness, "Another server");
        harness.get_by_label("Type the server's address");
        assert!(held(&harness, "Apply"));
        retype(&mut harness, "Address", "https://example.com/{z}/{x}");
        harness.get_by_label("The address has no {y}");
        assert!(held(&harness, "Apply"));
        retype(
            &mut harness,
            "Address",
            " https://example.com/{z}/{x}/{y}.png ",
        );
        retype(&mut harness, CREDIT, "Example Maps");
        assert!(!held(&harness, "Apply"));
        // nothing is used before Apply
        assert_eq!(harness.state().settings.tile_server, TileServer::default());

        press(&mut harness, "Apply");
        let expected = TileServer {
            credit: "Example Maps".into(),
            ..another(ADDRESS)
        };
        let settings = &harness.state().settings;
        assert_eq!(settings.tile_server, expected);
        assert!(settings.online_tiles, "it was named to be used");
        assert!(harness.state().tile_window.is_none());
        press(&mut harness, "View");
        harness.get_by_label("Map tiles from example.com");
    }

    #[test]
    fn only_a_change_to_the_server_in_use_turns_the_tiles_on() {
        let start = |server: TileServer| {
            let mut app = AftermissionApp::default();
            app.settings.online_tiles = false;
            app.settings.tile_server = server;
            let mut harness = on_platform(Platform::Desktop, app);
            open_tile_window(&mut harness);
            harness
        };
        let on = |harness: &Harness<'_, AftermissionApp>| {
            assert!(harness.state().tile_window.is_none(), "applied");
            harness.state().settings.online_tiles
        };

        // the credit alone
        let mut harness = start(another(ADDRESS));
        retype(&mut harness, CREDIT, "Example Maps");
        press(&mut harness, "Apply");
        assert!(!on(&harness));
        assert_eq!(harness.state().settings.tile_server.credit, "Example Maps");

        // an address typed and kept for later, a bad one among them, which
        // holds nobody who goes back to OpenStreetMap
        for (address, kept) in [(ADDRESS, ADDRESS), ("nonsense", "nonsense")] {
            let mut harness = start(TileServer::default());
            press(&mut harness, "Another server");
            retype(&mut harness, "Address", address);
            press(&mut harness, "OpenStreetMap");
            press(&mut harness, "Apply");
            assert!(!on(&harness), "{address}");
            let server = &harness.state().settings.tile_server;
            assert_eq!(server.chosen, Chosen::OpenStreetMap);
            assert_eq!(server.address, kept);
        }

        // the address in use, and the choice
        let mut harness = start(another(ADDRESS));
        retype(&mut harness, "Address", "https://example.com/b/{z}/{x}/{y}");
        press(&mut harness, "Apply");
        assert!(on(&harness));
        let mut harness = start(another(ADDRESS));
        press(&mut harness, "OpenStreetMap");
        press(&mut harness, "Apply");
        assert!(on(&harness));
        assert_eq!(harness.state().settings.tile_server.address, ADDRESS);
    }

    #[test]
    fn what_a_page_can_load_is_said_on_a_page_alone() {
        for (platform, said) in [(Platform::Desktop, 0), (Platform::Browser, 1)] {
            let mut app = AftermissionApp::default();
            app.settings.online_tiles = false;
            app.settings.tile_server = another("https://me@example.com/{z}/{x}/{y}");
            let mut harness = on_platform(platform, app);
            open_tile_window(&mut harness);
            for line in [
                "The server has to allow",
                "has to start with https. A server",
                "A browser does not take a user name",
            ] {
                assert_eq!(
                    harness.query_all_by_label_contains(line).count(),
                    said,
                    "{platform:?}: {line}"
                );
            }
            harness.get_by_label("The server sees which areas you look at.");
            harness.get_by_label("Its terms of use are yours to meet.");
        }
    }

    #[test]
    fn the_tile_window_fits_a_phone_either_way_up() {
        for (width, height) in [
            (320.0, 640.0),
            (375.0, 700.0),
            (520.0, 700.0),
            (640.0, 320.0),
        ] {
            let mut app = AftermissionApp::default();
            app.settings.online_tiles = false;
            app.settings.tile_server = another(&format!("{ADDRESS}{{key}}?{}", "k".repeat(90)));
            let mut harness = on_platform(Platform::Browser, app);
            open_tile_window(&mut harness);
            harness.set_size(egui::vec2(width, height));
            harness.run();
            harness.run();
            let window =
                egui::AreaState::load(&harness.ctx, egui::Id::unique(tileserver::WINDOW_ID))
                    .expect("the window has been drawn")
                    .rect();
            let screen = harness.ctx.content_rect();
            assert!(screen.contains_rect(window), "{width}: {window:?}");
            let field = harness
                .get_by_role_and_label(egui::accesskit::Role::TextInput, "Address")
                .rect();
            assert!(
                window.x_range().contains(field.left()),
                "{width}: {field:?}"
            );
            assert!(
                window.x_range().contains(field.right()),
                "{width}: {field:?}"
            );
            // what does not fit is a scroll away
            let cancel = harness.get_by_label("Cancel").rect();
            assert_eq!(
                window.contains_rect(cancel),
                height > 400.0,
                "{width}: {cancel:?}"
            );
            harness.hover_at(window.center());
            harness.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -2000.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
                source: egui::MouseWheelSource::Wheel,
            });
            harness.run_steps(30);
            let cancel = harness.get_by_label("Cancel").rect();
            assert!(window.contains_rect(cancel), "{width}: {cancel:?}");
        }
    }

    #[test]
    fn the_map_s_tiles_are_asked_for_again_from_the_menu() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let built = map::stand_in::on(&mut app.map, std::time::Duration::ZERO);
        app.settings.tile_server = another("https://example.com/{z}/{x}/{y}?key=abc");
        let mut harness = on_platform(Platform::Desktop, app);
        let hover = |harness: &mut Harness<'_, AftermissionApp>, why: &str| {
            press(harness, "View");
            assert!(held(harness, RELOAD_TILES), "{why}");
            harness.get_by_label(RELOAD_TILES).hover();
            harness.run();
            assert!(harness.query_all_by_label(why).count() > 0, "{why}");
            press(harness, "View");
        };
        hover(&mut harness, "The map's tiles are off");
        assert!(built.borrow().is_empty());

        harness.state_mut().settings.online_tiles = true;
        harness.run();
        assert_eq!(built.borrow().len(), 1);
        press(&mut harness, "View");
        // the menu names the server, and nothing on screen its key
        harness.get_by_label("Map tiles from example.com");
        assert_eq!(harness.query_all_by_label_contains("abc").count(), 0);
        press(&mut harness, RELOAD_TILES);
        assert_eq!(built.borrow().len(), 2);

        harness.state_mut().settings.tile_server = another("https://example.com/{z}/{x}");
        harness.run();
        press(&mut harness, "View");
        harness.get_by_label("Map tiles from another server");
        press(&mut harness, "View");
        hover(&mut harness, map::NOT_USABLE);
        assert_eq!(built.borrow().len(), 2);

        let mut harness = on_platform(Platform::Desktop, AftermissionApp::default());
        hover(&mut harness, NEED_LOG);
    }

    #[test]
    fn the_tile_window_takes_the_keys_that_are_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = on_platform(Platform::Desktop, opened(dir.path()));
        harness.state_mut().settings.tile_server = another(ADDRESS);
        open_tile_window(&mut harness);
        harness.key_press_modifiers(CTRL_W, egui::Key::W);
        harness.run();
        assert!(harness.state().log().is_some() && harness.state().tile_window.is_some());

        // Space is the address field's while it has the keyboard
        retype(&mut harness, "Address", "a");
        harness.key_press(egui::Key::Space);
        harness.run();
        assert!(!harness.state().playback.is_playing());
        harness.ctx.memory_mut(egui::Memory::stop_text_input);
        harness.run();
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(harness.state().playback.is_playing());
    }

    #[test]
    fn what_the_view_menu_shows_beside_a_log_waits_for_one() {
        let panels = [
            "Time axis",
            "Mode bands",
            "Side panel",
            "Map",
            "Events and parameters",
        ];
        let enabled = |app: &mut AftermissionApp| -> Vec<bool> {
            let mut enabled = Vec::new();
            with_ui(app, |harness| {
                harness.get_by_label("View").click();
                harness.run();
                enabled.extend(
                    panels
                        .iter()
                        .map(|item| !harness.get_by_label(item).accesskit_node().is_disabled()),
                );
            });
            enabled
        };
        assert_eq!(enabled(&mut AftermissionApp::default()), [false; 5]);
        // each says why when hovered
        for item in panels {
            with_ui(&mut AftermissionApp::default(), |harness| {
                harness.get_by_label("View").click();
                harness.run();
                harness.get_by_label(item).hover();
                harness.run();
                harness.get_by_label(NEED_LOG);
            });
        }
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(enabled(&mut opened(dir.path())), [true; 5]);
    }

    #[test]
    fn the_start_screen_shows_the_open_under_way() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        let (release, held) = mpsc::channel::<()>();
        app.job = Some(Job::run(
            Kind::Open(Slot::A),
            "held.bin".into(),
            "Indexing held.bin".into(),
            ctx.clone(),
            move || {
                let _ = held.recv();
                Err("released".into())
            },
        ));
        with_busy_ui(&mut app, |harness| {
            // in the status line and on the start screen
            let label = format!("Indexing held.bin{}", '\u{2026}');
            assert_eq!(harness.query_all_by_label(&label).count(), 2);
            for button in [OPEN_LABEL, DEMO_LABEL, DEMO_PAIR_LABEL, DEMO_FLEET_LABEL] {
                assert!(
                    harness.get_by_label(button).accesskit_node().is_disabled(),
                    "{button} waits"
                );
            }
        });
        release.send(()).unwrap();
        wait(&mut app, &ctx);
        with_ui(&mut app, |harness| {
            harness.get_by_label_contains("released");
            assert!(
                !harness
                    .get_by_label(OPEN_LABEL)
                    .accesskit_node()
                    .is_disabled()
            );
        });
    }

    #[test]
    fn the_start_screen_opens_the_demo_pair_and_the_fleet() {
        let ctx = Context::default();
        for (button, count, names) in [
            (DEMO_PAIR_LABEL, 2, ["demo.bin", "demo2.bin"]),
            (DEMO_FLEET_LABEL, 6, ["fleet1.bin", "fleet2.bin"]),
        ] {
            let mut app = AftermissionApp::default();
            app.settings.online_tiles = false;
            with_ui(&mut app, |harness| {
                harness.get_by_label(button).click();
                harness.run_ok();
            });
            wait(&mut app, &ctx);
            assert!(app.error.is_none(), "{:?}", app.error);
            assert_eq!(1 + app.others.len(), count);
            assert_eq!(app.log().unwrap().name, names[0]);
            assert_eq!(app.log_b().unwrap().name, names[1]);
        }
    }

    #[test]
    fn the_start_screen_s_demos_are_side_by_side_or_stacked() {
        for (width, stacked) in [(1280.0, false), (500.0, false), (375.0, true)] {
            let mut harness = in_browser(AftermissionApp::default());
            window(&mut harness, width, 700.0);
            let buttons = [DEMO_LABEL, DEMO_PAIR_LABEL, DEMO_FLEET_LABEL]
                .map(|label| harness.get_by_label(label).rect());
            let open = harness.get_by_label(OPEN_LABEL).rect();
            assert!(buttons.iter().all(|b| b.top() > open.bottom()));
            for pair in buttons.windows(2) {
                let what = format!("{width}: {pair:?}");
                assert!((pair[0].width() - pair[1].width()).abs() < 1.0, "{what}");
                if stacked {
                    assert!(pair[1].top() >= pair[0].bottom(), "{what}");
                    assert!((pair[0].left() - pair[1].left()).abs() < 1.0, "{what}");
                } else {
                    assert!(pair[1].left() >= pair[0].right(), "{what}");
                    assert!((pair[0].top() - pair[1].top()).abs() < 1.0, "{what}");
                }
            }
            let window = harness.ctx.content_rect();
            assert!(buttons.iter().all(|b| window.contains_rect(*b)), "{width}");
        }
    }

    #[test]
    fn closing_the_log_goes_back_to_the_start_screen() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let baseline = dir.path().join("baseline.bin");
        std::fs::write(&baseline, crate::model::testlog::bytes()).unwrap();
        compare(&mut app, &baseline);
        app.toggle_series(crate::model::SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        app.plot.seek(1.0);
        app.error = Some("B: gone.bin: no such file".into());
        assert_eq!(app.title(), "flight.bin vs baseline.bin - Aftermission");

        // not while a job runs, which may be reading the log
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        app.close(&ctx);
        assert!(app.log().is_some());
        release.send(()).unwrap();
        wait(&mut app, &ctx);

        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label(OPEN_LABEL).is_none());
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label(&close_item()).click();
            harness.run();
        });
        assert!(app.log().is_none() && app.log_b().is_none());
        assert_eq!(app.title(), "Aftermission", "the window names no log");
        assert!(app.error.is_none(), "B's error went with the pair");
        assert_eq!(app.plot.playhead(), None);
        with_ui(&mut app, |harness| {
            harness.get_by_label(OPEN_LABEL);
            harness.get_by_label("File").click();
            harness.run();
            assert!(
                harness
                    .get_by_label(&close_item())
                    .accesskit_node()
                    .is_disabled(),
                "nothing is left to close"
            );
        });

        // the series picked stay for the next log
        reopen(&mut app, &dir.path().join("flight.bin"));
        let picked: Vec<_> = app.plot.selected.iter().map(|s| s.title.clone()).collect();
        assert_eq!(picked.len(), 1, "{picked:?}");
        assert!(app.log_b().is_none());
    }

    #[test]
    fn a_field_checked_in_the_tree_goes_on_the_plot() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        // the filter unfolds the types it matches
        app.set_filter("roll");
        with_ui(&mut app, |harness| {
            harness.get_by_label("flight.bin");
            harness.get_by_label_contains("Copter, ");
            harness.get_by_label("Roll (deg)").click();
            harness.run();
            // the series chip, and the legend once the plot has drawn
            assert!(harness.get_all_by_label("ATT.Roll (deg)").count() >= 1);
        });
        assert_eq!(app.plot().selected.len(), 1);
        assert_eq!(app.plot().selected[0].key.label(), "ATT.Roll");
        assert!(app.plot().error.is_none());

        // with the filter gone the types fold again, ATT included, and the
        // instances show as nodes
        app.set_filter("");
        with_ui(&mut app, |harness| {
            harness.get_by_label("IMU (8)");
            assert!(harness.query_by_label("IMU[1]").is_none(), "folded");
            assert!(
                harness.query_by_label("Roll (deg)").is_none(),
                "folded again"
            );
            harness.get_by_label("IMU (8)").click();
            harness.run();
            harness.get_by_label("IMU[1]").click();
            harness.run();
            harness.get_by_label_contains("GyrX").click();
            harness.run();
        });
        assert_eq!(app.plot().selected.len(), 2);
        assert_eq!(app.plot().selected[1].key.label(), "IMU[1].GyrX");
    }

    #[test]
    fn the_map_shows_the_track_and_a_clicked_event_seeks_the_plot() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        with_ui(&mut app, |harness| {
            harness.get_by_label("Track from POS (3 points)");
            harness.get_by_label_contains("MSG  ArduCopter V4.7.0");
            harness.get_by_label_contains("ERR  Compass: resolved");
            harness.get_by_label_contains("MODE Loiter").click();
            harness.run();
        });
        assert_eq!(app.plot().cursor, Some(2.25));
        assert!(app.plot().readout.is_empty(), "nothing plotted yet");

        // parameter changes are listed only once their toggle is on
        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label_contains("4 -> 7").is_none());
            harness.get_by_label("Parameter changes").click();
            harness.run();
            harness
                .get_by_label_contains("PARM MIS_TOTAL 4 -> 7")
                .click();
            harness.run();
        });
        assert_eq!(app.plot().cursor, Some(2.32));

        // the panels can be turned off
        app.settings.show_map = false;
        app.settings.show_bottom = false;
        with_ui(&mut app, |harness| {
            assert!(
                harness
                    .query_by_label("Track from POS (3 points)")
                    .is_none()
            );
            assert!(harness.query_by_label_contains("MODE Loiter").is_none());
        });
    }

    #[test]
    fn a_click_in_the_events_list_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let app = opened(dir.path());
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
        harness.run();
        harness.get_by_label_contains("MODE Loiter").click();
        // the click's own frame: the seek is made, and the list is not
        // asked to follow it, which would scroll to the last of any rows
        // sharing its time
        harness.step();
        let app = harness.state_mut();
        assert_eq!(app.plot().cursor, Some(2.25));
        assert!(!*app.plot.follow_mut());
    }

    #[test]
    fn the_parameters_tab_lists_filters_and_a_clicked_change_seeks_the_plot() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        with_ui(&mut app, |harness| {
            harness.get_by_label("Parameters").click();
            harness.run();
            harness.get_by_label_contains("WPNAV_SPEED");
            harness.get_by_label_contains("ATC_RAT_RLL_P");
            // the changed parameter unfolds to its history
            harness.get_by_label_contains("MIS_TOTAL").click();
            harness.run();
            harness.get_by_label_contains("at boot");
            harness.get_by_label_contains("0:02.320").click();
            harness.run();
        });
        assert_eq!(app.settings.bottom_tab, BottomTab::Parameters);
        assert_eq!(app.plot().cursor, Some(2.32));

        // the toggles narrow the table
        with_ui(&mut app, |harness| {
            harness.get_by_label("Not default").click();
            harness.run();
            harness.get_by_label_contains("WPNAV_SPEED");
            harness.get_by_label_contains("MIS_TOTAL");
            assert!(harness.query_by_label_contains("ATC_RAT_RLL_P").is_none());
            assert!(harness.query_by_label_contains("SIM_RATE_HZ").is_none());
            harness.get_by_label("Changed after boot").click();
            harness.run();
            harness.get_by_label_contains("MIS_TOTAL");
            assert!(harness.query_by_label_contains("WPNAV_SPEED").is_none());
        });

        // the filter narrows by name, and to nothing
        with_ui(&mut app, |harness| {
            harness.get_by_label("Not default").click();
            harness.run();
            harness.get_by_label("Changed after boot").click();
            harness.run();
        });
        app.params_mut().set_filter("wpnav");
        with_ui(&mut app, |harness| {
            harness.get_by_label_contains("WPNAV_SPEED");
            assert!(harness.query_by_label_contains("MIS_TOTAL").is_none());
            assert!(harness.query_by_label_contains("ATC_RAT_RLL_P").is_none());
        });
        app.params_mut().set_filter("rtl");
        with_ui(&mut app, |harness| {
            harness.get_by_label("Nothing matches.");
        });

        // a log opened afresh starts with every history folded
        app.params_mut().set_filter("");
        let path = app.settings.recent[0].clone();
        reopen(&mut app, &path);
        with_ui(&mut app, |harness| {
            harness.get_by_label_contains("MIS_TOTAL");
            assert!(harness.query_by_label_contains("at boot").is_none());
        });
    }

    #[test]
    fn a_log_of_only_parameter_changes_says_they_are_toggled_off() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(1, "PARM", "QNf", &["TimeUS", "Name", "Value"])
            .unwrap();
        for (time, value) in [(1_000_000, 35.0), (4_000_000, 42.5)] {
            w.record(
                "PARM",
                &[
                    Value::U64(time),
                    Value::Str("FENCE_RADIUS".into()),
                    Value::F64(value),
                ],
            )
            .unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parm.bin");
        std::fs::write(&path, w.into_bytes()).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        reopen(&mut app, &path);
        with_ui(&mut app, |harness| {
            harness.get_by_label("Every kind this log has is toggled off.");
            harness.get_by_label("Parameter changes").click();
            harness.run();
            harness.get_by_label_contains("PARM FENCE_RADIUS 35 -> 42.5");
        });
    }

    #[test]
    fn the_bottom_panel_keeps_its_height_on_either_tab_and_after_a_drag() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        // enough parameters and events that both lists have to scroll
        let mut w = LogWriter::new();
        w.define(1, "PARM", "QNff", &["TimeUS", "Name", "Value", "Default"])
            .unwrap();
        w.define(2, "EV", "QB", &["TimeUS", "Id"]).unwrap();
        for i in 0..40u64 {
            w.record("EV", &[Value::U64(2_000_000 + i * 1000), Value::U64(10)])
                .unwrap();
        }
        for i in 0..120u64 {
            w.record(
                "PARM",
                &[
                    Value::U64(1_000_000),
                    Value::Str(format!("TEST_P{i:03}")),
                    Value::F64(i as f64),
                    Value::F64(0.0),
                ],
            )
            .unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many.bin");
        std::fs::write(&path, w.into_bytes()).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.settings.bottom_tab = BottomTab::Parameters;
        reopen(&mut app, &path);

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
        let height =
            |harness: &Harness<'_, AftermissionApp>| panel_rect(harness, "bottom_panel").height();
        // a table that scrolls does not grow the panel past its default
        harness.run();
        harness.get_by_label_contains("TEST_P000");
        let before = height(&harness);
        assert!(before < 200.0, "the panel grew to {before}");

        // nor does it shrink to one row or the empty message, and stay
        // there
        for filter in ["no-such-name", "TEST_P000", ""] {
            harness.state_mut().params_mut().set_filter(filter);
            harness.run();
            let now = height(&harness);
            assert!(
                (now - before).abs() < 1.0,
                "filtered to {filter:?}, the panel went from {before} to {now}"
            );
        }
        harness.get_by_label_contains("TEST_P000");

        // the events list holds it too
        harness.state_mut().settings.bottom_tab = BottomTab::Events;
        for filter in ["no-such-event", ""] {
            harness.state_mut().events_mut().set_filter(filter);
            harness.run();
            let now = height(&harness);
            assert!(
                (now - before).abs() < 1.0,
                "events filtered to {filter:?}, the panel went from {before} to {now}"
            );
        }
        // rows on screen, so the list itself held the height
        assert!(harness.get_all_by_label_contains("Armed").count() > 1);

        // dragged small on one tab, the panel stays small on the other
        harness.state_mut().settings.bottom_tab = BottomTab::Parameters;
        harness.run();
        drag_bottom_panel(&mut harness, 100.0);
        let small = height(&harness);
        assert!(
            (small - (before - 100.0)).abs() < 1.0,
            "the drag left the panel at {small}"
        );
        harness.state_mut().settings.bottom_tab = BottomTab::Events;
        harness.run();
        let now = height(&harness);
        assert!(
            (now - small).abs() < 1.0,
            "the events tab took the panel from {small} to {now}"
        );
        assert!(harness.get_all_by_label_contains("Armed").count() > 1);
    }

    /// Poll until the running job is done.
    fn wait(app: &mut AftermissionApp, ctx: &Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.job.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "the job did not finish"
            );
            app.poll(ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn the_csv_window_lists_the_columns_and_follows_the_plot() {
        use crate::model::SeriesKey;

        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let key = |type_name: &str, field: &str, instance| SeriesKey {
            type_name: type_name.into(),
            field: field.into(),
            instance,
        };
        // nothing plotted: nothing to export, and the menu says so
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Export").hover();
            harness.run();
            assert!(
                harness
                    .get_by_label("Plotted series as CSV\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
        });

        // Roll is a scaled integer field, GyrX a float32 one
        app.toggle_series(key("ATT", "Roll", None));
        app.toggle_series(key("IMU", "GyrX", Some(1)));
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Export").hover();
            harness.run();
            harness
                .get_by_label("Plotted series as CSV\u{2026}")
                .click();
            harness.run();
            // the window lists the columns about to be written
            let window = harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export CSV");
            window.get_by_label("time_s");
            window.get_by_label("ATT.Roll (deg)");
            window.get_by_label("IMU[1].GyrX (rad/s)");
            assert!(window.query_by_label("utc").is_none(), "no GPS clock");
            // the view shows the whole log, so there is no range to cut to
            assert!(
                window
                    .get_by_label("Only the time range in view")
                    .accesskit_node()
                    .is_disabled()
            );
            assert!(
                !window
                    .get_by_label("Save as\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
        });
        // with nothing left showing, the window offers no save
        let roll = key("ATT", "Roll", None);
        let gyr = key("IMU", "GyrX", Some(1));
        app.toggle_series(roll.clone());
        app.toggle_series(gyr.clone());
        with_ui(&mut app, |harness| {
            assert!(
                harness
                    .get_by_label("Save as\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
            harness.get_by_label("Cancel").click();
            harness.run();
            assert!(harness.query_by_label("Export CSV").is_none());
        });
        assert!(app.csv_dialog.is_none());

        // a job underneath the window closes it
        app.csv_dialog = Some(CsvDialog::default());
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        with_busy_ui(&mut app, |harness| {
            assert!(harness.query_by_label("Export CSV").is_none());
        });
        assert!(app.csv_dialog.is_none());
        release.send(()).unwrap();
        wait(&mut app, &ctx);
    }

    #[test]
    fn the_showing_series_export_to_csv_as_the_plot_has_them() {
        use crate::model::SeriesKey;

        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let key = |type_name: &str, field: &str, instance| SeriesKey {
            type_name: type_name.into(),
            field: field.into(),
            instance,
        };
        // Roll is a scaled integer field, GyrX a float32 one
        app.toggle_series(key("ATT", "Roll", None));
        app.toggle_series(key("IMU", "GyrX", Some(1)));
        with_ui(&mut app, |_| {});

        let export = csv_export(app.log().unwrap(), app.plot(), None);
        assert_eq!(
            export.header(),
            ["time_s", "ATT.Roll (deg)", "IMU[1].GyrX (rad/s)"]
        );
        assert_eq!(
            export.columns.iter().map(|c| c.digits).collect::<Vec<_>>(),
            [Digits::Double, Digits::Single]
        );
        let out = dir.path().join("out").join("flight.csv");
        std::fs::create_dir(out.parent().unwrap()).unwrap();
        app.export_csv_to(export.clone(), out.clone(), &ctx);
        assert_eq!(app.job.as_ref().unwrap().label, "Writing flight.csv");
        wait(&mut app, &ctx);
        assert_eq!(
            app.notice,
            Some(Notice {
                text: "Wrote flight.csv: 8 rows, 2 series".into(),
                error: false,
            })
        );
        assert_eq!(app.settings.export_dir.as_deref(), out.parent());
        // the gyro samples 10 us after each attitude sample
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "time_s,ATT.Roll (deg),IMU[1].GyrX (rad/s)\n\
             2.000000,0,\n\
             2.000010,,0.5\n\
             2.100000,1.5,\n\
             2.100010,,0.5\n\
             2.200000,3,\n\
             2.200010,,0.5\n\
             2.300000,4.5,\n\
             2.300010,,0.5\n"
        );
        with_ui(&mut app, |harness| {
            harness.get_by_label("Wrote flight.csv: 8 rows, 2 series");
        });

        // a file that cannot be written reports why, in the menu bar, and
        // its folder is not where the next dialog opens
        let bad = dir.path().join("no-such-folder").join("flight.csv");
        app.export_csv_to(export, bad.clone(), &ctx);
        wait(&mut app, &ctx);
        let notice = app.notice.clone().unwrap();
        assert!(notice.error);
        assert!(
            notice.text.starts_with(&bad.display().to_string()),
            "{}",
            notice.text
        );
        assert_eq!(app.settings.export_dir.as_deref(), out.parent());
        with_ui(&mut app, |harness| {
            harness.get_by_label(notice.text.as_str());
        });
    }

    /// What File > Export calls the track's export.
    const TRACK_ITEM: &str = "Track as GPX or KML\u{2026}";

    /// Open File > Export.
    fn open_exports(harness: &mut Harness<'_>) {
        harness.get_by_label("File").click();
        harness.run();
        harness.get_by_label("Export").hover();
        harness.run();
    }

    #[test]
    fn the_track_window_counts_what_the_file_will_hold() {
        let dir = tempfile::tempdir().unwrap();
        // a point a tenth of a second for 20 s, and no GPS clock
        let points: Vec<(f64, f64, f64)> = (0..=200)
            .map(|i| f64::from(i) / 10.0)
            .map(|t| (1.0 + t, 47.0 + t * 1e-5, 8.0))
            .collect();
        let path = dir.path().join("hop.bin");
        std::fs::write(&path, crate::model::testlog::track_bytes(&points)).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        reopen(&mut app, &path);
        let ctx = Context::default();
        app.toggle_series(crate::model::SeriesKey {
            type_name: "POS".into(),
            field: "Alt".into(),
            instance: None,
        });

        with_ui(&mut app, |harness| {
            open_exports(harness);
            harness.get_by_label(TRACK_ITEM).click();
            harness.run();
            let range = "Only the time range in view";
            let second = "One point a second, for a smaller file";
            let clock = "hop.bin has no GPS clock: its points carry no times";
            let window =
                harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export track");
            window.get_by_label("201 points, about 14 KB");
            window.get_by_label(clock);
            assert!(
                window.query_by_label_contains("From A").is_none(),
                "one log is open"
            );
            // the view shows the whole log, so there is no range to cut to
            assert!(window.get_by_label(range).accesskit_node().is_disabled());

            // a KML has no times to miss
            harness.get_by_label_contains("KML, the path").click();
            harness.run();
            harness.get_by_label("201 points, about 6 KB");
            assert!(harness.query_by_label(clock).is_none());
            harness.get_by_label(second).click();
            harness.run();
            harness.get_by_label("21 points, about 1 KB");
            harness.get_by_label(second).click();

            // the count follows the plot under the open window
            PlotPanel::zoom_to(&harness.ctx, 5.05..=7.05);
            harness.run();
            harness.get_by_label("201 points, about 6 KB");
            harness.get_by_label(range).click();
            harness.run();
            harness.get_by_label("20 points, about 1 KB");
            PlotPanel::zoom_to(&harness.ctx, 5.05..=6.05);
            harness.run();
            harness.get_by_label("10 points, about 1 KB");

            // with none in view there is nothing to save
            PlotPanel::zoom_to(&harness.ctx, 5.02..=5.08);
            harness.run();
            harness.get_by_label("0 points");
            assert!(
                harness
                    .get_by_label("Save as\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
            // one point makes no line, but a GPX has it
            PlotPanel::zoom_to(&harness.ctx, 5.05..=5.15);
            harness.run();
            harness.get_by_label("0 points");
            harness.get_by_label_contains("GPX, with times").click();
            harness.run();
            harness.get_by_label("1 point, about 1 KB");
            assert!(
                !harness
                    .get_by_label("Save as\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
        });
        // the plot shows everything again: the range no longer applies
        with_ui(&mut app, |harness| {
            harness.get_by_label("201 points, about 14 KB");
        });
        assert!(!app.track_dialog.as_ref().unwrap().visible_only);

        // a job underneath the window closes it
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        with_busy_ui(&mut app, |harness| {
            assert!(harness.query_by_label("Export track").is_none());
        });
        assert!(app.track_dialog.is_none());
        release.send(()).unwrap();
        wait(&mut app, &ctx);

        // with B open the window says whose track it is
        compare(&mut app, &log_file(&dir, "b.bin"));
        app.track_dialog = Some(TrackDialog::default());
        with_ui(&mut app, |harness| {
            harness.get_by_label("Every open log with a track").click();
            harness.run();
            harness.get_by_label("From A: hop.bin");
            harness.get_by_label("Cancel").click();
            harness.run();
        });
        assert!(app.track_dialog.is_none());

        // and it goes with the log it was set up on
        app.track_dialog = Some(TrackDialog::default());
        assert!(app.exporting());
        app.swap(&ctx);
        assert!(app.track_dialog.is_none());
    }

    #[test]
    fn a_log_without_a_track_has_none_to_export() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bench.bin");
        std::fs::write(&path, crate::model::testlog::b_bytes()).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        reopen(&mut app, &path);
        with_ui(&mut app, |harness| {
            open_exports(harness);
            let item = harness.get_by_label(TRACK_ITEM);
            assert!(item.accesskit_node().is_disabled());
            item.hover();
            harness.run();
            harness.get_by_label("The log has no track");
        });
    }

    #[test]
    fn the_track_exports_as_gpx_and_kml() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        for (format, name) in [(Format::Gpx, "flight.gpx"), (Format::Kml, "flight.kml")] {
            let dialog = TrackDialog {
                format,
                ..TrackDialog::default()
            };
            let logs = app.every_log(app.log.as_ref().unwrap());
            let file = track_export(logs, &dialog, None);
            let mut expected = Vec::new();
            let contents = file.contents();
            assert_eq!(contents.file_name().unwrap(), name);
            assert_eq!(contents.points(), 3);
            contents.write(&mut expected).unwrap();
            let out = dir.path().join(name);
            app.export_track_to(file, out.clone(), &ctx);
            wait(&mut app, &ctx);
            assert_eq!(
                app.notice,
                Some(Notice {
                    text: format!("Wrote {name}: 3 points"),
                    error: false,
                })
            );
            assert_eq!(std::fs::read(&out).unwrap(), expected);
        }
        assert_eq!(app.settings.export_dir.as_deref(), Some(dir.path()));
    }

    #[test]
    fn a_track_is_written_as_its_window_was_set() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        compare(&mut app, &log_file(&dir, "b.bin"));
        let logs = app.every_log(app.log.as_ref().unwrap());
        let of = |every_log, visible_only, thinned| {
            let dialog = TrackDialog {
                format: Format::Kml,
                every_log,
                visible_only,
                thinned,
            };
            let file = track_export(logs.clone(), &dialog, Some(2.0..=2.2));
            assert_eq!(file.format, Format::Kml);
            (file.logs.len(), file.range, file.spacing)
        };
        assert_eq!(of(true, false, false), (2, None, Spacing::Every));
        assert_eq!(of(false, false, false), (1, None, Spacing::Every));
        let view = Some(2.0..=2.2);
        assert_eq!(of(true, true, false), (2, view, Spacing::Every));
        assert_eq!(of(true, false, true), (2, None, Spacing::Second));
    }

    #[test]
    fn the_track_window_takes_every_open_log_until_told_not_to() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = opened(dir.path());
        compare(&mut app, &log_file(&dir, "b.bin"));
        compare(&mut app, &log_file(&dir, "c.bin"));
        let every = "Every open log with a track";
        with_ui(&mut app, |harness| {
            open_exports(harness);
            harness.get_by_label(TRACK_ITEM).click();
            harness.run();
            harness.get_by_label("9 points, 3 tracks, about 1 KB");
            harness.get_by_label("3 logs have no GPS clock: their points carry no times");
            assert!(harness.query_by_label_contains("From ").is_none());

            harness.get_by_label(every).click();
            harness.run();
            harness.get_by_label("From A: flight.bin");
            harness.get_by_label("3 points, about 1 KB");
            harness.get_by_label("flight.bin has no GPS clock: its points carry no times");
            harness.get_by_label(every).click();
            harness.run();
            harness.get_by_label("9 points, 3 tracks, about 1 KB");
        });

        // what is done under the open window counts in it: a log closed,
        // the plot zoomed, an offset set
        let mut harness = in_browser(app);
        harness.run();
        harness.get_by_label("9 points, 3 tracks, about 1 KB");
        harness.state_mut().close_compared(&ctx);
        harness.run();
        harness.get_by_label("6 points, 2 tracks, about 1 KB");
        // each log's three points are from 2.05 to 2.25 s
        PlotPanel::zoom_to(&harness.ctx, 2.0..=2.2);
        harness.run();
        harness.get_by_label("Only the time range in view").click();
        harness.run();
        harness.get_by_label("4 points, 2 tracks, about 1 KB");
        for (offset, says) in [
            (0.1, "3 points, 2 tracks, about 1 KB"),
            (-0.1, "4 points, 2 tracks, about 1 KB"),
            (50.0, "2 points, about 1 KB"),
        ] {
            harness.state_mut().apply(PairAction::ByHand(offset), &ctx);
            harness.run();
            harness.get_by_label(says);
        }
        harness.get_by_label("From A: flight.bin");

        // with A alone open there is nothing to choose between
        harness.state_mut().close_compared(&ctx);
        harness.run();
        harness.get_by_label("2 points, about 1 KB");
        assert!(harness.query_by_label(every).is_none());
        assert!(harness.query_by_label_contains("From ").is_none());
    }

    #[test]
    fn a_trackless_log_leaves_the_export_to_those_that_have_one() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join("bare.bin");
        std::fs::write(&bare, testlog::b_bytes()).unwrap();
        let every = "Every open log with a track";
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;

        // A has none, and B has
        reopen(&mut app, &bare);
        compare(&mut app, &log_file(&dir, "b.bin"));
        with_ui(&mut app, |harness| {
            open_exports(harness);
            harness.get_by_label(TRACK_ITEM).click();
            harness.run();
            harness.get_by_label("From B: b.bin");
            harness.get_by_label("3 points, about 1 KB");
            let tick = harness.get_by_label(every);
            assert!(tick.accesskit_node().is_disabled());
            assert_eq!(
                tick.accesskit_node().toggled(),
                Some(egui::accesskit::Toggled::True)
            );
            tick.hover();
            harness.run();
            harness.get_by_label("A has no track");
        });

        // the other way round, B adds nothing to choose
        let mut app = opened(dir.path());
        compare(&mut app, &bare);
        app.track_dialog = Some(TrackDialog::default());
        with_ui(&mut app, |harness| {
            harness.get_by_label("From A: flight.bin");
            assert!(harness.query_by_label(every).is_none());
        });

        // and with none in either the item says so
        reopen(&mut app, &bare);
        compare(&mut app, &bare);
        with_ui(&mut app, |harness| {
            open_exports(harness);
            let item = harness.get_by_label(TRACK_ITEM);
            assert!(item.accesskit_node().is_disabled());
            item.hover();
            harness.run();
            harness.get_by_label("No open log has a track");
        });
    }

    #[test]
    fn the_log_without_a_clock_is_named_as_in_the_file() {
        use crate::model::testlog;

        let log = |name: &str| {
            let log = dflog::Log::from_bytes(&testlog::bytes());
            LoadedLog::build(log, name.into())
        };
        let timed = || {
            let mut log = log("a.bin");
            log.time_base = Some(dflog::time::TimeBase {
                gps_start_unix_ms: 1_700_000_000_000,
                ms_offset: 0,
            });
            log
        };
        let said = |logs: Vec<LoadedLog>, format| {
            let logs = logs.into_iter().enumerate();
            let logs = logs.map(|(place, log)| OpenLog::at(place, Arc::new(log), 0.0));
            let dialog = TrackDialog {
                format,
                ..TrackDialog::default()
            };
            timeless_text(&track_export(logs.collect(), &dialog, None).contents())
        };
        let text = said(vec![timed(), log("c.bin")], Format::Gpx).unwrap();
        assert_eq!(text, "B c.bin has no GPS clock: its points carry no times");
        assert_eq!(said(vec![timed(), log("c.bin")], Format::Kml), None);
        assert_eq!(said(vec![timed(), timed()], Format::Gpx), None);
        let text = said(vec![log("b.bin"), timed(), log("c.bin")], Format::Gpx).unwrap();
        assert_eq!(
            text,
            "2 logs have no GPS clock: their points carry no times"
        );
    }

    #[test]
    fn the_fleet_exports_as_a_track_a_vehicle() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.open_demo(DemoSet::Fleet, &ctx);
        wait(&mut app, &ctx);
        let logs = app.every_log(app.log.as_ref().unwrap());
        let called: Vec<String> = logs
            .iter()
            .map(|of| format!("<Placemark><name>{} {}</name>", of.letter, of.name))
            .collect();
        assert_eq!(called.len(), 6);
        let dialog = TrackDialog {
            format: Format::Kml,
            ..TrackDialog::default()
        };
        let file = track_export(logs, &dialog, None);
        let points = file.contents().points();
        let name = file.contents().file_name().unwrap();
        assert!(name.ends_with("_and_5_more.kml"), "{name}");
        let out = dir.path().join(&name);
        app.export_track_to(file, out.clone(), &ctx);
        wait(&mut app, &ctx);
        assert_eq!(
            app.notice.as_ref().unwrap().text,
            format!("Wrote {name}: {points} points, 6 tracks")
        );
        let written = std::fs::read_to_string(&out).unwrap();
        let items: Vec<&str> = written
            .lines()
            .filter(|line| line.starts_with("<Placemark>"))
            .collect();
        assert_eq!(items, called);
    }

    #[test]
    fn the_parameters_export_as_a_param_file_with_last_or_boot_values() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();

        // the window counts what it is about to write
        app.param_dialog = Some(ParamDialog::default());
        with_ui(&mut app, |harness| {
            let window =
                harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export parameters");
            window.get_by_label("4 parameters, 1 changed after boot");
            window
                .get_by_label("Boot values instead of last values")
                .click();
            harness.run();
        });
        assert!(app.param_dialog.as_ref().unwrap().boot);
        with_ui(&mut app, |harness| {
            harness.get_by_label("Cancel").click();
            harness.run();
        });
        assert!(app.param_dialog.is_none());

        let log = app.log().unwrap();
        let (last, boot) = (
            ParamFile::new(&log.name, &log.params, false),
            ParamFile::new(&log.name, &log.params, true),
        );
        let out = dir.path().join("flight.param");
        app.export_params_to(last, out.clone(), &ctx);
        assert_eq!(app.job.as_ref().unwrap().label, "Writing flight.param");
        wait(&mut app, &ctx);
        assert_eq!(
            app.notice,
            Some(Notice {
                text: "Wrote flight.param: 4 parameters".into(),
                error: false,
            })
        );
        assert_eq!(app.settings.export_dir.as_deref(), Some(dir.path()));
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "# flight.bin: each parameter's last value in the log\n\
             ATC_RAT_RLL_P,0.137\n\
             MIS_TOTAL,7\n\
             SIM_RATE_HZ,380\n\
             WPNAV_SPEED,1500\n"
        );
        // the boot values differ in the one changed after boot
        let out = dir.path().join("flight_boot.param");
        app.export_params_to(boot, out.clone(), &ctx);
        wait(&mut app, &ctx);
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "# flight.bin: each parameter's value at boot in the log\n\
             ATC_RAT_RLL_P,0.137\n\
             MIS_TOTAL,4\n\
             SIM_RATE_HZ,380\n\
             WPNAV_SPEED,1500\n"
        );

        // a job underneath the window closes it
        app.param_dialog = Some(ParamDialog::default());
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        with_busy_ui(&mut app, |harness| {
            assert!(harness.query_by_label("Export parameters").is_none());
        });
        assert!(app.param_dialog.is_none());
        release.send(()).unwrap();
        wait(&mut app, &ctx);
    }

    /// The names of the files in a Parquet export's folder, sorted, each
    /// checked to be finished: a file the exporter did not close lacks the
    /// footer's closing magic.
    #[cfg(feature = "parquet")]
    fn parquet_files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let bytes = std::fs::read(&path).unwrap();
                assert!(
                    bytes.starts_with(b"PAR1") && bytes.ends_with(b"PAR1"),
                    "{}",
                    path.display()
                );
                worker::file_name(&path)
            })
            .collect();
        names.sort();
        names
    }

    #[cfg(feature = "parquet")]
    #[test]
    fn the_whole_log_exports_as_parquet_into_a_folder_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let log = app.log().unwrap();
        let (types, records) = log.parquet_counts();
        assert_eq!((types, records), (log.types.len(), log.records()));
        let mut expected: Vec<String> = log
            .types
            .iter()
            .map(|t| format!("{}.parquet", t.name))
            .collect();
        expected.sort();

        // the window counts the log and offers the split for its two IMUs
        app.parquet_dialog = Some(ParquetDialog::default());
        with_ui(&mut app, |harness| {
            let window =
                harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export Parquet");
            window.get_by_label(&format!("{types} message types, {records} records"));
            window.get_by_label(
                "One file per type, in a new folder flight_parquet in the folder you \
                 choose, numbered when the name is taken",
            );
            window.get_by_label("One file per instance").click();
            harness.run();
        });
        assert!(app.parquet_dialog.as_ref().unwrap().split);
        with_ui(&mut app, |harness| {
            harness.get_by_label("Cancel").click();
            harness.run();
        });
        assert!(app.parquet_dialog.is_none());

        // one file per type, in a folder named after the log
        app.export_parquet_to(dir.path().to_path_buf(), false, &ctx);
        assert_eq!(
            app.job.as_ref().unwrap().label,
            "Writing Parquet files for flight.bin"
        );
        wait(&mut app, &ctx);
        assert_eq!(
            app.notice,
            Some(Notice {
                text: format!("Wrote flight_parquet: {types} files, {records} rows"),
                error: false,
            })
        );
        // the next export opens in the folder chosen, not the one made
        assert_eq!(app.settings.export_dir.as_deref(), Some(dir.path()));
        let first = dir.path().join("flight_parquet");
        assert_eq!(parquet_files(&first), expected);

        // again, split: a new folder beside the first, the IMU in two files
        app.export_parquet_to(dir.path().to_path_buf(), true, &ctx);
        wait(&mut app, &ctx);
        let split = parquet_files(&dir.path().join("flight_parquet (2)"));
        assert!(split.contains(&"IMU_0.parquet".to_string()), "{split:?}");
        assert!(split.contains(&"IMU_1.parquet".to_string()), "{split:?}");
        assert!(!split.contains(&"IMU.parquet".to_string()), "{split:?}");
        assert_eq!(parquet_files(&first), expected, "the first is untouched");

        // a folder that cannot be made is an error, and nothing is left
        let missing = dir.path().join("gone");
        app.export_parquet_to(missing.clone(), false, &ctx);
        wait(&mut app, &ctx);
        let notice = app.notice.clone().unwrap();
        assert!(notice.error);
        assert!(
            notice
                .text
                .starts_with(&missing.join("flight_parquet").display().to_string()),
            "{}",
            notice.text
        );
        assert!(!missing.exists());

        // a job underneath the window closes it
        app.parquet_dialog = Some(ParquetDialog::default());
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        with_busy_ui(&mut app, |harness| {
            assert!(harness.query_by_label("Export Parquet").is_none());
        });
        assert!(app.parquet_dialog.is_none());
        release.send(()).unwrap();
        wait(&mut app, &ctx);
    }

    #[test]
    fn a_close_during_an_export_is_held_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();

        // idle, or opening a log: nothing to lose
        assert!(!app.hold_close());
        let path = app.settings.recent[0].clone();
        app.open_paths(vec![path.clone()], &ctx);
        assert!(!app.hold_close());
        wait(&mut app, &ctx);

        // an export that has not finished: held once, with a notice
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        app.job = Some(Job::run(
            Kind::Export,
            "flight.csv".into(),
            "Writing flight.csv".into(),
            ctx.clone(),
            move || {
                // held until the test lets it finish
                let _ = rx.recv();
                Ok(Done::Exported {
                    path: "flight.csv".into(),
                    summary: "Wrote flight.csv: 3 rows, 1 series".into(),
                })
            },
        ));
        assert!(app.hold_close());
        let warning = Some(Notice {
            text: "Writing flight.csv\u{2026} Close again to quit anyway".into(),
            error: true,
        });
        assert_eq!(app.notice, warning);
        // a refusal while the close is held leaves the warning showing
        app.open_paths(vec![path.clone()], &ctx);
        assert_eq!(app.notice, warning);
        assert!(!app.hold_close(), "the second close closes");

        // a later export is held again
        tx.send(()).unwrap();
        wait(&mut app, &ctx);
        assert!(!app.close_held);
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        app.job = Some(Job::run(
            Kind::Export,
            "flight.param".into(),
            "Writing flight.param".into(),
            ctx.clone(),
            move || {
                let _ = rx.recv();
                Err("disk full".into())
            },
        ));
        assert!(app.hold_close());
        tx.send(()).unwrap();
        wait(&mut app, &ctx);
    }

    #[cfg(feature = "parquet")]
    #[test]
    fn the_parquet_export_needs_a_log_and_splits_only_what_has_instances() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let menu_item_disabled = |app: &mut AftermissionApp| {
            let mut disabled = false;
            with_ui(app, |harness| {
                harness.get_by_label("File").click();
                harness.run();
                harness.get_by_label("Export").hover();
                harness.run();
                disabled = harness
                    .get_by_label("Whole log as Parquet\u{2026}")
                    .accesskit_node()
                    .is_disabled();
            });
            disabled
        };
        let dir = tempfile::tempdir().unwrap();

        // no log, as after a file that is not one: nothing to export
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        assert!(menu_item_disabled(&mut app));
        let path = dir.path().join("empty.bin");
        std::fs::write(&path, b"not a log").unwrap();
        let ctx = Context::default();
        app.open_paths(vec![path.clone()], &ctx);
        wait(&mut app, &ctx);
        assert!(app.log().is_none() && app.error.is_some());
        assert!(menu_item_disabled(&mut app));

        // a log whose one type has no instances: the split changes nothing
        let mut w = LogWriter::new();
        w.define(1, "BAT", "Qf", &["TimeUS", "Volt"]).unwrap();
        for (us, volt) in [(1_000_000, 15.2), (2_000_000, 15.1)] {
            w.record("BAT", &[Value::U64(us), Value::F64(volt)])
                .unwrap();
        }
        let path = dir.path().join("bench.bin");
        std::fs::write(&path, w.into_bytes()).unwrap();
        reopen(&mut app, &path);
        assert!(!menu_item_disabled(&mut app));
        app.parquet_dialog = Some(ParquetDialog { split: true });
        with_ui(&mut app, |harness| {
            let window =
                harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export Parquet");
            window.get_by_label(
                "One file per type, in a new folder bench_parquet in the folder you \
                 choose, numbered when the name is taken",
            );
            assert!(
                window
                    .get_by_label("One file per instance")
                    .accesskit_node()
                    .is_disabled()
            );
        });
        assert!(!app.parquet_dialog.as_ref().unwrap().split);
    }

    #[cfg(not(feature = "parquet"))]
    #[test]
    fn without_the_parquet_feature_the_menu_has_no_parquet_export() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Export").hover();
            harness.run();
            harness.get_by_label("Parameters as .param\u{2026}");
            assert!(
                harness
                    .query_by_label("Whole log as Parquet\u{2026}")
                    .is_none()
            );
        });
    }

    #[test]
    fn the_param_export_holds_back_what_the_log_cannot_give() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        // a log with only `records` as `PARM` rows, each at boot, and an
        // event so that it has something without them
        let log = |records: &[(&str, f64)]| {
            let mut w = LogWriter::new();
            w.define(1, "PARM", "QNf", &["TimeUS", "Name", "Value"])
                .unwrap();
            w.define(2, "EV", "QB", &["TimeUS", "Id"]).unwrap();
            w.record("EV", &[Value::U64(1_000_000), Value::U64(10)])
                .unwrap();
            for &(name, value) in records {
                w.record(
                    "PARM",
                    &[
                        Value::U64(1_000_000),
                        Value::Str(name.into()),
                        Value::F64(value),
                    ],
                )
                .unwrap();
            }
            w.into_bytes()
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;

        // no parameters: nothing to export
        let path = dir.path().join("none.bin");
        std::fs::write(&path, log(&[])).unwrap();
        reopen(&mut app, &path);
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Export").hover();
            harness.run();
            assert!(
                harness
                    .get_by_label("Parameters as .param\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
        });

        // none changed after boot: the boot values are the last ones, and
        // a damaged name is counted out
        let path = dir.path().join("still.bin");
        std::fs::write(
            &path,
            log(&[("FLTMODE1", 5.0), ("BAD NAME", 1.0), ("RTL_ALT", 1500.0)]),
        )
        .unwrap();
        reopen(&mut app, &path);
        app.param_dialog = Some(ParamDialog { boot: true });
        with_ui(&mut app, |harness| {
            let window =
                harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export parameters");
            window.get_by_label("2 parameters, 0 changed after boot");
            window.get_by_label("Left out, with a name no loader can read: 1");
            assert!(
                window
                    .get_by_label("Boot values instead of last values")
                    .accesskit_node()
                    .is_disabled()
            );
            assert!(
                !window
                    .get_by_label("Save as\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
        });
        assert!(!app.param_dialog.as_ref().unwrap().boot);

        // every name damaged: the window says why and offers no save
        let path = dir.path().join("damaged.bin");
        std::fs::write(&path, log(&[("BAD NAME", 1.0)])).unwrap();
        reopen(&mut app, &path);
        app.param_dialog = Some(ParamDialog::default());
        with_ui(&mut app, |harness| {
            let window =
                harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export parameters");
            window.get_by_label("0 parameters, 0 changed after boot");
            window.get_by_label("Left out, with a name no loader can read: 1");
            assert!(
                window
                    .get_by_label("Save as\u{2026}")
                    .accesskit_node()
                    .is_disabled()
            );
        });
    }

    #[test]
    fn one_job_runs_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flight.bin");
        std::fs::write(&path, crate::model::testlog::bytes()).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let ctx = Context::default();
        app.open_paths(vec![path.clone()], &ctx);
        let label = app.job.as_ref().unwrap().label.clone();

        // a second open while the first runs is refused, not queued
        let other = dir.path().join("other.bin");
        app.open_paths(vec![other.clone()], &ctx);
        assert_eq!(
            app.job.as_ref().unwrap().label,
            label,
            "the first job runs on"
        );
        assert_eq!(
            app.notice,
            Some(Notice {
                text: format!("Still busy: {label}\u{2026}"),
                error: false,
            })
        );
        wait(&mut app, &ctx);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert!(app.error.is_none());
        assert!(app.notice.is_none(), "the refusal goes with the job");
        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label_contains("Still busy").is_none());
        });
    }

    #[test]
    fn a_running_job_shows_a_refusal_and_holds_back_every_export() {
        use crate::model::SeriesKey;

        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        app.toggle_series(SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        // a job that runs until the test lets it go
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        app.open_paths(vec![dir.path().join("other.bin")], &ctx);

        // the spinner asks for frames without end, so each run stops at the
        // step limit rather than when the window is still
        let export_items = |harness: &mut Harness<'_>| -> Vec<bool> {
            harness.get_by_label("File").click();
            harness.run_ok();
            harness.get_by_label("Export").hover();
            harness.run_ok();
            let mut items = vec![
                "Plotted series as CSV\u{2026}",
                TRACK_ITEM,
                "Parameters as .param\u{2026}",
            ];
            if cfg!(feature = "parquet") {
                items.push("Whole log as Parquet\u{2026}");
            }
            items
                .iter()
                .map(|item| !harness.get_by_label(item).accesskit_node().is_disabled())
                .collect()
        };
        let mut harness = harness(&mut app);
        harness.run_ok();
        // the refusal shows beside the job it waits for
        harness.get_by_label("Writing held.csv\u{2026}");
        harness.get_by_label("Still busy: Writing held.csv\u{2026}");
        let busy = export_items(&mut harness);
        assert!(
            busy.iter().all(|&on| !on),
            "none while a job runs: {busy:?}"
        );
        drop(harness);

        release.send(()).unwrap();
        wait(&mut app, &ctx);
        with_ui(&mut app, |harness| {
            harness.get_by_label("Released");
            let idle = export_items(harness);
            assert!(
                idle.iter().all(|&on| on),
                "all once the job is done: {idle:?}"
            );
        });
    }

    #[test]
    fn a_failed_write_leaves_the_file_that_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let out = dir.path().join("flight.csv");
        std::fs::write(&out, "the export before").unwrap();

        // a write that fails part way: the file before stays, and the
        // half-written one goes
        app.write_file(out.clone(), &ctx, |file, _| {
            file.write_all(b"half a row")?;
            Err(std::io::Error::other("disk full"))
        });
        wait(&mut app, &ctx);
        assert_eq!(
            app.notice,
            Some(Notice {
                text: format!("{}: disk full", out.display()),
                error: true,
            })
        );
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "the export before");
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| worker::file_name(&entry.unwrap().path()))
            .collect();
        names.sort();
        assert_eq!(names, ["flight.bin", "flight.csv"]);

        // a write that finishes replaces it
        app.write_file(out.clone(), &ctx, |file, name| {
            file.write_all(b"the export after")?;
            Ok(format!("Wrote {name}"))
        });
        wait(&mut app, &ctx);
        assert_eq!(
            app.notice,
            Some(Notice {
                text: "Wrote flight.csv".into(),
                error: false,
            })
        );
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "the export after");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        // an ordinary file, not an owner-only temporary one; the usual
        // umask leaves it readable to others
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&out).unwrap().permissions().mode();
            assert_eq!(mode & 0o044, 0o044, "{mode:o}");
        }
    }

    #[test]
    fn a_disabled_export_says_what_comes_first() {
        assert_eq!(
            disabled_reason(false, false, "Plot a series first"),
            "Wait for the running job"
        );
        assert_eq!(
            disabled_reason(true, false, "Plot a series first"),
            "Open a log first"
        );
        assert_eq!(
            disabled_reason(true, true, "Plot a series first"),
            "Plot a series first"
        );
    }

    #[test]
    fn a_log_opens_from_bytes() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.job = Some(Job::open_bytes(
            "flight.bin".into(),
            crate::model::testlog::bytes(),
            Slot::A,
            "Indexing flight.bin".into(),
            ctx.clone(),
        ));
        assert_eq!(app.running().as_deref(), Some("Indexing flight.bin"));
        wait(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        let log = app.log().unwrap();
        assert_eq!(log.name, "flight.bin");
        assert!(log.records() > 0);
    }

    #[test]
    fn only_a_log_with_a_path_is_remembered() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let file = PathBuf::from("logs/flight.bin");
        for (path, expected) in [(None, vec![]), (Some(file.clone()), vec![file])] {
            let log = Box::new(LoadedLog::build(
                dflog::Log::from_source(crate::model::testlog::bytes().into()),
                "flight.bin".into(),
            ));
            app.job = Some(Job::run(
                Kind::Open(Slot::A),
                "flight.bin".into(),
                "Indexing flight.bin".into(),
                ctx.clone(),
                move || {
                    let opened = Opened {
                        origin: Origin::Person,
                        path,
                        log,
                    };
                    Ok(Done::Opened(opened.into()))
                },
            ));
            wait(&mut app, &ctx);
            assert_eq!(app.settings.recent, expected);
            assert_eq!(app.log().unwrap().name, "flight.bin");
        }
    }

    #[test]
    fn the_demo_opens_from_the_menu_and_the_start_screen() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        with_ui(&mut app, |harness| {
            harness.get_by_label(DEMO_LABEL);
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Open demo log").click();
            // the spinner asks for frames while the job runs
            harness.run_ok();
        });
        assert!(
            app.job.is_some() || app.log().is_some(),
            "the demo is on its way"
        );
        wait(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        let log = app.log().unwrap();
        assert_eq!(log.name, "demo.bin");
        assert!(log.records() > 50_000, "{}", log.records());
        assert!(app.settings.recent.is_empty(), "no path to offer again");
        with_ui(&mut app, |harness| {
            harness.get_by_label("demo.bin");
            harness.get_by_label_contains("Copter, ");
        });

        // the start screen's button opens it too
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        with_ui(&mut app, |harness| {
            harness.get_by_label(DEMO_LABEL).click();
            harness.run_ok();
        });
        wait(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(app.log().unwrap().name, "demo.bin");
        assert!(app.settings.recent.is_empty());
    }

    #[test]
    fn the_menu_s_demos_wait_while_a_job_runs() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = opened(dir.path());
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        with_busy_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run_ok();
            for item in ["Open demo log", "Open demo pair", "Open demo fleet"] {
                assert!(
                    harness.get_by_label(item).accesskit_node().is_disabled(),
                    "{item} waits"
                );
            }
        });
        release.send(()).unwrap();
        wait(&mut app, &ctx);
    }

    #[test]
    fn the_demo_fleet_opens_from_the_menu_in_the_order_it_launches() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Open demo fleet").click();
            harness.run_ok();
        });
        wait(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(
            open_names(&app),
            [
                "fleet1.bin",
                "[fleet2.bin]",
                "fleet3.bin",
                "fleet4.bin",
                "fleet5.bin",
                "fleet6.bin"
            ]
        );
        assert!(app.settings.recent.is_empty(), "no path to offer again");

        // by UTC they arm in turn, each 40 s after the one before it, though
        // they were powered on at uneven times
        assert_eq!(app.settings.align, Align::Automatic);
        let armed = |log: &LoadedLog| log.armed.unwrap();
        let mut armings = vec![armed(app.log().unwrap())];
        for other in app.others.iter() {
            armings.push(armed(&other.log) + other.offset());
        }
        assert!(
            armings
                .windows(2)
                .all(|w| (w[1] - w[0] - 40.0).abs() < 1e-3),
            "{armings:?}"
        );

        app.settings.bottom_tab = BottomTab::Parameters;
        with_ui(&mut app, |harness| {
            harness.get_by_label("6 tracks");
            for (id, letter) in (1..=6).zip('A'..='F') {
                harness.get_by_label_contains(&format!("{letter} ID {id} fleet{id}.bin"));
            }
            harness.get_by_label("Differences").click();
            harness.run();
            // the speed alone; the calibration and the ID are each
            // vehicle's own, and the ground pressure and the hover throttle
            // are learned
            harness.get_by_label("1 differ");
            harness.get_by_label_contains("WP_SPD");
            harness.get_by_label("B differs");
            assert!(harness.query_by_label_contains("COMPASS_OFS_X").is_none());
            // which unfolds to the one vehicle and its speed
            harness.get_by_label_contains("WP_SPD").click();
            harness.run();
            harness.get_by_label("ID 2 fleet2.bin");
            assert!(harness.query_by_label("ID 3 fleet3.bin").is_none());
            harness.get_by_label_contains("WP_SPD").click();
            harness.run();
            harness.get_by_label("8 more \u{23f7}").click();
            harness.run();
            harness.get_by_label("Not in every log (0)");
            harness.get_by_label("Learned values (2)");
            // a tick leaves the menu open for the next
            harness.get_by_label("Each vehicle's own (6)").click();
            harness.run();
            harness.get_by_label("7 differ");
            harness.get_by_label_contains("COMPASS_OFS_X");
            assert!(
                harness
                    .query_all_by_label("B, C, D, E and F differ")
                    .count()
                    > 0
            );
            harness.get_by_label("2 more \u{23f7}");
            harness.get_by_label("Learned values (2)").click();
            harness.run();
            harness.get_by_label("9 differ");
            // with all of it added the button still opens, to take some away
            harness.key_press(egui::Key::Escape);
            harness.run();
            assert!(harness.query_by_label("Learned values (2)").is_none());
            harness.get_by_label("0 more \u{23f7}").click();
            harness.run();
            harness.get_by_label("Learned values (2)").click();
            harness.run();
            harness.get_by_label("7 differ");
        });
        // and with nothing to add it does not
        app.params_mut().set_filter("WP_SPD");
        with_ui(&mut app, |harness| {
            harness.get_by_label("1 differ");
            let button = harness.get_by_label("0 more \u{23f7}");
            assert!(button.accesskit_node().is_disabled());
            // and A and B alone are apart in the same setting
            menu_box(harness, "Every log").click();
            harness.run();
            harness.get_by_label("A and B").click();
            harness.run();
            harness.get_by_label("1 differ");
            assert!(harness.query_by_label("B differs").is_none());
        });
    }

    /// A with one log for each of `others` beside it, all of parameters
    /// alone, whose values are given.
    fn of_parameters(dir: &Path, a: &[u8], others: &[Vec<u8>]) -> AftermissionApp {
        let path = dir.join("flight.bin");
        std::fs::write(&path, a).unwrap();
        let mut app = AftermissionApp::default();
        reopen(&mut app, &path);
        for (place, bytes) in others.iter().enumerate() {
            let path = dir.join(format!("{}.bin", Letter::of_other(place)));
            std::fs::write(&path, bytes).unwrap();
            compare(&mut app, &path);
        }
        assert!(app.error.is_none(), "{:?}", app.error);
        app.settings.bottom_tab = BottomTab::Parameters;
        app
    }

    #[test]
    fn the_table_starts_with_every_log_and_keeps_what_was_chosen() {
        use crate::model::testlog::param_bytes;

        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let speed = |value: f64| param_bytes(&[("WP_SPD", value)], &[], false);
        // the last without parameters
        let others = [speed(6.0), speed(10.0), param_bytes(&[], &[], false)];
        let mut app = of_parameters(dir.path(), &speed(10.0), &others[..1]);
        with_ui(&mut app, |harness| {
            // a pair has no menu, and B's column, as the row over the plot
            // has its name
            assert_eq!(harness.query_all_by_label("B").count(), 2);
            assert!(harness.query_by_label("Differs").is_none());
            let mut boxes = harness.query_all_by_role(egui::accesskit::Role::ComboBox);
            assert!(boxes.all(|node| {
                let shown = node.accesskit_node().value().unwrap_or_default();
                shown != "Every log" && shown != "A and B"
            }));
        });
        for (name, bytes) in [("C.bin", &others[1]), ("D.bin", &others[2])] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
            compare(&mut app, &dir.path().join(name));
        }
        with_ui(&mut app, |harness| {
            harness.get_by_label("Differs");
            // D takes no part, so C is as A is and nothing is A's alone
            harness.get_by_label("B differs");
            menu_box(harness, "Every log").hover();
            harness.run_steps(80);
            let about = harness.query_all_by_label_contains("D has no parameters");
            assert!(about.count() > 0);
            menu_box(harness, "Every log").click();
            harness.run();
            // the one compared
            harness.get_by_label("A and D").click();
            harness.run();
            harness.get_by_label("D");
            assert!(harness.query_by_label("Differs").is_none());
        });
        // the choice stays as logs close and open, and for a new A
        app.close_compared(&ctx);
        with_ui(&mut app, |harness| {
            menu_box(harness, "A and C");
        });
        app.apply(PairAction::Swap, &ctx);
        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label("Differs").is_none());
        });
        reopen(&mut app, &dir.path().join("flight.bin"));
        for name in ["B.bin", "C.bin"] {
            compare(&mut app, &dir.path().join(name));
        }
        with_ui(&mut app, |harness| {
            menu_box(harness, "A and C").click();
            harness.run();
            harness.get_by_label("Every log").click();
            harness.run();
            harness.get_by_label("B differs");
        });
    }

    #[test]
    fn no_other_log_with_parameters_leaves_a_s_alone_under_every_log() {
        use crate::model::testlog::param_bytes;

        let dir = tempfile::tempdir().unwrap();
        let none = || param_bytes(&[], &[], false);
        let a = param_bytes(&[("WP_SPD", 10.0)], &[], false);
        let mut app = of_parameters(dir.path(), &a, &[none(), none()]);
        app.params_mut().show_differences();
        with_ui(&mut app, |harness| {
            // Differences has nothing to compare, and narrows nothing
            harness.get_by_label_contains("WP_SPD");
            assert!(harness.query_by_label("Differences").is_none());
        });
        let mut app = of_parameters(dir.path(), &none(), &[none(), none()]);
        with_ui(&mut app, |harness| {
            harness.get_by_label("No parameters in any log.");
        });
    }

    /// How many labels on screen read `text`. A hover's text is a label of
    /// its own when it is drawn; the widget hovered has it as a name even
    /// when another's is drawn in its place.
    fn drawn(harness: &Harness<'_, AftermissionApp>, text: &str) -> usize {
        let labels = harness.query_all_by_label(text);
        labels
            .filter(|node| node.accesskit_node().value().as_deref() == Some(text))
            .count()
    }

    #[test]
    fn the_differs_column_has_room_for_every_log_and_stays_where_it_is() {
        use crate::model::testlog::param_bytes;

        let dir = tempfile::tempdir().unwrap();
        // the first name is another in each log, and the last one's value is
        // the widest there is
        let values = |place: u8| -> Vec<(String, f64)> {
            let mut all: Vec<_> = (0..60).map(|n| (format!("P{n:02}"), 1.0)).collect();
            all[0].1 = f64::from(place);
            // B's is another
            all[59].1 = if place == 1 { 1.0 } else { -1.234_567_9e-5 };
            all
        };
        let log = |place: u8, changes: &[(f64, &str, f64)]| {
            let values = values(place);
            let values: Vec<_> = values.iter().map(|(name, v)| (name.as_str(), *v)).collect();
            param_bytes(&values, changes, true)
        };
        let a = log(0, &[(2.0, "P01", 2.0), (3.0, "P01", 1.0)]);
        let others: Vec<_> = (1..12).map(|place| log(place, &[])).collect();
        let mut app = of_parameters(dir.path(), &a, &others[..2]);
        app.settings.time_axis = TimeAxis::Utc;
        let mut harness = in_browser(app);
        let column =
            |harness: &Harness<'_, AftermissionApp>| harness.get_by_label("Differs").rect();
        window(&mut harness, 1280.0, 800.0);
        let title = column(&harness);
        assert!(title.width() > 40.0, "the title whole: {title:?}");
        let two = harness.get_by_label("B and C differ").rect();
        assert!(two.left() >= title.left() - 1.0, "{two:?} {title:?}");

        // unfolded, A's history tells the time of day whole, its date on
        // hover, and moves nothing
        harness.get_by_label_contains("P01").click();
        harness.run();
        assert_eq!(column(&harness).left(), title.left());
        // a label's text is its node's value
        let time = harness.get_all_by_label_contains(":").find_map(|node| {
            let text = node.accesskit_node().value()?;
            let text = text.trim_start();
            (text.len() == "14:34:10.123".len() && text.contains('.'))
                .then(|| (text.to_string(), node.rect()))
        });
        let (text, time) = time.expect("a change's time of day");
        // within the names' column, 170 points wide
        assert!(time.width() < 170.0, "{time:?}");
        harness.hover_at(time.center());
        harness.run_steps(80);
        let dated = harness.query_all_by_label_contains(&text).any(|node| {
            let shown = node.accesskit_node().value().unwrap_or_default();
            shown.starts_with("2026-01-")
        });
        assert!(dated, "{text}");

        // nor does scrolling past a wide value
        harness.hover_at(title.center() + egui::vec2(0.0, 60.0));
        wheel(&mut harness, -4000.0);
        let last = harness.get_by_label_contains("P59").rect();
        assert_eq!(column(&harness).left(), title.left());
        // the value is cut short, and whole on hover, before what else the
        // row tells
        harness.hover_at(egui::pos2(5.0, 5.0));
        harness.run_steps(80);
        harness.hover_at(egui::pos2(title.left() - 40.0, last.center().y));
        harness.run_steps(80);
        let told = "-0.000012345679\nB differs\nA -0.000012345679; B 1";
        assert_eq!(drawn(&harness, told), 1);

        // as more logs open the column widens, to hold eleven marks with
        // all twelve
        for (place, bytes) in others.iter().enumerate().skip(2) {
            let path = dir.path().join(format!("{}.bin", Letter::of_other(place)));
            std::fs::write(&path, bytes).unwrap();
            compare(harness.state_mut(), &path);
        }
        harness.run();
        wheel(&mut harness, 4000.0);
        let all = harness.get_by_label("B, C, D, E, F, G, H, I, J, K and L differ");
        let all = all.rect();
        let after = harness.get_by_label("Default").rect();
        assert!(all.width() > 11.0 * 12.0, "{all:?}");
        assert!(all.right() <= after.left(), "{all:?} {after:?}");
    }

    #[test]
    fn a_name_or_time_cut_short_is_whole_in_the_row_s_hover() {
        use crate::model::testlog::param_bytes;

        let dir = tempfile::tempdir().unwrap();
        let log = |value: f64, changes: &[(f64, &str, f64)]| {
            param_bytes(&[("A_NAME_OF_SOME16", value)], changes, true)
        };
        let a = log(-1.234_567_9e-5, &[(2.0, "A_NAME_OF_SOME16", 3.0)]);
        let others = [log(2.0, &[]), log(3.0, &[])];
        let mut app = of_parameters(dir.path(), &a, &others);
        app.settings.time_axis = TimeAxis::Utc;
        let mut harness = in_browser(app);
        window(&mut harness, 1280.0, 800.0);
        // whether hovering `at` tells `text`, from nothing told before
        let told = |harness: &mut Harness<'_, AftermissionApp>, at: egui::Pos2, text: &str| {
            harness.hover_at(egui::pos2(5.0, 5.0));
            harness.run_steps(80);
            let before = drawn(harness, text);
            harness.hover_at(at);
            harness.run_steps(80);
            drawn(harness, text) > before
        };
        let row = "B and C differ\nA -0.000012345679 at boot, 3 from 03:46:23; B 2; C 3";
        let name = harness.get_by_label_contains("A_NAME").rect();
        let at = name.left_center() + egui::vec2(30.0, 0.0);
        assert!(told(&mut harness, at, row), "whole, it is not told twice");

        // the names' column as narrow as it goes
        let edge = harness.get_by_label("Differs").rect().left() - 110.0;
        let edge = (0..40u8).map(|x| edge - f32::from(x)).find(|&x| {
            harness.hover_at(egui::pos2(x, name.center().y));
            harness.run();
            harness.output().platform_output.cursor_icon == egui::CursorIcon::ResizeColumn
        });
        let from = egui::pos2(edge.expect("the column's edge"), name.center().y);
        drag(&mut harness, from, egui::vec2(-120.0, 0.0));
        assert!(harness.get_by_label_contains("A_NAME").rect().width() < 90.0);
        let whole = format!("A_NAME_OF_SOME16\n{row}");
        assert!(told(&mut harness, at, &whole));

        // and a time of A's history, on either clock, and a value there
        click_at(&mut harness, at);
        let below = at + egui::vec2(0.0, 48.0);
        assert!(told(&mut harness, below, "2026-01-05 03:46:23.400"));
        harness.state_mut().settings.time_axis = TimeAxis::Boot;
        harness.run();
        assert!(told(&mut harness, below, "0:02.000"));
        let at_boot = harness.get_by_label("-0.000012345679").rect();
        assert!(told(&mut harness, at_boot.center(), "-0.000012345679"));
    }

    #[test]
    fn a_row_unfolds_to_each_log_s_value_and_moves_no_column() {
        use crate::model::testlog::param_bytes;

        let dir = tempfile::tempdir().unwrap();
        let a = param_bytes(&[("LACKED", 1.0), ("SPEED", 10.0)], &[], true);
        let b = param_bytes(
            &[("MAV_SYSID", 7.0), ("SPEED", 6.0)],
            &[(2.0, "SPEED", 4.0)],
            true,
        );
        let mut app = of_parameters(dir.path(), &a, &[]);
        let long = "2026-01-05 13-00-20 a long name.bin";
        for (name, bytes) in [(long, &b), ("c.bin", &a)] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
            compare(&mut app, &dir.path().join(name));
        }
        let mut harness = in_browser(app);
        window(&mut harness, 1280.0, 800.0);
        let differs = harness.get_by_label("Differs").rect();
        let called = format!("ID 7 {long}");
        assert_eq!(drawn(&harness, &called), 0);
        // A never changed it, and it unfolds all the same
        let speed = harness.get_by_label_contains("SPEED").rect().center();
        click_at(&mut harness, speed);
        assert_eq!(harness.get_by_label("Differs").rect(), differs);
        // under the name, in its column, cut short there and whole on hover
        let row = harness.get_by_label(&called).rect();
        assert!(row.top() > speed.y && row.top() < speed.y + 30.0, "{row:?}");
        assert!(row.right() < differs.left() - 100.0, "{row:?} {differs:?}");
        assert!(harness.query_by_label("c.bin").is_none(), "C is as A is");
        harness.hover_at(row.center());
        harness.run_steps(80);
        let told = format!("{called}\nB 6 at boot, 4 from 0:02");
        assert_eq!(drawn(&harness, &told), 1);
        // with its value in A's column
        let value = harness.get_by_label("4").rect();
        assert!((value.center().y - row.center().y).abs() < 2.0, "{value:?}");
        assert!(value.right() < differs.left(), "{value:?}");
        // and how often it changed there, where the name's own row has it
        // beside A's none
        let changes = harness.get_by_label("0 / 1").rect();
        let own = harness.query_all_by_label("1").map(|node| node.rect());
        let own = own.filter(|own| (own.center().y - row.center().y).abs() < 2.0);
        assert_eq!(
            own.map(|own| own.left()).collect::<Vec<_>>(),
            [changes.left()]
        );

        // a click on it moves nothing
        let playhead = harness.state().plot.cursor;
        click_at(&mut harness, row.center());
        assert_eq!(harness.state().plot.cursor, playhead);
        assert_eq!(drawn(&harness, &called), 1);
        // and one on the name folds it
        click_at(&mut harness, speed);
        assert_eq!(drawn(&harness, &called), 0);
        // a log that lacks the name says so
        assert!(harness.query_by_label("none").is_none());
        let lacked = harness.get_by_label_contains("LACKED").rect().center();
        click_at(&mut harness, lacked);
        harness.get_by_label("none");
    }

    /// The small chips within `at`: each one's fill and its outline.
    fn chips(
        harness: &Harness<'_, AftermissionApp>,
        at: egui::Rect,
    ) -> Vec<(egui::Color32, egui::Stroke)> {
        let chips = harness.output().shapes.iter().filter_map(|clipped| {
            let egui::Shape::Rect(chip) = &clipped.shape else {
                return None;
            };
            let small = (chip.rect.width() - crate::legend::SMALL_CHIP).abs() < 0.1;
            (small && at.contains(chip.rect.center())).then_some((chip.fill, chip.stroke))
        });
        chips.collect()
    }

    #[test]
    fn a_log_s_row_has_its_letter_its_own_default_and_its_value_whole() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let log = |value: f64, default: f64| {
            let mut w = LogWriter::new();
            let fields = ["TimeUS", "Name", "Value", "Default"];
            w.define(1, "PARM", "QNff", &fields).unwrap();
            let record = [
                Value::U64(1_000_000),
                Value::Str("SPEED".into()),
                Value::F64(value),
                Value::F64(default),
            ];
            w.record("PARM", &record).unwrap();
            w.into_bytes()
        };
        let dir = tempfile::tempdir().unwrap();
        let a = log(1.0, 7.0);
        let others = [log(-1.234_567_9e-5, 8.0), log(2.0, 7.0)];
        let mut harness = in_browser(of_parameters(dir.path(), &a, &others));
        window(&mut harness, 1280.0, 800.0);
        let speed = harness.get_by_label_contains("SPEED").rect().center();
        click_at(&mut harness, speed);
        // neither log has a vehicle's ID: the file's name alone
        let b = harness.get_by_label("B.bin").rect();
        let c = harness.get_by_label("C.bin").rect();
        // the letter on its color before the name, and a label for a screen
        // reader
        for (letter, name) in [(Letter::B, b), (Letter::of_other(1), c)] {
            let before = egui::Rect::from_min_max(
                egui::pos2(name.left() - 20.0, name.top()),
                name.left_bottom(),
            );
            let filled = (letter.color(), egui::Stroke::NONE);
            assert_eq!(chips(&harness, before), [filled]);
            let label = letter.to_string();
            let mut said = harness.query_all_by_label(&label).map(|node| node.rect());
            assert!(said.any(|said| before.contains(said.center())), "{label}");
        }
        // B's default, which is not A's, and none for C, whose is
        let default = harness.get_by_label("8").rect();
        assert!((default.center().y - b.center().y).abs() < 2.0);
        assert_eq!(default.left(), harness.get_by_label("7").rect().left());
        // B's value, cut short in its column
        let whole = "-0.000012345679";
        let before = drawn(&harness, whole);
        harness.hover_at(b.center());
        harness.run_steps(80);
        assert_eq!(drawn(&harness, whole), before + 1);
    }

    #[test]
    fn a_mark_is_filled_or_hollow_and_a_click_on_it_reaches_the_row() {
        use crate::model::testlog::param_bytes;

        let dir = tempfile::tempdir().unwrap();
        let a = param_bytes(
            &[("BOTH", 1.0), ("LACKED", 1.0)],
            &[(2.0, "BOTH", 3.0)],
            false,
        );
        let others = [
            param_bytes(&[("BOTH", 2.0)], &[], false),
            param_bytes(&[("BOTH", 3.0), ("LACKED", 1.0)], &[], false),
        ];
        let mut harness = in_browser(of_parameters(dir.path(), &a, &others));
        window(&mut harness, 1280.0, 800.0);
        // C is apart at boot alone
        let differ = harness.get_by_label("B and C differ").rect();
        let filled = [Letter::B, Letter::of_other(1)].map(|l| (l.color(), egui::Stroke::NONE));
        assert_eq!(chips(&harness, differ), filled);
        let lacks = harness.get_by_label("B lacks it").rect();
        let hollow = chips(&harness, lacks);
        assert_eq!(hollow.len(), 1, "{hollow:?}");
        let (fill, outline) = hollow[0];
        assert_eq!(fill, egui::Color32::TRANSPARENT);
        assert!(outline.width > 0.0);
        assert_eq!(outline.color, Letter::B.color());

        // a click on a chip unfolds A's history
        assert!(harness.query_by_label_contains("0:02.000").is_none());
        click_at(&mut harness, differ.left_center() + egui::vec2(6.0, 0.0));
        harness.get_by_label_contains("0:02.000");
    }

    #[test]
    fn the_menu_of_which_logs_and_the_first_marks_are_in_sight_in_any_window() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.settings.bottom_tab = BottomTab::Parameters;
        app.open_demo(DemoSet::Fleet, &ctx);
        wait(&mut app, &ctx);
        app.params_mut().show_differences();
        let mut harness = in_browser(app);
        window(&mut harness, 1280.0, 800.0);
        let map = panel_rect(&harness, "map_panel").left();
        let menu = menu_box(&harness, "Every log").rect();
        let button = harness.get_by_label("8 more \u{23f7}").rect();
        let marks = harness.get_by_label("B differs").rect();
        for rect in [menu, button, marks] {
            assert!(rect.right() <= map, "{rect:?} {map}");
        }
        for width in (320..=520).step_by(20) {
            let width = width as f32;
            window(&mut harness, width, 844.0);
            let edge = KITTEST_MARGIN + width;
            let menu = menu_box(&harness, "Every log").rect();
            assert!(menu.right() <= edge, "{width}: {menu:?}");
            assert!(menu.width() > 60.0, "{width}: {menu:?}");
            // two marks at least in a phone's
            let title = harness.get_by_label("Differs").rect();
            assert!(
                width < 360.0 || title.left() + 27.0 <= edge,
                "{width}: {title:?}"
            );
        }
    }

    #[test]
    fn the_parameters_toolbar_wraps_whole_in_a_narrow_window() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.settings.bottom_tab = BottomTab::Parameters;
        app.open_demo(DemoSet::Fleet, &ctx);
        wait(&mut app, &ctx);
        app.params_mut().show_differences();
        with_ui(&mut app, |harness| {
            // the widths at which one pane has the window and the row wraps
            for width in (320..=520u16).step_by(8).map(f32::from) {
                let margin = 2.0 * KITTEST_MARGIN;
                harness.set_size(egui::vec2(width + margin, 844.0));
                harness.run();
                let edge = KITTEST_MARGIN + width;
                for label in ["Differences", "1 differ", "8 more \u{23f7}"] {
                    let rect = harness.get_by_label(label).rect();
                    assert!(rect.right() <= edge, "{label} at {width}: {rect}");
                    assert!(rect.height() < 30.0, "{label} at {width}: {rect}");
                }
            }
        });
    }

    /// Open `path` beside A in `app` and wait until the job is done.
    fn compare(app: &mut AftermissionApp, path: &Path) {
        let ctx = Context::default();
        app.compare_paths(vec![path.to_path_buf()], &ctx);
        assert!(app.job.is_some(), "it opens in the background");
        wait(app, &ctx);
    }

    #[test]
    fn the_title_names_a_and_the_log_compared() {
        assert_eq!(
            window_title("flight.bin", None, 0),
            "flight.bin - Aftermission"
        );
        assert_eq!(
            window_title("flight.bin", Some("baseline.bin"), 0),
            "flight.bin vs baseline.bin - Aftermission"
        );
        assert_eq!(
            window_title("flight1.bin", Some("flight3.bin"), 2),
            "flight1.bin vs flight3.bin and 2 more - Aftermission"
        );
    }

    #[test]
    fn compare_with_adds_a_log_beside_a_and_a_new_a_closes_them_all() {
        use crate::model::SeriesKey;

        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let a_path = app.settings.recent[0].clone();
        app.toggle_series(SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        // a frame shows the new log whole; a seek sets the playhead
        with_ui(&mut app, |_| {});
        app.plot.seek(2.1);
        assert!(!app.plot().resets_view());

        let baseline = dir.path().join("baseline.bin");
        std::fs::write(&baseline, crate::model::testlog::bytes()).unwrap();
        compare(&mut app, &baseline);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert_eq!(app.log_b().unwrap().name, "baseline.bin");
        // A stays as it was: its series, its playhead and its view
        assert_eq!(app.plot().selected.len(), 1);
        assert_eq!(app.plot().playhead(), Some(2.1));
        assert!(!app.plot().resets_view());
        // B's path is offered again, as any log's is
        assert_eq!(app.settings.recent, [baseline.clone(), a_path.clone()]);
        // the row above the plot names B, and the export windows say they
        // write A
        app.param_dialog = Some(ParamDialog::default());
        with_ui(&mut app, |harness| {
            harness.get_by_label("baseline.bin");
            let window =
                harness.get_by_role_and_label(egui::accesskit::Role::Window, "Export parameters");
            window.get_by_label("From A: flight.bin");
        });
        app.param_dialog = None;

        // a second one opens as C and is the one compared; A and B stay
        let other = dir.path().join("other.bin");
        std::fs::write(&other, crate::model::testlog::bytes()).unwrap();
        compare(&mut app, &other);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert_eq!(app.log_b().unwrap().name, "other.bin");
        assert_eq!(app.others.len(), 2);
        assert_eq!(
            app.title(),
            "flight.bin vs other.bin and 1 more - Aftermission"
        );
        assert_eq!(app.plot().playhead(), Some(2.1));
        assert_eq!(
            app.settings.recent,
            [other.clone(), baseline.clone(), a_path.clone()]
        );

        // one that fails is named by the letter it would have had, and
        // leaves the logs open as they were
        let gone = dir.path().join("gone.bin");
        app.compare_paths(vec![gone.clone()], &ctx);
        wait(&mut app, &ctx);
        let error = app.error_text().unwrap().to_string();
        assert!(
            error.starts_with(&format!("D: {}", gone.display())),
            "{error}"
        );
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert_eq!(app.log_b().unwrap().name, "other.bin");
        with_ui(&mut app, |harness| {
            harness.get_by_label(error.as_str());
        });

        // an A that fails leaves them all
        app.open_paths(vec![gone.clone()], &ctx);
        wait(&mut app, &ctx);
        let error = app.error_text().unwrap().to_string();
        assert!(error.starts_with(&gone.display().to_string()), "{error}");
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert_eq!(app.log_b().unwrap().name, "other.bin");

        // an A that lands closes the others
        assert_eq!(app.others.len(), 2);
        reopen(&mut app, &a_path);
        assert!(app.log_b().is_none());
        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label_contains("other.bin").is_none());
        });
    }

    /// The row's offset field, the one spin button on screen; being
    /// edited, a text box, the one with text in it.
    fn offset_field<'h>(harness: &'h Harness<'_>) -> egui_kittest::Node<'h> {
        harness
            .query_by_role(egui::accesskit::Role::SpinButton)
            .or_else(|| {
                harness
                    .get_all_by_role(egui::accesskit::Role::TextInput)
                    .find(|node| {
                        node.accesskit_node()
                            .value()
                            .is_some_and(|value| !value.is_empty())
                    })
            })
            .expect("the row's offset field")
    }

    /// The box of a menu that shows what is chosen in it, `shown`: how the
    /// logs line up, or whose events are listed. A combo box carries that
    /// as its value, not its label.
    fn menu_box<'h, S>(harness: &'h Harness<'_, S>, shown: &str) -> egui_kittest::Node<'h> {
        harness
            .get_all_by_role(egui::accesskit::Role::ComboBox)
            .find(|node| node.accesskit_node().value().as_deref() == Some(shown))
            .unwrap_or_else(|| panic!("no menu showing {shown:?}"))
    }

    #[test]
    fn the_row_lines_b_up_and_a_hand_offset_goes_with_the_pair() {
        use crate::model::SeriesKey;

        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let b_path = dir.path().join("b.bin");
        std::fs::write(&b_path, crate::model::testlog::b_bytes()).unwrap();
        app.toggle_series(SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        compare(&mut app, &b_path);
        let offset = |app: &AftermissionApp| app.others.compared().unwrap().offset();

        // at arming, as the two share no GPS time: A armed at 2.03 s, and
        // B, with no arming, lines up at its start, 10 s, which the row
        // names
        assert_eq!(app.settings.align, Align::Automatic);
        let lineup = &app.others.compared().unwrap().lineup;
        assert_eq!(lineup.took, Way::Arming);
        assert!((offset(&app) + 7.97).abs() < 1e-9, "{}", offset(&app));
        with_ui(&mut app, |harness| {
            menu_box(harness, "At arming");
            harness.get_by_label("A 0:02.03 with B 0:10.00");
            harness.get_by_label("No arming in B; its start stands in");
            // with one log beside A, no word of groups
            menu_box(harness, "At arming").hover();
            harness.run();
            let hint = format!("How B lines up with A on the time axis\n{AUTOMATIC_PAIR_HINT}");
            harness.get_by_role_and_label(egui::accesskit::Role::Label, &hint);
        });
        // the plot reads B on A's clock
        app.plot.seek(2.1);
        assert_eq!(app.plot().readout[0].b, Some((10.1, 6.0)));

        // an offset set by hand, which the plot reads at once, and back
        app.apply(PairAction::ByHand(-8.0), &ctx);
        assert!((offset(&app) + 8.0).abs() < 1e-9);
        assert_eq!(app.plot().readout[0].b, Some((10.1, 6.0)));
        app.apply(PairAction::ByHand(-7.9), &ctx);
        assert_eq!(app.plot().readout[0].b, Some((10.0, 5.0)));
        with_ui(&mut app, |harness| {
            menu_box(harness, "By hand");
            assert!(harness.query_by_label("A 0:02.03 with B 0:10.00").is_none());
        });
        // typed into the row's field, the same; a value that is no number
        // leaves the offset as it was
        let typed = |app: &mut AftermissionApp, text: &str| {
            with_ui(app, |harness| {
                offset_field(harness).click();
                harness.run();
                offset_field(harness).type_text(text);
                harness.run();
                harness.key_press(egui::Key::Enter);
                harness.run();
            });
        };
        typed(&mut app, "-8.5");
        assert!((offset(&app) + 8.5).abs() < 1e-9, "{}", offset(&app));
        typed(&mut app, "inf");
        assert!((offset(&app) + 8.5).abs() < 1e-9, "{}", offset(&app));
        app.apply(PairAction::Reset, &ctx);
        assert!((offset(&app) + 7.97).abs() < 1e-9);

        // at the start, picked in the box: A's 1 s with B's 10 s, kept in
        // the settings
        with_ui(&mut app, |harness| {
            menu_box(harness, "At arming").click();
            harness.run();
            harness.get_by_label("At the start").click();
            harness.run();
        });
        assert_eq!(app.settings.align, Align::Start);
        assert!((offset(&app) + 9.0).abs() < 1e-9, "{}", offset(&app));

        // by UTC cannot hold without GPS time: at arming takes effect, the
        // row says why, and the choice made stays for the next pair
        app.apply(PairAction::Align(Align::Utc), &ctx);
        assert_eq!(app.settings.align, Align::Utc);
        let lineup = &app.others.compared().unwrap().lineup;
        assert_eq!(lineup.took, Way::Arming);
        assert_eq!(
            lineup.note.map(|note| note.text(Letter::B)).as_deref(),
            Some(
                "No GPS time in either log; lined up at arming. No arming in B; its start stands in"
            )
        );

        // a typed inf or NaN leaves the offset as it was
        let before = offset(&app);
        for typed in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            app.apply(PairAction::ByHand(typed), &ctx);
            assert_eq!(offset(&app).to_bits(), before.to_bits(), "{typed}");
        }

        // a hand offset is its log's own: a log opened after it has none,
        // and closing that one comes back to it
        app.apply(PairAction::ByHand(3.0), &ctx);
        compare(&mut app, &b_path);
        assert_eq!(app.others.compared().unwrap().by_hand, None);
        assert!((offset(&app) + 7.97).abs() < 1e-9);
        app.close_compared(&ctx);
        assert_eq!(app.others.compared().unwrap().by_hand, Some(3.0));

        // the CSV window says B's lines stay out of the file
        app.csv_dialog = Some(CsvDialog::default());
        with_ui(&mut app, |harness| {
            harness.get_by_label("B's lines are left out: the file holds A's series");
        });
        app.csv_dialog = None;

        // closing B fits the map to A's track again
        with_ui(&mut app, |_| {});
        assert!(!app.map.fits());
        app.close_compared(&ctx);
        assert!(app.map.fits());
    }

    #[test]
    fn swap_reviews_b_as_a_and_a_second_swap_undoes_it() {
        use crate::model::SeriesKey;

        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let b_path = dir.path().join("b.bin");
        std::fs::write(&b_path, crate::model::testlog::b_bytes()).unwrap();
        let att = |field: &str| SeriesKey {
            type_name: "ATT".into(),
            field: field.into(),
            instance: None,
        };
        // B logs no pitch
        app.toggle_series(att("Roll"));
        app.toggle_series(att("Pitch"));
        compare(&mut app, &b_path);
        app.apply(PairAction::ByHand(-8.0), &ctx);

        // not while a job runs: a log could land under a letter that
        // changed. The alignment and a hand offset apply meanwhile, and the
        // log that lands takes the alignment chosen, with no hand offset
        app.compare_paths(vec![b_path.clone()], &ctx);
        app.apply(PairAction::Swap, &ctx);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        app.apply(PairAction::Align(Align::Start), &ctx);
        app.apply(PairAction::ByHand(-3.0), &ctx);
        wait(&mut app, &ctx);
        let b = app.others.compared().unwrap();
        assert_eq!((b.lineup.took, b.by_hand), (Way::Start, None));
        app.close_compared(&ctx);
        assert_eq!(app.others.compared().unwrap().by_hand, Some(-3.0));
        app.apply(PairAction::Align(Align::Arming), &ctx);

        app.apply(PairAction::ByHand(-8.0), &ctx);
        app.plot.seek(2.1);
        with_ui(&mut app, |harness| {
            harness.get_by_label("Swap").click();
            harness.run();
        });
        assert_eq!(app.log().unwrap().name, "b.bin");
        assert_eq!(app.log_b().unwrap().name, "flight.bin");
        let b = app.others.compared().unwrap();
        assert_eq!(b.by_hand, Some(8.0));
        // worked out afresh the other way round: A's start, 10 s, with
        // B's arming at 2.03 s
        assert!((b.lineup.offset - 7.97).abs() < 1e-9, "{}", b.lineup.offset);
        assert_eq!(
            b.lineup.note.map(|note| note.text(Letter::B)).as_deref(),
            Some("No arming in A; its start stands in")
        );
        // the plot keeps both series, pitch for B's side alone, and the
        // playhead stays at the same moment, on the new A's clock
        assert_eq!(app.plot().selected.len(), 2);
        assert!(app.plot().selected[1].data.xs.is_empty());
        assert!(app.plot().selected[1].data_b.is_some());
        let playhead = app.plot().playhead().unwrap();
        assert!((playhead - 10.1).abs() < 1e-9, "{playhead}");

        // and back, as it was
        app.apply(PairAction::Swap, &ctx);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert_eq!(app.others.compared().unwrap().by_hand, Some(-8.0));
        assert_eq!(app.plot().selected.len(), 2);
        assert!(!app.plot().selected[1].data.xs.is_empty());
        let playhead = app.plot().playhead().unwrap();
        assert!((playhead - 2.1).abs() < 1e-9, "{playhead}");

        // closing B takes the series only B had along
        app.apply(PairAction::Swap, &ctx);
        app.close_compared(&ctx);
        assert_eq!(app.plot().selected.len(), 1);
    }

    #[test]
    fn what_only_b_logs_is_listed_under_a_s_types_to_plot_from_b() {
        use crate::model::SeriesKey;

        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let b_path = dir.path().join("extra.bin");
        std::fs::write(&b_path, crate::model::testlog::b_extra_bytes()).unwrap();
        compare(&mut app, &b_path);
        let vibe = SeriesKey {
            type_name: "VIBE".into(),
            field: "VibeX".into(),
            instance: None,
        };

        // the section, closed, counts ATT, IMU and VIBE; opened, a tick
        // plots VIBE.VibeX from B, its chip marked B's
        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label("VIBE (4)").is_none(), "closed");
            harness.get_by_label("Only in B (3)").click();
            harness.run();
            harness.get_by_label("VIBE (4)").click();
            harness.run();
            harness.get_by_label("VibeX").click();
            harness.run();
            harness.get_by_label("B VIBE.VibeX");
        });
        assert!(app.plot().is_selected_b(&vibe));
        assert_eq!(app.plot().showing().count(), 0, "B's, no A series");
        assert_eq!(app.unplotted(), "B's lines are not exported");

        // the list is worked out once for the pair and kept: emptied by
        // hand, it stays empty over a frame, as nothing works it out again
        let ids = (app.log().unwrap().id, app.log_b().unwrap().id);
        let types = |app: &AftermissionApp| app.only_in_b.as_ref().unwrap().types.len();
        assert_eq!(app.only_in_b.as_ref().unwrap().pair, ids);
        app.only_in_b.as_mut().unwrap().types.clear();
        with_ui(&mut app, |_| {});
        assert_eq!(types(&app), 0, "kept, not worked out again");

        // a swap works it out anew for the pair the other way round, and
        // swapping back, anew again
        app.apply(PairAction::Swap, &ctx);
        with_ui(&mut app, |_| {});
        assert_eq!(app.only_in_b.as_ref().unwrap().pair, (ids.1, ids.0));
        assert_ne!(types(&app), 0);
        app.apply(PairAction::Swap, &ctx);
        with_ui(&mut app, |_| {});
        assert_eq!(app.only_in_b.as_ref().unwrap().pair, ids);
        assert_eq!(types(&app), 3);

        // with a series of A's, the hint is A's (hidden through the
        // legend, still A's: see the plot's has_a_series)
        app.toggle_series(SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        assert_eq!(app.unplotted(), "Plot a series first");

        // the filter matches B's type names and field names, not units,
        // and the header counts the types it shows
        app.filter = "Vibe".into();
        with_ui(&mut app, |harness| {
            harness.get_by_label("Only in B (1)");
            harness.get_by_label("VibeX");
        });
        app.filter = "rad".into();
        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label("Only in B (3)").is_none());
        });
        app.filter.clear();

        // the same file opened again is another log, C: only B's id
        // changes, and the list, emptied by hand, is worked out anew
        app.only_in_b.as_mut().unwrap().types.clear();
        compare(&mut app, &b_path);
        with_ui(&mut app, |harness| {
            harness.get_by_label("Only in C (3)");
            harness.get_by_label("C VIBE.VibeX");
        });
        let new_b = app.log_b().unwrap().id;
        assert_ne!(new_b, ids.1);
        assert_eq!(app.only_in_b.as_ref().unwrap().pair, (ids.0, new_b));
        assert_eq!(types(&app), 3);

        // closing them takes the section and B's series away
        app.close_others(&ctx);
        with_ui(&mut app, |harness| {
            assert!(harness.query_by_label("Only in B (3)").is_none());
        });
        assert!(app.only_in_b.is_none());
        assert!(!app.plot().is_selected_b(&vibe));
        assert_eq!(app.plot().selected.len(), 1);
    }

    /// `flight.bin` as A with `named` files beside it, each of its bytes,
    /// the last compared.
    fn beside(dir: &Path, named: &[(&str, Vec<u8>)]) -> AftermissionApp {
        let mut app = opened(dir);
        for (name, bytes) in named {
            let path = dir.join(name).components().collect::<PathBuf>();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            compare(&mut app, &path);
            assert!(app.error.is_none(), "{:?}", app.error);
        }
        app
    }

    /// What the logs beside A are called, the one compared in brackets.
    fn places(app: &AftermissionApp) -> Vec<String> {
        let compared = app.others.compared_place();
        app.others
            .iter()
            .enumerate()
            .map(|(place, other)| {
                let name = &other.log.name;
                if place == compared {
                    format!("[{name}]")
                } else {
                    name.clone()
                }
            })
            .collect()
    }

    #[test]
    fn the_menu_picks_the_log_compared_and_every_panel_says_its_letter() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let mut app = beside(
            dir.path(),
            &[
                ("b.bin", testlog::b_bytes()),
                ("c.bin", testlog::vehicle_bytes("MAV_SYSID", 3.0)),
                ("d.bin", testlog::bytes()),
            ],
        );
        app.toggle_series(crate::model::SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        // set by hand, c.bin starts long after A ends
        app.apply(PairAction::Pick(1), &Context::default());
        app.apply(PairAction::ByHand(60.0), &Context::default());
        app.apply(PairAction::Pick(2), &Context::default());
        with_ui(&mut app, |harness| {
            harness.get_by_label("Make A");
            menu_box(harness, "Every log's events").click();
            harness.run();
            harness.get_by_label("A's and D's events").click();
            harness.run();
            assert!(harness.query_all_by_label("ATT.Roll (deg) (D)").count() > 0);
            harness.get_by_label("D d.bin \u{23f7}").click();
            harness.run();
            // every log open, A first, in columns
            harness.get_by_label("A          flight.bin");
            harness.get_by_label("B          b.bin        at arming, -8.0 s");
            harness.get_by_label("D          d.bin        at arming, +0.0 s");
            // A's row is no choice
            harness.get_by_label("A          flight.bin").click();
            harness.run();
            harness
                .get_by_label("C   ID 3   c.bin        by hand, +60.0 s   starts 58 s after A ends")
                .click();
            harness.run();
            assert!(harness.query_by_label("A          flight.bin").is_none());
            harness.get_by_label("C c.bin \u{23f7}");
            menu_box(harness, "A's and C's events");
            harness.get_by_label("C starts 58 s after A ends; nothing overlaps");
            // the table's column, once A is compared with one log alone, and
            // whose events are listed is not asked over the parameters
            harness.get_by_label("Parameters").click();
            harness.run();
            harness.get_by_label("Differs");
            assert!(harness.query_by_label("C").is_none());
            menu_box(harness, "Every log").click();
            harness.run();
            harness.get_by_label("A and C").click();
            harness.run();
            menu_box(harness, "A and C");
            harness.get_by_label("C");
            assert!(harness.query_by_label("Differs").is_none());
            let boxes = harness.get_all_by_role(egui::accesskit::Role::ComboBox);
            assert!(boxes.into_iter().all(|node| {
                let shown = node.accesskit_node().value().unwrap_or_default();
                !shown.contains("events")
            }));
        });
        assert_eq!(places(&app), ["b.bin", "[c.bin]", "d.bin"]);
        assert_eq!(app.title(), "flight.bin vs c.bin and 2 more - Aftermission");
    }

    #[test]
    fn a_third_log_lists_every_log_s_events_and_one_that_closes_takes_its_own() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let logs = [("b.bin", testlog::bytes()), ("c.bin", testlog::bytes())];
        let mut app = beside(dir.path(), &logs[..1]);
        // how many logs' arming is listed, whose toggle or menu is `named`;
        // 10 more where that is a toggle that is off
        let armed = |app: &mut AftermissionApp, named: &str| {
            app.events.set_filter("Armed");
            let mut found = 0;
            with_ui(app, |harness| {
                if named.starts_with("Every") {
                    menu_box(harness, named);
                } else {
                    // the toggle alone: the menu is for three logs or more
                    let mut boxes = harness.query_all_by_role(egui::accesskit::Role::ComboBox);
                    assert!(boxes.all(|node| {
                        let shown = node.accesskit_node().value().unwrap_or_default();
                        !shown.contains("events")
                    }));
                    let on = harness.get_by_label(named).accesskit_node().toggled();
                    let on = on == Some(egui::accesskit::Toggled::True);
                    found = if on { 0 } else { 10 };
                }
                found += harness.query_all_by_label_contains("Armed").count();
            });
            found
        };
        assert_eq!(armed(&mut app, "B's events"), 11, "off, and A's alone");
        std::fs::write(dir.path().join("c.bin"), &logs[1].1).unwrap();
        compare(&mut app, &dir.path().join("c.bin"));
        assert_eq!(armed(&mut app, "Every log's events"), 3);
        // C closes: B's events stay, and the toggle is on
        app.close_compared(&ctx);
        assert_eq!(armed(&mut app, "B's events"), 2);
        // a new A and one beside it start afresh
        reopen(&mut app, &dir.path().join("flight.bin"));
        compare(&mut app, &dir.path().join("b.bin"));
        assert_eq!(armed(&mut app, "B's events"), 11);

        // turned on by hand, it holds for a third log and for a new A
        with_ui(&mut app, |harness| {
            harness.get_by_label("B's events").click();
            harness.run();
        });
        compare(&mut app, &dir.path().join("c.bin"));
        assert_eq!(armed(&mut app, "Every log's events"), 3);
        reopen(&mut app, &dir.path().join("flight.bin"));
        compare(&mut app, &dir.path().join("b.bin"));
        assert_eq!(armed(&mut app, "B's events"), 2);
    }

    /// The rows of the events list drawn, by their text and their tops,
    /// without the tip on the one hovered.
    fn event_rows(harness: &Harness<'_, AftermissionApp>) -> Vec<(String, i32)> {
        harness
            .query_all_by_label_contains("0:")
            .filter_map(|node| {
                let label = node.accesskit_node().label()?;
                let is_row = label.contains("  ");
                is_row.then(|| (label, node.rect().top().round() as i32))
            })
            .collect()
    }

    /// Scroll the events list to its top by the wheel. The rows then drawn
    /// are returned, which are others than before.
    fn scroll_events_up(harness: &mut Harness<'_, AftermissionApp>) -> Vec<(String, i32)> {
        let before = event_rows(harness);
        let list = panel_rect(harness, "bottom_panel");
        harness.hover_at(list.center());
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, 2000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(20);
        let scrolled = event_rows(harness);
        assert_ne!(scrolled, before);
        scrolled
    }

    #[test]
    fn another_log_compared_leaves_a_list_of_every_log_s_events_in_its_place() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let mut app = beside(
            dir.path(),
            &[("b.bin", testlog::bytes()), ("c.bin", testlog::bytes())],
        );
        app.plot.seek(3.0);
        let mut harness = in_browser(app);
        window(&mut harness, 1280.0, 800.0);
        harness.run_steps(10);
        let scrolled = scroll_events_up(&mut harness);
        // in sight and out of it
        press(&mut harness, "B b.bin");
        harness.run_steps(10);
        assert_eq!(places(harness.state()), ["[b.bin]", "c.bin"]);
        assert_eq!(event_rows(&harness), scrolled);
        press(&mut harness, "Parameters");
        press(&mut harness, "C c.bin");
        press(&mut harness, "Events");
        harness.run_steps(10);
        assert_eq!(places(harness.state()), ["b.bin", "[c.bin]"]);
        assert_eq!(event_rows(&harness), scrolled);
    }

    #[test]
    fn a_log_that_opens_or_closes_leaves_a_list_of_a_s_events_in_its_place() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        // A has more messages than the list shows, one a second
        let dir = tempfile::tempdir().unwrap();
        let mut w = LogWriter::new();
        w.define(1, "MSG", "QZ", &["TimeUS", "Message"]).unwrap();
        for second in 1..=30u64 {
            let note = Value::Str(format!("note {second}"));
            w.record("MSG", &[Value::U64(second * 1_000_000), note])
                .unwrap();
        }
        let [a, b] = ["a.bin", "b.bin"].map(|name| dir.path().join(name));
        std::fs::write(&a, w.into_bytes()).unwrap();
        std::fs::write(&b, crate::model::testlog::bytes()).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        reopen(&mut app, &a);
        app.plot.seek(20.5);
        let mut harness = in_browser(app);
        window(&mut harness, 1280.0, 800.0);
        harness.run_steps(10);
        let scrolled = scroll_events_up(&mut harness);
        for out_of_sight in [false, true] {
            for opens in [true, false] {
                if out_of_sight {
                    press(&mut harness, "Parameters");
                }
                if opens {
                    compare(harness.state_mut(), &b);
                } else {
                    harness.state_mut().close_compared(&Context::default());
                }
                harness.run_steps(4);
                if out_of_sight {
                    press(&mut harness, "Events");
                }
                harness.run_steps(10);
                assert_eq!(harness.state().others.len(), usize::from(opens));
                assert_eq!(
                    event_rows(&harness),
                    scrolled,
                    "out of sight {out_of_sight}, opens {opens}"
                );
            }
        }
    }

    #[test]
    fn every_log_s_modes_have_a_lane_while_the_window_has_room() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let named = ["b.bin", "c.bin", "d.bin", "e.bin"];
        let app = beside(dir.path(), &named.map(|name| (name, testlog::bytes())));
        let mut harness = in_browser(app);
        // the letters drawn at the lanes, by their color, from the top
        let lanes = |harness: &Harness<'_, AftermissionApp>| -> Vec<egui::Color32> {
            let mut chips: Vec<(f32, egui::Color32)> = Vec::new();
            for clipped in &harness.output().shapes {
                if let egui::Shape::Rect(shape) = &clipped.shape
                    && shape.rect.size() == egui::Vec2::splat(crate::legend::SMALL_CHIP)
                {
                    chips.push((shape.rect.top(), shape.fill));
                }
            }
            chips.sort_by(|a, b| a.0.total_cmp(&b.0));
            chips.into_iter().map(|(_, color)| color).collect()
        };
        let of = |letters: &[Letter]| -> Vec<egui::Color32> {
            letters.iter().map(|letter| letter.color()).collect()
        };
        let [c, d, e] = [1, 2, 3].map(Letter::of_other);
        window(&mut harness, 1280.0, 800.0);
        let all = of(&[Letter::A, Letter::B, c, d, e]);
        assert_eq!(lanes(&harness), all);
        harness.state_mut().pick(1, &Context::default());
        harness.run();
        assert_eq!(lanes(&harness), all, "in their places");
        // on a phone held sideways, A's and the one compared
        window(&mut harness, 700.0, 330.0);
        assert_eq!(lanes(&harness), of(&[Letter::A, c]));
        harness.state_mut().pick(3, &Context::default());
        harness.run();
        assert_eq!(lanes(&harness), of(&[Letter::A, e]));
    }

    #[test]
    fn whose_events_are_listed_can_be_chosen_in_any_window() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let app = beside(
            dir.path(),
            &[("b.bin", testlog::bytes()), ("c.bin", testlog::bytes())],
        );
        let mut harness = in_browser(app);
        let menu =
            |harness: &Harness<'_, AftermissionApp>| menu_box(harness, "Every log's events").rect();
        // the size the app opens at: whole, beside the map
        window(&mut harness, 1280.0, 800.0);
        let whole = menu(&harness);
        let map = panel_rect(&harness, "map_panel");
        assert!(whole.right() <= map.left(), "{whole:?} {map:?}");
        // a phone's, upright
        window(&mut harness, 375.0, 640.0);
        let phone = menu(&harness);
        assert!(phone.right() <= 375.0 + KITTEST_MARGIN, "{phone:?}");
        assert!((phone.width() - whole.width()).abs() < 0.5, "{phone:?}");
        // the narrowest the plot gets beside a pane: its words cut short
        window(&mut harness, 560.0, 800.0);
        press(&mut harness, "Map");
        let map = panel_rect(&harness, "map_panel_narrow");
        let edge = egui::pos2(map.left(), map.center().y);
        drag(&mut harness, edge, egui::vec2(-300.0, 0.0));
        let map = panel_rect(&harness, "map_panel_narrow");
        assert!(map.left() < PLOT_WIDTH + 20.0, "{map:?}");
        let cut = menu(&harness);
        assert!(cut.right() <= map.left(), "{cut:?} {map:?}");
        assert!(cut.width() < whole.width(), "{cut:?}");
        // and it opens there
        menu_box(&harness, "Every log's events").click();
        harness.run();
        press(&mut harness, "A's events");
        menu_box(&harness, "A's events");
    }

    #[test]
    fn any_log_s_event_is_sought_and_reached_and_compares_nothing() {
        // A is 1 s to 100 s; B, C and D arm at 40.5, 50.5 and 60.5 s on
        // A's clock
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = long_flight(dir.path());
        for (name, armed) in [("b.bin", 40.5), ("c.bin", 50.5), ("d.bin", 60.5)] {
            let path = dir.path().join(name);
            let bytes = crate::model::testlog::timed_bytes(&[5.0, 15.0], Some(5.0), None);
            std::fs::write(&path, bytes).unwrap();
            compare(&mut app, &path);
            app.apply(PairAction::ByHand(armed - 5.0), &ctx);
        }
        app.pick(1, &ctx);
        let mut harness = player(app);
        harness.run_steps(8);
        harness.get_by_label_contains("D Armed").click();
        harness.run_steps(4);
        assert!((playhead(&harness) - 60.5).abs() < 1e-9);
        assert_eq!(places(harness.state()), ["b.bin", "[c.bin]", "d.bin"]);

        // playing reaches B's, then C's, and highlights each
        let lit = |harness: &Harness<'_, AftermissionApp>, row: &str| {
            let row = harness.get_by_label_contains(row);
            row.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
        };
        harness.state_mut().settings.speed = Speed::from(5);
        harness.state_mut().plot.seek(40.0);
        harness.run_steps(4);
        assert!(!lit(&harness, "B Armed"));
        harness.key_press(egui::Key::Space);
        for (row, before) in [("B Armed", 50.5), ("C Armed", 60.5)] {
            for _ in 0..100 {
                if lit(&harness, row) {
                    break;
                }
                harness.step();
            }
            assert!(lit(&harness, row), "{row}");
            assert!(playhead(&harness) < before);
        }
    }

    #[test]
    fn a_click_in_the_maps_legend_compares_that_log_in_every_panel() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let mut app = beside(
            dir.path(),
            &[("b.bin", testlog::bytes()), ("c.bin", testlog::b_bytes())],
        );
        app.settings.online_tiles = false;
        assert_eq!(places(&app), ["b.bin", "[c.bin]"]);
        app.plot.seek(2.1);
        with_ui(&mut app, |harness| {
            // the map's panel is narrower than the window, and the legend
            // starts open there; its rows say what the menu's do
            harness.get_by_label("2 tracks");
            harness.get_by_label("C c.bin no track");
            menu_box(harness, "Every log's events").click();
            harness.run();
            harness.get_by_label("A's and C's events").click();
            harness.run();
            harness.get_by_label("B b.bin").click();
            // the list, which has other rows now, scrolls to its place
            harness.run_steps(10);
            menu_box(harness, "A's and B's events");
            harness.get_by_label("B b.bin \u{23f7}");
        });
        assert_eq!(places(&app), ["[b.bin]", "c.bin"]);
        assert!(!app.map.fits(), "the map's view stays");
        assert_eq!(app.plot.cursor, Some(2.1));

        // and where the map has a phone's window, whose legend starts folded
        let mut harness = in_browser(app);
        window(&mut harness, 375.0, 640.0);
        press(&mut harness, "Map");
        press(&mut harness, "Open the legend");
        for (row, compared) in [
            ("C c.bin no track", ["b.bin", "[c.bin]"]),
            ("B b.bin", ["[b.bin]", "c.bin"]),
        ] {
            harness.get_by_label(row).click();
            harness.run_steps(10);
            assert_eq!(places(harness.state()), compared);
        }
        let mut app = harness.into_state();

        // a seek by a log that is not the one compared goes by its own clock
        let c = app.others.iter().nth(1).unwrap();
        let (id, offset) = (c.log.id, c.offset());
        assert!(offset.abs() > 1.0, "{offset}");
        app.seek_to(id, 2.0 - offset);
        assert!((app.plot.cursor.unwrap() - 2.0).abs() < 1e-9);
        // and an id no log has any more moves nothing
        app.close_compared(&Context::default());
        app.close_compared(&Context::default());
        app.seek_to(id, 1.5 - offset);
        assert!((app.plot.cursor.unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_log_picked_leaves_the_screen_as_it_is_and_one_that_lands_does_not() {
        use crate::model::{SeriesKey, testlog};

        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = beside(
            dir.path(),
            &[
                ("b.bin", testlog::bytes()),
                ("c.bin", testlog::b_extra_bytes()),
            ],
        );
        let vibe = SeriesKey {
            type_name: "VIBE".into(),
            field: "VibeX".into(),
            instance: None,
        };
        app.plot.toggle_b(vibe);
        let filled = |app: &AftermissionApp| -> Vec<bool> {
            app.plot()
                .selected
                .iter()
                .map(|s| s.data_b.is_some())
                .collect()
        };
        assert_eq!(filled(&app), [true]);
        assert_eq!(app.unplotted(), "C's lines are not exported");
        app.plot.seek(2.1);
        with_ui(&mut app, |_| {});
        assert!(!app.map.fits());

        // B logs no VIBE: the series stays, empty, and says so
        app.pick(0, &ctx);
        assert!(!app.map.fits(), "the map's view stays");
        assert_eq!(filled(&app), [false]);
        assert_eq!(app.unplotted(), "Plot a series first", "B has no line");
        with_ui(&mut app, |harness| {
            harness.get_by_label("VIBE.VibeX").hover();
            harness.run();
            harness.get_by_label("not in A or B");
        });
        // through Make A and back too, and C fills it again
        app.apply(PairAction::Swap, &ctx);
        assert_eq!(filled(&app), [false]);
        app.apply(PairAction::Swap, &ctx);
        app.pick(1, &ctx);
        assert_eq!(filled(&app), [true]);

        // a log that lands, or closes, sets the pair up afresh
        app.pick(0, &ctx);
        app.close_compared(&ctx);
        assert_eq!(places(&app), ["[c.bin]"]);
        assert_eq!(filled(&app), [true], "C, B now, has it");
        assert!(app.map.fits());
        compare(&mut app, &dir.path().join("b.bin"));
        assert!(app.plot().selected.is_empty());
        assert!(app.map.fits());
    }

    #[test]
    fn the_alignment_is_for_every_log_and_clears_every_hand_offset() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = beside(
            dir.path(),
            &[("b.bin", testlog::b_bytes()), ("c.bin", testlog::bytes())],
        );
        app.apply(PairAction::ByHand(5.0), &ctx);
        app.pick(0, &ctx);
        app.apply(PairAction::ByHand(6.0), &ctx);
        // set by hand, B still shows the choice that holds for the others
        assert_eq!(marked(&mut app), ["Automatic"]);
        app.apply(PairAction::Align(Align::Start), &ctx);
        let offsets: Vec<f64> = app.others.iter().map(Other::offset).collect();
        assert!(app.others.iter().all(|other| other.by_hand.is_none()));
        assert!((offsets[0] + 9.0).abs() < 1e-9 && offsets[1].abs() < 1e-9);
        // picking is no choice of alignment, and waits for no job
        let release = hold_job(&mut app, &ctx, dir.path().join("out.csv"));
        app.apply(PairAction::Pick(1), &ctx);
        assert_eq!(places(&app), ["b.bin", "[c.bin]"]);
        // the rest does wait
        app.apply(PairAction::Close, &ctx);
        app.apply(PairAction::Swap, &ctx);
        app.close_others(&ctx);
        assert_eq!(places(&app), ["b.bin", "[c.bin]"]);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        release.send(()).unwrap();
        wait(&mut app, &ctx);

        // a pair has no others for the choice to hold for
        app.close_compared(&ctx);
        app.apply(PairAction::ByHand(6.0), &ctx);
        assert!(marked(&mut app).is_empty());
    }

    /// The log of a vehicle that armed 50 s after its boot, which was
    /// `later` seconds after a mission's first: a sample every 10 s, from
    /// 10 s to 500 s. None is a log without a GPS time.
    fn vehicle(later: Option<u64>) -> Vec<u8> {
        let times: Vec<f64> = (0..50).map(|i| 10.0 + 10.0 * f64::from(i)).collect();
        let fix = later.map(|later| (60.0, 400_000_000 + 1000 * later));
        crate::model::testlog::timed_bytes(&times, Some(50.0), fix)
    }

    /// The first of `named` as A, the roll on the plot, and the rest beside
    /// it, each a [`vehicle`].
    fn mission(dir: &Path, named: &[(&str, Option<u64>)]) -> AftermissionApp {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        for (name, later) in named {
            let path = dir.join(name);
            std::fs::write(&path, vehicle(*later)).unwrap();
            if app.log().is_some() {
                compare(&mut app, &path);
            } else {
                reopen(&mut app, &path);
                app.toggle_series(crate::model::SeriesKey {
                    type_name: "ATT".into(),
                    field: "Roll".into(),
                    instance: None,
                });
            }
        }
        app
    }

    /// B took off beside A; C and D an hour on, together; E has no fix.
    const TWO_SORTIES: [(&str, Option<u64>); 5] = [
        ("a.bin", Some(0)),
        ("b.bin", Some(12)),
        ("c.bin", Some(3600)),
        ("d.bin", Some(3630)),
        ("e.bin", None),
    ];

    #[test]
    fn logs_that_share_time_with_a_line_up_by_utc_and_a_group_apart_at_arming() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = mission(dir.path(), &TWO_SORTIES);
        let ways = |app: &AftermissionApp| -> Vec<String> {
            assert!(app.others.iter().all(|other| other.lineup.note.is_none()));
            app.others.iter().map(placed).collect()
        };
        let at_arming = "at arming, +0.0 s";
        assert_eq!(
            ways(&app),
            ["by UTC, +12.0 s", at_arming, "by group, +30.0 s", at_arming]
        );
        // each has a line to compare within A's time
        app.plot.seek(300.0);
        for place in 0..4 {
            app.pick(place, &Context::default());
            assert!(app.plot().readout[0].b.is_some(), "{place}");
        }

        // the box says how the log compared went, and marks what was asked
        app.pick(0, &Context::default());
        with_ui(&mut app, |harness| {
            menu_box(harness, "By UTC").hover();
            harness.run();
            // the box goes by its hover text too, so the text itself is asked
            let hint =
                format!("How the logs beside A line up with it on the time axis\n{AUTOMATIC_HINT}");
            harness.get_by_role_and_label(egui::accesskit::Role::Label, &hint);
            menu_box(harness, "By UTC").click();
            harness.run();
            let choice = harness.get_by_label("Automatic");
            assert_eq!(
                choice.accesskit_node().toggled(),
                Some(egui::accesskit::Toggled::True)
            );
        });

        // the arming of C, 50 s after its boot, is 20 s after D's
        app.pick(2, &Context::default());
        with_ui(&mut app, |harness| {
            menu_box(harness, "By group");
            harness.get_by_label("A 0:50.00 with D 0:20.00");
        });

        // with C as A, D goes by UTC, and B in step with the old A
        app.pick(1, &Context::default());
        app.apply(PairAction::Swap, &Context::default());
        assert_eq!(places(&app), ["b.bin", "[a.bin]", "d.bin", "e.bin"]);
        assert_eq!(
            ways(&app),
            ["by group, +12.0 s", at_arming, "by UTC, +30.0 s", at_arming]
        );
    }

    #[test]
    fn make_a_moves_no_log_and_a_second_brings_the_view_back() {
        let dir = tempfile::tempdir().unwrap();
        // and F, which only B links to A
        let mut named = TWO_SORTIES.to_vec();
        named.push(("f.bin", Some(495)));
        let mut harness = player(mission(dir.path(), &named));
        let ctx = Context::default();
        harness.step();
        PlotPanel::zoom_to(&harness.ctx, 100.0..=300.0);
        harness.state_mut().plot.seek(212.0);
        harness.step();
        // where each log is by name, on the clock of a.bin
        let on_screen = |app: &AftermissionApp| {
            let mut at: Vec<(String, f64)> = vec![(app.log().unwrap().name.clone(), 0.0)];
            at.extend(app.others.iter().map(|o| (o.log.name.clone(), o.offset())));
            at.sort_by(|x, y| x.0.cmp(&y.0));
            let of_a = at[0].1;
            at.iter()
                .map(|(_, offset)| offset - of_a)
                .collect::<Vec<_>>()
        };
        let near = |found: &[f64], wanted: &[f64]| {
            assert_eq!(found.len(), wanted.len());
            let mut pairs = found.iter().zip(wanted);
            assert!(
                pairs.all(|(x, y)| (x - y).abs() < 1e-6),
                "{found:?}, not {wanted:?}"
            );
        };
        let before = [0.0, 12.0, 0.0, 30.0, 0.0, 495.0];
        near(&on_screen(harness.state()), &before);
        let view = |harness: &Harness<'_, AftermissionApp>| {
            let range = harness.state().plot.zoomed_range(&harness.ctx).unwrap();
            [*range.start(), *range.end(), playhead(harness)]
        };
        for place in 0..5 {
            harness.state_mut().pick(place, &ctx);
            let offset = harness.state().others.compared().unwrap().offset();
            harness.state_mut().swap(&ctx);
            harness.step();
            near(&on_screen(harness.state()), &before);
            let moved = [100.0, 300.0, 212.0].map(|time| time - offset);
            near(&view(&harness), &moved);
            harness.state_mut().swap(&ctx);
            harness.step();
            assert_eq!(harness.state().log().unwrap().name, "a.bin");
            near(&on_screen(harness.state()), &before);
            near(&view(&harness), &[100.0, 300.0, 212.0]);
        }

        // with C, the one compared, moved 5 s by hand, the logs that follow
        // their lineup go by C's own clock, 5 s from where they were, and
        // come back
        harness.state_mut().pick(1, &ctx);
        harness.state_mut().apply(PairAction::ByHand(5.0), &ctx);
        let by_hand = [0.0, 12.0, 5.0, 30.0, 0.0, 495.0];
        near(&on_screen(harness.state()), &by_hand);
        harness.state_mut().swap(&ctx);
        near(
            &on_screen(harness.state()),
            &[0.0, 17.0, 5.0, 35.0, 5.0, 500.0],
        );
        harness.state_mut().swap(&ctx);
        near(&on_screen(harness.state()), &by_hand);
    }

    #[test]
    fn a_log_that_shares_no_time_with_a_is_warned_of_unless_automatic_put_it_there() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        // B overlaps both A and C, which starts 5 min after A ends
        let named = [
            ("a.bin", Some(0)),
            ("b.bin", Some(400)),
            ("c.bin", Some(800)),
        ];
        let mut app = mission(dir.path(), &named);
        let after = "C starts 5 min after A ends; nothing overlaps";
        // whether it is said in the warning color, or else the weak one
        let warns = |app: &mut AftermissionApp| {
            let mut warns = None;
            with_ui(app, |harness| {
                harness.get_by_label(after);
                let visuals = harness.ctx.global_style().visuals.clone();
                let mut texts = harness
                    .output()
                    .shapes
                    .iter()
                    .filter_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(drawn) if drawn.galley.text() == after => {
                            Some(drawn.galley.job.sections[0].format.color)
                        }
                        _ => None,
                    });
                let color = texts.next().unwrap();
                warns = Some(color == visuals.warn_fg_color);
                assert!(warns == Some(true) || color == visuals.weak_text_color());
            });
            warns.unwrap()
        };
        assert_eq!(placed(app.others.compared().unwrap()), "by UTC, +800.0 s");
        assert!(!warns(&mut app));
        app.apply(PairAction::ByHand(810.0), &ctx);
        assert!(warns(&mut app), "by hand");
        app.apply(PairAction::Align(Align::Utc), &ctx);
        assert!(warns(&mut app), "by UTC, as asked");
    }

    #[test]
    fn a_log_that_lands_or_closes_moves_the_one_compared_everywhere() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let ctx = Context::default();
        // C, landing last, shares time with A and with B, which share none
        let group = [("1.bin", 0), ("2.bin", 800), ("3.bin", 400)]
            .map(|(name, later)| (name, Some(vehicle(Some(later)))));
        hand_over(&mut app, Slot::A, group.to_vec());
        // a time of B's own put under the playhead, as its events and its
        // track do, and what the plot reads of it there
        let read = |app: &mut AftermissionApp, time: f64| {
            app.seek_to(app.log_b().unwrap().id, time);
            let b = app.plot().readout[0].b.map(|(time, _)| time);
            (app.plot().playhead().unwrap(), b)
        };
        let mut before = None;
        labels_until_idle(&mut app, &ctx, |app| {
            if app.log().is_some() && app.plot().selected.is_empty() {
                app.toggle_series(crate::model::SeriesKey {
                    type_name: "ATT".into(),
                    field: "Roll".into(),
                    instance: None,
                });
            }
            if app.others.len() == 1 {
                before = Some(read(app, 100.0));
            }
        });
        assert_eq!(before, Some((100.0, Some(100.0))), "at arming");
        assert_eq!(places(&app), ["[2.bin]", "3.bin"]);
        // B has moved 800 s on, away from the playhead, which stays
        assert_eq!(app.plot().playhead(), Some(100.0));
        assert_eq!(app.plot().readout[0].b, None);
        assert_eq!(read(&mut app, 100.0), (900.0, Some(100.0)));

        // C closes: B is back at arming, and the playhead at the last time
        // that is left
        app.pick(1, &ctx);
        app.close_compared(&ctx);
        assert_eq!(places(&app), ["[2.bin]"]);
        assert_eq!(app.plot().playhead(), Some(500.0));
        assert_eq!(app.plot().readout[0].b, Some((500.0, 0.0)));
        assert_eq!(read(&mut app, 100.0), (100.0, Some(100.0)));
    }

    /// The choices marked in the alignment box, opened while the log
    /// compared is set by hand.
    fn marked(app: &mut AftermissionApp) -> Vec<&'static str> {
        let mut marked = Vec::new();
        with_ui(app, |harness| {
            menu_box(harness, "By hand").click();
            harness.run();
            let on = |align: &Align| {
                harness
                    .get_by_label(align.label())
                    .accesskit_node()
                    .toggled()
                    == Some(egui::accesskit::Toggled::True)
            };
            marked = Align::ALL
                .iter()
                .filter(|a| on(a))
                .map(|a| a.label())
                .collect();
        });
        marked
    }

    #[test]
    fn make_a_exchanges_the_two_and_lines_the_rest_up_again() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let mut app = beside(
            dir.path(),
            &[
                ("b.bin", testlog::bytes()),
                ("c.bin", testlog::b_bytes()),
                ("d.bin", testlog::bytes()),
            ],
        );
        app.pick(1, &Context::default());
        let offsets = |app: &AftermissionApp| -> Vec<f64> {
            let tenths = |other: &Other| (other.offset() * 100.0).round() / 100.0;
            app.others.iter().map(tenths).collect()
        };
        assert_eq!(offsets(&app), [0.0, -7.97, 0.0]);
        with_ui(&mut app, |harness| {
            harness.get_by_label("Make A").click();
            harness.run();
        });
        assert_eq!(app.log().unwrap().name, "c.bin");
        assert_eq!(places(&app), ["b.bin", "[flight.bin]", "d.bin"]);
        assert_eq!(offsets(&app), [7.97, 7.97, 7.97]);
        // the paths went along: the file that is A now is C's
        assert_eq!(app.log_path, Some(dir.path().join("c.bin")));
        app.apply(PairAction::Swap, &Context::default());
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert_eq!(places(&app), ["b.bin", "[c.bin]", "d.bin"]);
        assert_eq!(offsets(&app), [0.0, -7.97, 0.0]);
    }

    #[test]
    fn the_file_menu_closes_the_log_compared_or_all_the_others() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let named = ["b.bin", "c.bin", "d.bin"].map(|name| (name, testlog::bytes()));
        let mut app = beside(dir.path(), &named);
        app.pick(1, &Context::default());
        let item = |app: &mut AftermissionApp, label: &str| {
            with_ui(app, |harness| {
                harness.get_by_label("File").click();
                harness.run();
                harness.get_by_label(label).click();
                harness.run();
            });
        };
        item(&mut app, "Close C");
        assert_eq!(places(&app), ["[b.bin]", "d.bin"]);
        item(&mut app, "Close the others");
        assert!(app.others.is_empty());
        assert_eq!(app.title(), "flight.bin - Aftermission");
        // with one beside A there are no others to close
        compare(&mut app, &dir.path().join("b.bin"));
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Close B");
            assert!(harness.query_by_label("Close the others").is_none());
        });
    }

    #[test]
    fn logs_of_one_name_show_their_folders_and_a_hover_the_path_and_id() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let mut app = beside(
            dir.path(),
            &[
                ("v1/12.BIN", testlog::vehicle_bytes("MAV_SYSID", 1.0)),
                ("v2/12.BIN", testlog::vehicle_bytes("SYSID_THISMAV", 2.0)),
            ],
        );
        let short = |folder: &str| Path::new(folder).join("12.BIN").display().to_string();
        let (v1, v2) = (short("v1"), short("v2"));
        assert_eq!(
            app.title(),
            format!("flight.bin vs {v2} and 1 more - Aftermission")
        );
        let about = |folder: &str, id: u8| {
            let path = dir.path().join(folder).join("12.BIN");
            format!("{}\nMAVLink system ID {id}", path.display())
        };
        with_ui(&mut app, |harness| {
            let menu = format!("C {v2} \u{23f7}");
            harness.get_by_label(&menu).hover();
            harness.run();
            harness.get_by_label(&about("v2", 2));
            harness.get_by_label(&menu).click();
            harness.run();
            let row = format!("B   ID 1   {v1}    at arming, +1.0 s");
            harness.get_by_label(&row).hover();
            harness.run();
            harness.get_by_label(&about("v1", 1));
        });

        // a pair, with no menu, shows them on its names
        app.close_compared(&Context::default());
        with_ui(&mut app, |harness| {
            harness.get_by_label("12.BIN").hover();
            harness.run();
            harness.get_by_label(&about("v1", 1));
        });
    }

    #[test]
    fn a_pane_with_the_window_to_itself_keeps_the_menu_of_the_logs() {
        use crate::model::testlog;

        let dir = tempfile::tempdir().unwrap();
        let named = [("b.bin", testlog::bytes()), ("c.bin", testlog::bytes())];
        let mut harness = in_browser(beside(dir.path(), &named));
        window(&mut harness, 375.0, 700.0);
        for pane in ["Map", FIELDS_LABEL] {
            press(&mut harness, pane);
            assert!(harness.query_by_label("Make A").is_none(), "{pane}");
            press(&mut harness, "C c.bin \u{23f7}");
            // the rows wrap inside the window
            let row = harness.get_by_label_contains("B   b.bin").rect();
            assert!(harness.ctx.content_rect().contains_rect(row), "{row:?}");
            harness.get_by_label_contains("B   b.bin").click();
            harness.run();
            assert_eq!(places(harness.state()), ["[b.bin]", "c.bin"]);
            // and back, for the pane after it
            press(&mut harness, "B b.bin \u{23f7}");
            harness.get_by_label_contains("C   c.bin").click();
            harness.run();
            press(&mut harness, pane);
        }
        // a pair has nothing to pick
        harness.state_mut().close_compared(&Context::default());
        press(&mut harness, "Map");
        assert!(harness.query_by_label_contains("\u{23f7}").is_none());
    }

    #[test]
    fn at_the_most_logs_no_other_opens_until_one_closes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let path = dir.path().join("flight.bin");
        for _ in 1..MAX_LOGS {
            compare(&mut app, &path);
        }
        assert_eq!(app.others.letter().to_string(), "L");
        let ctx = Context::default();
        app.compare_paths(vec![path.clone()], &ctx);
        assert!(app.job.is_none(), "no place for it");
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            let item = harness.get_by_label("Compare with\u{2026}");
            assert!(item.accesskit_node().is_disabled());
            item.hover();
            harness.run();
            harness.get_by_label(&full_text());
        });
        // a browser's chooser opened while there was room still answers
        let (pick, tx) = app.picks.start(Slot::Beside, MAX_LOGS - 1);
        tx.send(chosen(pick, &["late.bin"])).unwrap();
        pick_frame(
            &mut app,
            files(
                pick,
                vec![("late.bin", Some(crate::model::testlog::bytes()))],
            ),
        );
        assert!(app.armed.is_none() && app.job.is_none());
        assert_eq!(
            app.error_text(),
            Some("late.bin did not open. 12 logs are open, as many as may be: close one first.")
        );
        app.close_compared(&ctx);
        compare(&mut app, &path);
        assert!(app.others.is_full());
    }

    #[test]
    fn on_the_utc_axis_each_log_reads_through_its_own_clock() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.settings.time_axis = TimeAxis::Utc;
        app.open_demo(DemoSet::Pair, &ctx);
        wait(&mut app, &ctx);
        // the armings put together: A's at 14:30:45 and B's two hours on
        with_ui(&mut app, |harness| {
            harness.get_by_label("A 14:30:45.25 with B 16:30:33.25");
        });
    }

    #[test]
    fn a_click_on_a_b_event_seeks_to_its_moved_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let baseline = dir.path().join("baseline.bin");
        std::fs::write(&baseline, crate::model::testlog::bytes()).unwrap();
        compare(&mut app, &baseline);
        // the same flight half a second earlier, by hand
        app.apply(PairAction::ByHand(-0.5), &ctx);
        with_ui(&mut app, |harness| {
            harness.get_by_label("B's events").click();
            harness.run();
            // B's Armed at 2.03 s on its clock, 1.53 s on A's
            harness
                .get_by_label_contains("0:01.530  EV   B Armed")
                .click();
            harness.run();
        });
        let playhead = app.plot().playhead().unwrap();
        assert!((playhead - 1.53).abs() < 1e-9, "{playhead}");
        assert!(!*app.plot.follow_mut(), "the list took the seek");
    }

    #[test]
    fn a_seek_to_a_time_of_b_moves_by_the_offset_and_stays_where_a_log_is() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let b_path = dir.path().join("b.bin");
        std::fs::write(&b_path, crate::model::testlog::b_bytes()).unwrap();
        compare(&mut app, &b_path);
        // at arming: B's 10 s start stands in for its arming, A armed at
        // 2.03 s, so B's 10 s to 20 s draw 7.97 s earlier, and A's times
        // run 1 s to 2.33 s
        let seeks = [(10.1, 2.13), (20.0, 12.03), (25.0, 12.03), (0.0, 1.0)];
        for (b_time, a_time) in seeks {
            app.seek_to(app.log_b().unwrap().id, b_time);
            let playhead = app.plot().playhead().unwrap();
            assert!((playhead - a_time).abs() < 1e-9, "{b_time}: {playhead}");
        }
        // A's own times go as they are, to the bit
        app.seek_to(app.log().unwrap().id, 2.1);
        assert_eq!(app.plot().playhead(), Some(2.1));
    }

    /// A file dropped on the window, as the desktop hands one over: a
    /// path.
    #[derive(Debug)]
    struct DroppedPath(PathBuf);

    impl egui::DroppedFile for DroppedPath {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|e| e.to_string())
        }
    }

    /// Drop the files at `paths` on the window, in that order, and wait
    /// until what they start is done.
    fn drop_files(app: &mut AftermissionApp, paths: &[&PathBuf]) {
        let ctx = Context::default();
        let input = egui::RawInput {
            dropped_files: paths
                .iter()
                .map(|path| Arc::new(DroppedPath((*path).clone())) as egui::DroppedFileHandle)
                .collect(),
            ..egui::RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.show(ui));
        output.textures_delta.clear();
        wait(app, &ctx);
    }

    /// The names of the logs open, A's first and the compared one's in
    /// brackets.
    fn open_names(app: &AftermissionApp) -> Vec<String> {
        let a = app.log().map(|log| log.name.clone());
        a.into_iter().chain(places(app)).collect()
    }

    /// Write a log called `name` in `dir`.
    fn log_file(dir: &tempfile::TempDir, name: &str) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, crate::model::testlog::bytes()).unwrap();
        path
    }

    #[test]
    fn files_dropped_together_open_together_in_the_order_of_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let [one, two, ten] = ["1.bin", "2.bin", "10.bin"].map(|name| log_file(&dir, name));
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        // whatever order they come in; the first beside A is compared
        drop_files(&mut app, &[&two, &one]);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(open_names(&app), ["1.bin", "[2.bin]"]);
        drop_files(&mut app, &[&ten, &one, &two]);
        assert_eq!(open_names(&app), ["1.bin", "[2.bin]", "10.bin"]);
        assert_eq!(app.title(), "1.bin vs 2.bin and 1 more - Aftermission");
        assert!(app.error.is_none() && app.notice.is_none());
        // one file opens as A and closes the others
        drop_files(&mut app, &[&two]);
        assert_eq!(open_names(&app), ["2.bin"]);

        // one that fails is left out and named, and the next takes its
        // place, A's too
        let gone = dir.path().join("0.bin");
        drop_files(&mut app, &[&one, &gone]);
        assert_eq!(open_names(&app), ["1.bin"]);
        let error = app.error_text().unwrap().to_string();
        let start = format!("1 of 2 opened. Not opened: {}: ", gone.display());
        assert!(error.starts_with(&start), "{error}");
        drop_files(&mut app, &[&two, &gone, &ten]);
        assert_eq!(open_names(&app), ["2.bin", "[10.bin]"]);
        with_ui(&mut app, |harness| {
            harness.get_by_label_contains("2 of 3 opened. Not opened: ");
        });
        // with none that opens, nothing changes
        let recent = app.settings.recent.clone();
        drop_files(&mut app, &[&gone, &dir.path().join("3.bin")]);
        assert_eq!(open_names(&app), ["2.bin", "[10.bin]"]);
        assert_eq!(app.settings.recent, recent);
        let error = app.error_text().unwrap().to_string();
        assert!(error.starts_with("None of 2 opened. "), "{error}");

        // the shade says what a drop of several will do
        assert_eq!(drop_text(1), "Drop the log to open it");
        assert_eq!(
            drop_text(2),
            "Drop the logs to compare them: the first by name as A"
        );
    }

    #[test]
    fn logs_named_on_the_command_line_open_in_the_order_typed() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let paths = ["b.bin", "c.bin", "a.bin"].map(|name| log_file(&dir, name));
        let mut app = AftermissionApp::default();
        // none named starts nothing
        app.open_paths(Vec::new(), &ctx);
        assert!(app.job.is_none());
        app.open_paths(paths.to_vec(), &ctx);
        wait(&mut app, &ctx);
        assert_eq!(open_names(&app), ["b.bin", "[c.bin]", "a.bin"]);
    }

    #[test]
    fn compare_with_takes_several_and_compares_the_first_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = opened(dir.path());
        let [b, c, d] = ["b.bin", "c.bin", "d.bin"].map(|name| log_file(&dir, name));
        compare(&mut app, &b);
        app.plot.seek(2.1);
        let gone = dir.path().join("gone.bin");
        app.compare_paths(vec![c.clone(), gone, d.clone()], &ctx);
        wait(&mut app, &ctx);
        assert_eq!(
            open_names(&app),
            ["flight.bin", "b.bin", "[c.bin]", "d.bin"]
        );
        // the plot has the one compared, and A stays where it was
        assert_eq!(app.plot().playhead(), Some(2.1));
        assert_eq!(app.others.letter().to_string(), "C");
        // several are counted: no letter says which one failed
        let error = app.error_text().unwrap().to_string();
        assert!(error.starts_with("2 of 3 opened. Not opened: "), "{error}");
        // those that opened are offered again, the first on top
        assert_eq!(app.settings.recent[..3], [c, d, b]);

        // without an A there is nothing to compare them with
        app.close(&ctx);
        app.compare_paths(vec![dir.path().join("b.bin")], &ctx);
        assert!(app.job.is_none());
        assert_eq!(
            compare_hint(Letter::B),
            "Open another log as B, beside this one, or several at once"
        );
    }

    #[test]
    fn a_set_opens_until_the_most_logs_are_open_and_says_what_it_left() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut paths: Vec<PathBuf> = (1..=16)
            .map(|i| log_file(&dir, &format!("{i}.bin")))
            .collect();
        // two that fail among the first 12 leave their places to the next
        std::fs::write(&paths[0], b"not a log").unwrap();
        std::fs::write(&paths[4], b"not a log").unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        drop_files(&mut app, &paths.iter().rev().collect::<Vec<_>>());
        let names = open_names(&app);
        assert_eq!(names.len(), MAX_LOGS);
        assert_eq!(names[0], "2.bin");
        assert_eq!(names[MAX_LOGS - 1], "14.bin");
        let error = app.error_text().unwrap().to_string();
        assert!(
            error.starts_with("12 of 14 opened. Not opened: 1.bin "),
            "{error}"
        );
        let left = "2 files left unread: no more than 12 logs open at once";
        with_ui(&mut app, |harness| {
            harness.get_by_label(left);
        });
        // of a large set the first alone is offered again
        assert_eq!(app.settings.recent, [paths[1].clone()]);

        // beside A there is room for what has closed
        app.close_compared(&ctx);
        app.close_compared(&ctx);
        app.compare_paths(paths.split_off(13), &ctx);
        assert_eq!(
            app.job.as_ref().map(|job| job.label.contains("2 logs")),
            Some(true)
        );
        wait(&mut app, &ctx);
        assert!(app.others.is_full());
        assert_eq!(app.others.compared().unwrap().log.name, "14.bin");
        assert_eq!(app.others.letter().to_string(), "K");
        assert_eq!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some("1 file left unread: no more than 12 logs open at once")
        );
        // the next open takes the notice with it
        drop_files(&mut app, &[&paths[1]]);
        assert!(app.notice.is_none() && app.error.is_none());
    }

    #[test]
    fn the_names_of_many_files_that_did_not_open_scroll_above_the_plot() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1000.0, 900.0))
            .build_ui_state(
                |ui, app: &mut AftermissionApp| app.show(ui),
                opened(dir.path()),
            );
        // files that are no log, whose reasons name no folder: its path
        // would make the text longer on one system than on another
        let photos: Vec<PathBuf> = (1..=400)
            .map(|i| {
                let path = dir.path().join(format!("photo{i}.jpg"));
                std::fs::write(&path, b"not a log").unwrap();
                path
            })
            .collect();
        let mut line_height = |files: usize| {
            let app = harness.state_mut();
            app.open_paths(photos[..files].to_vec(), &ctx);
            wait(app, &ctx);
            let last = format!("photo{files}.jpg");
            assert!(app.error_text().unwrap().contains(&last));
            harness.run();
            harness.get_by_label("\u{d7}");
            panel_rect(&harness, "open_error").height()
        };
        // a folder's contents take a quarter of the window's 900 points,
        // as the first error shown and after a short one, and a line or
        // two take what they need
        let many = line_height(400);
        assert!((150.0..250.0).contains(&many), "{many}");
        let one = line_height(1);
        assert!(one < 50.0, "{one}");
        let few = line_height(5);
        assert!((70.0..150.0).contains(&few), "{few}");
        assert_eq!(line_height(400), many);

        // scrolled to its end, and the next one shows from its start
        let top = |harness: &Harness<'_, AftermissionApp>| {
            harness
                .get_by_label_contains("None of 400 opened")
                .rect()
                .top()
        };
        let start = top(&harness);
        harness.hover_at(panel_rect(&harness, "open_error").center());
        harness.run();
        wheel(&mut harness, -10_000.0);
        assert!(top(&harness) < start - 100.0, "it scrolls");
        let app = harness.state_mut();
        app.open_paths(photos.clone(), &ctx);
        wait(app, &ctx);
        harness.run();
        assert_eq!(top(&harness), start);

        // a quarter of a smaller window too
        harness.set_size(egui::vec2(1000.0, 480.0));
        harness.run();
        let less = panel_rect(&harness, "open_error").height();
        assert!((100.0..140.0).contains(&less), "{less}");
    }

    #[test]
    fn the_names_of_many_files_leave_the_start_screen_its_buttons() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let gone: Vec<PathBuf> = (1..=400)
            .map(|i| dir.path().join(format!("photo{i}.jpg")))
            .collect();
        let mut app = AftermissionApp::default();
        app.open_paths(gone, &ctx);
        wait(&mut app, &ctx);
        assert!(app.error_text().unwrap().contains("photo400.jpg"));
        with_ui(&mut app, |harness| {
            let button = harness.get_by_label("Open log\u{2026}").rect();
            assert!(button.bottom() < 900.0, "{button}");
        });
    }

    #[test]
    fn up_to_three_logs_opened_together_are_each_offered_again() {
        let ctx = Context::default();
        let dir = tempfile::tempdir().unwrap();
        let paths = ["a.bin", "b.bin", "c.bin", "d.bin"].map(|name| log_file(&dir, name));
        for (count, kept) in [(2, 2), (3, 3), (4, 1)] {
            let mut app = AftermissionApp::default();
            app.settings.recent = vec!["logs/before.bin".into()];
            app.open_paths(paths[..count].to_vec(), &ctx);
            wait(&mut app, &ctx);
            assert_eq!(app.others.len(), count - 1);
            let mut expected = paths[..kept].to_vec();
            expected.push("logs/before.bin".into());
            assert_eq!(app.settings.recent, expected, "{count}");
        }
    }

    #[test]
    fn b_and_the_items_that_open_a_wait_while_a_job_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let baseline = dir.path().join("baseline.bin");
        std::fs::write(&baseline, crate::model::testlog::bytes()).unwrap();
        compare(&mut app, &baseline);

        // while a job runs, B neither opens nor closes
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        app.compare_paths(vec![baseline.clone()], &ctx);
        assert_eq!(app.job.as_ref().unwrap().label, "Writing held.csv");
        assert_eq!(
            app.notice.as_ref().map(|n| n.text.as_str()),
            Some("Still busy: Writing held.csv\u{2026}")
        );
        app.close_compared(&ctx);
        assert!(app.log_b().is_some());
        // and the menu's items that open a log, or close one, wait with it
        let close = close_item();
        let open = format!(
            "Open\u{2026} {}",
            Context::default().format_shortcut(&OPEN_SHORTCUT)
        );
        let items = [
            open.as_str(),
            "Compare with\u{2026}",
            "Open demo log",
            "Open demo pair",
            "Open recent",
            "Close B",
            close.as_str(),
        ];
        let enabled = |harness: &mut Harness<'_>| -> Vec<bool> {
            harness.get_by_label("File").click();
            harness.run_ok();
            items
                .iter()
                .map(|item| !harness.get_by_label(item).accesskit_node().is_disabled())
                .collect()
        };
        let mut harness = harness(&mut app);
        harness.run_ok();
        assert!(
            harness
                .get_by_label("\u{d7}")
                .accesskit_node()
                .is_disabled(),
            "the row's close button waits"
        );
        let busy = enabled(&mut harness);
        assert!(
            busy.iter().all(|&on| !on),
            "none while a job runs: {busy:?}"
        );
        drop(harness);
        release.send(()).unwrap();
        wait(&mut app, &ctx);
        with_ui(&mut app, |harness| {
            let idle = enabled(harness);
            assert!(idle.iter().all(|&on| on), "all once it is done: {idle:?}");
        });

        // the row's button closes B, and so does the menu's item, which is
        // there only while B is open
        with_ui(&mut app, |harness| {
            harness.get_by_label("\u{d7}").click();
            harness.run();
        });
        assert!(app.log_b().is_none());
        compare(&mut app, &baseline);
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Close B").click();
            harness.run();
        });
        assert!(app.log_b().is_none());
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            assert!(harness.query_by_label("Close B").is_none());
        });

        // a file being read holds B too, and says why
        compare(&mut app, &baseline);
        let (pick, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(pick, &["next.bin"])).unwrap();
        frame(&mut app, &ctx);
        assert_eq!(app.pair_busy(), Some("Wait for the file being read"));
        app.close_compared(&ctx);
        assert!(app.log_b().is_some());
        // and so does Swap
        let a_name = app.log().unwrap().name.clone();
        app.apply(PairAction::Swap, &ctx);
        assert_eq!(app.log().unwrap().name, a_name);
        assert_eq!(app.log_b().unwrap().name, "baseline.bin");
    }

    #[test]
    fn b_arriving_while_playing_leaves_it_playing() {
        let dir = tempfile::tempdir().unwrap();
        let baseline = dir.path().join("baseline.bin");
        std::fs::write(&baseline, crate::model::testlog::bytes()).unwrap();
        let mut harness = player(long_flight(dir.path()));
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
        let ctx = harness.ctx.clone();
        harness
            .state_mut()
            .compare_paths(vec![baseline.clone()], &ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while harness.state().job.is_some() {
            assert!(std::time::Instant::now() < deadline, "B did not open");
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(harness.state().log_b().unwrap().name, "baseline.bin");
        let at = playhead(&harness);
        harness.step();
        assert!(playing(&harness), "B's arrival pauses nothing");
        assert!(playhead(&harness) > at, "and the playhead goes on");
    }

    #[test]
    fn ctrl_o_waits_while_a_job_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        // whether a frame with Ctrl+O pressed asks for the dialog
        let pressed = |app: &mut AftermissionApp| {
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::O,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..egui::RawInput::default()
            };
            let mut asks = false;
            let mut output = ctx.run_ui(input, |ui| asks = app.open_key(ui.ctx()));
            output.textures_delta.clear();
            asks
        };
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        assert!(!pressed(&mut app), "not while a job runs");
        release.send(()).unwrap();
        wait(&mut app, &ctx);
        assert!(pressed(&mut app), "once it is done");
    }

    /// File > Close as the menu names it, its key included.
    fn close_item() -> String {
        format!(
            "Close {}",
            Context::default().format_shortcut(&CLOSE_SHORTCUT)
        )
    }

    /// Ctrl+W as egui reports it on Windows and Linux, where Ctrl is the
    /// command key too.
    const CTRL_W: egui::Modifiers = egui::Modifiers::CTRL.plus(egui::Modifiers::COMMAND);

    #[test]
    fn ctrl_w_closes_the_log_unless_a_job_runs_or_a_window_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let press = |app: &mut AftermissionApp| {
            let mut harness = harness(app);
            harness.run_ok();
            harness.key_press_modifiers(CTRL_W, egui::Key::W);
            harness.run_ok();
        };
        let release = hold_job(&mut app, &ctx, dir.path().join("held.csv"));
        press(&mut app);
        assert!(app.log().is_some(), "not while a job runs");
        release.send(()).unwrap();
        wait(&mut app, &ctx);

        // an export's window or About is in front: the log under it
        // stays, and so does the window
        app.param_dialog = Some(ParamDialog::default());
        press(&mut app);
        assert!(app.log().is_some() && app.exporting());
        app.param_dialog = None;
        app.track_dialog = Some(TrackDialog::default());
        press(&mut app);
        assert!(app.log().is_some() && app.track_dialog.is_some());
        app.track_dialog = None;
        app.about_open = true;
        press(&mut app);
        assert!(app.log().is_some() && app.about_open);
        app.about_open = false;

        press(&mut app);
        assert!(app.log().is_none());
        // with none open, nothing happens
        press(&mut app);
        assert!(app.log().is_none() && app.error.is_none());
    }

    #[test]
    fn ctrl_w_is_the_browsers_own_key_on_a_page() {
        let app = AftermissionApp::default();
        for (platform, asks) in [(Platform::Desktop, true), (Platform::Browser, false)] {
            let ctx = Context::default();
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::W,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: CTRL_W,
                }],
                ..egui::RawInput::default()
            };
            let mut asked = None;
            let mut output = ctx.run_ui(input, |ui| {
                asked = asked.or(Some(app.close_key(platform, ui.ctx())));
            });
            output.textures_delta.clear();
            assert_eq!(asked, Some(asks), "{platform:?}");
        }
    }

    /// The side panel's filter, the first text field in the window.
    fn filter_field<'h>(harness: &'h Harness<'_>) -> egui_kittest::Node<'h> {
        harness
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .next()
            .unwrap()
    }

    #[test]
    fn ctrl_w_in_the_filter_deletes_a_word_and_the_log_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        with_ui(&mut app, |harness| {
            filter_field(harness).click();
            harness.run();
            filter_field(harness).type_text("att roll");
            harness.run();
            harness.key_press_modifiers(CTRL_W, egui::Key::W);
            harness.run();
        });
        assert_eq!(app.filter, "att ");
        assert!(app.log().is_some());
    }

    #[test]
    fn a_picked_b_opens_beside_a_and_a_new_a_drops_one_being_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let (pick, tx) = app.picks.start(Slot::Beside, MAX_LOGS - 1);
        tx.send(chosen(pick, &["baseline.bin"])).unwrap();
        with_busy_ui(&mut app, |harness| {
            harness.get_by_label("Reading baseline.bin as B\u{2026}");
        });
        let bytes = crate::model::testlog::bytes();
        tx.send(files(pick, vec![("baseline.bin", Some(bytes.clone()))]))
            .unwrap();
        frame(&mut app, &ctx);
        let label = worker::indexing_label("baseline.bin", Some(bytes.len() as u64)) + " as B";
        assert_eq!(app.running(), Some(label));
        frames_until_idle(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert_eq!(app.log_b().unwrap().name, "baseline.bin");
        assert_eq!(app.settings.recent.len(), 1, "no path to offer again");

        // the next that cannot be read, or a chooser refused, is C's
        let (pick, tx) = app.picks.start(Slot::Beside, MAX_LOGS - 1);
        tx.send(chosen(pick, &["photos"])).unwrap();
        pick_frame(&mut app, files(pick, vec![("photos", None)]));
        assert_eq!(
            app.error_text(),
            Some("C: photos: the browser could not read it.")
        );
        let (pick, _) = app.picks.start(Slot::Beside, MAX_LOGS - 1);
        pick_frame(&mut app, Picked::Refused { pick });
        assert_eq!(
            app.error_text(),
            Some("The browser did not open the file chooser for C. Try again.")
        );
        assert_eq!(app.log_b().unwrap().name, "baseline.bin");

        // an A armed while a B is read drops the read, which lands nowhere
        let (pick, tx) = app.picks.start(Slot::Beside, MAX_LOGS - 1);
        tx.send(chosen(pick, &["other.bin"])).unwrap();
        frame(&mut app, &ctx);
        assert!(app.picks.reading().is_some());
        app.arm(Pending::Demo(DemoSet::One), &ctx);
        assert!(app.picks.reading().is_none());
        tx.send(files(pick, vec![("other.bin", Some(bytes))]))
            .unwrap();
        frames_until_idle(&mut app, &ctx);
        assert_eq!(app.log().unwrap().name, "demo.bin");
        assert!(app.log_b().is_none());
        assert!(app.running().is_none());

        // and an A still being read, which the newer demo pair outdates
        let (pick, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(pick, &["flight.bin"])).unwrap();
        frame(&mut app, &ctx);
        app.arm(Pending::Demo(DemoSet::Pair), &ctx);
        assert!(app.picks.reading().is_none());
        tx.send(files(
            pick,
            vec![("flight.bin", Some(crate::model::testlog::bytes()))],
        ))
        .unwrap();
        frames_until_idle(&mut app, &ctx);
        frame(&mut app, &ctx);
        assert!(app.running().is_none(), "the read opens nothing");
        assert_eq!(app.log().unwrap().name, "demo.bin");
        assert_eq!(app.log_b().unwrap().name, "demo2.bin");
    }

    /// Hand `app` the files `read`, chosen together in the browser for
    /// `slot`, as they arrive once read.
    fn hand_over(app: &mut AftermissionApp, slot: Slot, read: Vec<(&str, Option<Vec<u8>>)>) {
        let (pick, tx) = app.picks.start(slot, MAX_LOGS);
        let names: Vec<&str> = read.iter().map(|file| file.0).collect();
        tx.send(chosen(pick, &names)).unwrap();
        tx.send(files(pick, read)).unwrap();
    }

    /// The bytes of a log, as a file the browser read.
    fn a_log() -> Vec<u8> {
        crate::model::testlog::bytes()
    }

    /// Run frames until nothing is armed or running, `each` before every
    /// one, and give the labels shown, each once. Every scan's label is
    /// painted twice before the scan, which holds the page, starts.
    fn labels_until_idle(
        app: &mut AftermissionApp,
        ctx: &Context,
        mut each: impl FnMut(&mut AftermissionApp),
    ) -> Vec<String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut labels: Vec<String> = Vec::new();
        let mut painted = 0;
        loop {
            each(app);
            frame(app, ctx);
            let Some(label) = app.running() else {
                assert!(app.queue.is_none(), "a queue never waits for nothing");
                return labels;
            };
            if labels.last() != Some(&label) {
                assert!(app.armed.is_some(), "{label} is armed first");
                labels.push(label);
                painted = 0;
            }
            if app.armed.is_some() {
                painted += 1;
            } else {
                assert!(painted >= 2, "{labels:?} painted {painted} times");
            }
            assert!(std::time::Instant::now() < deadline, "{labels:?}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// What the status line says while the file `name`, a log, is indexed.
    fn indexing(name: &str, rest: &str) -> String {
        worker::indexing_label(name, Some(a_log().len() as u64)) + rest
    }

    #[test]
    fn files_read_together_open_one_after_another_and_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        compare(&mut app, &dir.path().join("flight.bin"));
        let (pick, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(pick, &["1.bin", "2.bin", "3.bin"])).unwrap();
        with_busy_ui(&mut app, |harness| {
            harness.get_by_label("Reading 3 files\u{2026}");
        });
        assert_eq!(app.pair_busy(), Some("Wait for the files being read"));
        let three = ["1.bin", "2.bin", "3.bin"].map(|name| (name, Some(a_log())));
        tx.send(files(pick, three.to_vec())).unwrap();
        let labels = labels_until_idle(&mut app, &ctx, |_| ());
        assert_eq!(
            labels,
            [
                indexing("1.bin", ", 1 of 3"),
                indexing("2.bin", " as B, 2 of 3"),
                indexing("3.bin", " as C, 3 of 3"),
            ]
        );
        // a new A closed the two before, and the first beside it is compared
        assert_eq!(open_names(&app), ["1.bin", "[2.bin]", "3.bin"]);
        assert_eq!(app.title(), "1.bin vs 2.bin and 1 more - Aftermission");
        assert!(app.error.is_none() && app.notice.is_none());
        assert_eq!(app.settings.recent.len(), 1, "no path to offer again");
    }

    #[test]
    fn of_files_read_together_the_first_that_opens_is_a_and_the_rest_are_named() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let ctx = Context::default();
        let text = || Some(b"no log".to_vec());
        let (pick, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(pick, &["1.txt", "2.bin", "3.bin", "photos"]))
            .unwrap();
        let read = vec![
            ("1.txt", text()),
            ("2.bin", Some(a_log())),
            ("3.bin", Some(a_log())),
            ("photos", None),
        ];
        tx.send(dropped(files(pick, read))).unwrap();
        let labels = labels_until_idle(&mut app, &ctx, |_| ());
        assert_eq!(
            labels[1..],
            [
                indexing("2.bin", ", 2 of 4"),
                indexing("3.bin", " as B, 3 of 4"),
            ]
        );
        assert_eq!(open_names(&app), ["2.bin", "[3.bin]"]);
        assert_eq!(
            app.error_text(),
            Some(
                "2 of 4 opened. Not opened: 1.txt holds no dataflash records. Aftermission opens \
                 ArduPilot dataflash logs (.bin). photos: the browser could not read it. A \
                 folder cannot be opened; drop the log file itself."
            )
        );

        // with none that opens, or none that can be read, nothing changes
        let none = [
            vec![("1.txt", text()), ("2.txt", text())],
            vec![("a", None), ("b", None)],
        ];
        for read in none {
            app.error = None;
            hand_over(&mut app, Slot::A, read);
            labels_until_idle(&mut app, &ctx, |_| ());
            assert_eq!(open_names(&app), ["2.bin", "[3.bin]"]);
            let error = app.error_text().unwrap().to_string();
            assert!(error.starts_with("None of 2 opened. "), "{error}");
        }
        // the next choice takes the error with it
        hand_over(
            &mut app,
            Slot::A,
            vec![("4.bin", Some(a_log())), ("5.bin", Some(a_log()))],
        );
        labels_until_idle(&mut app, &ctx, |app| {
            assert_eq!(app.error.is_none(), app.queue.is_some());
        });
        assert!(app.error.is_none());
    }

    #[test]
    fn files_read_to_compare_join_those_open_and_leave_the_one_picked() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let three = |names: [&'static str; 3]| names.map(|name| (name, Some(a_log()))).to_vec();
        hand_over(&mut app, Slot::Beside, three(["b.bin", "c.bin", "d.bin"]));
        labels_until_idle(&mut app, &ctx, |_| ());
        assert_eq!(
            open_names(&app),
            ["flight.bin", "[b.bin]", "c.bin", "d.bin"]
        );
        // the first of the next three is compared, until the person picks
        // another while the rest open
        hand_over(&mut app, Slot::Beside, three(["e.bin", "f.bin", "g.bin"]));
        let mut picked = false;
        let labels = labels_until_idle(&mut app, &ctx, |app| {
            if !picked && app.others.len() == 4 {
                assert_eq!(app.others.letter().to_string(), "E");
                app.apply(PairAction::Pick(1), &ctx);
                picked = true;
            }
        });
        assert_eq!(labels[2], indexing("g.bin", " as G, 3 of 3"));
        assert_eq!(
            open_names(&app),
            [
                "flight.bin",
                "b.bin",
                "[c.bin]",
                "d.bin",
                "e.bin",
                "f.bin",
                "g.bin"
            ]
        );
        assert!(app.error.is_none() && app.notice.is_none());
    }

    #[test]
    fn a_group_that_lands_one_by_one_fits_the_map_until_it_is_moved() {
        let at = |lat: f64| {
            let points = [(1.0, lat, 8.0), (2.0, lat + 0.001, 8.001)];
            Some(crate::model::testlog::track_bytes(&points))
        };
        // each further north
        let group = || {
            vec![
                ("1.bin", at(47.0)),
                ("2.bin", at(47.01)),
                ("3.bin", at(47.02)),
                ("4.bin", at(47.03)),
            ]
        };
        let ctx = Context::default();
        let middle = |app: &AftermissionApp| app.map.middle().unwrap().y();
        let new_app = || {
            let mut app = AftermissionApp::default();
            app.settings.online_tiles = false;
            app
        };
        // as A and beside it: the map takes in each as it lands
        let mut app = new_app();
        hand_over(&mut app, Slot::A, group());
        let mut seen: Vec<f64> = Vec::new();
        labels_until_idle(&mut app, &ctx, |app| {
            if app.log().is_some() && app.map.middle().is_some() {
                seen.push(middle(app));
            }
        });
        seen.push(middle(&app));
        seen.dedup();
        let each = [47.0005, 47.0055, 47.0105, 47.0155];
        assert_eq!(seen.len(), 4, "{seen:?}");
        // the middle of the degrees, near enough
        assert!(
            seen.iter().zip(each).all(|(a, b)| (a - b).abs() < 1e-6),
            "{seen:?}"
        );

        // moved after the second landed, it stays there
        let mut app = new_app();
        hand_over(&mut app, Slot::A, group());
        let mine = walkers::lat_lon(47.5, 8.5);
        let mut moved = false;
        labels_until_idle(&mut app, &ctx, |app| {
            if !moved && app.others.len() == 1 {
                app.map.move_to(mine);
                moved = true;
            }
        });
        assert_eq!(app.others.len(), 3);
        assert_eq!(app.map.middle(), Some(mine));
        // the next group's first fits it again, the person's view or not
        hand_over(&mut app, Slot::Beside, vec![("5.bin", at(47.04))]);
        labels_until_idle(&mut app, &ctx, |_| ());
        assert!((middle(&app) - 47.0205).abs() < 1e-6, "{}", middle(&app));
    }

    #[test]
    fn files_read_together_open_as_far_as_there_is_room() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        let ctx = Context::default();
        let path = dir.path().join("flight.bin");
        for _ in 2..MAX_LOGS {
            compare(&mut app, &path);
        }
        // one place left, and one more file chosen than was read
        let (pick, tx) = app.picks.start(Slot::Beside, 3);
        let mut read = files(
            pick,
            ["1.bin", "2.bin", "3.bin"]
                .map(|name| (name, Some(a_log())))
                .to_vec(),
        );
        if let Picked::Files { group, .. } = &mut read {
            group.left = 1;
        }
        tx.send(chosen(pick, &["1.bin", "2.bin", "3.bin"])).unwrap();
        tx.send(read).unwrap();
        let labels = labels_until_idle(&mut app, &ctx, |_| ());
        assert_eq!(labels, [indexing("1.bin", " as L")], "one is not counted");
        assert!(app.others.is_full() && app.error.is_none());
        assert_eq!(
            app.notice.as_ref().map(|notice| notice.text.as_str()),
            Some("3 files left unread: no more than 12 logs open at once")
        );
        // and with none left, they are counted in the error
        hand_over(
            &mut app,
            Slot::Beside,
            vec![("4.bin", Some(a_log())), ("5.bin", Some(a_log()))],
        );
        frame(&mut app, &ctx);
        assert!(app.running().is_none());
        assert_eq!(
            app.error_text(),
            Some("2 files did not open. 12 logs are open, as many as may be: close one first.")
        );
    }

    #[test]
    fn files_left_unread_are_not_blamed_on_the_most_logs_unless_they_are_open() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let ctx = Context::default();
        let mut open = |slot: Slot, read: Vec<(&str, Option<Vec<u8>>)>| {
            let (pick, tx) = app.picks.start(slot, read.len());
            let mut read = files(pick, read);
            if let Picked::Files { group, .. } = &mut read {
                group.left = 3;
            }
            tx.send(chosen(pick, &["the files"])).unwrap();
            tx.send(read).unwrap();
            labels_until_idle(&mut app, &ctx, |_| ());
            app.notice.take().map(|notice| notice.text)
        };
        assert_eq!(
            open(Slot::A, vec![("1.txt", None), ("2.bin", Some(a_log()))]).as_deref(),
            Some("3 files left unread: no more than 2 are read at once")
        );
        assert_eq!(
            open(Slot::Beside, vec![("1.txt", None)]).as_deref(),
            Some("3 files left unread: no more than 1 is read at once")
        );
        let full = vec![("1.bin", Some(a_log())); MAX_LOGS];
        assert_eq!(
            open(Slot::A, full).as_deref(),
            Some("3 files left unread: no more than 12 logs open at once")
        );
    }

    #[test]
    fn a_choice_made_while_files_open_is_refused_until_the_last_has() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let ctx = Context::default();
        let three = ["1.bin", "2.bin", "3.bin"].map(|name| (name, Some(a_log())));
        hand_over(&mut app, Slot::A, three.to_vec());
        let (late, tx) = app.picks.start(Slot::A, MAX_LOGS);
        let mut frames = 0;
        let labels = labels_until_idle(&mut app, &ctx, |app| {
            frames += 1;
            if frames == 2 {
                tx.send(chosen(late, &["late.bin"])).unwrap();
            }
            assert!(app.picks.reading().is_none(), "it is not waited on");
            // the notice stays, whichever of the files is being opened
            if frames > 2 {
                assert_eq!(
                    app.notice.as_ref().map(|notice| notice.text.as_str()),
                    Some("Still busy: Indexing 3 logs\u{2026}")
                );
                assert_eq!(app.pair_busy(), Some(WAIT_JOB));
            }
        });
        assert_eq!(labels.len(), 3);
        assert!(app.notice.is_none());
        // a read that ends after the last has opened changes nothing either
        tx.send(files(late, vec![("late.bin", Some(a_log()))]))
            .unwrap();
        assert!(labels_until_idle(&mut app, &ctx, |_| ()).is_empty());
        assert_eq!(open_names(&app), ["1.bin", "[2.bin]", "3.bin"]);
    }

    #[test]
    fn the_demo_pair_opens_from_the_menu_with_its_differences() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.settings.bottom_tab = BottomTab::Parameters;
        with_ui(&mut app, |harness| {
            harness.get_by_label("File").click();
            harness.run();
            harness.get_by_label("Open demo pair").click();
            harness.run_ok();
        });
        wait(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(app.log().unwrap().name, "demo.bin");
        assert_eq!(app.log_b().unwrap().name, "demo2.bin");
        assert!(app.settings.recent.is_empty(), "no path to offer again");
        with_ui(&mut app, |harness| {
            harness.get_by_label("demo2.bin");
            // the table narrows to the settings apart: the rate gains, the
            // PID logging B turned back on for the retune, the mission's
            // length, and the survey speed B starts at and A ends at
            harness.get_by_label("5 differ");
            harness.get_by_label("Differences").click();
            harness.run();
            for name in [
                "ATC_RAT_PIT_P",
                "ATC_RAT_RLL_P",
                "LOG_BITMASK",
                "MIS_TOTAL",
                "WP_SPD",
            ] {
                harness.get_by_label_contains(name);
            }
            assert!(harness.query_by_label_contains("FENCE_RADIUS").is_none());
            // the speed ends at 10 in both, marked as apart at boot
            harness.get_by_label("10 *");
            // the learned values wait in the menu
            assert!(harness.query_by_label_contains("MOT_THST_HOVER").is_none());
            assert!(harness.query_by_label_contains("BARO1_GND_PRESS").is_none());
            harness.get_by_label("2 more \u{23f7}").click();
            harness.run();
            harness.get_by_label("In one log only (0)");
            // two flights of one vehicle: nothing is each one's own
            assert!(
                harness
                    .query_by_label_contains("Each vehicle's own")
                    .is_none()
            );
            harness.get_by_label("Learned values (2)").click();
            harness.run();
            harness.key_press(egui::Key::Escape);
            harness.run();
            harness.get_by_label_contains("MOT_THST_HOVER");
            harness.get_by_label_contains("BARO1_GND_PRESS");
            harness.get_by_label("7 differ");
            // Differences off takes its additions with it, so the count
            // is what the toggle shows when turned on again
            harness.get_by_label("Differences").click();
            harness.run();
            assert!(harness.query_by_label_contains(" more ").is_none());
            harness.get_by_label("5 differ");
            harness.get_by_label("Differences").click();
            harness.run();
            harness.get_by_label("2 more \u{23f7}");
            harness.get_by_label("5 differ");
            assert!(harness.query_by_label_contains("MOT_THST_HOVER").is_none());
        });

        // what B logs and A does not, its PID loops, is listed under A's
        // types, and a tick plots one from B
        let pidr = app.log_b().unwrap().type_named("PIDR").unwrap().count;
        with_ui(&mut app, |harness| {
            // ATT folded, so the list's end is in the window to click
            harness.get_by_label_contains("ATT (").click();
            harness.run();
            harness.get_by_label("Only in B (4)").click();
            harness.run();
            harness.get_by_label(&format!("PIDR ({pidr})")).click();
            harness.run();
            harness.get_by_label("Tar").click();
            harness.run();
            harness.get_by_label("B PIDR.Tar");
        });
        assert!(app.plot().is_selected_b(&crate::model::SeriesKey {
            type_name: "PIDR".into(),
            field: "Tar".into(),
            instance: None,
        }));
        // beside the two the pair opened with, which are A's
        assert_eq!(app.plot().selected.len(), 3);
        assert_eq!(app.plot().showing().count(), 2, "B's pick is none of A's");
    }

    #[test]
    fn a_seek_from_the_parameters_tab_scrolls_the_events_list_on_return() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.job = Some(Job::open_demo(DemoSet::One, ctx.clone()));
        wait(&mut app, &ctx);
        // the scroll animates over a few frames
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .with_max_steps(60)
            .build_ui(|ui| app.show(ui));
        harness.run();
        harness.get_by_label_contains("ArduCopter V4.7.0");
        harness.get_by_label("Parameters").click();
        harness.run();
        harness.get_by_label("Changed after boot").click();
        harness.run();
        harness.get_by_label_contains("WP_SPD").click();
        harness.run();
        harness.get_by_label_contains("4:10.000").click();
        harness.run();
        // the events list was not on screen for the seek; it follows it
        // when it shows again
        harness.get_by_label("Events").click();
        harness.run();
        assert!(
            harness
                .query_by_label_contains("ArduCopter V4.7.0")
                .is_none(),
            "the list scrolled to the change"
        );
        // the rows around 250 s are the survey's mission lines
        assert!(harness.get_all_by_label_contains("Mission: ").count() > 0);
        drop(harness);
        let cursor = app.plot().cursor.unwrap();
        assert!((cursor - 250.0).abs() < 1e-6, "{cursor}");
        assert!(!*app.plot.follow_mut(), "the list took the seek");
    }

    #[test]
    fn the_armed_demo_shows_its_label_then_opens() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.arm(Pending::Demo(DemoSet::One), &ctx);
        assert!(app.armed.is_some() && app.job.is_none());
        assert_eq!(app.running().as_deref(), Some(DemoSet::One.label()));
        // a second request while the scan is armed is refused, with the
        // notice an open by path gets while a job runs
        app.arm(Pending::Demo(DemoSet::One), &ctx);
        assert!(app.armed.is_some() && app.job.is_none());
        assert_eq!(
            app.notice.as_ref().map(|n| n.text.clone()),
            Some(format!("Still busy: {}\u{2026}", DemoSet::One.label()))
        );
        // armed between frames, the label is up for the next two, as a
        // pick's is: egui counts a frame at its end, so the first frame
        // has the number the arming saw; the third starts the job under it
        for painted in 1..=2 {
            frame(&mut app, &ctx);
            assert!(
                app.armed.is_some() && app.job.is_none(),
                "frame {painted} paints the label"
            );
            assert_eq!(app.running().as_deref(), Some(DemoSet::One.label()));
        }
        frame(&mut app, &ctx);
        assert!(app.armed.is_none() && app.job.is_some(), "the third starts");
        assert_eq!(app.running().as_deref(), Some(DemoSet::One.label()));
        frames_until_idle(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(app.log().unwrap().name, "demo.bin");
        assert!(app.settings.recent.is_empty());
    }

    #[test]
    fn the_armed_demo_pair_shows_its_label_then_opens_both() {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        // as the page's `?compare` asks
        app.arm(Pending::Demo(DemoSet::Pair), &ctx);
        assert_eq!(app.running().as_deref(), Some(DemoSet::Pair.label()));
        frame(&mut app, &ctx);
        assert!(app.armed.is_some() && app.job.is_none());
        frames_until_idle(&mut app, &ctx);
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(app.log().unwrap().name, demo::NAME);
        assert_eq!(app.log_b().unwrap().name, demo::NAME_SECOND);
    }

    /// What is on the plot, by key.
    fn picked(app: &AftermissionApp) -> Vec<String> {
        app.plot().selected.iter().map(|s| s.key.label()).collect()
    }

    /// Open the demo in `app` and wait until the job is done.
    fn demo_opened(app: &mut AftermissionApp) {
        let ctx = Context::default();
        app.open_demo(DemoSet::One, &ctx);
        wait(app, &ctx);
        assert_eq!(app.log().unwrap().name, demo::NAME);
    }

    /// The app with the demo open and its default picks on the plot.
    fn demo_app() -> AftermissionApp {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        demo_opened(&mut app);
        assert_eq!(picked(&app), DEMO_PICKS);
        app
    }

    const DEMO_PICKS: [&str; 2] = ["ATT.DesRoll", "ATT.Roll"];

    fn att(field: &str) -> crate::model::SeriesKey {
        crate::model::SeriesKey {
            type_name: "ATT".into(),
            field: field.into(),
            instance: None,
        }
    }

    #[test]
    fn the_demo_opens_with_roll_plotted_and_the_pair_with_both_flights() {
        let ctx = Context::default();
        let mut app = demo_app();
        assert!(app.plot().selected.iter().all(|s| !s.data.ys.is_empty()));
        with_ui(&mut app, |harness| {
            assert!(harness.get_all_by_label("ATT.DesRoll (deg)").count() >= 1);
            assert!(harness.get_all_by_label("ATT.Roll (deg)").count() >= 1);
            // ATT alone starts unfolded: the two ticked, the rest to tick
            harness.get_by_label("DesRoll (deg)");
            assert!(harness.query_by_label("Spd (m/s)").is_none());
            // and stays so with the last of them unticked
            for field in ["DesRoll (deg)", "Roll (deg)"] {
                harness.get_by_label(field).click();
                harness.run();
            }
            harness.get_by_label("DesPitch (deg)");
        });
        assert!(picked(&app).is_empty());

        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.open_demo(DemoSet::Pair, &ctx);
        wait(&mut app, &ctx);
        assert_eq!(picked(&app), DEMO_PICKS);
        let both = |s: &crate::plot::Selected| {
            !s.data.ys.is_empty() && s.data_b.as_ref().is_some_and(|b| !b.ys.is_empty())
        };
        assert!(app.plot().selected.iter().all(both));
    }

    #[test]
    fn the_demo_adds_nothing_to_a_plot_with_a_pick_and_fills_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        assert!(picked(&app).is_empty(), "a file gets no default");
        app.toggle_series(att("Pitch"));
        demo_opened(&mut app);
        assert_eq!(picked(&app), ["ATT.Pitch"]);

        // emptied by hand, the plot gets the default from the next demo,
        // in the colors it always has
        let colors = |app: &AftermissionApp| -> Vec<Color32> {
            app.plot().selected.iter().map(|s| s.color).collect()
        };
        let mut app = demo_app();
        let first = colors(&app);
        app.toggle_series(att("Roll"));
        app.toggle_series(att("DesRoll"));
        assert!(picked(&app).is_empty());
        demo_opened(&mut app);
        assert_eq!(picked(&app), DEMO_PICKS);
        assert_eq!(colors(&app), first);
    }

    #[test]
    fn the_demos_picks_go_with_it_when_a_log_lands_or_it_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let flight = dir.path().join("flight.bin");
        std::fs::write(&flight, crate::model::testlog::bytes()).unwrap();
        let first = demo_app().plot().selected[0].color;

        let by_file: fn(&mut AftermissionApp, &Path) = reopen;
        let by_bytes = |app: &mut AftermissionApp, _: &Path| {
            let ctx = Context::default();
            app.job = Some(Job::open_bytes(
                "flight.bin".into(),
                crate::model::testlog::bytes(),
                Slot::A,
                "Indexing flight.bin".into(),
                ctx.clone(),
            ));
            wait(app, &ctx);
        };
        let by_close = |app: &mut AftermissionApp, path: &Path| {
            app.close(&Context::default());
            assert!(app.log().is_none());
            reopen(app, path);
        };
        for leave in [by_file, by_bytes, by_close] {
            // a second opening of the demo leaves them the demo's
            let mut app = demo_app();
            demo_opened(&mut app);
            leave(&mut app, &flight);
            assert_eq!(app.log().unwrap().name, "flight.bin");
            assert!(picked(&app).is_empty(), "{:?}", picked(&app));
            // the person's first pick takes the first color
            app.toggle_series(att("Pitch"));
            assert_eq!(app.plot().selected[0].color, first);

            // a pick added or one taken off makes them the person's; the
            // file logs no desired roll
            let mut app = demo_app();
            app.toggle_series(att("Pitch"));
            leave(&mut app, &flight);
            assert_eq!(picked(&app), ["ATT.Roll", "ATT.Pitch"]);
            let mut app = demo_app();
            app.toggle_series(att("DesRoll"));
            leave(&mut app, &flight);
            assert_eq!(picked(&app), ["ATT.Roll"]);

            // so does a move to the other axis
            let mut app = demo_app();
            with_ui(&mut app, |harness| {
                harness.get_all_by_label("L").nth(1).unwrap().click();
                harness.run();
            });
            leave(&mut app, &flight);
            assert_eq!(picked(&app), ["ATT.Roll"]);
        }

        // closed and opened again, the demo has them back
        let mut app = demo_app();
        app.close(&ctx);
        assert!(picked(&app).is_empty());
        demo_opened(&mut app);
        assert_eq!(picked(&app), DEMO_PICKS);
    }

    #[test]
    fn each_demo_plots_what_it_is_about() {
        let ctx = Context::default();
        let open = |app: &mut AftermissionApp, set: DemoSet| {
            app.open_demo(set, &ctx);
            wait(app, &ctx);
        };
        // one after the other, each with its own, whose lines both logs have
        let mut app = demo_app();
        for (set, picks) in [
            (DemoSet::Fleet, &["BAT.Volt"][..]),
            (DemoSet::Pair, &DEMO_PICKS[..]),
            (DemoSet::Fleet, &["BAT.Volt"][..]),
            (DemoSet::One, &DEMO_PICKS[..]),
        ] {
            open(&mut app, set);
            assert_eq!(picked(&app), picks, "{set:?}");
            for series in &app.plot().selected {
                assert!(!series.data.ys.is_empty(), "{set:?}");
                assert_eq!(series.data_b.is_some(), set != DemoSet::One, "{set:?}");
            }
        }
        // the person's own stay
        app.toggle_series(att("Pitch"));
        open(&mut app, DemoSet::Fleet);
        assert_eq!(picked(&app), ["ATT.DesRoll", "ATT.Roll", "ATT.Pitch"]);
    }

    #[test]
    fn a_swap_makes_the_demos_picks_the_persons() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let own = dir.path().join("own.bin");
        std::fs::write(&own, crate::model::testlog::b_extra_bytes()).unwrap();
        let mut app = demo_app();
        compare(&mut app, &own);
        assert_eq!(picked(&app), DEMO_PICKS);
        app.apply(PairAction::Swap, &ctx);
        assert_eq!(app.log().unwrap().name, "own.bin");
        assert_eq!(picked(&app), DEMO_PICKS);
        app.close_compared(&ctx);
        assert!(app.log_b().is_none());
        assert_eq!(picked(&app), DEMO_PICKS);
        reopen(&mut app, &own);
        assert_eq!(picked(&app), DEMO_PICKS);
    }

    /// Run one frame of the app on `ctx`, as the browser would between
    /// presented frames. A kittest harness runs frames until the window is
    /// still when it is built, so a count of frames goes through this
    /// instead. Nothing paints, so the texture updates are dropped.
    fn frame(app: &mut AftermissionApp, ctx: &Context) {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.show(ui));
        output.textures_delta.clear();
    }

    /// Run frames, one at least, until nothing is armed or running,
    /// polling the picks as the window does, unlike [`wait`].
    fn frames_until_idle(app: &mut AftermissionApp, ctx: &Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            frame(app, ctx);
            if app.job.is_none() && app.armed.is_none() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the job did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Send `message` as a browser callback would and run one frame.
    fn pick_frame(app: &mut AftermissionApp, message: Picked) {
        let (_, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(message).unwrap();
        frame(app, &Context::default());
    }

    #[test]
    fn a_picked_log_shows_its_label_then_opens() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let (pick, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(pick, &["flight.bin"])).unwrap();
        with_busy_ui(&mut app, |harness| {
            // in the status line and on the start screen
            let label = "Reading flight.bin\u{2026}";
            assert_eq!(harness.query_all_by_label(label).count(), 2);
        });
        let bytes = crate::model::testlog::bytes();
        tx.send(files(pick, vec![("flight.bin", Some(bytes.clone()))]))
            .unwrap();
        // the frame that takes the bytes shows the label and no log yet,
        // and so does the next; the one after starts the scan
        let label = worker::indexing_label("flight.bin", Some(bytes.len() as u64));
        let ctx = Context::default();
        frame(&mut app, &ctx);
        assert_eq!(app.running().as_deref(), Some(label.as_str()));
        assert!(app.armed.is_some() && app.job.is_none() && app.log.is_none());
        // a second choice while the scan is armed is refused, as an open by
        // path is while a job runs; nothing runs on a thread yet, so the
        // refusal cannot race the scan
        let (late, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(late, &["other.bin"])).unwrap();
        tx.send(files(late, vec![("other.bin", Some(Vec::new()))]))
            .unwrap();
        frame(&mut app, &ctx);
        assert_eq!(app.running().as_deref(), Some(label.as_str()));
        assert!(app.armed.is_some() && app.job.is_none() && app.log.is_none());
        assert_eq!(
            app.notice.as_ref().map(|n| n.text.clone()),
            Some(format!("Still busy: {label}\u{2026}"))
        );
        assert!(app.picks.reading().is_none());
        frame(&mut app, &ctx);
        assert!(app.armed.is_none() && app.job.is_some(), "the scan started");
        assert_eq!(app.running().as_deref(), Some(label.as_str()));
        frames_until_idle(&mut app, &ctx);
        assert_eq!(app.log().unwrap().name, "flight.bin");
        assert!(app.error.is_none(), "{:?}", app.error);
    }

    #[test]
    fn a_pick_that_fails_says_so() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let (pick, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(pick, &["photos"])).unwrap();
        pick_frame(&mut app, dropped(files(pick, vec![("photos", None)])));
        let error = app.error_text().unwrap().to_string();
        assert_eq!(
            error,
            "photos: the browser could not read it. A folder cannot be opened; drop the log file itself."
        );
        with_ui(&mut app, |harness| {
            harness.get_by_label(error.as_str());
        });

        // a chosen file that fails gets no advice about folders
        let (pick, tx) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(pick, &["flight.bin"])).unwrap();
        pick_frame(&mut app, files(pick, vec![("flight.bin", None)]));
        assert_eq!(
            app.error_text(),
            Some("flight.bin: the browser could not read it.")
        );

        // a refusal and a read that land together: the refusal shows, and
        // the next frame arms the read
        let ctx = Context::default();
        let (reading, tx) = app.picks.start(Slot::A, MAX_LOGS);
        let (refused, _) = app.picks.start(Slot::A, MAX_LOGS);
        tx.send(chosen(reading, &["flight.bin"])).unwrap();
        tx.send(Picked::Refused { pick: refused }).unwrap();
        tx.send(files(
            reading,
            vec![("flight.bin", Some(crate::model::testlog::bytes()))],
        ))
        .unwrap();
        frame(&mut app, &ctx);
        assert!(
            app.error_text()
                .unwrap()
                .starts_with("The browser did not open")
        );
        assert!(app.armed.is_none(), "one outcome a frame");
        frame(&mut app, &ctx);
        assert!(app.armed.is_some(), "the next frame arms the read");
        app.armed = None;

        app.error = None;
        pick_frame(&mut app, Picked::Canceled);
        assert!(app.error.is_none() && app.armed.is_none() && app.job.is_none());
    }

    #[test]
    fn a_newer_choice_wins_over_an_older_read() {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let (first, tx) = app.picks.start(Slot::A, MAX_LOGS);
        let (second, _) = app.picks.start(Slot::A, MAX_LOGS);
        for (pick, name) in [(first, "a.bin"), (second, "b.bin")] {
            tx.send(chosen(pick, &[name])).unwrap();
        }
        tx.send(Picked::Canceled).unwrap();
        // the older read lands first: dropped, and the newer is still waited on
        tx.send(files(
            first,
            vec![("a.bin", Some(crate::model::testlog::bytes()))],
        ))
        .unwrap();
        with_busy_ui(&mut app, |harness| {
            // in the status line and on the start screen
            let label = "Reading b.bin\u{2026}";
            assert_eq!(harness.query_all_by_label(label).count(), 2);
        });
        assert!(app.armed.is_none() && app.job.is_none() && app.log.is_none());
        tx.send(files(
            second,
            vec![("b.bin", Some(crate::model::testlog::bytes()))],
        ))
        .unwrap();
        let ctx = Context::default();
        frames_until_idle(&mut app, &ctx);
        assert_eq!(app.log().unwrap().name, "b.bin");
    }

    /// A log of a hundred seconds, an attitude record a second from 1 s,
    /// written to `dir` and opened.
    fn long_flight(dir: &Path) -> AftermissionApp {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(1, "ATT", "Qf", &["TimeUS", "Roll"]).unwrap();
        for second in 1..=100u64 {
            w.record(
                "ATT",
                &[Value::U64(second * 1_000_000), Value::F64(second as f64)],
            )
            .unwrap();
        }
        let path = dir.join("long.bin");
        std::fs::write(&path, w.into_bytes()).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        reopen(&mut app, &path);
        assert_eq!(app.log().unwrap().time_range(), Some(1.0..=100.0));
        app
    }

    /// `app` in a window with room for every panel, a twentieth of a
    /// second a frame. Playing asks for frames without end, so the tests
    /// step rather than run to a still window.
    fn player(app: AftermissionApp) -> Harness<'static, AftermissionApp> {
        Harness::builder()
            .with_size(egui::vec2(1400.0, 900.0))
            .with_step_dt(0.05)
            .build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app)
    }

    fn playhead(harness: &Harness<'_, AftermissionApp>) -> f64 {
        harness
            .state()
            .plot
            .playhead()
            .expect("the playhead has moved")
    }

    fn playing(harness: &Harness<'_, AftermissionApp>) -> bool {
        harness.state().playback.is_playing()
    }

    #[test]
    fn keys_play_step_and_change_the_speed() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = long_flight(dir.path());
        app.settings.speed = Speed::from(5);
        assert_eq!(app.settings.speed.label(), "10\u{d7}");
        let mut harness = player(app);
        harness.get_by_label("0:00.0 / 1:39.0");

        // Space plays from the log's first time; the frame it lands in
        // counts no time, the next one does
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
        let from = playhead(&harness);
        assert!((from - 1.5).abs() < 1e-5, "{from}");
        // ten frames of a twentieth of a second at 10x: five seconds
        for _ in 0..10 {
            harness.step();
        }
        let at = playhead(&harness);
        assert!((at - from - 5.0).abs() < 1e-5, "{from} to {at}");
        assert_eq!(
            harness.state().plot.cursor,
            Some(at),
            "the cursor goes along"
        );

        // a seek while playing, as the map's or the events list's, is
        // where playing goes on from
        harness.state_mut().plot.seek(50.0);
        harness.step();
        let at = playhead(&harness);
        assert!((at - 50.5).abs() < 1e-5, "{at}");

        // Space pauses; Right steps a second forward, ten with Shift, and
        // Left back, within the log's time
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(!playing(&harness));
        let paused = playhead(&harness);
        harness.key_press(egui::Key::ArrowRight);
        harness.step();
        assert!((playhead(&harness) - paused - 1.0).abs() < 1e-9);
        harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowRight);
        harness.step();
        assert!((playhead(&harness) - paused - 11.0).abs() < 1e-9);
        harness.key_press(egui::Key::ArrowLeft);
        harness.step();
        assert!((playhead(&harness) - paused - 10.0).abs() < 1e-9);
        for _ in 0..8 {
            harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
        }
        harness.step();
        assert_eq!(harness.state().plot.playhead(), Some(1.0));
        assert!(!playing(&harness), "stepping does not play");

        // ] and [ step the speed, which the settings keep
        harness.key_press(egui::Key::CloseBracket);
        harness.step();
        assert_eq!(harness.state().settings.speed.label(), "30\u{d7}");
        harness.key_press(egui::Key::OpenBracket);
        harness.key_press(egui::Key::OpenBracket);
        harness.step();
        assert_eq!(harness.state().settings.speed.label(), "5\u{d7}");
    }

    #[test]
    fn playing_stops_at_the_end_and_play_there_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = long_flight(dir.path());
        app.settings.speed = Speed::from(7);
        let mut harness = player(app);
        harness.state_mut().plot.seek(99.0);
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(!playing(&harness), "60x runs out within a frame");
        assert_eq!(harness.state().plot.playhead(), Some(100.0));
        harness.get_by_label("1:39.0 / 1:39.0");
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
        let at = playhead(&harness);
        assert!(at < 5.0, "from the start again: {at}");
    }

    /// The long flight as A, 1 s to 100 s, with a log of `times`, armed at
    /// the first of them, `offset` later on A's clock.
    fn long_flight_beside(dir: &Path, times: &[f64], offset: f64) -> AftermissionApp {
        let mut app = long_flight(dir);
        let path = dir.join("other.bin");
        let bytes = crate::model::testlog::timed_bytes(times, Some(times[0]), None);
        std::fs::write(&path, bytes).unwrap();
        compare(&mut app, &path);
        app.apply(PairAction::ByHand(offset), &Context::default());
        app
    }

    #[test]
    fn playing_runs_through_every_log_and_over_the_gap_between() {
        let dir = tempfile::tempdir().unwrap();
        // the other log from 1000 s to 1030 s on A's clock
        let mut app = long_flight_beside(dir.path(), &[5.0, 35.0], 995.0);
        app.settings.speed = Speed::from(5);
        let mut harness = player(app);
        harness.get_by_label("0:00.0 / 2:09.0");

        // half a second a frame: over the end of A and on in the other log
        harness.state_mut().plot.seek(99.8);
        harness.key_press(egui::Key::Space);
        harness.step();
        harness.step();
        let at = playhead(&harness);
        assert!((at - 1000.8).abs() < 1e-5, "{at}");
        assert!(playing(&harness), "it does not stop at A's end");
        harness.key_press(egui::Key::Space);
        harness.step();

        // a step goes back over the gap, and on over it
        harness.state_mut().plot.seek(1000.5);
        harness.key_press(egui::Key::ArrowLeft);
        harness.step();
        assert!((playhead(&harness) - 99.5).abs() < 1e-9);
        harness.key_press(egui::Key::ArrowRight);
        harness.step();
        assert!((playhead(&harness) - 1000.5).abs() < 1e-9);
        harness.get_by_label("1:39.5 / 2:09.0");

        // it stops at the end of the last log, and starts over
        harness.state_mut().plot.seek(1029.9);
        harness.key_press(egui::Key::Space);
        harness.step();
        harness.step();
        assert!(!playing(&harness));
        assert_eq!(harness.state().plot.playhead(), Some(1030.0));
        harness.get_by_label("2:09.0 / 2:09.0");
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playhead(&harness) < 5.0);
    }

    #[test]
    fn a_zoomed_view_goes_along_when_a_seek_plays_over_a_gap_at_once() {
        let dir = tempfile::tempdir().unwrap();
        for sought in [100.0, 99.95, 99.0] {
            // the other log from 1000 s to 1030 s on A's clock
            let mut app = long_flight_beside(dir.path(), &[5.0, 35.0], 995.0);
            // a quarter of a second a frame
            app.settings.speed = Speed::from(4);
            let mut harness = player(app);
            harness.step();
            PlotPanel::zoom_to(&harness.ctx, 40.0..=60.0);
            harness.state_mut().plot.seek(50.0);
            harness.key_press(egui::Key::Space);
            harness.step();
            harness.step();
            // sought from outside the plot, as from the events list: the
            // first two so close to A's end that the same frame plays on
            // into the other log, the third some frames before it
            harness.state_mut().plot.seek(sought);
            for _ in 0..40 {
                harness.step();
                let view = harness.state().plot.zoomed_range(&harness.ctx).unwrap();
                let at = playhead(&harness);
                assert!(view.contains(&at), "{sought}: {at} off {view:?}");
                let width = view.end() - view.start();
                assert!((width - 20.0).abs() < 1e-6, "{sought}: {width}");
            }
            assert!(playhead(&harness) > 1000.0, "{sought}");
        }
    }

    #[test]
    fn a_log_still_reads_at_the_end_playing_stops_at() {
        let dir = tempfile::tempdir().unwrap();
        // ends that no float holds exactly
        let mut app = long_flight_beside(dir.path(), &[5.1, 35.3], 995.0);
        app.toggle_series(crate::model::SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        app.settings.speed = Speed::from(7);
        let mut harness = player(app);
        for i in 0..40 {
            let offset = 995.0 + f64::from(i) * 0.137;
            let ctx = Context::default();
            harness.state_mut().apply(PairAction::ByHand(offset), &ctx);
            harness.state_mut().plot.seek(offset + 35.0);
            harness.key_press(egui::Key::Space);
            harness.step();
            harness.step();
            assert!(!playing(&harness), "{offset}");
            assert_eq!(playhead(&harness), 35.3 + offset);
            let of_b = harness.state().plot.readout[0].b;
            assert_eq!(of_b, Some((35.3, 0.0)), "{offset}");
        }
    }

    #[test]
    fn the_demo_pair_still_reads_where_playing_ends() {
        let ctx = Context::default();
        for align in [Align::Automatic, Align::Utc] {
            let mut app = AftermissionApp::default();
            app.settings.online_tiles = false;
            app.open_demo(DemoSet::Pair, &ctx);
            wait(&mut app, &ctx);
            app.apply(PairAction::Align(align), &ctx);
            app.settings.speed = Speed::from(7);
            let a = app.log().unwrap().time_range().unwrap();
            let b = app.others.compared().unwrap();
            let end = *b.log.time_range_moved(b.offset()).unwrap().end();
            // A's fields end before its last record, and so do B's
            app.plot.seek(*a.end());
            assert!(app.plot.readout.iter().all(|r| r.a.is_some()), "{align:?}");
            app.plot.seek(end - 0.3);
            let mut harness = player(app);
            harness.key_press(egui::Key::Space);
            harness.step();
            harness.step();
            assert!(!playing(&harness));
            assert_eq!(playhead(&harness), end);
            let readout = &harness.state().plot.readout;
            assert_eq!(readout.len(), 2);
            for r in readout {
                assert!(r.a.is_none() && r.b.is_some(), "{align:?}: {r:?}");
            }
        }
    }

    #[test]
    fn playing_starts_with_a_though_another_log_starts_before_it() {
        let dir = tempfile::tempdir().unwrap();
        // the other log from 40 s before A's start to 50 s
        let app = long_flight_beside(dir.path(), &[5.0, 94.0], -44.0);
        let mut harness = player(app);
        // the time beside the slider counts from the first log's start
        harness.get_by_label("0:40.0 / 2:19.0");
        harness.key_press(egui::Key::ArrowLeft);
        harness.step();
        assert_eq!(harness.state().plot.playhead(), Some(0.0));
        harness.state_mut().plot.seek(100.0);
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
        let at = playhead(&harness);
        assert!((1.0..3.0).contains(&at), "A's start: {at}");
    }

    #[test]
    fn the_slider_gives_a_gap_no_room() {
        let dir = tempfile::tempdir().unwrap();
        let app = long_flight_beside(dir.path(), &[5.0, 104.0], 100_000.0);
        let mut harness = player(app);
        let rail = harness.get_by_role(egui::accesskit::Role::Slider).rect();
        // two logs of 99 s: the second takes the right half
        for (part, times) in [(0.25, 40.0..60.0), (0.75, 100_045.0..100_065.0)] {
            let at = egui::pos2(rail.left() + rail.width() * part, rail.center().y);
            harness.hover_at(at);
            harness.step();
            harness.drag_at(at);
            harness.step();
            harness.drop_at(at);
            harness.step();
            let at = playhead(&harness);
            assert!(times.contains(&at), "{part}: {at}");
        }
    }

    #[test]
    fn the_playhead_is_held_when_the_logs_cover_less() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = long_flight_beside(dir.path(), &[5.0, 304.0], 0.0);
        assert_eq!(app.settings.align, Align::Automatic);
        // the other log moved back under it
        app.plot.seek(290.0);
        app.apply(PairAction::ByHand(-100.0), &ctx);
        assert_eq!(app.plot.playhead(), Some(204.0));
        // and lined up another way: by its start, 4 s earlier
        app.apply(PairAction::ByHand(0.0), &ctx);
        app.plot.seek(304.0);
        app.apply(PairAction::Align(Align::Start), &ctx);
        assert_eq!(app.plot.playhead(), Some(300.0));
        app.apply(PairAction::Reset, &ctx);
        assert_eq!(app.plot.playhead(), Some(300.0));

        // a swap keeps the moment, past the new A's end or not
        app.swap(&ctx);
        assert_eq!(app.plot.playhead(), Some(304.0));
        app.swap(&ctx);
        assert_eq!(app.plot.playhead(), Some(300.0));

        // closed, the longest log leaves the end of the rest
        app.close_compared(&ctx);
        assert_eq!(app.plot.playhead(), Some(100.0));
        assert_eq!(app.plot.cursor, Some(100.0));
        // a playhead some log still covers stays where it is
        app.plot.seek(33.25);
        app.close(&ctx);
        assert_eq!(app.plot.playhead(), None);
        assert!(app.plot.timeline().is_empty());
    }

    #[test]
    fn an_event_past_the_end_of_a_is_sought_and_highlighted() {
        let dir = tempfile::tempdir().unwrap();
        // armed at 5.3 s, a time no float holds exactly, 995 s later
        let mut app = long_flight_beside(dir.path(), &[5.3, 35.0], 995.0);
        with_ui(&mut app, |harness| {
            harness.get_by_label("B's events").click();
            harness.run();
            harness.get_by_label_contains("B Armed").click();
            harness.run();
            let row = harness.get_by_label_contains("B Armed");
            let selected = row.accesskit_node().toggled();
            assert_eq!(selected, Some(egui::accesskit::Toggled::True));
        });
        assert_eq!(app.plot.playhead(), Some(5.3 + 995.0));
    }

    #[test]
    fn a_widget_with_the_keyboard_keeps_space_and_the_arrows() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = player(long_flight(dir.path()));

        // with the side panel's filter focused, Space types a space there
        let side = panel_rect(&harness, "side_panel");
        let filter = harness
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .find(|node| side.contains(node.rect().center()))
            .expect("the side panel has its filter");
        filter.focus();
        harness.step();
        harness.key_press(egui::Key::Space);
        harness
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .find(|node| side.contains(node.rect().center()))
            .unwrap()
            .type_text(" ");
        harness.step();
        assert_eq!(harness.state().filter, " ");
        assert!(!playing(&harness));

        // a widget reached with Tab takes Space as its click, and the
        // arrows as its own, and the transport leaves them to it
        harness.get_by_label("ATT (100)").focus();
        harness.step();
        harness.key_press(egui::Key::Space);
        harness.step();
        harness.get_by_label("Roll");
        harness.key_press(egui::Key::ArrowRight);
        harness.step();
        assert!(!playing(&harness));
        assert_eq!(harness.state().plot.playhead(), None);

        // the Play button reached so plays once by Space, as its click
        harness.get_by_label("\u{23F5}").focus();
        harness.step();
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
        // and with no widget focused, Space is the transport's again
        harness.key_press(egui::Key::Escape);
        harness.step();
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(!playing(&harness));
    }

    #[test]
    fn opening_a_log_or_an_export_dialog_stops_playing() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = player(long_flight(dir.path()));
        let path = dir.path().join("long.bin");

        // a new log stops playing when it arrives, and starts with no
        // playhead
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
        let ctx = harness.ctx.clone();
        harness.state_mut().open_paths(vec![path.clone()], &ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while harness.state().job.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "the open did not finish"
            );
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!playing(&harness));
        assert_eq!(harness.state().plot.playhead(), None);

        // an export dialog pauses, so the range in view holds still under
        // it, and Space leaves it paused
        harness.state_mut().toggle_series(crate::model::SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        });
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
        // a menu, and each submenu, shows a frame after it opens
        harness.get_by_label("File").click();
        harness.step();
        harness.step();
        harness.get_by_label("Export").hover();
        harness.step();
        harness.step();
        harness
            .get_by_label("Plotted series as CSV\u{2026}")
            .click();
        harness.step();
        assert!(harness.state().csv_dialog.is_some());
        harness.step();
        assert!(!playing(&harness));
        // and holds it still while it is open: Space, the Play button and
        // the steps do nothing
        harness.key_press(egui::Key::Space);
        harness.step();
        let play = harness.get_by_label("\u{23F5}");
        assert!(play.accesskit_node().is_disabled());
        play.click();
        harness.step();
        assert!(!playing(&harness));
        let at = harness.state().plot.playhead();
        harness.key_press(egui::Key::ArrowRight);
        harness.step();
        assert_eq!(harness.state().plot.playhead(), at);

        // the About window, which moves nothing, leaves the keys be
        harness.get_by_label("Cancel").click();
        harness.step();
        assert!(harness.state().csv_dialog.is_none());
        harness.state_mut().about_open = true;
        harness.step();
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));
    }

    #[test]
    fn a_drag_of_the_slider_pauses_until_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = player(long_flight(dir.path()));
        harness.key_press(egui::Key::Space);
        harness.step();
        assert!(playing(&harness));

        let rail = harness.get_by_role(egui::accesskit::Role::Slider).rect();
        let from = egui::pos2(rail.left() + rail.width() * 0.5, rail.center().y);
        harness.hover_at(from);
        harness.step();
        harness.drag_at(from);
        harness.step();
        for step in 1..=5u8 {
            let x = rail.width() * 0.05 * f32::from(step);
            harness.hover_at(from + egui::vec2(x, 0.0));
            harness.step();
            assert!(!playing(&harness), "paused while the hand moves it");
        }
        // three quarters along, give or take the handle's margins
        let at = playhead(&harness);
        assert!((65.0..85.0).contains(&at), "{at}");
        harness.drop_at(from + egui::vec2(rail.width() * 0.25, 0.0));
        harness.step();
        assert!(playing(&harness), "playing again once it ends");
    }

    #[test]
    fn a_log_without_a_timed_record_disables_the_transport() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(8, "NOTM", "Bf", &["Idx", "Value"]).unwrap();
        w.record("NOTM", &[Value::U64(7), Value::F64(42.0)])
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("untimed.bin");
        std::fs::write(&path, w.into_bytes()).unwrap();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        reopen(&mut app, &path);
        with_ui(&mut app, |harness| {
            harness.get_by_label("No timed records");
            assert!(
                harness
                    .get_by_label("\u{23F5}")
                    .accesskit_node()
                    .is_disabled()
            );
            harness.key_press(egui::Key::Space);
            harness.run();
        });
        assert!(!app.playback.is_playing());
        assert_eq!(app.plot.playhead(), None);
    }

    #[test]
    fn a_failed_open_is_reported_on_the_start_screen() {
        let mut app = AftermissionApp::default();
        let ctx = Context::default();
        app.open_paths(vec!["no-such-folder/none.bin".into()], &ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            app.poll(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let error = app.error_text().unwrap().to_string();
        assert!(error.starts_with("no-such-folder"), "{error}");
        assert!(
            app.settings.recent.is_empty(),
            "a failed path is not remembered"
        );
        with_ui(&mut app, |harness| {
            harness.get_by_label(error.as_str());
        });
    }

    #[test]
    fn the_slider_has_room_in_a_window_of_any_width() {
        let ctx = Context::default();
        for axis in [TimeAxis::Boot, TimeAxis::Utc] {
            let mut app = AftermissionApp::default();
            app.settings.online_tiles = false;
            app.settings.time_axis = axis;
            app.open_demo(DemoSet::One, &ctx);
            wait(&mut app, &ctx);
            let mut harness = Harness::builder()
                .build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
            for width in [800.0, 1000.0, 1100.0, 1200.0, 1280.0, 1440.0] {
                window(&mut harness, width, 800.0);
                let slider = harness.get_by_role(egui::accesskit::Role::Slider).rect();
                assert!(slider.width() >= 80.0, "{axis:?} {width}: {slider:?}");
                let follow = harness.get_by_label("Follow").rect();
                assert!(
                    slider.right() <= follow.left() || slider.top() >= follow.bottom(),
                    "{axis:?} {width}: {slider:?} {follow:?}"
                );
            }
        }
    }

    #[test]
    fn the_room_goes_by_the_width_and_the_platform() {
        for (width, browser, desktop) in [
            (375.0, Room::One, Room::One),
            (559.0, Room::One, Room::One),
            (560.0, Room::Two, Room::All),
            (979.0, Room::Two, Room::All),
            (980.0, Room::All, Room::All),
        ] {
            assert_eq!(Room::of(Platform::Browser, width), browser, "{width}");
            assert_eq!(Room::of(Platform::Desktop, width), desktop, "{width}");
        }
    }

    #[test]
    fn with_room_for_two_the_settings_pick_the_first_pane() {
        let mut app = AftermissionApp::default();
        for (side, map, shown) in [
            (true, true, (true, false)),
            (false, true, (false, true)),
            (false, false, (false, false)),
        ] {
            app.settings.side_panel = side;
            app.settings.show_map = map;
            let shows = |pane| app.pane_shown(pane, Room::Two);
            assert_eq!((shows(Pane::Side), shows(Pane::Map)), shown);
        }
    }

    /// The app as a browser shows it.
    fn in_browser<'a>(app: AftermissionApp) -> Harness<'a, AftermissionApp> {
        Harness::builder().build_ui_state(
            |ui, app: &mut AftermissionApp| app.show_on(Platform::Browser, ui),
            app,
        )
    }

    fn press(harness: &mut Harness<'_, AftermissionApp>, label: &str) {
        harness.get_by_label(label).click();
        harness.run();
    }

    /// Press the topmost of what is called `label`: of the events' button
    /// and their tab, the button.
    fn press_first(harness: &mut Harness<'_, AftermissionApp>, label: &str) {
        let first = harness
            .get_all_by_label(label)
            .map(|node| node.rect().center())
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap();
        click_at(harness, first);
    }

    /// Whether the fields, the map and the plot show. What is asserted on
    /// the way: no button is past the window's edge.
    fn panes(harness: &Harness<'_, AftermissionApp>) -> (bool, bool, bool) {
        let has = |label: &str| harness.query_all_by_label_contains(label).count() > 0;
        for label in [FIELDS_LABEL, "Map", "Follow", "Fit"] {
            for node in harness.query_all_by_label(label) {
                let rect = node.rect();
                assert!(harness.ctx.content_rect().contains_rect(rect), "{label}");
            }
        }
        (has("ATT ("), has("Track from"), has("to plot"))
    }

    #[test]
    fn a_phone_shows_one_pane_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        app.settings.time_axis = TimeAxis::Utc;
        // a map the person keeps off is shown for a look, and stays off
        app.settings.show_map = false;
        let mut harness = in_browser(app);
        window(&mut harness, 375.0, 700.0);
        assert_eq!(panes(&harness), (false, false, true));
        // the last of the toolbar's kinds is on screen too
        let kind = harness.get_by_label("Parameter changes").rect();
        assert!(harness.ctx.content_rect().contains_rect(kind));
        for (label, shown) in [
            (FIELDS_LABEL, (true, false, false)),
            ("Map", (false, true, false)),
            (FIELDS_LABEL, (true, false, false)),
            (FIELDS_LABEL, (false, false, true)),
        ] {
            press(&mut harness, label);
            assert_eq!(panes(&harness), shown);
        }
        let settings = &harness.state().settings;
        assert!(settings.side_panel && !settings.show_map);
    }

    /// A browser's window of `width` by `height` points with nothing open.
    fn narrow<'a>(width: f32, height: f32) -> Harness<'a, AftermissionApp> {
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        let mut harness = in_browser(app);
        window(&mut harness, width, height);
        harness
    }

    /// Open the demo `set` in the window, and whether the fields, the map
    /// and the plot show then.
    fn opens_on(harness: &mut Harness<'_, AftermissionApp>, set: DemoSet) -> (bool, bool, bool) {
        let ctx = Context::default();
        let app = harness.state_mut();
        app.open_demo(set, &ctx);
        wait(app, &ctx);
        harness.run();
        demo_panes(harness)
    }

    /// Whether the fields, the map and the plot show, with a demo open and
    /// what it picks on the plot.
    fn demo_panes(harness: &Harness<'_, AftermissionApp>) -> (bool, bool, bool) {
        let has = |label: &str| harness.query_all_by_label(label).count() > 0;
        let fields = harness.query_all_by_label_contains("BARO (").count() > 0;
        (fields, has("Fit"), has("L"))
    }

    const FIELDS_ALONE: (bool, bool, bool) = (true, false, false);
    const MAP_ALONE: (bool, bool, bool) = (false, true, false);
    const PLOT_ALONE: (bool, bool, bool) = (false, false, true);
    const FIELDS_BESIDE: (bool, bool, bool) = (true, false, true);
    const MAP_BESIDE: (bool, bool, bool) = (false, true, true);

    #[test]
    fn the_fleet_opens_on_the_map_in_a_narrow_window_and_no_other_log_does() {
        for (width, height, fleet, other) in [
            (375.0, 740.0, MAP_ALONE, PLOT_ALONE),
            (844.0, 390.0, MAP_BESIDE, FIELDS_BESIDE),
        ] {
            let mut harness = narrow(width, height);
            for (set, shown) in [
                (DemoSet::One, other),
                (DemoSet::Fleet, fleet),
                // again, over itself
                (DemoSet::Fleet, fleet),
                (DemoSet::Pair, other),
                (DemoSet::Fleet, fleet),
            ] {
                assert_eq!(opens_on(&mut harness, set), shown, "{width} {set:?}");
            }
            // closed, it leaves nothing behind either
            harness.state_mut().close(&Context::default());
            assert_eq!(harness.state().map_first, MapFirst::default());
            assert_eq!(opens_on(&mut harness, DemoSet::One), other, "{width}");
            let settings = &harness.state().settings;
            assert!(settings.side_panel && settings.show_map, "as they were");

            // nor for a log of the person's own, opened over it
            opens_on(&mut harness, DemoSet::Fleet);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("flight.bin");
            std::fs::write(&path, crate::model::testlog::bytes()).unwrap();
            reopen(harness.state_mut(), &path);
            harness.run();
            assert_eq!(panes(&harness), other, "{width}");
        }

        // a wide window goes by the View menu alone
        let mut harness = narrow(1280.0, 800.0);
        assert_eq!(opens_on(&mut harness, DemoSet::Fleet), (true, true, true));
        harness.state_mut().settings.show_map = false;
        assert_eq!(opens_on(&mut harness, DemoSet::Fleet), FIELDS_BESIDE);
    }

    #[test]
    fn a_pane_picked_with_the_fleet_open_stays_for_the_next_log() {
        for (width, height, fields, toggled) in [
            (375.0, 740.0, FIELDS_ALONE, PLOT_ALONE),
            (844.0, 390.0, FIELDS_BESIDE, PLOT_ALONE),
        ] {
            let mut harness = narrow(width, height);
            opens_on(&mut harness, DemoSet::Fleet);
            press(&mut harness, FIELDS_LABEL);
            assert_eq!(demo_panes(&harness), fields, "{width}");
            assert_eq!(opens_on(&mut harness, DemoSet::One), fields, "{width}");
            // the fleet has the map in front again, over the person's pick,
            // which is back after it
            opens_on(&mut harness, DemoSet::Fleet);
            assert!(demo_panes(&harness).1, "{width}: the map");
            assert_eq!(opens_on(&mut harness, DemoSet::One), fields, "{width}");

            // Map is a toggle: over the fleet's it puts the map away
            let mut harness = narrow(width, height);
            opens_on(&mut harness, DemoSet::Fleet);
            press(&mut harness, "Map");
            assert_eq!(demo_panes(&harness), toggled, "{width}");
            assert_eq!(opens_on(&mut harness, DemoSet::One), toggled, "{width}");
        }

        // in a short window too narrow for two, so does Events
        let mut harness = narrow(500.0, 400.0);
        assert_eq!(opens_on(&mut harness, DemoSet::Fleet), MAP_ALONE);
        press_first(&mut harness, EVENTS_LABEL);
        let events = |harness: &Harness<'_, AftermissionApp>| {
            harness.state().events_shown(Room::One) && !demo_panes(harness).1
        };
        assert!(events(&harness));
        opens_on(&mut harness, DemoSet::One);
        assert!(events(&harness));
    }

    #[test]
    fn make_a_leaves_the_panes_of_the_fleet_as_they_are() {
        // held sideways, the button is beside the map
        let mut harness = narrow(844.0, 390.0);
        opens_on(&mut harness, DemoSet::Fleet);
        for name in ["fleet2.bin", "fleet1.bin"] {
            press(&mut harness, "Make A");
            assert_eq!(harness.state().log().unwrap().name, name);
            assert_eq!(demo_panes(&harness), MAP_BESIDE, "{name}");
        }
        // it is still the fleet's map: another log is without it
        press(&mut harness, "Make A");
        assert_eq!(opens_on(&mut harness, DemoSet::One), FIELDS_BESIDE);

        // the person's pick stays as well
        opens_on(&mut harness, DemoSet::Fleet);
        press(&mut harness, FIELDS_LABEL);
        press(&mut harness, "Make A");
        assert_eq!(demo_panes(&harness), FIELDS_BESIDE);

        // upright, the map has the window, and the swap is made elsewhere
        let mut harness = narrow(375.0, 740.0);
        opens_on(&mut harness, DemoSet::Fleet);
        harness.state_mut().swap(&Context::default());
        harness.run();
        assert_eq!(harness.state().log().unwrap().name, "fleet2.bin");
        assert_eq!(demo_panes(&harness), MAP_ALONE);
    }

    #[test]
    fn a_map_put_away_in_a_wide_window_stays_away_in_a_narrow_one() {
        let view = |harness: &mut Harness<'_, AftermissionApp>, item: &str| {
            press(harness, "View");
            press(harness, item);
            harness.key_press(egui::Key::Escape);
            harness.run();
        };
        // a tablet turned upright, and a window made as narrow as a phone
        for (width, first, away) in [
            (820.0, MAP_BESIDE, FIELDS_BESIDE),
            (375.0, MAP_ALONE, PLOT_ALONE),
        ] {
            let mut harness = narrow(1180.0, 820.0);
            harness.state_mut().settings.show_map = false;
            opens_on(&mut harness, DemoSet::Fleet);
            // neither the map brought up nor the fields put away say that
            // the map is not to be in front
            view(&mut harness, "Map");
            view(&mut harness, "Side panel");
            assert_eq!(demo_panes(&harness), MAP_BESIDE, "{width}");
            window(&mut harness, width, 1180.0);
            assert_eq!(demo_panes(&harness), first, "{width}");

            window(&mut harness, 1180.0, 820.0);
            view(&mut harness, "Side panel");
            view(&mut harness, "Map");
            assert_eq!(demo_panes(&harness), FIELDS_BESIDE, "{width}");
            window(&mut harness, width, 1180.0);
            assert_eq!(demo_panes(&harness), away, "{width}");
        }
    }

    #[test]
    fn a_map_put_away_on_a_phone_held_sideways_stays_away_upright() {
        let turned = |harness: &mut Harness<'_, AftermissionApp>, width: f32, height: f32| {
            window(harness, width, height);
            demo_panes(harness)
        };
        let mut harness = narrow(844.0, 390.0);
        opens_on(&mut harness, DemoSet::Fleet);
        press(&mut harness, "Map");
        assert_eq!(demo_panes(&harness), PLOT_ALONE);
        assert_eq!(turned(&mut harness, 390.0, 740.0), PLOT_ALONE);
        assert_eq!(turned(&mut harness, 844.0, 390.0), PLOT_ALONE);

        // the fields in its place say nothing about the map upright
        opens_on(&mut harness, DemoSet::Fleet);
        press(&mut harness, FIELDS_LABEL);
        assert_eq!(demo_panes(&harness), FIELDS_BESIDE);
        assert_eq!(turned(&mut harness, 390.0, 740.0), MAP_ALONE);

        // upright, Map is the way to the plot, which has room beside the
        // map once the phone is turned
        opens_on(&mut harness, DemoSet::Fleet);
        press(&mut harness, "Map");
        assert_eq!(demo_panes(&harness), PLOT_ALONE);
        assert_eq!(turned(&mut harness, 844.0, 390.0), MAP_BESIDE);
    }

    /// `opened` with two series on the plot.
    fn plotted(dir: &Path) -> AftermissionApp {
        let mut app = opened(dir);
        for field in ["Roll", "Pitch"] {
            app.toggle_series(crate::model::SeriesKey {
                type_name: "ATT".into(),
                field: field.into(),
                instance: None,
            });
        }
        app
    }

    #[test]
    fn the_plot_stays_off_the_panels_under_it() {
        let dir = tempfile::tempdir().unwrap();
        for (platform, width, height) in [
            (Platform::Browser, 667.0, 331.0),
            (Platform::Browser, 740.0, 340.0),
            (Platform::Browser, 844.0, 390.0),
            (Platform::Browser, 1280.0, 400.0),
            (Platform::Browser, 375.0, 553.0),
            (Platform::Desktop, 1280.0, 480.0),
            (Platform::Desktop, 1280.0, 800.0),
        ] {
            let mut harness = Harness::builder().build_ui_state(
                move |ui, app: &mut AftermissionApp| app.show_on(platform, ui),
                plotted(dir.path()),
            );
            // before a seek and after, whose values take a line or two, and
            // with an error over it
            for (seek, error) in [(None, false), (Some(2.1), false), (Some(2.1), true)] {
                let app = harness.state_mut();
                if let Some(time) = seek {
                    app.plot.seek(time);
                }
                app.error = error.then(|| "notes.txt holds no dataflash records.".into());
                window(&mut harness, width, height);
                let plot = PlotPanel::frame(&harness.ctx);
                // the values' line is over the transport, once there is one
                let mut under = panel_rect(&harness, "transport").top();
                if seek.is_some() || harness.query_by_label_contains("right-drag").is_some() {
                    under = under.min(panel_rect(&harness, "plot_readout").top());
                }
                let what = format!("{platform:?} {width}x{height} {seek:?} {error}: {plot:?}");
                assert!(plot.bottom() <= under, "{what} over {under}");
                assert!(plot.height() > 20.0, "{what}");
            }
        }
    }

    /// The demo `set` as a browser shows it, with nothing on the plot.
    fn demo_in_browser<'a>(set: DemoSet) -> Harness<'a, AftermissionApp> {
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.open_demo(set, &ctx);
        wait(&mut app, &ctx);
        app.plot.clear();
        in_browser(app)
    }

    /// How far down the texts drawn that `wanted` picks reach.
    fn lowest_text(
        harness: &Harness<'_, AftermissionApp>,
        wanted: impl Fn(&str) -> bool,
    ) -> Option<f32> {
        let shapes = &harness.output().shapes;
        shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if wanted(text.galley.text()) => {
                    let seen = clipped.clip_rect.intersect(text.visual_bounding_rect());
                    seen.is_positive().then_some(seen.bottom())
                }
                _ => None,
            })
            .max_by(f32::total_cmp)
    }

    #[test]
    fn many_series_of_two_logs_leave_the_playback_bar_and_the_plot_their_room() {
        // the least height with the events under the plot, and one less:
        // the app reads the height with kittest's frame
        let cutoff = SHORT_HEIGHT - 2.0 * KITTEST_MARGIN;
        let mut harness = demo_in_browser(DemoSet::Pair);
        let start = *harness.state().log().unwrap().time_range().unwrap().start();
        let fields = [
            ("ATT", "Roll"),
            ("ATT", "DesRoll"),
            ("ATT", "Pitch"),
            ("ATT", "DesPitch"),
            ("ATT", "Yaw"),
            ("ATT", "DesYaw"),
            ("RATE", "R"),
            ("RATE", "RDes"),
        ];
        for (type_name, field) in fields {
            harness.state_mut().toggle_series(crate::model::SeriesKey {
                type_name: type_name.into(),
                field: field.into(),
                instance: None,
            });
            harness.state_mut().plot.seek(start + 100.0);
            let series = harness.state().plot.selected.len();
            for (width, height, taken) in [
                (667.0, 331.0, Height::Short),
                (740.0, 340.0, Height::Short),
                // with no room for the mode names, and none for the series
                (568.0, 300.0, Height::Short),
                (568.0, 180.0, Height::Short),
                (740.0, cutoff - 1.0, Height::Short),
                (740.0, cutoff, Height::Tall),
                (375.0, 553.0, Height::Tall),
            ] {
                window(&mut harness, width, height);
                // the values' panel takes a frame to fit what it holds
                harness.run_steps(2);
                let what = format!("{series} series at {width}x{height}");
                assert_eq!(harness.state().height, taken, "{what}");
                let bar = panel_rect(&harness, "transport").top();
                // the chips over the plot, its legend and the values
                let named = |text: &str| text.contains("ATT.") || text.contains("RATE.");
                let lowest = lowest_text(&harness, named).expect(&what);
                assert!(lowest <= bar + 0.5, "{what}: {lowest} {bar}");
                if lowest_text(&harness, |text| text.contains(" = ")).is_none() {
                    assert!(width < 600.0 && height <= 300.0, "{what}: no values");
                    continue;
                }
                let readout = panel_rect(&harness, "plot_readout");
                assert!(readout.bottom() <= bar + 0.5, "{what}: {readout:?} {bar}");
                let is_mode = |text: &str| ["Stabilize", "Auto", "RTL"].contains(&text);
                let modes = lowest_text(&harness, is_mode);
                assert!(
                    modes.is_none_or(|y| y <= readout.top() + 0.5),
                    "{what}: {modes:?} {readout:?}"
                );
                let legend = lowest_text(&harness, |text| text.ends_with(" (B)"));
                assert!(
                    legend.is_none_or(|y| y <= readout.top() + 0.5),
                    "{what}: {legend:?} {readout:?}"
                );
                if series <= 4 && width > 700.0 {
                    let plot = PlotPanel::frame(&harness.ctx);
                    let seen = plot.bottom().min(readout.top()) - plot.top();
                    assert!(seen >= 75.0, "{what}: {seen}");
                }
            }
        }
    }

    #[test]
    fn values_past_their_room_scroll() {
        let mut harness = demo_in_browser(DemoSet::Pair);
        for field in ["Roll", "DesRoll", "Pitch", "DesPitch"] {
            harness.state_mut().toggle_series(crate::model::SeriesKey {
                type_name: "ATT".into(),
                field: field.into(),
                instance: None,
            });
        }
        harness.state_mut().plot.seek(100.0);
        window(&mut harness, 740.0, 340.0);
        harness.run_steps(2);
        let last = |text: &str| text.starts_with("ATT.DesPitch") && text.contains(" = ");
        assert!(lowest_text(&harness, last).is_none(), "out of sight");
        let over = panel_rect(&harness, "plot_readout").center();
        harness.hover_at(over);
        harness.run();
        wheel(&mut harness, -400.0);
        assert!(lowest_text(&harness, last).is_some(), "scrolled to");
        wheel(&mut harness, 400.0);
        assert!(lowest_text(&harness, last).is_none(), "and back");

        // a finger's swipe, begun on a value, as there is little else
        let touch = |phase, pos| egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(0),
            phase,
            pos,
            force: None,
        };
        harness.event(touch(egui::TouchPhase::Start, over));
        harness.drag_at(over);
        harness.run();
        let to = over - egui::vec2(0.0, 200.0);
        for step in 1..=5u8 {
            let at = over.lerp(to, f32::from(step) / 5.0);
            harness.event(touch(egui::TouchPhase::Move, at));
            harness.hover_at(at);
            harness.run();
        }
        harness.event(touch(egui::TouchPhase::End, to));
        harness.drop_at(to);
        harness.event(egui::Event::PointerGone);
        harness.run();
        assert!(lowest_text(&harness, last).is_some(), "swiped to");
    }

    #[test]
    fn the_events_back_in_sight_show_where_playback_got_to() {
        let mut harness = demo_in_browser(DemoSet::One);
        window(&mut harness, 740.0, 340.0);
        let range = harness.state().log().unwrap().time_range().unwrap();
        let (start, end) = (*range.start(), *range.end());
        // the row the playhead has passed last, among those on screen
        let current = |harness: &Harness<'_, AftermissionApp>| {
            let app = harness.state();
            let time = app.plot.playhead().unwrap();
            let shown = |e: &&crate::model::Event| {
                e.time <= time && e.kind != crate::model::EventKind::Param
            };
            let event = app.log().unwrap().events.iter().rfind(shown).unwrap();
            let bar = panel_rect(harness, "transport");
            let is_tall = app.height == Height::Tall;
            lowest_text(harness, |text| text.ends_with(event.text.as_str()))
                .is_some_and(|y| (y > bar.bottom()) == is_tall)
        };
        let first = "ArduCopter V4.7.0";

        // played while the plot had the window, and paused
        harness.state_mut().plot.play_to(end - 60.0);
        harness.run();
        press(&mut harness, EVENTS_LABEL);
        assert!(current(&harness));
        assert!(harness.query_by_label_contains(first).is_none());

        // turned upright, and back after more of the log
        window(&mut harness, 740.0, 700.0);
        assert!(current(&harness));
        harness.state_mut().plot.play_to(start + 1.0);
        harness.run();
        window(&mut harness, 740.0, 340.0);
        assert!(current(&harness));

        // scrolled by hand, the list keeps its place while the plot has a
        // turn in which nothing moves
        press_first(&mut harness, EVENTS_LABEL);
        harness.state_mut().plot.play_to(end - 60.0);
        harness.run();
        press(&mut harness, EVENTS_LABEL);
        assert!(current(&harness));
        let list = harness.get_by_label("Follow").rect().center() - egui::vec2(0.0, 100.0);
        harness.hover_at(list);
        harness.run();
        wheel(&mut harness, 4000.0);
        assert!(harness.query_by_label_contains(first).is_some());
        press_first(&mut harness, EVENTS_LABEL);
        press(&mut harness, EVENTS_LABEL);
        assert!(harness.query_by_label_contains(first).is_some());
    }

    #[test]
    fn a_button_with_the_focus_does_not_hold_the_layout() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(plotted(dir.path()));
        window(&mut harness, 740.0, 700.0);
        harness.key_press(egui::Key::Tab);
        harness.run();
        assert!(harness.ctx.egui_wants_keyboard_input(), "on a button");
        window(&mut harness, 740.0, 340.0);
        assert_eq!(harness.state().height, Height::Short);
    }

    #[test]
    fn a_status_the_menu_row_has_no_room_for_goes_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(plotted(dir.path()));
        window(&mut harness, 560.0, 360.0);
        for (text, below) in [
            ("Still busy", false),
            ("Wrote 12,345 rows to flight-2026-12-23-ATT.csv", true),
        ] {
            harness.state_mut().notice = Some(Notice {
                text: text.into(),
                error: false,
            });
            harness.run();
            let menu = harness.get_by_label("File").rect();
            let notice = harness.get_by_label(text).rect();
            assert_eq!(notice.top() >= menu.bottom(), below, "{text}");
            assert!(notice.right() <= KITTEST_MARGIN + 560.0, "{notice:?}");
        }
    }

    #[test]
    fn the_mouse_hint_gives_a_short_plot_its_room() {
        let dir = tempfile::tempdir().unwrap();
        let app = plotted(dir.path());
        let mut harness =
            Harness::builder().build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
        for (height, hint) in [(385.0, false), (400.0, false), (800.0, true)] {
            window(&mut harness, 1000.0, height);
            let shown = harness.query_by_label_contains("right-drag").is_some();
            assert_eq!(shown, hint, "{height}");
            let plot = PlotPanel::frame(&harness.ctx);
            let under = panel_rect(&harness, "transport").top();
            assert!(plot.bottom() <= under, "{height}: {plot:?} over {under}");
            assert!(plot.height() > 20.0, "{height}: {plot:?}");
        }
    }

    #[test]
    fn the_mouse_hint_shows_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        for (platform, width) in [
            (Platform::Desktop, 1000.0),
            (Platform::Desktop, 1280.0),
            (Platform::Browser, 560.0),
            (Platform::Browser, 1280.0),
        ] {
            let mut harness = Harness::builder().build_ui_state(
                move |ui, app: &mut AftermissionApp| app.show_on(platform, ui),
                plotted(dir.path()),
            );
            let mut shown = 0;
            for height in (400..=600u16).step_by(10).map(f32::from) {
                window(&mut harness, width, height);
                harness.run_steps(2);
                let hint = harness.output().shapes.iter().find_map(|clipped| {
                    let egui::Shape::Text(text) = &clipped.shape else {
                        return None;
                    };
                    let is_hint = text.galley.text().contains("right-drag");
                    is_hint.then(|| (text.visual_bounding_rect(), clipped.clip_rect))
                });
                // the app reads the height with kittest's frame
                let read = height + 2.0 * KITTEST_MARGIN;
                let what = format!("{platform:?} {width}x{height}");
                if platform == Platform::Browser {
                    assert_eq!(hint.is_some(), read >= HINT_HEIGHT, "{what}");
                }
                if let Some((text, clip)) = hint {
                    shown += 1;
                    assert!(
                        text.bottom() <= clip.bottom() + 0.5,
                        "{what}: {text:?} {clip:?}"
                    );
                }
            }
            assert!(shown > 0, "{platform:?} {width}");
        }
    }

    #[test]
    fn a_plot_with_no_room_left_is_cut_off_at_the_panels_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let app = plotted(dir.path());
        let mut harness =
            Harness::builder().build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
        window(&mut harness, 1280.0, 480.0);
        drag_bottom_panel(&mut harness, -400.0);
        let plot = PlotPanel::frame(&harness.ctx);
        let under = panel_rect(&harness, "transport").top();
        assert!(plot.bottom() > under, "no room for it: {plot:?} {under}");
        harness.ctx.viewport(|v| {
            for (_, widgets) in v.prev_pass.widgets.layers() {
                for w in widgets.iter().filter(|w| w.rect.contains_rect(plot)) {
                    if w.sense.senses_click() {
                        assert!(w.interact_rect.bottom() <= under, "{w:?}");
                    }
                }
            }
        });
    }

    #[test]
    fn in_a_short_window_the_events_take_turns_with_the_plot() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = plotted(dir.path());
        // events the person keeps off are shown for a look, and stay off
        app.settings.show_bottom = false;
        let mut harness = in_browser(app);
        // the fields, the map, the plot's series and the events
        let shows = |harness: &Harness<'_, AftermissionApp>| {
            let has = |label: &str| harness.query_all_by_label_contains(label).count() > 0;
            let plot = has("Remove") || has("ATT.Roll");
            (has("ATT ("), has("Track from"), plot, has("Vehicle events"))
        };
        for width in [740.0, 1280.0] {
            window(&mut harness, width, 360.0);
            let map = width > 1000.0;
            assert_eq!(shows(&harness), (true, map, true, false), "{width}");
            assert!(harness.query_by_label_contains("right-drag").is_none());
            // with room for the others only this one has a button
            let fields = harness.query_by_label(FIELDS_LABEL).is_some();
            assert_eq!(fields, !map, "{width}");
            press(&mut harness, EVENTS_LABEL);
            assert_eq!(shows(&harness), (true, map, false, true), "{width}");
            press_first(&mut harness, EVENTS_LABEL);
            assert_eq!(shows(&harness), (true, map, true, false), "{width}");
        }
        assert!(!harness.state().settings.show_bottom);

        // in the narrowest the events are one more that has the window
        window(&mut harness, 540.0, 360.0);
        for (label, shown) in [
            (EVENTS_LABEL, (false, false, false, true)),
            ("Map", (false, true, false, false)),
            (EVENTS_LABEL, (false, false, false, true)),
            (FIELDS_LABEL, (true, false, false, false)),
            (FIELDS_LABEL, (false, false, true, false)),
        ] {
            press(&mut harness, label);
            assert_eq!(shows(&harness), shown, "{label}");
        }

        // in a taller one the settings have their say, with no button
        harness.state_mut().settings.show_bottom = true;
        window(&mut harness, 740.0, 700.0);
        assert_eq!(shows(&harness), (true, false, true, true));
        assert_eq!(harness.get_all_by_label(EVENTS_LABEL).count(), 1, "the tab");
        harness.get_by_label_contains("right-drag");
    }

    #[test]
    fn beside_the_fields_the_events_in_the_plots_place_keep_their_filter() {
        let mut harness = demo_in_browser(DemoSet::Pair);
        for tab in [BottomTab::Events, BottomTab::Parameters] {
            harness.state_mut().settings.bottom_tab = tab;
            harness.state_mut().turn = Turn::Events;
            for width in [568.0, 667.0, 740.0, 844.0] {
                window(&mut harness, width, 340.0);
                let bar = panel_rect(&harness, "transport");
                // the fields' own filter is to the left of these
                let filter = harness
                    .get_all_by_role(egui::accesskit::Role::TextInput)
                    .map(|node| node.rect())
                    .max_by(|a, b| a.left().total_cmp(&b.left()))
                    .unwrap();
                let what = format!("{tab:?} {width}: {filter:?} {bar:?}");
                assert!(filter.left() >= bar.left(), "{what}");
                assert!(filter.right() <= KITTEST_MARGIN + width, "{what}");
                assert!(
                    bar.top() - filter.bottom() > 40.0,
                    "a list under it, {what}"
                );
            }
        }
    }

    #[test]
    fn a_seek_from_the_events_in_a_short_window_shows_on_the_plot_after() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(plotted(dir.path()));
        window(&mut harness, 740.0, 360.0);
        press(&mut harness, EVENTS_LABEL);
        let log = harness.state().log().unwrap();
        let start = *log.time_range().unwrap().start();
        let late = |e: &&crate::model::Event| {
            e.time > start + 0.1 && e.kind != crate::model::EventKind::Param
        };
        let event = log.events.iter().rfind(late).unwrap().clone();
        // the plot shows less than the way there
        press_first(&mut harness, EVENTS_LABEL);
        PlotPanel::zoom_to(&harness.ctx, start..=start + 0.05);
        harness.run();
        press(&mut harness, EVENTS_LABEL);
        let row = harness.get_by_label_contains(&event.text).rect().center();
        click_at(&mut harness, row);
        assert_eq!(harness.state().plot.playhead(), Some(event.time));
        press_first(&mut harness, EVENTS_LABEL);
        let view = harness.state().plot.zoomed_range(&harness.ctx).unwrap();
        assert!(view.contains(&event.time), "{view:?} {}", event.time);
    }

    #[test]
    fn a_phones_keyboard_leaves_the_field_it_is_for() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(plotted(dir.path()));
        window(&mut harness, 375.0, 700.0);
        let filter = harness
            .get_all_by_role(egui::accesskit::Role::TextInput)
            .next()
            .unwrap()
            .rect()
            .center();
        click_at(&mut harness, filter);
        // the page made shorter by the keyboard, and no longer
        window(&mut harness, 375.0, 400.0);
        assert_eq!(harness.state().height, Height::Tall);
        assert!(harness.ctx.text_edit_focused(), "still typing");
        window(&mut harness, 375.0, 700.0);
        harness.ctx.memory_mut(egui::Memory::stop_text_input);
        harness.run();
        window(&mut harness, 375.0, 400.0);
        assert_eq!(harness.state().height, Height::Short, "for good");
    }

    #[test]
    fn only_a_browsers_window_is_a_short_one() {
        for (height, browser) in [
            (360.0, Height::Short),
            (SHORT_HEIGHT - 1.0, Height::Short),
            (SHORT_HEIGHT, Height::Tall),
        ] {
            assert_eq!(Height::of(Platform::Browser, height), browser, "{height}");
            assert_eq!(Height::of(Platform::Desktop, height), Height::Tall);
        }
    }

    #[test]
    fn a_long_press_shows_the_whole_of_an_event_cut_off_on_a_phone() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(opened(dir.path()));
        window(&mut harness, 375.0, 700.0);
        let text = harness.state().log().unwrap().events[0].text.clone();
        let row = harness.get_by_label_contains(&text).rect();
        assert!(harness.query_by_label(&text).is_none(), "the row has more");
        let line = harness.ctx.global_style().spacing.interact_size.y;
        assert!(row.height() < 1.5 * line, "one line, not wrapped: {row:?}");
        let touch = |phase| egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(0),
            phase,
            pos: row.center(),
            force: None,
        };
        harness.event(touch(egui::TouchPhase::Start));
        harness.drag_at(row.center());
        harness.run_steps(8);
        assert!(harness.query_by_label(&text).is_some());
        // lifted past the time a click may take, the finger seeks nowhere
        harness.event(touch(egui::TouchPhase::End));
        harness.drop_at(row.center());
        harness.run();
        assert!(harness.state().plot.playhead().is_none(), "no seek");
    }

    #[test]
    fn the_panes_follow_the_window_as_it_is_resized() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(opened(dir.path()));
        // a phone on its side, turned upright: the plot, not the fields
        window(&mut harness, 812.0, 700.0);
        assert_eq!(panes(&harness), (true, false, true));
        window(&mut harness, 375.0, 700.0);
        assert_eq!(panes(&harness), (false, false, true));
        // widened, the window shows what the settings say, with no buttons
        press(&mut harness, "Map");
        window(&mut harness, 1280.0, 700.0);
        assert_eq!(panes(&harness), (true, true, true));
        assert!(harness.query_by_label(FIELDS_LABEL).is_none());
    }

    #[test]
    fn a_pane_beside_the_plot_leaves_it_room() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = opened(dir.path());
        app.settings.time_axis = TimeAxis::Utc;
        let mut harness = in_browser(app);
        // the map drawn at its own width first, wider than it may be at 560
        for width in [900.0, 560.0] {
            window(&mut harness, width, 700.0);
            if !panes(&harness).1 {
                press(&mut harness, "Map");
            }
            assert_eq!(panes(&harness), (false, true, true));
            let window = harness.ctx.content_rect();
            let map = harness.get_by_label_contains("Track from").rect();
            assert!(map.left() - window.left() >= PLOT_WIDTH, "{map:?}");
            let follow = harness.get_by_label("Follow").rect();
            assert!(follow.right() < map.left(), "{follow:?}");
        }
        press(&mut harness, "Map");
        assert_eq!(panes(&harness), (false, false, true));
        let settings = &harness.state().settings;
        assert!(settings.side_panel && settings.show_map);
    }

    #[test]
    fn the_panels_under_the_plot_end_at_the_map() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(opened(dir.path()));
        window(&mut harness, 700.0, 700.0);
        press(&mut harness, "Map");
        let map = harness.get_by_label_contains("Track from").rect();
        let mut lines = 0;
        for clipped in &harness.output().shapes {
            // the lines across the plot's column, under the menu's
            if let egui::Shape::LineSegment {
                points: [from, to], ..
            } = &clipped.shape
                && (from.y - to.y).abs() < 0.1
                && from.y > map.bottom()
                && from.x < PLOT_WIDTH / 2.0
                && to.x > PLOT_WIDTH
            {
                lines += 1;
                let end = to.x.min(clipped.clip_rect.right());
                assert!(end <= map.left(), "{from:?} to {end}");
            }
        }
        assert!(lines >= 2, "the transport's and the events' edges");
        // and neither edge is there to drag on the map
        harness.ctx.viewport(|v| {
            for (_, widgets) in v.prev_pass.widgets.layers() {
                for w in widgets
                    .iter()
                    .filter(|w| w.sense.senses_drag() && w.rect.left() < PLOT_WIDTH)
                {
                    assert!(w.interact_rect.right() <= map.left(), "{w:?}");
                }
            }
        });
    }

    #[test]
    fn a_narrow_window_leaves_a_wide_one_its_panels() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(opened(dir.path()));
        let layout = |harness: &Harness<'_, AftermissionApp>| {
            let rect = |label| harness.get_by_label_contains(label).rect();
            (rect("Track from").left(), rect("IMU (").top())
        };
        window(&mut harness, 1280.0, 700.0);
        harness.get_by_label_contains("ERR (").click();
        harness.run();
        let wide = layout(&harness);
        window(&mut harness, 560.0, 700.0);
        press(&mut harness, "Map");
        press(&mut harness, FIELDS_LABEL);
        let unfolded = harness.get_by_label_contains("IMU (").rect().top();
        harness.get_by_label_contains("ERR (").click();
        harness.run();
        let folded = harness.get_by_label_contains("IMU (").rect().top();
        assert!(folded < unfolded, "ERR came unfolded");
        harness.get_by_label_contains("ERR (").click();
        harness.run();
        window(&mut harness, 1280.0, 700.0);
        assert_eq!(layout(&harness), wide);
    }

    #[test]
    fn a_plot_back_from_the_map_shows_where_playback_got_to() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(opened(dir.path()));
        window(&mut harness, 375.0, 700.0);
        let key = crate::model::SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        };
        harness.state_mut().toggle_series(key);
        harness.run();
        let range = harness.state().log().unwrap().time_range().unwrap();
        let (start, end) = (*range.start(), *range.end());
        let tenth = (end - start) / 10.0;
        PlotPanel::zoom_to(&harness.ctx, start..=start + tenth);
        harness.run();
        let view = |harness: &Harness<'_, AftermissionApp>| {
            harness.state().plot.zoomed_range(&harness.ctx).unwrap()
        };
        // a look at the map leaves the view alone
        harness.state_mut().plot.play_to(end - tenth);
        harness.run();
        press(&mut harness, "Map");
        press(&mut harness, "Map");
        assert!(view(&harness).contains(&start));
        // played on behind the map and paused in the same frame, the view
        // goes where the playhead got to
        press(&mut harness, "Map");
        harness.state_mut().plot.play_to(end);
        harness.run();
        press(&mut harness, "Map");
        assert!(view(&harness).contains(&end));
    }

    #[test]
    fn the_status_shows_beside_the_buttons_or_under_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut harness = in_browser(opened(dir.path()));
        for (width, below) in [(375.0, true), (700.0, false), (1280.0, false)] {
            harness.state_mut().notice = None;
            window(&mut harness, width, 700.0);
            // the first line under the menu, beside the plot
            let top = |harness: &Harness<'_, AftermissionApp>| {
                (!below).then(|| harness.get_by_label("flight.bin").rect())
            };
            let before = top(&harness);
            harness.state_mut().notice = Some(Notice {
                text: "Still busy".into(),
                error: false,
            });
            harness.run();
            let menu = harness.get_by_label("File").rect();
            let notice = harness.get_by_label("Still busy").rect();
            assert!(harness.ctx.content_rect().contains_rect(notice));
            assert_eq!(notice.top() >= menu.bottom(), below, "{width}");
            assert_eq!(top(&harness), before, "nothing moved at {width}");
        }
    }

    #[test]
    fn a_file_that_is_not_a_log_leaves_what_is_on_screen() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let [flight, baseline, wrong] =
            ["flight.bin", "baseline.bin", "notes.txt"].map(|name| dir.path().join(name));
        std::fs::write(&baseline, crate::model::testlog::bytes()).unwrap();
        std::fs::write(&wrong, b"not a log").unwrap();
        let says = "notes.txt holds no dataflash records. Aftermission opens ArduPilot \
                    dataflash logs (.bin).";
        let b_says = format!("C: {says}");

        // with nothing open, the start screen says so
        let mut app = AftermissionApp::default();
        app.open_paths(vec![wrong.clone()], &ctx);
        wait(&mut app, &ctx);
        assert!(app.log().is_none() && app.settings.recent.is_empty());
        with_ui(&mut app, |harness| {
            harness.get_by_label(says);
            harness.get_by_label(TAGLINE);
        });

        let mut app = opened(dir.path());
        compare(&mut app, &baseline);
        let roll = crate::model::SeriesKey {
            type_name: "ATT".into(),
            field: "Roll".into(),
            instance: None,
        };
        app.toggle_series(roll.clone());
        app.plot.seek(1.0);
        let recent = app.settings.recent.clone();
        let unchanged = |app: &AftermissionApp| {
            assert_eq!(app.log().unwrap().name, "flight.bin");
            assert_eq!(app.log_b().unwrap().name, "baseline.bin");
            assert!(app.plot().is_selected(&roll));
            assert_eq!(app.plot().playhead(), Some(1.0));
            assert_eq!(app.settings.recent, recent);
        };
        // as A, as both of a pair, and beside the two open, as C
        app.open_paths(vec![wrong.clone()], &ctx);
        wait(&mut app, &ctx);
        unchanged(&app);
        assert_eq!(app.error_text(), Some(says));
        app.open_paths(vec![wrong.clone(), wrong.clone()], &ctx);
        wait(&mut app, &ctx);
        unchanged(&app);
        assert_eq!(
            app.error,
            Some(format!("None of 2 opened. {says} {says}").into())
        );
        compare(&mut app, &wrong);
        unchanged(&app);
        assert_eq!(app.error_text(), Some(b_says.as_str()));

        // said once, right of the side panel or with that hidden, so a
        // scrolled panel does not take it out of sight; a long line wraps
        let long = format!("{b_says} ").repeat(6);
        for (side_panel, error) in [(true, &b_says), (false, &b_says), (true, &long)] {
            app.settings.side_panel = side_panel;
            app.error = Some(error.clone().into());
            with_ui(&mut app, |harness| {
                let line = harness.get_by_label(error.as_str()).rect();
                assert!(harness.ctx.content_rect().contains_rect(line), "{line:?}");
                if side_panel {
                    let list = harness.get_by_label_contains("ATT (").rect();
                    assert!(line.left() > list.right(), "{line:?} {list:?}");
                }
            });
        }
        // the button before it dismisses it and leaves the logs
        with_ui(&mut app, |harness| {
            let line = harness.get_by_label(long.as_str()).rect();
            let button = harness
                .get_all_by_label("\u{d7}")
                .find(|button| button.rect().y_range().intersects(line.y_range()))
                .expect("a button on the line");
            button.click();
            harness.run();
            assert!(harness.query_by_label(long.as_str()).is_none());
        });
        assert!(app.error.is_none());
        unchanged(&app);

        // as one of a pair, the first or the second: the other opens alone
        for pair in [[&wrong, &flight], [&flight, &wrong]] {
            compare(&mut app, &baseline);
            app.open_paths(pair.map(PathBuf::clone).to_vec(), &ctx);
            wait(&mut app, &ctx);
            assert_eq!(app.log().unwrap().name, "flight.bin");
            assert!(app.log_b().is_none());
            assert_eq!(
                app.error,
                Some(format!("1 of 2 opened. Not opened: {says}").into())
            );
        }
    }

    /// The README's pictures, rendered from the demo log by the real UI.
    /// Ignored in the ordinary run since it needs a GPU and writes files:
    /// `cargo test --release -p aftermission -- --ignored hero_shots`
    /// writes them to `assets/hero/`, or to `$HERO_DIR`. One harness serves
    /// every shot: a texture belongs to the context that made it. The
    /// map's tiles are on here and in [`hero_shot_fleet`], so the two need
    /// the network; the few dozen tiles go through the app's tile cache,
    /// with its user agent, as the app's own would.
    #[test]
    #[ignore = "renders the README pictures; run on demand"]
    fn hero_shots() {
        let out = hero_dir();
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.time_axis = TimeAxis::Utc;
        app.open_demo(DemoSet::One, &ctx);
        wait(&mut app, &ctx);
        // the shots pick their own series
        app.plot.clear();
        let fault = event_time(&app, "GPS: unhealthy");
        let speed_change = event_time(&app, "WP_SPD 8 -> 10");
        let turn = event_time(&app, "Mission: 4 WP");
        // the events list's scroll animates over a few frames
        let mut harness = Harness::builder()
            .with_pixels_per_point(1.0)
            .with_max_steps(60)
            .wgpu()
            .build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
        window(&mut harness, 1440.0, 900.0);
        // the side panel dragged a third narrower, for the plot's sake
        let wide = panel_rect(&harness, "side_panel").width();
        drag_side_panel(&mut harness, -wide / 3.0);
        let narrow = panel_rect(&harness, "side_panel").width();
        assert!(
            (narrow - wide * 2.0 / 3.0).abs() < 1.0,
            "{wide} to {narrow}"
        );

        // The whole window at the GPS fault: roll against desired roll on
        // the left axis, altitude on the right, picked in the tree as a
        // user does.
        harness.get_by_label_contains("ATT (").click();
        harness.run();
        harness.get_by_label("Roll (deg)").click();
        harness.get_by_label("DesRoll (deg)").click();
        harness.run();
        harness.get_by_label_contains("CTUN (").click();
        harness.run();
        harness.get_by_label("Alt (m)").click();
        harness.run();
        harness.get_all_by_label("L").nth(2).unwrap().click();
        harness.run();
        // The seeks of two clicks on the map: past the fault, which scrolls
        // the events list down to its resolution, then on the fault, which
        // the list already shows.
        harness.state_mut().plot.seek(fault + 2.5);
        harness.run();
        harness.state_mut().plot.seek(fault + 0.5);
        harness.run();
        harness.get_by_label_contains("GPS: resolved");
        shoot(&mut harness, &out, "overview");

        // The speed over the flight above the parameter table filtered to
        // WP_, the speed parameter unfolded to its history and its change
        // clicked, the side panel folded away and the table dragged taller.
        harness.get_by_label_contains("ATT (").click();
        harness.get_by_label_contains("CTUN (").click();
        harness.run();
        harness.state_mut().plot.clear();
        harness.get_by_label_contains("GPS (").click();
        harness.run();
        click_in_tree(&mut harness, "Spd (m/s)");
        assert_eq!(harness.state().plot().showing().count(), 1);
        harness.state_mut().settings.side_panel = false;
        harness.run();
        harness.get_by_label("Parameters").click();
        harness.run();
        harness.state_mut().params_mut().set_filter("WP_");
        harness.run();
        harness.get_by_label("\u{25b8} WP_SPD").click();
        harness.run();
        drag_bottom_panel(&mut harness, -120.0);
        harness.get_by_label_contains("14:34:10").click();
        harness.run();
        let cursor = harness.state().plot().cursor.unwrap();
        assert!((cursor - speed_change).abs() < 1e-6, "{cursor}");
        shoot(&mut harness, &out, "parameters");

        // The plot alone, zoomed on a turn of the survey: roll against
        // desired roll with the legend and the readout.
        harness.state_mut().plot.clear();
        harness.state_mut().settings.side_panel = true;
        harness.run();
        // GPS folds again and ATT unfolds
        for label in ["GPS (", "ATT (", "Roll (deg)", "DesRoll (deg)"] {
            click_in_tree(&mut harness, label);
        }
        assert_eq!(harness.state().plot().showing().count(), 2);
        let settings = &mut harness.state_mut().settings;
        settings.side_panel = false;
        settings.show_map = false;
        settings.show_bottom = false;
        window(&mut harness, 1440.0, 720.0);
        PlotPanel::zoom_to(&harness.ctx, turn - 8.0..=turn + 16.0);
        // the pointer, last on the panel's edge, would move the cursor
        harness.event(egui::Event::PointerGone);
        harness.state_mut().plot.seek(turn + 2.0);
        harness.run();
        shoot(&mut harness, &out, "survey-turn");
    }

    /// The README's picture of two logs compared, rendered from the demo
    /// pair by the real UI, as [`hero_shots`] renders the others and into
    /// the same folder: the pitch of both flights lined up at arming, B's
    /// stronger wind leaning it further on the legs, over the five
    /// parameters that differ. The map stays closed, so nothing is
    /// downloaded:
    /// `cargo test --release -p aftermission -- --ignored hero_shot_compare`
    #[test]
    #[ignore = "renders a README picture; run on demand"]
    fn hero_shot_compare() {
        use crate::model::{SeriesKey, nearest_in_reach};

        let out = hero_dir();
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        let settings = &mut app.settings;
        settings.time_axis = TimeAxis::Utc;
        settings.online_tiles = false;
        settings.side_panel = false;
        settings.show_map = false;
        settings.bottom_tab = BottomTab::Parameters;
        app.open_demo(DemoSet::Pair, &ctx);
        wait(&mut app, &ctx);
        // the shot picks its own series
        app.plot.clear();
        let pitch = SeriesKey {
            type_name: "ATT".into(),
            field: "Pitch".into(),
            instance: None,
        };
        app.toggle_series(pitch.clone());
        app.params_mut().show_differences();
        // a moment on a leg flown east by both, each leaning into the wind
        let (a, b) = (app.log().unwrap(), app.log_b().unwrap());
        let (a_pitch, b_pitch) = (a.series(&pitch).unwrap(), b.series(&pitch).unwrap());
        let offset = app.others.compared().unwrap().offset();
        let moment = a_pitch
            .xs
            .iter()
            .zip(&a_pitch.ys)
            .find(|&(&x, &y)| {
                x > 150.0
                    && y > 6.0
                    && nearest_in_reach(&b_pitch.xs, x, offset, None)
                        .is_some_and(|i| b_pitch.ys[i] > 9.0)
            })
            .map(|(&x, _)| x)
            .expect("the flights share an eastbound leg");
        let mut harness = Harness::builder()
            .with_pixels_per_point(1.0)
            .with_max_steps(60)
            .wgpu()
            .build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
        window(&mut harness, 1440.0, 900.0);
        drag_bottom_panel(&mut harness, -60.0);
        PlotPanel::zoom_to(&harness.ctx, moment - 90.0..=moment + 90.0);
        harness.event(egui::Event::PointerGone);
        harness.state_mut().plot.seek(moment);
        harness.run();
        harness.get_by_label("5 differ");
        harness.get_by_label_contains("LOG_BITMASK");
        shoot(&mut harness, &out, "compare");
    }

    /// The README's picture of the demo fleet, as [`hero_shots`] renders
    /// the others and into the same folder, the map's tiles included: the
    /// window as the fleet opens in it, 20 seconds after the first vehicle
    /// turned back, with all six in the air:
    /// `cargo test --release -p aftermission -- --ignored hero_shot_fleet`
    #[test]
    #[ignore = "renders a README picture; run on demand"]
    fn hero_shot_fleet() {
        use crate::model::{SeriesKey, nearest_in_reach};

        let out = hero_dir();
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.time_axis = TimeAxis::Utc;
        app.open_demo(DemoSet::Fleet, &ctx);
        wait(&mut app, &ctx);
        let failsafe = event_time(&app, "Battery failsafe: occurred");
        let moment = failsafe + 20.0;
        let height = SeriesKey {
            type_name: "CTUN".into(),
            field: "Alt".into(),
            instance: None,
        };
        let a = app.log().unwrap();
        let others = app.others.iter().map(|o| (&*o.log, o.offset()));
        for (log, offset) in std::iter::once((a, 0.0)).chain(others) {
            let alt = log.series(&height).unwrap();
            let at = nearest_in_reach(&alt.xs, moment, offset, None);
            assert!(at.is_some_and(|i| alt.ys[i] > 10.0), "{} flies", log.name);
        }
        let mut harness = Harness::builder()
            .with_pixels_per_point(1.0)
            .with_max_steps(60)
            .wgpu()
            .build_ui_state(|ui, app: &mut AftermissionApp| app.show(ui), app);
        window(&mut harness, 1440.0, 900.0);
        // the side panel dragged a third narrower, for the plot's sake
        let wide = panel_rect(&harness, "side_panel").width();
        drag_side_panel(&mut harness, -wide / 3.0);
        // and the events dragged taller: with every vehicle's in the list,
        // the failsafe is ten rows up from the moment's
        let events = panel_rect(&harness, "bottom_panel");
        let edge = egui::pos2(events.center().x, events.top());
        drag(&mut harness, edge, egui::vec2(0.0, events.height() - 300.0));
        harness.state_mut().plot.seek(moment);
        harness.run();
        harness.get_by_label("6 tracks");
        for text in ["Battery 1 is low", "Battery failsafe: occurred"] {
            harness.get_by_label_contains(text);
        }
        shoot(&mut harness, &out, "fleet");
    }

    /// A pair of logs for a check by hand of what only B logs: the test
    /// log as `a.bin` and [`testlog::b_extra_bytes`] as `b.bin`, written
    /// to `target/only-in-b` (or `$PAIR_DIR`), to open as A and compare
    /// with as B, in the app or the page. Run on demand:
    /// `cargo test -p aftermission -- --ignored write_only_in_b_pair`
    ///
    /// [`testlog::b_extra_bytes`]: crate::model::testlog::b_extra_bytes
    #[test]
    #[ignore = "writes a pair of logs for a check by hand; run on demand"]
    fn write_only_in_b_pair() {
        let out = std::env::var_os("PAIR_DIR").map_or_else(
            || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/only-in-b"),
            PathBuf::from,
        );
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("a.bin"), crate::model::testlog::bytes()).unwrap();
        std::fs::write(out.join("b.bin"), crate::model::testlog::b_extra_bytes()).unwrap();
        eprintln!("wrote a.bin and b.bin to {}", out.display());
    }

    /// The plot's frame cost, the bench the frame-cost work is judged by:
    /// ten series played at 5x, each frame's `run_ui` and tessellation
    /// timed over 300 frames, the median and p95 printed, and what the
    /// thinning of the lines takes of it measured apart, as ten thinnings
    /// of every line afresh. The cases: the demo alone and as a pair, a
    /// synthetic 30-minute 400 Hz log alone and against a second, each
    /// with the whole flight in view and with a minute. Run on demand, in
    /// release, which is what counts:
    /// `cargo test --release -p aftermission -- --ignored frame_cost --nocapture`
    /// With `FRAME_COST_DIR` set, the synthetic pair is written there as
    /// `long.bin` and `long2.bin`, to load in the page.
    #[test]
    #[ignore = "measures the frame cost; run on demand"]
    fn frame_cost() {
        let demo_keys = [
            ("ATT", "Roll", None),
            ("ATT", "DesRoll", None),
            ("ATT", "Pitch", None),
            ("ATT", "Yaw", None),
            ("IMU", "GyrX", Some(0)),
            ("IMU", "GyrY", Some(0)),
            ("IMU", "AccZ", Some(0)),
            ("IMU", "AccZ", Some(1)),
            ("CTUN", "Alt", None),
            ("GPS", "Spd", None),
        ];
        let ctx = Context::default();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        app.open_demo(DemoSet::One, &ctx);
        wait(&mut app, &ctx);
        ten_series(&mut app, &demo_keys);
        measure_frames(&mut app, "demo, whole flight", None);
        // the series carry over to the pair
        app.open_demo(DemoSet::Pair, &ctx);
        wait(&mut app, &ctx);
        assert!(app.log_b().is_some(), "{:?}", app.error);
        assert_eq!(app.plot.selected.len(), 10);
        measure_frames(&mut app, "demo pair, whole flight", None);

        let dir = std::env::var_os("FRAME_COST_DIR").map_or_else(
            || std::env::temp_dir().join("aftermission-frame-cost"),
            PathBuf::from,
        );
        std::fs::create_dir_all(&dir).unwrap();
        let (long, long2) = (dir.join("long.bin"), dir.join("long2.bin"));
        std::fs::write(&long, synthetic_log(0.0, 1.0)).unwrap();
        std::fs::write(&long2, synthetic_log(0.3, 1.1)).unwrap();
        println!(
            "synthetic pair in {}: {} MB each",
            dir.display(),
            std::fs::metadata(&long).unwrap().len() / 1_000_000
        );
        let fields = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
        let syn_keys: Vec<(&str, &str, Option<i64>)> =
            fields.iter().map(|f| ("SYN", *f, None)).collect();
        let mut app = AftermissionApp::default();
        app.settings.online_tiles = false;
        reopen(&mut app, &long);
        ten_series(&mut app, &syn_keys);
        measure_frames(&mut app, "synthetic, whole flight", None);
        measure_frames(&mut app, "synthetic, a minute in view", Some(600.0..=660.0));
        app.open_paths(vec![long.clone(), long2.clone()], &ctx);
        wait(&mut app, &ctx);
        assert!(app.log_b().is_some(), "{:?}", app.error);
        assert_eq!(app.plot.selected.len(), 10);
        measure_frames(&mut app, "synthetic pair, whole flight", None);
        measure_frames(
            &mut app,
            "synthetic pair, a minute in view",
            Some(600.0..=660.0),
        );
    }

    /// One frame of the app at 1400 by 900 points, the clock at `i`
    /// sixtieths of a second, timed in milliseconds through tessellation.
    fn timed_frame(ctx: &Context, app: &mut AftermissionApp, i: usize) -> f64 {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        let input = egui::RawInput {
            screen_rect: Some(rect),
            time: Some(i as f64 / 60.0),
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let mut output = ctx.run_ui(input, |ui| app.show(ui));
        output.textures_delta.clear();
        let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
        start.elapsed().as_secs_f64() * 1000.0
    }

    /// Play 300 frames of `app` after 30 to settle, the view zoomed to
    /// `zoom` when given and the playhead put at its start, with ten more
    /// frames for the zoom itself to settle (the values fit the view anew
    /// and their labels resize the plot); at 5x the playhead stays in a
    /// minute's view, so a zoomed case times a still view, no page turn.
    /// Prints the frame times and what one thinning of every line takes.
    fn measure_frames(app: &mut AftermissionApp, label: &str, zoom: Option<RangeInclusive<f64>>) {
        let ctx = Context::default();
        for i in 0..30 {
            timed_frame(&ctx, app, i);
        }
        if let Some(range) = zoom {
            PlotPanel::zoom_to(&ctx, range.clone());
            app.plot.seek(*range.start() + 1.0);
            for i in 30..40 {
                timed_frame(&ctx, app, i);
            }
        }
        app.toggle_playback();
        assert!(app.playback.is_playing());
        let mut times: Vec<f64> = (40..340).map(|i| timed_frame(&ctx, app, i)).collect();
        app.playback.pause();
        times.sort_by(f64::total_cmp);
        let start = std::time::Instant::now();
        for _ in 0..10 {
            std::hint::black_box(app.plot.thin_all(&ctx));
        }
        let thinning = start.elapsed().as_secs_f64() * 100.0;
        println!(
            "{label}: median {:.2} ms, p95 {:.2} ms, max {:.2} ms; thinning {thinning:.2} ms",
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            times[times.len() - 1]
        );
    }

    /// Thirty minutes of ten fields at 400 Hz as the bytes of a log, slow
    /// waves, each shifted by `shift` and scaled by `scale` so that two
    /// such logs differ.
    fn synthetic_log(shift: f64, scale: f64) -> Vec<u8> {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        let labels = ["TimeUS", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
        w.define(1, "SYN", "Qffffffffff", &labels).unwrap();
        for n in 0..(400u64 * 1800) {
            let t = n as f64 / 400.0;
            let mut values = vec![Value::U64(1_000_000 + n * 2500)];
            for k in 0..10 {
                let value = (t * (0.1 + f64::from(k) * 0.05) + shift).sin() * scale;
                values.push(Value::F64(value));
            }
            w.record("SYN", &values).unwrap();
        }
        w.into_bytes()
    }

    /// Put the ten series `keys` name on the plot, and no others.
    fn ten_series(app: &mut AftermissionApp, keys: &[(&str, &str, Option<i64>)]) {
        app.plot.clear();
        for (type_name, field, instance) in keys {
            app.toggle_series(crate::model::SeriesKey {
                type_name: (*type_name).into(),
                field: (*field).into(),
                instance: *instance,
            });
        }
        assert_eq!(app.plot.selected.len(), 10, "{:?}", app.plot.error);
    }

    /// Where the README's pictures go: `assets/hero/`, or `$HERO_DIR`,
    /// made when missing.
    fn hero_dir() -> PathBuf {
        let out = std::env::var_os("HERO_DIR").map_or_else(
            || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/hero"),
            PathBuf::from,
        );
        std::fs::create_dir_all(&out).unwrap();
        out
    }

    /// The time of the demo's event reading `text`.
    fn event_time(app: &AftermissionApp, text: &str) -> f64 {
        app.log()
            .unwrap()
            .events
            .iter()
            .find(|e| e.text == text)
            .unwrap_or_else(|| panic!("the demo has {text:?}"))
            .time
    }

    /// The frame kittest draws around the app, cropped off each shot: a
    /// window has none.
    const KITTEST_MARGIN: f32 = 8.0;

    /// Size the app's window, inside kittest's frame, and run it.
    fn window(harness: &mut Harness<'_, AftermissionApp>, width: f32, height: f32) {
        let margin = 2.0 * KITTEST_MARGIN;
        harness.set_size(egui::vec2(width + margin, height + margin));
        harness.run();
    }

    /// Where the panel `id` was drawn, as it stores it: the edges come from
    /// here, since the central panel's margin keeps a panel off the
    /// window's edge. A panel stores its state under the scope of the
    /// `Ui` it is shown in, the window's or the central panel's.
    fn panel_rect(harness: &Harness<'_, AftermissionApp>, id: &str) -> egui::Rect {
        let (window, central) = harness.state().scopes.expect("the app has drawn");
        [window, central]
            .into_iter()
            .find_map(|scope| {
                egui::containers::panel::PanelState::load(&harness.ctx, scope.with(id))
            })
            .unwrap_or_else(|| panic!("no panel {id} has drawn in the window or the central panel"))
            .outer_rect
    }

    /// Drag the bottom panel's top edge by `dy` points, up when negative.
    fn drag_bottom_panel(harness: &mut Harness<'_, AftermissionApp>, dy: f32) {
        let rect = panel_rect(harness, "bottom_panel");
        drag(
            harness,
            egui::pos2(rect.center().x, rect.min.y),
            egui::vec2(0.0, dy),
        );
    }

    /// Click the first row of the side panel's tree whose text starts with
    /// `label`, scrolled into view first: a click on a row past the
    /// window's edge would miss it.
    fn click_in_tree(harness: &mut Harness<'_, AftermissionApp>, label: &str) {
        for scroll in [true, false] {
            let row = harness
                .get_all(
                    egui_kittest::kittest::By::new()
                        .predicate(|node| node.label().is_some_and(|text| text.starts_with(label))),
                )
                .next()
                .expect("a row with the label");
            if scroll {
                row.scroll_to_me();
            } else {
                row.click();
            }
            harness.run();
        }
    }

    /// Drag the side panel's right edge by `dx` points, left when negative.
    fn drag_side_panel(harness: &mut Harness<'_, AftermissionApp>, dx: f32) {
        let rect = panel_rect(harness, "side_panel");
        drag(
            harness,
            egui::pos2(rect.max.x, rect.center().y),
            egui::vec2(dx, 0.0),
        );
    }

    /// Press at `from`, move by `by` in five steps and let go, as a hand
    /// drags.
    /// Turn the wheel by `dy` points where the pointer is, up when
    /// positive.
    fn wheel(harness: &mut Harness<'_, AftermissionApp>, dy: f32) {
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        // the wheel's scroll is spread over some frames
        harness.run_steps(12);
    }

    fn click_at(harness: &mut Harness<'_, AftermissionApp>, pos: egui::Pos2) {
        harness.hover_at(pos);
        harness.run();
        harness.drag_at(pos);
        harness.drop_at(pos);
        harness.run();
    }

    fn drag(harness: &mut Harness<'_, AftermissionApp>, from: egui::Pos2, by: egui::Vec2) {
        harness.hover_at(from);
        harness.run();
        harness.drag_at(from);
        harness.run();
        for step in 1..=5u8 {
            harness.hover_at(from + by * f32::from(step) / 5.0);
            harness.run();
        }
        harness.drop_at(from + by);
        harness.run();
    }

    /// Run frames until no map tile has been downloading for a second, so
    /// the tiles the view asks for are in the shot.
    fn wait_for_tiles(harness: &mut Harness<'_, AftermissionApp>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut quiet = 0;
        while quiet < 20 {
            assert!(
                std::time::Instant::now() < deadline,
                "the tiles did not load"
            );
            harness.step();
            let loading = harness.state().map.tiles_in_progress().unwrap_or(0);
            quiet = if loading == 0 { quiet + 1 } else { 0 };
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Fail unless the map's tiles are in `image`: a download that failed
    /// ends the wait as one that finished does, and would leave the map
    /// pane its plain dark ground. The tiles' ground is light, so most of
    /// the pane's middle is, where the track covers little of it. `map`
    /// is the pane in the image's pixels, one per point.
    fn assert_tiles_drawn(image: &image::RgbaImage, map: egui::Rect) {
        let middle = map.shrink2(map.size() / 4.0);
        let (mut light, mut all) = (0u32, 0u32);
        for y in middle.min.y as u32..middle.max.y as u32 {
            for x in middle.min.x as u32..middle.max.x as u32 {
                let [r, g, b, _] = image.get_pixel(x, y).0;
                all += 1;
                if r.min(g).min(b) > 160 {
                    light += 1;
                }
            }
        }
        assert!(
            light * 2 > all,
            "the map shows no tiles: {light} of {all} pixels light; is the network there?"
        );
    }

    /// Render the window after a few more frames, so the scroll areas
    /// settle, the fonts upload and the map's tiles arrive, and save it as
    /// `<name>.png` without kittest's frame. The pointer leaves first: a
    /// tooltip or a hover has no place in it.
    fn shoot(harness: &mut Harness<'_, AftermissionApp>, out: &Path, name: &str) {
        harness.event(egui::Event::PointerGone);
        wait_for_tiles(harness);
        harness.run_steps(8);
        let image = harness.render().expect("a GPU adapter renders the frame");
        let settings = &harness.state().settings;
        if settings.show_map && settings.online_tiles {
            assert_tiles_drawn(&image, panel_rect(harness, "map_panel"));
        }
        // one pixel per point
        let margin = KITTEST_MARGIN as u32;
        let (width, height) = (image.width() - 2 * margin, image.height() - 2 * margin);
        image::imageops::crop_imm(&image, margin, margin, width, height)
            .to_image()
            .save(out.join(format!("{name}.png")))
            .unwrap();
    }
}
