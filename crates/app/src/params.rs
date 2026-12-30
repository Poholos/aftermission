//! The log's parameters: the dump at boot and the changes after it, read
//! from the `PARM` records, and the table that lists them with the
//! history of each one that changed. While another log is compared with
//! it, the table shows that log's values beside A's and can narrow to what
//! differs. It is called B here, whichever letter it goes by on screen.
//! With more logs open the table compares A with all of them, and tells
//! for each parameter which differ from it, until a menu says otherwise.
//! A row unfolds there to those logs and the ones that changed the value,
//! each with its own.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use dflog::Log;
use dflog::time::TimeBase;
use egui_extras::{Column, TableBuilder, TableRow};

use crate::app::ToolbarRows;
use crate::filter::Filter;
use crate::legend::{self, SMALL_CHIP};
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

    fn contains(self, place: usize) -> bool {
        self.0 & (1 << place) != 0
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn len(self) -> usize {
        self.0.count_ones() as usize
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
    /// The logs whose values differ from A's.
    differ: LogSet,
    /// The logs that lack the name while A has it, or have it while A
    /// lacks it.
    unlike: LogSet,
    kind: Kind,
}

/// The logs the Differs column marks for a name: those that are not as A
/// is, or A alone where every other log is alike against it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Marks {
    /// The logs whose values differ.
    differ: LogSet,
    /// The logs that lack a name A has, or have one A lacks.
    unlike: LogSet,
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
        let (mut differ, mut unlike) = (LogSet::default(), LogSet::default());
        for (place, other) in params[..logs].iter().enumerate().skip(1) {
            match (a, other) {
                (Some(a), Some(b)) if differs(a, b) => differ.insert(place),
                (Some(_), Some(_)) | (None, None) => {}
                (Some(_), None) | (None, Some(_)) => unlike.insert(place),
            }
        }
        let kind = if differ.is_empty() {
            if unlike.is_empty() {
                Kind::Alike
            } else {
                Kind::NotInAll
            }
        } else if is_own(name) && differ.all_in(vehicles) {
            Kind::Own
        } else if is_learned(name) {
            Kind::Learned
        } else {
            Kind::Differs
        };
        Self {
            name,
            params,
            differ,
            unlike,
            kind,
        }
    }

    fn a(&self) -> Option<&'a Param> {
        self.params[0]
    }

    /// Its parameter in B, where the table compares A with one log.
    fn b(&self) -> Option<&'a Param> {
        self.params[1]
    }

    /// Which of the `logs` compared the Differs column marks. Where two
    /// others or more are alike against A, A's mark alone says so: a mark
    /// on each of them would look the same as a value of its own in every
    /// log.
    fn marks(&self, logs: usize) -> Marks {
        let others = self.params.get(1..logs).unwrap_or_default();
        let mut a = LogSet::default();
        a.insert(0);
        let alike = others
            .windows(2)
            .all(|pair| matches!(pair, [Some(one), Some(next)] if !differs(one, next)));
        let mut marks = Marks {
            differ: self.differ,
            unlike: self.unlike,
        };
        if others.len() > 1 {
            if self.differ.len() == others.len() && alike {
                marks.differ = a;
            }
            if self.unlike.len() == others.len() {
                marks.unlike = a;
            }
        }
        marks
    }

    /// Whether the log at `place` differs from A, or has the name while A
    /// lacks it, or the other way around.
    fn apart(&self, place: usize) -> bool {
        self.differ.contains(place) || self.unlike.contains(place)
    }

    /// The logs beside A with something to tell: those apart from it, and
    /// those that changed the value.
    fn telling(&self) -> impl Iterator<Item = usize> {
        (1..MAX_LOGS).filter(|&place| {
            self.apart(place) || self.params[place].is_some_and(|p| !p.changes.is_empty())
        })
    }

    /// Whether its row has others to unfold to under `columns`: A's
    /// history, and with every log compared the logs with something to
    /// tell.
    fn unfolds(&self, columns: Columns) -> bool {
        self.a().is_some_and(|p| !p.changes.is_empty())
            || (columns == Columns::Every && self.telling().next().is_some())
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

/// The panel's state: the filter, the narrowing toggles, and the names
/// that are unfolded.
#[derive(Debug, Default)]
pub struct ParamsPanel {
    filter: String,
    /// Only parameters whose last value is not the default.
    off_default: bool,
    /// Only parameters with a change after boot.
    changed: bool,
    /// While another log is compared, only the names whose values differ.
    differences: bool,
    added: Additions,
    /// Which logs are compared with A while two or more are open beside
    /// it, once the person has chosen. Until then all of them are.
    against: Option<Against>,
    open: HashSet<String>,
}

/// Which logs the table compares with A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Against {
    /// The one compared with it in the other panels.
    Compared,
    /// Every one open.
    All,
}

impl Against {
    const ALL: [Against; 2] = [Against::Compared, Against::All];

    /// The menu's words for it, with `compared` the log compared with A.
    fn label(self, compared: Letter) -> String {
        match self {
            Against::Compared => format!("A and {compared}"),
            Against::All => "Every log".into(),
        }
    }
}

/// What is listed as well while Differences is on, each off at first.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Additions {
    /// The names only some of the logs have, which of two is one.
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

/// One row of the table.
#[derive(Clone, Copy)]
enum Row<'a> {
    /// A name with its parameter in each log compared, and whether it is
    /// unfolded, to the rows below.
    Param(Joined<'a>, bool),
    /// A step of A's history: 0 is the boot value and n change n.
    History(&'a Param, usize),
    /// A name in the log at a place beside A, where every log is compared.
    Other(Joined<'a>, usize),
}

/// What Differences shows and what each of its additions adds, under the
/// other toggles and the filter.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    /// The rows Differences shows, with its additions as they are.
    differ: usize,
    /// The names only some of the logs have.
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

/// The columns the table has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Columns {
    /// A's values alone.
    One,
    /// A's values and B's beside them.
    Pair,
    /// A's values and which of the other logs differ.
    Every,
}

/// A log the table compares, as its texts tell of it.
#[derive(Debug, Clone)]
struct Side {
    letter: Letter,
    /// Its vehicle's system ID where it has one, and its name:
    /// `ID 3 flight.bin`.
    called: String,
    /// The clock its times read through, None for the boot clock.
    clock: Option<TimeBase>,
}

/// How the table shows its rows.
#[derive(Debug)]
struct View {
    columns: Columns,
    /// The logs compared, A first, in the order their parameters are in a
    /// row.
    sides: Vec<Side>,
}

impl View {
    /// A's clock.
    fn a_clock(&self) -> Option<TimeBase> {
        self.sides.first().and_then(|a| a.clock)
    }

    /// The letters of the logs `of`: `B`, `B and C` or `B, C and D`.
    fn letters(&self, of: LogSet) -> String {
        let letters: Vec<Letter> = (0..)
            .zip(&self.sides)
            .filter(|&(place, _)| of.contains(place))
            .map(|(_, side)| side.letter)
            .collect();
        listed(&letters)
    }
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

    /// Which of `logs` are compared with A: the choice is for three logs or
    /// more.
    fn against(&self, logs: &[OpenLog]) -> Against {
        if logs.len() > 2 {
            self.against.unwrap_or(Against::All)
        } else {
            Against::Compared
        }
    }

    /// The menu of which logs the table compares with A, while three logs
    /// or more are open. Its words are cut short where there is no room for
    /// them.
    pub fn against_menu(&mut self, ui: &mut egui::Ui, logs: &[OpenLog], compared: Option<LogId>) {
        let compared = logs.iter().find(|open| compared == Some(open.log.id));
        let Some(compared) = compared.filter(|_| logs.len() > 2) else {
            return;
        };
        let current = self.against(logs);
        let width = ui.spacing().combo_width.min(ui.available_width());
        let menu = egui::ComboBox::from_id_salt("params_against")
            .selected_text(current.label(compared.letter))
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                for against in Against::ALL {
                    let label = against.label(compared.letter);
                    if ui.selectable_label(current == against, label).clicked() {
                        self.against = Some(against);
                    }
                }
            });
        menu.response.on_hover_text(match without_parameters(logs) {
            Some(without) => format!("{AGAINST_HINT}\n{without}"),
            None => AGAINST_HINT.to_string(),
        });
    }

    /// The table of the parameters of A, the first of `logs`, with the
    /// toggles and the filter above it, laid out as `toolbar` says. Beside
    /// A's values are those of the one `compared` with it, while B is open;
    /// or with more open, unless that was chosen, the letters of the logs
    /// that differ. A log without parameters is not among those. A click on
    /// a parameter unfolds A's history of it, and with every log compared
    /// the other logs' values, where there are any to tell; the time of a
    /// clicked change is returned, to seek to.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        logs: &[OpenLog],
        compared: Option<LogId>,
        settings: &Settings,
        toolbar: ToolbarRows,
    ) -> Option<f64> {
        let (a, beside) = logs.split_first()?;
        let against = self.against(logs);
        let taking_part = beside.iter().filter(|open| match against {
            Against::Compared => compared == Some(open.log.id),
            Against::All => !open.log.params.is_empty(),
        });
        let open: Vec<&OpenLog> = std::iter::once(a).chain(taking_part).collect();
        let shown: Vec<&LoadedLog> = open.iter().map(|open| &*open.log).collect();
        let view = View {
            columns: match against {
                Against::All => Columns::Every,
                Against::Compared if shown.len() > 1 => Columns::Pair,
                Against::Compared => Columns::One,
            },
            sides: open
                .iter()
                .map(|open| Side {
                    letter: open.letter,
                    called: match open.log.sysid() {
                        Some(id) => format!("ID {id} {}", open.name),
                        None => open.name.clone(),
                    },
                    clock: open.log.wall_clock(settings.time_axis),
                })
                .collect(),
        };
        let before = self.narrowing();
        let (mut rows, counts) = self.rows(&shown, view.columns);
        crate::app::toolbar(ui, toolbar, |ui| {
            if has_defaults(&shown) {
                ui.toggle_value(&mut self.off_default, "Not default");
            }
            ui.toggle_value(&mut self.changed, "Changed after boot");
            if shown.len() > 1 {
                let differences = ui
                    .toggle_value(&mut self.differences, "Differences")
                    .on_hover_text(if view.columns == Columns::Every {
                        "Only the parameters whose values differ from A's in another log, \
                         at boot or at the end"
                    } else {
                        "Only the parameters both logs have whose values differ, at boot or at the end"
                    });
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
                    additions(ui, &mut self.added, counts, vehicles, view.columns);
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
            rows = self.rows(&shown, view.columns).0;
            ui.ctx().request_repaint();
        }
        if rows.is_empty() {
            let none = shown.iter().all(|log| log.params.is_empty());
            ui.weak(match (none, view.columns) {
                (true, Columns::One) => "No parameters in this log.",
                (true, Columns::Pair) => "No parameters in either log.",
                (true, Columns::Every) => "No parameters in any log.",
                (false, _) => "Nothing matches.",
            });
            // the panel keeps its height: it stores what its content used
            ui.take_available_space();
            return None;
        }
        let (seek, toggled) = table(ui, &rows, &view);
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
    /// toggles, each followed by what it unfolds to under `columns` when
    /// it is unfolded: A's history, then the other logs with something to
    /// tell. With them, what Differences and its additions count. "Not
    /// default" counts only while it is on screen, and Differences only
    /// while another log is compared: a toggle left on from the logs before
    /// would otherwise narrow the table with no way to turn it off.
    fn rows<'a>(&self, logs: &[&'a LoadedLog], columns: Columns) -> (Vec<Row<'a>>, Counts) {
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
            let unfolded = self.open.contains(joined.name) && joined.unfolds(columns);
            rows.push(Row::Param(joined, unfolded));
            if !unfolded {
                continue;
            }
            if let Some(p) = joined.a().filter(|p| !p.changes.is_empty()) {
                rows.extend((0..=p.changes.len()).map(|step| Row::History(p, step)));
            }
            if columns == Columns::Every {
                rows.extend(joined.telling().map(|place| Row::Other(joined, place)));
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
/// values are among them where the logs are of different `vehicles`. The
/// `columns` say whether they are two logs or more.
fn additions(
    ui: &mut egui::Ui,
    added: &mut Additions,
    counts: Counts,
    vehicles: bool,
    columns: Columns,
) {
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
        let (not_in_all, hint) = if columns == Columns::Every {
            (
                "Not in every log",
                "Add the parameters some logs have and others lack",
            )
        } else {
            (
                "In one log only",
                "Add the parameters one log has and the other lacks",
            )
        };
        ui.checkbox(
            &mut added.one_log,
            format!("{not_in_all} ({})", counts.one_log),
        )
        .on_hover_text(hint);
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

/// What the menu of which logs to compare says on hover.
const AGAINST_HINT: &str = "Which logs the table compares with A";

/// Which of `logs` have no parameters, and so no part in the table of every
/// log: `C has no parameters`.
fn without_parameters(logs: &[OpenLog]) -> Option<String> {
    let without = logs.iter().filter(|open| open.log.params.is_empty());
    let letters: Vec<Letter> = without.map(|open| open.letter).collect();
    let has = if letters.len() == 1 { "has" } else { "have" };
    (!letters.is_empty()).then(|| format!("{} {has} no parameters", listed(&letters)))
}

/// `letters` as a sentence has them: `B`, `B and C` or `B, C and D`.
fn listed(letters: &[Letter]) -> String {
    let mut text = String::new();
    for (place, letter) in letters.iter().enumerate() {
        text.push_str(match place {
            0 => "",
            _ if place + 1 == letters.len() => " and ",
            _ => ", ",
        });
        let _ = write!(text, "{letter}");
    }
    text
}

/// The title of the column of the logs that differ from A.
const DIFFERS: &str = "Differs";
/// From one mark of the Differs column to the next.
const MARK_STEP: f32 = SMALL_CHIP + 3.0;

/// The width of the Differs column with `others` logs beside A: a mark for
/// each, and its title whole.
fn differs_width(ui: &egui::Ui, others: usize) -> f32 {
    let title = egui::WidgetText::from(egui::RichText::new(DIFFERS).strong()).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    (others as f32 * MARK_STEP).max(title.size().x).ceil()
}

/// What a click in the table asks for: the time of a clicked change, to
/// seek to, and the name of a clicked parameter that unfolds, to fold or
/// unfold.
type Clicked = (Option<f64>, Option<String>);

/// Draw the rows, under the columns `view` has. Each layout has its own
/// id, so each keeps its widths.
fn table(ui: &mut egui::Ui, rows: &[Row<'_>], view: &View) -> Clicked {
    let b = view.sides.get(1).map_or_default(|b| b.letter.to_string());
    let (id, titles): (&str, &[&str]) = match view.columns {
        Columns::One => ("params", &["Name", "Value", "Default", "Changes"]),
        Columns::Pair => ("params_ab", &["Name", "A", &b, "Default", "Changes"]),
        Columns::Every => ("params_all", &["Name", "A", DIFFERS, "Default", "Changes"]),
    };
    let row_height = ui.spacing().interact_size.y;
    let differs = differs_width(ui, view.sides.len().saturating_sub(1));
    // a selectable text would take the click the row is meant to get
    ui.style_mut().interaction.selectable_labels = false;
    let mut clicked = (None, None);
    let mut table = TableBuilder::new(ui)
        .id_salt(id)
        // the table takes the height the panel gives it, no more and no
        // less: its default minimum of 200 px would grow the panel once the
        // rows scroll, and shrinking to a few rows would shrink the panel,
        // which stores the height its content used
        .min_scrolled_height(0.0)
        .auto_shrink(false)
        .striped(true)
        .sense(egui::Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    let values = Column::initial(110.0).at_least(60.0).resizable(true);
    table = match view.columns {
        Columns::One | Columns::Pair => table
            .column(Column::initial(200.0).at_least(80.0).resizable(true))
            .columns(values, titles.len() - 2),
        // narrower, for the marks to be in view in a phone's window, and
        // what is before them cut short where a text is wider, to show whole
        // on hover: a column grown to it once would push them away for good
        Columns::Every => table
            .column(
                Column::initial(170.0)
                    .at_least(80.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(values.clip(true))
            .column(Column::exact(differs))
            .column(values),
    };
    table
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
                Row::Param(joined, unfolded) => {
                    if param_row(&mut row, &joined, unfolded, view) {
                        clicked.1 = Some(joined.name.to_string());
                    }
                }
                Row::History(p, step) => {
                    if let Some(time) = history_row(&mut row, p, step, titles.len(), view) {
                        clicked.0 = Some(time);
                    }
                }
                Row::Other(joined, place) => other_row(&mut row, &joined, place, view),
            });
        });
    clicked
}

/// `text` in a table's cell; whether it was cut short. The row's hover is
/// to tell it whole then: a hover of the cell's own would take that one's
/// place.
fn cut_short(ui: &mut egui::Ui, text: egui::RichText) -> bool {
    let shown = ui.add(egui::Label::new(text).show_tooltip_when_elided(false));
    shown
        .intrinsic_size()
        .is_some_and(|whole| whole.x > shown.rect.width() + 0.5)
}

/// The row of a name; whether it was clicked to fold or unfold it.
fn param_row(row: &mut TableRow<'_, '_>, joined: &Joined<'_>, unfolded: bool, view: &View) -> bool {
    let unfolds = joined.unfolds(view.columns);
    let mut name_cut = false;
    row.col(|ui| {
        let name = format!("{} {}", mark(unfolds, unfolded), joined.name);
        name_cut = cut_short(ui, egui::RichText::new(name).monospace());
    });
    let value = joined.a().map_or_default(|p| value_text(p.last()));
    let mut value_cut = false;
    row.col(|ui| value_cut = cut_short(ui, egui::RichText::new(&value).monospace()));
    match view.columns {
        Columns::One => {}
        Columns::Pair => {
            row.col(|ui| {
                ui.monospace(b_text(joined));
            });
        }
        Columns::Every => {
            row.col(|ui| marks_ui(ui, joined, view));
        }
    }
    row.col(|ui| {
        ui.monospace(joined.default().map_or_default(value_text));
    });
    row.col(|ui| {
        let text = changes_text(joined);
        if !text.is_empty() {
            ui.label(text);
        }
    });
    let mut response = row.response();
    // told only while hovered: most rows never are
    if response.hovered() {
        let lines = [
            name_cut.then(|| joined.name.to_string()),
            value_cut.then_some(value),
            note(joined, view),
        ];
        response = on_hover_lines(response, lines);
    }
    unfolds && response.clicked()
}

/// `response` with those of `lines` there are on hover.
fn on_hover_lines<const N: usize>(
    response: egui::Response,
    lines: [Option<String>; N],
) -> egui::Response {
    let lines: Vec<String> = lines.into_iter().flatten().collect();
    if lines.is_empty() {
        response
    } else {
        response.on_hover_text(lines.join("\n"))
    }
}

/// A row of A's history, of `columns` in all; the time of the change it
/// shows when clicked.
fn history_row(
    row: &mut TableRow<'_, '_>,
    p: &Param,
    step: usize,
    columns: usize,
    view: &View,
) -> Option<f64> {
    let change = step.checked_sub(1).map(|change| p.changes[change]);
    // the names' column cuts a time with its date off at the seconds
    let undated = view.columns == Columns::Every;
    let clock = view.a_clock();
    let mut time_cut = false;
    row.col(|ui| match change {
        Some((time, _)) => {
            let time = if undated {
                timefmt::clock(clock, time, 0.001)
            } else {
                timefmt::stamp(clock, time)
            };
            let time = egui::RichText::new(format!("    {time}"));
            time_cut = cut_short(ui, time.monospace());
        }
        None => {
            ui.weak("    at boot");
        }
    });
    let value = value_text(change.map_or(p.initial, |(_, value)| value));
    let mut value_cut = false;
    row.col(|ui| value_cut = cut_short(ui, egui::RichText::new(&value).monospace()));
    for _ in 2..columns {
        row.col(|_| {});
    }
    let time = change.map(|(time, _)| time);
    let mut response = row.response();
    if response.hovered() {
        let in_part = time_cut || (undated && clock.is_some());
        let lines = [
            time.filter(|_| in_part)
                .map(|time| timefmt::stamp(clock, time)),
            value_cut.then_some(value),
        ];
        response = on_hover_lines(response, lines);
    }
    time.filter(|_| response.clicked())
}

/// The row of a name in the log at `place`: the log, its value, its
/// default where that is not A's, and how often it changed. A click on it
/// does nothing.
fn other_row(row: &mut TableRow<'_, '_>, joined: &Joined<'_>, place: usize, view: &View) {
    let Some(side) = view.sides.get(place) else {
        return;
    };
    let p = joined.params[place];
    let mut log_cut = false;
    row.col(|ui| {
        // as far in as a step of A's history
        let mono = egui::TextStyle::Monospace.resolve(ui.style());
        let indent = 4.0 * ui.fonts_mut(|fonts| fonts.glyph_width(&mono, ' '));
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(indent);
        let room = egui::vec2(SMALL_CHIP, ui.available_height());
        let (rect, chip) = ui.allocate_exact_size(room, egui::Sense::hover());
        legend::small_chip(ui.painter(), rect.center(), side.letter);
        // for a screen reader, before the name
        chip.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, true, side.letter.to_string())
        });
        ui.add_space(4.0);
        log_cut = cut_short(ui, egui::RichText::new(&side.called));
    });
    let value = p.map(|p| other_value(joined.a(), p));
    let mut value_cut = false;
    row.col(|ui| match &value {
        Some(value) => value_cut = cut_short(ui, egui::RichText::new(value).monospace()),
        None => {
            ui.weak("none");
        }
    });
    // the name's own row marks who differs; a log that only changed the
    // value has a row here too
    row.col(|_| {});
    row.col(|ui| {
        if let Some(default) = p.and_then(|p| own_default(joined.a(), p)) {
            ui.monospace(value_text(default));
        }
    });
    row.col(|ui| {
        if let Some(p) = p.filter(|p| !p.changes.is_empty()) {
            ui.label(p.changes.len().to_string());
        }
    });
    let response = row.response();
    if response.hovered() {
        let lines = [
            log_cut.then(|| side.called.clone()),
            value.filter(|_| value_cut),
            p.and_then(|p| other_line(joined.a(), p, view, side)),
        ];
        on_hover_lines(response, lines);
    }
}

/// The default of `p`, a parameter in another log than A, where that is
/// not the one `a` has.
fn own_default(a: Option<&Param>, p: &Param) -> Option<f32> {
    p.default
        .filter(|&default| a.and_then(|a| a.default) != Some(default))
}

/// What the row of `p`, a parameter in the log `side`, tells on hover
/// beyond its columns: its values over the flight where it changed, beside
/// those of `a` where only the values at boot are apart.
fn other_line(a: Option<&Param>, p: &Param, view: &View, side: &Side) -> Option<String> {
    let told = format!("{} {}", side.letter, story(p, side.clock));
    match a {
        Some(a) if apart_at_boot(a, p) => Some(format!(
            "Apart at boot: A {}; {told}",
            story(a, view.a_clock())
        )),
        _ => (!p.changes.is_empty()).then_some(told),
    }
}

/// The Differs column of a name: a chip for each log it marks, in the
/// letters' order, a hollow one for a log that has the name while A lacks
/// it, or the other way around. A screen reader gets their words.
fn marks_ui(ui: &mut egui::Ui, joined: &Joined<'_>, view: &View) {
    let marks = joined.marks(view.sides.len());
    let count = marks.differ.len() + marks.unlike.len();
    if count == 0 {
        return;
    }
    let size = egui::vec2(count as f32 * MARK_STEP, ui.available_height());
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let mut at = egui::pos2(rect.left() + SMALL_CHIP / 2.0, rect.center().y);
    for (place, side) in view.sides.iter().enumerate() {
        if marks.differ.contains(place) {
            legend::small_chip(ui.painter(), at, side.letter);
        } else if marks.unlike.contains(place) {
            let text = ui.visuals().text_color();
            legend::small_hollow_chip(ui.painter(), at, side.letter, text);
        } else {
            continue;
        }
        at.x += MARK_STEP;
    }
    response.widget_info(|| {
        let words = marks_text(joined, view).unwrap_or_default();
        egui::WidgetInfo::labeled(egui::Role::Label, true, words)
    });
}

/// What the Differs column says of a name in words: `B and C differ, D
/// lacks it`, or `A alone differs`. None where it marks no log.
fn marks_text(joined: &Joined<'_>, view: &View) -> Option<String> {
    let marks = joined.marks(view.sides.len());
    // with the verb for one log, or for more
    let says = |of: LogSet, one: &str, more: &str| {
        let letters = view.letters(of);
        match of.len() {
            0 => None,
            1 if of.contains(0) => Some(format!("{letters} alone {one}")),
            1 => Some(format!("{letters} {one}")),
            _ => Some(format!("{letters} {more}")),
        }
    };
    // of A it tells what A has, and of another log what is not so of A
    let has_it = marks.unlike.contains(0) == joined.a().is_some();
    let parts = [
        says(marks.differ, "differs", "differ"),
        if has_it {
            says(marks.unlike, "has it", "have it")
        } else {
            says(marks.unlike, "lacks it", "lack it")
        },
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The fold mark in front of a parameter's name: down when what it unfolds
/// to follows, right when that is folded, blank when there is nothing.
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
    pair.b().map_or_default(|b| other_value(pair.a(), b))
}

/// The last value of `p`, a parameter in another log than A, with a star
/// where only the values at boot are apart from those of `a`.
fn other_value(a: Option<&Param>, p: &Param) -> String {
    let star = if a.is_some_and(|a| apart_at_boot(a, p)) {
        " *"
    } else {
        ""
    };
    format!("{}{star}", value_text(p.last()))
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

/// The most logs beside A whose values a hover tells.
const STORY_LOGS: usize = 4;

/// What a row says on hover: how the logs compared differ, and whether the
/// value is one the autopilot learns, or differs as each vehicle's own
/// does. None when there is nothing to add to the row, and for A alone.
fn note(joined: &Joined<'_>, view: &View) -> Option<String> {
    let mut lines = match view.columns {
        Columns::One => return None,
        Columns::Pair => pair_lines(joined, view),
        Columns::Every => every_lines(joined, view),
    };
    if is_learned(joined.name) {
        lines.push("Learned: the autopilot sets it by itself from flight to flight".into());
    }
    if joined.kind == Kind::Own {
        lines.push(
            "Each vehicle's own: calibration and IDs differ from one vehicle to another".into(),
        );
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// What a row of two logs tells of them: both logs' values over their
/// flights, for a name that differs or changed, marked when only their
/// values at boot differ; and B's default where it is not A's.
fn pair_lines(pair: &Joined<'_>, view: &View) -> Vec<String> {
    let mut lines = Vec::new();
    if let ([a_side, b_side], Some(a), Some(b)) = (view.sides.as_slice(), pair.a(), pair.b()) {
        let letter = b_side.letter;
        if differs(a, b) || pair.changed() {
            let lead = if apart_at_boot(a, b) {
                "Apart at boot: "
            } else {
                ""
            };
            lines.push(format!(
                "{lead}A {}; {letter} {}",
                story(a, a_side.clock),
                story(b, b_side.clock)
            ));
        }
        if let Some(default) = own_default(Some(a), b) {
            lines.push(format!("{letter}'s default {}", value_text(default)));
        }
    }
    lines
}

/// What a row of every log tells of them: which its marks stand for, and
/// the values over their flights of A and the first few others: the logs
/// that differ from it or have a name it lacks, then the rest that changed
/// it, which have no mark: they changed it as A did, or put it back.
fn every_lines(joined: &Joined<'_>, view: &View) -> Vec<String> {
    let mut lines: Vec<String> = marks_text(joined, view).into_iter().collect();
    let (mut apart, mut alike) = (Vec::new(), Vec::new());
    for (place, (side, p)) in view.sides.iter().zip(joined.params).enumerate().skip(1) {
        let Some(p) = p else {
            continue;
        };
        if joined.apart(place) {
            apart.push((side, p));
        } else if !p.changes.is_empty() {
            alike.push((side, p));
        }
    }
    let more = (apart.len() + alike.len()).saturating_sub(STORY_LOGS);
    let others: Vec<String> = apart
        .into_iter()
        .chain(alike)
        .take(STORY_LOGS)
        .map(|(side, p)| format!("{} {}", side.letter, story(p, side.clock)))
        .collect();
    let a = joined
        .a()
        .filter(|a| !others.is_empty() || !a.changes.is_empty())
        .map(|a| format!("A {}", story(a, view.a_clock())));
    let mut told: Vec<String> = a.into_iter().chain(others).collect();
    if more > 0 {
        let logs = if more == 1 { "log" } else { "logs" };
        told.push(format!("and {more} more {logs}"));
    }
    if !told.is_empty() {
        lines.push(told.join("; "));
    }
    lines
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
        assert_eq!(panel.rows(&[&log], Columns::One).0.len(), 1);
    }

    /// `logs` logs under `columns`, on their boot clocks.
    fn view(columns: Columns, logs: usize) -> View {
        let letters = std::iter::once(Letter::A).chain((0..).map(Letter::of_other));
        let sides = letters.take(logs);
        View {
            columns,
            sides: sides
                .map(|letter| Side {
                    letter,
                    called: format!("{letter}.bin"),
                    clock: None,
                })
                .collect(),
        }
    }

    /// The names of the parameter rows, histories left out.
    fn names(rows: &[Row<'_>]) -> Vec<String> {
        rows.iter()
            .filter_map(|row| match row {
                Row::Param(pair, _) => Some(pair.name.to_string()),
                Row::History(..) | Row::Other(..) => None,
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
            names(&panel.rows(&logs, Columns::Every).0),
            ["X"],
            "C's 1 against its own 2"
        );
        panel.off_default = false;
        panel.changed = true;
        let (rows, _) = panel.rows(&logs, Columns::Every);
        assert_eq!(names(&rows), ["Y"]);
        let Row::Param(changed, false) = rows[0] else {
            panic!("A never changed it");
        };
        assert_eq!(changes_text(&changed), "0 / 2");
        panel.changed = false;
        let defaults: Vec<_> = panel
            .rows(&logs, Columns::Every)
            .0
            .iter()
            .filter_map(|row| match row {
                Row::Param(p, _) => Some((p.name, p.default())),
                Row::History(..) | Row::Other(..) => None,
            })
            .collect();
        // A's, which has none, and for a name A lacks the first there is
        assert_eq!(defaults, [("X", None), ("Y", None), ("Z", Some(4.0))]);
    }

    /// What the Differs column says of each name of the logs whose dumps
    /// are `logs`, in words, blank where it marks none.
    fn marked(logs: &[&[(&str, f64)]]) -> Vec<(String, String)> {
        let logs: Vec<Vec<Param>> = logs.iter().map(|values| dump(values)).collect();
        let lists: Vec<&[Param]> = logs.iter().map(Vec::as_slice).collect();
        let every = view(Columns::Every, lists.len());
        join(&lists, LogSet::default())
            .map(|p| {
                (
                    p.name.to_string(),
                    marks_text(&p, &every).unwrap_or_default(),
                )
            })
            .collect()
    }

    #[test]
    fn the_marks_name_who_differs_and_a_alone_where_it_is_the_odd_one_out() {
        let words = |logs: &[&[(&str, f64)]]| -> String {
            let marked = marked(logs);
            assert_eq!(marked.len(), 1);
            marked[0].1.clone()
        };
        let x = |value: f64| [("X", value)];
        let none: [(&str, f64); 0] = [];
        // who differs, in the letters' order
        assert_eq!(words(&[&x(1.0), &x(1.0), &x(1.0)]), "");
        assert_eq!(words(&[&x(1.0), &x(2.0), &x(1.0)]), "B differs");
        assert_eq!(
            words(&[&x(1.0), &x(2.0), &x(1.0), &x(3.0)]),
            "B and D differ"
        );
        // every other log, but not all with one value: not A's doing
        assert_eq!(
            words(&[&x(1.0), &x(2.0), &x(3.0), &x(3.0)]),
            "B, C and D differ"
        );
        // all alike against A, which takes two
        assert_eq!(words(&[&x(1.0), &x(2.0), &x(2.0)]), "A alone differs");
        assert_eq!(words(&[&x(1.0), &x(2.0)]), "B differs");
        // but not where one of them is as A is, or lacks the name
        assert_eq!(
            words(&[&x(1.0), &x(2.0), &x(2.0), &x(1.0)]),
            "B and C differ"
        );
        assert_eq!(
            words(&[&x(1.0), &x(2.0), &x(2.0), &none]),
            "B and C differ, D lacks it"
        );
        // who has it, and who lacks it
        assert_eq!(words(&[&x(1.0), &none, &x(1.0)]), "B lacks it");
        assert_eq!(words(&[&x(1.0), &none, &none]), "A alone has it");
        assert_eq!(words(&[&x(1.0), &none, &x(1.0), &none]), "B and D lack it");
        assert_eq!(words(&[&none, &x(1.0), &none]), "B has it");
        assert_eq!(words(&[&none, &x(1.0), &x(2.0)]), "A alone lacks it");
        assert_eq!(words(&[&none, &x(1.0), &none, &x(2.0)]), "B and D have it");
        assert_eq!(words(&[&x(1.0), &none]), "B lacks it");
    }

    #[test]
    fn values_apart_at_boot_alone_keep_a_from_being_the_odd_one_out() {
        let flight = |boot: f64| {
            read_log(&log(
                Layout::Current,
                &[(1_000_000, "X", boot, None), (2_000_000, "X", 5.0, None)],
            ))
        };
        let (a, b, c) = (flight(1.0), flight(2.0), flight(3.0));
        let words = |lists: &[&[Param]]| {
            let joined = join(lists, LogSet::default()).next().unwrap();
            marks_text(&joined, &view(Columns::Every, lists.len()))
        };
        // all end on 5
        assert_eq!(words(&[&a, &b, &c]).as_deref(), Some("B and C differ"));
        assert_eq!(words(&[&a, &b, &b]).as_deref(), Some("A alone differs"));
    }

    #[test]
    fn a_row_of_every_log_tells_who_differs_and_the_first_few_values() {
        let steady = |value: f64| dump(&[("WP_SPD", value)]);
        // set to 8 and put back: no mark, but told
        let back = read_log(&log(
            Layout::Current,
            &[
                (1_000_000, "WP_SPD", 10.0, None),
                (60_000_000, "WP_SPD", 8.0, None),
                (90_000_000, "WP_SPD", 10.0, None),
            ],
        ));
        let told = |lists: &[&[Param]]| {
            let joined = join(lists, LogSet::default()).next().unwrap();
            note(&joined, &view(Columns::Every, lists.len()))
        };
        let (ten, six) = (steady(10.0), steady(6.0));
        assert_eq!(told(&[&ten, &ten, &ten]), None);
        assert_eq!(
            told(&[&ten, &six, &ten, &back]).as_deref(),
            Some("B differs\nA 10; B 6; D 10 at boot, 8 from 1:00, 10 from 1:30")
        );
        assert_eq!(
            told(&[&back, &ten, &ten]).as_deref(),
            Some("A 10 at boot, 8 from 1:00, 10 from 1:30")
        );
        // four of them, and how many more
        let others = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0].map(steady);
        let mut lists: Vec<&[Param]> = vec![&ten];
        lists.extend(others.iter().map(Vec::as_slice));
        assert_eq!(
            told(&lists).as_deref(),
            Some("B, C, D, E, F and G differ\nA 10; B 1; C 2; D 3; E 4; and 2 more logs")
        );
        lists.pop();
        assert!(told(&lists).unwrap().ends_with("; E 4; and 1 more log"));
        // a log that differs goes before the others that changed it
        assert_eq!(
            told(&[&ten, &back, &back, &back, &back, &six]).as_deref(),
            Some(
                "F differs\nA 10; F 6; B 10 at boot, 8 from 1:00, 10 from 1:30; \
                 C 10 at boot, 8 from 1:00, 10 from 1:30; \
                 D 10 at boot, 8 from 1:00, 10 from 1:30; and 1 more log"
            )
        );
        // a name A lacks has its values nowhere else
        assert_eq!(
            told(&[&[], &six, &ten]).as_deref(),
            Some("A alone lacks it\nB 6; C 10")
        );
        // the lists are told of too
        let learned = |value| dump(&[("STAT_BOOTCNT", value)]);
        assert_eq!(
            told(&[&learned(1.0), &learned(2.0), &learned(1.0)]).as_deref(),
            Some(
                "B differs\nA 1; B 2\n\
                 Learned: the autopilot sets it by itself from flight to flight"
            )
        );
    }

    #[test]
    fn a_row_unfolds_to_the_logs_with_something_to_tell() {
        let flight = |values: &[(&str, f64)], changes: &[(u64, &str, f64)]| {
            let at_boot = values.iter().map(|&(name, value)| (1_000_000, name, value));
            let records: Vec<_> = at_boot
                .chain(changes.iter().copied())
                .map(|(at, name, value)| (at, name, value, None))
                .collect();
            loaded(&log(Layout::Current, &records))
        };
        let climb = [(60_000_000, "SET", 10.0)];
        // A to E
        let flights = [
            flight(&[("SAME", 1.0), ("SET", 8.0), ("STEADY", 1.0)], &climb),
            flight(&[("SAME", 1.0), ("SET", 6.0), ("STEADY", 1.0)], &[]),
            flight(
                &[("LACK", 4.0), ("SAME", 1.0), ("SET", 8.0), ("STEADY", 2.0)],
                &climb,
            ),
            flight(&[("SAME", 1.0), ("SET", 10.0), ("STEADY", 1.0)], &[]),
            flight(&[("LACK", 5.0), ("SAME", 1.0), ("STEADY", 1.0)], &[]),
        ];
        let logs = flights.each_ref();
        let mut panel = ParamsPanel::default();
        let folded = |rows: &[Row<'_>]| rows.iter().all(|row| matches!(row, Row::Param(_, false)));
        let (rows, _) = panel.rows(&logs, Columns::Every);
        assert_eq!(names(&rows), ["LACK", "SAME", "SET", "STEADY"]);
        assert!(folded(&rows) && rows.len() == 4);

        panel.open = ["LACK", "SAME", "SET", "STEADY"].map(String::from).into();
        let told = |rows: &[Row<'_>]| -> Vec<String> {
            rows.iter()
                .map(|row| match row {
                    Row::Param(joined, unfolded) => format!(
                        "{}{}",
                        mark(joined.unfolds(Columns::Every), *unfolded),
                        joined.name
                    ),
                    Row::History(_, step) => format!("step {step}"),
                    Row::Other(joined, place) => {
                        let value = joined.params[*place].map(|p| other_value(joined.a(), p));
                        format!("{place}: {}", value.unwrap_or("none".into()))
                    }
                })
                .collect()
        };
        assert_eq!(
            told(&panel.rows(&logs, Columns::Every).0),
            [
                // those that have what A lacks, not those that lack it too
                "\u{25be}LACK",
                "2: 4",
                "4: 5",
                // nothing to tell
                " SAME",
                // A's history, then who differs, changed it as A did, is
                // apart at boot alone, and lacks it
                "\u{25be}SET",
                "step 0",
                "step 1",
                "1: 6",
                "2: 10",
                "3: 10 *",
                "4: none",
                // without a history in A
                "\u{25be}STEADY",
                "2: 2",
            ]
        );
        // a pair's rows, and one log's, unfold to A's history alone
        let (rows, _) = panel.rows(&logs[..2], Columns::Pair);
        assert_eq!(rows.len(), 5);
        assert!(!rows.iter().any(|row| matches!(row, Row::Other(..))));
        assert_eq!(panel.rows(&logs[..1], Columns::One).0.len(), 5);
    }

    #[test]
    fn a_log_s_row_tells_its_changes_and_values_apart_at_boot() {
        let every = view(Columns::Every, 3);
        let flight = |records: &[(u64, f64)]| {
            let records: Vec<_> = records
                .iter()
                .map(|&(at, value)| (at, "X", value, None))
                .collect();
            read_log(&log(Layout::Current, &records))
        };
        let steady = flight(&[(1_000_000, 5.0)]);
        let climb = flight(&[(1_000_000, 1.0), (60_000_000, 5.0)]);
        let c = &every.sides[2];
        let line = |a: Option<&Param>, p: &Param| other_line(a, p, &every, c);
        // its column has all there is of a steady value
        assert_eq!(line(Some(&steady[0]), &steady[0]), None);
        assert_eq!(line(None, &steady[0]), None);
        assert_eq!(
            line(None, &climb[0]).as_deref(),
            Some("C 1 at boot, 5 from 1:00")
        );
        assert_eq!(
            line(Some(&climb[0]), &climb[0]).as_deref(),
            Some("C 1 at boot, 5 from 1:00")
        );
        // its default, where A's is another or none
        let with = |default: Option<f32>| {
            let mut p = steady[0].clone();
            p.default = default;
            p
        };
        let (none, one, two) = (with(None), with(Some(1.0)), with(Some(2.0)));
        assert_eq!(own_default(Some(&one), &one), None);
        assert_eq!(own_default(Some(&one), &two), Some(2.0));
        assert_eq!(own_default(Some(&none), &two), Some(2.0));
        assert_eq!(own_default(None, &two), Some(2.0));
        assert_eq!(own_default(Some(&one), &none), None);
        // what the star stands for
        assert_eq!(
            line(Some(&climb[0]), &steady[0]).as_deref(),
            Some("Apart at boot: A 1 at boot, 5 from 1:00; C 5")
        );
    }

    #[test]
    fn a_log_s_row_tells_each_log_s_times_on_its_own_clock() {
        let mut every = view(Columns::Every, 3);
        let from = |unix_ms: i64| {
            Some(TimeBase {
                gps_start_unix_ms: unix_ms,
                ms_offset: 0,
            })
        };
        // A began at 08:00 of the day, and C at 09:30
        every.sides[0].clock = from(8 * 3_600_000);
        every.sides[2].clock = from(9 * 3_600_000 + 30 * 60_000);
        let climb = |from: f64| {
            let records = [(1_000_000, "X", from, None), (60_000_000, "X", 5.0, None)];
            read_log(&log(Layout::Current, &records)).remove(0)
        };
        assert_eq!(
            other_line(Some(&climb(1.0)), &climb(2.0), &every, &every.sides[2]).as_deref(),
            Some("Apart at boot: A 1 at boot, 5 from 08:01:00; C 2 at boot, 5 from 09:31:00")
        );
    }

    #[test]
    fn every_log_is_compared_from_three_on_until_the_person_chooses() {
        let logs: Vec<OpenLog> = (0..3)
            .map(|place| OpenLog::at(place, std::sync::Arc::new(loaded(&[])), 0.0))
            .collect();
        let mut panel = ParamsPanel::default();
        assert_eq!(panel.against(&logs[..1]), Against::Compared);
        assert_eq!(panel.against(&logs[..2]), Against::Compared);
        assert_eq!(panel.against(&logs), Against::All);
        panel.against = Some(Against::Compared);
        assert_eq!(panel.against(&logs), Against::Compared);
        // a pair has no menu to say so in
        panel.against = Some(Against::All);
        assert_eq!(panel.against(&logs[..2]), Against::Compared);
        assert_eq!(
            without_parameters(&logs).as_deref(),
            Some("A, B and C have no parameters")
        );
        assert_eq!(
            without_parameters(&logs[2..]).as_deref(),
            Some("C has no parameters")
        );
        assert_eq!(without_parameters(&[]), None);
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
        let (rows, counts) = panel.rows(&[&a, &again], Columns::Pair);
        assert_eq!(names(&rows), ["AHRS_TRIM_X", "WP_SPD"]);
        assert_eq!((counts.differ, counts.own), (2, 0));

        let other = flight(2.0, 0.02, 6.0);
        let (rows, counts) = panel.rows(&[&a, &other], Columns::Pair);
        assert_eq!(names(&rows), ["WP_SPD"]);
        assert_eq!((counts.differ, counts.own), (1, 2));
        assert_eq!(counts.held_back(panel.added), 2);
        panel.added.own = true;
        let (rows, counts) = panel.rows(&[&a, &other], Columns::Pair);
        assert_eq!(names(&rows), ["AHRS_TRIM_X", "MAV_SYSID", "WP_SPD"]);
        assert_eq!((counts.differ, counts.own), (3, 2));
        assert_eq!(counts.held_back(panel.added), 0);
        assert_eq!(counts.held_back(Additions::default()), 2);

        // told on hover where that is why it is held back
        let pair = view(Columns::Pair, 2);
        let told = |row: &Row<'_>| match row {
            Row::Param(p, _) => note(p, &pair).unwrap_or_default(),
            Row::History(..) | Row::Other(..) => String::new(),
        };
        assert_eq!(
            told(&rows[0]),
            "A 0.01; B 0.02\nEach vehicle's own: calibration and IDs differ from one vehicle to another"
        );
        assert_eq!(told(&rows[2]), "A 10; B 6");
        assert_eq!(
            told(&panel.rows(&[&a, &again], Columns::Pair).0[0]),
            "A 0.01; B 0.02"
        );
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
        let (rows, counts) = panel.rows(&[&a, &b], Columns::Pair);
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
        let (rows, _) = panel.rows(&[&a, &b], Columns::Pair);
        assert_eq!(names(&rows), ["ATC_RAT_RLL_P", "COMPASS_OFS_X"]);
        panel.added.learned = true;
        let (rows, counts) = panel.rows(&[&a, &b], Columns::Pair);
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
        let (rows, counts) = panel.rows(&[&a, &b], Columns::Pair);
        assert_eq!(names(&rows).len(), 6);
        assert!(names(&rows).contains(&"NEW_NAME".to_string()));
        assert!(names(&rows).contains(&"OLD_NAME".to_string()));
        assert_eq!(counts.differ, 6);
        // the filter narrows the counts too
        panel.set_filter("compass");
        let (rows, counts) = panel.rows(&[&a, &b], Columns::Pair);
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
        let (rows, counts) = panel.rows(&[&a], Columns::One);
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
        let (rows, _) = panel.rows(&[&a, &b], Columns::Pair);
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
        let (rows, _) = panel.rows(&[&a], Columns::One);
        let Row::Param(alone, true) = rows[0] else {
            panic!("A's history unfolds without B too");
        };
        assert_eq!(changes_text(&alone), "1");
        let (rows, _) = panel.rows(&[&b], Columns::One);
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
        let (rows, _) = panel.rows(&[&a, &b], Columns::Pair);
        assert_eq!(names(&rows), ["RTL_ALT"], "A's 2000 against B's default");
        // A alone has no defaults, so the toggle is off screen
        assert_eq!(names(&panel.rows(&[&a], Columns::One).0).len(), 2);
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
        assert_eq!(names(&panel.rows(&[&a, &b], Columns::Pair).0), ["X", "Y"]);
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
        let mut as_b = view(Columns::Pair, 2);
        assert_eq!(
            note(&pairs[1], &as_b).as_deref(),
            Some("Apart at boot: A 800 at boot, 1000 from 4:10; B 1000")
        );
        // by the letter it goes by
        let mut as_c = view(Columns::Pair, 2);
        as_c.sides[1].letter = Letter::of_other(1);
        assert_eq!(
            note(&pairs[0], &as_c).as_deref(),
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
        as_b.sides[0].clock = Some(base(1_778_769_000_000));
        as_b.sides[1].clock = Some(base(1_778_776_200_000));
        let mut b_story = b[1].clone();
        b_story.changes = vec![(250.0, 1200.0)];
        let mut pair = pairs[1];
        pair.params[1] = Some(&b_story);
        assert_eq!(
            note(&pair, &as_b).as_deref(),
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
