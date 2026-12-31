//! The map: the vehicle's track over a tile server's tiles, with the plot's
//! cursor marked on it by an arrow along the vehicle's heading, and a
//! view that can follow it. Hovering a track reads a point's time; a
//! click seeks the plot to it. The tracks of the logs beside A draw under
//! A's. One is lighter than A's, with a ring for its marker. From two on
//! each has a color of its own, an arrow with its letter, and a row in the
//! legend.

use dflog::time::TimeBase;
use egui::{Color32, Painter, Pos2, Rect, Stroke};
use walkers::sources::{OpenStreetMap, TileUrls as _};
use walkers::{
    HttpOptions, HttpTiles, Map, MapMemory, MercatorProjection, Position, Projection, Projector,
    Tiles, lat_lon,
};

use crate::arrivals::{Arrivals, Counted, Line};
use crate::legend;
use crate::letter::Letter;
use crate::model::{Bounds, LoadedLog, LogId, Track, nearest_in_reach};
use crate::others::OpenLog;
use crate::platform::Platform;
use crate::pointer::clicked_at;
use crate::settings::TimeAxis;
use crate::tileserver::{Credit, Fault, Server, Urls};
use crate::timefmt;
use crate::tracks::{OnScreen, Tracks, View};

/// What the map shows this frame.
#[derive(Debug, Clone, Copy)]
pub struct OnView<'a> {
    /// The logs open, A first.
    pub logs: &'a [OpenLog],
    /// The one compared with A.
    pub compared: Option<LogId>,
    /// The playhead or the pointer on the plot, on A's clock.
    pub cursor: Option<f64>,
    pub axis: TimeAxis,
    /// The server tiles are downloaded from, or what is wrong with its
    /// address; none with the tiles off. Without tiles the tracks draw on a
    /// plain background.
    pub tiles: Option<&'a Result<Server, Fault>>,
    /// Where the app runs, for what may keep tiles from coming there.
    pub platform: Platform,
    /// Whether the map has the window to itself, as on a phone: the legend
    /// starts out folded there.
    pub alone: bool,
}

/// What a click on the map asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Asked {
    /// A seek to a time of a log's, on its own clock.
    Seek(LogId, f64),
    /// To compare a log with A.
    Compare(LogId),
}

/// Whether the next frame fits the view to the tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    No,
    /// Only if the view is still where the last fit left it, so one moved
    /// since stays.
    #[cfg_attr(
        not(any(target_arch = "wasm32", test)),
        expect(dead_code, reason = "only in the browser do logs land one by one")
    )]
    IfUnmoved,
    Always,
}

/// What downloads tiles and hands them to the map. On the desktop one that
/// is done with is dropped on a thread of its own.
#[cfg(not(target_arch = "wasm32"))]
type Downloader = Box<dyn Tiles + Send>;
#[cfg(target_arch = "wasm32")]
type Downloader = Box<dyn Tiles>;

/// Builds the downloader of a server's tiles.
type Build = Box<dyn Fn(&Urls, &egui::Context) -> Downloader>;

/// The map's state between frames.
pub struct MapPanel {
    /// The tile downloader, while tiles are wanted, and what it was built
    /// for.
    tiles: Option<(Urls, Downloader)>,
    /// Set to start the next frame with a new downloader.
    reload: bool,
    /// Whether tiles come.
    arrivals: Arrivals,
    /// Every downloader comes from here, so a test can give one that asks
    /// no server.
    build: Build,
    memory: MapMemory,
    /// Set when a log opens or closes, and by the Fit button.
    fit: Fit,
    /// The zoom and center the last fit left the view at.
    fitted: Option<(f64, Position)>,
    /// The tracks on screen for the view they were placed in, so a still
    /// map costs little per frame.
    tracks: Tracks,
    /// The zoom and center Follow last left the view at: a view that
    /// differs from it by the next frame was moved by hand.
    followed: Option<(f64, Position)>,
    /// Whether the legend is folded, once its button was pressed.
    folded: Option<bool>,
    /// Where the legend was drawn last frame, which the wheel is not the
    /// map's over.
    legend: Option<Rect>,
}

impl Default for MapPanel {
    fn default() -> Self {
        Self {
            tiles: None,
            reload: false,
            arrivals: Arrivals::default(),
            build: Box::new(download),
            memory: MapMemory::default(),
            fit: Fit::Always,
            fitted: None,
            tracks: Tracks::default(),
            followed: None,
            folded: None,
            legend: None,
        }
    }
}

impl std::fmt::Debug for MapPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapPanel")
            .field("tiles", &self.tiles.is_some())
            .field("reload", &self.reload)
            .field("arrivals", &self.arrivals)
            .field("memory", &self.memory)
            .field("fit", &self.fit)
            .field("fitted", &self.fitted)
            .field("followed", &self.followed)
            .field("folded", &self.folded)
            .field("legend", &self.legend)
            .finish_non_exhaustive()
    }
}

/// The track line of a log compared with A alone: a lighter orange, as its
/// lines on the plot are lighter than A's.
const PAIR_COLOR: Color32 = Color32::from_rgb(255, 205, 150);
/// The width of A's line and the compared log's.
const LINE: f32 = 2.5;
/// The width of the others'.
const THIN_LINE: f32 = 1.5;
/// Drawn under a white ring, so it reads on light tiles as on the plain
/// dark background.
const HALO: Stroke = Stroke {
    width: 4.5,
    color: Color32::from_black_alpha(160),
};
/// Between the halo and a marker in a track's color, some of which are too
/// dark to tell from the halo.
const EDGE: Stroke = Stroke {
    width: 3.0,
    color: Color32::WHITE,
};
/// How close to the track, in points, the pointer counts as on it.
const HIT_DISTANCE: f32 = 12.0;
/// Tracks this close to each other, in points, are not told apart by which
/// is nearer the pointer.
const TOGETHER: f32 = 3.0;
/// How far from a marker's middle its letter is.
const LETTER_ASIDE: f32 = 20.0;
/// The part of the view, on either side of its middle, the marker may
/// reach before Follow centers the map on it: short of the tenth each
/// side a fitted track keeps clear, so the whole track in view stays.
const FOLLOW_REACH: f32 = 0.45;

/// A track on the map this frame: whose it is, how it looks, and the clock
/// its hover labels read through.
#[derive(Debug, Clone, Copy)]
struct Shown<'a> {
    on: &'a OpenLog,
    clock: Option<TimeBase>,
    color: Color32,
    width: f32,
    marker: Option<Marker>,
}

impl Shown<'_> {
    fn track(&self) -> &Track {
        &self.on.log.track
    }

    fn id(&self) -> LogId {
        self.on.log.id
    }

    /// The marker's point of the track, as the map places it.
    fn marked(&self) -> Option<Position> {
        self.marker.map(|m| position(self.track(), m.index))
    }
}

/// The logs of `view` in the order they matter: A, the one compared, and
/// the rest by letter. Of tracks that lie together the first is the one
/// pointed at, and the last is drawn first.
fn in_order<'a>(view: &OnView<'a>) -> Vec<Shown<'a>> {
    let several = view.logs.len() > 2;
    let mut shown: Vec<Shown<'a>> = view
        .logs
        .iter()
        .map(|on| {
            let is_a = on.letter == Letter::A;
            let compared = view.compared == Some(on.log.id);
            Shown {
                on,
                clock: on.log.wall_clock(view.axis),
                color: if several || is_a {
                    on.letter.color()
                } else {
                    PAIR_COLOR
                },
                width: if is_a || compared { LINE } else { THIN_LINE },
                marker: view.cursor.and_then(|cursor| {
                    if is_a && view.logs.len() == 1 {
                        Marker::alone(&on.log, cursor)
                    } else if is_a || several {
                        Marker::among_others(&on.log, cursor, on.offset)
                    } else {
                        Marker::of_pair(&on.log, cursor, on.offset)
                    }
                }),
            }
        })
        .collect();
    // stable, so the rest stay by letter
    shown.sort_by_key(|s| s.on.letter != Letter::A && view.compared != Some(s.id()));
    shown
}

impl MapPanel {
    /// A new log is on: show the whole of its track.
    pub fn reload(&mut self) {
        self.tracks.clear();
        self.refit(Fit::Always);
    }

    /// Fit the view to the tracks on the next frame, as a log's arrival
    /// beside A and its closing do; or only if nobody has moved it. What
    /// was asked for before stands if it asks for more.
    pub fn refit(&mut self, fit: Fit) {
        self.fit = self.fit.max(fit);
    }

    /// Whether the next frame fits the view to the tracks; for tests.
    #[cfg(test)]
    pub(crate) fn fits(&self) -> bool {
        self.fit == Fit::Always
    }

    /// The map of the logs in `view`, each one's track with a marker at the
    /// cursor. A's is an arrow along the vehicle's heading where the log
    /// gives one, or outside its log's time, where another log plays, a
    /// hollow ring at the nearest end of its track. A log compared with A
    /// alone has a ring, where its track reaches. With more logs each has
    /// an arrow in its color, or a hollow ring as A has, and a row in the
    /// legend. Hover labels read each log's time through its own
    /// clock. With `follow`, the map centers on A's marker, or on the
    /// compared log's when A has no track, when it nears the view's edge,
    /// and a drag, scroll or zoom of the map by hand turns `follow` off.
    /// Returns what a click asked for.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        view: &OnView<'_>,
        follow: &mut bool,
    ) -> Option<Asked> {
        let Some(bounds) = self.header(ui, view.logs) else {
            self.legend = None;
            return None;
        };
        self.arrivals.drawn_in(ui.ctx().cumulative_pass_nr());
        self.sync_tiles(ui.ctx(), view.tiles);

        let center = center(bounds);
        self.fit_to(bounds, ui.available_rect_before_wrap().size());

        let shown = in_order(view);
        let several = view.logs.len() > 2;
        let hold_back = self.arrivals.line().is_some();
        let mut counted = self
            .tiles
            .as_mut()
            .map(|(urls, tiles)| Counted::new(tiles.as_mut(), urls.max_zoom(), hold_back));
        let tiles = counted.as_mut().map(|tiles| tiles as &mut dyn Tiles);
        // the wheel over the legend scrolls its rows
        let on_legend = self
            .legend
            .is_some_and(|rect| ui.rect_contains_pointer(rect));
        let tracks = &mut self.tracks;
        let response = Map::new(tiles, &mut self.memory, center)
            .zoom_gesture(!on_legend)
            .panning(!on_legend)
            .show(ui, |ui, response, projector, memory| {
                let place = View {
                    zoom: memory.zoom(),
                    center: memory.detached().unwrap_or(center),
                    rect: response.rect,
                };
                tracks.draw_in(place, shown.iter().map(|s| (s.id(), s.track())));
                let placed: Vec<(&Shown<'_>, &OnScreen)> = shown
                    .iter()
                    .filter_map(|s| Some((s, tracks.of(s.id())?)))
                    .collect();
                let painter = ui.painter().with_clip_rect(response.rect);
                if several {
                    draw_several(&painter, projector, &placed);
                } else {
                    draw_pair(&painter, projector, &placed);
                }
                hover(ui, response, &painter, &placed)
                    .filter(|_| !on_legend)
                    .map(|(log, time)| Asked::Seek(log, time))
            });
        if let Some(seen) = counted.map(|counted| counted.seen()) {
            let again = self.arrivals.take(ui.input(|i| i.time), seen);
            if let Some(seconds) = again {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(seconds));
            }
        }
        let mut asked = response.inner;
        let rect = response.response.rect;
        if *follow {
            // the first of them with a track: with neither A's nor the
            // compared log's there is none to follow
            let followed = shown
                .iter()
                .find(|s| !s.track().is_empty())
                .filter(|s| s.on.letter == Letter::A || view.compared == Some(s.id()))
                .and_then(Shown::marked);
            if self.follow(center, rect, followed, follow) {
                // drawn where it was: the next frame shows it centered
                ui.ctx().request_repaint();
            }
        } else {
            self.followed = None;
        }
        match view.tiles {
            None => {}
            Some(Ok(server)) => match self.arrivals.line() {
                // with no tile there is none to credit
                Some(line) => {
                    if no_tiles(ui, rect, line, server, view.platform).clicked() {
                        self.reload_tiles();
                        ui.ctx().request_repaint();
                    }
                }
                None => credit(ui, rect, &server.credit),
            },
            Some(Err(_)) => {
                let text = egui::RichText::new(NOT_USABLE).color(ui.visuals().warn_fg_color);
                in_corner(ui, rect, text).on_hover_text(NOT_USABLE_HINT);
            }
        }
        self.legend = None;
        if several {
            let mut folded = self.folded.unwrap_or(view.alone);
            let was = folded;
            let legend = legend::show(ui, rect, &legend_rows(view), &mut folded);
            if folded != was {
                self.folded = Some(folded);
            }
            self.legend = Some(legend.rect);
            asked = legend.asked.map(Asked::Compare).or(asked);
        }
        asked
    }

    /// Fit the view to `bounds` in a map of `size`, if that is asked for.
    fn fit_to(&mut self, bounds: Bounds, size: egui::Vec2) {
        let center = center(bounds);
        let fits = match std::mem::replace(&mut self.fit, Fit::No) {
            Fit::No => false,
            Fit::IfUnmoved => self
                .fitted
                .is_some_and(|fitted| same_view(fitted, self.view(center))),
            Fit::Always => true,
        };
        if fits {
            self.memory.center_at(center);
            // fit_zoom stays within the levels MapMemory accepts, so this
            // cannot fail
            let _ = self.memory.set_zoom(fit_zoom(bounds, size));
            let view = self.view(center);
            self.fitted = Some(view);
            // the app's move, not the hand's
            self.followed = self.followed.map(|_| view);
        }
    }

    /// The line above the map, what each track came from, or how many there
    /// are with three or more logs, and the Fit button; and the bounds that
    /// take in the tracks. With none to draw, the reason why, and None.
    fn header(&mut self, ui: &mut egui::Ui, logs: &[OpenLog]) -> Option<Bounds> {
        let bounds = logs
            .iter()
            .filter_map(|on| on.log.track.bounds())
            .reduce(union);
        let Some(bounds) = bounds else {
            let which = match logs.len() {
                0 | 1 => "this log",
                2 => "either log",
                _ => "any of the logs",
            };
            ui.centered_and_justified(|ui| {
                ui.weak(format!(
                    "No position in {which}: no POS records, and no GPS records with a fix."
                ));
            });
            return None;
        };
        let tracks = logs.iter().filter(|on| !on.log.track.is_empty());
        ui.horizontal_wrapped(|ui| {
            if logs.len() > 2 {
                let count = tracks.count();
                let s = if count == 1 { "" } else { "s" };
                ui.weak(format!("{count} track{s}"));
            } else {
                for on in tracks {
                    let from = source(&on.log.track);
                    ui.weak(if on.letter == Letter::A {
                        format!("Track {from}")
                    } else {
                        format!("{} {from}", on.letter)
                    });
                }
            }
            if ui
                .small_button("Fit")
                .on_hover_text("Show the whole of the tracks")
                .clicked()
            {
                self.fit = Fit::Always;
            }
        });
        Some(bounds)
    }

    /// The zoom and center the map shows.
    fn view(&self, center: Position) -> (f64, Position) {
        (self.memory.zoom(), self.memory.detached().unwrap_or(center))
    }

    /// Keep the marker in view: center the map on it once it is past
    /// [`FOLLOW_REACH`] of the view in `rect` from the middle, keeping the
    /// zoom. A view that moved since Follow last left it was moved by
    /// hand, and turns `follow` off instead. `marker` is where the marker
    /// is on the map. Whether the map moved.
    fn follow(
        &mut self,
        center: Position,
        rect: Rect,
        marker: Option<Position>,
        follow: &mut bool,
    ) -> bool {
        if self
            .followed
            .is_some_and(|last| !same_view(last, self.view(center)))
        {
            *follow = false;
            self.followed = None;
            return false;
        }
        let reach = rect.shrink2(rect.size() * (0.5 - FOLLOW_REACH));
        let projector = Projector::new(rect, &MercatorProjection, &self.memory, center);
        let away = marker.filter(|&at| !reach.contains(projector.project(at).to_pos2()));
        if let Some(position) = away {
            self.memory.center_at(position);
        }
        self.followed = Some(self.view(center));
        away.is_some()
    }

    /// Where the view's middle is, once the map has been drawn; for tests.
    #[cfg(test)]
    pub(crate) fn middle(&self) -> Option<Position> {
        self.memory.detached()
    }

    /// Move the view, as a drag by hand does; for tests.
    #[cfg(test)]
    pub(crate) fn move_to(&mut self, middle: Position) {
        self.memory.center_at(middle);
    }

    /// How many tiles are downloading, or None with tiles off; for tests.
    #[cfg(test)]
    pub(crate) fn tiles_in_progress(&self) -> Option<usize> {
        self.tiles
            .as_ref()
            .map(|(_, tiles)| tiles.stats().in_progress)
    }

    /// Build every downloader from here on with `build`; for tests, which
    /// are to ask no server.
    #[cfg(test)]
    pub(crate) fn build_with(
        &mut self,
        build: impl Fn(&Urls, &egui::Context) -> Downloader + 'static,
    ) {
        self.build = Box::new(build);
    }

    /// Ask again for the tiles in view: walkers never does for one that
    /// failed, so the next frame starts a new downloader.
    pub fn reload_tiles(&mut self) {
        self.reload = true;
    }

    /// Have a downloader for the server in `wanted`, or none where there is
    /// none to ask. One built for the same tiles stays.
    fn sync_tiles(&mut self, ctx: &egui::Context, wanted: Option<&Result<Server, Fault>>) {
        let wanted = wanted
            .and_then(|server| server.as_ref().ok())
            .map(|server| &server.urls);
        let reload = std::mem::take(&mut self.reload);
        let same = self.tiles.as_ref().map(|(urls, _)| urls) == wanted;
        if same && !reload {
            return;
        }
        if same {
            self.arrivals.asked_again();
        } else {
            self.arrivals.start_over();
        }
        if let Some((_, tiles)) = self.tiles.take() {
            retire(tiles);
        }
        self.tiles = wanted.map(|urls| (urls.clone(), (self.build)(urls, ctx)));
    }
}

/// Said on the map while the tiles are on and there is no server to ask.
pub const NOT_USABLE: &str = "The tile server's address is not usable";
/// The hover text of [`NOT_USABLE`].
const NOT_USABLE_HINT: &str = "View > Tile server says what is wrong with it";

/// A downloader of the tiles at `urls`.
fn download(urls: &Urls, ctx: &egui::Context) -> Downloader {
    Box::new(HttpTiles::with_options(
        urls.clone(),
        http_options(),
        ctx.clone(),
    ))
}

/// Drop `tiles` where nothing waits for it: walkers ends its own thread
/// first, which a lookup of a server's name holds up for as long as it runs.
#[cfg(not(target_arch = "wasm32"))]
fn retire(tiles: Downloader) {
    // without a thread to spare it is dropped here, with the closure
    let _ = std::thread::Builder::new()
        .name("retire-tiles".to_string())
        .spawn(move || drop(tiles));
}

/// In the browser nothing waits.
#[cfg(target_arch = "wasm32")]
fn retire(tiles: Downloader) {
    drop(tiles);
}

/// What `track` was read from, and how long it is.
fn source(track: &Track) -> String {
    format!("from {} ({} points)", track.source, track.len())
}

/// The legend's row for each log of `view`.
fn legend_rows<'a>(view: &OnView<'a>) -> Vec<legend::Row<'a>> {
    view.logs
        .iter()
        .map(|on| {
            let track = &on.log.track;
            let file = on
                .path
                .as_ref()
                .map_or_else(|| on.name.clone(), |path| path.display().to_string());
            let from = if track.is_empty() {
                "No POS records, and no GPS records with a fix".to_string()
            } else {
                format!("Track {}", source(track))
            };
            legend::Row {
                log: on.log.id,
                letter: on.letter,
                vehicle: on.log.sysid(),
                name: &on.name,
                track: !track.is_empty(),
                compared: view.compared == Some(on.log.id),
                about: format!("{file}\n{from}"),
            }
        })
        .collect()
}

/// OpenStreetMap's tile usage policy asks for an identifying user agent
/// and a cache that honors the tiles' expiry; the cache sits beside the
/// app's settings. Other servers get the same.
#[cfg(not(target_arch = "wasm32"))]
fn http_options() -> HttpOptions {
    HttpOptions {
        cache: eframe::storage_dir(crate::APP_ID).map(|dir| dir.join("tiles")),
        user_agent: Some(walkers::HeaderValue::from_static(concat!(
            "aftermission/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/Poholos/aftermission)"
        ))),
        ..HttpOptions::default()
    }
}

/// In the browser, the browser does both: it caches the tiles by their
/// expiry, and it sends its own user agent, which walkers asks us not to
/// replace there.
#[cfg(target_arch = "wasm32")]
fn http_options() -> HttpOptions {
    HttpOptions::default()
}

/// The tiles' credit in the bottom right corner of the map in `rect`:
/// OpenStreetMap's a link to its page, another as typed.
fn credit(ui: &mut egui::Ui, rect: Rect, credit: &Credit) {
    let attribution = match credit {
        Credit::OpenStreetMap => OpenStreetMap.attribution(),
        Credit::Typed(text) => {
            in_corner(ui, rect, egui::RichText::new(text));
            return;
        }
    };
    let text = format!("\u{a9} {}", attribution.text);
    let size = egui::vec2(11.0 + 6.0 * text.len() as f32, 16.0);
    let rect = egui::Rect::from_min_size(rect.right_bottom() - size - egui::vec2(4.0, 4.0), size);
    ui.painter()
        .rect_filled(rect, 3.0, ui.visuals().window_fill.gamma_multiply(0.85));
    ui.put(
        rect,
        crate::style::link(egui::RichText::new(text).small(), attribution.url),
    );
}

/// `text` in the bottom right corner of the map in `rect`, cut short where
/// the map is narrower, and then whole on hover.
fn in_corner(ui: &mut egui::Ui, rect: Rect, text: egui::RichText) -> egui::Response {
    let text = text.small();
    let font = egui::TextStyle::Small.resolve(ui.style());
    let galley =
        ui.painter()
            .layout_no_wrap(text.text().to_string(), font, ui.visuals().text_color());
    // a point more than the text, so rounding does not cut it
    let size = egui::vec2(galley.size().x + 1.0, galley.size().y);
    ui.put(
        corner_box(ui, rect, size),
        egui::Label::new(text).selectable(false).truncate(),
    )
}

/// Draw the box for a text of `size` in the bottom right corner of the map
/// in `rect`, no wider than the map. Returns the room for the text.
fn corner_box(ui: &egui::Ui, rect: Rect, size: egui::Vec2) -> Rect {
    let room = egui::vec2((rect.width() - 8.0).max(0.0), f32::INFINITY);
    let size = (size + egui::vec2(10.0, 3.0)).min(room);
    let rect = Rect::from_min_size(rect.right_bottom() - size - egui::vec2(4.0, 4.0), size);
    ui.painter()
        .rect_filled(rect, 3.0, ui.visuals().window_fill.gamma_multiply(0.85));
    rect.shrink2(egui::vec2(5.0, 0.0))
}

/// The offer at the end of the line that says no tiles came.
const TRY_AGAIN: &str = "Try again";

/// In the credit's place, that `server` has sent no tile to draw. The whole
/// of it is a button that asks again; it offers to only once nothing is on
/// its way, which a click would drop. On a narrow map the server's name is
/// what is cut.
fn no_tiles(
    ui: &mut egui::Ui,
    rect: Rect,
    line: Line,
    server: &Server,
    platform: Platform,
) -> egui::Response {
    let name = &server.name;
    let (says, offer) = match line {
        Line::Waiting => (format!("Waiting for tiles from {name}"), ""),
        Line::NoTiles => (format!("No tiles from {name}."), TRY_AGAIN),
    };
    let font = egui::TextStyle::Small.resolve(ui.style());
    let color = ui.visuals().text_color();
    let blue = ui.visuals().hyperlink_color;
    let label = match offer {
        "" => says.clone(),
        offer => format!("{says} {offer}"),
    };
    let beside = if offer.is_empty() { 0.0 } else { 4.0 };
    let offer = ui
        .painter()
        .layout_no_wrap(offer.to_string(), font.clone(), blue);
    let beside = beside + offer.size().x;
    let whole = ui
        .painter()
        .layout_no_wrap(says.clone(), font.clone(), color)
        .size();
    let text = corner_box(ui, rect, whole + egui::vec2(beside + 1.0, 0.0));
    let mut job = egui::text::LayoutJob::simple_singleline(says.clone(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((text.width() - beside).max(0.0));
    let galley = ui.painter().layout_job(job);

    let button = text.expand2(egui::vec2(5.0, 0.0));
    let response = ui
        .interact(button, ui.scope_id().with("no_tiles"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let top = text.center().y - whole.y / 2.0;
    let at = Pos2::new(text.left(), top);
    let offer_at = Pos2::new(text.left() + galley.size().x + 4.0, top);
    ui.painter().galley(at, galley, color);
    ui.painter().galley(offer_at, offer, blue);
    if response.has_focus() {
        ui.painter().rect_stroke(
            button,
            3.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_text(no_tiles_hint(&says, line, server, platform))
}

/// The hover text of the line that says `says`: what to check, and what a
/// click does. OpenStreetMap's address is right, and it lets pages read its
/// tiles.
fn no_tiles_hint(says: &str, line: Line, server: &Server, platform: Platform) -> String {
    let typed = matches!(server.urls, Urls::Another { .. });
    let check = if typed {
        "Check the address, the connection, and whether the server has tiles for this area at \
         this zoom."
    } else {
        "Check the connection."
    };
    let in_page = typed && platform == Platform::Browser;
    let scheme = if in_page && server.urls.over_http() {
        " The browser may block an address that starts with http."
    } else {
        ""
    };
    let page = if in_page {
        " The server also has to allow this page to read its tiles."
    } else {
        ""
    };
    let click = match line {
        // a browser opens only so many connections to a server, and those
        // that a silent one holds end with the page
        Line::Waiting if platform == Platform::Browser => {
            "A click asks again. If nothing comes of it, load the page again."
        }
        Line::Waiting => "A click drops what is on its way and asks again.",
        Line::NoTiles => "A click asks again.",
    };
    format!("{says}\n{check}{scheme}{page}\n{click}")
}

/// The middle of `bounds`.
fn center(bounds: Bounds) -> Position {
    lat_lon(
        f64::midpoint(bounds.south, bounds.north),
        f64::midpoint(bounds.west, bounds.east),
    )
}

/// The bounds that take in both.
fn union(a: Bounds, b: Bounds) -> Bounds {
    Bounds {
        south: a.south.min(b.south),
        west: a.west.min(b.west),
        north: a.north.max(b.north),
        east: a.east.max(b.east),
    }
}

/// The zoom level that fits `bounds` into a view of `size` points with a
/// margin around it, between a continent's and a backyard's; a track of
/// one point gets the close look.
fn fit_zoom(bounds: Bounds, size: egui::Vec2) -> f64 {
    // at zoom 0 the world is one 256 px tile, and each level doubles it
    let corner = |lat: f64, lon: f64| MercatorProjection.project(lat_lon(lat, lon), 0.0);
    let a = corner(bounds.north, bounds.west);
    let b = corner(bounds.south, bounds.east);
    let fit = |px: f32, span: f64| {
        if span > 0.0 {
            (f64::from(px) * 0.8 / span).log2()
        } else {
            f64::INFINITY
        }
    };
    fit(size.x, (b.x() - a.x()).abs())
        .min(fit(size.y, (b.y() - a.y()).abs()))
        .clamp(2.0, 18.0)
}

/// Track point `i` on the map.
fn position(track: &Track, i: usize) -> Position {
    lat_lon(track.lats[i], track.lons[i])
}

/// Track point `i` on screen.
fn screen(projector: &Projector, track: &Track, i: usize) -> Pos2 {
    projector.project(position(track, i)).to_pos2()
}

/// Where a log's vehicle is at the cursor, and how that is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Marker {
    /// The point of its track.
    index: usize,
    look: Look,
}

/// How a marker is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Look {
    /// An arrow along the heading, in degrees clockwise from north; a ring
    /// in a log that gives none there.
    Arrow(Option<f64>),
    /// A ring, tinted.
    Ring,
    /// A ring with nothing in it: the vehicle waits there for its log to
    /// begin, or was there when it ended.
    Hollow,
}

impl Marker {
    /// The marker of the only log open.
    fn alone(log: &LoadedLog, time: f64) -> Option<Marker> {
        Some(Marker {
            index: log.track.nearest(time)?,
            look: Look::Arrow(log.heading_at(time)),
        })
    }

    /// The marker of the log compared with A alone, only where its track
    /// reaches, by [`nearest_in_reach`], at `time` on A's clock, `offset`
    /// ahead of its own.
    fn of_pair(log: &LoadedLog, time: f64, offset: f64) -> Option<Marker> {
        let range = log.time_range_moved(offset);
        Some(Marker {
            index: nearest_in_reach(&log.track.times, time, offset, range.as_ref())?,
            look: Look::Ring,
        })
    }

    /// The marker of A with another log open, or of one of several beside
    /// it, at `time` on A's clock, `offset` ahead of its own.
    fn among_others(log: &LoadedLog, time: f64, offset: f64) -> Option<Marker> {
        let covered = log
            .time_range_moved(offset)
            .is_some_and(|range| range.contains(&time));
        let time = time - offset;
        Some(Marker {
            index: log.track.nearest(time)?,
            look: if covered {
                Look::Arrow(log.heading_at(time))
            } else {
                Look::Hollow
            },
        })
    }
}

/// A's track and, under it, that of the log compared with it, if any.
fn draw_pair(painter: &Painter, projector: &Projector, tracks: &[(&Shown<'_>, &OnScreen)]) {
    for (shown, drawn) in tracks.iter().rev() {
        draw_line(painter, shown, drawn);
        if let Some(marker) = shown.marker {
            let at = screen(projector, shown.track(), marker.index);
            let color = if shown.on.letter == Letter::A {
                Color32::WHITE
            } else {
                shown.color
            };
            draw_marker(painter, at, marker.look, color, Stroke::NONE);
        }
    }
}

/// The tracks of three or more logs, the first of them on top, and their
/// markers over them all, each with its letter.
fn draw_several(painter: &Painter, projector: &Projector, tracks: &[(&Shown<'_>, &OnScreen)]) {
    for (shown, drawn) in tracks.iter().rev() {
        draw_line(painter, shown, drawn);
    }
    for (shown, _) in tracks.iter().rev() {
        let Some(marker) = shown.marker else {
            continue;
        };
        let at = screen(projector, shown.track(), marker.index);
        if shown.on.letter == Letter::A {
            draw_marker(painter, at, marker.look, Color32::WHITE, Stroke::NONE);
        } else {
            draw_marker(painter, at, marker.look, shown.color, EDGE);
        }
        // to its left where the map ends on its right
        let right = at.x + 1.5 * LETTER_ASIDE < painter.clip_rect().right();
        let aside = if right { LETTER_ASIDE } else { -LETTER_ASIDE };
        legend::chip(painter, at + egui::vec2(aside, 0.0), shown.on.letter);
    }
}

/// A track's line, and for A's its start and end.
fn draw_line(painter: &Painter, shown: &Shown<'_>, drawn: &OnScreen) {
    for line in &drawn.lines {
        painter.add(egui::Shape::line(
            line.clone(),
            Stroke::new(shown.width, shown.color),
        ));
    }
    if shown.on.letter == Letter::A
        && let Some([first, last]) = drawn.ends
    {
        painter.circle_filled(first, 4.0, Color32::from_rgb(70, 200, 90));
        painter.circle_filled(last, 4.0, Color32::from_rgb(235, 70, 70));
    }
}

/// The marker at `at` in `color`, with `edge` between it and its halo.
fn draw_marker(painter: &Painter, at: Pos2, look: Look, color: Color32, edge: Stroke) {
    let heading = match look {
        Look::Arrow(Some(heading)) => heading,
        Look::Arrow(None) | Look::Ring => return ring(painter, at, color, 0.25, edge),
        Look::Hollow => return ring(painter, at, color, 0.0, edge),
    };
    // the notch makes it concave: a halo around the outline, and the two
    // halves filled
    let [tip, left, notch, right] = arrow(at, heading);
    for around in around(edge) {
        painter.add(egui::Shape::closed_line(
            vec![tip, left, notch, right],
            around,
        ));
    }
    for half in [[tip, left, notch], [tip, notch, right]] {
        painter.add(egui::Shape::convex_polygon(
            half.to_vec(),
            color,
            Stroke::NONE,
        ));
    }
}

/// What is drawn around a marker, from the outside in: its halo, wider
/// where `edge` comes over it, and that.
fn around(edge: Stroke) -> [Stroke; 2] {
    let halo = Stroke::new(HALO.width + edge.width / 2.0, HALO.color);
    [halo, edge]
}

/// A ring at `at` in `color`, over a halo and `edge`, its inside tinted by
/// `tint`.
fn ring(painter: &Painter, at: Pos2, color: Color32, tint: f32, edge: Stroke) {
    for around in around(edge) {
        painter.circle_stroke(at, 6.0, around);
    }
    painter.circle(at, 6.0, color.gamma_multiply(tint), Stroke::new(2.0, color));
}

/// The track the pointer at `to` is on, if any, and its point nearest. Of
/// `tracks` the one whose line passes nearest is meant, and where others
/// pass as good as at the same place, the first of them, in their order.
/// None where it has no point within reach, as between two far apart, even
/// if a track farther off has one.
fn pointed_at<'a, 'b>(
    tracks: &[(&'a Shown<'b>, &OnScreen)],
    to: Pos2,
) -> Option<(&'a Shown<'b>, usize, Pos2)> {
    let passing: Vec<_> = tracks
        .iter()
        .filter_map(|(shown, drawn)| Some((*shown, *drawn, drawn.passes(to)?)))
        .collect();
    let nearest = passing
        .iter()
        .map(|&(.., passes)| passes)
        .min_by(|a, b| a.distance_sq(to).total_cmp(&b.distance_sq(to)))?;
    passing
        .into_iter()
        .filter(|(.., passes)| passes.distance(nearest) <= TOGETHER)
        .find_map(|(shown, drawn, _)| {
            let (i, at) = drawn.nearest(to)?;
            (at.distance(to) <= HIT_DISTANCE).then_some((shown, i, at))
        })
}

/// The point under the pointer, marked and labeled with its time on its own
/// log's clock and its altitude, one of a log beside A named by its letter.
/// Returns whose it is and its time, on its log's clock, when it is
/// clicked.
fn hover(
    ui: &egui::Ui,
    response: &egui::Response,
    painter: &Painter,
    tracks: &[(&Shown<'_>, &OnScreen)],
) -> Option<(LogId, f64)> {
    let clicked = clicked_at(response);
    let (shown, i, at) = pointed_at(tracks, response.hover_pos().or(clicked)?)?;
    let track = shown.track();
    painter.circle_stroke(at, 5.0, HALO);
    painter.circle_stroke(at, 5.0, Stroke::new(1.5, Color32::WHITE));
    let text = point_label(shown, i);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let galley = painter.layout_no_wrap(text, font, ui.visuals().text_color());
    let pos = at + egui::vec2(10.0, -10.0 - galley.size().y);
    painter.rect_filled(
        egui::Rect::from_min_size(pos, galley.size()).expand(3.0),
        3.0,
        ui.visuals().window_fill.gamma_multiply(0.9),
    );
    painter.galley(pos, galley, ui.visuals().text_color());
    clicked.map(|_| (shown.id(), track.times[i]))
}

/// What a hovered point of `shown`'s track says: its time on its own
/// log's clock and its altitude, one of a log beside A named by its letter.
fn point_label(shown: &Shown<'_>, i: usize) -> String {
    let track = shown.track();
    let time = timefmt::stamp(shown.clock, track.times[i]);
    let whose = shown.on.letter.prefix();
    match track.alts[i] {
        alt if alt.is_finite() => format!("{whose}{time}, {alt:.1} m"),
        _ => format!("{whose}{time}"),
    }
}

/// Whether two views, zoom and center, are the same but for the rounding
/// walkers' projection leaves in a center: a hand's move shifts one by a
/// pixel at least, some 1e-6 of a degree at the closest zoom.
fn same_view((zoom_a, a): (f64, Position), (zoom_b, b): (f64, Position)) -> bool {
    const DEGREES: f64 = 1e-9;
    (zoom_a - zoom_b).abs() < 1e-9
        && (a.y() - b.y()).abs() < DEGREES
        && (a.x() - b.x()).abs() < DEGREES
}

/// An arrow at `at` pointing `heading` degrees clockwise from north, up
/// the screen: its tip ahead, its two back corners behind and to the
/// sides, and a notch between them, so it reads as a direction rather
/// than a triangle. North is up on the map's projection.
fn arrow(at: Pos2, heading: f64) -> [Pos2; 4] {
    let radians = heading.to_radians() as f32;
    let ahead = egui::vec2(radians.sin(), -radians.cos());
    let side = egui::vec2(-ahead.y, ahead.x);
    [
        at + ahead * 11.0,
        at - ahead * 7.0 + side * 7.0,
        at - ahead * 3.0,
        at - ahead * 7.0 - side * 7.0,
    ]
}

/// Downloaders that ask no server, for tests that draw with the tiles on.
#[cfg(test)]
pub(crate) mod stand_in {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use walkers::sources::{Attribution, TileUrls as _};
    use walkers::{Stats, Tile, TileId, TilePiece};

    use super::{Downloader, MapPanel, Tiles, Urls};

    /// What the stand-ins do, which a test may change as it goes.
    #[derive(Debug, Default)]
    pub(crate) struct Script {
        /// How many downloads they say run.
        pub running: usize,
        /// How many levels up the tiles come from, or none to give.
        pub up: Option<u8>,
    }

    /// Does as its script says, and takes `drop_time` to drop.
    struct StandIn {
        urls: Urls,
        drop_time: Duration,
        script: Arc<Mutex<Script>>,
        picture: egui::TextureHandle,
    }

    impl Tiles for StandIn {
        fn at(&mut self, _: TileId) -> Option<TilePiece> {
            let up = self.script.lock().expect("no test panics with it").up?;
            let part = egui::Vec2::splat(0.5_f32.powi(i32::from(up)));
            let uv = egui::Rect::from_min_size(egui::Pos2::ZERO, part);
            Some(TilePiece::new(Tile::Raster(self.picture.clone()), uv))
        }

        fn stats(&self) -> Stats {
            let script = self.script.lock().expect("no test panics with it");
            Stats {
                in_progress: script.running,
            }
        }

        fn attribution(&self) -> Attribution {
            self.urls.attribution()
        }

        fn tile_size(&self) -> u32 {
            256
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            std::thread::sleep(self.drop_time);
        }
    }

    /// Have `map` build stand-ins from here on. Returns what each was built
    /// for, in order.
    pub(crate) fn on(map: &mut MapPanel, drop_time: Duration) -> Rc<RefCell<Vec<Urls>>> {
        with_script(map, drop_time, &Arc::default())
    }

    /// As [`on`], with what they do in `script`.
    pub(crate) fn with_script(
        map: &mut MapPanel,
        drop_time: Duration,
        script: &Arc<Mutex<Script>>,
    ) -> Rc<RefCell<Vec<Urls>>> {
        let script = Arc::clone(script);
        let built = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&built);
        map.build_with(move |urls, ctx| -> Downloader {
            log.borrow_mut().push(urls.clone());
            let gray = egui::ColorImage::filled([1, 1], egui::Color32::GRAY);
            Box::new(StandIn {
                urls: urls.clone(),
                drop_time,
                script: Arc::clone(&script),
                picture: ctx.load_texture("stand-in", gray, egui::TextureOptions::default()),
            })
        });
        built
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer::finger;
    use crate::tileserver::{Chosen, Deepest, TileServer};
    use egui_kittest::kittest::Queryable as _;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn the_view_fits_the_track() {
        let size = egui::vec2(800.0, 600.0);
        let point = Bounds {
            south: 47.0,
            west: 8.0,
            north: 47.0,
            east: 8.0,
        };
        assert!((fit_zoom(point, size) - 18.0).abs() < 1e-12);
        let field = Bounds {
            south: 47.0,
            west: 8.0,
            north: 47.005,
            east: 8.007,
        };
        let region = Bounds {
            south: 46.0,
            west: 7.0,
            north: 48.0,
            east: 10.0,
        };
        let world = Bounds {
            south: -80.0,
            west: -180.0,
            north: 80.0,
            east: 180.0,
        };
        let (f, r, w) = (
            fit_zoom(field, size),
            fit_zoom(region, size),
            fit_zoom(world, size),
        );
        assert!(f > r && r > w, "{f} {r} {w}");
        assert!((w - 2.0).abs() < 1e-12);
        assert!((14.0..=17.0).contains(&f), "{f}");
        // the smaller view zooms out
        assert!(fit_zoom(field, egui::vec2(200.0, 150.0)) < f);

        let c = center(field);
        assert!((c.y() - 47.0025).abs() < 1e-9 && (c.x() - 8.0035).abs() < 1e-9);
    }

    #[test]
    fn the_arrow_points_along_the_heading() {
        let at = Pos2::new(100.0, 100.0);
        let close = |a: Pos2, b: Pos2| a.distance(b) < 1e-3;
        // north is up the screen, east to the right
        let [tip, left, notch, right] = arrow(at, 0.0);
        assert!(close(tip, Pos2::new(100.0, 89.0)), "{tip:?}");
        assert!(left.y > at.y && right.y > at.y && notch.y > at.y);
        let [tip, ..] = arrow(at, 90.0);
        assert!(close(tip, Pos2::new(111.0, 100.0)), "{tip:?}");
        let [tip, ..] = arrow(at, 225.0);
        assert!(tip.x < at.x && tip.y > at.y, "south-west: {tip:?}");
    }

    /// The map with the logs open on it, and what it answered.
    struct Bench {
        map: MapPanel,
        /// A first, each with its offset.
        logs: Vec<(Arc<LoadedLog>, f64)>,
        /// The place of the one compared, B's being 1.
        compared: usize,
        cursor: Option<f64>,
        follow: bool,
        alone: bool,
        /// The server tiles come from, with the tiles on.
        server: Option<TileServer>,
        platform: Platform,
        asked: Option<Asked>,
    }

    impl Bench {
        fn new(logs: Vec<(Arc<LoadedLog>, f64)>) -> Self {
            Self {
                map: MapPanel::default(),
                logs,
                compared: 1,
                cursor: None,
                follow: false,
                alone: false,
                server: None,
                platform: Platform::Desktop,
                asked: None,
            }
        }

        fn id(&self, place: usize) -> LogId {
            self.logs[place].0.id
        }
    }

    fn on_map(logs: &[(Arc<LoadedLog>, f64)]) -> Vec<OpenLog> {
        logs.iter()
            .enumerate()
            .map(|(place, (log, offset))| OpenLog::at(place, Arc::clone(log), *offset))
            .collect()
    }

    /// `logs` as the map is given them, with the one at `compared`.
    fn on_view(logs: &[OpenLog], compared: usize, cursor: Option<f64>) -> OnView<'_> {
        OnView {
            logs,
            compared: logs.get(compared).map(|on| on.log.id),
            cursor,
            axis: TimeAxis::Boot,
            tiles: None,
            platform: Platform::Desktop,
            alone: false,
        }
    }

    type OnBench = egui_kittest::Harness<'static, Bench>;

    fn harness(bench: Bench) -> OnBench {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(600.0, 400.0))
            // short enough for a pinch to be as quick as a click
            .with_step_dt(0.05)
            .build_ui_state(
                |ui, bench: &mut Bench| {
                    let logs = on_map(&bench.logs);
                    let server = bench.server.as_ref();
                    let server = server.map(|server| server.server(bench.platform));
                    let view = OnView {
                        alone: bench.alone,
                        tiles: server.as_ref(),
                        platform: bench.platform,
                        ..on_view(&logs, bench.compared, bench.cursor)
                    };
                    let asked = bench.map.show(ui, &view, &mut bench.follow);
                    if asked.is_some() {
                        bench.asked = asked;
                    }
                },
                bench,
            );
        harness.run();
        harness
    }

    /// Where point `i` of the track at `place` was last drawn.
    fn drawn_at(harness: &OnBench, place: usize, i: usize) -> Pos2 {
        let bench = harness.state();
        let drawn = bench.map.tracks.of(bench.id(place));
        drawn
            .expect("the track has been drawn")
            .points()
            .find(|&(index, _)| index == i)
            .expect("the point is among those kept")
            .1
    }

    /// Press and let go at `at`.
    fn click_at(harness: &mut OnBench, at: Pos2) {
        harness.hover_at(at);
        harness.run();
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        harness.run();
    }

    /// Press and let go on track point `i` of the log at `place`.
    fn click_point(harness: &mut OnBench, place: usize, i: usize) {
        let at = drawn_at(harness, place, i);
        click_at(harness, at);
    }

    fn another(address: &str) -> TileServer {
        TileServer {
            chosen: Chosen::Another,
            address: address.to_string(),
            ..TileServer::default()
        }
    }

    const ADDRESS: &str = "https://example.com/{z}/{x}/{y}.png";

    type Built = std::rc::Rc<std::cell::RefCell<Vec<Urls>>>;
    type Shared = Arc<std::sync::Mutex<stand_in::Script>>;

    /// The map of a log with tiles from `server`, or from the stand-ins it
    /// builds for it, and what each of those was built for.
    fn with_server(server: TileServer) -> (OnBench, Built) {
        let (harness, built, _) = with_script(server, 0, Some(0));
        (harness, built)
    }

    /// As [`with_server`], with stand-ins that say `running` downloads run
    /// and give tiles from `up` levels up, and what they do.
    fn with_script(server: TileServer, running: usize, up: Option<u8>) -> (OnBench, Built, Shared) {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let mut bench = Bench {
            server: Some(server),
            ..Bench::new(vec![(Arc::new(log), 0.0)])
        };
        let script = Shared::default();
        *script.lock().unwrap() = stand_in::Script { running, up };
        let built = stand_in::with_script(&mut bench.map, Duration::ZERO, &script);
        (harness(bench), built, script)
    }

    /// Let `seconds` pass on the map.
    fn wait(harness: &mut OnBench, seconds: f64) {
        for _ in 0..(seconds / 0.05).ceil() as usize {
            harness.step();
        }
    }

    const NO_TILES: &str = "No tiles from example.com. Try again";
    const WAITING: &str = "Waiting for tiles from example.com";

    /// How many tiles were painted in the last frame.
    fn tiles_painted(harness: &OnBench) -> usize {
        let shapes = harness.output().shapes.iter();
        shapes
            .filter(|clipped| match &clipped.shape {
                egui::Shape::Mesh(mesh) => mesh.texture_id != egui::TextureId::default(),
                _ => false,
            })
            .count()
    }

    /// The texts painted in the last frame, as cut, and where.
    fn texts_painted(harness: &OnBench) -> Vec<(String, Rect)> {
        let shapes = harness.output().shapes.iter();
        shapes
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => {
                    let shown = text.galley.rows.iter().map(|row| row.text()).collect();
                    Some((shown, text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_line_says_no_tiles_come_and_a_click_on_it_asks_again() {
        let (mut harness, built, script) = with_script(another(ADDRESS), 0, None);
        assert!(harness.query_by_label(NO_TILES).is_none(), "not at once");
        harness.get_by_label("example.com");
        // nothing else would draw the frame the line comes in
        let due = |harness: &OnBench| {
            let views = &harness.output().viewport_output;
            views[&egui::ViewportId::ROOT].repaint_delay
        };
        assert!(due(&harness) <= Duration::from_secs(1));
        wait(&mut harness, 3.2);
        let line = harness.get_by_label(NO_TILES).rect();
        let map = harness.ctx.content_rect();
        assert!(map.contains_rect(line), "{line:?}");
        let texts = texts_painted(&harness);
        assert!(
            texts
                .iter()
                .any(|(text, _)| text == "No tiles from example.com.")
        );
        assert!(harness.query_by_label("example.com").is_none(), "no credit");
        assert!(due(&harness) > Duration::from_secs(60), "and it stays");

        // nothing asks again by itself
        wait(&mut harness, 20.0);
        assert_eq!(built.borrow().len(), 1);

        click_at(&mut harness, line.center());
        assert_eq!(built.borrow().len(), 2);
        assert_eq!(built.borrow()[0], built.borrow()[1]);
        assert!(harness.state().asked.is_none(), "no click on the map");
        // a new downloader's first second, with the line there throughout
        harness.get_by_label(WAITING);
        wait(&mut harness, 1.2);
        harness.get_by_label(NO_TILES);
        // the menu's item neither takes it away
        harness.state_mut().map.reload_tiles();
        harness.step();
        harness.get_by_label(WAITING);
        assert_eq!(built.borrow().len(), 3);

        script.lock().unwrap().up = Some(0);
        harness.run();
        assert!(harness.query_by_label(WAITING).is_none());
        harness.get_by_label("example.com");
        assert!(tiles_painted(&harness) > 0);
    }

    #[test]
    fn while_downloads_run_the_line_waits_and_offers_nothing() {
        let (mut harness, built, script) = with_script(another(ADDRESS), 4, None);
        wait(&mut harness, 3.2);
        harness.get_by_label(WAITING);
        wait(&mut harness, 20.0);
        let line = harness.get_by_label(WAITING).rect();
        // the way out with a server that never answers
        click_at(&mut harness, line.center());
        assert_eq!(built.borrow().len(), 2);
        script.lock().unwrap().running = 0;
        wait(&mut harness, 0.5);
        harness.get_by_label(WAITING);
        wait(&mut harness, 1.0);
        harness.get_by_label(NO_TILES);
    }

    #[test]
    fn a_new_server_and_tiles_turned_on_wait_afresh() {
        let (mut harness, _, _) = with_script(another(ADDRESS), 0, None);
        wait(&mut harness, 3.2);
        harness.get_by_label(NO_TILES);

        harness.state_mut().server = Some(TileServer::default());
        wait(&mut harness, 2.5);
        let osm = "No tiles from OpenStreetMap. Try again";
        assert!(harness.query_by_label(osm).is_none());
        harness.get_by_label("\u{a9} OpenStreetMap contributors");
        wait(&mut harness, 0.7);
        harness.get_by_label(osm);

        harness.state_mut().server = None;
        harness.run();
        assert!(harness.query_by_label(osm).is_none());
        harness.state_mut().server = Some(TileServer::default());
        wait(&mut harness, 2.5);
        assert!(harness.query_by_label(osm).is_none());
        wait(&mut harness, 0.7);
        harness.get_by_label(osm);
    }

    #[test]
    fn a_tile_enlarged_more_than_16_times_stands_in_until_the_line_comes() {
        let (harness, _, _) = with_script(another(ADDRESS), 0, Some(0));
        let zoom = harness.state().map.memory.zoom().round() as u8;
        drop(harness);
        // past the deepest zoom the 16 count from that level
        for (deepest, most) in [(22, 4), (zoom - 2, 6)] {
            let server = TileServer {
                deepest: Deepest::from(i64::from(deepest)),
                ..another(ADDRESS)
            };
            let (mut harness, _, _) = with_script(server.clone(), 0, Some(most));
            wait(&mut harness, 5.0);
            assert!(harness.query_by_label(NO_TILES).is_none(), "{deepest}");
            assert!(tiles_painted(&harness) > 0);

            let (mut harness, _, script) = with_script(server, 0, Some(most + 1));
            wait(&mut harness, 2.0);
            assert!(tiles_painted(&harness) > 0, "{deepest}: it stands in");
            assert!(harness.query_by_label(NO_TILES).is_none());
            wait(&mut harness, 1.5);
            harness.get_by_label(NO_TILES);
            assert_eq!(tiles_painted(&harness), 0, "{deepest}");
            script.lock().unwrap().up = Some(most);
            harness.run();
            assert!(harness.query_by_label(NO_TILES).is_none());
            assert!(tiles_painted(&harness) > 0);
        }
    }

    #[test]
    fn the_line_is_cut_at_the_servers_name_on_a_narrow_map() {
        let name = "a-long-name-of-a-server-for-tiles.example.com";
        let (mut harness, _, _) = with_script(
            another(&format!("https://{name}/{{z}}/{{x}}/{{y}}")),
            0,
            None,
        );
        harness.set_size(egui::vec2(200.0, 300.0));
        wait(&mut harness, 3.2);
        let label = format!("No tiles from {name}. Try again");
        let line = harness.get_by_label(&label).rect();
        assert!(harness.ctx.content_rect().contains_rect(line), "{line:?}");
        let texts = texts_painted(&harness);
        let (_, offer) = texts.iter().find(|(text, _)| text == TRY_AGAIN).unwrap();
        assert!(line.contains_rect(*offer), "{offer:?} in {line:?}");
        let (cut, says) = texts
            .iter()
            .find(|(text, _)| text.starts_with("No tiles from a-"))
            .unwrap();
        assert!(cut.ends_with('\u{2026}'), "{cut}");
        assert!(says.right() <= offer.left(), "{says:?} beside {offer:?}");

        harness.get_by_label(&label).hover();
        harness.run_steps(20);
        assert_eq!(harness.query_all_by_label_contains(name).count(), 2);
    }

    #[test]
    fn the_lines_hover_says_what_to_check() {
        let typed = another(ADDRESS);
        let plain = another("HTTP://example.com/{z}/{x}/{y}.png");
        let osm = TileServer::default();
        for (server, platform, address, page, scheme) in [
            (&typed, Platform::Desktop, true, false, false),
            (&typed, Platform::Browser, true, true, false),
            (&plain, Platform::Desktop, true, false, false),
            (&plain, Platform::Browser, true, true, true),
            (&osm, Platform::Desktop, false, false, false),
            (&osm, Platform::Browser, false, false, false),
        ] {
            let server = server.server(platform).unwrap();
            let hint = no_tiles_hint("", Line::NoTiles, &server, platform);
            assert!(hint.contains("connection") && hint.contains("asks again"));
            assert_eq!(hint.contains("the address"), address, "{hint}");
            assert_eq!(hint.contains("this area at this zoom"), address, "{hint}");
            assert_eq!(hint.contains("allow this page"), page, "{hint}");
            assert_eq!(hint.contains("starts with http."), scheme, "{hint}");
        }
        let (mut harness, _, _) = with_script(typed, 1, None);
        harness.state_mut().platform = Platform::Browser;
        wait(&mut harness, 3.2);
        harness.get_by_label(WAITING).hover();
        harness.run_steps(20);
        harness.get_by_label_contains("allow this page");
        harness.get_by_label_contains("load the page again");
        harness.state_mut().platform = Platform::Desktop;
        harness.run_steps(3);
        harness.get_by_label_contains("drops what is on its way");
    }

    #[test]
    fn a_downloader_is_built_for_another_server_and_when_asked_and_not_otherwise() {
        let (mut harness, built) = with_server(TileServer::default());
        let count = || built.borrow().len();
        assert_eq!(*built.borrow(), [Urls::OpenStreetMap]);
        harness.run_steps(3);
        assert_eq!(count(), 1);

        harness.state_mut().server = Some(another(ADDRESS));
        harness.run_steps(3);
        assert_eq!(count(), 2);
        assert!(matches!(built.borrow()[1], Urls::Another { .. }));

        // a credit says nothing of where tiles come from
        harness.state_mut().server.as_mut().unwrap().credit = "Example Maps".into();
        harness.run_steps(3);
        assert_eq!(count(), 2);
        harness.get_by_label("Example Maps");

        harness.state_mut().server.as_mut().unwrap().deepest = Deepest::from(12);
        harness.run_steps(3);
        assert_eq!(count(), 3);

        harness.state_mut().map.reload_tiles();
        harness.run_steps(3);
        assert_eq!(count(), 4);
        assert_eq!(built.borrow()[2], built.borrow()[3], "for the same tiles");

        // off, there is none, and asking for them afresh builds none
        harness.state_mut().server = None;
        harness.run_steps(3);
        harness.state_mut().map.reload_tiles();
        harness.run_steps(3);
        assert!(harness.state().map.tiles.is_none());
        assert_eq!(count(), 4);
        assert!(harness.query_by_label("Example Maps").is_none());
    }

    #[test]
    fn an_address_that_is_not_usable_draws_no_tiles_and_says_so() {
        let (mut harness, built) = with_server(another("example.com/{z}/{x}/{y}"));
        assert!(harness.state().map.tiles.is_none());
        assert!(built.borrow().is_empty(), "and OpenStreetMap least of all");
        harness.get_by_label(NOT_USABLE).hover();
        harness.run_steps(20);
        harness.get_by_label(NOT_USABLE_HINT);

        // one that was good and is no longer drops its downloader
        harness.state_mut().server = Some(another(ADDRESS));
        harness.run();
        assert!(harness.query_by_label(NOT_USABLE).is_none());
        assert_eq!(built.borrow().len(), 1);
        harness.state_mut().server = Some(another("nonsense"));
        harness.run();
        assert!(harness.state().map.tiles.is_none());
        assert_eq!(built.borrow().len(), 1);

        // with the tiles off the address is not in use
        harness.state_mut().server = None;
        harness.run();
        assert!(harness.query_by_label(NOT_USABLE).is_none());
    }

    #[test]
    fn a_credit_is_in_the_corner_as_typed_and_cut_short_on_a_narrow_map() {
        let (mut harness, _) = with_server(another(ADDRESS));
        // empty, the server's name
        let label = harness.get_by_label("example.com").rect();
        let map = harness.ctx.content_rect();
        assert!(map.contains_rect(label), "{label:?}");
        assert!(map.right() - label.right() < 30.0 && map.bottom() - label.bottom() < 30.0);

        // wide letters, which a guess from the text's length would cut
        for text in ["W W W W W W W W W W", "\u{a9} Example Maps, 2026"] {
            harness.state_mut().server.as_mut().unwrap().credit = text.into();
            harness.run();
            harness.get_by_label(text).hover();
            harness.run_steps(20);
            assert_eq!(harness.query_all_by_label(text).count(), 1, "cut: {text}");
        }

        harness.hover_at(Pos2::ZERO);
        let long = "Example Maps and everyone who gave them something. ".repeat(6);
        harness.state_mut().server.as_mut().unwrap().credit = long.clone();
        harness.run();
        let long = long.trim();
        let label = harness.get_by_label(long).rect();
        assert!(map.contains_rect(label), "{label:?}");
        harness.get_by_label(long).hover();
        harness.run_steps(20);
        assert_eq!(
            harness.query_all_by_label(long).count(),
            2,
            "whole on hover"
        );
    }

    #[test]
    fn openstreetmaps_credit_is_a_link_of_the_size_it_always_had() {
        let (mut harness, _) = with_server(TileServer::default());
        let text = "\u{a9} OpenStreetMap contributors";
        let rect = harness.get_by_label(text).rect();
        let map = harness.ctx.content_rect();
        assert!(map.contains_rect(rect));
        let boxes: Vec<Rect> = harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) => Some(shape.rect),
                _ => None,
            })
            .filter(|painted| painted.contains_rect(rect) && painted.height() < 20.0)
            .collect();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(boxes[0].size(), egui::vec2(185.0, 16.0));
        harness.get_by_label(text).click();
        let mut opened = None;
        for _ in 0..4 {
            harness.step();
            for command in &harness.output().platform_output.commands {
                if let egui::OutputCommand::OpenUrl(open) = command {
                    opened = Some(open.url.clone());
                }
            }
        }
        assert_eq!(
            opened.as_deref(),
            Some("https://www.openstreetmap.org/copyright")
        );
    }

    #[test]
    fn a_downloader_slow_to_drop_does_not_hold_the_window_up() {
        let (mut harness, _) = with_server(TileServer::default());
        let slow = Duration::from_secs(2);
        let built = stand_in::on(&mut harness.state_mut().map, slow);
        harness.state_mut().map.reload_tiles();
        harness.run();
        assert_eq!(built.borrow().len(), 1);

        let begun = Instant::now();
        harness.state_mut().map.reload_tiles();
        harness.step();
        harness.state_mut().server = Some(another(ADDRESS));
        harness.step();
        assert_eq!(built.borrow().len(), 3);
        harness.state_mut().server = None;
        harness.step();
        assert!(begun.elapsed() < slow, "{:?}", begun.elapsed());
    }

    #[test]
    fn follow_keeps_the_marker_in_view_until_the_map_is_moved_by_hand() {
        let log = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::bytes()),
            "test.bin".into(),
        );
        let track = log.track.clone();
        let point = |i: usize| lat_lon(track.lats[i], track.lons[i]);
        let at = |harness: &OnBench, i: usize| {
            let map = &harness.state().map;
            let center = map.memory.detached().expect("the map has been placed");
            same_view((map.memory.zoom(), center), (map.memory.zoom(), point(i)))
        };
        let mut harness = harness(Bench {
            follow: true,
            ..Bench::new(vec![(Arc::new(log), 0.0)])
        });
        // the whole track fitted in view, its ends inside Follow's reach:
        // the cursor on either end moves nothing
        let fitted = harness.state().map.memory.detached();
        for end in [2.05, 2.25] {
            harness.state_mut().cursor = Some(end);
            harness.run();
            assert_eq!(harness.state().map.memory.detached(), fitted);
            assert!(harness.state().follow);
        }

        // zoomed in on the first point, as by hand: Follow lets go
        let memory = &mut harness.state_mut().map.memory;
        memory.center_at(point(0));
        memory.set_zoom(21.0).unwrap();
        harness.run();
        assert!(!harness.state().follow);
        assert!(at(&harness, 0));

        // on again, with the cursor on the last point, now off screen: the
        // map centers on it and keeps the zoom
        harness.state_mut().follow = true;
        harness.run();
        assert!(at(&harness, 2));
        assert!((harness.state().map.memory.zoom() - 21.0).abs() < 1e-9);
        assert!(harness.state().follow);
        // the marker still in view: nothing moves, and Follow holds
        harness.run();
        assert!(at(&harness, 2));
        assert!(harness.state().follow);

        // a drag of the map, as a changed center, turns it off
        harness.state_mut().map.memory.center_at(point(1));
        harness.run();
        assert!(!harness.state().follow);
        harness.state_mut().cursor = Some(2.05);
        harness.run();
        assert!(at(&harness, 1));

        // and Fit, the app's own move, leaves it on
        harness.state_mut().follow = true;
        harness.run();
        harness.state_mut().map.refit(Fit::Always);
        harness.run();
        assert!(harness.state().follow);
    }

    /// A log whose track is `POS` points at `(seconds, latitude,
    /// longitude)`.
    fn track_log(points: &[(f64, f64, f64)]) -> Arc<LoadedLog> {
        named_track("t.bin", points)
    }

    fn named_track(name: &str, points: &[(f64, f64, f64)]) -> Arc<LoadedLog> {
        let bytes = crate::model::testlog::track_bytes(points);
        let log = dflog::Log::from_bytes(&bytes);
        Arc::new(LoadedLog::build(log, name.into()))
    }

    /// A's three points going north-east from 47 N 8 E, a second apart
    /// from 1 s.
    fn a_log() -> Arc<LoadedLog> {
        track_log(&[(1.0, 47.0, 8.0), (2.0, 47.001, 8.001), (3.0, 47.002, 8.002)])
    }

    /// B's three points 0.01 degrees north of A's, from 10 s; its first
    /// on A's last.
    fn b_log() -> Arc<LoadedLog> {
        track_log(&[
            (10.0, 47.002, 8.002),
            (11.0, 47.011, 8.001),
            (12.0, 47.012, 8.002),
        ])
    }

    /// C's three points 0.01 degrees south of A's, from 20 s.
    fn c_log() -> Arc<LoadedLog> {
        track_log(&C_TRACK)
    }

    const C_TRACK: [(f64, f64, f64); 3] = [
        (20.0, 46.99, 8.0),
        (21.0, 46.991, 8.001),
        (22.0, 46.992, 8.002),
    ];

    fn pair() -> Bench {
        Bench::new(vec![(a_log(), 0.0), (b_log(), -8.0)])
    }

    fn three() -> Bench {
        Bench::new(vec![(a_log(), 0.0), (b_log(), -8.0), (c_log(), -19.0)])
    }

    #[test]
    fn two_tracks_share_the_view_and_either_draws_alone() {
        let mut harness = harness(pair());
        harness.get_by_label("Track from POS (3 points)");
        harness.get_by_label("B from POS (3 points)");
        // Fit, and the first view, take in both
        let fitted = harness.state().map.memory.detached().unwrap();
        assert!((fitted.y() - 47.006).abs() < 1e-9, "{fitted:?}");
        let zoom = harness.state().map.memory.zoom();
        assert!(
            zoom < fit_zoom(a_log().track.bounds().unwrap(), egui::vec2(600.0, 380.0)),
            "{zoom}"
        );
        // no legend for a pair
        assert!(harness.query_by_label("Fold the legend").is_none());

        // B's alone, where A has no track
        harness.state_mut().logs[0].0 = track_log(&[]);
        harness.state_mut().map.reload();
        harness.run();
        assert!(
            harness
                .query_by_label("Track from POS (3 points)")
                .is_none()
        );
        harness.get_by_label("B from POS (3 points)");
        // and neither
        harness.state_mut().logs[1].0 = track_log(&[]);
        harness.run();
        harness.get_by_label_contains("No position in either log");
        harness.state_mut().logs.push((track_log(&[]), 0.0));
        harness.run();
        harness.get_by_label_contains("No position in any of the logs");
        harness.state_mut().logs.truncate(1);
        harness.run();
        harness.get_by_label_contains("No position in this log");
    }

    #[test]
    fn a_click_on_a_track_seeks_by_its_own_clock_and_a_first_where_two_meet() {
        let mut harness = harness(pair());
        let id = |harness: &OnBench, place: usize| harness.state().id(place);
        // a point of B's alone: its time on B's clock, B's
        click_point(&mut harness, 1, 2);
        let b = id(&harness, 1);
        assert_eq!(harness.state().asked, Some(Asked::Seek(b, 12.0)));
        // A's last point, where B's first lies too: A's comes first
        click_point(&mut harness, 0, 2);
        let a = id(&harness, 0);
        assert_eq!(harness.state().asked, Some(Asked::Seek(a, 3.0)));

        // a second B inside A's bounds, under the same view: its points
        // are placed afresh and a click reads its own times
        let other = track_log(&[(20.0, 47.0005, 8.0015), (21.0, 47.0015, 8.0005)]);
        harness.state_mut().logs[1] = (other, 0.0);
        harness.run();
        click_point(&mut harness, 1, 1);
        let b = id(&harness, 1);
        assert_eq!(harness.state().asked, Some(Asked::Seek(b, 21.0)));

        // and with a third log, C's on C's
        harness.state_mut().logs.push((c_log(), -19.0));
        harness.state_mut().map.reload();
        harness.run();
        click_point(&mut harness, 2, 1);
        let c = id(&harness, 2);
        assert_eq!(harness.state().asked, Some(Asked::Seek(c, 21.0)));
    }

    #[test]
    fn a_finger_seeks_by_a_tap_and_moves_the_map_by_a_swipe() {
        let view = |harness: &OnBench| {
            let memory = &harness.state().map.memory;
            (memory.zoom(), memory.detached().unwrap())
        };
        for count in 1..=3 {
            let mut bench = three();
            bench.logs.truncate(count);
            let mut harness = harness(bench);
            let last = count - 1;
            let (id, time) = (harness.state().id(last), [3.0, 12.0, 22.0][last]);
            let at = drawn_at(&harness, last, 2);
            finger::tap(&mut harness, at);
            assert_eq!(
                harness.state_mut().asked.take(),
                Some(Asked::Seek(id, time))
            );
            // away from every track it asks for nothing
            let off = Pos2::new(560.0, 200.0);
            finger::tap(&mut harness, off);
            assert_eq!(harness.state().asked, None);
            // a swipe from the track moves the map, and is no tap
            let before = view(&harness);
            finger::swipe(&mut harness, at, off);
            assert_eq!(harness.state().asked, None);
            assert!(!same_view(view(&harness), before));
        }
    }

    #[test]
    fn a_pinch_from_a_track_is_no_tap() {
        for lift in finger::Lift::ALL {
            let mut harness = harness(three());
            let b = harness.state().id(1);
            let zoom = |harness: &OnBench| harness.state().map.memory.zoom();
            let before = zoom(&harness);
            // so little that the track stays under the first finger
            let at = drawn_at(&harness, 1, 2);
            finger::pinch(&mut harness, at, egui::Vec2::splat(4.0), lift);
            assert!(zoom(&harness) > before, "{lift:?}");
            let now = drawn_at(&harness, 1, 2);
            assert!(now.distance(at) < HIT_DISTANCE, "{lift:?}: {now:?}");
            assert_eq!(harness.state().asked, None, "{lift:?}");
            // and the next tap is one again
            finger::tap(&mut harness, now);
            let asked = harness.state().asked;
            assert_eq!(asked, Some(Asked::Seek(b, 12.0)), "{lift:?}");
        }
    }

    #[test]
    fn a_finger_picks_from_the_legend_folds_it_and_scrolls_it() {
        let mut bench = three();
        for _ in 3..12 {
            bench.logs.push((c_log(), 0.0));
        }
        let mut harness = harness(bench);
        harness.set_size(egui::vec2(436.0, 200.0));
        harness.run();
        let view = harness.state().map.memory.detached();
        let row = harness.get_by_label("B t.bin").rect();
        finger::tap(&mut harness, row.center());
        let b = harness.state().id(1);
        assert_eq!(
            harness.state_mut().asked.take(),
            Some(Asked::Compare(b)),
            "the row, not a track under it"
        );
        let from = harness.state().map.legend.unwrap().center();
        finger::swipe(&mut harness, from, from - egui::vec2(0.0, 60.0));
        let scrolled = row.top() - harness.get_by_label("B t.bin").rect().top();
        assert!(scrolled > 20.0, "{scrolled}");
        let fold = harness.get_by_label("Fold the legend").rect().center();
        finger::tap(&mut harness, fold);
        harness.get_by_label("Open the legend");
        assert_eq!(harness.state().asked, None);
        assert_eq!(harness.state().map.memory.detached(), view);
    }

    #[test]
    fn of_two_tracks_side_by_side_the_nearer_is_meant() {
        // strips of 60 points a meter or two apart, going north; D lies
        // so close to C that the pointer cannot tell them apart
        let strip = |lon: f64, from: f64| {
            let points: Vec<(f64, f64, f64)> = (0..60)
                .map(|i| (from + f64::from(i), 47.0 + f64::from(i) * 2e-5, lon))
                .collect();
            (track_log(&points), 0.0)
        };
        let mut harness = harness(Bench::new(vec![
            strip(8.0, 100.0),
            strip(8.000_03, 200.0),
            strip(8.000_06, 300.0),
            strip(8.000_068, 400.0),
        ]));
        let at = |harness: &OnBench, place: usize| drawn_at(harness, place, 30);
        let apart = at(&harness, 1).x - at(&harness, 0).x;
        assert!((TOGETHER..HIT_DISTANCE / 2.0).contains(&apart), "{apart}");
        let meant = |harness: &mut OnBench, at: Pos2| {
            click_at(harness, at);
            let Some(Asked::Seek(id, _)) = harness.state_mut().asked.take() else {
                panic!("no seek at {at:?}");
            };
            (0..4).find(|&place| harness.state().id(place) == id)
        };
        for place in [0, 1, 2] {
            let near = at(&harness, place) + egui::vec2(apart * 0.2, 0.0);
            assert_eq!(meant(&mut harness, near), Some(place));
        }
        // where two lie together, the one compared comes first
        harness.state_mut().compared = 3;
        harness.run();
        let there = at(&harness, 2);
        let between = at(&harness, 3).x - there.x;
        assert!((0.5..TOGETHER).contains(&between), "{between}");
        assert_eq!(meant(&mut harness, there), Some(3));
    }

    #[test]
    fn between_two_points_of_a_track_its_neighbor_is_not_meant() {
        // A's two points are far apart, and C's first is beside the middle
        // of A's line, closer than either
        let mut harness = harness(Bench::new(vec![
            (track_log(&[(1.0, 47.0, 8.0), (2.0, 47.002, 8.0)]), 0.0),
            (track_log(&[(1.0, 47.0, 8.002), (2.0, 47.002, 8.002)]), 0.0),
            (
                track_log(&[(1.0, 47.001, 8.000_05), (2.0, 47.001, 8.001)]),
                0.0,
            ),
        ]));
        let beside = drawn_at(&harness, 2, 0);
        let on_a = Pos2::new(drawn_at(&harness, 0, 0).x, beside.y);
        let apart = beside.x - on_a.x;
        assert!((TOGETHER..HIT_DISTANCE).contains(&apart), "{apart}");
        click_at(&mut harness, on_a);
        assert_eq!(harness.state().asked, None);
        // on C's own point it is
        click_at(&mut harness, beside);
        let c = harness.state().id(2);
        assert_eq!(harness.state().asked, Some(Asked::Seek(c, 1.0)));
        // and on A's, A
        click_point(&mut harness, 0, 1);
        let a = harness.state().id(0);
        assert_eq!(harness.state().asked, Some(Asked::Seek(a, 2.0)));
    }

    #[test]
    fn a_vehicle_outside_its_logs_time_waits_at_the_end_of_its_track() {
        // the log starts at 0.5 s, before its track does
        let log = a_log();
        let look = |time: f64| Marker::among_others(&log, time, 0.0).unwrap();
        assert_eq!((look(0.2).index, look(0.2).look), (0, Look::Hollow));
        assert_eq!(look(0.6).index, 0);
        assert!(matches!(look(0.6).look, Look::Arrow(Some(_))));
        assert_eq!(look(2.1).index, 1);
        assert!(matches!(look(2.1).look, Look::Arrow(Some(_))));
        assert_eq!((look(3.5).index, look(3.5).look), (2, Look::Hollow));
        assert_eq!(Marker::among_others(&track_log(&[]), 0.5, 0.0), None);
        // in a pair B's is a ring, and only where its track is, or a point's
        // time away while the log goes on
        let ring = |time: f64| Marker::of_pair(&log, time, 0.0);
        assert_eq!(ring(0.4), None);
        assert_eq!(ring(0.6).map(|m| m.index), Some(0));
        let there = Marker {
            index: 1,
            look: Look::Ring,
        };
        assert_eq!(ring(2.1), Some(there));
        assert_eq!(ring(3.5), None);
        // points 0.2 s apart: the log has started, its track has not
        let quick = track_log(&[(1.0, 47.0, 8.0), (1.2, 47.001, 8.001), (1.4, 47.002, 8.002)]);
        let ring = |time: f64| Marker::of_pair(&quick, time, 0.0).map(|m| m.index);
        assert_eq!((ring(0.7), ring(0.9)), (None, Some(0)));
    }

    #[test]
    fn a_vehicle_is_there_at_the_very_ends_of_its_log_however_it_is_moved() {
        let log = a_log();
        let range = log.time_range().unwrap();
        let times = &log.track.times;
        // without a range nothing past the ends counts, to hide a rounding
        let bare = |time: f64, offset: f64| nearest_in_reach(times, time, offset, None);
        for i in 0..200 {
            let offset = 995.0 + f64::from(i) * 0.137;
            assert_eq!(bare(times[0] + offset, offset), Some(0), "{offset}");
            assert_eq!(bare(times[2] + offset, offset), Some(2), "{offset}");
            for time in [range.start() + offset, range.end() + offset] {
                let look = Marker::among_others(&log, time, offset).unwrap().look;
                assert!(matches!(look, Look::Arrow(_)), "{offset}: {time}");
            }
            for (index, time) in [(0, *range.start()), (0, times[0]), (2, times[2])] {
                let marker = Marker::of_pair(&log, time + offset, offset);
                assert_eq!(marker.map(|m| m.index), Some(index), "{offset}");
            }
        }
    }

    #[test]
    fn past_its_end_as_marker_is_hollow_once_another_log_is_open() {
        let of_a = |logs: &[(Arc<LoadedLog>, f64)], cursor: f64| {
            let logs = on_map(logs);
            let shown = in_order(&on_view(&logs, 1, Some(cursor)));
            assert_eq!(shown[0].on.letter, Letter::A);
            shown[0].marker.unwrap()
        };
        let mut logs = vec![(a_log(), 0.0)];
        assert!(matches!(of_a(&logs, 9.0).look, Look::Arrow(_)));
        for _ in 0..2 {
            logs.push((a_log(), 8.0));
            let past = Marker {
                index: 2,
                look: Look::Hollow,
            };
            assert_eq!(of_a(&logs, 9.0), past);
            assert_eq!(of_a(&logs, 0.2).look, Look::Hollow);
            assert!(matches!(of_a(&logs, 2.1).look, Look::Arrow(Some(_))));
        }
    }

    #[test]
    fn colors_are_each_logs_own_from_the_third_log_on() {
        let bench = three();
        let logs = on_map(&bench.logs);
        // C compared: A first, then it, then the rest by letter
        let view = on_view(&logs, 2, Some(2.0));
        let shown = in_order(&view);
        let letters: String = shown.iter().map(|s| s.on.letter.to_string()).collect();
        assert_eq!(letters, "ACB");
        assert_eq!(
            shown.iter().map(|s| s.color).collect::<Vec<_>>(),
            [Letter::A, Letter::of_other(1), Letter::B].map(Letter::color)
        );
        assert_eq!(
            shown.iter().map(|s| s.width).collect::<Vec<_>>(),
            [LINE, LINE, THIN_LINE]
        );
        // each at its own time: A's 2 s is C's 21 s
        assert!(shown.iter().all(|s| s.marker.unwrap().index < 3));
        assert_eq!(shown[1].marker.unwrap().index, 1);

        // a pair, and A alone, look as they did: a lighter orange and a ring
        let view = on_view(&logs[..2], 1, Some(3.0));
        let shown = in_order(&view);
        assert_eq!(shown[0].color, Letter::A.color());
        assert!(matches!(shown[0].marker.unwrap().look, Look::Arrow(_)));
        assert_eq!((shown[1].color, shown[1].width), (PAIR_COLOR, LINE));
        assert_eq!(shown[1].marker.unwrap().look, Look::Ring);
        let shown = in_order(&on_view(&logs[..1], 1, None));
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].marker, None);
    }

    /// The text on the map, painted rather than laid out in widgets.
    fn painted(harness: &OnBench) -> Vec<String> {
        harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn several_logs_are_named_in_a_legend_and_by_their_markers() {
        let vehicle = LoadedLog::build(
            dflog::Log::from_bytes(&crate::model::testlog::vehicle_bytes("MAV_SYSID", 4.0)),
            "ground.bin".into(),
        );
        let mut bench = three();
        bench.logs.push((Arc::new(vehicle), 0.0));
        bench.cursor = Some(2.0);
        let mut harness = harness(bench);
        harness.get_by_label("3 tracks");
        assert!(
            harness
                .query_by_label("Track from POS (3 points)")
                .is_none()
        );
        harness.get_by_label("A t.bin");
        harness.get_by_label("D ID 4 ground.bin no track");
        // each letter in the legend and, with a track, at its marker
        let count = |harness: &OnBench, letter: &str| {
            painted(harness)
                .iter()
                .filter(|text| *text == letter)
                .count()
        };
        for (letter, times) in [("A", 2), ("B", 2), ("C", 2), ("D", 1)] {
            assert_eq!(count(&harness, letter), times, "{letter}");
        }

        // A's row asks for nothing, another's to compare it
        harness.get_by_label("A t.bin").click();
        harness.run();
        assert_eq!(harness.state().asked, None);
        harness.get_by_label("C t.bin").click();
        harness.run();
        let c = harness.state().id(2);
        assert_eq!(harness.state().asked, Some(Asked::Compare(c)));

        // folded, the letters stay and the names go
        harness.get_by_label("Fold the legend").click();
        harness.run();
        assert!(harness.query_by_label("C t.bin").is_none());
        assert_eq!(count(&harness, "D"), 1);
        // and it stays so where the map has the window to itself, where it
        // would start out so
        harness.state_mut().alone = true;
        harness.run();
        harness.get_by_label("Open the legend").click();
        harness.run();
        harness.get_by_label("C t.bin");
        harness.state_mut().map.folded = None;
        harness.run();
        assert!(harness.query_by_label("C t.bin").is_none());
        harness.get_by_label("Open the legend");
    }

    #[test]
    fn the_legend_keeps_to_its_half_of_the_map_and_its_wheel_and_drags_to_itself() {
        let named = "a-log-with-a-name-as-long-as-some-ground-stations-make-them.bin";
        let mut bench = three();
        for place in 3..12 {
            let log = named_track(&format!("{place}-{named}"), &C_TRACK);
            bench.logs.push((log, 0.0));
        }
        let mut harness = harness(bench);
        harness.set_size(egui::vec2(436.0, 260.0));
        harness.run();
        harness.run();
        let legend = harness.state().map.legend.expect("a legend");
        assert!(legend.width() <= 420.0 / 2.0, "{legend:?}");
        assert!(legend.bottom() < 260.0 - 24.0, "{legend:?}");
        let view = |harness: &OnBench| {
            let memory = &harness.state().map.memory;
            (memory.zoom(), memory.detached().unwrap())
        };
        let wheel = |harness: &mut OnBench, modifiers: egui::Modifiers| {
            harness.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                source: egui::MouseWheelSource::Wheel,
                delta: egui::vec2(0.0, -60.0),
                phase: egui::TouchPhase::Move,
                modifiers,
            });
            // the wheel's scroll is spread over some frames
            harness.run_steps(20);
        };
        let before = view(&harness);
        let first = harness.get_by_label("B t.bin").rect();
        // the wheel over it scrolls the rows and leaves the map
        harness.hover_at(legend.center());
        harness.run();
        wheel(&mut harness, egui::Modifiers::NONE);
        assert!(same_view(view(&harness), before));
        let scrolled = first.top() - harness.get_by_label("B t.bin").rect().top();
        assert!(scrolled > 20.0, "{scrolled}");
        // as does the wheel with Ctrl, which zooms the map elsewhere
        wheel(&mut harness, egui::Modifiers::CTRL);
        assert!(same_view(view(&harness), before));
        // and a drag from beside its button leaves it too
        let from = Pos2::new(legend.left() + 8.0, legend.bottom() - 8.0);
        harness.drag_at(from);
        harness.run();
        harness.hover_at(from + egui::vec2(120.0, 0.0));
        harness.run();
        harness.drop_at(from + egui::vec2(120.0, 0.0));
        harness.run();
        assert!(same_view(view(&harness), before));
        // elsewhere the wheel moves the map, and with Ctrl zooms it
        harness.hover_at(Pos2::new(380.0, 150.0));
        harness.run();
        wheel(&mut harness, egui::Modifiers::NONE);
        assert!(!same_view(view(&harness), before));
        assert!((view(&harness).0 - before.0).abs() < 1e-9);
        wheel(&mut harness, egui::Modifiers::CTRL);
        assert!((view(&harness).0 - before.0).abs() > 0.01);
        // a map with next to no room for it still draws, open and folded
        for folded in [false, true] {
            harness.state_mut().map.folded = Some(folded);
            for size in [(60.0, 300.0), (24.0, 80.0), (400.0, 50.0), (18.0, 18.0)] {
                harness.set_size(size.into());
                harness.run_steps(3);
            }
        }
    }

    #[test]
    fn a_fit_for_a_log_that_lands_later_leaves_a_view_that_was_moved() {
        let mut harness = harness(pair());
        let center = |harness: &OnBench| harness.state().map.memory.detached().unwrap();
        let of_pair = center(&harness);
        // C lands, with nobody having moved the map: it takes in C
        harness.state_mut().logs.push((c_log(), 0.0));
        harness.state_mut().map.refit(Fit::IfUnmoved);
        harness.run();
        let of_three = center(&harness);
        assert!(of_three.y() < of_pair.y() - 0.001, "{of_three:?}");
        // moved, it stays, and the one after does not come back to it
        let mine = lat_lon(47.0, 8.0);
        harness.state_mut().map.memory.center_at(mine);
        harness.run();
        for _ in 0..2 {
            harness.state_mut().map.refit(Fit::IfUnmoved);
            harness.run();
            assert_eq!(center(&harness), mine);
        }
        // a fit asked for outright is not taken back by the lesser one
        harness.state_mut().map.refit(Fit::Always);
        harness.state_mut().map.refit(Fit::IfUnmoved);
        harness.run();
        assert_eq!(center(&harness), of_three);
    }

    #[test]
    fn a_hovered_point_reads_on_its_own_log_clock() {
        use crate::demo::{self, Flight};

        let flight = |f: Flight| {
            LoadedLog::build(
                dflog::Log::from_source(demo::bytes(f).into()),
                f.name().into(),
            )
        };
        let logs = [Flight::A, Flight::B].map(|f| (Arc::new(flight(f)), 0.0));
        let logs = on_map(&logs);
        let view = OnView {
            axis: TimeAxis::Utc,
            ..on_view(&logs, 1, None)
        };
        let shown = in_order(&view);
        let (a, b) = (point_label(&shown[0], 0), point_label(&shown[1], 0));
        // each log's first point after its origin, at 22 s since its boot:
        // A's at 14:30:22, B's two hours later on B's own clock
        assert!(a.starts_with("2026-05-14 14:30:22.0"), "{a}");
        assert!(b.starts_with("B 2026-05-14 16:30:22.0"), "{b}");
        assert!(b.ends_with(", 306.0 m"), "{b}");
    }

    #[test]
    fn follow_takes_the_compared_log_where_a_has_no_track() {
        let b = b_log();
        let track = &b.track;
        let mut bench = pair();
        bench.logs[0].0 = track_log(&[]);
        bench.cursor = Some(2.0);
        bench.follow = true;
        let mut harness = harness(bench);
        let point = |i: usize| lat_lon(track.lats[i], track.lons[i]);
        // zoomed in on B's first point, as by hand: Follow lets go
        let memory = &mut harness.state_mut().map.memory;
        memory.center_at(point(0));
        memory.set_zoom(21.0).unwrap();
        harness.run();
        assert!(!harness.state().follow);
        // on again, the cursor at 4 s is B's 12 s, its last point
        harness.state_mut().follow = true;
        harness.state_mut().cursor = Some(4.0);
        harness.run();
        let at = |harness: &OnBench| {
            let map = &harness.state().map;
            (map.memory.zoom(), map.memory.detached().unwrap())
        };
        assert!(same_view(at(&harness), (at(&harness).0, point(2))));

        // a third log is on the map, and not followed
        harness.state_mut().logs[1].0 = track_log(&[]);
        harness.state_mut().logs.push((c_log(), 0.0));
        harness.run();
        assert!(same_view(at(&harness), (at(&harness).0, point(2))));
        assert!(harness.state().follow);
    }

    /// What twelve tracks cost, in milliseconds a frame: survey flights of
    /// 30 minutes over one field at 10 Hz and at 25, on a map of 700 by 800
    /// points, still and while it is dragged. Run on demand, in release:
    /// `cargo test --release -p aftermission -- --ignored map_cost --nocapture`
    #[test]
    #[ignore = "measures the map's cost; run on demand"]
    fn map_cost() {
        for hz in [10_u32, 25] {
            let survey = |vehicle: u32| {
                // strips of 60 s at 10 m/s, 20 m apart, each vehicle beside
                // the last, with some wind
                let points: Vec<(f64, f64, f64)> = (0..1800 * hz)
                    .map(|n| {
                        let t = f64::from(n) / f64::from(hz);
                        let strip = (t / 60.0).floor();
                        let along = t % 60.0;
                        let along = if strip % 2.0 == 0.0 {
                            along
                        } else {
                            60.0 - along
                        };
                        let wind = 0.2 * (t * 0.7).sin() + 0.1 * (t * 3.1).sin();
                        let north = (along * 10.0 + wind) / 111_000.0;
                        let east = f64::from(vehicle) * 600.0 + strip * 20.0 + wind;
                        (t, 47.0 + north, 8.0 + east / 75_700.0)
                    })
                    .collect();
                (track_log(&points), 0.0)
            };
            let logs: Vec<(Arc<LoadedLog>, f64)> = (0..12).map(survey).collect();
            let logs = on_map(&logs);
            let mut map = MapPanel::default();
            let ctx = egui::Context::default();
            let frame = |map: &mut MapPanel, i: usize| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(700.0, 800.0))),
                    time: Some(i as f64 / 60.0),
                    ..Default::default()
                };
                let view = on_view(&logs, 1, Some(5.0 + i as f64 / 60.0));
                let start = std::time::Instant::now();
                let mut output = ctx.run_ui(input, |ui| {
                    map.show(ui, &view, &mut false);
                });
                output.textures_delta.clear();
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                start.elapsed().as_secs_f64() * 1000.0
            };
            let median = |map: &mut MapPanel, label: &str, step: &dyn Fn(&mut MapPanel)| {
                let mut times: Vec<f64> = (0..200)
                    .map(|i| {
                        step(map);
                        frame(map, i)
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                println!(
                    "{hz} Hz, {label}: median {:.2} ms, p95 {:.2} ms",
                    times[times.len() / 2],
                    times[times.len() * 95 / 100]
                );
            };
            let drag = |map: &mut MapPanel| {
                let at = map.memory.detached().unwrap();
                map.memory.center_at(lat_lon(at.y(), at.x() + 1e-6));
            };
            median(&mut map, "still", &|_| ());
            median(&mut map, "dragged", &drag);
            let zoom = map.memory.zoom() + 3.0;
            map.memory.set_zoom(zoom).unwrap();
            median(&mut map, "three levels closer, still", &|_| ());
            median(&mut map, "three levels closer, dragged", &drag);
        }
    }
}
