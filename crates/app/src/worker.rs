//! Work off the UI thread, so the window keeps painting: opening a log,
//! which reads, scans and models the file, and writing an export. One job
//! runs at a time. The browser has no thread to give, so there a job
//! runs to its end inside `run` and its result waits at the first poll.
//!
//! A log opens as A, the log under review, or as B, the one compared
//! with it; a pair opens both in one job.

#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use dflog::{FMT_TYPE, Log};

use crate::demo::{self, Flight};
use crate::model::LoadedLog;

/// Which log an open fills: A, the log under review, or B, the one
/// compared with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    A,
    B,
}

impl Slot {
    /// What a line about the log ends with: nothing for A, ` as B` for B,
    /// as in `Indexing flight.bin as B`.
    #[must_use]
    pub fn suffix(self) -> &'static str {
        match self {
            Slot::A => "",
            Slot::B => " as B",
        }
    }

    /// What a row about one of the log's items starts with: nothing for
    /// A, `B ` for B, as in `B 0:12.30, 40.0 m`.
    #[must_use]
    pub fn prefix(self) -> &'static str {
        match self {
            Slot::A => "",
            Slot::B => "B ",
        }
    }

    /// Why an open failed, naming B: `B: flight.bin: ...`.
    #[must_use]
    pub fn error(self, message: &str) -> String {
        match self {
            Slot::A => message.to_string(),
            Slot::B => format!("B: {message}"),
        }
    }
}

/// What a job is doing, for where its outcome goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Opening a log into the slot, or a pair from A.
    Open(Slot),
    Export,
}

/// Whose log it is. A path does not tell: the demo has none, nor has a
/// file the browser read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// One of the demo's flights.
    Demo,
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

/// What a finished job hands back.
#[derive(Debug)]
pub enum Done {
    /// A log modeled for the job's slot: the file at `path`, or one with
    /// no path to open again. For a pair, opened in one job as A and B,
    /// `b` holds B's own outcome, so A opens while B fails.
    Opened {
        origin: Origin,
        path: Option<PathBuf>,
        log: Box<LoadedLog>,
        b: Option<Result<Opened, String>>,
    },
    /// A file written at `path`, or in the browser downloaded under that
    /// name; `summary` is what the status line says.
    Exported { path: PathBuf, summary: String },
}

/// Work running on a worker thread.
pub struct Job {
    pub kind: Kind,
    /// The file the job reads or writes, which names it in an error.
    pub path: PathBuf,
    /// What the status line says while it runs: `Indexing flight.bin
    /// (12.3 MB)`, `Indexing baseline.bin (8.1 MB) as B`, `Writing
    /// flight.csv`.
    pub label: String,
    rx: Receiver<Result<Done, String>>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job")
            .field("kind", &self.kind)
            .field("path", &self.path)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

impl Job {
    /// Open and model the log at `path` in the background, as `slot`.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn open(path: PathBuf, slot: Slot, ctx: egui::Context) -> Self {
        let label = indexing_label(
            &file_name(&path),
            std::fs::metadata(&path).ok().map(|m| m.len()),
        ) + slot.suffix();
        Self::run(Kind::Open(slot), path.clone(), label, ctx, move || {
            let Opened { origin, path, log } = open_file(path)?;
            Ok(Done::Opened {
                origin,
                path,
                log,
                b: None,
            })
        })
    }

    /// Open and model the logs at `a` and `b` in the background, as A and
    /// B, in one job: A's failure fails the job, and B's rides beside A,
    /// so A opens while B fails.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn open_pair(a: PathBuf, b: PathBuf, ctx: egui::Context) -> Self {
        let size = |path: &Path| std::fs::metadata(path).ok().map(|m| m.len());
        let label = format!(
            "Indexing {}, then {}{}",
            sized(&file_name(&a), size(&a)),
            sized(&file_name(&b), size(&b)),
            Slot::B.suffix()
        );
        Self::run(Kind::Open(Slot::A), a.clone(), label, ctx, move || {
            let Opened { origin, path, log } = open_file(a)?;
            let b = Some(open_file(b));
            Ok(Done::Opened {
                origin,
                path,
                log,
                b,
            })
        })
    }

    /// Model a log read into memory as `name`, as `slot`: one the browser
    /// read, or a test's. It comes back with no path, since the browser
    /// has none to open again; the name stands for one in an error.
    #[cfg(any(target_arch = "wasm32", test))]
    #[must_use]
    pub fn open_bytes(name: String, bytes: Vec<u8>, slot: Slot, ctx: egui::Context) -> Self {
        let label = indexing_label(&name, Some(bytes.len() as u64)) + slot.suffix();
        Self::run(
            Kind::Open(slot),
            PathBuf::from(&name),
            label,
            ctx,
            move || {
                let log = model(Log::from_source(bytes.into()), name)?;
                Ok(Done::Opened {
                    origin: Origin::Person,
                    path: None,
                    log,
                    b: None,
                })
            },
        )
    }

    /// Generate the demo flight and model it, both under the one label,
    /// since its size is not known before the work runs.
    #[must_use]
    pub fn open_demo(ctx: egui::Context) -> Self {
        let label = demo::LABEL.to_string();
        Self::run(
            Kind::Open(Slot::A),
            PathBuf::from(demo::NAME),
            label,
            ctx,
            || {
                let Opened { origin, path, log } = demo_flight(Flight::A);
                Ok(Done::Opened {
                    origin,
                    path,
                    log,
                    b: None,
                })
            },
        )
    }

    /// Generate and model the demo pair: the demo flight as A and the
    /// second sortie as B.
    #[must_use]
    pub fn open_demo_pair(ctx: egui::Context) -> Self {
        let label = demo::PAIR_LABEL.to_string();
        Self::run(
            Kind::Open(Slot::A),
            PathBuf::from(demo::NAME),
            label,
            ctx,
            || {
                let Opened { origin, path, log } = demo_flight(Flight::A);
                let b = Some(Ok(demo_flight(Flight::B)));
                Ok(Done::Opened {
                    origin,
                    path,
                    log,
                    b,
                })
            },
        )
    }

    /// Run `work`, which reads or writes `path`, on a worker thread.
    /// `ctx` is asked to repaint when the result is in.
    #[must_use]
    pub fn run(
        kind: Kind,
        path: PathBuf,
        label: String,
        ctx: egui::Context,
        work: impl FnOnce() -> Result<Done, String> + Send + 'static,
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
            path,
            label,
            rx,
        }
    }

    /// The outcome, once the work is done.
    pub fn poll(&mut self) -> Option<Result<Done, String>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(format!(
                "{}: the worker ended without a result",
                self.path.display()
            ))),
        }
    }
}

/// Open and model the log at `path`; an error names the path, or the
/// file alone when it is not a log.
#[cfg(not(target_arch = "wasm32"))]
fn open_file(path: PathBuf) -> Result<Opened, String> {
    let failed = |e: io::Error| format!("{}: {e}", path.display());
    let name = file_name(&path);
    let file = File::open(&path).map_err(failed)?;
    if let Some(err) = refusal(&name, file).map_err(failed)? {
        return Err(err);
    }
    let log = Log::open(&path).map_err(failed)?;
    let log = model(log, name)?;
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
fn refusal(name: &str, file: impl Read) -> io::Result<Option<String>> {
    let mut start = Vec::new();
    file.take(START_LEN).read_to_end(&mut start)?;
    Ok(starts_as_another(&start).then(|| not_a_log(name, &start)))
}

/// Model a log read from a file called `name`, unless the file is not a
/// log, which the error says.
///
/// A log defines its own message formats, and a file that defines none is
/// something else. The count of records does not tell: the scan knows
/// `FMT` from the start and counts each run of its three header bytes,
/// which a large archive holds by chance.
///
/// An archive and a telemetry log are turned away whatever the scan
/// found. A zip that stores its files uncompressed shows the scan their
/// formats, and two logs in it would open as one. A telemetry log recorded
/// while a log was downloaded or streamed over the link holds that log in
/// pieces, and would open garbled.
fn model(log: Log, name: String) -> Result<Box<LoadedLog>, String> {
    let data = log.data();
    if starts_as_another(data) || log.fmts.keys().all(|&id| id == FMT_TYPE) {
        return Err(not_a_log(&name, data));
    }
    Ok(Box::new(LoadedLog::build(log, name)))
}

/// Whether `data` starts as a zip or gzip archive or a telemetry log does.
fn starts_as_another(data: &[u8]) -> bool {
    data.starts_with(ZIP_START) || data.starts_with(GZIP_START) || starts_as_tlog(data)
}

/// The bytes [`starts_as_another`] looks at.
#[cfg(not(target_arch = "wasm32"))]
const START_LEN: u64 = 9;

/// How a zip archive starts; a log starts with a record.
const ZIP_START: &[u8] = b"PK\x03\x04";

/// How a gzip archive starts.
const GZIP_START: &[u8] = b"\x1f\x8b";

/// What the file called `name` is, when it is not a log, and what to open
/// instead. A guess from the name and the first bytes, for the wording
/// alone: the caller has already turned the file away. `data` may be no
/// more than the file's first `START_LEN` bytes.
fn not_a_log(name: &str, data: &[u8]) -> String {
    let named_tlog = Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("tlog"));
    if data.is_empty() {
        format!("{name} is empty.")
    } else if data.starts_with(ZIP_START) {
        format!("{name} is a zip archive. Unpack it and open the .bin inside.")
    } else if data.starts_with(GZIP_START) {
        format!("{name} is a gzip archive. Unpack it and open the .bin inside.")
    } else if named_tlog || starts_as_tlog(data) {
        format!(
            "{name} is a telemetry log. Aftermission opens dataflash logs: the .bin from the \
             autopilot's SD card."
        )
    } else if data.starts_with(b"FMT,") {
        format!("{name} is a text log. Open the .bin it was converted from.")
    } else {
        format!(
            "{name} holds no dataflash records. Aftermission opens ArduPilot dataflash logs (.bin)."
        )
    }
}

/// Whether `data` starts as a telemetry log does: the time as eight bytes,
/// microseconds since 1970 with the high byte first, which is zero for any
/// date that can be meant, then a `MAVLink` 1 or 2 frame. A dataflash log
/// starts with a record, whose first byte is not zero.
fn starts_as_tlog(data: &[u8]) -> bool {
    data.first() == Some(&0) && matches!(data.get(8), Some(0xfe | 0xfd))
}

/// Generate one of the demo's flights and model it.
fn demo_flight(flight: Flight) -> Opened {
    let log = Log::from_source(demo::bytes(flight).into());
    Opened {
        origin: Origin::Demo,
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
    pub(crate) fn wait(job: &mut Job) -> Result<Done, String> {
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

    #[test]
    fn a_log_opens_in_the_background() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flight.bin");
        std::fs::write(&path, crate::model::testlog::bytes()).unwrap();
        let mut job = Job::open(path.clone(), Slot::A, egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::A));
        let kb = std::fs::metadata(&path).unwrap().len() as f64 / 1e6;
        assert_eq!(job.label, format!("Indexing flight.bin ({kb:.1} MB)"));
        let Done::Opened {
            origin: Origin::Person,
            path: opened,
            log,
            b: None,
        } = wait(&mut job).unwrap()
        else {
            panic!("an open job opens one log");
        };
        assert_eq!(opened, Some(path.clone()));
        assert_eq!(log.name, "flight.bin");
        assert_eq!(log.type_named("ATT").unwrap().count, 4);

        // as B, the job says so while it runs
        let job = Job::open(path, Slot::B, egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::B));
        assert_eq!(job.label, format!("Indexing flight.bin ({kb:.1} MB) as B"));
    }

    #[test]
    fn a_slot_names_b_and_leaves_a_plain() {
        assert_eq!(Slot::A.suffix(), "");
        assert_eq!(Slot::B.suffix(), " as B");
        assert_eq!(Slot::A.error("a.bin: gone"), "a.bin: gone");
        assert_eq!(Slot::B.error("b.bin: gone"), "B: b.bin: gone");
    }

    #[test]
    fn the_demo_opens_without_a_path() {
        let mut job = Job::open_demo(egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::A));
        assert_eq!(job.label, "Generating the demo log");
        assert_eq!(job.path, PathBuf::from("demo.bin"));
        let Done::Opened {
            origin: Origin::Demo,
            path,
            log,
            b: None,
        } = wait(&mut job).unwrap()
        else {
            panic!("an open job opens one log");
        };
        assert_eq!(path, None);
        assert_eq!(log.name, "demo.bin");
        assert!(log.records() > 50_000, "{}", log.records());
    }

    #[test]
    fn the_demo_pair_opens_both_flights_in_one_job() {
        let mut job = Job::open_demo_pair(egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::A));
        assert_eq!(job.label, "Generating the demo pair");
        let Done::Opened {
            origin: Origin::Demo,
            path: None,
            log,
            b: Some(Ok(b)),
        } = wait(&mut job).unwrap()
        else {
            panic!("the pair opens A and B");
        };
        assert_eq!(log.name, "demo.bin");
        assert_eq!(b.path, None);
        assert_eq!(b.log.name, "demo2.bin");
    }

    #[test]
    fn a_pair_of_files_opens_in_one_job_by_the_pair_rule() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (
            dir.path().join("flight.bin"),
            dir.path().join("baseline.bin"),
        );
        for path in [&a, &b] {
            std::fs::write(path, crate::model::testlog::bytes()).unwrap();
        }
        let mut job = Job::open_pair(a.clone(), b.clone(), egui::Context::default());
        assert_eq!(job.kind, Kind::Open(Slot::A));
        let mb = std::fs::metadata(&a).unwrap().len() as f64 / 1e6;
        assert_eq!(
            job.label,
            format!("Indexing flight.bin ({mb:.1} MB), then baseline.bin ({mb:.1} MB) as B")
        );
        let Done::Opened {
            origin: Origin::Person,
            path,
            log,
            b: Some(Ok(opened)),
        } = wait(&mut job).unwrap()
        else {
            panic!("the pair opens A and B");
        };
        assert_eq!((path, log.name.as_str()), (Some(a.clone()), "flight.bin"));
        assert_eq!(opened.path, Some(b.clone()));

        // B missing: A opens, and B's error rides beside it
        let gone = dir.path().join("gone.bin");
        let mut job = Job::open_pair(a.clone(), gone.clone(), egui::Context::default());
        let Done::Opened {
            b: Some(Err(err)), ..
        } = wait(&mut job).unwrap()
        else {
            panic!("A opens while B fails");
        };
        assert!(err.starts_with(&gone.display().to_string()), "{err}");
        // A missing: the job fails, B unread
        let mut job = Job::open_pair(gone.clone(), b, egui::Context::default());
        let err = wait(&mut job).unwrap_err();
        assert!(err.starts_with(&gone.display().to_string()), "{err}");
    }

    #[test]
    fn a_missing_file_is_an_error_with_its_path() {
        let path = PathBuf::from("no-such-folder/no-such-log.bin");
        let mut job = Job::open(path.clone(), Slot::A, egui::Context::default());
        assert_eq!(job.label, "Indexing no-such-log.bin", "no size to show");
        let err = wait(&mut job).unwrap_err();
        assert!(err.starts_with(&path.display().to_string()), "{err}");
    }

    /// Open `bytes` as the file `name`, as the browser does.
    fn open_bytes(name: &str, bytes: &[u8]) -> Result<Done, String> {
        wait(&mut Job::open_bytes(
            name.into(),
            bytes.to_vec(),
            Slot::A,
            egui::Context::default(),
        ))
    }

    #[test]
    fn a_file_that_is_not_a_log_is_told_what_it_is() {
        let zip = "is a zip archive. Unpack it and open the .bin inside.";
        let gzip = "is a gzip archive. Unpack it and open the .bin inside.";
        let telemetry = "is a telemetry log. Aftermission opens dataflash logs: the .bin from \
                         the autopilot's SD card.";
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
            // a frame's first byte in the ninth place, with no time before it
            ("flight.bin", b"\x7f\x05\xd0\0\0\0\0\0\xfe\x09", other),
            ("flight.log", b"FMT, 128, 89, FMT, BBnNZ", text),
            ("flight.bin", b"", "is empty."),
            ("flight.tlog", b"", "is empty."),
            ("notes.txt", b"not a log", other),
        ] {
            let says = format!("{name} {says}");
            assert_eq!(open_bytes(name, bytes).unwrap_err(), says);
            // a file on disk, the same, with no folder in the way
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let mut job = Job::open(path, Slot::A, egui::Context::default());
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
            (b"\0\x05\xd0\0\0\0\0\0\xfe", "f is a telemetry log."),
        ] {
            let err = refusal("f", start.chain(Unread)).unwrap().unwrap();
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
        let err = open_bytes("flight.7z", &bytes).unwrap_err();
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
        let err = open_bytes("flights.zip", &bytes).unwrap_err();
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
                let err = open_bytes(name, &bytes).unwrap_err();
                let says = format!("{name} is a telemetry log.");
                assert!(err.starts_with(&says), "{what}: {err}");
            }
        }
    }

    #[test]
    fn a_log_cut_off_after_its_formats_still_opens() {
        let mut w = dflog::write::LogWriter::new();
        w.define(1, "BAT", "Qf", &["TimeUS", "Volt"]).unwrap();
        let Done::Opened { log, .. } = open_bytes("cut.bin", &w.into_bytes()).unwrap() else {
            panic!("an open job opens one log");
        };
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
        assert_eq!(wait(&mut failed).unwrap_err(), "disk full");
    }

    #[test]
    fn a_worker_that_dies_is_reported_by_its_path() {
        let path = PathBuf::from("logs/a/flight.bin");
        let mut job = Job::run(
            Kind::Open(Slot::A),
            path.clone(),
            "Indexing flight.bin (1.0 MB)".into(),
            egui::Context::default(),
            || panic!("a worker that dies before it sends"),
        );
        assert_eq!(
            wait(&mut job).unwrap_err(),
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
