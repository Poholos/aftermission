//! The log's parameters: the dump at boot and the changes after it, read
//! from the `PARM` records, and the table that lists them with the
//! history of each one that changed. While another log is compared with
//! it, the table shows that log's values beside A's and can narrow to what
//! differs. It is called B here, whichever letter it goes by on screen.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use dflog::Log;
use dflog::time::TimeBase;
use egui_extras::{Column, TableBuilder};

use crate::app::ToolbarRows;
use crate::filter::Filter;
use crate::letter::Letter;
use crate::model::{LoadedLog, LogId, time_of};
use crate::others::{MAX_LOGS, OpenLog};
use crate::settings::Settings;
use crate::timefmt;

/// One parameter, with the value it had when the log started and every
/// change since.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    /// The value in the name's first `PARM` record, which stands for its
    /// value at boot: normally the dump's record, or the record of a set
    /// made while the dump was still streaming.
    pub initial: f32,
    /// The first default among the name's records that is finite as a
    /// float32. None when the log's `PARM` format has no `Default` field,
    /// or every record's is too large for a float32 or NaN, which ArduPilot
    /// writes when it has none and on the records it logs for a set.
    pub default: Option<f32>,
    /// Later records whose value differs from the one before, with the
    /// board time of each, in seconds.
    pub changes: Vec<(f64, f32)>,
}

impl Param {
    /// The value at the end of the log.
    #[must_use]
    pub fn last(&self) -> f32 {
        self.changes
            .last()
            .map_or(self.initial, |&(_, value)| value)
    }

    /// Whether the last value differs from the default: the log's own,
    /// else `fallback`, another log's; None with neither.
    #[must_use]
    #[expect(
        clippy::float_cmp,
        reason = "values are compared exactly, as logged; NaN never gets in"
    )]
    pub fn off_default(&self, fallback: Option<f32>) -> Option<bool> {
        self.default
            .or(fallback)
            .map(|default| default != self.last())
    }
}

/// The parameters of `log`, sorted by name. A record is timed through
/// `timeline`, so the old `Name,Value` layout without a time field takes
/// the time of the record before it. Values are compared as logged: a
/// record repeating the value before it is not a change. The default is
/// the first finite one seen, since a parameter set while the firmware is
/// still streaming its boot dump logs first, with no default, and its
/// dump record follows.
///
/// A name's first record stands for its boot value. A parameter the dump
/// never listed, such as one a script registers later, shows its first
/// set as the boot value, with no time.
#[must_use]
#[expect(
    clippy::float_cmp,
    reason = "values are compared exactly, as logged; NaN is filtered out"
)]
pub fn read(log: &Log, timeline: &[f64]) -> Vec<Param> {
    let mut params: BTreeMap<String, Param> = BTreeMap::new();
    for record in log.records_of(&["PARM"]) {
        let name = record
            .value("Name")
            .and_then(|v| v.as_str().map(|s| s.trim().to_string()));
        let value = record.value("Value").and_then(|v| v.as_f64());
        let (Some(name), Some(value)) = (name, value) else {
            continue;
        };
        // finite as the float32 a parameter is, not only as the wider
        // number a nonstandard layout may log: 1e300 narrows to infinity
        let value = value as f32;
        if name.is_empty() || !value.is_finite() {
            continue;
        }
        let default = record
            .value("Default")
            .and_then(|v| v.as_f64())
            .map(|d| d as f32)
            .filter(|d| d.is_finite());
        if let Some(param) = params.get_mut(&name) {
            if param.last() != value {
                param
                    .changes
                    .push((time_of(timeline, record.lineno), value));
            }
            if param.default.is_none() {
                param.default = default;
            }
        } else {
            let param = Param {
                name: name.clone(),
                initial: value,
                default,
                changes: Vec::new(),
            };
            params.insert(name, param);
        }
    }
    params.into_values().collect()
}

/// The fewest digits that read back as `value`, without an exponent:
/// `0.3` rather than `0.30000001192092896`, `1` rather than `1.0`, and
/// `0.0000001` rather than `1e-7`.
#[must_use]
pub fn value_text(value: f32) -> String {
    format!("{value}")
}

/// Parameters whose values the autopilot changes by itself from flight
/// to flight, so that two logs differ in them though no one set them: the
/// statistics it keeps and its count of boots, the ground pressure it
/// takes at boot, the gyro offsets and the temperatures they were found
/// at, the hover throttle it learns, the airspeed offsets and the
/// declination it looks up. `*` stands for any run of characters, none
/// included: `INS*_GYR*OFFS_*` is `INS_GYROFFS_X` as well as
/// `INS_GYR2OFFS_X` and, of a fourth IMU, `INS4_GYROFFS_X`. Calibration
/// results, such as the compass and accelerometer offsets, are not on it:
/// a recalibration between two flights of one vehicle is a change worth
/// seeing. Between two vehicles they are [`OWN`].
const LEARNED: [&str; 10] = [
    "STAT_*",
    "SYS_NUM_RESETS",
    "BARO*_GND_PRESS",
    "GND_ABS_PRESS*",
    "INS*_GYR*OFFS_*",
    "INS*_GYR*_CALTEMP",
    "MOT_THST_HOVER",
    "Q_M_THST_HOVER",
    "ARSPD*_OFFSET",
    "COMPASS_DEC",
];

/// Whether `name` is a value the autopilot learns; see [`LEARNED`].
#[must_use]
pub fn is_learned(name: &str) -> bool {
    LEARNED.iter().any(|pattern| glob(pattern, name))
}

/// Parameters whose values are true of one airframe and no other, so that
/// two vehicles differ in them whoever set them up: what a calibration of
/// the compass, the accelerometers, the level or the IMUs' temperatures
/// found, the serial numbers, and the vehicle's ID. The patterns read as
/// in [`LEARNED`]. The settings beside them stay off it, which is why the
/// values of the compass for each motor take three: `COMPASS_PMOT*_*` is
/// `COMPASS_PMOT_EN` too. So do the sensors' IDs: they tell the kind of a
/// sensor and where it is attached, which boards of one model share, and a
/// difference is other hardware or a sensor that was not found.
const OWN: [&str; 20] = [
    "COMPASS_OFS*",
    "COMPASS_DIA*",
    "COMPASS_ODI*",
    "COMPASS_MOT*_*",
    "COMPASS_SCALE*",
    "COMPASS_PMOT*_X",
    "COMPASS_PMOT*_Y",
    "COMPASS_PMOT*_Z",
    "INS*_ACC*OFFS_*",
    "INS*_ACC*SCAL_*",
    "INS*_ACC*_CALTEMP",
    "INS*_TCAL*_ACC*_*",
    "INS*_TCAL*_GYR*_*",
    "INS*_TCAL*_TMIN",
    "INS*_TCAL*_TMAX",
    "AHRS_TRIM_*",
    "BRD_SERIAL_NUM",
    "BATT*_SERIAL_NUM",
    "MAV_SYSID",
    "SYSID_THISMAV",
];

/// Whether `name` is a value of one airframe's own; see [`OWN`].
fn is_own(name: &str) -> bool {
    OWN.iter().any(|pattern| glob(pattern, name))
}

/// Whether `text` matches `pattern`, whose `*` stands for any run of
/// characters, none included.
fn glob(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.as_bytes(), text.as_bytes());
    let (mut p, mut t) = (0, 0);
    // the last star seen, and where in the text what it takes ends
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if pattern.get(p) == Some(&b'*') {
            star = Some((p, t));
            p += 1;
        } else if pattern.get(p) == Some(&text[t]) {
            p += 1;
            t += 1;
        } else if let Some((star_p, star_t)) = star {
            // the star takes one more character, and the rest tries again
            star = Some((star_p, star_t + 1));
            p = star_p + 1;
            t = star_t + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// Some of the logs a table compares, by their places in it, A's being 0.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LogSet(u16);

// a bit for each log that may be open
const _: () = assert!(MAX_LOGS <= u16::BITS as usize);

impl LogSet {
    fn insert(&mut self, place: usize) {
        self.0 |= 1 << place;
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every log of these is among `others`.
    fn all_in(self, others: LogSet) -> bool {
        self.0 & !others.0 == 0
    }
}

/// What a name is to the logs compared: the first of these that fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Some log's values differ from A's, and neither of the next two
    /// explains it.
    Differs,
    /// A value of one airframe's own, which differs only between vehicles.
    Own,
    /// A value the autopilot learns, which differs.
    Learned,
    /// No log's values differ from A's, and only some have it.
    NotInAll,
    /// The same in every log.
    Alike,
}

/// A parameter name any of the logs compared has, with its parameter in
/// each.
#[derive(Debug, Clone, Copy)]
struct Joined<'a> {
    name: &'a str,
    /// By the log's place, A's being 0.
    params: [Option<&'a Param>; MAX_LOGS],
    kind: Kind,
}

impl<'a> Joined<'a> {
    /// `name` with its parameters in the first `logs` places, of which
    /// `vehicles` are of another vehicle than A.
    fn new(
        name: &'a str,
        params: [Option<&'a Param>; MAX_LOGS],
        logs: usize,
        vehicles: LogSet,
    ) -> Self {
        let a = params[0];
        let mut differ = LogSet::default();
        // whether some log lacks what A has, or has what A lacks
        let mut unlike = false;
        for (place, other) in params[..logs].iter().enumerate().skip(1) {
            match (a, other) {
                (Some(a), Some(b)) if differs(a, b) => differ.insert(place),
                (Some(_), Some(_)) | (None, None) => {}
                (Some(_), None) | (None, Some(_)) => unlike = true,
            }
        }
        let kind = if differ.is_empty() {
            if unlike { Kind::NotInAll } else { Kind::Alike }
        } else if is_own(name) && differ.all_in(vehicles) {
            Kind::Own
        } else if is_learned(name) {
            Kind::Learned
        } else {
            Kind::Differs
        };
        Self { name, params, kind }
    }

    fn a(&self) -> Option<&'a Param> {
        self.params[0]
    }

    /// Its parameter in B, where the table compares A with one log.
    fn b(&self) -> Option<&'a Param> {
        self.params[1]
    }

    /// Its parameters in the logs that have it.
    fn each(&self) -> impl Iterator<Item = &'a Param> {
        self.params.into_iter().flatten()
    }

    /// Whether it changed after boot in any of the logs.
    fn changed(&self) -> bool {
        self.each().any(|p| !p.changes.is_empty())
    }

    /// Whether any log's last value is off its default: the log's own, or
    /// that of the first log that has one, so a log from firmware that
    /// logs no defaults reads against one that does.
    fn off_default(&self) -> bool {
        let fallback = self.each().find_map(|p| p.default);
        self.each().any(|p| p.off_default(fallback) == Some(true))
    }

    /// The default the table shows: A's, or for a name A lacks, that of
    /// the first log that has one.
    fn default(&self) -> Option<f32> {
        match self.a() {
            Some(a) => a.default,
            None => self.each().find_map(|p| p.default),
        }
    }
}

/// Whether the values of one name in two logs differ, at boot or at the
/// end.
#[expect(
    clippy::float_cmp,
    reason = "values are compared exactly, as logged; NaN never gets in"
)]
fn differs(a: &Param, b: &Param) -> bool {
    a.initial != b.initial || a.last() != b.last()
}

/// Whether two logs end on the same value from values at boot that differ:
/// a difference the last values alone would hide.
#[expect(
    clippy::float_cmp,
    reason = "values are compared exactly, as logged; NaN never gets in"
)]
fn apart_at_boot(a: &Param, b: &Param) -> bool {
    a.initial != b.initial && a.last() == b.last()
}

/// Walk the logs' lists of parameters together, A's first and each sorted
/// by name as [`read`] returns it: every name any of them has, in order.
/// `vehicles` are the logs of another vehicle than A.
fn join<'a>(lists: &[&'a [Param]], vehicles: LogSet) -> impl Iterator<Item = Joined<'a>> {
    debug_assert!(lists.len() <= MAX_LOGS, "no more logs may be open");
    // what is left of each
    let mut lists = lists.to_vec();
    std::iter::from_fn(move || {
        let firsts = lists.iter().filter_map(|list| list.first());
        let name = firsts.map(|p| p.name.as_str()).min()?;
        let mut params = [None; MAX_LOGS];
        for (param, list) in params.iter_mut().zip(&mut lists) {
            if let Some((first, rest)) = list.split_first()
                && first.name == name
            {
                *param = Some(first);
                *list = rest;
            }
        }
        Some(Joined::new(name, params, lists.len(), vehicles))
    })
}

/// The logs of `logs`, A's first, that are of another vehicle than A.
fn other_vehicles(logs: &[&LoadedLog]) -> LogSet {
    let mut others = LogSet::default();
    if let Some((a, beside)) = logs.split_first() {
        for (place, log) in (1..).zip(beside) {
            if !a.same_vehicle(log) {
                others.insert(place);
            }
        }
    }
    others
}

/// The panel's state: the filter, the narrowing toggles, and the
/// parameters whose history is unfolded.
#[derive(Debug, Default)]
pub struct ParamsPanel {
    filter: String,
    /// Only parameters whose last value is not the default.
    off_default: bool,
    /// Only parameters with a change after boot.
    changed: bool,
    /// While B is open, only the names both logs have whose values differ.
    differences: bool,
    added: Additions,
    open: HashSet<String>,
}

/// What is listed as well while Differences is on, each off at first.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Additions {
    /// The names only one log has.
    one_log: bool,
    /// The learned values that differ.
    learned: bool,
    /// Each vehicle's own values.
    own: bool,
}

impl Additions {
    /// Whether Differences lists a name of `kind`.
    fn list(self, kind: Kind) -> bool {
        match kind {
            Kind::Differs => true,
            Kind::Own => self.own,
            Kind::Learned => self.learned,
            Kind::NotInAll => self.one_log,
            Kind::Alike => false,
        }
    }
}

/// One row of the table: a name with its parameter in A and, while B is
/// open, in B, with whether A's history follows; or one step of that
/// history, where step 0 is the boot value and step n change n.
#[derive(Clone, Copy)]
enum Row<'a> {
    Param(Joined<'a>, bool),
    History(&'a Param, usize),
}

/// What Differences shows and what each of its additions adds, under the
/// other toggles and the filter.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    /// The rows Differences shows, with its additions as they are.
    differ: usize,
    /// The names only one log has.
    one_log: usize,
    /// The learned values that differ.
    learned: usize,
    /// Each vehicle's own values.
    own: usize,
}

impl Counts {
    /// The rows Differences holds back, with `added` listed.
    fn held_back(self, added: Additions) -> usize {
        let of = |listed: bool, count: usize| if listed { 0 } else { count };
        of(added.one_log, self.one_log) + of(added.learned, self.learned) + of(added.own, self.own)
    }
}

/// The clocks the table's times read through, None for the boot clock:
/// A's, and B's while B is open.
#[derive(Clone, Copy)]
struct Clocks {
    a: Option<TimeBase>,
    b: Option<TimeBase>,
    /// What B is called, while it is open and the table has its columns.
    letter: Option<Letter>,
}

impl ParamsPanel {
    #[cfg(test)]
    pub(crate) fn set_filter(&mut self, filter: &str) {
        self.filter = filter.to_string();
    }

    /// Narrow to what differs, as a click on Differences does; for tests.
    #[cfg(test)]
    pub(crate) fn show_differences(&mut self) {
        self.differences = true;
    }

    /// Forget what was unfolded: the names belonged to the log before.
    pub fn reload(&mut self) {
        self.open.clear();
    }

    /// The table of the parameters of A, the first of `logs`, and those of
    /// the one `compared` with it beside them while B is open, with the
    /// toggles and the filter above it, laid out as `toolbar` says. A click
    /// on a parameter of A with changes unfolds its history; the time of a
    /// clicked change is returned, to seek to.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        logs: &[OpenLog],
        compared: Option<LogId>,
        settings: &Settings,
        toolbar: ToolbarRows,
    ) -> Option<f64> {
        let a = &*logs.first()?.log;
        let compared = logs.iter().find(|open| compared == Some(open.log.id));
        let b = compared.map(|open| &*open.log);
        let shown: Vec<&LoadedLog> = std::iter::once(a).chain(b).collect();
        let before = self.narrowing();
        let (mut rows, counts) = self.rows(&shown);
        crate::app::toolbar(ui, toolbar, |ui| {
            if has_defaults(&shown) {
                ui.toggle_value(&mut self.off_default, "Not default");
            }
            ui.toggle_value(&mut self.changed, "Changed after boot");
            if b.is_some() {
                let differences = ui
                    .toggle_value(&mut self.differences, "Differences")
                    .on_hover_text(
                        "Only the parameters both logs have whose values differ, at boot or at the end",
                    );
                // the additions go off with the toggle they add to, or the
                // count would hold what nothing on screen explains
                if differences.changed() && !self.differences {
                    self.added = Additions::default();
                }
                // in one piece, also where the row wraps
                let count = egui::RichText::new(format!("{} differ", counts.differ));
                ui.add(egui::Label::new(count.weak()).extend());
                if self.differences {
                    let vehicles = !other_vehicles(&shown).is_empty();
                    additions(ui, &mut self.added, counts, vehicles);
                }
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter parameters")
                    .desired_width(180.0),
            );
        });
        if self.narrowing() != before {
            // a toggle or the filter moved: the rows follow it now, and the
            // counts above them on the next frame
            rows = self.rows(&shown).0;
            ui.ctx().request_repaint();
        }
        if rows.is_empty() {
            let none = shown.iter().all(|log| log.params.is_empty());
            ui.weak(match (none, b.is_some()) {
                (true, false) => "No parameters in this log.",
                (true, true) => "No parameters in either log.",
                (false, _) => "Nothing matches.",
            });
            // the panel keeps its height: it stores what its content used
            ui.take_available_space();
            return None;
        }
        let clocks = Clocks {
            a: a.wall_clock(settings.time_axis),
            b: b.and_then(|b| b.wall_clock(settings.time_axis)),
            letter: compared.map(|open| open.letter),
        };
        let (seek, toggled) = table(ui, &rows, clocks);
        if let Some(name) = toggled
            && !self.open.remove(&name)
        {
            self.open.insert(name);
        }
        seek
    }

    /// What narrows the table, to tell when it has moved.
    fn narrowing(&self) -> (String, [bool; 3], Additions) {
        (
            self.filter.clone(),
            [self.off_default, self.changed, self.differences],
            self.added,
        )
    }

    /// The parameters of `logs`, A's first, that pass the filter and the
    /// toggles, each followed by A's history when unfolded, and what
    /// Differences and its additions count. "Not default" counts only while
    /// it is on screen, and Differences only while B is open: a toggle left
    /// on from the logs before would otherwise narrow the table with no way
    /// to turn it off.
    fn rows<'a>(&self, logs: &[&'a LoadedLog]) -> (Vec<Row<'a>>, Counts) {
        let filter = Filter::new(&self.filter);
        let off_default = self.off_default && has_defaults(logs);
        let lists: Vec<&[Param]> = logs.iter().map(|log| log.params.as_slice()).collect();
        let mut rows = Vec::new();
        let mut counts = Counts::default();
        for joined in join(&lists, other_vehicles(logs)) {
            if !filter.matches(joined.name)
                || (off_default && !joined.off_default())
                || (self.changed && !joined.changed())
            {
                continue;
            }
            if logs.len() > 1 {
                let listed = self.added.list(joined.kind);
                counts.differ += usize::from(listed);
                match joined.kind {
                    Kind::NotInAll => counts.one_log += 1,
                    Kind::Learned => counts.learned += 1,
                    Kind::Own => counts.own += 1,
                    Kind::Differs | Kind::Alike => {}
                }
                if self.differences && !listed {
                    continue;
                }
            }
            let history = joined
                .a()
                .filter(|p| !p.changes.is_empty() && self.open.contains(&p.name));
            rows.push(Row::Param(joined, history.is_some()));
            if let Some(p) = history {
                rows.extend((0..=p.changes.len()).map(|step| Row::History(p, step)));
            }
        }
        (rows, counts)
    }
}

/// Whether any parameter of `logs` has a default, which the "Not default"
/// toggle needs to mean anything.
fn has_defaults(logs: &[&LoadedLog]) -> bool {
    logs.iter()
        .any(|log| log.params.iter().any(|p| p.default.is_some()))
}

/// The button that says how many rows Differences holds back, and its menu
/// of what may be added to it, `counts` rows of each. Each vehicle's own
/// values are among them where the logs are of different `vehicles`.
fn additions(ui: &mut egui::Ui, added: &mut Additions, counts: Counts, vehicles: bool) {
    // with all of it added there is still something to take away
    let any = counts.held_back(Additions::default()) > 0;
    let title = format!("{} more \u{23f7}", counts.held_back(*added));
    // not in a ui of its own to turn it off by: that has only what is left
    // of the row, and the button would not go to the next one
    let button = ui
        .add_enabled(any, egui::Button::new(title))
        .on_hover_text("What Differences leaves out, to add");
    // it stays open for one tick after another
    let menu =
        egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    menu.show(|ui| {
        ui.checkbox(
            &mut added.one_log,
            format!("In one log only ({})", counts.one_log),
        )
        .on_hover_text("Add the parameters one log has and the other lacks");
        ui.checkbox(
            &mut added.learned,
            format!("Learned values ({})", counts.learned),
        )
        .on_hover_text(
            "Add the values the autopilot learns by itself from flight to flight, \
             such as the hover throttle and the ground pressure",
        );
        if vehicles {
            ui.checkbox(
                &mut added.own,
                format!("Each vehicle's own ({})", counts.own),
            )
            .on_hover_text(
                "Add what is true of one airframe: its calibration, serial numbers and ID",
            );
        }
    });
}

/// Draw the rows, under the columns of one log or of two; the time of a
/// clicked change, and the name of a clicked parameter with changes, to
/// fold or unfold. Each layout has its own id, so each keeps its widths.
fn table(ui: &mut egui::Ui, rows: &[Row<'_>], clocks: Clocks) -> (Option<f64>, Option<String>) {
    let two = clocks.letter.is_some();
    let letter = clocks.letter.map_or_default(|letter| letter.to_string());
    let (id, titles): (&str, &[&str]) = if two {
        ("params_ab", &["Name", "A", &letter, "Default", "Changes"])
    } else {
        ("params", &["Name", "Value", "Default", "Changes"])
    };
    let row_height = ui.spacing().interact_size.y;
    // a selectable text would take the click the row is meant to get
    ui.style_mut().interaction.selectable_labels = false;
    let mut seek = None;
    let mut toggled = None;
    TableBuilder::new(ui)
        .id_salt(id)
        // the table takes the height the panel gives it, no more and no
        // less: its default minimum of 200 px would grow the panel once the
        // rows scroll, and shrinking to a few rows would shrink the panel,
        // which stores the height its content used
        .min_scrolled_height(0.0)
        .auto_shrink(false)
        .striped(true)
        .sense(egui::Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(200.0).at_least(80.0).resizable(true))
        .columns(
            Column::initial(110.0).at_least(60.0).resizable(true),
            titles.len() - 2,
        )
        .column(Column::remainder())
        .header(row_height, |mut header| {
            for title in titles {
                header.col(|ui| {
                    ui.strong(*title);
                });
            }
        })
        .body(|body| {
            body.rows(row_height, rows.len(), |mut row| match rows[row.index()] {
                Row::Param(pair, unfolded) => {
                    let unfolds = pair.a().is_some_and(|p| !p.changes.is_empty());
                    row.col(|ui| {
                        ui.monospace(format!("{} {}", mark(unfolds, unfolded), pair.name));
                    });
                    let last = |p: Option<&Param>| p.map(|p| value_text(p.last()));
                    row.col(|ui| {
                        ui.monospace(last(pair.a()).unwrap_or_default());
                    });
                    if two {
                        row.col(|ui| {
                            ui.monospace(b_text(&pair));
                        });
                    }
                    row.col(|ui| {
                        ui.monospace(pair.default().map_or_default(value_text));
                    });
                    row.col(|ui| {
                        let text = changes_text(&pair);
                        if !text.is_empty() {
                            ui.label(text);
                        }
                    });
                    let mut response = row.response();
                    // told only while hovered: most rows never are
                    if response.hovered()
                        && let Some(note) = note(&pair, clocks)
                    {
                        response = response.on_hover_text(note);
                    }
                    if unfolds && response.clicked() {
                        toggled = Some(pair.name.to_string());
                    }
                }
                Row::History(p, step) => {
                    let (time, value) = if step == 0 {
                        (None, p.initial)
                    } else {
                        let (time, value) = p.changes[step - 1];
                        (Some(time), value)
                    };
                    row.col(|ui| match time {
                        Some(time) => {
                            ui.monospace(format!("    {}", timefmt::stamp(clocks.a, time)));
                        }
                        None => {
                            ui.weak("    at boot");
                        }
                    });
                    row.col(|ui| {
                        ui.monospace(value_text(value));
                    });
                    for _ in 2..titles.len() {
                        row.col(|_| {});
                    }
                    if let Some(time) = time
                        && row.response().clicked()
                    {
                        seek = Some(time);
                    }
                }
            });
        });
    (seek, toggled)
}

/// The fold mark in front of a parameter's name: down when A's history
/// follows, right when it has one folded, blank when it never changed in
/// A.
fn mark(unfolds: bool, unfolded: bool) -> char {
    if !unfolds {
        ' '
    } else if unfolded {
        '\u{25be}'
    } else {
        '\u{25b8}'
    }
}

/// B's column: its last value, with a star where only the values at boot
/// are apart; blank where B lacks the name.
fn b_text(pair: &Joined<'_>) -> String {
    let mut text = pair.b().map_or_default(|b| value_text(b.last()));
    if let (Some(a), Some(b)) = (pair.a(), pair.b())
        && apart_at_boot(a, b)
    {
        text.push_str(" *");
    }
    text
}

/// The Changes column: A's count of changes, and the other logs' together
/// after a slash when they have any, `2 / 1`; blank when none changed.
fn changes_text(joined: &Joined<'_>) -> String {
    let count = |p: Option<&Param>| p.map_or(0, |p| p.changes.len());
    let others: usize = joined.params[1..].iter().map(|&p| count(p)).sum();
    match (count(joined.a()), others) {
        (a, b) if b > 0 => format!("{a} / {b}"),
        (0, _) => String::new(),
        (a, _) => a.to_string(),
    }
}

/// The most changes a hover tells of, per log.
const STORY_CHANGES: usize = 4;

/// What a row of two logs says on hover: both logs' values over their
/// flights, for a name that differs or changed, marked when only their
/// values at boot differ; B's default where it is not A's; and whether
/// the value is one the autopilot learns, or differs as each vehicle's own
/// does. None when there is nothing to add to the row, and without B.
fn note(pair: &Joined<'_>, clocks: Clocks) -> Option<String> {
    let letter = clocks.letter?;
    let mut lines = Vec::new();
    if let (Some(a), Some(b)) = (pair.a(), pair.b()) {
        if differs(a, b) || pair.changed() {
            let lead = if apart_at_boot(a, b) {
                "Apart at boot: "
            } else {
                ""
            };
            lines.push(format!(
                "{lead}A {}; {letter} {}",
                story(a, clocks.a),
                story(b, clocks.b)
            ));
        }
        if let Some(default) = b.default.filter(|&d| Some(d) != a.default) {
            lines.push(format!("{letter}'s default {}", value_text(default)));
        }
    }
    if is_learned(pair.name) {
        lines.push("Learned: the autopilot sets it by itself from flight to flight".into());
    }
    if pair.kind == Kind::Own {
        lines.push(
            "Each vehicle's own: calibration and IDs differ from one vehicle to another".into(),
        );
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// A parameter's values over its log, `800 at boot, 1000 from 4:10`, the
/// times to the second through `base`, `14:34:10` on the UTC axis; or the
/// one value it kept.
fn story(p: &Param, base: Option<TimeBase>) -> String {
    if p.changes.is_empty() {
        return value_text(p.initial);
    }
    let mut text = format!("{} at boot", value_text(p.initial));
    for &(time, value) in p.changes.iter().take(STORY_CHANGES) {
        // a change logged before the first timed record has no time
        if time.is_finite() {
            let when = timefmt::clock(base, time, 1.0);
            let _ = write!(text, ", {} from {when}", value_text(value));
        } else {
            let _ = write!(text, ", then {}", value_text(value));
        }
    }
    let more = p.changes.len().saturating_sub(STORY_CHANGES);
    if more > 0 {
        let _ = write!(text, ", and {more} more");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use dflog::access::Value;
    use dflog::write::LogWriter;

    /// The `PARM` layouts ArduPilot has logged, and one it never has.
    #[derive(Clone, Copy, PartialEq)]
    enum Layout {
        /// `TimeUS,Name,Value,Default`.
        Current,
        /// `TimeUS,Name,Value`, before the default was added.
        Timed,
        /// `Name,Value`, without a time.
        Untimed,
        /// A value and default logged as doubles, which no ArduPilot
        /// writes; what a float32 cannot hold shows only here.
        Double,
    }

    /// A log whose `PARM` type has `layout`, with `records` as (time in us,
    /// name, value, default) rows; the time and the default are left out
    /// where the layout has no field for them.
    fn log(layout: Layout, records: &[(u64, &str, f64, Option<f64>)]) -> Vec<u8> {
        let (format, labels): (&str, &[&str]) = match layout {
            Layout::Current => ("QNff", &["TimeUS", "Name", "Value", "Default"]),
            Layout::Timed => ("QNf", &["TimeUS", "Name", "Value"]),
            Layout::Untimed => ("Nf", &["Name", "Value"]),
            Layout::Double => ("QNdd", &["TimeUS", "Name", "Value", "Default"]),
        };
        let mut w = LogWriter::new();
        w.define(1, "PARM", format, labels).unwrap();
        w.define(2, "EV", "QB", &["TimeUS", "Id"]).unwrap();
        // a timed record before the first parameter, for the layout
        // without a time to take its time from
        w.record("EV", &[Value::U64(500_000), Value::U64(10)])
            .unwrap();
        for &(time, name, value, default) in records {
            let mut values = Vec::new();
            if layout != Layout::Untimed {
                values.push(Value::U64(time));
            }
            values.push(Value::Str(name.into()));
            values.push(Value::F64(value));
            if matches!(layout, Layout::Current | Layout::Double) {
                values.push(Value::F64(default.unwrap_or(f64::NAN)));
            }
            w.record("PARM", &values).unwrap();
        }
        w.into_bytes()
    }

    fn loaded(bytes: &[u8]) -> LoadedLog {
        LoadedLog::build(Log::from_bytes(bytes), "p.bin".into())
    }

    fn read_log(bytes: &[u8]) -> Vec<Param> {
        loaded(bytes).params
    }

    #[test]
    fn the_boot_dump_and_the_changes_after_it_are_read() {
        let params = read_log(&log(
            Layout::Current,
            &[
                (1_000_000, "WPNAV_SPEED", 1500.0, Some(1200.0)),
                (1_000_000, "MIS_TOTAL", 4.0, Some(4.0)),
                (1_000_000, "SIM_RATE_HZ", 380.0, None),
                (1_000_000, "ATC_RAT_RLL_P", 0.137, Some(0.137)),
                // set while the boot dump was still streaming: the set
                // record comes first without a default, the dump after it
                (1_050_000, "RTL_ALT", 2500.0, None),
                (1_100_000, "RTL_ALT", 2500.0, Some(1800.0)),
                // a signed zero is the same value
                (1_100_000, "TEST_TRIM", 0.0, Some(0.0)),
                (2_310_000, "TEST_TRIM", -0.0, None),
                // set after boot: ArduPilot logs no default then
                (2_320_000, "MIS_TOTAL", 7.0, None),
                // the same value again is not a change
                (2_330_000, "MIS_TOTAL", 7.0, None),
                (2_500_000, "MIS_TOTAL", 4.0, None),
                // a blank name is skipped, as is a NaN value
                (2_600_000, "  ", 1.0, None),
                (2_700_000, "WPNAV_SPEED", f64::NAN, None),
            ],
        ));
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ATC_RAT_RLL_P",
                "MIS_TOTAL",
                "RTL_ALT",
                "SIM_RATE_HZ",
                "TEST_TRIM",
                "WPNAV_SPEED"
            ]
        );
        let roll = &params[0];
        assert_eq!(roll.off_default(None), Some(false));

        let mis = &params[1];
        assert_eq!(mis.initial.to_bits(), 4.0f32.to_bits());
        assert_eq!(mis.default, Some(4.0));
        assert_eq!(mis.changes.len(), 2);
        assert!((mis.changes[0].0 - 2.32).abs() < 1e-9);
        assert_eq!(mis.changes[0].1.to_bits(), 7.0f32.to_bits());
        assert!((mis.changes[1].0 - 2.5).abs() < 1e-9);
        assert_eq!(mis.last().to_bits(), 4.0f32.to_bits());
        assert_eq!(mis.off_default(None), Some(false), "back at the default");

        let rtl = &params[2];
        assert_eq!(rtl.default, Some(1800.0), "from the dump record");
        assert_eq!(rtl.off_default(None), Some(true));
        assert!(rtl.changes.is_empty(), "the dump repeats the set value");

        let sim = &params[3];
        assert_eq!(sim.default, None, "NaN on the boot record");
        assert_eq!(sim.off_default(None), None);
        assert_eq!(sim.off_default(Some(380.0)), Some(false), "another's");

        let trim = &params[4];
        assert!(trim.changes.is_empty(), "-0 is not a change from 0");
        assert_eq!(trim.off_default(None), Some(false));

        let speed = &params[5];
        assert_eq!(speed.off_default(Some(1500.0)), Some(true), "its own first");
        assert!(speed.changes.is_empty(), "a NaN value is not a change");
    }

    #[test]
    fn values_print_in_the_fewest_digits_without_an_exponent() {
        assert_eq!(value_text(0.137), "0.137");
        assert_eq!(value_text(1500.0), "1500");
        assert_eq!(value_text(-0.5), "-0.5");
        assert_eq!(value_text(1e-7), "0.0000001");
    }

    #[test]
    fn older_layouts_read_without_a_default_or_a_time() {
        let timed = read_log(&log(
            Layout::Timed,
            &[
                (1_000_000, "RTL_ALT", 1700.0, None),
                (1_500_000, "RTL_ALT", 2000.0, None),
            ],
        ));
        assert_eq!(timed.len(), 1);
        assert_eq!(timed[0].default, None);
        assert!((timed[0].changes[0].0 - 1.5).abs() < 1e-9);

        let untimed = read_log(&log(
            Layout::Untimed,
            &[(0, "RTL_ALT", 1700.0, None), (0, "RTL_ALT", 2000.0, None)],
        ));
        assert_eq!(untimed.len(), 1);
        // the change takes the time of the last timed record before it
        assert!((untimed[0].changes[0].0 - 0.5).abs() < 1e-9);
    }

    #[test]
    fn what_a_float32_cannot_hold_is_left_out() {
        // a value beyond float32 is skipped like a NaN, a default beyond it
        // is dropped, and a value that fits keeps its float32 digits
        let params = read_log(&log(
            Layout::Double,
            &[
                (1_000_000, "TOO_BIG", 1e300, Some(1.0)),
                (1_000_000, "FITS", 0.137, Some(1e300)),
            ],
        ));
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["FITS"]);
        assert_eq!(params[0].default, None);
        assert_eq!(value_text(params[0].initial), "0.137");
    }

    #[test]
    fn a_log_without_parameter_records_has_none() {
        assert!(read_log(&log(Layout::Current, &[])).is_empty());

        // no PARM type at all
        let mut w = LogWriter::new();
        w.define(2, "EV", "QB", &["TimeUS", "Id"]).unwrap();
        w.record("EV", &[Value::U64(500_000), Value::U64(10)])
            .unwrap();
        assert!(read_log(&w.into_bytes()).is_empty());
    }

    #[test]
    fn a_hidden_not_default_toggle_does_not_empty_the_table() {
        // left on from a log with defaults, the toggle is hidden on one
        // without, and must not filter what the user cannot turn off
        let log = loaded(&log(Layout::Timed, &[(1_000_000, "RTL_ALT", 1700.0, None)]));
        let panel = ParamsPanel {
            off_default: true,
            ..ParamsPanel::default()
        };
        assert_eq!(panel.rows(&[&log]).0.len(), 1);
    }

    /// The names of the parameter rows, histories left out.
    fn names(rows: &[Row<'_>]) -> Vec<String> {
        rows.iter()
            .filter_map(|row| match row {
                Row::Param(pair, _) => Some(pair.name.to_string()),
                Row::History(..) => None,
            })
            .collect()
    }

    #[test]
    fn two_lists_walk_together_by_name() {
        let same_vehicle = LogSet::default();
        let a = read_log(&log(
            Layout::Current,
            &[
                (1_000_000, "SAME", 1.0, Some(1.0)),
                (1_000_000, "AT_END", 1.0, Some(1.0)),
                (1_000_000, "AT_BOOT", 800.0, Some(1000.0)),
                (1_000_000, "ONLY_A", 5.0, Some(5.0)),
                (2_000_000, "AT_END", 3.0, None),
                (2_000_000, "AT_BOOT", 1000.0, None),
            ],
        ));
        let b = read_log(&log(
            Layout::Current,
            &[
                (1_000_000, "SAME", 1.0, Some(1.0)),
                (1_000_000, "AT_END", 1.0, Some(1.0)),
                (1_000_000, "AT_BOOT", 1000.0, Some(1000.0)),
                (1_000_000, "ONLY_B", 3.0, Some(3.0)),
                (2_000_000, "AT_END", 2.0, None),
            ],
        ));
        let seen: Vec<(&str, bool, bool, Kind, String)> = join(&[&a, &b], same_vehicle)
            .map(|p| (p.name, p.a().is_some(), p.b().is_some(), p.kind, b_text(&p)))
            .collect();
        let row = |name, a, b, kind, text: &str| (name, a, b, kind, text.to_string());
        assert_eq!(
            seen,
            [
                row("AT_BOOT", true, true, Kind::Differs, "1000 *"),
                row("AT_END", true, true, Kind::Differs, "2"),
                row("ONLY_A", true, false, Kind::NotInAll, ""),
                row("ONLY_B", false, true, Kind::NotInAll, "3"),
                row("SAME", true, true, Kind::Alike, "1"),
            ]
        );
        // a side alone walks too, and one log by itself
        let walk = |lists: &[&[Param]]| join(lists, same_vehicle).count();
        assert_eq!(walk(&[&a, &[]]), a.len());
        assert!(join(&[&[], &b], same_vehicle).all(|p| p.a().is_none()));
        assert_eq!(walk(&[&[], &[]]), 0);
        assert_eq!(walk(&[&a]), a.len());
        assert_eq!(walk(&[]), 0);
    }

    /// The parameters of a log whose dump is `values`.
    fn dump(values: &[(&str, f64)]) -> Vec<Param> {
        let records: Vec<_> = values
            .iter()
            .map(|&(name, value)| (1_000_000, name, value, None))
            .collect();
        read_log(&log(Layout::Current, &records))
    }

    #[test]
    fn every_log_s_list_walks_and_each_name_is_of_the_first_kind_that_fits() {
        let a = dump(&[
            ("ALIKE", 1.0),
            ("COMPASS_OFS_X", 10.0),
            ("COMPASS_OFS_Y", 20.0),
            ("COMPASS_OFS_Z", 30.0),
            ("IN_TWO", 1.0),
            ("STAT_BOOTCNT", 5.0),
            ("WP_SPD", 10.0),
        ]);
        let b = dump(&[
            ("ALIKE", 1.0),
            ("COMPASS_OFS_X", 11.0),
            ("COMPASS_OFS_Y", 21.0),
            ("COMPASS_OFS_Z", 30.0),
            ("IN_TWO", 1.0),
            ("NOT_IN_A", 7.0),
            ("STAT_BOOTCNT", 6.0),
            ("WP_SPD", 6.0),
        ]);
        let c = dump(&[
            ("ALIKE", 1.0),
            ("COMPASS_OFS_X", 10.0),
            ("COMPASS_OFS_Y", 22.0),
            ("NOT_IN_A", 8.0),
            ("STAT_BOOTCNT", 5.0),
        ]);
        let mut b_alone = LogSet::default();
        b_alone.insert(1);
        let rows: Vec<Joined<'_>> = join(&[&a, &b, &c], b_alone).collect();
        let last = |p: Option<&Param>| p.map(Param::last);
        let seen: Vec<_> = rows
            .iter()
            .map(|p| {
                (
                    p.name,
                    p.params[..3].iter().map(|&p| last(p)).collect(),
                    p.kind,
                )
            })
            .collect();
        let row = |name, values: [f32; 3], kind| {
            let values: Vec<_> = values
                .iter()
                .map(|v| Some(*v).filter(|v| !v.is_nan()))
                .collect();
            (name, values, kind)
        };
        let none = f32::NAN;
        assert_eq!(
            seen,
            [
                row("ALIKE", [1.0, 1.0, 1.0], Kind::Alike),
                // B is another vehicle, and nothing says that C is
                row("COMPASS_OFS_X", [10.0, 11.0, 10.0], Kind::Own),
                row("COMPASS_OFS_Y", [20.0, 21.0, 22.0], Kind::Differs),
                // on the list, but it differs in no log
                row("COMPASS_OFS_Z", [30.0, 30.0, none], Kind::NotInAll),
                row("IN_TWO", [1.0, 1.0, none], Kind::NotInAll),
                // A has nothing for the others to differ from
                row("NOT_IN_A", [none, 7.0, 8.0], Kind::NotInAll),
                row("STAT_BOOTCNT", [5.0, 6.0, 5.0], Kind::Learned),
                // C lacks it, which a difference goes before
                row("WP_SPD", [10.0, 6.0, none], Kind::Differs),
            ]
        );
    }

    #[test]
    fn the_toggles_and_columns_read_every_log() {
        let flight = |layout, records: &[_]| loaded(&log(layout, records));
        // A logs no defaults; C's is off its own, and changed twice
        let first = flight(
            Layout::Timed,
            &[(1_000_000, "X", 1.0, None), (1_000_000, "Y", 1.0, None)],
        );
        let second = flight(
            Layout::Current,
            &[
                (1_000_000, "X", 1.0, Some(1.0)),
                (1_000_000, "Z", 4.0, Some(4.0)),
            ],
        );
        let third = flight(
            Layout::Current,
            &[
                (1_000_000, "X", 1.0, Some(2.0)),
                (1_000_000, "Y", 1.0, Some(1.0)),
                (2_000_000, "Y", 2.0, None),
                (3_000_000, "Y", 1.0, None),
            ],
        );
        let logs = [&first, &second, &third];
        let mut panel = ParamsPanel {
            off_default: true,
            ..ParamsPanel::default()
        };
        assert_eq!(
            names(&panel.rows(&logs).0),
            ["X"],
            "C's 1 against its own 2"
        );
        panel.off_default = false;
        panel.changed = true;
        let (rows, _) = panel.rows(&logs);
        assert_eq!(names(&rows), ["Y"]);
        let Row::Param(changed, false) = rows[0] else {
            panic!("A never changed it");
        };
        assert_eq!(changes_text(&changed), "0 / 2");
        panel.changed = false;
        let defaults: Vec<_> = panel
            .rows(&logs)
            .0
            .iter()
            .filter_map(|row| match row {
                Row::Param(p, _) => Some((p.name, p.default())),
                Row::History(..) => None,
            })
            .collect();
        // A's, which has none, and for a name A lacks the first there is
        assert_eq!(defaults, [("X", None), ("Y", None), ("Z", Some(4.0))]);
    }

    #[test]
    fn each_vehicle_s_own_waits_for_another_vehicle_alone() {
        let flight = |id: f64, trim: f64, speed: f64| {
            let records = [
                (1_000_000, "AHRS_TRIM_X", trim, None),
                (1_000_000, "MAV_SYSID", id, None),
                (1_000_000, "WP_SPD", speed, None),
            ];
            loaded(&log(Layout::Current, &records))
        };
        let a = flight(1.0, 0.01, 10.0);
        let mut panel = ParamsPanel {
            differences: true,
            ..ParamsPanel::default()
        };
        // the same vehicle, its level found anew between two flights
        let again = flight(1.0, 0.02, 6.0);
        let (rows, counts) = panel.rows(&[&a, &again]);
        assert_eq!(names(&rows), ["AHRS_TRIM_X", "WP_SPD"]);
        assert_eq!((counts.differ, counts.own), (2, 0));

        let other = flight(2.0, 0.02, 6.0);
        let (rows, counts) = panel.rows(&[&a, &other]);
        assert_eq!(names(&rows), ["WP_SPD"]);
        assert_eq!((counts.differ, counts.own), (1, 2));
        assert_eq!(counts.held_back(panel.added), 2);
        panel.added.own = true;
        let (rows, counts) = panel.rows(&[&a, &other]);
        assert_eq!(names(&rows), ["AHRS_TRIM_X", "MAV_SYSID", "WP_SPD"]);
        assert_eq!((counts.differ, counts.own), (3, 2));
        assert_eq!(counts.held_back(panel.added), 0);
        assert_eq!(counts.held_back(Additions::default()), 2);

        // told on hover where that is why it is held back
        let clocks = Clocks {
            a: None,
            b: None,
            letter: Some(Letter::B),
        };
        let told = |row: &Row<'_>| match row {
            Row::Param(p, _) => note(p, clocks).unwrap_or_default(),
            Row::History(..) => String::new(),
        };
        assert_eq!(
            told(&rows[0]),
            "A 0.01; B 0.02\nEach vehicle's own: calibration and IDs differ from one vehicle to another"
        );
        assert_eq!(told(&rows[2]), "A 10; B 6");
        assert_eq!(told(&panel.rows(&[&a, &again]).0[0]), "A 0.01; B 0.02");
    }

    #[test]
    fn differences_narrow_to_what_differs_and_add_what_is_asked_for() {
        let a = loaded(&log(
            Layout::Current,
            &[
                (1_000_000, "ATC_RAT_RLL_P", 0.135, Some(0.135)),
                (1_000_000, "BARO1_GND_PRESS", 97_682.0, None),
                (1_000_000, "COMPASS_OFS_X", -12.4, Some(0.0)),
                (1_000_000, "FENCE_RADIUS", 300.0, Some(300.0)),
                (1_000_000, "INS_GYROFFS_X", 0.01, Some(0.0)),
                (1_000_000, "OLD_NAME", 1.0, Some(1.0)),
            ],
        ));
        let b = loaded(&log(
            Layout::Current,
            &[
                (1_000_000, "ATC_RAT_RLL_P", 0.15, Some(0.135)),
                (1_000_000, "BARO1_GND_PRESS", 97_655.0, None),
                (1_000_000, "COMPASS_OFS_X", -10.0, Some(0.0)),
                (1_000_000, "FENCE_RADIUS", 300.0, Some(300.0)),
                (1_000_000, "INS_GYROFFS_X", 0.02, Some(0.0)),
                (1_000_000, "NEW_NAME", 2.0, Some(2.0)),
            ],
        ));
        let mut panel = ParamsPanel::default();
        // off, the table lists every name of either log, and the toggles
        // count what they would show and add
        let (rows, counts) = panel.rows(&[&a, &b]);
        assert_eq!(names(&rows).len(), 7);
        assert_eq!(
            counts,
            Counts {
                differ: 2,
                one_log: 2,
                learned: 2,
                own: 0
            }
        );
        // on, it narrows to the names both have whose values differ,
        // a recalibrated compass among them and the learned values not
        panel.differences = true;
        let (rows, _) = panel.rows(&[&a, &b]);
        assert_eq!(names(&rows), ["ATC_RAT_RLL_P", "COMPASS_OFS_X"]);
        panel.added.learned = true;
        let (rows, counts) = panel.rows(&[&a, &b]);
        assert_eq!(
            names(&rows),
            [
                "ATC_RAT_RLL_P",
                "BARO1_GND_PRESS",
                "COMPASS_OFS_X",
                "INS_GYROFFS_X"
            ]
        );
        assert_eq!(counts.differ, 4);
        panel.added.one_log = true;
        let (rows, counts) = panel.rows(&[&a, &b]);
        assert_eq!(names(&rows).len(), 6);
        assert!(names(&rows).contains(&"NEW_NAME".to_string()));
        assert!(names(&rows).contains(&"OLD_NAME".to_string()));
        assert_eq!(counts.differ, 6);
        // the filter narrows the counts too
        panel.set_filter("compass");
        let (rows, counts) = panel.rows(&[&a, &b]);
        assert_eq!(names(&rows), ["COMPASS_OFS_X"]);
        assert_eq!(
            counts,
            Counts {
                differ: 1,
                one_log: 0,
                learned: 0,
                own: 0
            }
        );
        // without B, Differences is not on screen and narrows nothing
        panel.set_filter("");
        let (rows, counts) = panel.rows(&[&a]);
        assert_eq!(names(&rows).len(), 6);
        assert_eq!(counts, Counts::default());
    }

    #[test]
    fn a_change_with_no_time_is_told_without_one() {
        let p = Param {
            name: "X".into(),
            initial: 800.0,
            default: None,
            changes: vec![(f64::NAN, 1000.0), (250.0, 1200.0)],
        };
        assert_eq!(story(&p, None), "800 at boot, then 1000, 1200 from 4:10");
    }

    #[test]
    fn the_learned_list_takes_what_changes_by_itself_and_not_calibration() {
        for name in [
            "STAT_BOOTCNT",
            "SYS_NUM_RESETS",
            "BARO1_GND_PRESS",
            "BARO_GND_PRESS",
            "GND_ABS_PRESS",
            "GND_ABS_PRESS2",
            "INS_GYROFFS_X",
            "INS_GYR2OFFS_X",
            "INS_GYR1_CALTEMP",
            "INS4_GYROFFS_X",
            "INS4_GYR_CALTEMP",
            "MOT_THST_HOVER",
            "Q_M_THST_HOVER",
            "ARSPD_OFFSET",
            "ARSPD2_OFFSET",
            "COMPASS_DEC",
        ] {
            assert!(is_learned(name), "{name}");
        }
        for name in [
            "COMPASS_OFS_X",
            "INS_ACCOFFS_X",
            "INS_ACC2OFFS_Y",
            "MOT_THST_EXPO",
            "STAT",
            "COMPASS_DEC2",
            "XSTAT_RUNTIME",
            "INS_GYR_CAL",
            "INS_GYRO_FILTER",
            "INS_GYR_ID",
            "INS4_GYR_ID",
        ] {
            assert!(!is_learned(name), "{name}");
        }
        assert!(glob("*", ""));
        assert!(glob("A*B*C", "AXBYC"));
        assert!(glob("A*B*C", "ABBC"));
        assert!(!glob("A*B", "AXBC"));
        assert!(!glob("AB", "A"));
    }

    #[test]
    fn the_list_of_each_vehicle_s_own_takes_calibration_and_no_setting() {
        // as the firmware logs them
        let mut own: Vec<String> = [
            "AHRS_TRIM_X",
            "BATT_SERIAL_NUM",
            "BATT2_SERIAL_NUM",
            "BRD_SERIAL_NUM",
            "COMPASS_SCALE",
            "COMPASS_SCALE2",
            "INS_ACC1_CALTEMP",
            "INS4_ACC_CALTEMP",
            "MAV_SYSID",
            "SYSID_THISMAV",
        ]
        .map(String::from)
        .into();
        for axis in ["X", "Y", "Z"] {
            for vector in [
                "COMPASS_OFS",
                "COMPASS_OFS2",
                "COMPASS_DIA",
                "COMPASS_DIA3",
                "COMPASS_ODI",
                "COMPASS_ODI2",
                "COMPASS_MOT",
                "COMPASS_MOT3",
                "COMPASS_PMOT1",
                "COMPASS_PMOT4",
                "INS_ACCOFFS",
                "INS_ACC2OFFS",
                "INS_ACC3SCAL",
                "INS4_ACCOFFS",
                "INS4_ACCSCAL",
            ] {
                own.push(format!("{vector}_{axis}"));
            }
            for imu in ["INS_TCAL1", "INS_TCAL3", "INS4_TCAL"] {
                for term in ["ACC1", "ACC3", "GYR1", "GYR3"] {
                    own.push(format!("{imu}_{term}_{axis}"));
                }
            }
        }
        for imu in ["INS_TCAL1", "INS4_TCAL"] {
            own.extend(["TMIN", "TMAX"].map(|end| format!("{imu}_{end}")));
        }
        for name in &own {
            assert!(is_own(name), "{name}");
            assert!(!is_learned(name), "{name} is on one list");
        }

        // the settings beside them, the sensors' IDs, and what is learned
        for name in [
            "AHRS_ORIENTATION",
            "ARSPD_DEVID",
            "BARO1_DEVID",
            "BATT_AMP_OFFSET",
            "COMPASS_CAL_FIT",
            "COMPASS_DEC",
            "COMPASS_DEV_ID",
            "COMPASS_DEV_ID2",
            "COMPASS_MOTCT",
            "COMPASS_OFFS_MAX",
            "COMPASS_ORIENT",
            "COMPASS_PMOT_EN",
            "COMPASS_PMOT_EXP",
            "COMPASS_PRIO1_ID",
            "INS4_ACC_ID",
            "INS4_GYROFFS_X",
            "INS4_POS_X",
            "INS4_TCAL_ENABLE",
            "INS_ACCEL_FILTER",
            "INS_ACC_BODYFIX",
            "INS_ACC_ID",
            "INS_GYROFFS_X",
            "INS_POS1_X",
            "INS_TCAL1_ENABLE",
            "INS_TCAL_OPTIONS",
            "INS_TRIM_OPTION",
            "RC1_TRIM",
            "SERVO1_TRIM",
        ] {
            assert!(!is_own(name), "{name}");
        }
    }

    #[test]
    fn rows_only_b_has_do_not_unfold_and_changes_count_both_logs() {
        let a = loaded(&log(
            Layout::Current,
            &[
                (1_000_000, "RTL_ALT", 1500.0, Some(1500.0)),
                (2_000_000, "RTL_ALT", 2000.0, None),
            ],
        ));
        let b = loaded(&log(
            Layout::Current,
            &[
                (1_000_000, "B_ONLY", 1.0, Some(1.0)),
                (1_000_000, "RTL_ALT", 1500.0, Some(1500.0)),
                (2_000_000, "B_ONLY", 2.0, None),
                (2_000_000, "RTL_ALT", 1800.0, None),
                (3_000_000, "RTL_ALT", 2000.0, None),
            ],
        ));
        let mut panel = ParamsPanel::default();
        panel
            .open
            .extend(["B_ONLY".to_string(), "RTL_ALT".to_string()]);
        let (rows, _) = panel.rows(&[&a, &b]);
        // B_ONLY, then RTL_ALT and A's history: the value at boot and its
        // one change
        assert_eq!(rows.len(), 4);
        let Row::Param(only_b, false) = rows[0] else {
            panic!("a name only B has does not unfold");
        };
        assert_eq!(only_b.name, "B_ONLY");
        assert_eq!(changes_text(&only_b), "0 / 1");
        assert_eq!(only_b.default(), Some(1.0), "B's, with none in A");
        let Row::Param(rtl, true) = rows[1] else {
            panic!("A's history unfolds");
        };
        assert_eq!(changes_text(&rtl), "1 / 2");
        assert!(matches!(rows[2], Row::History(_, 0)));
        assert!(matches!(rows[3], Row::History(_, 1)));
        // without B, A's count alone, and none for a parameter never set
        let (rows, _) = panel.rows(&[&a]);
        let Row::Param(alone, true) = rows[0] else {
            panic!("A's history unfolds without B too");
        };
        assert_eq!(changes_text(&alone), "1");
        let (rows, _) = panel.rows(&[&b]);
        let Row::Param(only_b, true) = rows[0] else {
            panic!("as A, its history unfolds");
        };
        assert_eq!(changes_text(&only_b), "1");
    }

    #[test]
    fn not_default_reads_a_log_without_defaults_against_the_other() {
        // A from firmware that logs no defaults, B from one that does
        let a = loaded(&log(
            Layout::Timed,
            &[
                (1_000_000, "FENCE_RADIUS", 300.0, None),
                (1_000_000, "RTL_ALT", 2000.0, None),
            ],
        ));
        let b = loaded(&log(
            Layout::Current,
            &[
                (1_000_000, "FENCE_RADIUS", 300.0, Some(300.0)),
                (1_000_000, "RTL_ALT", 1500.0, Some(1500.0)),
            ],
        ));
        let panel = ParamsPanel {
            off_default: true,
            ..ParamsPanel::default()
        };
        let (rows, _) = panel.rows(&[&a, &b]);
        assert_eq!(names(&rows), ["RTL_ALT"], "A's 2000 against B's default");
        // A alone has no defaults, so the toggle is off screen
        assert_eq!(names(&panel.rows(&[&a]).0).len(), 2);
    }

    #[test]
    fn changed_after_boot_takes_a_change_in_either_log() {
        let a = loaded(&log(
            Layout::Current,
            &[
                (1_000_000, "X", 1.0, Some(1.0)),
                (1_000_000, "Y", 1.0, Some(1.0)),
                (1_000_000, "Z", 1.0, Some(1.0)),
                (2_000_000, "Y", 2.0, None),
            ],
        ));
        let b = loaded(&log(
            Layout::Current,
            &[
                (1_000_000, "X", 1.0, Some(1.0)),
                (1_000_000, "Y", 1.0, Some(1.0)),
                (1_000_000, "Z", 1.0, Some(1.0)),
                (2_000_000, "X", 3.0, None),
            ],
        ));
        let panel = ParamsPanel {
            changed: true,
            ..ParamsPanel::default()
        };
        assert_eq!(names(&panel.rows(&[&a, &b]).0), ["X", "Y"]);
    }

    #[test]
    fn a_row_of_two_logs_tells_both_stories_on_hover() {
        let a = read_log(&log(
            Layout::Current,
            &[
                (1_000_000, "MOT_THST_HOVER", 0.42, Some(0.35)),
                (1_000_000, "WPNAV_SPEED", 800.0, Some(1000.0)),
                (250_000_000, "WPNAV_SPEED", 1000.0, None),
            ],
        ));
        let b = read_log(&log(
            Layout::Current,
            &[
                (1_000_000, "MOT_THST_HOVER", 0.44, Some(0.3)),
                (1_000_000, "WPNAV_SPEED", 1000.0, Some(1000.0)),
            ],
        ));
        let pairs: Vec<Joined<'_>> = join(&[&a, &b], LogSet::default()).collect();
        let clocks = Clocks {
            a: None,
            b: None,
            letter: Some(Letter::B),
        };
        assert_eq!(
            note(&pairs[1], clocks).as_deref(),
            Some("Apart at boot: A 800 at boot, 1000 from 4:10; B 1000")
        );
        // by the letter it goes by
        let as_c = Clocks {
            letter: Some(Letter::of_other(1)),
            ..clocks
        };
        assert_eq!(
            note(&pairs[0], as_c).as_deref(),
            Some(
                "A 0.42; C 0.44\nC's default 0.3\n\
                 Learned: the autopilot sets it by itself from flight to flight"
            )
        );
        // on the UTC axis each log's story reads through its own clock: A
        // booted at 14:30:00, B two hours later
        let base = |unix_ms: i64| TimeBase {
            gps_start_unix_ms: unix_ms,
            ms_offset: 0,
        };
        let utc = Clocks {
            a: Some(base(1_778_769_000_000)),
            b: Some(base(1_778_776_200_000)),
            letter: Some(Letter::B),
        };
        let mut b_story = b[1].clone();
        b_story.changes = vec![(250.0, 1200.0)];
        let mut pair = pairs[1];
        pair.params[1] = Some(&b_story);
        assert_eq!(
            note(&pair, utc).as_deref(),
            Some("A 800 at boot, 1000 from 14:34:10; B 1000 at boot, 1200 from 16:34:10")
        );

        // many changes are told in part
        let mut p = a[1].clone();
        p.changes = (1..=6u8)
            .map(|i| (f64::from(i) * 60.0, 1000.0 + f32::from(i)))
            .collect();
        assert_eq!(
            story(&p, None),
            "800 at boot, 1001 from 1:00, 1002 from 2:00, 1003 from 3:00, 1004 from 4:00, and 2 more"
        );
    }
}
