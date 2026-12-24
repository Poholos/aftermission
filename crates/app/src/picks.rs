//! Files the browser hands the page: picked through a file input or
//! dropped on the window, one or several together. The browser reads a
//! file asynchronously, so a pick is not a job; it is a numbered exchange
//! of messages over one channel the app owns, and the app opens what the
//! newest choice yields.
//!
//! Each pick or drop takes the next number and sends [`Picked::Chosen`]
//! the moment its files are known, then one outcome for all of them. The
//! rule for picks that overlap, which native never sees since its dialog
//! is modal: the newest pick that has chosen files wins as a whole, and an
//! older one reads no further and is dropped as a whole. Opening or
//! canceling a chooser changes nothing, so a read still running when a
//! second chooser is canceled opens as it would have. A choice made while
//! the app is busy is refused before any of it is read, and leaves an
//! older read be.
//!
//! A pick carries the slot its logs open from, A or beside it, to its
//! outcome, and the room there was for them. The browser reads a file
//! whole before the app sees a byte of it, so files past the room are left
//! out before any is read: reading 30 to open 12 could run out of memory.

use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use crate::letter::Slot;
use crate::order;

/// A pick or a drop: its number, the slot its first log opens into, and
/// how many logs there was room for when it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub number: u64,
    pub slot: Slot,
    pub room: usize,
}

/// A file the browser was asked for.
pub struct ReadFile {
    pub name: String,
    /// None when the browser could not read it. For a drop, a folder is
    /// the usual case, an entry with no file behind it; a chosen file
    /// fails when it has gone before the browser read it.
    pub bytes: Option<Vec<u8>>,
}

/// The bytes are left out: a log runs to megabytes.
impl std::fmt::Debug for ReadFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let len = self.bytes.as_ref().map(Vec::len);
        write!(f, "ReadFile({:?}, bytes: {len:?})", self.name)
    }
}

/// How the browser came by files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// Its file chooser.
    Chooser,
    /// A drop on the page.
    Drop,
}

/// The files of one pick or drop, in the order of their names.
#[derive(Debug)]
pub struct Group {
    pub files: Vec<ReadFile>,
    /// How many more were chosen than there was room for; not read.
    pub left: usize,
    pub via: Via,
}

/// The reading of a choice's files, for the browser to run.
type Reading = Pin<Box<dyn Future<Output = ()>>>;

/// Starts the reading of a choice, which goes on for as long as what it is
/// given is held. Dropped, nothing is read.
pub struct Start(Box<dyn FnOnce(Weak<()>)>);

impl std::fmt::Debug for Start {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Start")
    }
}

/// A message from a pick or a drop, tagged with it.
#[derive(Debug)]
pub enum Picked {
    /// The files are known; what is in them follows once `start` is
    /// called.
    Chosen {
        pick: Pick,
        names: Vec<String>,
        start: Start,
    },
    /// The files, each read or found to be unreadable.
    Files { pick: Pick, group: Group },
    /// The chooser closed without a choice.
    Canceled,
    /// The browser would not open the chooser.
    Refused { pick: Pick },
}

/// What becomes of a choice that arrives now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choices {
    /// It is the one to wait on.
    Taken,
    /// The app is busy, so it is turned away unread.
    Refused,
}

/// What the app acts on, once the rule above has been applied, with the
/// slot the pick was for.
#[derive(Debug)]
pub enum Outcome {
    /// The newest choice, read: open it.
    Files { group: Group, slot: Slot },
    /// A choice was turned away, as [`Choices::Refused`] asks.
    Late,
    /// The browser would not open the chooser.
    Refused { slot: Slot },
}

/// The newest pick that has chosen, until its outcome lands.
#[derive(Debug)]
struct Choice {
    pick: Pick,
    names: Vec<String>,
    /// What its reader looks for, gone with the choice.
    _wanted: Rc<()>,
}

/// The app's end of the channel, the pick counter, and the choice it
/// waits on.
pub struct Picks {
    tx: Sender<Picked>,
    rx: Receiver<Picked>,
    /// The number the next pick takes.
    next: u64,
    chosen: Option<Choice>,
}

impl std::fmt::Debug for Picks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picks")
            .field("next", &self.next)
            .field("chosen", &self.chosen)
            .finish_non_exhaustive()
    }
}

impl Default for Picks {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            next: 1,
            chosen: None,
        }
    }
}

impl Picks {
    /// Number a new pick or drop that opens from `slot`, with `room` for
    /// that many logs, and give it the sender its messages go through.
    pub fn start(&mut self, slot: Slot, room: usize) -> (Pick, Sender<Picked>) {
        let pick = Pick {
            number: self.next,
            slot,
            room,
        };
        self.next += 1;
        (pick, self.tx.clone())
    }

    /// The names of the files being read, one at least, and the slot they
    /// open from, for the status line.
    pub fn reading(&self) -> Option<(&[String], Slot)> {
        self.chosen
            .as_ref()
            .map(|choice| (choice.names.as_slice(), choice.pick.slot))
    }

    /// Drop the read in progress: its outcome, when it lands, counts for
    /// nothing. A log that opens as A without a pick, the demo or the
    /// pair, is a newer choice than any file still being read, and one
    /// read to compare would land beside it, which it does not belong with.
    pub fn drop_reading(&mut self) {
        self.chosen = None;
    }

    /// Apply the messages that have arrived and return the first outcome
    /// to act on, if any. A choice replaces the one before it, unless
    /// `choices` are refused; a read's result counts only for the current
    /// choice; a cancel changes nothing; a refusal is reported whatever the
    /// numbers, since it names no file and touches no read.
    pub fn poll(&mut self, choices: Choices) -> Option<Outcome> {
        loop {
            let message = match self.rx.try_recv() {
                Ok(message) => message,
                // the sender is ours, so the channel is never closed
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return None,
            };
            match message {
                Picked::Chosen { .. } if choices == Choices::Refused => {
                    return Some(Outcome::Late);
                }
                Picked::Chosen {
                    pick,
                    names,
                    start: Start(start),
                } => {
                    let wanted = Rc::new(());
                    start(Rc::downgrade(&wanted));
                    self.chosen = Some(Choice {
                        pick,
                        names,
                        _wanted: wanted,
                    });
                }
                Picked::Files { pick, group } if self.is_current(pick) => {
                    self.chosen = None;
                    return Some(Outcome::Files {
                        group,
                        slot: pick.slot,
                    });
                }
                Picked::Files { pick, .. } => {
                    tracing::debug!(
                        pick = pick.number,
                        "a read finished after a newer choice or a new A; dropped"
                    );
                }
                Picked::Canceled => {}
                Picked::Refused { pick } => return Some(Outcome::Refused { slot: pick.slot }),
            }
        }
    }

    fn is_current(&self, pick: Pick) -> bool {
        self.chosen
            .as_ref()
            .is_some_and(|choice| choice.pick == pick)
    }
}

/// Offer the app what `pick` chose, `files`, each a name and what `read`
/// takes: put in the order of their names and cut to the pick's room, to
/// be read through `spawn` once the app takes the choice. No files are no
/// choice.
fn offer<T: 'static>(
    pick: Pick,
    mut files: Vec<(String, T)>,
    via: Via,
    tx: &Sender<Picked>,
    ctx: &egui::Context,
    read: impl AsyncFn(&T) -> Result<Vec<u8>, String> + 'static,
    spawn: impl FnOnce(Reading) + 'static,
) {
    let message = if files.is_empty() {
        Picked::Canceled
    } else {
        files.sort_by(|a, b| order::names(&a.0, &b.0));
        let left = files.len().saturating_sub(pick.room);
        files.truncate(pick.room);
        let names = files.iter().map(|(name, _)| name.clone()).collect();
        let group = Group {
            files: Vec::with_capacity(files.len()),
            left,
            via,
        };
        let (tx, ctx) = (tx.clone(), ctx.clone());
        let start = Start(Box::new(move |wanted| {
            spawn(Box::pin(read_group(
                pick, files, group, wanted, tx, ctx, read,
            )));
        }));
        Picked::Chosen { pick, names, start }
    };
    // a closed receiver only means the app is gone
    let _ = tx.send(message);
    ctx.request_repaint();
}

/// Read `files` into `group` and send it when the last is read. They are
/// read one after another, so the browser holds one file more than the app
/// at a time. A choice no longer `wanted` reads no further.
async fn read_group<T>(
    pick: Pick,
    files: Vec<(String, T)>,
    mut group: Group,
    wanted: Weak<()>,
    tx: Sender<Picked>,
    ctx: egui::Context,
    read: impl AsyncFn(&T) -> Result<Vec<u8>, String>,
) {
    for (name, source) in files {
        if wanted.strong_count() == 0 {
            tracing::debug!(pick = pick.number, "a newer choice; reading no further");
            return;
        }
        let bytes = read(&source)
            .await
            .inspect_err(|error| tracing::warn!(error, name, "cannot read the file"))
            .ok();
        group.files.push(ReadFile { name, bytes });
    }
    let _ = tx.send(Picked::Files { pick, group });
    ctx.request_repaint();
}

/// The browser-bound half: the file input and the dropped files' reader.
#[cfg(target_arch = "wasm32")]
pub use web::{pick_files, read_dropped};

#[cfg(target_arch = "wasm32")]
mod web {
    use std::sync::mpsc::Sender;

    use eframe::wasm_bindgen::JsCast as _;
    use eframe::wasm_bindgen::closure::Closure;

    use super::{Pick, Picked, Via, offer};

    /// Show the browser's file chooser for `.bin` files and read those
    /// chosen. The input element is made for this pick alone and never
    /// attached to the page; its handlers hold it until the browser is
    /// done with it. A click the browser would refuse is followed by
    /// nothing, so the activation is checked first and the pick refused
    /// rather than left waiting.
    pub fn pick_files(pick: Pick, tx: &Sender<Picked>, ctx: &egui::Context) {
        let Some(input) = file_input() else {
            tracing::warn!("no document to pick a file with");
            let _ = tx.send(Picked::Refused { pick });
            return;
        };
        let change = {
            let input = input.clone();
            let tx = tx.clone();
            let ctx = ctx.clone();
            Closure::<dyn FnMut()>::new(move || {
                let list = input.files();
                let files: Vec<(String, web_sys::File)> = list
                    .iter()
                    .flat_map(|list| (0..list.length()).filter_map(|i| list.get(i)))
                    .map(|file| (file.name(), file))
                    .collect();
                offer(
                    pick,
                    files,
                    Via::Chooser,
                    &tx,
                    &ctx,
                    read_chosen,
                    wasm_bindgen_futures::spawn_local,
                );
            })
        };
        input.set_onchange(Some(change.as_ref().unchecked_ref()));
        change.forget();
        // Every current browser fires `cancel` on a chooser closed without
        // a choice; one that does not leaves nothing waiting, since the
        // app keeps no state for a pick that has not chosen.
        let cancel = {
            let tx = tx.clone();
            let ctx = ctx.clone();
            Closure::<dyn FnMut()>::new(move || {
                let _ = tx.send(Picked::Canceled);
                ctx.request_repaint();
            })
        };
        if input
            .add_event_listener_with_callback("cancel", cancel.as_ref().unchecked_ref())
            .is_ok()
        {
            cancel.forget();
        }
        if may_open_dialog() {
            input.click();
        } else {
            tracing::warn!("the browser would not open the file chooser");
            let _ = tx.send(Picked::Refused { pick });
            ctx.request_repaint();
        }
    }

    /// Read the files dropped on the page together.
    pub fn read_dropped(
        pick: Pick,
        handles: Vec<egui::DroppedFileHandle>,
        tx: &Sender<Picked>,
        ctx: &egui::Context,
    ) {
        let files = handles
            .into_iter()
            .map(|handle| (handle.path().to_string_lossy().into_owned(), handle))
            .collect();
        offer(
            pick,
            files,
            Via::Drop,
            tx,
            ctx,
            async |handle: &egui::DroppedFileHandle| handle.bytes_async().await,
            wasm_bindgen_futures::spawn_local,
        );
    }

    /// What is in a chosen file, when the browser has it.
    async fn read_chosen(file: &web_sys::File) -> Result<Vec<u8>, String> {
        wasm_bindgen_futures::JsFuture::from(file.array_buffer())
            .await
            .map(|buffer| js_sys::Uint8Array::new(&buffer).to_vec())
            .map_err(|error| format!("{error:?}"))
    }

    /// A detached file input that takes `.bin` files.
    fn file_input() -> Option<web_sys::HtmlInputElement> {
        let input: web_sys::HtmlInputElement = web_sys::window()?
            .document()?
            .create_element("input")
            .ok()?
            .dyn_into()
            .ok()?;
        input.set_type("file");
        input.set_accept(".bin,.BIN");
        input.set_multiple(true);
        Some(input)
    }

    /// Whether the browser would open a chooser now: it takes a click
    /// from code only while the user's own click is recent.
    fn may_open_dialog() -> bool {
        let Some(window) = web_sys::window() else {
            return false;
        };
        let activation = window.navigator().user_activation();
        if activation.is_undefined() {
            return true;
        }
        activation.is_active()
    }
}

#[cfg(test)]
pub(crate) mod testpicks {
    use super::{Group, Pick, Picked, ReadFile, Start, Via};

    /// The choice of the files `names`, being read from here on.
    pub(crate) fn chosen(pick: Pick, names: &[&str]) -> Picked {
        Picked::Chosen {
            pick,
            names: names.iter().map(ToString::to_string).collect(),
            start: Start(Box::new(|_| ())),
        }
    }

    /// The files read, as a drop hands them over.
    pub(crate) fn dropped(mut message: Picked) -> Picked {
        if let Picked::Files { group, .. } = &mut message {
            group.via = Via::Drop;
        }
        message
    }

    /// The files chosen, read: a name and its bytes, or None for one the
    /// browser could not read.
    pub(crate) fn files(pick: Pick, files: Vec<(&str, Option<Vec<u8>>)>) -> Picked {
        Picked::Files {
            pick,
            group: Group {
                files: files
                    .into_iter()
                    .map(|(name, bytes)| ReadFile {
                        name: name.to_string(),
                        bytes,
                    })
                    .collect(),
                left: 0,
                via: Via::Chooser,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::task::{Context, Poll, Waker};

    use super::testpicks::{chosen, files};
    use super::*;

    fn file(pick: Pick, name: &str) -> Picked {
        files(pick, vec![(name, Some(vec![1, 2, 3]))])
    }

    /// The names being read and the slot they open from.
    fn reading(picks: &Picks) -> Option<(Vec<&str>, Slot)> {
        picks
            .reading()
            .map(|(names, slot)| (names.iter().map(String::as_str).collect(), slot))
    }

    #[test]
    fn the_newest_choice_wins_and_a_cancel_changes_nothing() {
        let mut picks = Picks::default();
        let (first, tx) = picks.start(Slot::A, 12);
        let (second, _) = picks.start(Slot::A, 12);
        assert_eq!((first.number, second.number), (1, 2));

        tx.send(chosen(first, &["a.bin", "b.bin"])).unwrap();
        tx.send(chosen(second, &["c.bin", "d.bin"])).unwrap();
        // a third chooser opened and closed without a choice
        tx.send(Picked::Canceled).unwrap();
        assert!(picks.poll(Choices::Taken).is_none());
        assert_eq!(
            reading(&picks),
            Some((vec!["c.bin", "d.bin"], Slot::A)),
            "the second read is waited on"
        );

        // the older read lands first and is dropped as a whole
        let both =
            |pick: Pick, a: &str, b: &str| files(pick, vec![(a, Some(vec![1, 2, 3])), (b, None)]);
        tx.send(both(first, "a.bin", "b.bin")).unwrap();
        assert!(picks.poll(Choices::Taken).is_none());
        assert_eq!(reading(&picks), Some((vec!["c.bin", "d.bin"], Slot::A)));

        tx.send(both(second, "c.bin", "d.bin")).unwrap();
        match picks.poll(Choices::Taken) {
            Some(Outcome::Files { group, slot }) => {
                assert_eq!(group.files.len(), 2);
                assert_eq!(group.files[0].name, "c.bin");
                assert_eq!(group.files[0].bytes.as_deref(), Some(&[1, 2, 3][..]));
                assert_eq!(group.files[1].name, "d.bin");
                assert_eq!(group.files[1].bytes, None);
                assert_eq!(slot, Slot::A);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(reading(&picks), None);
    }

    #[test]
    fn the_slot_reaches_the_outcome() {
        let mut picks = Picks::default();
        let (pick, tx) = picks.start(Slot::Beside, 3);
        tx.send(chosen(pick, &["baseline.bin"])).unwrap();
        assert!(picks.poll(Choices::Taken).is_none());
        assert_eq!(reading(&picks), Some((vec!["baseline.bin"], Slot::Beside)));
        tx.send(file(pick, "baseline.bin")).unwrap();
        assert!(matches!(
            picks.poll(Choices::Taken),
            Some(Outcome::Files {
                slot: Slot::Beside,
                ..
            })
        ));
        let (pick, tx) = picks.start(Slot::Beside, 3);
        tx.send(Picked::Refused { pick }).unwrap();
        assert!(matches!(
            picks.poll(Choices::Taken),
            Some(Outcome::Refused { slot: Slot::Beside })
        ));
    }

    #[test]
    fn a_new_a_drops_a_b_read_in_progress() {
        // a newer pick for A wins over B's read, as any newer choice does
        let mut picks = Picks::default();
        let (b, tx) = picks.start(Slot::Beside, 11);
        let (a, _) = picks.start(Slot::A, 12);
        tx.send(chosen(b, &["baseline.bin"])).unwrap();
        tx.send(chosen(a, &["flight.bin"])).unwrap();
        tx.send(file(b, "baseline.bin")).unwrap();
        assert!(picks.poll(Choices::Taken).is_none(), "B's read is dropped");
        assert_eq!(reading(&picks), Some((vec!["flight.bin"], Slot::A)));

        // an A that opens without a pick, as the demo does, drops it too
        let mut picks = Picks::default();
        let (b, tx) = picks.start(Slot::Beside, 11);
        tx.send(chosen(b, &["baseline.bin"])).unwrap();
        assert!(picks.poll(Choices::Taken).is_none());
        picks.drop_reading();
        assert_eq!(reading(&picks), None);
        tx.send(file(b, "baseline.bin")).unwrap();
        assert!(
            picks.poll(Choices::Taken).is_none(),
            "its bytes count for nothing"
        );
    }

    #[test]
    fn a_refusal_is_reported_and_leaves_a_read_alone() {
        let mut picks = Picks::default();
        let (first, tx) = picks.start(Slot::A, 12);
        let (second, _) = picks.start(Slot::A, 12);
        tx.send(chosen(first, &["a.bin"])).unwrap();
        tx.send(Picked::Refused { pick: second }).unwrap();
        assert!(matches!(
            picks.poll(Choices::Taken),
            Some(Outcome::Refused { .. })
        ));
        assert_eq!(reading(&picks), Some((vec!["a.bin"], Slot::A)));
        tx.send(file(first, "a.bin")).unwrap();
        assert!(matches!(
            picks.poll(Choices::Taken),
            Some(Outcome::Files { .. })
        ));
    }

    /// The files `offered` for `pick` as the browser hands them over, each
    /// file its own name, and `read` what is read of them. Gives the
    /// reading once the app has started it.
    fn offered(
        pick: Pick,
        names: &[&str],
        tx: &Sender<Picked>,
        read: impl Fn(&str) -> Result<Vec<u8>, String> + 'static,
    ) -> Rc<RefCell<Option<Reading>>> {
        let files = names
            .iter()
            .map(|name| (name.to_string(), name.to_string()))
            .collect();
        let started = Rc::new(RefCell::new(None));
        let starts = Rc::clone(&started);
        offer(
            pick,
            files,
            Via::Drop,
            tx,
            &egui::Context::default(),
            async move |name: &String| read(name),
            move |reading| *starts.borrow_mut() = Some(reading),
        );
        started
    }

    /// Run a reading, none of whose steps waits, to its end.
    fn run(started: &Rc<RefCell<Option<Reading>>>) {
        let mut reading = started.borrow_mut().take().expect("it was started");
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(
            reading.as_mut().poll(&mut context),
            Poll::Ready(())
        ));
    }

    #[test]
    fn a_group_is_read_by_name_and_only_as_far_as_there_is_room() {
        let mut picks = Picks::default();
        let (pick, tx) = picks.start(Slot::Beside, 3);
        let read = Rc::new(RefCell::new(Vec::new()));
        let reads = Rc::clone(&read);
        let started = offered(
            pick,
            &["10.bin", "c.bin", "2.bin", "photos", "1.bin"],
            &tx,
            move |name| {
                reads.borrow_mut().push(name.to_string());
                if name == "2.bin" {
                    Err("it is gone".to_string())
                } else {
                    Ok(name.as_bytes().to_vec())
                }
            },
        );
        assert!(started.borrow().is_none(), "not before the app takes it");
        assert!(picks.poll(Choices::Taken).is_none());
        assert_eq!(
            reading(&picks),
            Some((vec!["1.bin", "2.bin", "10.bin"], Slot::Beside))
        );
        run(&started);
        assert_eq!(*read.borrow(), ["1.bin", "2.bin", "10.bin"]);
        let Some(Outcome::Files { group, .. }) = picks.poll(Choices::Taken) else {
            panic!("the group is read");
        };
        assert_eq!(group.via, Via::Drop);
        assert_eq!(group.left, 2);
        // one that cannot be read keeps its place
        let files: Vec<(&str, Option<&[u8]>)> = group
            .files
            .iter()
            .map(|file| (file.name.as_str(), file.bytes.as_deref()))
            .collect();
        assert_eq!(
            files,
            [
                ("1.bin", Some(&b"1.bin"[..])),
                ("2.bin", None),
                ("10.bin", Some(&b"10.bin"[..])),
            ]
        );
    }

    #[test]
    fn a_choice_outdated_while_it_is_read_reads_no_further() {
        let picks = Rc::new(RefCell::new(Picks::default()));
        let (first, tx) = picks.borrow_mut().start(Slot::A, 12);
        let (second, _) = picks.borrow_mut().start(Slot::A, 12);
        let read = Rc::new(RefCell::new(Vec::new()));
        let started = {
            let (picks, reads, newer) = (Rc::clone(&picks), Rc::clone(&read), tx.clone());
            offered(first, &["a.bin", "b.bin", "c.bin"], &tx, move |name| {
                reads.borrow_mut().push(name.to_string());
                // the app takes a newer choice while b is read
                if name == "b.bin" {
                    newer.send(chosen(second, &["d.bin"])).unwrap();
                }
                assert!(picks.borrow_mut().poll(Choices::Taken).is_none());
                Ok(Vec::new())
            })
        };
        assert!(picks.borrow_mut().poll(Choices::Taken).is_none());
        run(&started);
        assert_eq!(*read.borrow(), ["a.bin", "b.bin"]);
        let mut picks = picks.borrow_mut();
        assert!(
            picks.poll(Choices::Taken).is_none(),
            "it sends nothing more"
        );
        assert_eq!(reading(&picks), Some((vec!["d.bin"], Slot::A)));
    }

    #[test]
    fn a_choice_refused_is_never_read_and_leaves_an_older_read() {
        let mut picks = Picks::default();
        let (first, tx) = picks.start(Slot::A, 12);
        let (late, _) = picks.start(Slot::A, 12);
        tx.send(chosen(first, &["a.bin"])).unwrap();
        assert!(picks.poll(Choices::Taken).is_none());
        let started = offered(late, &["b.bin", "c.bin"], &tx, |name| {
            panic!("{name} is read")
        });
        assert!(matches!(picks.poll(Choices::Refused), Some(Outcome::Late)));
        assert!(started.borrow().is_none());
        assert_eq!(reading(&picks), Some((vec!["a.bin"], Slot::A)));
        // a read that was under way still lands
        tx.send(file(first, "a.bin")).unwrap();
        assert!(matches!(
            picks.poll(Choices::Refused),
            Some(Outcome::Files { .. })
        ));
    }

    #[test]
    fn no_files_are_a_cancel() {
        let mut picks = Picks::default();
        let (pick, tx) = picks.start(Slot::A, 12);
        let started = offered(pick, &[], &tx, |_| panic!("nothing to read"));
        assert!(picks.poll(Choices::Taken).is_none() && picks.reading().is_none());
        assert!(started.borrow().is_none());
    }
}
