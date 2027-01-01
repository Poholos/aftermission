//! Work off the UI thread, so the window keeps painting: opening a log,
//! which reads, scans and models the file, and writing an export. One job
//! runs at a time. The browser has no thread to give, so there a job
//! runs to its end inside `run` and its result waits at the first poll.
//!
//! A log opens as A, the log under review, or beside it, under the next
//! letter; logs opened together open in one job, one after another.

#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{self, Read};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use dflog::{FMT_TYPE, Log};

use crate::demo::{self, DemoSet, Flight};
use crate::formats::Wanted;
#[cfg(not(target_arch = "wasm32"))]
use crate::letter::Letter;
use crate::letter::Slot;
use crate::model::LoadedLog;
#[cfg(not(target_arch = "wasm32"))]
use crate::others;

/// What a job is doing, for where its outcome goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Opening a log into the slot, or several from it on.
    Open(Slot),
    Export,
}

/// Whose log it is. A path does not tell: the demo has none, nor has a
/// file the browser read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// One of the flights a demo opened.
    Demo(DemoSet),
    /// A log the person opened.
    Person,
}

/// A log modeled, and the file it came from.
#[derive(Debug)]
pub struct Opened {
    pub origin: Origin,
    /// None for a log with no path to open again: the bytes the browser
    /// read, or the demo.
    pub path: Option<PathBuf>,
    /// Boxed, so a job's outcome stays small while it waits.
    pub log: Box<LoadedLog>,
}

/// What came of the files opened together, or of one.
#[derive(Debug, Default)]
pub struct OpenedSet {
    /// The logs that opened, in order: the first takes the job's slot, and
    /// the rest go beside A.
    pub logs: Vec<Opened>,
    /// The files that did not open, in order.
    pub failed: Vec<NotOpened>,
    /// The files not read, since as many logs opened as may be open.
    pub unread: usize,
}

/// A file that did not open.
#[derive(Debug)]
pub struct NotOpened {
    /// Its name, with as much of its folder as tells it from the others
    /// opened with it.
    pub name: String,
    /// The reason, which names the file too.
    pub why: Failure,
}

/// Why a job failed, or an open did not start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Failure {
    pub text: String,
    /// The formats of the files turned away that people may ask for, each
    /// once.
    pub wanted: Vec<Wanted>,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self {
            text,
            wanted: Vec::new(),
        }
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        text.to_string().into()
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl From<Opened> for OpenedSet {
    fn from(log: Opened) -> Self {
        Self {
            logs: vec![log],
            ..Self::default()
        }
    }
}

impl OpenedSet {
    /// What did not open, None when every file read did: `4 of 5 opened.
    /// Not opened: notes.zip is a zip archive. ...`. Every file is named,
    /// and the first few say why.
    #[must_use]
    pub fn trouble(&self) -> Option<Failure> {
        trouble(self.logs.len(), &self.failed)
    }
}

/// What to say of the files that `failed` where `opened` others did not;
/// see [`OpenedSet::trouble`].
#[must_use]
pub fn trouble(opened: usize, failed: &[NotOpened]) -> Option<Failure> {
    if failed.is_empty() {
        return None;
    }
    let read = opened + failed.len();
    let mut text = if opened == 0 {
        format!("None of {read} opened.")
    } else {
        format!("{opened} of {read} opened. Not opened:")
    };
    let (explained, rest) = failed.split_at(failed.len().min(MOST_REASONS));
    for NotOpened { why, .. } in explained {
        text += " ";
        text += &why.text;
        // the system's reasons end without one
        if !why.text.ends_with('.') {
            text.push('.');
        }
    }
    if !rest.is_empty() {
        let names: Vec<&str> = rest.iter().map(|file| file.name.as_str()).collect();
        text += " Also not opened: ";
        text += &names.join(", ");
        text.push('.');
    }
    // of every file, the ones named alone too
    let mut wanted = Vec::new();
    for &format in failed.iter().flat_map(|file| &file.why.wanted) {
        if !wanted.contains(&format) {
            wanted.push(format);
        }
    }
    Some(Failure { text, wanted })
}

/// The most files whose reasons an error gives, a line each, about. The
/// files past them are named alone.
const MOST_REASONS: usize = 5;

/// What a finished job hands back.
#[derive(Debug)]
pub enum Done {
    /// The logs modeled, for the job's slot on.
    Opened(OpenedSet),
    /// A file written at `path`, or in the browser downloaded under that
    /// name; `summary` is what the status line says.
    Exported { path: PathBuf, summary: String },
}

/// Work running on a worker thread.
pub struct Job {
    pub kind: Kind,
    /// What an error calls the job when its worker dies: the file it reads
    /// or writes, or `a.bin and 11 more`, any of which may be at fault.
    pub subject: String,
    /// What the status line says while it runs: `Indexing flight.bin
    /// (12.3 MB)`, `Indexing baseline.bin (8.1 MB) as B`, `Indexing 5 logs
    /// (412.3 MB)`, in the browser `Indexing c.bin (8.1 MB) as C, 3 of 5`,
    /// `Writing flight.csv`.
    pub label: String,
    rx: Receiver<Result<Done, Failure>>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job")
            .field("kind", &self.kind)
            .field("subject", &self.subject)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

impl Job {
    /// Open and model the log at `path` in the background, as `letter`.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn open(path: PathBuf, letter: Letter, ctx: egui::Context) -> Self {
        let label = indexing_label(
            &file_name(&path),
            std::fs::metadata(&path).ok().map(|m| m.len()),
        ) + &letter.suffix();
        let kind = Kind::Open(letter.slot());
        let subject = path.display().to_string();
        Self::run(kind, subject, label, ctx, move || {
            let called = file_name(&path);
            Ok(Done::Opened(open_file(path, &called)?.into()))
        })
    }

    /// Open and model the logs at `paths` in the background, one after
    /// another, the first for `slot` and the rest beside A. A file that
    /// does not open is left out, wherever it stands, so the first that
    /// opens takes the slot. Files are read until `room` logs are open.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn open_set(paths: Vec<PathBuf>, slot: Slot, room: usize, ctx: egui::Context) -> Self {
        // the label counts what there is room for, all that opens when
        // every file is a log; the size is known when each one's is
        let count = paths.len().min(room);
        let bytes = paths[..count]
            .iter()
            .map(|path| std::fs::metadata(path).ok().map(|m| m.len()))
            .sum();
        let beside = match slot {
            Slot::A => "",
            Slot::Beside => " beside A",
        };
        let logs = if count == 1 { "log" } else { "logs" };
        let label = indexing_label(&format!("{count} {logs}"), bytes) + beside;
        let subject = match paths.as_slice() {
            [] => String::new(),
            [only] => only.display().to_string(),
            [first, more @ ..] => format!("{} and {} more", first.display(), more.len()),
        };
        Self::run(Kind::Open(slot), subject, label, ctx, move || {
            let mut set = OpenedSet::default();
            let names: Vec<String> = paths.iter().map(|path| file_name(path)).collect();
            let files: Vec<(&str, Option<&Path>)> = names
                .iter()
                .zip(&paths)
                .map(|(name, path)| (name.as_str(), Some(path.as_path())))
                .collect();
            let called = others::names(&files);
            for (path, name) in paths.into_iter().zip(called) {
                if set.logs.len() >= room {
                    set.unread += 1;
                    continue;
                }
                match open_file(path, &name) {
                    Ok(log) => set.logs.push(log),
                    Err(why) => set.failed.push(NotOpened { name, why }),
                }
            }
            Ok(Done::Opened(set))
        })
    }

    /// Model a log read into memory as `name`, for `slot`: one the browser
    /// read, or a test's. It comes back with no path, since the browser
    /// has none to open again; the name stands for one in an error.
    /// `label` is the one the app painted before the job, which holds the
    /// page.
    #[cfg(any(target_arch = "wasm32", test))]
    #[must_use]
    pub fn open_bytes(
        name: String,
        bytes: Vec<u8>,
        slot: Slot,
        label: String,
        ctx: egui::Context,
    ) -> Self {
        Self::run(Kind::Open(slot), name.clone(), label, ctx, move || {
            let called = name.clone();
            let log = model(Log::from_source(bytes.into()), name, &called)?;
            let opened = Opened {
                origin: Origin::Person,
                path: None,
                log,
            };
            Ok(Done::Opened(opened.into()))
        })
    }

    /// Generate the flights of the demo `set` and model them, the first as
    /// A and the rest beside it, all under the one label, since their
    /// sizes are not known before the work runs.
    #[must_use]
    pub fn open_demo(set: DemoSet, ctx: egui::Context) -> Self {
        let flights = set.flights();
        let subject = flights[0].name().to_string();
        let label = set.label().to_string();
        Self::run(Kind::Open(Slot::A), subject, label, ctx, move || {
            let logs = flights.into_iter().map(|f| demo_flight(f, set)).collect();
            Ok(Done::Opened(OpenedSet {
                logs,
                ..OpenedSet::default()
            }))
        })
    }

    /// Run `work`, which reads or writes `subject`, on a worker thread.
    /// `ctx` is asked to repaint when the result is in.
    #[must_use]
    pub fn run(
        kind: Kind,
        subject: String,
        label: String,
        ctx: egui::Context,
        work: impl FnOnce() -> Result<Done, Failure> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let name = match kind {
            Kind::Open(_) => "aftermission-open",
            Kind::Export => "aftermission-export",
        };
        spawn(name, move || {
            // a closed receiver only means the app moved on
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        Self {
            kind,
            subject,
            label,
            rx,
        }
    }

    /// The outcome, once the work is done.
    pub fn poll(&mut self) -> Option<Result<Done, Failure>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                let text = format!("{}: the worker ended without a result", self.subject);
                Some(Err(text.into()))
            }
        }
    }
}

/// Open and model the log at `path`; an error names the path, or says
/// `called` when the file is not a log.
#[cfg(not(target_arch = "wasm32"))]
fn open_file(path: PathBuf, called: &str) -> Result<Opened, Failure> {
    let failed = |e: io::Error| format!("{}: {e}", path.display());
    let file = File::open(&path).map_err(failed)?;
    if let Some(err) = refusal(called, file).map_err(failed)? {
        return Err(err);
    }
    let log = Log::open(&path).map_err(failed)?;
    let log = model(log, file_name(&path), called)?;
    Ok(Opened {
        origin: Origin::Person,
        path: Some(path),
        log,
    })
}

/// Why the file called `name` is turned away by its first bytes alone,
/// None when they do not tell. Asked before the file is read into memory,
/// which a large archive could fill.
#[cfg(not(target_arch = "wasm32"))]
fn refusal(name: &str, file: impl Read) -> io::Result<Option<Failure>> {
    let mut start = Vec::new();
    file.take(Wanted::START_LEN as u64)
        .read_to_end(&mut start)?;
    Ok(starts_as_another(&start).then(|| not_a_log(name, &start)))
}

/// Model a log read from a file named `name`, unless the file is not a
/// log, which the error says of `called`.
///
/// A log defines its own message formats, and a file that defines none is
/// something else. The count of records does not tell: the scan knows
/// `FMT` from the start and counts each run of its three header bytes,
/// which a large archive holds by chance.
///
/// An archive, a telemetry log and a PX4 log are turned away whatever the
/// scan found. A zip that stores its files uncompressed shows the scan their
/// formats, and two logs in it would open as one. A telemetry log recorded
/// while a log was downloaded or streamed over the link holds that log in
/// pieces, and would open garbled.
fn model(log: Log, name: String, called: &str) -> Result<Box<LoadedLog>, Failure> {
    let data = log.data();
    if starts_as_another(data) || log.fmts.keys().all(|&id| id == FMT_TYPE) {
        return Err(not_a_log(called, data));
    }
    Ok(Box::new(LoadedLog::build(log, name)))
}

/// Whether `data` starts as a zip or gzip archive or a log of another
/// format does. The longest start is a log's, [`Wanted::START_LEN`].
fn starts_as_another(data: &[u8]) -> bool {
    data.starts_with(ZIP_START) || data.starts_with(GZIP_START) || Wanted::by_start(data).is_some()
}

/// How a zip archive starts; a log starts with a record.
const ZIP_START: &[u8] = b"PK\x03\x04";

/// How a gzip archive starts.
const GZIP_START: &[u8] = b"\x1f\x8b";

/// What the file called `name` is, when it is not a log, and what to open
/// instead. A guess from the name and the first bytes, for the wording
/// alone: the caller has already turned the file away. `data` may be no
/// more than the file's first [`Wanted::START_LEN`] bytes.
fn not_a_log(name: &str, data: &[u8]) -> Failure {
    if data.is_empty() {
        format!("{name} is empty.")
    } else if data.starts_with(ZIP_START) {
        format!("{name} is a zip archive. Unpack it and open the .bin inside.")
    } else if data.starts_with(GZIP_START) {
        format!("{name} is a gzip archive. Unpack it and open the .bin inside.")
    } else if let Some(format) = Wanted::by_start(data).or_else(|| Wanted::by_name(name)) {
        let text = match format {
            Wanted::Telemetry => format!(
                "{name} is a telemetry log, which Aftermission does not open. It opens \
                 dataflash logs: the .bin from the autopilot's SD card."
            ),
            Wanted::Px4 => format!(
                "{name} is a PX4 log, which Aftermission does not open. It opens ArduPilot \
                 dataflash logs (.bin)."
            ),
        };
        return Failure {
            text,
            wanted: vec![format],
        };
    } else if data.starts_with(b"FMT,") {
        format!("{name} is a text log. Open the .bin it was converted from.")
    } else {
        format!(
            "{name} holds no dataflash records. Aftermission opens ArduPilot dataflash logs (.bin)."
        )
    }
    .into()
}

/// Generate one of the flights of the demo `set` and model it.
fn demo_flight(flight: Flight, set: DemoSet) -> Opened {
    let log = Log::from_source(demo::bytes(flight).into());
    Opened {
        origin: Origin::Demo(set),
        path: None,
        log: Box::new(LoadedLog::build(log, flight.name().to_string())),
    }
}

/// What the status line says while a log is indexed: `Indexing flight.bin
/// (12.3 MB)`, the size left out when it is not known.
#[must_use]
pub fn indexing_label(name: &str, bytes: Option<u64>) -> String {
    format!("Indexing {}", sized(name, bytes))
}

/// A file's name with its size when it is known: `flight.bin (12.3 MB)`.
fn sized(name: &str, bytes: Option<u64>) -> String {
    let size = bytes.map_or_default(|len| format!(" ({:.1} MB)", len as f64 / 1e6));
    format!("{name}{size}")
}

/// A file name without its extension, which an export's file name starts
/// with: `flight` for `flight.bin`.
#[must_use]
pub fn file_stem(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .map_or_else(|| name.to_string(), |s| s.to_string_lossy().into_owned())
}

/// The name to offer for an export: `stem`, a log's as a rule, with the
/// range in whole seconds when one applies, and the `extension`:
/// `flight.csv`, or `flight_12-30s.csv`.
#[must_use]
pub fn export_name(stem: &str, range: Option<&RangeInclusive<f64>>, extension: &str) -> String {
    match range {
        Some(range) => format!(
            "{stem}_{:.0}-{:.0}s.{extension}",
            range.start(),
            range.end()
        ),
        None => format!("{stem}.{extension}"),
    }
}

/// `range` as an export's name has it: no further out than `held`, the
/// time its logs run over. The plot's view can start before them, and a
/// name with seconds below zero, `flight_-5-30s.csv`, is hard to read.
#[must_use]
pub fn name_range(range: &RangeInclusive<f64>, held: &RangeInclusive<f64>) -> RangeInclusive<f64> {
    let inside = |time: f64| time.max(*held.start()).min(*held.end());
    inside(*range.start())..=inside(*range.end())
}

/// The last component of a path, or the whole path when it has none.
#[must_use]
pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(name: &str, body: impl FnOnce() + Send + 'static) {
    if let Err(err) = std::thread::Builder::new()
        .name(name.to_string())
        .spawn(body)
    {
        tracing::error!(error = %err, name, "cannot spawn worker thread");
    }
}

/// No threads in the browser: run the job now, holding the frame. The
/// app paints the job's label before it starts one that can take long.
#[cfg(target_arch = "wasm32")]
fn spawn(name: &str, body: impl FnOnce() + Send + 'static) {
    tracing::debug!(name, "running the job inline");
    body();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Poll until the job reports, for tests.
    pub(crate) fn wait(job: &mut Job) -> Result<Done, Failure> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = job.poll() {
                return result;
            }
            if Instant::now() >= deadline {
                return Err("the job did not finish in time".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The logs a job opened, every file read a log.
    fn all_opened(job: &mut Job) -> Vec<Opened> {
        match wait(job) {
            Ok(Done::Opened(set)) if set.failed.is_empty() && set.unread == 0 => set.logs,
            other => panic!("the job opens every log: {other:?}"),
        }
    }

    #[test]
    fn a_log_opens_in_the_background() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flight.bin");
        std::fs::write(&path, crate::model::testlog::bytes()).unwrap();
        let mut job = Job::open(path.clone(), Letter::A, egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::A));
        let kb = std::fs::metadata(&path).unwrap().len() as f64 / 1e6;
        assert_eq!(job.label, format!("Indexing flight.bin ({kb:.1} MB)"));
        let logs = all_opened(&mut job);
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].origin, Origin::Person);
        assert_eq!(logs[0].path, Some(path.clone()));
        assert_eq!(logs[0].log.name, "flight.bin");
        assert_eq!(logs[0].log.type_named("ATT").unwrap().count, 4);

        // beside A, the job says as what while it runs
        let job = Job::open(path, Letter::of_other(1), egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::Beside));
        assert_eq!(job.label, format!("Indexing flight.bin ({kb:.1} MB) as C"));
    }

    #[test]
    fn the_demo_opens_without_a_path() {
        let mut job = Job::open_demo(DemoSet::One, egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::A));
        assert_eq!(job.label, "Generating the demo log");
        assert_eq!(job.subject, "demo.bin");
        let logs = all_opened(&mut job);
        assert_eq!(logs.len(), 1);
        let origin = Origin::Demo(DemoSet::One);
        assert_eq!((logs[0].origin, &logs[0].path), (origin, &None));
        assert_eq!(logs[0].log.name, "demo.bin");
        let records = logs[0].log.records();
        assert!(records > 50_000, "{records}");
    }

    #[test]
    fn a_demo_of_several_opens_its_flights_in_one_job() {
        let fleet = [
            "fleet1.bin",
            "fleet2.bin",
            "fleet3.bin",
            "fleet4.bin",
            "fleet5.bin",
            "fleet6.bin",
        ];
        for (set, label, expected) in [
            (
                DemoSet::Pair,
                "Generating the demo pair",
                &["demo.bin", "demo2.bin"][..],
            ),
            (DemoSet::Fleet, "Generating the demo fleet", &fleet[..]),
        ] {
            let mut job = Job::open_demo(set, egui::Context::default());
            assert_eq!(job.kind, Kind::Open(Slot::A));
            assert_eq!(job.label, label);
            assert_eq!(job.subject, expected[0]);
            let logs = all_opened(&mut job);
            let names: Vec<&str> = logs.iter().map(|opened| opened.log.name.as_str()).collect();
            assert_eq!(names, expected);
            assert!(
                logs.iter()
                    .all(|opened| opened.origin == Origin::Demo(set) && opened.path.is_none())
            );
        }
    }

    #[test]
    fn a_set_opens_in_one_job_the_logs_it_has_and_room_for() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let log = crate::model::testlog::bytes();
        let gone = dir.path().join("gone.bin");
        let paths = vec![
            gone.clone(),
            file("b.bin", &log),
            file("notes.zip", b"PK\x03\x04\x14\0"),
            file("a.bin", &log),
            file("c.bin", &log),
        ];
        let open = |slot: Slot, room: usize| {
            let mut job = Job::open_set(paths.clone(), slot, room, egui::Context::default());
            assert_eq!(job.kind, Kind::Open(slot));
            // any of them may be what a worker dies on
            assert_eq!(job.subject, format!("{} and 4 more", gone.display()));
            let label = job.label.clone();
            let Done::Opened(set) = wait(&mut job).unwrap() else {
                panic!("an open job opens logs");
            };
            (label, set)
        };
        let names = |set: &OpenedSet| -> Vec<String> {
            set.logs
                .iter()
                .map(|opened| opened.log.name.clone())
                .collect()
        };

        // in the order given, without those that are no log
        let (label, set) = open(Slot::A, 12);
        assert_eq!(label, "Indexing 5 logs", "one has no size to add");
        assert_eq!(names(&set), ["b.bin", "a.bin", "c.bin"]);
        assert_eq!(set.logs[0].path, Some(paths[1].clone()));
        assert_eq!((set.failed.len(), set.unread), (2, 0));
        assert_eq!(set.failed[0].name, "gone.bin");
        assert_eq!(set.failed[1].name, "notes.zip");
        let trouble = set.trouble().unwrap().text;
        let start = format!("3 of 5 opened. Not opened: {}: ", gone.display());
        assert!(trouble.starts_with(&start), "{trouble}");
        let end = "). notes.zip is a zip archive. Unpack it and open the .bin inside.";
        assert!(trouble.ends_with(end), "{trouble}");

        // the room counts the logs that open: those past it stay unread
        let (label, set) = open(Slot::Beside, 2);
        assert_eq!(label, "Indexing 2 logs beside A");
        assert_eq!(names(&set), ["b.bin", "a.bin"]);
        assert_eq!((set.failed.len(), set.unread), (2, 1));
        let (label, set) = open(Slot::Beside, 1);
        assert_eq!(label, "Indexing 1 log beside A");
        assert_eq!(names(&set), ["b.bin"]);
        assert_eq!((set.failed.len(), set.unread), (1, 3));

        // with every size known the label adds up those there is room for
        let large = file("large.bin", &vec![0; 1_500_000]);
        let job = Job::open_set(vec![large; 3], Slot::A, 2, egui::Context::default());
        assert_eq!(job.label, "Indexing 2 logs (3.0 MB)");
    }

    #[test]
    fn files_of_one_name_are_told_apart_by_their_folders() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (1..=7)
            .map(|vehicle| {
                let folder = dir.path().join(format!("v{vehicle}"));
                std::fs::create_dir(&folder).unwrap();
                let path = folder.join("00000012.BIN");
                let log = crate::model::testlog::bytes();
                std::fs::write(&path, if vehicle == 1 { &log } else { &b"no"[..] }).unwrap();
                path
            })
            .collect();
        let mut job = Job::open_set(paths, Slot::A, 12, egui::Context::default());
        let Done::Opened(set) = wait(&mut job).unwrap() else {
            panic!("an open job opens logs");
        };
        // the log keeps the file's name
        assert_eq!(set.logs[0].log.name, "00000012.BIN");
        let called = |vehicle: usize| {
            let path = Path::new(&format!("v{vehicle}")).join("00000012.BIN");
            path.display().to_string()
        };
        let trouble = set.trouble().unwrap().text;
        for vehicle in 2..=6 {
            let why = format!(" {} holds no dataflash records.", called(vehicle));
            assert!(trouble.contains(&why), "{trouble}");
        }
        let end = format!(" Also not opened: {}.", called(7));
        assert!(trouble.ends_with(&end), "{trouble}");
    }

    #[test]
    fn every_file_that_did_not_open_is_named_and_the_first_few_say_why() {
        let set = |logs: usize, failed: usize| OpenedSet {
            logs: (0..logs).map(|_| opened_log()).collect(),
            failed: (1..=failed)
                .map(|i| NotOpened {
                    name: format!("{i}.txt"),
                    why: format!("{i}.txt: no log").into(),
                })
                .collect(),
            unread: 0,
        };
        assert_eq!(set(2, 0).trouble(), None);
        assert_eq!(
            set(1, 1).trouble(),
            Some("1 of 2 opened. Not opened: 1.txt: no log.".into())
        );
        assert_eq!(
            set(0, 2).trouble(),
            Some("None of 2 opened. 1.txt: no log. 2.txt: no log.".into())
        );
        let ends = |failed: usize| {
            let trouble = set(0, failed).trouble().unwrap().text;
            trouble.split_once("4.txt: no log. ").unwrap().1.to_string()
        };
        assert_eq!(ends(5), "5.txt: no log.");
        assert_eq!(ends(6), "5.txt: no log. Also not opened: 6.txt.");
        assert_eq!(
            ends(8),
            "5.txt: no log. Also not opened: 6.txt, 7.txt, 8.txt."
        );
        let many = set(1, 200).trouble().unwrap().text;
        assert!((1..=200).all(|i| many.contains(&format!(" {i}.txt"))));
    }

    /// A log as a job hands it back.
    fn opened_log() -> Opened {
        Opened {
            origin: Origin::Person,
            path: None,
            log: Box::new(LoadedLog::build(
                Log::from_bytes(&crate::model::testlog::bytes()),
                "t.bin".into(),
            )),
        }
    }

    #[test]
    fn a_missing_file_is_an_error_with_its_path() {
        let path = PathBuf::from("no-such-folder/no-such-log.bin");
        let mut job = Job::open(path.clone(), Letter::A, egui::Context::default());
        assert_eq!(job.label, "Indexing no-such-log.bin", "no size to show");
        let err = wait(&mut job).unwrap_err().text;
        assert!(err.starts_with(&path.display().to_string()), "{err}");
    }

    /// Open `bytes` as the file `name`, as the browser does.
    fn open_bytes(name: &str, bytes: &[u8]) -> Result<Done, Failure> {
        wait(&mut Job::open_bytes(
            name.into(),
            bytes.to_vec(),
            Slot::A,
            "Indexing".into(),
            egui::Context::default(),
        ))
    }

    #[test]
    fn a_file_that_is_not_a_log_is_told_what_it_is() {
        let zip = "is a zip archive. Unpack it and open the .bin inside.";
        let gzip = "is a gzip archive. Unpack it and open the .bin inside.";
        let telemetry = "is a telemetry log, which Aftermission does not open. It opens \
                         dataflash logs: the .bin from the autopilot's SD card.";
        let px4 = "is a PX4 log, which Aftermission does not open. It opens ArduPilot \
                   dataflash logs (.bin).";
        let text = "is a text log. Open the .bin it was converted from.";
        let other = "holds no dataflash records. Aftermission opens ArduPilot dataflash logs \
                     (.bin).";
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes, says) in [
            ("flight.zip", &b"PK\x03\x04\x14\0"[..], zip),
            // the bytes go before the name
            ("flight.tlog", b"PK\x03\x04\x14\0", zip),
            ("flight.bin.gz", b"\x1f\x8b\x08\0", gzip),
            ("flight.tlog", b"short", telemetry),
            ("FLIGHT.TLOG", b"short", telemetry),
            // a telemetry log by its bytes alone, MAVLink 1 and 2
            ("flight.bin", b"\0\x05\xd0\0\0\0\0\0\xfe\x09", telemetry),
            ("flight.bin", b"\0\x05\xd0\0\0\0\0\0\xfd\x09", telemetry),
            ("flight.ulg", b"short", px4),
            ("FLIGHT.ULG", b"short", px4),
            ("flight.bin", b"ULog\x01\x12\x35\x01", px4),
            // the bytes go before the name here too
            ("flight.tlog", b"ULog\x01\x12\x35\x01", px4),
            ("flight.ulg", b"\0\x05\xd0\0\0\0\0\0\xfe\x09", telemetry),
            // a frame's first byte in the ninth place, with no time before it
            ("flight.bin", b"\x7f\x05\xd0\0\0\0\0\0\xfe\x09", other),
            ("flight.log", b"FMT, 128, 89, FMT, BBnNZ", text),
            ("flight.bin", b"", "is empty."),
            ("flight.tlog", b"", "is empty."),
            ("notes.txt", b"not a log", other),
        ] {
            let wanted = if says == telemetry {
                vec![Wanted::Telemetry]
            } else if says == px4 {
                vec![Wanted::Px4]
            } else {
                Vec::new()
            };
            let text = format!("{name} {says}");
            let says = Failure { text, wanted };
            assert_eq!(open_bytes(name, bytes).unwrap_err(), says);
            // a file on disk, the same, with no folder in the way
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let mut job = Job::open(path, Letter::A, egui::Context::default());
            assert_eq!(wait(&mut job).unwrap_err(), says);
        }
    }

    /// A reader for the rest of a file that must not be read.
    struct Unread;

    impl Read for Unread {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read past the start"))
        }
    }

    #[test]
    fn a_file_known_by_its_start_is_turned_away_unread() {
        for (start, says) in [
            (&b"PK\x03\x04\x14\0\0\0\x08"[..], "f is a zip archive."),
            (b"\x1f\x8b\x08\0\0\0\0\0\0", "f is a gzip archive."),
            (b"\0\x05\xd0\0\0\0\0\0\xfe", "f is a telemetry log,"),
            (b"ULog\x01\x12\x35\x01\0", "f is a PX4 log,"),
        ] {
            let err = refusal("f", start.chain(Unread)).unwrap().unwrap().text;
            assert!(err.starts_with(says), "{err}");
        }
        // a log, or a file too short to tell, goes on to be read
        let log = crate::model::testlog::bytes();
        assert_eq!(refusal("f", log.as_slice()).unwrap(), None);
        assert_eq!(refusal("f", b"".as_slice()).unwrap(), None);
    }

    #[test]
    fn a_format_header_met_by_chance_does_not_make_a_log() {
        // a start that says nothing, so the scan's find decides
        let mut bytes = b"7z\xbc\xaf".to_vec();
        bytes.extend([0xa3, 0x95, FMT_TYPE]);
        bytes.extend([0x5a; 200]);
        let log = Log::from_bytes(&bytes);
        assert_eq!(log.index.len(), 1, "the scan counts the header as a record");
        let err = open_bytes("flight.7z", &bytes).unwrap_err().text;
        assert!(
            err.starts_with("flight.7z holds no dataflash records"),
            "{err}"
        );
    }

    #[test]
    fn a_zip_with_its_logs_uncompressed_does_not_open_as_one() {
        let mut bytes = Vec::new();
        for log in [
            crate::model::testlog::bytes(),
            crate::model::testlog::b_bytes(),
        ] {
            bytes.extend(ZIP_START);
            bytes.extend(log);
        }
        assert!(
            Log::from_bytes(&bytes).fmts.len() > 1,
            "the scan reads them"
        );
        let err = open_bytes("flights.zip", &bytes).unwrap_err().text;
        assert!(err.starts_with("flights.zip is a zip archive"), "{err}");
    }

    /// A telemetry log of `log` sent over `MAVLink` 2 as message `id`,
    /// `size` bytes a frame after `head` bytes that say which they are.
    fn telemetry_of(log: &[u8], id: u8, head: usize, size: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        for chunk in log.chunks(size) {
            bytes.extend(1_780_000_000_000_000_u64.to_be_bytes());
            let length = u8::try_from(head + chunk.len()).unwrap();
            bytes.extend([0xfd, length, 0, 0, 0, 1, 1, id, 0, 0]);
            bytes.extend(vec![1; head]);
            bytes.extend(chunk);
            // the checksum
            bytes.extend([0x12, 0x34]);
        }
        bytes
    }

    #[test]
    fn a_telemetry_log_that_carries_a_log_does_not_open_as_one() {
        // as many formats as a real log has, about: a download's frames
        // cut the first two dozen in two
        let mut w = dflog::write::LogWriter::new();
        for id in 1..=120 {
            w.define(id, &format!("T{id}"), "Qf", &["TimeUS", "Value"])
                .unwrap();
        }
        let log = w.into_bytes();
        for (what, bytes) in [
            ("downloaded, LOG_DATA", telemetry_of(&log, 120, 7, 90)),
            (
                "streamed, REMOTE_LOG_DATA_BLOCK",
                telemetry_of(&log, 184, 6, 200),
            ),
        ] {
            assert!(
                Log::from_bytes(&bytes).fmts.len() > 1,
                "{what}: the scan reads its formats"
            );
            // whatever the file is called
            for name in ["flight.tlog", "flight.bin"] {
                let err = open_bytes(name, &bytes).unwrap_err().text;
                let says = format!("{name} is a telemetry log,");
                assert!(err.starts_with(&says), "{what}: {err}");
            }
        }
    }

    #[test]
    fn a_log_with_another_formats_name_still_opens() {
        for name in ["flight.ulg", "flight.tlog"] {
            let done = open_bytes(name, &crate::model::testlog::bytes()).unwrap();
            let Done::Opened(set) = done else {
                panic!("an open job opens one log");
            };
            assert_eq!(set.logs[0].log.name, name);
        }
    }

    #[test]
    fn a_set_asks_for_each_format_once_whichever_file_has_it() {
        let failed = |names: &[&str]| -> Vec<NotOpened> {
            names
                .iter()
                .map(|name| NotOpened {
                    name: (*name).to_string(),
                    why: not_a_log(name, b"short"),
                })
                .collect()
        };
        let wanted = |names: &[&str]| trouble(1, &failed(names)).unwrap().wanted;
        assert_eq!(wanted(&["a.txt"]), []);
        assert_eq!(
            wanted(&["a.ulg", "b.tlog", "c.ulg", "d.txt"]),
            [Wanted::Px4, Wanted::Telemetry]
        );
        // the sixth is named without its reason
        let six = ["1.txt", "2.txt", "3.txt", "4.txt", "5.txt", "6.ulg"];
        assert_eq!(wanted(&six), [Wanted::Px4]);
    }

    #[test]
    fn a_log_cut_off_after_its_formats_still_opens() {
        let mut w = dflog::write::LogWriter::new();
        w.define(1, "BAT", "Qf", &["TimeUS", "Volt"]).unwrap();
        let Done::Opened(set) = open_bytes("cut.bin", &w.into_bytes()).unwrap() else {
            panic!("an open job opens one log");
        };
        let log = &set.logs[0].log;
        assert_eq!(log.name, "cut.bin");
        assert!(log.type_named("BAT").is_none(), "no record of it");
    }

    #[test]
    fn any_work_runs_as_a_job() {
        let mut job = Job::run(
            Kind::Export,
            "out.csv".into(),
            "Writing out.csv".into(),
            egui::Context::default(),
            || {
                Ok(Done::Exported {
                    path: "out.csv".into(),
                    summary: "Wrote out.csv: 3 rows".into(),
                })
            },
        );
        assert_eq!(job.kind, Kind::Export);
        let Done::Exported { path, summary } = wait(&mut job).unwrap() else {
            panic!("an export job exports");
        };
        assert_eq!(path, PathBuf::from("out.csv"));
        assert_eq!(summary, "Wrote out.csv: 3 rows");

        let mut failed = Job::run(
            Kind::Export,
            "out.csv".into(),
            "Writing out.csv".into(),
            egui::Context::default(),
            || Err("disk full".into()),
        );
        assert_eq!(wait(&mut failed).unwrap_err().text, "disk full");
    }

    #[test]
    fn a_worker_that_dies_is_reported_by_its_path() {
        let path = PathBuf::from("logs/a/flight.bin");
        let mut job = Job::run(
            Kind::Open(Slot::A),
            path.display().to_string(),
            "Indexing flight.bin (1.0 MB)".into(),
            egui::Context::default(),
            || panic!("a worker that dies before it sends"),
        );
        assert_eq!(
            wait(&mut job).unwrap_err().text,
            format!("{}: the worker ended without a result", path.display())
        );
    }

    #[test]
    fn file_names_fall_back_to_the_path() {
        assert_eq!(file_name(Path::new("a/b/c.bin")), "c.bin");
        assert_eq!(file_name(Path::new("..")), "..");
        assert_eq!(file_stem("flight.bin"), "flight");
        assert_eq!(file_stem("flight.bin.gz"), "flight.bin");
        assert_eq!(file_stem(".."), "..");
    }
}
