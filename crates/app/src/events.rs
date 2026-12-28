//! The events panel: the log's messages, errors, events, mode changes and
//! parameter changes in one list, in time order, a click on a row seeking
//! the plot and the map to its time, and a seek from the map or a
//! parameter change, or playback reaching the next event, bringing its
//! row into view. The events of the logs open beside it can join the list
//! at their times on A's clock: those of the one log beside A by a toggle,
//! and with more open, those of the one compared or of every log, as a menu
//! says.

use dflog::time::TimeBase;
use egui::{Color32, Rect, RichText, pos2};

use crate::app::ToolbarRows;
use crate::filter::Filter;
use crate::legend;
use crate::letter::Letter;
use crate::model::{Event, EventKind, LogId};
use crate::others::OpenLog;
use crate::settings::{Settings, TimeAxis};
use crate::timefmt;

/// The kinds of event, in the order the panel offers them.
const KINDS: [EventKind; 5] = [
    EventKind::Message,
    EventKind::Error,
    EventKind::Event,
    EventKind::Mode,
    EventKind::Param,
];

/// Whose events the list holds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Whose {
    /// A's alone.
    #[default]
    A,
    /// A's and those of the log compared with it.
    Compared,
    /// Those of every log open.
    All,
}

impl Whose {
    const ALL: [Whose; 3] = [Whose::A, Whose::Compared, Whose::All];

    /// The menu's words for it, with `compared` the log compared with A.
    fn label(self, compared: Letter) -> String {
        match self {
            Whose::A => "A's events".into(),
            Whose::Compared => format!("A's and {compared}'s events"),
            Whose::All => "Every log's events".into(),
        }
    }
}

/// The panel's state: which kinds are listed, whose, and a text filter.
#[derive(Debug)]
pub struct EventsPanel {
    /// Per kind of [`KINDS`].
    shown: [bool; 5],
    /// Whose events are listed while other logs are open beside A.
    whose: Whose,
    /// Whether the person chose that. Until they do, each log that opens
    /// sets it.
    chosen: bool,
    /// The logs whose events were listed last frame: with others, the list
    /// has other rows, and its scroll position means nothing among them.
    listed: Vec<LogId>,
    filter: String,
    /// The event highlighted last frame, by its log and its place in that
    /// log's events, so a filter or a toggle that renumbers the rows is
    /// not playback reaching another.
    highlighted: Option<(LogId, usize)>,
    /// The scope the panel was last drawn in, which its scroll position
    /// goes by, and the frame.
    drawn: Option<(egui::Id, u64)>,
    /// The list is back in sight, or holds other logs' events than before,
    /// and has yet to scroll to the row the cursor got to meanwhile.
    catch_up: bool,
    /// What the list was scrolled by, while playback leaves it where it
    /// was put.
    held_by: Option<Hand>,
}

/// What scrolled the list by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hand {
    /// The wheel or a drag: the hold lasts while the pointer stays over
    /// the list.
    Pointer,
    /// A finger: lifted, it leaves no pointer to stay over the list or to
    /// leave it, so the hold lasts until a seek the list follows, the list
    /// catching up with the cursor, or a touch outside it.
    Finger,
}

impl Default for EventsPanel {
    fn default() -> Self {
        Self {
            // parameter changes start hidden: a mission upload can log
            // dozens
            shown: KINDS.map(|kind| kind != EventKind::Param),
            whose: Whose::default(),
            chosen: false,
            listed: Vec::new(),
            filter: String::new(),
            highlighted: None,
            drawn: None,
            catch_up: false,
            held_by: None,
        }
    }
}

/// One row of the list: an event, with its time on A's clock, where it
/// sits in the list.
#[derive(Clone, Copy)]
struct Row<'a> {
    /// Whose event it is.
    of: &'a OpenLog,
    /// Its place in its log's events.
    index: usize,
    time: f64,
    event: &'a Event,
}

/// How the rows of a list look, all of them alike.
struct RowLook {
    axis: TimeAxis,
    /// The clock their times read through.
    a_clock: Option<TimeBase>,
    /// Whether they give the date on the UTC axis.
    dated: bool,
    /// Whether each has its log's letter in its log's color, as with three
    /// logs or more open and more than one listed. A pair is told apart by
    /// the lighter rows of the one beside A.
    lettered: bool,
}

/// The least width of a list whose rows give the date on the UTC axis: in
/// less it would leave no room for the message.
const DATED_WIDTH: f32 = 400.0;

impl RowLook {
    /// Draw `row`, highlighted if `is_current`.
    fn show(&self, ui: &mut egui::Ui, row: &Row<'_>, is_current: bool) -> egui::Response {
        let e = row.event;
        let letter = row.of.letter;
        let of_a = letter == Letter::A;
        let time = if self.dated {
            timefmt::stamp(self.a_clock, row.time)
        } else {
            timefmt::clock(self.a_clock, row.time, 0.001)
        };
        let whose = if self.lettered {
            format!("{letter} ")
        } else {
            letter.prefix()
        };
        let before = format!("{time}  {:<4} ", kind_tag(e.kind));
        let text = format!("{before}{whose}{}", e.text);
        let mut label = RichText::new(text).monospace();
        let color = if of_a || self.lettered {
            row_color(e.kind, ui.visuals())
        } else {
            Some(row_color_b(e.kind, ui.visuals()))
        };
        // the current row keeps the highlight's own text color:
        // red or gray on its blue is hard to read
        if let Some(color) = color
            && !is_current
        {
            label = label.color(color);
        }
        let mut response = ui.selectable_label(is_current, label);
        if self.lettered {
            // over the letter in the text, which stays for a
            // screen reader
            let into = ui.spacing().button_padding.x + letter_middle(ui, &before);
            let at = pos2(response.rect.left() + into, response.rect.center().y);
            if is_current {
                let edge = ui.visuals().selection.stroke.color;
                legend::chip_on_highlight(ui.painter(), at, letter, edge);
            } else {
                legend::chip(ui.painter(), at, letter);
            }
        }
        // a message cut off shows whole on hover, and on a
        // long press on a touch screen
        if response
            .intrinsic_size()
            .is_some_and(|whole| whole.x > response.rect.width() + 0.5)
        {
            response = response.on_hover_text(e.text.as_str());
        }
        if !of_a {
            let own_clock = row.of.log.wall_clock(self.axis);
            let own_time = timefmt::stamp(own_clock, e.time);
            response = response.on_hover_text(if self.lettered {
                format!("{}\n{letter}'s {own_time}", called(row.of))
            } else {
                format!("{letter}'s {own_time}")
            });
        }
        response
    }
}

impl EventsPanel {
    /// A log has opened beside A, and `open` are, A included. Until the person
    /// chooses, the list starts with A's events alone, and from three logs
    /// on with every log's: the other vehicles of a mission are what they
    /// were opened for. A log that closes changes nothing, so no events go
    /// but its own.
    pub fn opened(&mut self, open: usize) {
        if !self.chosen {
            self.whose = if open > 2 { Whose::All } else { Whose::A };
        }
    }

    #[cfg(test)]
    pub(crate) fn set_filter(&mut self, filter: &str) {
        self.filter = filter.to_string();
    }

    /// The list, with the kind toggles and the filter above it. The row
    /// last passed by `cursor` is highlighted. `follow` says a seek has
    /// moved the cursor: the highlighted row is scrolled into view, or
    /// the top when the cursor is before every row, and `follow` is
    /// cleared, unless the filters leave no rows, when it waits for them.
    /// While `playing`, the list scrolls to each event the cursor reaches,
    /// a pointer resting over it included, until the list is scrolled by
    /// hand: then it stays where it was put while the pointer stays over
    /// the panel, so it can be read at any speed, and follows again once
    /// the pointer leaves. The cursor's own moves, as the pointer sweeps the
    /// plot, leave the list where it is. A list back in sight scrolls to
    /// the highlighted row if that is another than before, or if the list
    /// is in another place, as after a phone is turned; and so does one
    /// that holds the events of other logs than before.
    ///
    /// The events are those of `logs`, A first, and of the one `compared`
    /// with it, or of all of them, as was chosen, each at its time moved
    /// onto A's clock. The kind toggles and the filter apply to all. The
    /// one log open beside A has its rows tagged by its letter and lighter.
    /// From three open on, when more than one is listed, every row has its
    /// log's letter, A's too, in the log's color. Hovering a row of another
    /// log than A gives its time on that log's own clock. `toolbar` says
    /// how the toggles and the filter are laid out. The time of a clicked
    /// row is returned, on its own log's clock, with whose event it is, to
    /// seek to.
    #[expect(
        clippy::too_many_arguments,
        reason = "what the list shows each frame, each from another owner"
    )]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        logs: &[OpenLog],
        compared: Option<LogId>,
        settings: &Settings,
        cursor: Option<f64>,
        follow: &mut bool,
        playing: bool,
        toolbar: ToolbarRows,
    ) -> Option<(LogId, f64)> {
        // the panel's whole room: nothing is laid out in it yet
        self.note_hand_scroll(ui, ui.max_rect());
        let (place, frame) = (ui.scope_id(), ui.ctx().cumulative_frame_nr());
        let before = self.drawn.replace((place, frame));
        let moved = before.is_none_or(|(at, _)| at != place);
        let hidden = before.is_none_or(|(_, last)| frame > last + 1);
        // before the toolbar, whose one row can reach past the panel
        let width = ui.available_width();
        self.toolbar(ui, logs, toolbar);
        let listed = self.listed_of(logs, compared);
        let relisted = self.note_listed(&listed);
        let rows = self.rows(&listed);
        if rows.is_empty() {
            ui.weak(self.why_empty(&listed));
            // the panel keeps its height: it stores what its content used
            ui.take_available_space();
            self.highlighted = None;
            self.catch_up |= moved || hidden || relisted;
            return None;
        }
        // the row the cursor has passed most recently
        let current = cursor
            .map(|c| rows.partition_point(|row| row.time <= c))
            .and_then(|next| next.checked_sub(1));
        let highlighted = current.map(|row| (rows[row].of.log.id, rows[row].index));
        let reached = playing && highlighted != self.highlighted && self.held_by.is_none();
        // no cursor yet, no place to go to
        self.catch_up |=
            current.is_some() && (moved || relisted || (hidden && highlighted != self.highlighted));
        self.highlighted = highlighted;
        // a cursor before every row has passed none: the top then. A list
        // dragged too short for a row keeps the follow for when it has room.
        let room = ui.available_height() >= ui.spacing().interact_size.y;
        let followed = room && std::mem::take(follow);
        let caught_up = room && std::mem::take(&mut self.catch_up);
        // a seek followed is where the finger that swiped meant to go: the
        // hold it left, which no pointer leaving ends, ends there; out of
        // sight, the list has lost its place to the cursor's
        if (followed || caught_up) && self.held_by == Some(Hand::Finger) {
            self.held_by = None;
        }
        let scroll_to = (room && (reached || followed || caught_up)).then(|| current.unwrap_or(0));
        let look = RowLook {
            axis: settings.time_axis,
            a_clock: logs
                .first()
                .and_then(|a| a.log.wall_clock(settings.time_axis)),
            dated: width >= DATED_WIDTH,
            lettered: logs.len() > 2 && listed.len() > 1,
        };

        let mut seek = None;
        let row_height = ui.spacing().interact_size.y;
        // the list takes the height the panel gives it, as the parameter
        // table does, so switching tabs does not resize the panel
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .min_scrolled_height(0.0)
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                // every row is one line high, which a message wrapped in a
                // narrow panel would not be
                ui.set_max_width(width);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                if let Some(index) = scroll_to {
                    // the row's place in the list, whether or not it is
                    // among the rows drawn: the scroll area lays the drawn
                    // ones out from `range.start`
                    let step = row_height + ui.spacing().item_spacing.y;
                    let top = ui.max_rect().top() + (index as f32 - range.start as f32) * step;
                    let row =
                        Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=top + row_height);
                    ui.scroll_to_rect(row, None);
                }
                for index in range {
                    let row = rows[index];
                    let response = look.show(ui, &row, current == Some(index));
                    if response.clicked() {
                        seek = Some((row.of.log.id, row.event.time));
                    }
                }
            });
        seek
    }

    /// The menu of whose events to list, while three logs or more are
    /// open. Its words are cut short where there is no room for them.
    pub fn whose_menu(&mut self, ui: &mut egui::Ui, logs: &[OpenLog], compared: Option<LogId>) {
        let compared = logs.iter().find(|open| compared == Some(open.log.id));
        let Some(compared) = compared.filter(|_| logs.len() > 2) else {
            return;
        };
        let width = ui.spacing().combo_width.min(ui.available_width());
        egui::ComboBox::from_id_salt("whose_events")
            .selected_text(self.whose.label(compared.letter))
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                for whose in Whose::ALL {
                    let label = whose.label(compared.letter);
                    if ui.selectable_label(self.whose == whose, label).clicked() {
                        self.choose(whose);
                    }
                }
            })
            .response
            .on_hover_text("Whose events the list shows, at their times on A's clock");
    }

    /// List the events of `whose`, as the person asks.
    fn choose(&mut self, whose: Whose) {
        self.whose = whose;
        self.chosen = true;
    }

    /// The toggles of the kinds, that of B's events while it is the one log
    /// open beside A, and the filter.
    fn toolbar(&mut self, ui: &mut egui::Ui, logs: &[OpenLog], rows: ToolbarRows) {
        crate::app::toolbar(ui, rows, |ui| {
            for (kind, shown) in KINDS.iter().zip(&mut self.shown) {
                ui.toggle_value(shown, kind_name(*kind));
            }
            if let [_, b] = logs {
                let events = format!("{}'s events", b.letter);
                let mut with_b = self.whose != Whose::A;
                if ui
                    .toggle_value(&mut with_b, &events)
                    .on_hover_text(format!("{events} too, at their times on A's clock"))
                    .changed()
                {
                    // every log's, so they stay when a third log opens
                    self.choose(if with_b { Whose::All } else { Whose::A });
                }
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter events")
                    .desired_width(180.0),
            );
        });
    }

    /// Note a scroll by hand: the wheel with the pointer over `panel`, or
    /// a drag that began in it, a swipe included. The user scrolls the
    /// list, and keeps it until the pointer leaves. A drag from elsewhere,
    /// as of the transport's slider or the panel's edge, scrolls nothing,
    /// wherever it ends; and a finger lifted leaves no pointer, which
    /// keeps the hold.
    fn note_hand_scroll(&mut self, ui: &egui::Ui, panel: egui::Rect) {
        let pointed_at = ui.rect_contains_pointer(panel);
        let (scrolling, touching, gone) = ui.input(|i| {
            let wheel = pointed_at && i.smooth_scroll_delta != egui::Vec2::ZERO;
            let drag = i.pointer.is_decidedly_dragging()
                && i.pointer
                    .press_origin()
                    .is_some_and(|at| panel.contains(at));
            (
                wheel || drag,
                i.any_touches(),
                i.pointer.latest_pos().is_none(),
            )
        });
        if scrolling {
            self.held_by = Some(if touching {
                Hand::Finger
            } else {
                Hand::Pointer
            });
        } else if !(pointed_at || (gone && self.held_by == Some(Hand::Finger))) {
            self.held_by = None;
        }
    }

    /// Why no event of `listed` is in the list.
    fn why_empty(&self, listed: &[&OpenLog]) -> &'static str {
        let one = listed.len() < 2;
        let mut events = listed.iter().flat_map(|open| &open.log.events).peekable();
        if events.peek().is_none() {
            if one {
                "No messages, errors or events in this log."
            } else {
                "No messages, errors or events in these logs."
            }
        } else if !events.any(|e| self.is_shown(e.kind)) {
            // parameter changes start hidden, and may be all a log has
            if one {
                "Every kind this log has is toggled off."
            } else {
                "Every kind these logs have is toggled off."
            }
        } else {
            "Nothing matches."
        }
    }

    /// Those of `logs`, A first, whose events are listed.
    fn listed_of<'a>(&self, logs: &'a [OpenLog], compared: Option<LogId>) -> Vec<&'a OpenLog> {
        let listed = |open: &&OpenLog| {
            open.letter == Letter::A
                || match self.whose {
                    Whose::A => false,
                    Whose::Compared => compared == Some(open.log.id),
                    Whose::All => true,
                }
        };
        logs.iter().filter(listed).collect()
    }

    /// Whether the logs `listed` are others than last frame's.
    fn note_listed(&mut self, listed: &[&OpenLog]) -> bool {
        let ids: Vec<LogId> = listed.iter().map(|open| open.log.id).collect();
        // whichever is A
        let same = ids.len() == self.listed.len() && ids.iter().all(|id| self.listed.contains(id));
        self.listed = ids;
        !same
    }

    /// The events of `listed` that the kind toggles and the filter let
    /// through, moved onto A's clock, in time order; of any at the same
    /// time, those of the log listed first come first. Each log's events
    /// are in time order already, so they merge in one pass, as they do
    /// each frame.
    fn rows<'a>(&self, listed: &[&'a OpenLog]) -> Vec<Row<'a>> {
        let filter = Filter::new(&self.filter);
        let of = |of: &'a OpenLog| {
            of.log
                .events
                .iter()
                .enumerate()
                .filter(|(_, e)| self.is_shown(e.kind) && filter.matches(&e.text))
                .map(move |(index, event)| Row {
                    of,
                    index,
                    time: event.time + of.offset,
                    event,
                })
        };
        let mut logs: Vec<_> = listed.iter().map(|open| of(open).peekable()).collect();
        let mut rows = Vec::new();
        loop {
            // the log whose next event is the earliest
            let mut next: Option<(usize, f64)> = None;
            for (place, events) in logs.iter_mut().enumerate() {
                if let Some(row) = events.peek()
                    && next.is_none_or(|(_, time)| row.time < time)
                {
                    next = Some((place, row.time));
                }
            }
            let Some(row) = next.and_then(|(place, _)| logs[place].next()) else {
                return rows;
            };
            rows.push(row);
        }
    }

    fn is_shown(&self, kind: EventKind) -> bool {
        KINDS
            .iter()
            .position(|k| *k == kind)
            .is_some_and(|i| self.shown[i])
    }
}

/// How far into a row's text the middle of the letter that follows
/// `before` is.
fn letter_middle(ui: &egui::Ui, before: &str) -> f32 {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let width = |text: String| {
        let galley = ui
            .painter()
            .layout_no_wrap(text, font.clone(), Color32::PLACEHOLDER);
        galley.size().x
    };
    width(format!("{before}A")) - width("A".into()) / 2.0
}

/// A log's letter, its vehicle's system ID where it has one, and its name:
/// `C, ID 3, flight.bin`.
fn called(open: &OpenLog) -> String {
    match open.log.sysid() {
        Some(id) => format!("{}, ID {id}, {}", open.letter, open.name),
        None => format!("{}, {}", open.letter, open.name),
    }
}

/// The toggle's caption.
fn kind_name(kind: EventKind) -> &'static str {
    match kind {
        EventKind::Message => "Messages",
        EventKind::Error => "Errors",
        // not "Events": the bottom panel's tab has that name
        EventKind::Event => "Vehicle events",
        EventKind::Mode => "Modes",
        EventKind::Param => "Parameter changes",
    }
}

/// The text color of a row that is not the current one: errors red, and
/// the default for the rest.
fn row_color(kind: EventKind, visuals: &egui::Visuals) -> Option<egui::Color32> {
    (kind == EventKind::Error).then_some(visuals.error_fg_color)
}

/// The same for a row of the one log open beside A, which is lighter than
/// A's.
fn row_color_b(kind: EventKind, visuals: &egui::Visuals) -> egui::Color32 {
    match kind {
        EventKind::Error => visuals.error_fg_color.gamma_multiply(B_ERROR_OPACITY),
        _ => visuals.weak_text_color(),
    }
}

/// The short tag in front of a row, from the record type it came from.
fn kind_tag(kind: EventKind) -> &'static str {
    match kind {
        EventKind::Message => "MSG",
        EventKind::Error => "ERR",
        EventKind::Event => "EV",
        EventKind::Mode => "MODE",
        EventKind::Param => "PARM",
    }
}

/// B's errors, weaker than A's and still readable.
const B_ERROR_OPACITY: f32 = 0.8;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LoadedLog;
    use dflog::Log;
    use dflog::access::Value;
    use dflog::write::LogWriter;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use std::sync::Arc;

    #[test]
    fn b_s_errors_are_weaker_than_a_s_and_readable() {
        for visuals in crate::style::both_visuals() {
            let (back, error) = (visuals.panel_fill, visuals.error_fg_color);
            let drawn = back.blend(error.gamma_multiply(B_ERROR_OPACITY));
            let ratio = crate::style::contrast(drawn, back);
            assert!(ratio >= 4.5, "dark {}: {ratio}", visuals.dark_mode);
            assert!(ratio < crate::style::contrast(error, back));
        }
    }

    /// The list finds a row by its place times the height it gives each,
    /// so text that needs more would put every row off.
    #[test]
    fn a_row_s_text_fits_its_height() {
        let mut harness = Harness::new_ui(|ui| {
            crate::style::apply(ui.ctx());
            ui.set_style(ui.ctx().global_style());
            for text in [
                RichText::new("0:01.000  MSG").monospace(),
                RichText::new("WP_SPD"),
            ] {
                let height = ui.selectable_label(false, text).rect.height();
                assert!(height <= ui.spacing().interact_size.y, "{height}");
            }
        });
        harness.run();
    }

    /// A log with sixty numbered messages, one a second from 1 s.
    fn notes() -> LoadedLog {
        let mut w = LogWriter::new();
        w.define(1, "MSG", "QZ", &["TimeUS", "Message"]).unwrap();
        for i in 0..60u64 {
            w.record(
                "MSG",
                &[
                    Value::U64(1_000_000 * (i + 1)),
                    Value::Str(format!("note {i:02}")),
                ],
            )
            .unwrap();
        }
        LoadedLog::build(Log::from_source(w.into_bytes().into()), "notes.bin".into())
    }

    /// `logs` as the panel is given them, the first as A, none moved.
    fn open<const N: usize>(logs: [LoadedLog; N]) -> Vec<OpenLog> {
        let placed = logs.into_iter().enumerate();
        placed
            .map(|(place, log)| OpenLog::at(place, Arc::new(log), 0.0))
            .collect()
    }

    /// The panel with what it shows and what it answered.
    struct Bench {
        panel: EventsPanel,
        /// The logs open, A first.
        logs: Vec<OpenLog>,
        /// The place among them of the one compared with A.
        compared: usize,
        settings: Settings,
        cursor: Option<f64>,
        /// A seek has moved the cursor, as the app reports it.
        follow: bool,
        playing: bool,
        seek: Option<f64>,
        /// The top of the list's viewport, where row 0 sits unscrolled.
        top: f32,
        /// The bottom of the list's viewport, where the panel's room ends.
        bottom: f32,
    }

    /// Put the cursor at `time` by a seek, as the map does.
    fn seek_to(harness: &mut Harness<'_, Bench>, time: f64) {
        let state = harness.state_mut();
        state.cursor = Some(time);
        state.follow = true;
        harness.run();
    }

    /// Where note `i` is drawn, when it is among the rows drawn.
    fn row(harness: &Harness<'_, Bench>, i: usize) -> Option<egui::Rect> {
        harness
            .query_by_label_contains(&format!("note {i:02}"))
            .map(|node| node.rect())
    }

    /// The height of a strip above the list, as the app's tabs are, for
    /// a drag to start from.
    const STRIP: f32 = 40.0;

    /// Whether note `i` is wholly inside the list's viewport.
    fn in_view(harness: &Harness<'_, Bench>, i: usize) -> bool {
        let Bench { top, bottom, .. } = *harness.state();
        row(harness, i).is_some_and(|r| r.top() >= top - 0.5 && r.bottom() <= bottom + 0.5)
    }

    /// Whether note `i` is wholly above the viewport: nothing of it shows.
    fn above(harness: &Harness<'_, Bench>, i: usize) -> bool {
        let top = harness.state().top;
        row(harness, i).is_none_or(|r| r.bottom() <= top + 0.5)
    }

    /// Whether note `i` is wholly below the viewport: nothing of it shows.
    fn below(harness: &Harness<'_, Bench>, i: usize) -> bool {
        let bottom = harness.state().bottom;
        row(harness, i).is_none_or(|r| r.top() >= bottom - 0.5)
    }

    #[test]
    fn a_seek_scrolls_the_list_to_its_row_and_a_click_does_not() {
        let bench = Bench {
            panel: EventsPanel::default(),
            logs: open([notes()]),
            compared: 0,
            settings: Settings::default(),
            cursor: None,
            follow: false,
            playing: false,
            seek: None,
            top: 0.0,
            bottom: 0.0,
        };
        // a short panel, so most rows are off the end of the list; the
        // scroll animates over a few frames
        let mut harness = Harness::builder()
            .with_size(egui::vec2(600.0, 200.0))
            .with_max_steps(60)
            .build_ui_state(
                |ui, bench: &mut Bench| {
                    bench.bottom = ui.max_rect().bottom();
                    let seek = bench.panel.show(
                        ui,
                        &bench.logs,
                        None,
                        &bench.settings,
                        bench.cursor,
                        &mut bench.follow,
                        bench.playing,
                        ToolbarRows::One,
                    );
                    if let Some((_, time)) = seek {
                        bench.seek = Some(time);
                    }
                },
                bench,
            );
        harness.run();
        // unscrolled, row 0 marks where the viewport starts
        let top = row(&harness, 0).unwrap().top();
        harness.state_mut().top = top;
        assert!(in_view(&harness, 0));
        assert!(row(&harness, 45).is_none(), "off the end of the list");

        // the pointer sweeping the plot moves the cursor with no seek:
        // the list stays where it is
        harness.state_mut().cursor = Some(30.5);
        harness.run();
        assert!(in_view(&harness, 0));

        // a seek from the map: the list scrolls just far enough for the
        // row it highlights, the last it shows
        seek_to(&mut harness, 45.5);
        assert!(!harness.state().follow, "the list took the seek");
        assert!(in_view(&harness, 44), "note 44 highlighted");
        assert!(below(&harness, 45), "no further");
        assert!(above(&harness, 0));

        // a click on a row in view seeks, and the cursor the app moves
        // there leaves the list where it is
        let before = row(&harness, 42).unwrap();
        harness.get_by_label_contains("note 42").click();
        harness.run();
        let seek = harness.state().seek.unwrap();
        assert!((seek - 43.0).abs() < 1e-9, "{seek}");
        // the app does not ask the list to follow its own click
        harness.state_mut().cursor = Some(seek);
        harness.run();
        assert_eq!(row(&harness, 42), Some(before));

        // a seek up the list scrolls just far enough for its row, the
        // first it shows
        seek_to(&mut harness, 4.5);
        assert!(in_view(&harness, 3), "note 03 highlighted");
        assert!(above(&harness, 2), "no further");

        // a seek to before every row goes to the top
        seek_to(&mut harness, 45.5);
        seek_to(&mut harness, 0.5);
        assert!(in_view(&harness, 0));

        // with nothing to list the seek waits, and is followed once the
        // filter lets rows through again
        harness.state_mut().panel.set_filter("no such note");
        harness.run();
        seek_to(&mut harness, 45.5);
        assert!(harness.state().follow, "kept for when rows show");
        harness.state_mut().panel.set_filter("");
        harness.run();
        assert!(!harness.state().follow);
        assert!(in_view(&harness, 44));
    }

    /// [`notes`], with an error half a second before each note.
    fn notes_and_errors() -> LoadedLog {
        let mut w = LogWriter::new();
        w.define(1, "MSG", "QZ", &["TimeUS", "Message"]).unwrap();
        w.define(2, "ERR", "QBB", &["TimeUS", "Subsys", "ECode"])
            .unwrap();
        for i in 0..60u64 {
            w.record(
                "ERR",
                &[
                    Value::U64(1_000_000 * (i + 1) - 500_000),
                    Value::U64(3),
                    Value::U64(0),
                ],
            )
            .unwrap();
            w.record(
                "MSG",
                &[
                    Value::U64(1_000_000 * (i + 1)),
                    Value::Str(format!("note {i:02}")),
                ],
            )
            .unwrap();
        }
        LoadedLog::build(Log::from_source(w.into_bytes().into()), "both.bin".into())
    }

    /// The list of the notes-and-errors log, playing from its start and
    /// drawn once, unscrolled: its first row, an error, marks where the
    /// viewport starts.
    fn playing() -> Harness<'static, Bench> {
        let bench = Bench {
            panel: EventsPanel::default(),
            logs: open([notes_and_errors()]),
            compared: 0,
            settings: Settings::default(),
            cursor: Some(0.2),
            follow: false,
            playing: true,
            seek: None,
            top: 0.0,
            bottom: 0.0,
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(600.0, 200.0))
            .with_max_steps(60)
            .build_ui_state(
                |ui, bench: &mut Bench| {
                    bench.bottom = ui.max_rect().bottom();
                    ui.add_space(STRIP);
                    ui.scope(|ui| {
                        bench.panel.show(
                            ui,
                            &bench.logs,
                            None,
                            &bench.settings,
                            bench.cursor,
                            &mut bench.follow,
                            bench.playing,
                            ToolbarRows::One,
                        );
                    });
                },
                bench,
            );
        harness.run();
        let top = harness
            .get_all_by_label_contains("ERR ")
            .map(|node| node.rect().top())
            .fold(f32::INFINITY, f32::min);
        harness.state_mut().top = top;
        harness
    }

    /// Where a drag of the list starts: its middle.
    fn middle(harness: &Harness<'_, Bench>) -> egui::Pos2 {
        egui::pos2(
            300.0,
            f32::midpoint(harness.state().top, harness.state().bottom),
        )
    }

    /// A finger's drag down the list from its middle, in three steps of
    /// 20 px, lifted at the end, so the pointer is gone.
    fn swipe(harness: &mut Harness<'_, Bench>) {
        let middle = middle(harness);
        let touch = |phase| egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(0),
            phase,
            pos: middle,
            force: None,
        };
        harness.event(touch(egui::TouchPhase::Start));
        harness.hover_at(middle);
        harness.run();
        harness.drag_at(middle);
        harness.run();
        for step in 1..=3u8 {
            harness.hover_at(middle + egui::vec2(0.0, 20.0 * f32::from(step)));
            harness.run();
        }
        harness.event(egui::Event::PointerButton {
            pos: middle + egui::vec2(0.0, 60.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.event(touch(egui::TouchPhase::End));
        harness.event(egui::Event::PointerGone);
        harness.run();
    }

    #[test]
    fn while_playing_the_list_keeps_up_with_each_event_reached() {
        let mut harness = playing();
        let middle = middle(&harness);

        // playing, the cursor reaching note 44 brings it into view, with
        // no seek to follow
        harness.state_mut().cursor = Some(45.2);
        harness.run();
        assert!(in_view(&harness, 44));

        // a pointer resting over the list leaves it following
        harness.hover_at(middle);
        harness.run();
        harness.state_mut().cursor = Some(47.2);
        harness.run();
        assert!(in_view(&harness, 46));

        // scrolled back to the top by hand, the pointer over the list
        // holds it there while events pass
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, 10_000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert!(in_view(&harness, 0));
        harness.state_mut().cursor = Some(50.2);
        harness.run();
        assert!(in_view(&harness, 0));

        // with the pointer gone, a toggle that renumbers the rows reaches
        // no new event, and the list stays
        harness.event(egui::Event::PointerGone);
        harness.run();
        harness.state_mut().panel.shown[1] = false;
        harness.run();
        assert!(in_view(&harness, 0));

        // the next event reached brings the list along again
        harness.state_mut().cursor = Some(51.2);
        harness.run();
        assert!(in_view(&harness, 50));
        assert!(above(&harness, 0));

        // a drag over the list, as of its scroll bar, holds it too, while
        // the pointer stays over it: released there, events pass it by
        harness.hover_at(middle);
        harness.run();
        harness.drag_at(middle);
        harness.run();
        for step in 1..=3u8 {
            harness.hover_at(middle + egui::vec2(0.0, 20.0 * f32::from(step)));
            harness.run();
        }
        harness.event(egui::Event::PointerButton {
            pos: middle + egui::vec2(0.0, 60.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        harness.state_mut().cursor = Some(55.2);
        harness.run();
        assert!(in_view(&harness, 50));
        assert!(below(&harness, 54));
        // and the pointer gone, the next event brings it along
        harness.event(egui::Event::PointerGone);
        harness.run();
        harness.state_mut().cursor = Some(56.2);
        harness.run();
        assert!(in_view(&harness, 55));

        // paused, events reached leave the list where it is
        harness.state_mut().playing = false;
        harness.state_mut().cursor = Some(10.2);
        harness.run();
        assert!(in_view(&harness, 55));
    }

    #[test]
    fn a_drag_from_above_the_list_is_no_scroll_of_it() {
        let mut harness = playing();
        harness.state_mut().cursor = Some(45.2);
        harness.run();
        assert!(in_view(&harness, 44));

        // pressed above the list, as on the transport's slider, and
        // released in it: no scroll of the list, which follows on with
        // the pointer resting over it
        let above = egui::pos2(300.0, STRIP / 2.0);
        let middle = middle(&harness);
        harness.hover_at(above);
        harness.run();
        harness.drag_at(above);
        harness.run();
        for step in 1..=3u8 {
            let y = above.y + (middle.y - above.y) * f32::from(step) / 3.0;
            harness.hover_at(egui::pos2(300.0, y));
            harness.run();
        }
        harness.event(egui::Event::PointerButton {
            pos: middle,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert_eq!(harness.state().panel.held_by, None);
        harness.state_mut().cursor = Some(47.2);
        harness.run();
        assert!(in_view(&harness, 46));
    }

    #[test]
    fn a_swipe_holds_the_list_until_a_seek_it_follows() {
        let mut harness = playing();
        harness.state_mut().cursor = Some(45.2);
        harness.run();
        assert!(in_view(&harness, 44));

        // a swipe scrolls the list back by hand; the finger lifted leaves
        // no pointer to leave the list, and the hold stays through the
        // events reached
        swipe(&mut harness);
        assert_eq!(harness.state().panel.held_by, Some(Hand::Finger));
        harness.state_mut().cursor = Some(48.2);
        harness.run();
        assert!(below(&harness, 47));

        // until a seek the list follows: there, and along again after
        harness.state_mut().follow = true;
        harness.run();
        assert!(in_view(&harness, 47));
        assert_eq!(harness.state().panel.held_by, None);
        harness.state_mut().cursor = Some(49.2);
        harness.run();
        assert!(in_view(&harness, 48));
    }

    #[test]
    fn a_swipe_holds_the_list_until_it_catches_up_with_the_cursor() {
        let mut harness = playing();
        harness.state_mut().cursor = Some(45.2);
        harness.run();
        swipe(&mut harness);
        assert_eq!(harness.state().panel.held_by, Some(Hand::Finger));

        // some frames without the list, in which playback went on
        let (_, frame) = harness.state_mut().panel.drawn.as_mut().unwrap();
        *frame -= 2;
        harness.state_mut().cursor = Some(48.2);
        harness.run();
        assert!(in_view(&harness, 47));
        assert_eq!(harness.state().panel.held_by, None);
        harness.state_mut().cursor = Some(49.2);
        harness.run();
        assert!(in_view(&harness, 48));
    }

    #[test]
    fn a_list_with_no_room_keeps_the_follow() {
        let bench = Bench {
            panel: EventsPanel::default(),
            logs: open([notes()]),
            compared: 0,
            settings: Settings::default(),
            cursor: Some(45.5),
            follow: true,
            playing: false,
            seek: None,
            top: 0.0,
            bottom: 0.0,
        };
        // room for the toggles and not a row under them
        let mut harness = Harness::builder()
            .with_size(egui::vec2(600.0, 40.0))
            .build_ui_state(
                |ui, bench: &mut Bench| {
                    bench.panel.show(
                        ui,
                        &bench.logs,
                        None,
                        &bench.settings,
                        bench.cursor,
                        &mut bench.follow,
                        bench.playing,
                        ToolbarRows::One,
                    );
                },
                bench,
            );
        harness.run();
        assert!(harness.state().follow, "kept for when the list has room");
    }

    /// What `rows` list: whose, when on A's clock, and what.
    fn lines(rows: &[Row<'_>]) -> Vec<String> {
        rows.iter()
            .map(|r| format!("{} {:.1} {}", r.of.letter, r.time, r.event.text))
            .collect()
    }

    /// The rows the panel lists of `logs`, with the one at `compared`.
    fn rows_of<'a>(panel: &EventsPanel, logs: &'a [OpenLog], compared: usize) -> Vec<Row<'a>> {
        panel.rows(&panel.listed_of(logs, Some(logs[compared].log.id)))
    }

    #[test]
    fn b_events_join_the_list_at_their_moved_times() {
        // B moved 0.25 s later: its note 00 at 1.25 s, its first error at
        // 0.75 s, both among A's notes in time order
        let mut logs = open([notes(), notes_and_errors()]);
        logs[1].offset = 0.25;
        let mut panel = EventsPanel::default();
        // off by default, and none to list while B is not open
        assert_eq!(rows_of(&panel, &logs, 1).len(), 60);
        panel.choose(Whose::All);
        assert_eq!(rows_of(&panel, &logs[..1], 0).len(), 60);
        let rows = rows_of(&panel, &logs, 1);
        assert_eq!(rows.len(), 180);
        assert_eq!(
            lines(&rows[..4]),
            [
                "B 0.8 Compass: resolved",
                "A 1.0 note 00",
                "B 1.2 note 00",
                "B 1.8 Compass: resolved"
            ]
        );
        assert_eq!((rows[2].index, rows[2].event.time), (1, 1.0));
        // A's first where both have an event at the same time
        logs[1].offset = 0.0;
        let rows = rows_of(&panel, &logs, 1);
        assert_eq!(lines(&rows[1..3]), ["A 1.0 note 00", "B 1.0 note 00"]);

        // the kind toggles and the filter apply to both
        logs[1].offset = 0.25;
        panel.shown[1] = false;
        assert_eq!(rows_of(&panel, &logs, 1).len(), 120);
        panel.filter = "note 01".into();
        let rows = rows_of(&panel, &logs, 1);
        assert_eq!(lines(&rows), ["A 2.0 note 01", "B 2.2 note 01"]);
    }

    #[test]
    fn every_log_or_the_one_compared_is_listed_in_time_order_and_by_letter() {
        let mut logs = open([notes(), notes(), notes_and_errors(), notes()]);
        logs[1].offset = 0.5;
        logs[3].offset = -0.5;
        let mut panel = EventsPanel::default();
        panel.choose(Whose::All);
        assert_eq!(
            lines(&rows_of(&panel, &logs, 2)[..8]),
            [
                "C 0.5 Compass: resolved",
                "D 0.5 note 00",
                "A 1.0 note 00",
                "C 1.0 note 00",
                "B 1.5 note 00",
                "C 1.5 Compass: resolved",
                "D 1.5 note 01",
                "A 2.0 note 01",
            ]
        );
        // whichever is compared, the same rows
        assert_eq!(
            lines(&rows_of(&panel, &logs, 1)),
            lines(&rows_of(&panel, &logs, 2))
        );
        panel.choose(Whose::Compared);
        let whose = |compared: usize| -> Vec<Letter> {
            let listed = panel.listed_of(&logs, Some(logs[compared].log.id));
            listed.iter().map(|open| open.letter).collect()
        };
        assert_eq!(whose(1), [Letter::A, Letter::B]);
        assert_eq!(whose(3), [Letter::A, Letter::of_other(2)]);
        panel.choose(Whose::A);
        assert_eq!(rows_of(&panel, &logs, 3).len(), 60);
        // the kind toggles and the filter apply to every log
        panel.choose(Whose::All);
        panel.shown[1] = false;
        panel.filter = "note 07".into();
        assert_eq!(
            lines(&rows_of(&panel, &logs, 1)),
            [
                "D 7.5 note 07",
                "A 8.0 note 07",
                "C 8.0 note 07",
                "B 8.5 note 07"
            ]
        );
    }

    #[test]
    fn logs_that_open_say_whose_events_to_list_until_the_person_does() {
        let mut panel = EventsPanel::default();
        // B, C and D open, and then one beside a new A
        for (open, whose) in [
            (2, Whose::A),
            (3, Whose::All),
            (4, Whose::All),
            (2, Whose::A),
        ] {
            panel.opened(open);
            assert_eq!(panel.whose, whose, "{open}");
        }
        // chosen, it stays
        for whose in Whose::ALL {
            panel.choose(whose);
            for open in [2, 3] {
                panel.opened(open);
                assert_eq!(panel.whose, whose, "{open}");
            }
        }
    }

    /// The panel of `logs`, with the one at `compared`, 200 points high and
    /// drawn once.
    fn panel_of(logs: Vec<OpenLog>, compared: usize, whose: Whose) -> Harness<'static, Bench> {
        let mut panel = EventsPanel::default();
        panel.choose(whose);
        let bench = Bench {
            panel,
            logs,
            compared,
            settings: Settings::default(),
            cursor: None,
            follow: false,
            playing: false,
            seek: None,
            top: 0.0,
            bottom: 0.0,
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(600.0, 200.0))
            .with_max_steps(60)
            .build_ui_state(
                |ui, bench: &mut Bench| {
                    let compared = bench.logs.get(bench.compared).map(|open| open.log.id);
                    bench.bottom = ui.max_rect().bottom();
                    let seek = bench.panel.show(
                        ui,
                        &bench.logs,
                        compared,
                        &bench.settings,
                        bench.cursor,
                        &mut bench.follow,
                        bench.playing,
                        ToolbarRows::One,
                    );
                    if let Some((_, time)) = seek {
                        bench.seek = Some(time);
                    }
                },
                bench,
            );
        harness.run();
        harness
    }

    /// A log that says `text` a second after its boot, by the vehicle
    /// `sysid`.
    fn says(name: &str, text: &str, sysid: Option<f64>) -> LoadedLog {
        let mut w = LogWriter::new();
        w.define(1, "MSG", "QZ", &["TimeUS", "Message"]).unwrap();
        w.define(2, "PARM", "QNf", &["TimeUS", "Name", "Value"])
            .unwrap();
        if let Some(id) = sysid {
            let named = Value::Str("MAV_SYSID".into());
            w.record("PARM", &[Value::U64(0), named, Value::F64(id)])
                .unwrap();
        }
        w.record("MSG", &[Value::U64(1_000_000), Value::Str(text.into())])
            .unwrap();
        LoadedLog::build(Log::from_source(w.into_bytes().into()), name.into())
    }

    #[test]
    fn from_three_logs_on_every_row_has_its_letter_and_a_pair_keeps_its_look() {
        let logs = || {
            open([
                says("a.bin", "alpha", None),
                says("b.bin", "bravo", None),
                says("c.bin", "charlie", None),
            ])
        };
        let shows = |harness: &Harness<'_, Bench>, row: &str| {
            harness
                .query_by_label(&format!("0:01.000  MSG  {row}"))
                .is_some()
        };
        let harness = panel_of(logs(), 2, Whose::All);
        for row in ["A alpha", "B bravo", "C charlie"] {
            assert!(shows(&harness, row), "{row}");
        }
        let harness = panel_of(logs(), 2, Whose::Compared);
        assert!(shows(&harness, "A alpha") && shows(&harness, "C charlie"));
        assert!(harness.query_by_label_contains("bravo").is_none());
        // A's alone need none
        let harness = panel_of(logs(), 2, Whose::A);
        assert!(shows(&harness, "alpha"));
        assert!(harness.query_by_label_contains("charlie").is_none());
        // nor do A's in a pair, whichever of the two choices holds
        for whose in [Whose::Compared, Whose::All] {
            let mut two = logs();
            two.truncate(2);
            let harness = panel_of(two, 1, whose);
            assert!(shows(&harness, "alpha") && shows(&harness, "B bravo"));
        }
    }

    /// The filled squares and the outlines drawn at the size of a letter's
    /// mark, by their color, from the top.
    fn marks(harness: &Harness<'_, Bench>) -> (Vec<Color32>, Vec<Color32>) {
        let (mut fills, mut edges) = (Vec::new(), Vec::new());
        for clipped in &harness.output().shapes {
            if let egui::Shape::Rect(rect) = &clipped.shape
                && rect.rect.size() == egui::Vec2::splat(15.0)
            {
                if rect.stroke.is_empty() {
                    fills.push((rect.rect.top(), rect.fill));
                } else {
                    edges.push((rect.rect.top(), rect.stroke.color));
                }
            }
        }
        for marks in [&mut fills, &mut edges] {
            marks.sort_by(|x: &(f32, Color32), y| x.0.total_cmp(&y.0));
        }
        let colors = |marks: Vec<(f32, Color32)>| marks.into_iter().map(|(_, color)| color);
        (colors(fills).collect(), colors(edges).collect())
    }

    #[test]
    fn a_row_s_letter_is_on_its_log_s_color_and_outlined_where_highlighted() {
        let mut logs = open([
            says("a.bin", "alpha", None),
            says("b.bin", "bravo", None),
            says("c.bin", "charlie", None),
        ]);
        logs[1].offset = 1.0;
        logs[2].offset = 2.0;
        let letters = [Letter::A, Letter::B, Letter::of_other(1)];
        let mut harness = panel_of(logs, 1, Whose::All);
        assert_eq!(marks(&harness), (letters.map(Letter::color).into(), vec![]));
        // over the letter in the text: the mark's middle is the letter's
        let row = harness.get_by_label("0:01.000  MSG  A alpha").rect();
        let cell = (row.width() - 2.0 * harness.ctx.global_style().spacing.button_padding.x)
            / "0:01.000  MSG  A alpha".len() as f32;
        let at = harness.output().shapes.iter().find_map(|clipped| {
            if let egui::Shape::Rect(rect) = &clipped.shape {
                let is_mark = rect.fill == Letter::A.color();
                return is_mark.then(|| rect.rect.center().x);
            }
            None
        });
        let letter = row.left()
            + harness.ctx.global_style().spacing.button_padding.x
            + ("0:01.000  MSG  ".len() as f32 + 0.5) * cell;
        assert!((at.unwrap() - letter).abs() < 0.6, "{at:?}, {letter}");

        harness.state_mut().cursor = Some(2.5);
        harness.run();
        let edge = harness.ctx.global_style().visuals.selection.stroke.color;
        assert_eq!(
            marks(&harness),
            (letters.map(Letter::color).into(), vec![edge])
        );
        // a pair has no letters in color
        harness.state_mut().logs.truncate(2);
        harness.run();
        assert_eq!(marks(&harness), (vec![], vec![]));
    }

    #[test]
    fn a_row_of_another_log_names_it_with_its_own_time_on_hover() {
        let mut logs = open([
            says("a.bin", "alpha", Some(1.0)),
            says("b.bin", "bravo", None),
            says("c.bin", "charlie", Some(3.0)),
        ]);
        logs[1].offset = 10.0;
        logs[2].offset = 20.0;
        let mut harness = panel_of(logs, 1, Whose::All);
        let mut hovered = |row: &str, says: Option<&str>| {
            harness.get_by_label_contains(row).hover();
            harness.run();
            match says {
                Some(says) => {
                    harness.get_by_label(says);
                }
                None => assert!(harness.query_by_label_contains(", a.bin").is_none()),
            }
        };
        hovered(
            "0:21.000  MSG  C charlie",
            Some("C, ID 3, c.bin\nC's 0:01.000"),
        );
        hovered("0:11.000  MSG  B bravo", Some("B, b.bin\nB's 0:01.000"));
        hovered("0:01.000  MSG  A alpha", None);
    }

    #[test]
    fn a_list_of_other_logs_than_before_scrolls_to_the_highlighted_row() {
        let mut logs = open([notes(), notes_and_errors(), notes_and_errors()]);
        let c = logs.pop().unwrap();
        // a row of A's says which note it is of: the errors are the others'
        let mut harness = panel_of(logs, 1, Whose::A);
        let top = row(&harness, 0).unwrap().top();
        harness.state_mut().top = top;
        seek_to(&mut harness, 45.5);
        assert!(in_view(&harness, 44));

        // what the highlighted row says, if it is in view
        let highlighted = |harness: &Harness<'_, Bench>| {
            let Bench { top, bottom, .. } = *harness.state();
            harness
                .get_all_by_role(egui::accesskit::Role::Button)
                .filter(|node| {
                    node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
                        && node.rect().top() >= top - 0.5
                        && node.rect().bottom() <= bottom + 0.5
                })
                .filter_map(|node| node.accesskit_node().label())
                .find(|label| label.contains("0:45"))
        };
        assert!(highlighted(&harness).unwrap().contains("note 44"));
        // B's events in, then those of a third log that opens, then out of
        // the list again as it closes, and A's alone
        harness.state_mut().panel.choose(Whose::All);
        harness.run();
        assert!(highlighted(&harness).unwrap().contains("Compass"), "B's");
        harness.state_mut().logs.push(c);
        harness.run();
        assert!(highlighted(&harness).unwrap().contains("C Compass"));
        // another log compared changes nothing here
        let before = row_tops(&harness);
        harness.state_mut().compared = 2;
        harness.run();
        assert_eq!(row_tops(&harness), before);
        // but does with the one compared alone beside A
        harness.state_mut().panel.choose(Whose::Compared);
        harness.run();
        assert!(highlighted(&harness).unwrap().contains("C Compass"));
        harness.state_mut().logs[1].offset = 1000.0;
        harness.state_mut().compared = 1;
        harness.run();
        assert!(highlighted(&harness).unwrap().contains("A note 44"));
        harness.state_mut().compared = 2;
        harness.run();
        harness.state_mut().logs.pop();
        harness.state_mut().compared = 1;
        harness.run();
        assert!(highlighted(&harness).unwrap().contains("note 44"));
    }

    /// Each row drawn, by its text and where it is.
    fn row_tops(harness: &Harness<'_, Bench>) -> Vec<(String, i32)> {
        harness
            .get_all_by_label_contains("0:")
            .map(|node| {
                let label = node.accesskit_node().label().unwrap_or_default();
                (label, node.rect().top().round() as i32)
            })
            .collect()
    }

    #[test]
    fn a_list_of_several_logs_with_nothing_to_show_says_so_of_them_all() {
        let empty = || says("a.bin", "alpha", None);
        let mut harness = panel_of(open([empty(), empty(), empty()]), 1, Whose::All);
        harness.state_mut().panel.shown[0] = false;
        harness.run();
        harness.get_by_label("Every kind these logs have is toggled off.");
        harness.state_mut().panel.choose(Whose::A);
        harness.run();
        harness.get_by_label("Every kind this log has is toggled off.");
        harness.state_mut().panel.shown[0] = true;
        harness.state_mut().panel.set_filter("no such text");
        harness.run();
        harness.get_by_label("Nothing matches.");
    }

    #[test]
    fn a_click_on_a_b_event_asks_for_its_time_on_b_clock() {
        // its letter is what the app gives it, whichever that is
        let mut logs = open([notes(), notes_and_errors()]);
        logs[1].offset = 100.0;
        logs[1].letter = Letter::of_other(1);
        let id = logs[1].log.id;
        let mut seek = None;
        let mut panel = EventsPanel {
            filter: "note 59".into(),
            ..EventsPanel::default()
        };
        let settings = Settings::default();
        let mut follow = false;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(600.0, 400.0))
            .build_ui(|ui| {
                if let Some(asked) = panel.show(
                    ui,
                    &logs,
                    Some(id),
                    &settings,
                    None,
                    &mut follow,
                    false,
                    ToolbarRows::One,
                ) {
                    seek = Some(asked);
                }
            });
        harness.run();
        // the toggle shows while B is open, and is off
        harness.get_by_label_contains("MSG  note 59");
        assert!(harness.query_by_label_contains("MSG  C note 59").is_none());
        harness.get_by_label("C's events").click();
        harness.run();
        // its note, tagged by its letter, 100 s after its own time, on A's
        // clock
        harness
            .get_by_label_contains("2:40.000  MSG  C note 59")
            .click();
        harness.run();
        drop(harness);
        assert_eq!(seek, Some((id, 60.0)));
        // on is every log's, so a third log that opens finds them listed
        assert_eq!((panel.whose, panel.chosen), (Whose::All, true));
    }
}
