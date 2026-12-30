//! A scanned log as the review tool sees it: message types with their
//! fields, units and instances, a time for every record, the flight mode
//! changes, the wall-clock base, the vehicle's track, its events and its
//! parameters. Built once, off the UI thread, from a [`dflog::Log`];
//! series are extracted from it on demand.

use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};

use dflog::columns::{self, ColumnError};
use dflog::time::TimeBase;
use dflog::{FmtDef, Log, ScanStats};

use crate::codes;
use crate::modes::Vehicle;
use crate::params::{self, Param};
use crate::settings::TimeAxis;

/// One field of a message type, with the units metadata the log carries
/// for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub label: String,
    /// The format character the field decodes by.
    pub code: char,
    /// The unit name from the log's `UNIT` table, such as `deg` or `m/s`.
    pub unit: Option<String>,
    /// The factor that takes the decoded value to its unit, when the
    /// format character does not already apply it, as the log carries it;
    /// see [`display_multiplier`]. [`Scale::of`] applies it.
    pub multiplier: Option<f64>,
    /// Whether the field decodes to a number and so can be plotted.
    pub numeric: bool,
}

impl Field {
    /// The label with its unit: `Roll (deg)`.
    #[must_use]
    pub fn title(&self) -> String {
        match &self.unit {
            Some(unit) if !unit.is_empty() => format!("{} ({unit})", self.label),
            _ => self.label.clone(),
        }
    }
}

/// The field a message type carries its board time in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeField {
    pub label: &'static str,
    /// From the field's unit to seconds.
    pub scale: f64,
}

impl TimeField {
    /// The board-time field of a format: `TimeUS` in microseconds, or in
    /// older logs `TimeMS` in milliseconds. The one exception is the old
    /// GPS record, where `TimeMS` is milliseconds into the GPS week beside
    /// the `Week` number, and the board time is its `T` field.
    fn of(fmt: &FmtDef) -> Option<TimeField> {
        let has = |label: &str| fmt.labels.iter().any(|l| l == label);
        let millis = |label: &'static str| TimeField { label, scale: 1e-3 };
        if has("TimeUS") {
            Some(TimeField {
                label: "TimeUS",
                scale: 1e-6,
            })
        } else if (has("Week") || has("GWk")) && has("T") {
            Some(millis("T"))
        } else if has("TimeMS") {
            Some(millis("TimeMS"))
        } else {
            None
        }
    }
}

/// A message type the log holds records of.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageType {
    pub id: u8,
    pub name: String,
    /// Records of this type in the log.
    pub count: usize,
    pub fields: Vec<Field>,
    /// The label of the field that tells the type's instances apart, such
    /// as `I` of `IMU`, when the log's `FMTU` record marks one.
    pub instance_field: Option<String>,
    /// The instance values seen, when there is more than one; empty for a
    /// type logged as a single instance, which then plots as a whole.
    pub instances: Vec<i64>,
    pub time: Option<TimeField>,
}

impl MessageType {
    #[must_use]
    pub fn field(&self, label: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.label == label)
    }

    /// This type's key for the field `key` names, `key` being this log's
    /// or the other log's of a pair: the same key where this type has it,
    /// else that of instance 0 for a type one log logs as one instance and
    /// the other as several, or the other way round, which stand for each
    /// other. None where the field is no number here, or neither instance
    /// is logged. The one place the rule lives: [`key_in`],
    /// [`LoadedLog::has_series`] and the list of what only B logs all
    /// come here.
    #[must_use]
    pub fn key_for(&self, key: &SeriesKey) -> Option<SeriesKey> {
        if !self.field(&key.field).is_some_and(|f| f.numeric) {
            return None;
        }
        let logged = |instance: Option<i64>| match instance {
            Some(instance) => self.instances.contains(&instance),
            None => self.instances.is_empty(),
        };
        let instance = if logged(key.instance) {
            key.instance
        } else {
            let other = match key.instance {
                None => Some(0),
                Some(0) => None,
                Some(_) => return None,
            };
            if !logged(other) {
                return None;
            }
            other
        };
        Some(SeriesKey {
            instance,
            ..key.clone()
        })
    }
}

/// `log`'s key for the field `key` names in the other log of the pair;
/// see [`MessageType::key_for`]. None where `log` has no type of that
/// name. B's side of a series is found by it, and on a swap A's.
#[must_use]
pub fn key_in(log: &LoadedLog, key: &SeriesKey) -> Option<SeriesKey> {
    log.type_named(&key.type_name)?.key_for(key)
}

/// A flight mode the vehicle entered.
#[derive(Debug, Clone, PartialEq)]
pub struct ModeChange {
    /// Seconds since boot.
    pub time: f64,
    pub number: u8,
    pub name: String,
}

/// What names one plotted quantity: a field of a type, of one instance
/// when the type has several.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SeriesKey {
    pub type_name: String,
    pub field: String,
    pub instance: Option<i64>,
}

impl SeriesKey {
    /// `ATT.Roll`, or `IMU[1].GyrX` for an instance.
    #[must_use]
    pub fn label(&self) -> String {
        match self.instance {
            Some(instance) => format!("{}[{instance}].{}", self.type_name, self.field),
            None => format!("{}.{}", self.type_name, self.field),
        }
    }
}

/// The samples of one series, in log order, with a finite value each.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Series {
    /// Seconds since boot.
    pub xs: Vec<f64>,
    /// In the field's unit.
    pub ys: Vec<f64>,
}

/// Where the vehicle was, from the EKF's `POS` records, or from `GPS`
/// when a log has none; empty when it has neither.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Track {
    /// Seconds since boot, in log order.
    pub times: Vec<f64>,
    /// Degrees.
    pub lats: Vec<f64>,
    /// Degrees.
    pub lons: Vec<f64>,
    /// Meters above sea level; NaN where the record had none.
    pub alts: Vec<f64>,
    /// The type the track was read from: `POS` or `GPS`.
    pub source: &'static str,
    /// The edges, found once; None for an empty track.
    pub bounds: Option<Bounds>,
}

/// The edges of a track, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

impl Track {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.times.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.times.len()
    }

    /// The point nearest in time to `time`.
    #[must_use]
    pub fn nearest(&self, time: f64) -> Option<usize> {
        nearest_index(&self.times, time)
    }

    /// The edges of the track; None when it is empty.
    #[must_use]
    pub fn bounds(&self) -> Option<Bounds> {
        self.bounds
    }
}

/// What kind of record an event came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// A `MSG` text from the firmware.
    Message,
    /// An `ERR` record: a subsystem reporting a fault, or its end.
    Error,
    /// An `EV` record: something the vehicle did.
    Event,
    /// A flight mode change.
    Mode,
    /// A parameter set to a new value after boot.
    Param,
}

/// One line of the events list.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// Seconds since boot.
    pub time: f64,
    pub kind: EventKind,
    pub text: String,
}

/// The rows of some fields of one type, each with its time.
struct TimedColumns {
    /// Seconds since boot, one per row.
    times: Vec<f64>,
    /// Field by field, `rows` values each.
    values: Vec<f64>,
    rows: usize,
}

impl TimedColumns {
    /// The values of the `index`th field asked for.
    fn column(&self, index: usize) -> &[f64] {
        &self.values[index * self.rows..(index + 1) * self.rows]
    }
}

/// A log's id, unique among those built. Unlike its letter, it stays when
/// another log closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LogId(u64);

/// The serial number of an autopilot's board, 96 bits that no two have
/// alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BoardSerial([u32; 3]);

impl BoardSerial {
    /// The number in one of the messages a log starts with: the board's
    /// name, then three words of eight hex digits. The name is left out,
    /// since another build of the firmware may call the same board
    /// something else.
    fn from_message(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let [.., _name, x, y, z] = words[..] else {
            return None;
        };
        let word = |word: &str| {
            let digits = word.len() == 8 && word.bytes().all(|b| b.is_ascii_hexdigit());
            digits.then(|| u32::from_str_radix(word, 16).ok()).flatten()
        };
        Some(Self([word(x)?, word(y)?, word(z)?]))
    }
}

/// The id the next log built takes.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A scanned log with everything the panels show derived from it.
#[derive(Debug)]
pub struct LoadedLog {
    log: Log,
    /// Unique to this log among those built, so what a panel keeps for one
    /// log, as the map its points on screen, is never taken for another's.
    pub id: LogId,
    /// The file's name, for titles.
    pub name: String,
    /// Sorted by name; only types the log holds records of.
    pub types: Vec<MessageType>,
    /// Seconds since boot of every indexed record. A record of a type
    /// without a time field takes the time of the last record before it
    /// that had one.
    pub timeline: Vec<f64>,
    /// The earliest and the latest of the timeline's times, strays left
    /// out, found once; see [`range_without_strays`].
    time_range: Option<(f64, f64)>,
    pub time_base: Option<TimeBase>,
    /// Seconds since boot of the first arming; see [`first_arming`].
    pub armed: Option<f64>,
    /// In log order, consecutive repeats of a mode merged.
    pub modes: Vec<ModeChange>,
    pub vehicle: Vehicle,
    /// The serial number of the autopilot's board, where a message names
    /// it.
    board: Option<BoardSerial>,
    pub stats: ScanStats,
    pub track: Track,
    /// `ATT.Yaw` in degrees, which the map's arrow points by; empty for
    /// a log without it.
    yaw: Series,
    /// In time order.
    pub events: Vec<Event>,
    /// Sorted by name.
    pub params: Vec<Param>,
}

impl LoadedLog {
    /// Derive the model from a scanned log. `name` labels it in the UI.
    #[must_use]
    pub fn build(log: Log, name: String) -> LoadedLog {
        let units = log.units();
        let mut counts = [0usize; 256];
        for &t in &log.index.types {
            counts[usize::from(t)] += 1;
        }

        let mut types: Vec<MessageType> = log
            .fmts
            .iter()
            .filter(|(id, _)| counts[usize::from(**id)] > 0)
            .map(|(&id, fmt)| {
                let fields = fmt
                    .format
                    .chars()
                    .zip(&fmt.labels)
                    .enumerate()
                    .map(|(index, (code, label))| {
                        let meta = units.field_meta(id, index);
                        Field {
                            label: label.clone(),
                            code,
                            unit: meta.unit,
                            multiplier: display_multiplier(code, meta.multiplier),
                            numeric: is_numeric(code),
                        }
                    })
                    .collect();
                MessageType {
                    id,
                    name: fmt.name.clone(),
                    count: counts[usize::from(id)],
                    fields,
                    instance_field: units
                        .instance_field_index(id)
                        .and_then(|i| fmt.labels.get(i).cloned()),
                    instances: Vec::new(),
                    time: TimeField::of(fmt),
                }
            })
            .collect();
        types.sort_by(|a, b| a.name.cmp(&b.name));

        for t in &mut types {
            let Some(field) = &t.instance_field else {
                continue;
            };
            if let Ok(column) = columns::get_columns(&log, &t.name, &[field]) {
                let mut seen: Vec<i64> = column.values.iter().map(|v| *v as i64).collect();
                seen.sort_unstable();
                seen.dedup();
                if seen.len() > 1 {
                    t.instances = seen;
                }
            }
        }

        let own = own_times(&log, &types);
        let time_range = range_without_strays(&own);
        let timeline = timeline(own);
        let vehicle = log
            .records_of(&["MSG"])
            .find_map(|record| Vehicle::from_banner(record.value("Message")?.as_str()?))
            .unwrap_or_default();
        let board = log
            .records_of(&["MSG"])
            .find_map(|record| BoardSerial::from_message(record.value("Message")?.as_str()?));
        let modes = mode_changes(&log, &timeline, vehicle);
        let params = params::read(&log, &timeline);
        let armed = first_arming(&log, &timeline);

        let mut loaded = LoadedLog {
            id: LogId(NEXT_ID.fetch_add(1, Ordering::Relaxed)),
            name,
            types,
            params,
            timeline,
            time_range,
            time_base: log.time_base(),
            armed,
            modes,
            vehicle,
            board,
            stats: log.stats,
            log,
            track: Track::default(),
            yaw: Series::default(),
            events: Vec::new(),
        };
        loaded.track = track(&loaded);
        let yaw = SeriesKey {
            type_name: "ATT".into(),
            field: "Yaw".into(),
            instance: None,
        };
        if loaded.has_series(&yaw) {
            loaded.yaw = loaded.series(&yaw).unwrap_or_default();
        }
        loaded.events = events(&loaded);
        loaded
    }

    #[must_use]
    pub fn type_named(&self, name: &str) -> Option<&MessageType> {
        self.types.iter().find(|t| t.name == name)
    }

    /// The field `key` names, when the log has it.
    #[must_use]
    pub fn field_of(&self, key: &SeriesKey) -> Option<&Field> {
        self.type_named(&key.type_name)?.field(&key.field)
    }

    /// Indexed records.
    #[must_use]
    pub fn records(&self) -> usize {
        self.log.index.len()
    }

    /// What the Parquet export writes: the number of message types and of
    /// records. A record goes by its type's name, so an id whose name a
    /// later `FMT` gave to another id is left out, with its records.
    #[cfg(feature = "parquet")]
    #[must_use]
    pub fn parquet_counts(&self) -> (usize, usize) {
        self.types
            .iter()
            .filter(|t| self.log.name_to_id.get(&t.name) == Some(&t.id))
            .fold((0, 0), |(types, records), t| (types + 1, records + t.count))
    }

    /// Write every message type of the log into `dir` as Parquet, one file
    /// per type, or per instance value with `split_instances`; see
    /// [`dflog::parquet::export`].
    ///
    /// # Errors
    ///
    /// Any error from the exporter, which leaves the files it opened
    /// unfinished in `dir`.
    #[cfg(feature = "parquet")]
    pub fn export_parquet(
        &self,
        dir: &std::path::Path,
        split_instances: bool,
    ) -> Result<dflog::parquet::ExportSummary, dflog::parquet::ExportError> {
        dflog::parquet::export(&self.log, dir, None, split_instances)
    }

    /// The base the time axis reads through: the GPS one when UTC is
    /// chosen and the log has it, none for the boot clock.
    #[must_use]
    pub fn wall_clock(&self, axis: TimeAxis) -> Option<TimeBase> {
        match axis {
            TimeAxis::Utc => self.time_base,
            TimeAxis::Boot => None,
        }
    }

    /// The autopilot's boot on the wall clock, in Unix milliseconds;
    /// None without a GPS time base.
    #[must_use]
    pub fn boot_unix_ms(&self) -> Option<i64> {
        self.time_base
            .map(|base| base.gps_start_unix_ms - base.ms_offset)
    }

    /// The vehicle's `MAVLink` system ID, which tells the logs of several
    /// vehicles apart: the last value of `MAV_SYSID`, or of the name it had
    /// before firmware 4.7. None for a log without either, or whose value
    /// is no ID.
    #[must_use]
    pub fn sysid(&self) -> Option<u8> {
        ["MAV_SYSID", "SYSID_THISMAV"].iter().find_map(|name| {
            let at = self
                .params
                .binary_search_by(|param| param.name.as_str().cmp(name))
                .ok()?;
            let value = self.params[at].last();
            // 0 is a broadcast, not a vehicle's
            let is_id = value.fract() == 0.0 && (1.0..=255.0).contains(&value);
            is_id.then_some(value as u8)
        })
    }

    /// Whether `other` is a log of the same vehicle, as far as the two
    /// tell: by the serial numbers of their boards where both name one,
    /// else by their system IDs, which every vehicle has alike until
    /// someone sets it. Two logs that tell nothing count as one vehicle's.
    #[must_use]
    pub fn same_vehicle(&self, other: &LoadedLog) -> bool {
        match (self.board, other.board) {
            (Some(own), Some(others)) => own == others,
            _ => match (self.sysid(), other.sysid()) {
                (Some(own), Some(others)) => own == others,
                _ => true,
            },
        }
    }

    /// Seconds from the first record's time to the last one's; None for a
    /// log without a timed record.
    #[must_use]
    pub fn duration(&self) -> Option<f64> {
        let first = self.timeline.first()?;
        let last = self.timeline.last()?;
        (first.is_finite() && last.is_finite()).then(|| last - first)
    }

    /// The earliest to the latest time of any record, which playback
    /// runs through; None for a log without a timed record. Unlike
    /// [`Self::duration`], it holds a record logged out of time order, but
    /// not a damaged one whose time is far from those around it.
    #[must_use]
    pub fn time_range(&self) -> Option<RangeInclusive<f64>> {
        self.time_range_moved(0.0)
    }

    /// [`Self::time_range`] on a clock `offset` seconds ahead of the log's
    /// own. Whether a time on that clock is the log's is asked of this:
    /// taken back to the log's clock, one at its very end may round to past
    /// it.
    #[must_use]
    pub fn time_range_moved(&self, offset: f64) -> Option<RangeInclusive<f64>> {
        self.time_range
            .map(|(start, end)| start + offset..=end + offset)
    }

    /// The vehicle's heading at `time`, in degrees clockwise from north:
    /// the `ATT` yaw nearest in time where the log has one, else the
    /// course over the ground between the track's points on either side
    /// of the one nearest `time`. None with neither, and where the track
    /// does not move.
    #[must_use]
    pub fn heading_at(&self, time: f64) -> Option<f64> {
        if let Some(i) = nearest_index(&self.yaw.xs, time) {
            return Some(self.yaw.ys[i].rem_euclid(360.0));
        }
        let track = &self.track;
        let i = track.nearest(time)?;
        let (a, b) = (i.saturating_sub(1), (i + 1).min(track.len() - 1));
        // east and north in degrees of latitude, near enough over the
        // few meters between two points
        let middle = f64::midpoint(track.lats[a], track.lats[b]).to_radians();
        let east = (track.lons[b] - track.lons[a]) * middle.cos();
        let north = track.lats[b] - track.lats[a];
        (east != 0.0 || north != 0.0).then(|| east.atan2(north).to_degrees().rem_euclid(360.0))
    }

    /// Whether `key` names a numeric field of a type in this log, of one
    /// of its instances when it has several.
    #[must_use]
    pub fn has_series(&self, key: &SeriesKey) -> bool {
        // the rule's own key, not one standing for it
        self.type_named(&key.type_name)
            .is_some_and(|t| t.key_for(key).as_ref() == Some(key))
    }

    /// The samples of `key`, in the field's unit against seconds since
    /// boot, rows whose value or time is not finite left out.
    ///
    /// # Errors
    ///
    /// When the type or field is unknown, the field is not numeric, or the
    /// column extraction fails for a malformed format.
    pub fn series(&self, key: &SeriesKey) -> Result<Series, String> {
        let t = self
            .type_named(&key.type_name)
            .ok_or_else(|| format!("unknown message type {}", key.type_name))?;
        let field = t
            .field(&key.field)
            .ok_or_else(|| format!("{} has no field {}", t.name, key.field))?;
        if !field.numeric {
            return Err(format!("{}.{} is text, not a number", t.name, key.field));
        }
        let scale = Scale::of(field.multiplier);
        let cols = self
            .timed_columns(t, &[&key.field], key.instance)
            .map_err(|e| format!("{}: {e}", key.label()))?;
        let values = cols.column(0).iter().map(|&v| scale.apply(v));
        let (xs, ys) = cols
            .times
            .iter()
            .copied()
            .zip(values)
            .filter(finite)
            .unzip();
        Ok(Series { xs, ys })
    }

    /// The rows of `fields` of type `t`, of one instance when given, each
    /// row with its time in seconds since boot: from the type's own time
    /// field, or from the timeline for a type without one.
    fn timed_columns(
        &self,
        t: &MessageType,
        fields: &[&str],
        instance: Option<i64>,
    ) -> Result<TimedColumns, ColumnError> {
        let requested: Vec<&str> = t
            .time
            .map(|time| time.label)
            .into_iter()
            .chain(fields.iter().copied())
            .collect();
        let column = columns::get_columns_filtered(&self.log, &t.name, &requested, instance)?;
        let rows = column.rows as usize;
        let mut values = column.values;
        let times = match t.time {
            Some(time) => {
                let rest = values.split_off(rows);
                let times = values.into_iter().map(|t| t * time.scale).collect();
                values = rest;
                times
            }
            None => column
                .linenos
                .iter()
                .map(|&lineno| self.timeline[lineno as usize])
                .collect(),
        };
        Ok(TimedColumns {
            times,
            values,
            rows,
        })
    }
}

/// The lowest and highest of `values`, which are finite; None when there
/// are none.
#[must_use]
pub fn extent(values: impl IntoIterator<Item = f64>) -> Option<(f64, f64)> {
    values
        .into_iter()
        .fold(None, |range: Option<(f64, f64)>, y| {
            Some(range.map_or((y, y), |(a, b)| (a.min(y), b.max(y))))
        })
}

/// [`nearest_index`] in `xs` moved by `offset`, only for an `x` they reach:
/// one from the first to the last, or, while the log itself goes on, which
/// on the clock of `x` it does over `range`, no farther past either than
/// they are apart on average. A type's last record is seldom the log's,
/// where playing stops. The ends are moved rather than `x` moved back, which
/// may round it to past the end it is at.
#[must_use]
pub fn nearest_in_reach(
    xs: &[f64],
    x: f64,
    offset: f64,
    range: Option<&RangeInclusive<f64>>,
) -> Option<usize> {
    let (first, last) = (xs.first()?, xs.last()?);
    let past = if range.is_some_and(|range| range.contains(&x)) {
        (last - first) / xs.len().saturating_sub(1).max(1) as f64
    } else {
        0.0
    };
    let reach = first + offset - past..=last + offset + past;
    nearest_index(xs, x - offset).filter(|_| reach.contains(&x))
}

/// The index of the value of `xs`, which are non-decreasing, nearest to
/// `x`; None for an empty slice.
#[must_use]
pub fn nearest_index(xs: &[f64], x: f64) -> Option<usize> {
    let after = xs.partition_point(|t| *t < x);
    let candidates = [after.checked_sub(1), (after < xs.len()).then_some(after)];
    candidates
        .into_iter()
        .flatten()
        .min_by(|&a, &b| (xs[a] - x).abs().total_cmp(&(xs[b] - x).abs()))
}

fn finite((x, y): &(f64, f64)) -> bool {
    x.is_finite() && y.is_finite()
}

/// How a field's decoded values reach the unit the log names for them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    /// Already there: no factor applies.
    Unit,
    /// Divided by an exact power of ten. ArduPilot writes its `MULT` table
    /// through a float cast, so the factor standing for 0.1 arrives as
    /// 0.100000001490116, and multiplying by it puts a raw 41 at
    /// 4.100000061094761; even by an exact 0.1 it is 4.1000000000000005.
    /// Dividing by the power the factor stands for gives 4.1. The value is
    /// the exponent: 1 for a tenth, 9 for a billionth.
    Divide(u8),
    /// Multiplied by any other factor, such as 3.6 or 100; by 100 the
    /// product is exact anyway.
    Multiply(f64),
}

/// The powers a `MULT` factor can stand for: 1e-1 (`A`) down to 1e-9
/// (`I`), matched by value, since the table has no `H`.
const POWERS_OF_TEN: [f64; 9] = [1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9];

impl Scale {
    /// The scaling a field's display multiplier calls for.
    #[must_use]
    pub fn of(multiplier: Option<f64>) -> Scale {
        let Some(factor) = multiplier else {
            return Scale::Unit;
        };
        // within 1e-6 relative of a power: the cast's error is under 6e-8,
        // and neighboring powers differ tenfold, so nothing else matches
        POWERS_OF_TEN
            .iter()
            .position(|&power| (factor * power - 1.0).abs() < 1e-6)
            .map_or(Scale::Multiply(factor), |index| {
                Scale::Divide(u8::try_from(index + 1).expect("nine powers at most"))
            })
    }

    #[must_use]
    pub fn apply(self, value: f64) -> f64 {
        match self {
            Scale::Unit => value,
            Scale::Divide(exponent) => value / power_of_ten(exponent),
            Scale::Multiply(factor) => value * factor,
        }
    }
}

/// Ten to `exponent`. Exact for exponents up to 22, since a double holds
/// five to the twenty-second power in its 53 bits and not the next; a
/// [`Scale::Divide`] holds 1 to 9, well inside that.
#[must_use]
pub fn power_of_ten(exponent: u8) -> f64 {
    10f64.powi(i32::from(exponent))
}

/// The factor a plotted value is scaled by. A format character that
/// scales its field (`c`, `C`, `e`, `E`, `L`) already yields the unit the
/// log names, and the `MULT` entry for such a field describes that same
/// scaling, so applying it too would scale twice. Other fields take their
/// multiplier when it is a real factor: the table's own `-` and `?`
/// entries are 0 and 1.
#[must_use]
#[expect(
    clippy::float_cmp,
    reason = "the table's sentinels are the exact values 0 and 1"
)]
pub fn display_multiplier(code: char, multiplier: Option<f64>) -> Option<f64> {
    if matches!(code, 'c' | 'C' | 'e' | 'E' | 'L') {
        return None;
    }
    multiplier.filter(|m| m.is_finite() && *m != 0.0 && *m != 1.0)
}

/// Whether a format character decodes to a number: strings and sample
/// arrays do not.
fn is_numeric(code: char) -> bool {
    !matches!(code, 'n' | 'N' | 'Z' | 'a')
        && u8::try_from(code).is_ok_and(|c| dflog::field_size(c).is_some())
}

/// Seconds since boot of every record, from each type's time field; NaN for
/// the records of types without one.
fn own_times(log: &Log, types: &[MessageType]) -> Vec<f64> {
    let mut times = vec![f64::NAN; log.index.len()];
    for t in types {
        let Some(time) = t.time else {
            continue;
        };
        if let Ok(column) = columns::get_columns(log, &t.name, &[time.label]) {
            for (row, &lineno) in column.linenos.iter().enumerate() {
                times[lineno as usize] = column.values[row] * time.scale;
            }
        }
    }
    times
}

/// How far, in seconds, a record's time is from those of the records around
/// it for it to be a stray, and how near those two are to each other.
const STRAY: f64 = 60.0;

/// The earliest and the latest of `own`, the records' own times in log
/// order, a stray left out: a damaged record's wild time would stretch the
/// playback of every open log. A stray is far from the times before and
/// after it while those two are near each other, so a gap in the log
/// counts, and so do two strays in a row and one at either end. A record
/// without a time vouches for none.
fn range_without_strays(own: &[f64]) -> Option<(f64, f64)> {
    let mut timed = own.iter().copied().filter(|t| t.is_finite()).peekable();
    let mut before: Option<f64> = None;
    extent(std::iter::from_fn(|| {
        loop {
            let time = timed.next()?;
            let around = before.replace(time).zip(timed.peek().copied());
            let stray = around.is_some_and(|(before, after)| {
                (before - after).abs() <= STRAY
                    && (time - before).abs() > STRAY
                    && (time - after).abs() > STRAY
            });
            if !stray {
                return Some(time);
            }
        }
    }))
}

/// Seconds since boot of every record, from their `own` times, the records
/// without one taking the last time before them and the leading ones the
/// first time seen.
fn timeline(own: Vec<f64>) -> Vec<f64> {
    let mut times = own;
    let mut last = f64::NAN;
    for time in &mut times {
        if time.is_nan() {
            *time = last;
        } else {
            last = *time;
        }
    }
    if let Some(first) = times.iter().copied().find(|t| !t.is_nan()) {
        for time in times.iter_mut().take_while(|t| t.is_nan()) {
            *time = first;
        }
    }
    times
}

/// The vehicle's positions: the EKF's `POS` records when the log has them,
/// otherwise the `GPS` records with a fix, from the first receiver that
/// has one when a log has several.
fn track(log: &LoadedLog) -> Track {
    let sources: [(&'static str, Option<&str>); 2] = [("POS", None), ("GPS", Some("Status"))];
    for (name, fix_field) in sources {
        let Some(t) = log.type_named(name) else {
            continue;
        };
        let instances: Vec<Option<i64>> = if t.instances.is_empty() {
            vec![None]
        } else {
            t.instances.iter().map(|&i| Some(i)).collect()
        };
        for instance in instances {
            if let Some(track) = positions(log, t, instance, fix_field, name)
                && !track.is_empty()
            {
                return track;
            }
        }
    }
    Track::default()
}

/// The `Lat`, `Lng` and `Alt` of type `t`'s records, of one `instance`
/// when it has several, each in its unit; rows without a finite time and
/// position, or at 0, 0, are left out, and with `fix_field`, rows whose
/// value there is under 3 (no 3D fix).
fn positions(
    log: &LoadedLog,
    t: &MessageType,
    instance: Option<i64>,
    fix_field: Option<&str>,
    source: &'static str,
) -> Option<Track> {
    let scale = |label: &str| Scale::of(t.field(label).and_then(|f| f.multiplier));
    let scales = [scale("Lat"), scale("Lng"), scale("Alt")];
    let mut fields = vec!["Lat", "Lng", "Alt"];
    fields.extend(fix_field);
    let cols = log.timed_columns(t, &fields, instance).ok()?;
    let mut track = Track {
        source,
        ..Track::default()
    };
    for row in 0..cols.rows {
        let time = cols.times[row];
        let [lat, lon, alt] = [0, 1, 2].map(|i| scales[i].apply(cols.column(i)[row]));
        let fixed = fix_field.is_none() || cols.column(3)[row] >= 3.0;
        let placed = time.is_finite() && lat.is_finite() && lon.is_finite();
        if !fixed || !placed || (lat == 0.0 && lon == 0.0) {
            continue;
        }
        track.times.push(time);
        track.lats.push(lat);
        track.lons.push(lon);
        track.alts.push(alt);
    }
    if let (Some((south, north)), Some((west, east))) = (
        extent(track.lats.iter().copied()),
        extent(track.lons.iter().copied()),
    ) {
        track.bounds = Some(Bounds {
            south,
            west,
            north,
            east,
        });
    }
    Some(track)
}

/// The `MSG`, `ERR` and `EV` records, the mode changes and the parameter
/// changes after boot, in time order.
fn events(log: &LoadedLog) -> Vec<Event> {
    let mut events: Vec<Event> = log
        .modes
        .iter()
        .map(|m| Event {
            time: m.time,
            kind: EventKind::Mode,
            text: m.name.clone(),
        })
        .collect();
    let sources = [
        ("MSG", EventKind::Message),
        ("ERR", EventKind::Error),
        ("EV", EventKind::Event),
    ];
    for (name, kind) in sources {
        for record in log.log.records_of(&[name]) {
            let byte = |field: &str| record.value(field)?.as_f64().map(|v| v as u8);
            let text = match kind {
                EventKind::Message => record
                    .value("Message")
                    .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty()),
                EventKind::Error => match (byte("Subsys"), byte("ECode")) {
                    (Some(subsys), Some(code)) => {
                        Some(codes::error_label(subsys, code, log.vehicle))
                    }
                    _ => None,
                },
                EventKind::Event => byte("Id").map(codes::event_label),
                EventKind::Mode | EventKind::Param => None,
            };
            let Some(text) = text else {
                continue;
            };
            let time = time_of(&log.timeline, record.lineno);
            if time.is_finite() {
                events.push(Event { time, kind, text });
            }
        }
    }
    for param in &log.params {
        let mut before = param.initial;
        for &(time, value) in &param.changes {
            if time.is_finite() {
                events.push(Event {
                    time,
                    kind: EventKind::Param,
                    text: format!(
                        "{} {} -> {}",
                        param.name,
                        params::value_text(before),
                        params::value_text(value)
                    ),
                });
            }
            before = value;
        }
    }
    events.sort_by(|a, b| a.time.total_cmp(&b.time));
    events
}

/// Seconds since boot of the first arming: the first `EV` record of the
/// Armed event, id 10, which firmware has logged for many releases, else
/// the first `ARM` record with `ArmState` 1, which newer firmware logs;
/// None with neither, or neither timed.
fn first_arming(log: &Log, timeline: &[f64]) -> Option<f64> {
    let first = |name: &str, field: &str, value: f64| {
        log.records_of(&[name])
            .filter(|record| record.value(field).and_then(|v| v.as_f64()) == Some(value))
            .map(|record| time_of(timeline, record.lineno))
            .find(|time| time.is_finite())
    };
    first("EV", "Id", 10.0).or_else(|| first("ARM", "ArmState", 1.0))
}

/// Seconds since boot of the record at `lineno` of the timeline.
pub(crate) fn time_of(timeline: &[f64], lineno: u64) -> f64 {
    timeline.get(lineno as usize).copied().unwrap_or(f64::NAN)
}

/// The `MODE` records as mode changes, a run of the same mode as one.
fn mode_changes(log: &Log, timeline: &[f64], vehicle: Vehicle) -> Vec<ModeChange> {
    let mut changes: Vec<ModeChange> = Vec::new();
    for record in log.records_of(&["MODE"]) {
        let number = record
            .value("Mode")
            .or_else(|| record.value("ModeNum"))
            .and_then(|v| v.as_f64());
        let Some(number) = number else {
            continue;
        };
        let number = number as u8;
        if changes.last().is_some_and(|last| last.number == number) {
            continue;
        }
        let time = time_of(timeline, record.lineno);
        changes.push(ModeChange {
            time,
            number,
            name: vehicle.mode_label(number),
        });
    }
    changes
}

#[cfg(test)]
pub(crate) mod testlog {
    //! A synthetic log with the metadata records a modern ArduPilot log
    //! carries; every value is invented.

    use dflog::access::Value;
    use dflog::write::LogWriter;

    /// A copter log: units and multipliers, one mode change, `ATT` with a
    /// scaled field, `IMU` in two instances, a type without a time field,
    /// three `POS` positions, an error, an event, and four parameters, one
    /// of them changed after boot.
    pub fn bytes() -> Vec<u8> {
        let mut w = LogWriter::new();
        define(&mut w);
        metadata(&mut w);
        let us = |t: u64| Value::U64(t);
        let parm = |w: &mut LogWriter, t: u64, name: &str, value: f64, default: f64| {
            w.record(
                "PARM",
                &[
                    us(t),
                    Value::Str(name.into()),
                    Value::F64(value),
                    Value::F64(default),
                ],
            )
            .unwrap();
        };
        // the dump at boot; SIM_RATE_HZ has no default to log
        parm(&mut w, 1_000_000, "WPNAV_SPEED", 1500.0, 1200.0);
        parm(&mut w, 1_000_000, "MIS_TOTAL", 4.0, 4.0);
        parm(&mut w, 1_000_000, "SIM_RATE_HZ", 380.0, f64::NAN);
        parm(&mut w, 1_000_000, "ATC_RAT_RLL_P", 0.137, 0.137);
        w.record(
            "MODE",
            &[us(1_500_000), Value::U64(0), Value::U64(0), Value::U64(26)],
        )
        .unwrap();
        w.record(
            "MODE",
            &[us(1_500_000), Value::U64(0), Value::U64(0), Value::U64(26)],
        )
        .unwrap();
        for i in 0..4u64 {
            let t = 2_000_000 + i * 100_000;
            w.record(
                "ATT",
                &[
                    us(t),
                    Value::F64(1.5 * i as f64),
                    Value::F64(-2.0),
                    Value::F64(90.0 + i as f64),
                ],
            )
            .unwrap();
            // values a float32 holds exactly, so they read back as written
            for inst in 0..2u64 {
                w.record(
                    "IMU",
                    &[
                        us(t + 10 * inst),
                        Value::U64(inst),
                        Value::F64(0.25 * (inst + 1) as f64),
                        Value::F64(0.0),
                        Value::F64(if i == 2 { f64::NAN } else { 0.5 }),
                    ],
                )
                .unwrap();
            }
            if i == 0 {
                w.record("ERR", &[us(2_020_000), Value::U64(3), Value::U64(0)])
                    .unwrap();
                w.record("EV", &[us(2_030_000), Value::U64(10)]).unwrap();
            }
            if i == 1 {
                w.record("NOTM", &[Value::U64(7), Value::F64(42.0)])
                    .unwrap();
            }
            if i == 3 {
                // a mission uploaded after boot, its count logged twice
                parm(&mut w, 2_320_000, "MIS_TOTAL", 7.0, f64::NAN);
                parm(&mut w, 2_330_000, "MIS_TOTAL", 7.0, f64::NAN);
            }
            if i < 3 {
                // a short hop north-east, 50 ms after each attitude sample
                let step = 1e-4 * i as f64;
                w.record(
                    "POS",
                    &[
                        us(t + 50_000),
                        Value::F64(47.0 + step),
                        Value::F64(8.0 + step),
                        Value::F64(500.0 + i as f64),
                        Value::F64(10.0),
                        Value::F64(10.0),
                    ],
                )
                .unwrap();
            }
        }
        w.record(
            "MODE",
            &[us(2_250_000), Value::U64(5), Value::U64(5), Value::U64(1)],
        )
        .unwrap();
        w.into_bytes()
    }

    /// A log to compare with [`bytes`] as B: `ATT` with a roll of 5 to 8
    /// from 10.0 to 10.3 s, then 9 after a gap, at 20 s, and no pitch;
    /// `IMU` logged as one instance; no units, no arming and no GPS.
    pub fn b_bytes() -> Vec<u8> {
        let mut w = LogWriter::new();
        w.define(6, "ATT", "Qc", &["TimeUS", "Roll"]).unwrap();
        w.define(7, "IMU", "QBf", &["TimeUS", "I", "GyrX"]).unwrap();
        for (i, t) in [
            10_000_000u64,
            10_100_000,
            10_200_000,
            10_300_000,
            20_000_000,
        ]
        .into_iter()
        .enumerate()
        {
            w.record("ATT", &[Value::U64(t), Value::F64(5.0 + i as f64)])
                .unwrap();
            w.record("IMU", &[Value::U64(t), Value::U64(0), Value::F64(0.75)])
                .unwrap();
        }
        w.into_bytes()
    }

    /// A log of `ATT` records at `times`, seconds, with an `EV` Armed at
    /// `armed` when given, and a GPS fix, which gives it a time base, at
    /// `fix` when given: `(seconds, milliseconds into the GPS week)`.
    pub fn timed_bytes(times: &[f64], armed: Option<f64>, fix: Option<(f64, u64)>) -> Vec<u8> {
        let us = |seconds: f64| Value::U64((seconds * 1e6).round() as u64);
        let mut w = LogWriter::new();
        w.define(1, "ATT", "Qf", &["TimeUS", "Roll"]).unwrap();
        w.define(2, "EV", "QB", &["TimeUS", "Id"]).unwrap();
        w.define(
            3,
            "GPS",
            "QBIHLL",
            &["TimeUS", "Status", "GMS", "GWk", "Lat", "Lng"],
        )
        .unwrap();
        // in time order, as a log has them
        let mut records: Vec<(f64, &str, Vec<Value>)> = times
            .iter()
            .map(|&t| (t, "ATT", vec![us(t), Value::F64(0.0)]))
            .collect();
        records.extend(armed.map(|t| (t, "EV", vec![us(t), Value::U64(10)])));
        records.extend(fix.map(|(t, ms)| {
            let fix = vec![
                us(t),
                Value::U64(3),
                Value::U64(ms),
                Value::U64(2418),
                Value::F64(42.3),
                Value::F64(-92.7),
            ];
            (t, "GPS", fix)
        }));
        records.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, name, values) in records {
            w.record(name, &values).unwrap();
        }
        w.into_bytes()
    }

    /// A log of a vehicle that says its ID in the parameter `name`: `ATT`
    /// with a roll at 1 s and 2 s, and the parameter at boot.
    pub fn vehicle_bytes(name: &str, id: f64) -> Vec<u8> {
        let mut w = LogWriter::new();
        w.define(1, "PARM", "QNf", &["TimeUS", "Name", "Value"])
            .unwrap();
        w.define(6, "ATT", "Qc", &["TimeUS", "Roll"]).unwrap();
        w.record(
            "PARM",
            &[
                Value::U64(1_000_000),
                Value::Str(name.into()),
                Value::F64(id),
            ],
        )
        .unwrap();
        for t in [1_000_000, 2_000_000] {
            w.record("ATT", &[Value::U64(t), Value::F64(1.0)]).unwrap();
        }
        w.into_bytes()
    }

    /// A log of the parameters `values` at 1 s, then of `changes`, each at
    /// its seconds, and an event at 0.5 s; with the time of day where
    /// `utc`.
    pub fn param_bytes(values: &[(&str, f64)], changes: &[(f64, &str, f64)], utc: bool) -> Vec<u8> {
        let mut w = LogWriter::new();
        w.define(1, "PARM", "QNf", &["TimeUS", "Name", "Value"])
            .unwrap();
        w.define(2, "EV", "QB", &["TimeUS", "Id"]).unwrap();
        w.record("EV", &[Value::U64(500_000), Value::U64(25)])
            .unwrap();
        if utc {
            w.define(3, "GPS", "QBIH", &["TimeUS", "Status", "GMS", "GWk"])
                .unwrap();
            let fix = [600_000, 3, 100_000_000, 2_400].map(Value::U64);
            w.record("GPS", &fix).unwrap();
        }
        let at_boot = values.iter().map(|&(name, value)| (1.0, name, value));
        for (at, name, value) in at_boot.chain(changes.iter().copied()) {
            let at = Value::U64((at * 1e6).round() as u64);
            w.record("PARM", &[at, Value::Str(name.into()), Value::F64(value)])
                .unwrap();
        }
        w.into_bytes()
    }

    /// A log with an event at 0.5 s and a track of `POS` points at
    /// `(seconds, latitude, longitude)`.
    pub fn track_bytes(points: &[(f64, f64, f64)]) -> Vec<u8> {
        let mut w = LogWriter::new();
        w.define(
            9,
            "POS",
            "QLLfff",
            &["TimeUS", "Lat", "Lng", "Alt", "RelHomeAlt", "RelOriginAlt"],
        )
        .unwrap();
        w.define(2, "EV", "QB", &["TimeUS", "Id"]).unwrap();
        w.record("EV", &[Value::U64(500_000), Value::U64(25)])
            .unwrap();
        for &(t, lat, lon) in points {
            w.record(
                "POS",
                &[
                    Value::U64((t * 1e6).round() as u64),
                    Value::F64(lat),
                    Value::F64(lon),
                    Value::F64(500.0),
                    Value::F64(10.0),
                    Value::F64(10.0),
                ],
            )
            .unwrap();
        }
        w.into_bytes()
    }

    /// A log to compare with [`bytes`] as B that logs what A does not: a
    /// `VIBE` type A has none of, with a text field among its numbers;
    /// `ATT` with a `DesRoll` beside A's fields; and `IMU` in three
    /// instances against A's two. From 12 s, four samples 0.1 s apart.
    pub fn b_extra_bytes() -> Vec<u8> {
        let mut w = LogWriter::new();
        w.define(2, "UNIT", "QbZ", &["TimeUS", "Id", "Label"])
            .unwrap();
        w.define(3, "MULT", "Qbd", &["TimeUS", "Id", "Mult"])
            .unwrap();
        w.define(
            4,
            "FMTU",
            "QBNN",
            &["TimeUS", "FmtType", "UnitIds", "MultIds"],
        )
        .unwrap();
        w.define(
            6,
            "ATT",
            "QccCc",
            &["TimeUS", "Roll", "Pitch", "Yaw", "DesRoll"],
        )
        .unwrap();
        w.define(7, "IMU", "QBfff", &["TimeUS", "I", "GyrX", "GyrY", "GyrZ"])
            .unwrap();
        w.define(13, "VIBE", "QfZ", &["TimeUS", "VibeX", "Note"])
            .unwrap();
        let start = Value::U64(1_000_000);
        let id = |c: char| Value::I64(i64::from(c as u8));
        for (c, name) in [('s', "s"), ('E', "rad/s"), ('#', "instance")] {
            w.record("UNIT", &[start.clone(), id(c), Value::Str(name.into())])
                .unwrap();
        }
        for (c, factor) in [('-', 0.0), ('F', 1e-6), ('0', 1.0)] {
            w.record("MULT", &[start.clone(), id(c), Value::F64(factor)])
                .unwrap();
        }
        w.record(
            "FMTU",
            &[
                start,
                Value::U64(7),
                Value::Str("s#EEE".into()),
                Value::Str("F-000".into()),
            ],
        )
        .unwrap();
        for i in 0..4u64 {
            let t = Value::U64(12_000_000 + i * 100_000);
            let step = i as f64;
            w.record(
                "ATT",
                &[
                    t.clone(),
                    Value::F64(1.0 + step),
                    Value::F64(-1.0),
                    Value::F64(45.0),
                    Value::F64(1.5 + step),
                ],
            )
            .unwrap();
            for instance in 0..3u64 {
                w.record(
                    "IMU",
                    &[
                        t.clone(),
                        Value::U64(instance),
                        Value::F64(0.25 * (instance + 1) as f64),
                        Value::F64(0.0),
                        Value::F64(0.5),
                    ],
                )
                .unwrap();
            }
            w.record(
                "VIBE",
                &[t, Value::F64(3.0 + step), Value::Str("calm".into())],
            )
            .unwrap();
        }
        w.into_bytes()
    }

    fn define(w: &mut LogWriter) {
        w.define(1, "MSG", "QZ", &["TimeUS", "Message"]).unwrap();
        w.define(2, "UNIT", "QbZ", &["TimeUS", "Id", "Label"])
            .unwrap();
        w.define(3, "MULT", "Qbd", &["TimeUS", "Id", "Mult"])
            .unwrap();
        w.define(
            4,
            "FMTU",
            "QBNN",
            &["TimeUS", "FmtType", "UnitIds", "MultIds"],
        )
        .unwrap();
        w.define(5, "MODE", "QMBB", &["TimeUS", "Mode", "ModeNum", "Rsn"])
            .unwrap();
        w.define(6, "ATT", "QccC", &["TimeUS", "Roll", "Pitch", "Yaw"])
            .unwrap();
        w.define(7, "IMU", "QBfff", &["TimeUS", "I", "GyrX", "GyrY", "GyrZ"])
            .unwrap();
        w.define(8, "NOTM", "Bf", &["Idx", "Value"]).unwrap();
        w.define(
            9,
            "POS",
            "QLLfff",
            &["TimeUS", "Lat", "Lng", "Alt", "RelHomeAlt", "RelOriginAlt"],
        )
        .unwrap();
        w.define(10, "ERR", "QBB", &["TimeUS", "Subsys", "ECode"])
            .unwrap();
        w.define(11, "EV", "QB", &["TimeUS", "Id"]).unwrap();
        w.define(12, "PARM", "QNff", &["TimeUS", "Name", "Value", "Default"])
            .unwrap();
    }

    /// The banner and the units tables, all at one second.
    fn metadata(w: &mut LogWriter) {
        let t = Value::U64(1_000_000);
        let id = |c: char| Value::I64(i64::from(c as u8));
        let text = |s: &str| Value::Str(s.into());
        w.record("MSG", &[t.clone(), text("ArduCopter V4.7.0 (0000000)")])
            .unwrap();
        for (c, name) in [('s', "s"), ('d', "deg"), ('E', "rad/s"), ('#', "instance")] {
            w.record("UNIT", &[t.clone(), id(c), text(name)]).unwrap();
        }
        // the factors pass through a float32 on the way into a real log
        for (c, factor) in [
            ('-', 0.0f32),
            ('?', 1.0),
            ('F', 1e-6),
            ('B', 0.01),
            ('0', 1.0),
        ] {
            w.record("MULT", &[t.clone(), id(c), Value::F64(f64::from(factor))])
                .unwrap();
        }
        // ATT: TimeUS in seconds through F; Roll, Pitch and Yaw in degrees
        // through B (0.01), which the `c` and `C` format already applies
        w.record(
            "FMTU",
            &[t.clone(), Value::U64(6), text("sddd"), text("FBBB")],
        )
        .unwrap();
        w.record("FMTU", &[t, Value::U64(7), text("s#EEE"), text("F-000")])
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded() -> LoadedLog {
        LoadedLog::build(Log::from_bytes(&testlog::bytes()), "test.bin".into())
    }

    fn close(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    /// A log of the messages `texts` and, where it has one, the vehicle ID
    /// `id`.
    fn named(texts: &[&str], id: Option<f64>) -> LoadedLog {
        use dflog::access::Value;

        let mut w = dflog::write::LogWriter::new();
        w.define(1, "MSG", "QZ", &["TimeUS", "Message"]).unwrap();
        w.define(2, "PARM", "QNff", &["TimeUS", "Name", "Value", "Default"])
            .unwrap();
        let at = || Value::U64(1_000_000);
        for &text in texts {
            w.record("MSG", &[at(), Value::Str(text.into())]).unwrap();
        }
        if let Some(id) = id {
            let name = Value::Str("MAV_SYSID".into());
            w.record("PARM", &[at(), name, Value::F64(id), Value::F64(1.0)])
                .unwrap();
        }
        LoadedLog::build(Log::from_bytes(&w.into_bytes()), "x.bin".into())
    }

    #[test]
    fn a_board_s_serial_number_is_read_from_the_message_that_ends_in_it() {
        let log = named(
            &[
                "ArduCopter V4.7.0 (0000000)",
                "ChibiOS: 00000000",
                "CubeOrange 0041002B 3130510A 37323431",
                "Other 0041002C 3130510A 37323431",
            ],
            None,
        );
        let serial = BoardSerial([0x0041_002B, 0x3130_510A, 0x3732_3431]);
        assert_eq!(log.board, Some(serial), "the first that names one");
        assert_eq!(loaded().board, None);
        for text in [
            // no board before it, a word short, long or not a number, and
            // more after it
            "0041002B 3130510A 37323431",
            "CubeOrange 0041002B 3130510A",
            "CubeOrange 0041002 3130510A 37323431",
            "CubeOrange 0041002BB 3130510A 37323431",
            "CubeOrange +041002B 3130510A 37323431",
            "CubeOrange 0041002G 3130510A 37323431",
            "CubeOrange 0041002B 3130510A 37323431 again",
            "",
        ] {
            assert_eq!(BoardSerial::from_message(text), None, "{text:?}");
        }
    }

    #[test]
    fn two_logs_are_of_one_vehicle_by_their_boards_and_else_by_their_ids() {
        const ONE: &str = "CubeOrange 0041002B 3130510A 37323431";
        const RENAMED: &str = "CubeOrange-Own 0041002B 3130510A 37323431";
        const OTHER: &str = "CubeOrange 0041002C 3130510A 37323431";
        let same = |a: &LoadedLog, b: &LoadedLog| {
            assert_eq!(a.same_vehicle(b), b.same_vehicle(a), "either way round");
            a.same_vehicle(b)
        };
        // the boards go before the IDs, whatever the board is called
        assert!(same(
            &named(&[ONE], Some(1.0)),
            &named(&[RENAMED], Some(2.0))
        ));
        assert!(!same(
            &named(&[ONE], Some(1.0)),
            &named(&[OTHER], Some(1.0))
        ));
        // with a board that one or neither names, the IDs
        for text in [&[ONE][..], &[]] {
            assert!(same(&named(text, Some(3.0)), &named(&[], Some(3.0))));
            assert!(!same(&named(text, Some(3.0)), &named(&[], Some(4.0))));
            // and with nothing to tell them by, one vehicle
            assert!(same(&named(text, Some(3.0)), &named(&[], None)));
        }
        assert!(same(&named(&[], None), &named(&[], None)));
    }

    #[test]
    fn types_carry_fields_units_and_instances() {
        let log = loaded();
        let names: Vec<&str> = log.types.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ATT", "ERR", "EV", "FMT", "FMTU", "IMU", "MODE", "MSG", "MULT", "NOTM", "PARM",
                "POS", "UNIT"
            ]
        );
        let att = log.type_named("ATT").unwrap();
        assert_eq!(att.count, 4);
        assert_eq!(att.time.unwrap().label, "TimeUS");
        let roll = att.field("Roll").unwrap();
        assert_eq!(roll.title(), "Roll (deg)");
        assert_eq!(roll.multiplier, None, "the c format already scales");
        let time = att.field("TimeUS").unwrap();
        assert_eq!(time.title(), "TimeUS (s)");
        assert_eq!(
            time.multiplier,
            Some(f64::from(1e-6f32)),
            "as the log carries it"
        );

        let imu = log.type_named("IMU").unwrap();
        assert_eq!(imu.instance_field.as_deref(), Some("I"));
        assert_eq!(imu.instances, [0, 1]);
        assert_eq!(imu.field("GyrX").unwrap().title(), "GyrX (rad/s)");
        assert_eq!(
            imu.field("GyrX").unwrap().multiplier,
            None,
            "0 stands for none"
        );
        assert!(
            log.types
                .iter()
                .filter(|t| !t.instances.is_empty())
                .eq([imu])
        );

        let msg = log.type_named("MSG").unwrap();
        assert!(!msg.field("Message").unwrap().numeric);
        assert!(log.type_named("NOTM").unwrap().time.is_none());
    }

    #[test]
    fn the_timeline_fills_records_without_a_time() {
        let log = loaded();
        assert_eq!(log.timeline.len(), log.records());
        // the FMT records at the start take the first time seen
        assert!((log.timeline[0] - 1.0).abs() < 1e-9);
        // NOTM sits after the second ATT of t = 2.1 s and its IMU pair
        let notm = log.type_named("NOTM").unwrap();
        let series = log
            .series(&SeriesKey {
                type_name: notm.name.clone(),
                field: "Value".into(),
                instance: None,
            })
            .unwrap();
        assert_eq!(series.ys, [42.0]);
        assert!((series.xs[0] - 2.100_01).abs() < 1e-9, "{}", series.xs[0]);
        assert!((log.duration().unwrap() - 1.25).abs() < 1e-9);
        // the mission's count logged at 2.33 s, before the last mode
        // change at 2.25 s, ends the range
        assert_eq!(log.time_range(), Some(1.0..=2.33));
    }

    #[test]
    fn a_stray_time_leaves_the_range_alone_and_a_gap_does_not() {
        let nan = f64::NAN;
        let range = |own: &[f64]| range_without_strays(own);
        assert_eq!(range(&[1.0, 2.0, 9000.0, 3.0, 4.0]), Some((1.0, 4.0)));
        assert_eq!(range(&[501.0, 502.0, 0.5, 503.0]), Some((501.0, 503.0)));
        // the records with no time of their own around it vouch for none
        let around = [1.0, 2.0, nan, 9000.0, nan, nan, 3.0];
        assert_eq!(range(&around), Some((1.0, 3.0)));
        assert_eq!(range(&[1.0, f64::INFINITY, 9000.0, 3.0]), Some((1.0, 3.0)));

        // a gap, and a time a little out of order, are the log's own
        assert_eq!(range(&[1.0, 2.0, 900.0, 901.0]), Some((1.0, 901.0)));
        assert_eq!(range(&[1.0, 2.0, 900.0]), Some((1.0, 900.0)));
        assert_eq!(range(&[1.0, 2.0, 30.0, 3.0]), Some((1.0, 30.0)));
        assert_eq!(range(&[1.0, 70.0, 40.0]), Some((1.0, 70.0)));
        assert_eq!(range(&[40.0, 70.0, 1.0]), Some((1.0, 70.0)));
        // one record between two far apart, or two strays, count as well
        assert_eq!(range(&[100.0, 900.0, 500.0]), Some((100.0, 900.0)));
        assert_eq!(range(&[1.0, 9000.0, 9001.0, 2.0]), Some((1.0, 9001.0)));
        // and so does the first record or the last
        assert_eq!(range(&[9000.0, 1.0, 2.0]), Some((1.0, 9000.0)));
        assert_eq!(range(&[1.0, 2.0, 9000.0]), Some((1.0, 9000.0)));
        assert_eq!(range(&[nan]), None);
        assert_eq!(range(&[7.0]), Some((7.0, 7.0)));
    }

    #[test]
    fn series_come_out_scaled_per_instance_and_finite() {
        let log = loaded();
        let key = |type_name: &str, field: &str, instance| SeriesKey {
            type_name: type_name.into(),
            field: field.into(),
            instance,
        };
        let roll = log.series(&key("ATT", "Roll", None)).unwrap();
        assert!(close(&roll.ys, &[0.0, 1.5, 3.0, 4.5]), "{:?}", roll.ys);
        assert!((roll.xs[1] - 2.1).abs() < 1e-9);

        let imu1 = log.series(&key("IMU", "GyrX", Some(1))).unwrap();
        assert_eq!(imu1.ys, [0.5, 0.5, 0.5, 0.5]);
        // the NaN sample of the third record is left out
        let gyrz = log.series(&key("IMU", "GyrZ", Some(0))).unwrap();
        assert_eq!(gyrz.ys, [0.5, 0.5, 0.5]);
        assert_eq!(gyrz.xs.len(), 3);
        // TimeUS itself plots in seconds through its multiplier, exactly:
        // divided by 1e6, not multiplied by the cast factor
        let t = log.series(&key("ATT", "TimeUS", None)).unwrap();
        assert_eq!(t.ys, [2.0, 2.1, 2.2, 2.3]);
        assert_eq!(log.field_of(&key("ATT", "TimeUS", None)).unwrap().code, 'Q');
        assert!(log.field_of(&key("ATT", "Nope", None)).is_none());

        assert!(log.has_series(&key("IMU", "GyrX", Some(1))));
        assert!(
            !log.has_series(&key("IMU", "GyrX", None)),
            "IMU has instances"
        );
        assert!(!log.has_series(&key("ATT", "Roll", Some(0))));
        assert!(!log.has_series(&key("MSG", "Message", None)));
        log.series(&key("MSG", "Message", None)).unwrap_err();
        log.series(&key("NOPE", "X", None)).unwrap_err();
    }

    #[test]
    fn modes_are_named_and_runs_merged() {
        let log = loaded();
        assert_eq!(log.vehicle, Vehicle::Copter);
        let modes: Vec<(&str, u8)> = log
            .modes
            .iter()
            .map(|m| (m.name.as_str(), m.number))
            .collect();
        assert_eq!(modes, [("Stabilize", 0), ("Loiter", 5)]);
        assert!((log.modes[0].time - 1.5).abs() < 1e-9);
        assert!((log.modes[1].time - 2.25).abs() < 1e-9);
        assert!(log.time_base.is_none(), "no GPS record");
        assert_eq!(log.stats, ScanStats::default());
    }

    #[test]
    fn the_track_comes_from_pos_and_the_events_sort_by_time() {
        let log = loaded();
        let track = &log.track;
        assert_eq!(track.source, "POS");
        assert_eq!(track.len(), 3);
        assert!(
            close(&track.times, &[2.05, 2.15, 2.25]),
            "{:?}",
            track.times
        );
        assert!(close(&track.lats, &[47.0, 47.0001, 47.0002]));
        assert!(close(&track.lons, &[8.0, 8.0001, 8.0002]));
        assert_eq!(track.alts, [500.0, 501.0, 502.0]);
        let b = track.bounds().unwrap();
        assert!(close(
            &[b.south, b.west, b.north, b.east],
            &[47.0, 8.0, 47.0002, 8.0002]
        ));
        assert_eq!(track.nearest(2.16), Some(1));
        assert_eq!(track.nearest(9.0), Some(2));
        // the heading is the attitude's yaw nearest in time
        assert_eq!(log.heading_at(2.16), Some(92.0));
        assert_eq!(log.heading_at(-5.0), Some(90.0));
        assert_eq!(Track::default().nearest(1.0), None);
        assert_eq!(Track::default().bounds(), None);
        assert_eq!(nearest_index(&[0.0, 1.0, 2.0], 0.4), Some(0));
        assert_eq!(nearest_index(&[0.0, 1.0, 2.0], 0.6), Some(1));
        assert_eq!(nearest_index(&[], 0.6), None);
        assert!((time_of(&[1.0, 2.0], 1) - 2.0).abs() < 1e-12);
        assert!(time_of(&[1.0, 2.0], 5).is_nan());

        let lines: Vec<String> = log
            .events
            .iter()
            .map(|e| format!("{:.3} {:?} {}", e.time, e.kind, e.text))
            .collect();
        assert_eq!(
            lines,
            [
                "1.000 Message ArduCopter V4.7.0 (0000000)",
                "1.500 Mode Stabilize",
                "2.020 Error Compass: resolved",
                "2.030 Event Armed",
                "2.250 Mode Loiter",
                "2.320 Param MIS_TOTAL 4 -> 7",
            ]
        );
        assert_eq!(log.wall_clock(TimeAxis::Utc), None, "no GPS");

        // what the window tests rely on: each parameter against its
        // default, and when it changed; params.rs tests the reading itself
        let params: Vec<(&str, Option<bool>, Vec<f64>)> = log
            .params
            .iter()
            .map(|p| {
                let times = p.changes.iter().map(|&(time, _)| time).collect();
                (p.name.as_str(), p.off_default(None), times)
            })
            .collect();
        assert_eq!(params.len(), 4);
        assert_eq!(params[0].0, "ATC_RAT_RLL_P");
        assert_eq!(params[0].1, Some(false), "at its default");
        assert_eq!(params[1].0, "MIS_TOTAL");
        assert_eq!(params[1].1, Some(true), "set away from it after boot");
        assert!(close(&params[1].2, &[2.32]), "{:?}", params[1].2);
        assert_eq!(params[2].0, "SIM_RATE_HZ");
        assert_eq!(params[2].1, None, "no default logged");
        assert_eq!(params[3].0, "WPNAV_SPEED");
        assert_eq!(params[3].1, Some(true), "off it from boot");
        assert!(
            params
                .iter()
                .filter(|p| p.0 != "MIS_TOTAL")
                .all(|p| p.2.is_empty())
        );
    }

    #[test]
    fn each_parameter_change_event_reads_from_the_value_before_it() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(1, "PARM", "QNf", &["TimeUS", "Name", "Value"])
            .unwrap();
        for (time, value) in [
            (1_000_000, 1250.0),
            (3_000_000, 875.5),
            (4_000_000, 875.5),
            (5_000_000, 1250.0),
        ] {
            w.record(
                "PARM",
                &[
                    Value::U64(time),
                    Value::Str("LOIT_SPEED".into()),
                    Value::F64(value),
                ],
            )
            .unwrap();
        }
        let log = LoadedLog::build(Log::from_bytes(&w.into_bytes()), "parm.bin".into());
        let lines: Vec<String> = log
            .events
            .iter()
            .map(|e| format!("{:.3} {:?} {}", e.time, e.kind, e.text))
            .collect();
        assert_eq!(
            lines,
            [
                "3.000 Param LOIT_SPEED 1250 -> 875.5",
                "5.000 Param LOIT_SPEED 875.5 -> 1250",
            ]
        );
    }

    /// Before `TimeUS`, types carried `TimeMS` as board time, except GPS,
    /// whose `TimeMS` is the GPS time of week and whose board time is `T`.
    #[test]
    fn old_logs_take_their_board_time_from_the_right_field() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(1, "ATT", "IccC", &["TimeMS", "Roll", "Pitch", "Yaw"])
            .unwrap();
        w.define(
            2,
            "GPS",
            "BIHBcLLeeEefI",
            &[
                "Status", "TimeMS", "Week", "NSats", "HDop", "Lat", "Lng", "RelAlt", "Alt", "Spd",
                "GCrs", "VZ", "T",
            ],
        )
        .unwrap();
        w.record(
            "ATT",
            &[
                Value::U64(5_000),
                Value::F64(1.0),
                Value::F64(2.0),
                Value::F64(3.0),
            ],
        )
        .unwrap();
        w.record(
            "GPS",
            &[
                Value::U64(3),
                Value::U64(259_200_000),
                Value::U64(1_800),
                Value::U64(9),
                Value::F64(1.2),
                Value::F64(47.0),
                Value::F64(8.0),
                Value::F64(10.0),
                Value::F64(450.0),
                Value::F64(0.0),
                Value::F64(0.0),
                Value::F64(0.0),
                Value::U64(5_200),
            ],
        )
        .unwrap();
        let log = LoadedLog::build(Log::from_bytes(&w.into_bytes()), "old.bin".into());

        assert_eq!(log.type_named("ATT").unwrap().time.unwrap().label, "TimeMS");
        assert_eq!(log.type_named("GPS").unwrap().time.unwrap().label, "T");
        let alt = log
            .series(&SeriesKey {
                type_name: "GPS".into(),
                field: "Alt".into(),
                instance: None,
            })
            .unwrap();
        assert!(
            (alt.xs[0] - 5.2).abs() < 1e-9,
            "board time, not time of week"
        );
        assert!((log.duration().unwrap() - 0.2).abs() < 1e-9);

        // without POS the track comes from the GPS fix
        assert_eq!(log.track.source, "GPS");
        assert_eq!(log.track.len(), 1);
        // the heading is this ATT's yaw
        assert_eq!(log.heading_at(5.2), Some(3.0));
        assert!(close(&log.track.lats, &[47.0]) && close(&log.track.lons, &[8.0]));
        assert!((log.track.alts[0] - 450.0).abs() < 1e-6);
        assert!((log.track.times[0] - 5.2).abs() < 1e-9);
        assert!(log.events.is_empty());
    }

    /// A log whose `ATT` moves to a new id by a second `FMT`: the model
    /// keeps both ids, the Parquet export writes only the one that owns
    /// the name.
    #[cfg(feature = "parquet")]
    #[test]
    fn the_parquet_counts_leave_out_an_id_that_lost_its_name() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(1, "ATT", "Qf", &["TimeUS", "Roll"]).unwrap();
        for t in [1_000_000, 2_000_000] {
            w.record("ATT", &[Value::U64(t), Value::F64(0.5)]).unwrap();
        }
        w.define(2, "ATT", "Qff", &["TimeUS", "Roll", "Pitch"])
            .unwrap();
        w.record(
            "ATT",
            &[Value::U64(3_000_000), Value::F64(0.5), Value::F64(0.25)],
        )
        .unwrap();
        let log = LoadedLog::build(Log::from_bytes(&w.into_bytes()), "twice.bin".into());

        // FMT and both ATT ids, with every record: three FMT records, one
        // of them FMT's own, and three ATT
        let names: Vec<&str> = log.types.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["ATT", "ATT", "FMT"]);
        assert_eq!(log.records(), 6);
        // FMT and the ATT that owns the name: two types, with FMT's three
        // records and the one ATT record under the new id
        assert_eq!(log.parquet_counts(), (2, 4));
    }

    /// A log with two receivers and no `POS`: the first receiver never
    /// gets a fix, so the track comes from the second.
    #[test]
    fn the_track_takes_the_first_receiver_with_a_fix() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(1, "UNIT", "QbZ", &["TimeUS", "Id", "Label"])
            .unwrap();
        w.define(
            2,
            "FMTU",
            "QBNN",
            &["TimeUS", "FmtType", "UnitIds", "MultIds"],
        )
        .unwrap();
        w.define(
            3,
            "GPS",
            "QBBLLe",
            &["TimeUS", "I", "Status", "Lat", "Lng", "Alt"],
        )
        .unwrap();
        let t = Value::U64(1_000_000);
        let text = |s: &str| Value::Str(s.into());
        w.record(
            "UNIT",
            &[t.clone(), Value::I64(i64::from(b'#')), text("instance")],
        )
        .unwrap();
        w.record(
            "FMTU",
            &[t.clone(), Value::U64(3), text("s#-DUm"), text("F-----")],
        )
        .unwrap();
        for (instance, status, lat) in [(0, 1, 0.0), (1, 3, 47.5), (0, 1, 0.0), (1, 3, 47.5001)] {
            w.record(
                "GPS",
                &[
                    t.clone(),
                    Value::U64(instance),
                    Value::U64(status),
                    Value::F64(lat),
                    Value::F64(8.5),
                    Value::F64(400.0),
                ],
            )
            .unwrap();
        }
        let log = LoadedLog::build(Log::from_bytes(&w.into_bytes()), "gps2.bin".into());
        assert_eq!(log.type_named("GPS").unwrap().instances, [0, 1]);
        assert_eq!(log.track.source, "GPS");
        assert!(
            close(&log.track.lats, &[47.5, 47.5001]),
            "{:?}",
            log.track.lats
        );
        let b = log.track.bounds().unwrap();
        assert!(close(
            &[b.south, b.north, b.west, b.east],
            &[47.5, 47.5001, 8.5, 8.5]
        ));
    }

    #[test]
    fn factors_snap_to_the_power_of_ten_they_stand_for_and_divide() {
        // the copter corpus's A and F, cast through float32
        assert_eq!(Scale::of(Some(f64::from(0.1f32))), Scale::Divide(1));
        assert_eq!(Scale::of(Some(f64::from(1e-6f32))), Scale::Divide(6));
        assert_eq!(Scale::of(Some(f64::from(1e-9f32))), Scale::Divide(9));
        assert_eq!(Scale::of(Some(0.01)), Scale::Divide(2));
        assert_eq!(power_of_ten(9).to_bits(), 1e9f64.to_bits());
        assert_eq!(Scale::of(Some(3.6)), Scale::Multiply(3.6));
        assert_eq!(Scale::of(Some(100.0)), Scale::Multiply(100.0));
        assert_eq!(Scale::of(None), Scale::Unit);

        // a raw 41 at A is 4.1, not 4.100000061094761; and 1e-5 and 1e-9
        // divide exactly where 1.0 / factor would not
        let values = [
            Scale::of(Some(f64::from(0.1f32))).apply(41.0),
            Scale::of(Some(f64::from(1e-5f32))).apply(3.0),
            Scale::of(Some(f64::from(1e-9f32))).apply(7.0),
            Scale::of(Some(3.6)).apply(2.0),
            Scale::Unit.apply(-1.5),
        ];
        let expected = [4.1, 3e-5, 7e-9, 7.2, -1.5];
        assert_eq!(
            values.map(f64::to_bits),
            expected.map(f64::to_bits),
            "{values:?}"
        );
    }

    #[test]
    fn multipliers_apply_only_where_the_format_does_not() {
        assert_eq!(display_multiplier('c', Some(0.01)), None);
        assert_eq!(display_multiplier('L', Some(1e-7)), None);
        assert_eq!(display_multiplier('Q', Some(1e-6)), Some(1e-6));
        assert_eq!(display_multiplier('f', Some(1.0)), None);
        assert_eq!(display_multiplier('f', Some(0.0)), None);
        assert_eq!(display_multiplier('h', Some(0.1)), Some(0.1));
        assert_eq!(display_multiplier('f', None), None);
        assert!(is_numeric('M'));
        assert!(is_numeric('g'));
        assert!(!is_numeric('Z'));
        assert!(!is_numeric('a'));
        assert!(!is_numeric('x'));
    }

    #[test]
    fn an_empty_log_has_no_types_or_duration() {
        let log = LoadedLog::build(Log::from_bytes(&[]), "empty.bin".into());
        assert!(log.types.is_empty());
        assert!(log.timeline.is_empty());
        assert_eq!(log.duration(), None);
        assert_eq!(log.time_range(), None);
        assert!(log.modes.is_empty());
        assert_eq!(log.vehicle, Vehicle::Unknown);
        assert!(log.track.is_empty());
        assert!(log.events.is_empty());
    }

    #[test]
    fn without_attitude_the_heading_is_the_course_over_the_ground() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        // due north, then due east, then standing still
        let mut w = LogWriter::new();
        w.define(1, "POS", "QLLf", &["TimeUS", "Lat", "Lng", "Alt"])
            .unwrap();
        for (second, lat, lon) in [
            (1u64, 47.0, 8.0),
            (2, 47.001, 8.0),
            (3, 47.002, 8.0),
            (4, 47.002, 8.001),
            (5, 47.002, 8.002),
            (6, 47.002, 8.002),
            (7, 47.002, 8.002),
        ] {
            w.record(
                "POS",
                &[
                    Value::U64(second * 1_000_000),
                    Value::F64(lat),
                    Value::F64(lon),
                    Value::F64(400.0),
                ],
            )
            .unwrap();
        }
        let log = LoadedLog::build(Log::from_bytes(&w.into_bytes()), "course.bin".into());
        assert_eq!(log.track.len(), 7);
        let heading = |time| log.heading_at(time).map(|h| (h * 1e6).round() / 1e6);
        assert_eq!(heading(2.0), Some(0.0), "north");
        assert_eq!(heading(1.0), Some(0.0), "from the first point on");
        assert_eq!(heading(4.9), Some(90.0), "east");
        assert_eq!(heading(7.0), None, "standing still");
        // at the corner, as far north as east in degrees: north of 45
        // degrees on the ground, where a degree of longitude at 47 degrees
        // north is the shorter
        let turn = log.heading_at(3.0).unwrap();
        let expected = 47.002_f64.to_radians().cos().atan().to_degrees();
        assert!((turn - expected).abs() < 1e-3, "{turn} against {expected}");
        assert!(turn < 45.0);
    }

    #[test]
    fn a_log_without_a_time_field_has_no_time_range() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        let mut w = LogWriter::new();
        w.define(8, "NOTM", "Bf", &["Idx", "Value"]).unwrap();
        w.record("NOTM", &[Value::U64(7), Value::F64(42.0)])
            .unwrap();
        let log = LoadedLog::build(Log::from_bytes(&w.into_bytes()), "notm.bin".into());
        assert!(log.type_named("NOTM").is_some());
        assert!(log.timeline.iter().all(|t| t.is_nan()));
        assert_eq!(log.duration(), None);
        assert_eq!(log.time_range(), None);
        assert_eq!(log.armed, None);
        assert_eq!(log.boot_unix_ms(), None);
    }

    #[test]
    fn a_type_finds_its_key_for_another_log_s_by_the_instance_rule() {
        let key = |instance| SeriesKey {
            type_name: "IMU".into(),
            field: "GyrX".into(),
            instance,
        };
        let two = loaded();
        let one = LoadedLog::build(Log::from_bytes(&testlog::b_bytes()), "b.bin".into());
        let three = LoadedLog::build(Log::from_bytes(&testlog::b_extra_bytes()), "c.bin".into());
        let imu = |log: &LoadedLog| log.type_named("IMU").unwrap().clone();
        assert_eq!(imu(&three).instances, [0, 1, 2]);
        // the same key, else instance 0 and one instance for each other,
        // both ways; nothing for another instance or a field not there
        let cases = [
            (&two, key(Some(1)), Some(key(Some(1)))),
            (&two, key(None), Some(key(Some(0)))),
            (&one, key(Some(0)), Some(key(None))),
            (&one, key(Some(1)), None),
            (&three, key(Some(2)), Some(key(Some(2)))),
            (&two, key(Some(2)), None),
        ];
        for (log, asked, found) in cases {
            assert_eq!(key_in(log, &asked), found, "{asked:?} in {}", log.name);
            // every key the rule finds is one the log reads a series by,
            // as the plot's B side and a swap's A side rely on
            if let Some(key) = found {
                assert!(log.has_series(&key), "{key:?} in {}", log.name);
                let series = log.series(&key).unwrap();
                assert!(!series.xs.is_empty(), "{key:?} in {}", log.name);
            }
        }
        let no_field = SeriesKey {
            field: "AccX".into(),
            ..key(Some(0))
        };
        assert_eq!(imu(&two).key_for(&no_field), None);
        // and a field that is no number has no key
        let note = SeriesKey {
            type_name: "VIBE".into(),
            field: "Note".into(),
            instance: None,
        };
        assert_eq!(key_in(&three, &note), None);
        assert_eq!(key_in(&two, &note), None, "no VIBE in A");
    }

    #[test]
    fn the_system_id_is_read_under_its_name_now_and_the_one_before() {
        let sysid = |name: &str, value: f64| {
            let bytes = testlog::vehicle_bytes(name, value);
            LoadedLog::build(dflog::Log::from_bytes(&bytes), "x.bin".into()).sysid()
        };
        assert_eq!(sysid("MAV_SYSID", 3.0), Some(3));
        assert_eq!(sysid("SYSID_THISMAV", 255.0), Some(255));
        assert_eq!(sysid("SYSID_MYGCS", 255.0), None);
        // not what a vehicle may be called
        for value in [0.0, 256.0, 2.5, -1.0, f64::NAN] {
            assert_eq!(sysid("MAV_SYSID", value), None, "{value}");
        }
    }

    #[test]
    fn the_arming_is_the_first_armed_event_else_the_first_arm_record() {
        use dflog::access::Value;
        use dflog::write::LogWriter;

        // the test log's EV Armed
        assert_eq!(loaded().armed, Some(2.03));

        // ARM records, as newer firmware logs them, where no EV Armed is:
        // the first with ArmState 1, not a disarm before it
        let arm = |events: &[(u64, u64)], arms: &[(u64, u64)]| {
            let mut w = LogWriter::new();
            w.define(1, "EV", "QB", &["TimeUS", "Id"]).unwrap();
            w.define(
                2,
                "ARM",
                "QBIBB",
                &["TimeUS", "ArmState", "ArmChecks", "Forced", "Method"],
            )
            .unwrap();
            for &(us, id) in events {
                w.record("EV", &[Value::U64(us), Value::U64(id)]).unwrap();
            }
            for &(us, state) in arms {
                w.record(
                    "ARM",
                    &[
                        Value::U64(us),
                        Value::U64(state),
                        Value::U64(0),
                        Value::U64(0),
                        Value::U64(0),
                    ],
                )
                .unwrap();
            }
            LoadedLog::build(Log::from_bytes(&w.into_bytes()), "arm.bin".into()).armed
        };
        assert_eq!(
            arm(&[(1_000_000, 25)], &[(3_000_000, 0), (4_000_000, 1)]),
            Some(4.0)
        );
        // EV wins where both are
        assert_eq!(arm(&[(5_000_000, 10)], &[(4_000_000, 1)]), Some(5.0));
        // neither: a home set and a disarm are no arming
        assert_eq!(
            arm(&[(1_000_000, 25), (2_000_000, 11)], &[(3_000_000, 0)]),
            None
        );
    }
}
