//! Recording a log next to the document it describes.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Arc;

use super::super::container::{Out, OutChunk};
use super::super::write::{Margins, names_len, write_within};
use super::super::{Grid, LIMITS, MAX_IMAGE_PIXELS, MAX_NAME, MAX_STRINGS};
use super::collect::{Collected, collect};
use super::entry::{Edit, Entry, Op, Session, Source, Step};
use super::replay::{PackedNames, UNDO_OVERHEAD, work_of};
use super::{
    Hash, Info, KEYFRAME_PART, Limit, Log, OctoError, SESSION_STARTED, SegmentHeader, StateHash,
    TOO_MANY_STEPS, Tail, caps, first_keyframe, gap, image_bytes, keyframe, malformed, segment,
    state_hash,
};
use crate::document::{Content, Last, Model, Removed};
use crate::memory::{self, OutOfMemory, Room, room};
use crate::{Document, DocumentError};

/// Records the history log of a document while it is edited.
///
/// Keep one next to the document and its [`Info`]. Call [`record`](Self::record) after each
/// action of the user, whatever it was, and [`save`](Self::save) before writing a file. The
/// recorder compares the document with the log and works out what happened: a new step, an
/// undo, a redo, another document name, or nothing.
///
/// ```
/// use octobit_core::octo::history::{Recorder, Source};
/// use octobit_core::octo::{self, Info, ReadOptions};
/// use octobit_core::{Document, PixelFormat, Place, Rect};
///
/// let mut doc = Document::new(8, 8)?;
/// let mut info = Info::default();
/// let mut recorder = Recorder::new(&doc, &info)?;
///
/// let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
/// recorder.record(&mut doc, &info, Source::Script, "")?;
/// let dot = Rect { x: 2, y: 3, width: 1, height: 1 };
/// doc.write_rgba(ink, 0, dot, &[255, 0, 77, 255], None)?;
/// recorder.record(&mut doc, &info, Source::Tool, "pencil")?;
/// doc.undo()?;
/// recorder.record(&mut doc, &info, Source::Tool, "")?;
///
/// recorder.save(&mut doc, &mut info)?;
/// let bytes = octo::write(&doc, &info)?;
///
/// // The next program goes on with the log of the file.
/// let mut options = ReadOptions::default();
/// options.allow_draft = true;
/// let (mut doc, mut info) = octo::read(&bytes, &options)?.into_parts();
/// let mut recorder = Recorder::new(&doc, &info)?;
/// doc.rename_layer(ink, "lines")?;
/// recorder.record(&mut doc, &info, Source::Script, "")?;
/// recorder.save(&mut doc, &mut info)?;
/// let log = info.history.as_ref().expect("saving puts the log there");
/// assert_eq!(log.last_step()?, 3);
/// log.verify(&doc, &info)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # What can go wrong
///
/// A log from a recorder always replays to the document. What the recorder cannot describe
/// becomes a marked gap, [`Entry::Gap`], and recording goes on after it:
///
/// - a step above a limit of the format, such as 256 MiB of pixels in one step,
/// - a document whose undo steps are gone, after
///   [`clear_history`](Document::clear_history) or because the
///   [history limit](Document::set_history_limit) dropped them before they were recorded.
///   With a limit of 0 every change is a gap,
/// - another document than the one recorded before. A clone is the same document until one
///   of the two changes.
///
/// A forgotten call of [`record`](Self::record) is no problem: the next one, or
/// [`save`](Self::save), records the steps that the document still has. While a
/// [step is open](Document::is_step_open) nothing is recorded, so a tool can call it at any
/// time during a stroke, and a [cancelled](Document::cancel_step) stroke leaves nothing.
///
/// An undo of a step that a replay cannot undo, because the step is from before the file was
/// opened or a replay no longer keeps it (spec/octo.md, section 6.5), is recorded as a step
/// with [`Source::Undo`].
#[derive(Debug, Clone)]
pub struct Recorder {
    pub(super) log: Log,
    session: Session,
    pub(super) start: Start,
    /// Entries for the next segment, and how many.
    pending: Out,
    pub(super) count: usize,
    /// The number of the first step in the next segment.
    first_step: u64,
    /// The number of the last step.
    pub(super) step: u64,
    /// The previous hash of the next segment.
    hash: Hash,
    /// Whether the last entry holds the state of the document.
    closed: bool,
    /// Milliseconds for the next step.
    delay: u64,
    /// The state of the document that the log ends at, by its number in the undo history,
    /// or `None` if the log does not know the way to the document.
    at: Option<u64>,
    /// What the info of a replay holds.
    names: Names,
    /// The newest state of the document that the log has been at.
    newest: u64,
    /// The undo and redo stacks of a replay, and what they cost.
    pub(super) undo: VecDeque<Logged>,
    redo: Vec<Logged>,
    pub(super) held: u64,
    /// Raw bytes and work since the last keyframe.
    raw: u64,
    pub(super) work: u64,
    gaps: u64,
    restarts: u64,
}

/// How recording goes, from [`Recorder::status`]. The counts start at 0 with each recorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Status {
    /// How many gaps this recorder marked. A gap that comes right after another one replaces
    /// it in the log, and both count.
    pub gaps: u64,
    /// How often the log was full and started over at the document, without anything from
    /// before.
    pub restarts: u64,
    /// Whether the log does not know the way to the document, so the next call that succeeds
    /// marks a gap, or starts over if the log is full. So it is after a call failed while it
    /// marked a gap, and in a new recorder whose log does not end at the document.
    pub lost: bool,
}

/// What goes into the log before the first entry of the recorder. It waits for that entry,
/// so opening and saving a file without an edit leaves the log as it is.
#[derive(Debug, Clone)]
pub(super) enum Start {
    /// The session entry was written.
    Done,
    /// A session entry.
    Session,
    /// A session entry and one that says that the document was read from a file.
    Reopened(StateHash),
    /// This keyframe and a session entry.
    Keyframe(Vec<Arc<OutChunk>>),
}

/// A step on the undo or the redo stack of a replay.
#[derive(Debug, Clone)]
pub(super) struct Logged {
    /// The state of the document before and after it.
    from: u64,
    to: u64,
    /// What its entry costs.
    base: u64,
    removed: Removed,
    pub(super) work: u64,
    /// If it changed the names, those on the other side of it: from before it on the undo
    /// stack, and from after it on the redo stack.
    names: Option<Box<Names>>,
}

impl Logged {
    fn undo_cost(&self) -> u64 {
        self.base.saturating_add(self.removed.made)
    }

    fn redo_cost(&self) -> u64 {
        self.base.saturating_add(self.removed.taken_back)
    }
}

/// The part of an [`Info`] that a log records.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Names {
    name: String,
    pixel_shape: (u8, u8),
    grid: Grid,
    palette: String,
    /// Without trailing colors that have no name.
    colors: PackedNames,
}

impl Names {
    fn of(doc: &Document, info: &Info) -> Result<Self, OutOfMemory> {
        check_room(texts(info), info.color_names.len())?;
        let mut names = Self {
            name: String::new(),
            pixel_shape: (1, 1),
            grid: Grid::default(),
            palette: String::new(),
            colors: PackedNames::pack(&[]),
        };
        names.apply(&Edit::set_header(doc, info));
        names.apply(&Edit::set_palette(doc, info));
        Ok(names)
    }

    fn try_clone(&self) -> Result<Self, OutOfMemory> {
        check_room(self.len(), self.colors.colors())?;
        Ok(self.clone())
    }

    /// Takes over what an edit sets. The caller checks that the names fit in memory again.
    fn apply(&mut self, edit: &Edit) {
        match &edit.0 {
            Op::SetHeader {
                pixel_width,
                pixel_height,
                grid,
                name,
                ..
            } => {
                self.name.clone_from(name);
                self.pixel_shape = (*pixel_width, *pixel_height);
                self.grid = *grid;
            }
            Op::SetPalette {
                name,
                palette,
                color_names,
                ..
            } => {
                self.palette.clone_from(name);
                let colors = written_names(palette.colors().len(), color_names);
                self.colors = PackedNames::pack(colors);
            }
            _ => {}
        }
    }

    /// Returns the edits that make these names those of `info`.
    fn edits_to(&self, doc: &Document, info: &Info) -> Result<Vec<Edit>, OutOfMemory> {
        check_room(texts(info), info.color_names.len())?;
        let mut edits = Vec::new();
        let colors = written_names(doc.palette().colors().len(), &info.color_names);
        if self.palette != info.palette_name || !self.colors.holds(colors) {
            edits.push(Edit::set_palette(doc, info));
        }
        if self.name != info.name
            || self.pixel_shape != (info.pixel_width, info.pixel_height)
            || self.grid != info.grid
        {
            edits.push(Edit::set_header(doc, info));
        }
        Ok(edits)
    }

    fn to_info(&self) -> Result<Info, OutOfMemory> {
        check_room(self.len(), self.colors.colors())?;
        Ok(Info {
            name: self.name.clone(),
            pixel_width: self.pixel_shape.0,
            pixel_height: self.pixel_shape.1,
            grid: self.grid,
            palette_name: self.palette.clone(),
            color_names: self.colors.unpack(),
            ..Info::default()
        })
    }

    /// Returns `info`, or one with these names if there is none.
    fn or_of<'a>(&self, info: Option<&'a Info>) -> Result<Cow<'a, Info>, OutOfMemory> {
        match info {
            Some(info) => Ok(Cow::Borrowed(info)),
            None => self.to_info().map(Cow::Owned),
        }
    }

    /// Returns the bytes that count against [`MAX_STRINGS`].
    fn len(&self) -> usize {
        self.name.len() + self.palette.len() + self.colors.text_len()
    }
}

/// Returns the color names that a file with this many colors keeps.
fn written_names(colors: usize, names: &[Option<String>]) -> &[Option<String>] {
    let names = names.get(..colors).unwrap_or(names);
    let len = names.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
    names.get(..len).unwrap_or_default()
}

/// Returns the bytes of the names in an info that a log records.
fn texts(info: &Info) -> usize {
    let colors = info.color_names.iter().flatten().map(String::len);
    info.name.len() + info.palette_name.len() + colors.sum::<usize>()
}

/// Checks that memory has room for a few copies of names with this many bytes, `colors` of
/// them those of colors.
fn check_room(bytes: usize, colors: usize) -> Result<(), OutOfMemory> {
    room(&[(bytes, 4), (colors, 4 * size_of::<Option<String>>())])
}

/// Why the log cannot go on step by step.
enum Stop {
    /// Something that no entry can hold: a gap is due.
    Gap,
    /// The log has no room.
    Full,
    Failed(OctoError),
}

impl From<DocumentError> for Stop {
    fn from(error: DocumentError) -> Self {
        Self::Failed(error.into())
    }
}

impl From<OctoError> for Stop {
    fn from(error: OctoError) -> Self {
        Self::Failed(error)
    }
}

impl From<OutOfMemory> for Stop {
    fn from(error: OutOfMemory) -> Self {
        Self::Failed(error.into())
    }
}

impl Stop {
    /// Why an entry could not be written: it is too long, unless memory ran out. Then a later
    /// call can write it.
    fn unwritten(error: OctoError) -> Self {
        match error.is_out_of_memory() {
            true => Self::Failed(error),
            false => Self::Gap,
        }
    }
}

impl Recorder {
    /// Starts to record a document. It goes on with the log in [`Info::history`], or starts
    /// one if there is none: call it right after creating, importing or reading the
    /// document.
    ///
    /// If the log does not [end at](Log::ends_at) the document, the first call of
    /// [`record`](Self::record) or [`save`](Self::save) marks a gap.
    ///
    /// # Errors
    ///
    /// Returns an [`OctoError`] if the end of the log is broken, so nothing can go on from
    /// it. The file still keeps such a log. To start another one, set [`Info::history`] to
    /// `None` and call this again. Returns [`OctoError::Limit`] for a document beyond the
    /// limits of the format, with images counted at their full size, empty margins included, and
    /// [`OctoError::OutOfMemory`], or [`OctoError::Document`] for images, if memory runs out.
    pub fn new(doc: &Document, info: &Info) -> Result<Self, OctoError> {
        check_names(doc, info)?;
        let mut start = Start::Session;
        let mut known = !doc.is_step_open();
        let mut raw = 0;
        let (log, tail) = match &info.history {
            None => {
                let (log, hash) = Log::new(doc, info)?;
                let tail = Tail {
                    step: 0,
                    hash,
                    closed: None,
                };
                (log, tail)
            }
            Some(log) => {
                if !log.has_valid_lengths() {
                    return Err(OctoError::Limit(Limit::History));
                }
                let state = state_hash(doc, info)?;
                known &= log.end_state()? == Some(state);
                if known {
                    raw = log.raw_after_keyframe();
                    // The images of a file have no empty margins. A document that has some
                    // is not the one that a replay goes on with.
                    start = if is_cropped(doc.model()) && !is_due(doc, raw) {
                        Start::Reopened(state)
                    } else {
                        raw = 0;
                        let step = log.tail()?.step;
                        Start::Keyframe(keyframe(doc, info, step, Margins::Kept, KEYFRAME_PART)?)
                    };
                }
                (log.try_clone()?, log.tail()?)
            }
        };
        let mut recorder = Self {
            raw: 0,
            log,
            session: Session::default(),
            start,
            pending: Out::default(),
            count: 0,
            first_step: 0,
            step: tail.step,
            hash: tail.hash,
            closed: tail.closed != Some(false),
            delay: 0,
            at: None,
            names: Names::of(doc, info)?,
            newest: 0,
            undo: VecDeque::new(),
            redo: Vec::new(),
            held: 0,
            work: 0,
            gaps: 0,
            restarts: 0,
        };
        recorder.first_step = recorder.next_step()?;
        recorder.go_on_at(doc, Names::of(doc, info)?);
        recorder.raw = raw;
        if !known {
            recorder.at = None;
        }
        Ok(recorder)
    }

    /// Sets what the log says about the session. Call it right after [`new`](Self::new): the
    /// session is written with its first entry. It ends with the recorder. Without this call
    /// the log names the version of this library and nothing else.
    ///
    /// # Errors
    ///
    /// Returns [`OctoError::Malformed`] once the log has an entry of this session,
    /// [`OctoError::Limit`] for a string above 64 KiB, and [`OctoError::OutOfMemory`] if
    /// memory runs out. Then the session does not change.
    pub fn set_session(&mut self, session: Session) -> Result<(), OctoError> {
        if matches!(self.start, Start::Done) {
            return Err(malformed(SESSION_STARTED));
        }
        let entry = Entry::Session(session);
        entry.write(&mut Out::default())?;
        if let Entry::Session(session) = entry {
            self.session = session;
        }
        Ok(())
    }

    /// Adds time to the delay of the next step. Call it only if the user turned timing on.
    /// The first delay counts from the start of the session, and time that passed before an
    /// undo or a redo counts for the step after it.
    pub fn add_delay(&mut self, milliseconds: u64) {
        self.delay = self.delay.saturating_add(milliseconds);
    }

    /// Records what happened to the document and its info since the last call.
    ///
    /// Call it after each action, undo and redo included, or as often as you like: without a
    /// change it does nothing. `source` and `tool`, for example `pencil`, describe the
    /// action. The log does not use them for an undo or a redo.
    ///
    /// Use [`Source::Tool`], [`Source::Import`], [`Source::Generated`] or
    /// [`Source::Script`]. The other sources are for this library and for later versions, and
    /// a step with one of them says something wrong about itself.
    ///
    /// To see the pixels from before a step, the document undoes and redoes it, so it is the
    /// same afterwards, with the same undo and redo steps, also after an error.
    ///
    /// # Errors
    ///
    /// Returns [`OctoError::Limit`] for a tool name above 64 KiB, and then does nothing else,
    /// also when there is nothing to record. Returns it too for a document beyond the limits
    /// of the format, which cannot be saved either. The log stays good, and the next call that
    /// succeeds marks a gap, even if the steps that led there were undone.
    ///
    /// Returns [`OctoError::OutOfMemory`], or [`OctoError::Document`] for images, if memory
    /// runs out. The next call that succeeds records what is missing, or marks a gap if the
    /// document no longer has the steps or this call was about to mark one.
    pub fn record(
        &mut self,
        doc: &mut Document,
        info: &Info,
        source: Source,
        tool: &str,
    ) -> Result<(), OctoError> {
        self.update(doc, Some(info), source, tool)
    }

    /// Records what happened to the document since the last call, as [`record`](Self::record)
    /// does, for a caller that has no [`Info`] at hand. The document name, pixel shape, grid,
    /// palette name and color names stay those that the log has, and an undo brings back the
    /// ones it had before the step. [`save`](Self::save) records what the info says instead.
    ///
    /// # Errors
    ///
    /// The errors of [`record`](Self::record).
    ///
    /// ```
    /// use octobit_core::octo::Info;
    /// use octobit_core::octo::history::{Recorder, Source};
    /// use octobit_core::{Document, Place};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let mut info = Info::default();
    /// let mut recorder = Recorder::new(&doc, &info)?;
    /// doc.add_group("body", Place::Top)?;
    /// recorder.record_document(&mut doc, Source::Script, "")?;
    ///
    /// info.name = "hero".to_owned();
    /// recorder.save(&mut doc, &mut info)?;
    /// let log = info.history.as_ref().expect("saving puts the log there");
    /// // The group, and then the name.
    /// assert_eq!(log.last_step()?, 2);
    /// log.verify(&doc, &info)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn record_document(
        &mut self,
        doc: &mut Document,
        source: Source,
        tool: &str,
    ) -> Result<(), OctoError> {
        self.update(doc, None, source, tool)
    }

    /// Returns how recording goes. [`record`](Self::record) and [`save`](Self::save) succeed
    /// also when part of the history is lost, and the counts here tell.
    #[must_use]
    pub fn status(&self) -> Status {
        Status {
            gaps: self.gaps,
            restarts: self.restarts,
            lost: self.at.is_none(),
        }
    }

    /// Records what happened, with the names of `info`, or with those the log has.
    fn update(
        &mut self,
        doc: &mut Document,
        info: Option<&Info>,
        source: Source,
        tool: &str,
    ) -> Result<(), OctoError> {
        if tool.len() > MAX_NAME {
            return Err(OctoError::Limit(Limit::Name));
        }
        if doc.is_step_open() {
            return Ok(());
        }
        let result = self.follow(doc, info, source, tool);
        self.settle(doc, info, result)
    }

    /// Prepares a file: records what is missing, with [`Source::Script`], ends the log at the
    /// document and puts it into [`Info::history`]. Then write the file with
    /// [`write`](Self::write) or [`octo::write`](fn@crate::octo::write). Recording can go on
    /// afterwards, for the next file.
    ///
    /// Without an edit since the last call, or since the file was read, the log stays the
    /// same. If a step is open, the document is ahead of the log, and the file has a gap. The
    /// recorder does not, so the next file has the whole step.
    ///
    /// # Errors
    ///
    /// The errors of [`record`](Self::record). [`Info::history`] is set all the same, unless
    /// memory does not suffice for that, and if the document can be written, the file marks a
    /// gap. A name in `info` that no file can hold fails only this call: once it is fixed, the
    /// next one records everything.
    pub fn save(&mut self, doc: &mut Document, info: &mut Info) -> Result<(), OctoError> {
        let result = if doc.is_step_open() {
            match self.flush() {
                // The step that is open cannot go into a keyframe, so this waits for the
                // next call.
                Err(Stop::Full) => {
                    self.at = None;
                    Ok(())
                }
                Err(Stop::Failed(error)) => Err(error),
                Ok(()) | Err(Stop::Gap) => Ok(()),
            }
        } else {
            self.follow_and_close(doc, info)
        };
        match self.log.try_clone() {
            Ok(log) => info.history = Some(log),
            Err(error) => return result.and(Err(error.into())),
        }
        result
    }

    /// Writes a file with the same bytes as [`octo::write`](fn@crate::octo::write). It takes
    /// less time after a [`save`](Self::save) that worked: the recorder knows that the log in
    /// `info` ends at the document, so nothing has to go through all pixels to find out.
    ///
    /// It does not record or save anything. Like [`octo::write`](fn@crate::octo::write), it
    /// writes a gap if the log in `info` does not end at the document.
    ///
    /// # Errors
    ///
    /// The errors of [`octo::write`](fn@crate::octo::write).
    ///
    /// ```
    /// use octobit_core::octo::history::{Recorder, Source};
    /// use octobit_core::octo::{self, Info};
    /// use octobit_core::{Document, Place};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let mut info = Info::default();
    /// let mut recorder = Recorder::new(&doc, &info)?;
    /// doc.add_group("body", Place::Top)?;
    /// recorder.record(&mut doc, &info, Source::Script, "")?;
    ///
    /// recorder.save(&mut doc, &mut info)?;
    /// let bytes = recorder.write(&doc, &info)?;
    /// assert_eq!(bytes, octo::write(&doc, &info)?);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn write(&self, doc: &Document, info: &Info) -> Result<Vec<u8>, OctoError> {
        write_within(doc, info, &LIMITS, self.has_saved(doc, info))
    }

    /// Returns whether the log in `info` is the one of this recorder and ends at the document,
    /// as far as the recorder knows without a look at the pixels.
    pub(super) fn has_saved(&self, doc: &Document, info: &Info) -> bool {
        let saved = info.history.as_ref().is_some_and(|log| {
            log.chunks.len() == self.log.chunks.len()
                && log
                    .chunks
                    .iter()
                    .zip(&self.log.chunks)
                    .all(|(a, b)| Arc::ptr_eq(a, b))
        });
        // Every change of a document gives it a state with a new number, and only an undo or a
        // redo brings a number back.
        saved
            && self.closed
            && self.count == 0
            && !doc.is_step_open()
            && self.at == Some(doc.history().state())
            && self
                .names
                .edits_to(doc, info)
                .is_ok_and(|edits| edits.is_empty())
    }

    /// Records what is missing and ends the log at the document.
    fn follow_and_close(&mut self, doc: &mut Document, info: &Info) -> Result<(), OctoError> {
        // With names that no file can hold, a gap would fail too. The log stays where it is,
        // so nothing is lost once the caller has fixed them.
        check_name_lengths(doc, info)?;
        check_names(doc, info)?;
        let followed = self.follow(doc, Some(info), Source::Script, "");
        self.settle(doc, Some(info), followed)?;
        let closed = self.close(doc, info);
        self.settle(doc, Some(info), closed)
    }

    /// Ends the log at the document, with a keyframe if one is due.
    fn close(&mut self, doc: &Document, info: &Info) -> Result<(), Stop> {
        if !self.closed {
            self.put(&Entry::Checkpoint(state_hash(doc, info)?))?;
            self.closed = true;
        }
        self.flush()?;
        if self.work > caps().work || is_due(doc, self.raw) {
            // Nothing may fail after the keyframe is in the log.
            let names = Names::of(doc, info)?;
            match self.log.set_keyframe(doc, info) {
                Ok(()) => self.go_on_at(doc, names),
                // The log is complete without it.
                Err(OctoError::Limit(Limit::History)) => {}
                Err(error) if error.is_out_of_memory() => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Does what is left after the log could not go on step by step.
    fn settle(
        &mut self,
        doc: &Document,
        info: Option<&Info>,
        result: Result<(), Stop>,
    ) -> Result<(), OctoError> {
        match result {
            Ok(()) => return Ok(()),
            Err(Stop::Failed(error)) => return Err(error),
            Err(Stop::Gap | Stop::Full) => {}
        }
        // Until the keyframe is there, the log does not know the document.
        self.at = None;
        let info = &*self.names.or_of(info)?;
        check_names(doc, info)?;
        let names = Names::of(doc, info)?;
        let full = matches!(result, Err(Stop::Full))
            || match self.flush() {
                Err(Stop::Failed(error)) => return Err(error),
                Err(Stop::Gap | Stop::Full) => true,
                Ok(()) => false,
            };
        let restart = full || !self.mark_gap(doc, info)?;
        if restart {
            // Like compaction (spec/octo.md, section 6.4), but nothing is left after the
            // keyframe.
            (self.log.chunks, self.hash) = first_keyframe(doc, info, self.step)?;
            self.pending.bytes.clear();
            self.count = 0;
            self.start = Start::Session;
            // What was in the log is gone now, also if something below fails.
            self.restarts += 1;
        } else if !matches!(self.start, Start::Done) {
            self.start = Start::Session;
        }
        if !restart {
            self.hash = self.log.tail()?.hash;
        }
        self.first_step = self.next_step()?;
        self.go_on_at(doc, names);
        // If this call failed after it marked the gap, the next one replaces it.
        self.gaps += u64::from(!restart);
        Ok(())
    }

    /// Adds a gap with a keyframe, or returns false if the log has no room for them.
    fn mark_gap(&mut self, doc: &Document, info: &Info) -> Result<bool, OctoError> {
        let base = self.log.gap_base()?;
        let chunks = gap(&base, doc, info, Margins::Kept)?;
        let room = self.log.has_room(base.keep, &chunks);
        if room {
            self.log.replace_end(base.keep, chunks)?;
        }
        Ok(room)
    }

    /// Goes on from a keyframe of the document, or from the log of a file that ends at it, with
    /// the names of its info.
    fn go_on_at(&mut self, doc: &Document, names: Names) {
        self.at = Some(doc.history().state());
        self.newest = self.newest.max(doc.history().newest());
        self.names = names;
        self.undo.clear();
        self.redo.clear();
        (self.held, self.raw, self.work) = (0, 0, 0);
        self.closed = true;
    }

    /// Adds entries until the log is at the document, and at the names of `info` if there is
    /// one.
    fn follow(
        &mut self,
        doc: &mut Document,
        info: Option<&Info>,
        source: Source,
        tool: &str,
    ) -> Result<(), Stop> {
        let mut at = self.at.ok_or(Stop::Gap)?;
        if doc.history().offset_of(at).is_none() {
            // The document undid steps and then went another way, so its history does not
            // have the last steps of the log any more.
            // The states are in order. A set of them would take more code in WebAssembly.
            let mut line = memory::list(doc.history().states().count())?;
            line.extend(doc.history().states());
            let known = |step: &Logged| line.binary_search(&step.from).is_ok();
            let steps = self.undo.iter().rev().position(known).ok_or(Stop::Gap)?;
            for _ in 0..=steps {
                self.undo_entry()?;
            }
            at = self.at.ok_or(Stop::Gap)?;
        }
        let offset = doc.history().offset_of(at).ok_or(Stop::Gap)?;
        // A document drops steps above its limit when it redoes one, and with a limit that was
        // lowered after an undo it could not go back to where it was.
        let limit = doc.history_limit();
        doc.set_history_limit(usize::MAX);
        let result = self.catch_up(doc, info, offset, (source, tool));
        doc.set_history_limit(limit);
        result?;
        let Some(info) = info else {
            // An undo brought back the names it had, so there is nothing to compare with.
            return Ok(());
        };
        if self.names.edits_to(doc, info)?.is_empty() {
            return Ok(());
        }
        // Only the info changed, or an undo did not bring back the names it had.
        let at = doc.history().state();
        let step = Collected {
            edits: Vec::new(),
            work: 0,
            removed: Removed::default(),
            limit: None,
        };
        self.step_entry(doc, info, (at, at), step, (source, tool))
    }

    /// Records the steps from the state the log is at to that of the document, which is this
    /// many undos (below 0) or redos away from it.
    fn catch_up(
        &mut self,
        doc: &mut Document,
        info: Option<&Info>,
        offset: isize,
        (source, tool): (Source, &str),
    ) -> Result<(), Stop> {
        // The steps between the log and the document are taken one at a time, oldest first.
        // Each is recorded with the document right after it, so most of the time, with one
        // step or none, the document need not move here.
        let last = match offset < 0 {
            true => Last::Step,
            false => Last::Undo,
        };
        let steps = offset.unsigned_abs();
        // What moving forward again takes is set aside, so a lack of memory cannot leave the
        // document on the way.
        let edits = doc.history().edits(offset > 0, steps);
        let hold = |doc: &Document| -> Result<Option<Room>, DocumentError> {
            let several = steps > 1;
            several.then(|| doc.hold_edits(edits)).transpose()
        };
        let mut held = hold(doc)?;
        for moved in 1..steps {
            if let Err(error) = doc.step_back(last) {
                drop(held);
                (1..moved).for_each(|_| doc.step_forward(last));
                return Err(error.into());
            }
        }
        let mut result = Ok(());
        for left in (0..steps).rev() {
            if result.is_ok() {
                // The names at the steps before the last one are not known. The log keeps
                // those it has until then.
                let info = info.filter(|_| left == 0);
                result = self.hop(doc, info, last, (source, tool));
            }
            if left > 0 {
                drop(held.take());
                doc.step_forward(last);
                if result.is_ok() {
                    match hold(doc) {
                        Ok(room) => held = room,
                        Err(error) => result = Err(error.into()),
                    }
                }
            }
        }
        result
    }

    /// Records the step or the undo that brought the document from the state the log is at
    /// to its current one, with the names of `info`, or with those the log has.
    fn hop(
        &mut self,
        doc: &mut Document,
        info: Option<&Info>,
        last: Last,
        (source, tool): (Source, &str),
    ) -> Result<(), Stop> {
        let from = self.at.ok_or(Stop::Gap)?;
        let to = doc.history().state();
        let undone = self.undo.back();
        if undone.is_some_and(|step| (step.to, step.from) == (from, to)) {
            return self.undo_entry();
        }
        let redone = self.redo.last();
        if redone.is_some_and(|step| (step.from, step.to) == (from, to)) {
            return self.redo_entry();
        }
        let info = &*self.names.or_of(info)?;
        let step = collect(doc, info, last, MAX_IMAGE_PIXELS)?.ok_or(Stop::Gap)?;
        // A step that the log has been at before is made again by a redo.
        let made_by = match matches!(last, Last::Undo) || to <= self.newest {
            true => (Source::Undo, ""),
            false => (source, tool),
        };
        self.step_entry(doc, info, (from, to), step, made_by)
    }

    /// Records a step, with edits for the names of `info` that the log does not have yet.
    fn step_entry(
        &mut self,
        doc: &Document,
        info: &Info,
        (from, to): (u64, u64),
        step: Collected,
        (source, tool): (Source, &str),
    ) -> Result<(), Stop> {
        let Collected {
            mut edits,
            mut work,
            removed,
            limit,
        } = step;
        let mut names = self.names.try_clone()?;
        // `apply` copies the names of an edit, which are those of `info`.
        check_room(texts(info), info.color_names.len())?;
        edits.iter().for_each(|edit| names.apply(edit));
        for edit in names.edits_to(doc, info)? {
            check_room(texts(info), info.color_names.len())?;
            names.apply(&edit);
            memory::push(&mut edits, edit)?;
            work += edit_work(doc.model());
        }
        let layers = doc.model().layers.values();
        let layers = layers.map(|layer| layer.props.name.len()).sum::<usize>();
        if limit.is_some() || work > caps().work || layers + names.len() > MAX_STRINGS {
            return Err(Stop::Gap);
        }
        // Everything that can fail comes before the entry, so the recorder never forgets one
        // that is in the log.
        let renamed = names != self.names;
        room(&[(tool.len(), 1)])?;
        let mut step = Step::new(source, edits);
        step.delay = u32::try_from(self.delay).unwrap_or(u32::MAX);
        tool.clone_into(&mut step.tool);
        let count = step.edits.len() as u64;
        let number = self.next_step()?;
        self.reserve_undo()?;
        let len = self.put(&Entry::Step(step))?;
        self.step = number;
        self.delay = 0;
        for step in self.redo.drain(..) {
            self.held = self.held.saturating_sub(step.redo_cost());
        }
        let names = std::mem::replace(&mut self.names, names);
        let step = Logged {
            from,
            to,
            base: UNDO_OVERHEAD * (count + 1) + len,
            removed,
            work,
            names: renamed.then(|| Box::new(names)),
        };
        self.newest = self.newest.max(to);
        self.done(to, work);
        self.held = self.held.saturating_add(step.undo_cost());
        self.undo.push_back(step);
        self.trim();
        self.flush_if_long()
    }

    fn undo_entry(&mut self) -> Result<(), Stop> {
        if self.undo.is_empty() {
            return Err(Stop::Gap);
        }
        memory::reserve(&mut self.redo, 1)?;
        self.put(&Entry::Undo)?;
        let mut step = self.undo.pop_back().ok_or(Stop::Gap)?;
        self.held = self.held.saturating_sub(step.undo_cost());
        self.held = self.held.saturating_add(step.redo_cost());
        if let Some(names) = &mut step.names {
            std::mem::swap(&mut self.names, names);
        }
        self.done(step.from, step.work);
        self.redo.push(step);
        self.trim();
        self.flush_if_long()
    }

    fn redo_entry(&mut self) -> Result<(), Stop> {
        if self.redo.is_empty() {
            return Err(Stop::Gap);
        }
        self.reserve_undo()?;
        self.put(&Entry::Redo)?;
        let mut step = self.redo.pop().ok_or(Stop::Gap)?;
        self.held = self.held.saturating_sub(step.redo_cost());
        self.held = self.held.saturating_add(step.undo_cost());
        if let Some(names) = &mut step.names {
            std::mem::swap(&mut self.names, names);
        }
        self.done(step.to, step.work);
        self.undo.push_back(step);
        self.trim();
        self.flush_if_long()
    }

    /// Returns the names that the log has.
    #[cfg(test)]
    pub(super) fn known(&self) -> Info {
        self.names.to_info().unwrap()
    }

    /// Returns the bytes that the names on both stacks take.
    #[cfg(test)]
    pub(super) fn names_held(&self) -> usize {
        let names = self
            .undo
            .iter()
            .chain(&self.redo)
            .filter_map(|s| s.names.as_ref());
        let len = |n: &Names| size_of::<Names>() + n.name.len() + n.palette.len() + n.colors.size();
        names.map(|names| len(names)).sum()
    }

    /// Makes room for one more step on the undo stack.
    fn reserve_undo(&mut self) -> Result<(), OutOfMemory> {
        self.undo.try_reserve(1).map_err(|_| OutOfMemory)
    }

    fn done(&mut self, at: u64, work: u64) {
        self.at = Some(at);
        self.work = self.work.saturating_add(work);
        self.closed = false;
    }

    /// Drops the steps that a replay drops.
    fn trim(&mut self) {
        while self.held > caps().undo
            && let Some(step) = self.undo.pop_front()
        {
            self.held = self.held.saturating_sub(step.undo_cost());
        }
    }

    /// Adds an entry to the next segment and returns the length of its body.
    fn put(&mut self, entry: &Entry) -> Result<u64, Stop> {
        self.open()?;
        let len = match self.try_put(entry) {
            Ok(len) => len,
            Err(error) if error.is_out_of_memory() => return Err(error.into()),
            // It may fit a segment of its own.
            Err(_) if self.count > 0 => {
                self.flush()?;
                self.try_put(entry).map_err(Stop::unwritten)?
            }
            Err(_) => return Err(Stop::Gap),
        };
        self.count += 1;
        Ok(len)
    }

    fn try_put(&mut self, entry: &Entry) -> Result<u64, OctoError> {
        let before = self.pending.bytes.len();
        let mut result = entry.write(&mut self.pending);
        if result.is_ok() && self.pending.bytes.len() + SegmentHeader::LEN > caps().segment {
            result = Err(OctoError::Limit(Limit::HistorySegment));
        }
        if let Err(error) = result {
            self.pending.bytes.truncate(before);
            return Err(error);
        }
        // Without the kind and the length.
        Ok((self.pending.bytes.len() - before).saturating_sub(5) as u64)
    }

    /// Writes what comes before the first entry.
    fn open(&mut self) -> Result<(), Stop> {
        let reopened = match &self.start {
            Start::Done => return Ok(()),
            Start::Session => None,
            Start::Reopened(state) => Some(Entry::Reopened(*state)),
            Start::Keyframe(chunks) => {
                let keep = self.log.last_keyframe()?.unwrap_or(self.log.chunks.len());
                if !self.log.has_room(keep, chunks) {
                    return Err(Stop::Full);
                }
                let chunks = memory::copy(chunks)?;
                self.log.replace_end(keep, chunks)?;
                self.hash = self.log.tail()?.hash;
                None
            }
        };
        room(&[(self.session.engine.len() + self.session.software.len(), 1)])?;
        let before = (self.pending.bytes.len(), self.count);
        let closed = reopened.is_some();
        for entry in std::iter::once(Entry::Session(self.session.clone())).chain(reopened) {
            if let Err(error) = self.try_put(&entry) {
                self.pending.bytes.truncate(before.0);
                self.count = before.1;
                return Err(error.into());
            }
            self.count += 1;
        }
        self.start = Start::Done;
        // The entry after these may fail, and a session never ends without a state.
        self.closed = closed;
        Ok(())
    }

    fn flush_if_long(&mut self) -> Result<(), Stop> {
        match self.pending.bytes.len() > caps().flush {
            true => self.flush(),
            false => Ok(()),
        }
    }

    /// Makes a segment of the pending entries.
    fn flush(&mut self) -> Result<(), Stop> {
        if self.count == 0 {
            return Ok(());
        }
        let bytes = &self.pending.bytes;
        let next = self.next_step()?;
        let (chunk, hash) = segment(self.first_step, &self.hash, self.count, bytes)?;
        let raw = chunk.as_chunk().raw_len() as u64;
        let end = self.log.chunks.len();
        if !self.log.has_room(end, std::slice::from_ref(&chunk)) {
            return Err(Stop::Full);
        }
        self.log.replace_end(end, vec![chunk])?;
        self.raw = self.raw.saturating_add(raw);
        self.pending.bytes.clear();
        self.pending.bytes.shrink_to(2 * caps().flush);
        self.count = 0;
        self.hash = hash;
        self.first_step = next;
        Ok(())
    }

    fn next_step(&self) -> Result<u64, OctoError> {
        self.step.checked_add(1).ok_or(malformed(TOO_MANY_STEPS))
    }
}

/// The names of a document and its info together must fit a file, or no keyframe can hold
/// them.
fn check_names(doc: &Document, info: &Info) -> Result<(), OctoError> {
    match names_len(doc.model(), info) > MAX_STRINGS as u64 {
        true => Err(OctoError::Limit(Limit::Strings)),
        false => Ok(()),
    }
}

/// Checks the length of each name in an info. Names past the last color are not written.
fn check_name_lengths(doc: &Document, info: &Info) -> Result<(), OctoError> {
    let colors = written_names(doc.palette().colors().len(), &info.color_names);
    let mut names = colors
        .iter()
        .flatten()
        .chain([&info.name, &info.palette_name]);
    match names.any(|name| name.len() > MAX_NAME) {
        true => Err(OctoError::Limit(Limit::Name)),
        false => Ok(()),
    }
}

/// Returns whether a keyframe is due after this many raw bytes, so that a reader never has to
/// go through much more than the size of the document to get to a step.
fn is_due(doc: &Document, raw: u64) -> bool {
    raw > image_bytes(doc.model()).max(caps().keyframe_distance)
}

/// Returns the work of an edit that looks at no pixels.
fn edit_work(m: &Model) -> u64 {
    let cels = m.layers.values().map(|layer| match &layer.content {
        Content::Pixel(pixels) => pixels.cels.len(),
        Content::Group => 0,
    });
    work_of(m.layers.len(), cels.sum(), None)
}

/// Returns whether every image is as a file stores it, without empty margins and with
/// something to see.
fn is_cropped(m: &Model) -> bool {
    m.layers.values().all(|layer| match &layer.content {
        Content::Pixel(pixels) => {
            let mut images = pixels.images.values();
            images.all(|image| image.content(m.transparent) == Some(image.area_at(0, 0)))
        }
        Content::Group => true,
    })
}
