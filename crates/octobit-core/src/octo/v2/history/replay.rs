//! Replaying a log (spec/octo.md, section 6.5).

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::super::container::{OutChunk, Tag};
use super::super::tag::{HIST, HKEY, HSIG};
use super::super::write::names_len;
use super::super::{Grid, Info, MAX_IMAGE_PIXELS, MAX_LAYERS, MAX_STRINGS, MAX_TOTAL_PIXELS};
use super::entry::{ENTRY_STEP, Edit, Entry, FIRST_SKIPPED_OP, Op, Session, Source, Step};
use super::{
    Cursor, GAP_NOT_ALONE, Hash, HistoryError, HistoryFault, Keyframe, Log, NO_SESSION, NOT_CLOSED,
    SESSION_INSIDE, SESSION_OPEN, SegmentHeader, StateHash, TOO_MANY_STEPS, caps, has_session,
    is_newer, keyframe_hash, keyframe_len, malformed, read_keyframe, split_signatures, state_hash,
};
use crate::document::{
    Changes, Content, Layer, MAX_DEPTH, MAX_DURATION, Model, Pixels, check_canvas_size, position,
};
use crate::history::{self, Buffer};
use crate::image::Area;
use crate::memory::{self, OutOfMemory, list, owned, room};
use crate::octo::{Limit, OctoError};
use crate::{Change, Document, DocumentError, Image, ImageId, LayerId, Palette, PixelFormat, Rect};

/// What a step and each of its edits cost besides their bytes.
pub(super) const UNDO_OVERHEAD: u64 = 64;

/// What a [`Replay`] did in one call of [`advance`](Replay::advance).
///
/// `changes` lists the changed rectangles, as the methods of [`Document`] do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// A session started. The document did not change.
    Session(Session),
    /// A step was applied.
    #[non_exhaustive]
    Step {
        /// The number of the step, from 1.
        number: u64,
        /// Milliseconds since the previous step, 0 without timing.
        delay: u32,
        /// What made the step.
        source: Source,
        /// The tool id, empty when no tool made the step.
        tool: String,
        /// What changed.
        changes: Vec<Change>,
    },
    /// A step was undone.
    #[non_exhaustive]
    Undo {
        /// The number of the step that was undone.
        number: u64,
        /// What changed.
        changes: Vec<Change>,
    },
    /// A step was redone.
    #[non_exhaustive]
    Redo {
        /// The number of the step that was redone.
        number: u64,
        /// What changed.
        changes: Vec<Change>,
    },
    /// A checkpoint.
    #[non_exhaustive]
    Checkpoint {
        /// Whether it was compared with the document, and matched. If not, it holds a state
        /// with fields of a later version of the format.
        checked: bool,
    },
    /// A keyframe, and the replay goes on from it. The picture did not change.
    #[non_exhaustive]
    Keyframe {
        /// Whether it was compared with the document, as for a checkpoint.
        checked: bool,
    },
    /// Something changed the document that is not in the log. The replay goes on with the
    /// document after that change, which may differ in anything, so redraw all of it.
    #[non_exhaustive]
    Gap {
        /// Whether the document was compared with the state that the gap names, as for a
        /// checkpoint.
        checked: bool,
    },
    /// The document was saved and read again. Images lost their empty margins and there is
    /// nothing to undo, but the picture did not change.
    #[non_exhaustive]
    Reopened {
        /// Whether it was compared with the document, as for a checkpoint.
        checked: bool,
    },
    /// A signature, which this version of the library does not check. The document did not
    /// change.
    #[non_exhaustive]
    Signature {
        /// Whether it stands right after a segment, which is the one it signs. A signature
        /// anywhere else signs nothing.
        placed: bool,
    },
}

/// A replay of a history log: a document that moves forward one entry at a time.
///
/// The time and memory of a replay depend on what the log does and not on its length: an
/// undo entry of one byte can bring back a large image. A caller that reads files from
/// others can stop after any entry. A replay holds at most the pixels a file may hold, twice
/// that while it compares its document with a later keyframe, and about 1 GiB for undo and
/// redo. One step can hold 1 Mi edits.
///
/// It shares the stored bytes of the log, so the log can go on or be dropped meanwhile.
///
/// ```
/// use octobit_core::octo::history::{Event, Log};
/// use octobit_core::octo::Info;
/// use octobit_core::{Change, Document, RgbaBuffer, DocumentError, Rect};
///
/// /// Composites frame 0 after everything that changed it, undo and redo included, as a
/// /// timelapse does. So the last one shows the document of the file.
/// fn frames(log: &Log) -> Result<Vec<RgbaBuffer>, Box<dyn std::error::Error>> {
///     let mut frames = Vec::new();
///     let mut replay = log.replay()?;
///     while let Some(event) = replay.advance()? {
///         let changed = match event {
///             Event::Step { changes, .. }
///             | Event::Undo { changes, .. }
///             | Event::Redo { changes, .. } => !changes.is_empty(),
///             Event::Gap { .. } => true,
///             _ => false,
///         };
///         if changed {
///             let doc = replay.document();
///             let canvas = Rect { x: 0, y: 0, width: doc.width(), height: doc.height() };
///             frames.push(doc.composite(0, canvas)?);
///         }
///     }
///     Ok(frames)
/// }
/// # use octobit_core::octo::history::{Recorder, Source};
/// # let mut doc = Document::new(4, 4)?;
/// # let mut info = Info::default();
/// # let mut recorder = Recorder::new(&doc, &info)?;
/// # let ink = doc.add_layer("ink", octobit_core::Place::Top, octobit_core::PixelFormat::Rgba)?;
/// # recorder.record(&mut doc, &info, Source::Script, "")?;
/// # doc.write_rgba(ink, 0, Rect { x: 0, y: 0, width: 1, height: 1 }, &[255; 4], None)?;
/// # recorder.record(&mut doc, &info, Source::Tool, "pencil")?;
/// # doc.undo()?;
/// # recorder.save(&mut doc, &mut info)?;
/// # let last = frames(info.history.as_ref().expect("a log"))?.pop();
/// # assert_eq!(last, Some(doc.composite(0, Rect { x: 0, y: 0, width: 4, height: 4 })?));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct Replay {
    log: Log,
    /// The keyframes and segments of `log`, without the signatures.
    chunks: Vec<Arc<OutChunk>>,
    /// Index of the next chunk.
    next: usize,
    /// How many of `chunks` are before each signature that is still to come.
    signatures: VecDeque<usize>,
    /// The segment being read.
    segment: Option<Reading>,
    /// The number of the segment being read, from 1.
    number: usize,
    /// The number of the last step.
    step: u64,
    /// What the previous hash of the next segment must be, or `None` if the replay started
    /// at a later keyframe and has not read a segment.
    hash: Option<Hash>,
    /// Whether the last entry was a checkpoint, or `None` before the first entry of the log.
    closed: Option<bool>,
    /// Raw bytes of the segments and keyframes read so far.
    raw: u64,
    pub(super) state: State,
    undo: VecDeque<Done>,
    redo: Vec<Done>,
    /// The cost of all steps in `undo` and `redo`.
    pub(super) held: u64,
    /// Whether steps were dropped from `undo`.
    trimmed: bool,
    /// The first state that could not be compared, because it is of a later version.
    newer: Option<HistoryError>,
    failed: Option<HistoryError>,
}

/// The segment a replay is in.
#[derive(Debug, Clone)]
struct Reading {
    payload: Vec<u8>,
    cursor: Cursor,
    /// Whether no entry was read yet.
    first: bool,
}

/// An applied or undone step.
#[derive(Debug, Clone)]
struct Done {
    number: u64,
    /// The inverse of what was applied, in the order it was applied.
    acts: Vec<Act>,
    /// The part of the cost that never changes: the edits and the length of the entry.
    base: u64,
}

/// A change of the state that can be taken back.
#[derive(Debug, Clone)]
enum Act {
    Model(history::Edit),
    /// Swaps the palette name and the color names.
    PaletteNames(String, PackedNames),
    /// Swaps the document name, the pixel shape and the grid.
    Header(String, (u8, u8), Grid),
}

/// Bytes of an [`Act`] without what it points to.
#[cfg(test)]
pub(super) const ACT_SIZE: usize = size_of::<Act>();

/// Color names as undo keeps them. A step costs what its entry holds in the file, where a
/// color without a name takes one byte, so 256 empty slots of 24 bytes would be far more than
/// what was counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PackedNames {
    /// All names, one after the other.
    text: Box<str>,
    /// The length of each name, [`Self::NONE`] for a color without one.
    lens: Box<[u32]>,
}

impl PackedNames {
    /// Longer than any name.
    const NONE: u32 = u32::MAX;

    pub(super) fn pack(names: &[Option<String>]) -> Self {
        let len = |name: &Option<String>| match name {
            // Names of a file have at most 64 KiB.
            Some(name) => u32::try_from(name.len()).unwrap_or(Self::NONE),
            None => Self::NONE,
        };
        Self {
            text: names.iter().flatten().map(String::as_str).collect(),
            lens: names.iter().map(len).collect(),
        }
    }

    pub(super) fn unpack(&self) -> Vec<Option<String>> {
        self.iter().map(|name| name.map(str::to_owned)).collect()
    }

    fn iter(&self) -> impl Iterator<Item = Option<&str>> {
        let mut rest = &*self.text;
        self.lens.iter().map(move |&len| {
            let (name, tail) = rest.split_at_checked(len as usize)?;
            rest = tail;
            Some(name)
        })
    }

    /// Returns whether these are the packed names.
    pub(super) fn holds(&self, names: &[Option<String>]) -> bool {
        self.iter().eq(names.iter().map(Option::as_deref))
    }

    /// Returns the number of colors.
    pub(super) fn colors(&self) -> usize {
        self.lens.len()
    }

    /// Returns the bytes of all names together.
    pub(super) fn text_len(&self) -> usize {
        self.text.len()
    }

    /// Returns the bytes it takes on the heap.
    #[cfg(test)]
    pub(super) fn size(&self) -> usize {
        self.text.len() + size_of_val(&*self.lens)
    }
}

/// The document a log describes, with the part of its info that a log records.
#[derive(Debug, Clone)]
pub(super) struct State {
    doc: Document,
    info: Info,
    /// The work of the last step.
    #[cfg(test)]
    pub(super) last_work: u64,
}

impl Replay {
    /// Starts at the keyframe with this index in the chunks of the log.
    pub(super) fn start(log: &Log, index: usize) -> Result<Self, HistoryError> {
        let begin = |error: OutOfMemory| HistoryError {
            segment: 0,
            step: 0,
            reason: error.into(),
        };
        let (all, signatures) = split_signatures(&log.chunks).map_err(begin)?;
        let log = log.try_clone().map_err(begin)?;
        let skipped = log.chunks.iter().take(index);
        let index = skipped.filter(|chunk| chunk.tag != HSIG).count();
        let (before, chunks) = all.split_at(index.min(all.len()));
        let number = before.iter().filter(|chunk| chunk.tag == HIST).count();
        let fail = |reason: HistoryFault| HistoryError {
            segment: number,
            step: 0,
            reason,
        };
        let len = keyframe_len(chunks).map_err(|error| fail(error.into()))?;
        let parts = chunks.get(..len).unwrap_or_default();
        let keyframe = read_keyframe(parts).map_err(fail)?;
        let hash = match index {
            0 => Some(keyframe_hash(Some(parts)).map_err(|error| fail(error.into()))?),
            _ => None,
        };
        let mut signatures = VecDeque::from(signatures);
        signatures.retain(|&at| at > index || index == 0);
        let session = has_session(before).map_err(|error| fail(error.into()))?;
        let closed = session.then_some(true);
        let mut replay = Self {
            next: index + len,
            signatures,
            segment: None,
            number,
            step: keyframe.step,
            hash,
            closed,
            raw: 0,
            state: State {
                doc: keyframe.doc,
                info: keyframe.info,
                #[cfg(test)]
                last_work: 0,
            },
            undo: VecDeque::new(),
            redo: Vec::new(),
            held: 0,
            trimmed: false,
            newer: None,
            failed: None,
            chunks: Vec::new(),
            log,
        };
        replay.is_known(keyframe.minor);
        let counted = replay.count(parts);
        counted.map_err(|error| fail(error.into()))?;
        replay.chunks = all;
        Ok(replay)
    }

    /// Returns the document as it is after the last entry. It has no undo history.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.state.doc
    }

    /// Returns the info after the last entry. Only the document name, pixel shape, grid,
    /// palette name and color names are recorded in a log; the rest has its default. To
    /// save the document, set those fields in the info of the file instead of replacing it.
    #[must_use]
    pub fn info(&self) -> &Info {
        &self.state.info
    }

    /// Returns the document and the info after the last entry.
    #[must_use]
    pub fn into_parts(self) -> (Document, Info) {
        (self.state.doc, self.state.info)
    }

    /// Returns the number of the last step, 0 before the first one. Undo does not lower it.
    #[must_use]
    pub fn step(&self) -> u64 {
        self.step
    }

    /// Replays the next entry or keyframe and returns what it did, or `None` at the end of
    /// the log.
    ///
    /// # Errors
    ///
    /// Returns a [`HistoryError`] that names the segment and the step if the log cannot be
    /// read, its hash chain is broken, an edit does not fit the document, or a checkpoint or
    /// keyframe does not match. A checkpoint or keyframe with fields of a later version is no
    /// error; the event says that it was not checked. After an error the document stays as it
    /// was after the entry before, and every later call returns the same error.
    ///
    /// Without enough memory the reason is [`OctoError::OutOfMemory`], or
    /// [`OctoError::Document`] for images. If memory does not even suffice to take the failed
    /// step back, the document stays in the middle of it, and [`seek`](Self::seek) gets out.
    pub fn advance(&mut self) -> Result<Option<Event>, HistoryError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let step = self.step;
        self.advance_entry().map_err(|reason| {
            let error = HistoryError {
                segment: self.number,
                // A step that fails was already counted.
                step: self.step,
                reason,
            };
            self.step = step;
            self.failed = Some(error.clone());
            error
        })
    }

    /// Fails unless everything so far was compared, and `doc` and `info` have the state of
    /// the replay.
    pub(super) fn compare(&self, doc: &Document, info: &Info) -> Result<(), HistoryError> {
        if let Some(error) = &self.newer {
            return Err(error.clone());
        }
        let fail = |reason| HistoryError {
            segment: self.number,
            step: self.step,
            reason,
        };
        let document = state_hash(doc, info).map_err(|error| fail(error.into()))?;
        if self.state.hash().map_err(|error| fail(error.into()))? == document {
            Ok(())
        } else {
            Err(fail(HistoryFault::Document))
        }
    }

    /// Goes to the document right after step number `step`: forward or back, from the
    /// newest keyframe before the step if that is shorter. 0 goes to the first keyframe, and
    /// a number after [`Log::last_step`] to the end of the log. If compaction dropped the
    /// step, this goes to the first keyframe, and [`step`](Self::step) tells.
    ///
    /// Undo and redo entries have no number, so what they did after a step shows only with
    /// [`advance`](Self::advance), which goes on from the new place.
    ///
    /// ```
    /// use octobit_core::octo::Info;
    /// use octobit_core::octo::history::{Recorder, Source};
    /// use octobit_core::{Document, Place};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let mut info = Info::default();
    /// let mut recorder = Recorder::new(&doc, &info)?;
    /// for name in ["sky", "hills", "road"] {
    ///     doc.add_group(name, Place::Top)?;
    ///     recorder.record(&mut doc, &info, Source::Script, "")?;
    /// }
    /// recorder.save(&mut doc, &mut info)?;
    ///
    /// let log = info.history.as_ref().expect("saving puts the log there");
    /// let mut replay = log.replay()?;
    /// for step in (0..=log.last_step()?).rev() {
    ///     replay.seek(step)?;
    ///     assert_eq!(replay.document().roots().len() as u64, step);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As [`advance`](Self::advance). After a failed seek, seeking to a step before the
    /// error works again.
    pub fn seek(&mut self, step: u64) -> Result<(), HistoryError> {
        let keyframe = self.log.keyframe_before(step);
        let keyframe = keyframe.map_err(|error| HistoryError {
            segment: self.number,
            step: self.step,
            reason: error.into(),
        })?;
        let before = self.log.chunks.iter().take(keyframe);
        let index = before.filter(|chunk| chunk.tag != HSIG).count();
        // From here on, `advance` gets to the step only if it is still to come.
        if self.failed.is_some() || self.step >= step || self.next < index {
            *self = Self::start(&self.log, keyframe)?;
        }
        while self.step < step && self.advance()?.is_some() {}
        Ok(())
    }

    /// Returns whether this library knows all fields of a state of this minor version, and
    /// keeps the first place where it does not.
    fn is_known(&mut self, minor: u16) -> bool {
        if is_newer(minor) && self.newer.is_none() {
            self.newer = Some(HistoryError {
                segment: self.number,
                step: self.step,
                reason: HistoryFault::NewerVersion(minor),
            });
        }
        !is_newer(minor)
    }

    fn advance_entry(&mut self) -> Result<Option<Event>, HistoryFault> {
        loop {
            if let Some(segment) = &mut self.segment {
                if let Some(entry) = segment.cursor.next(&segment.payload) {
                    let (kind, body) = entry?;
                    if kind == ENTRY_STEP {
                        self.step = self.step.checked_add(1).ok_or(malformed(TOO_MANY_STEPS))?;
                    }
                    let entry = Entry::read(kind, body)?;
                    let len = body.len() as u64;
                    let first = std::mem::replace(&mut segment.first, false);
                    if let Entry::Gap(state) = entry {
                        if !first || segment.cursor.next(&segment.payload).is_some() {
                            return Err(malformed(GAP_NOT_ALONE).into());
                        }
                        return self.gap(state).map(Some);
                    }
                    return self.entry(entry, len, first).map(Some);
                }
                self.segment = None;
            }
            // One between a gap and its keyframe, or between the parts of a keyframe, comes
            // here after them.
            if let Some(at) = self.signatures.pop_front_if(|at| *at <= self.next) {
                let placed = self.tag_before(at) == HIST;
                return Ok(Some(Event::Signature { placed }));
            }
            let Some(chunk) = self.chunks.get(self.next).cloned() else {
                return match self.closed {
                    Some(false) => Err(malformed(NOT_CLOSED).into()),
                    _ => Ok(None),
                };
            };
            let before = self.tag_before(self.next);
            if chunk.tag == HKEY {
                if before == HKEY {
                    return Err(OctoError::ChunkOrder(HKEY).into());
                }
                let keyframe = self.read_keyframe()?;
                let checked = self.is_known(keyframe.minor);
                if checked && keyframe.hash()? != self.state.hash()? {
                    return Err(HistoryFault::Keyframe);
                }
                self.go_on_from(keyframe);
                return Ok(Some(Event::Keyframe { checked }));
            }
            self.next += 1;
            self.count(std::slice::from_ref(&chunk))?;
            self.number += 1;
            let payload = owned(chunk.as_chunk().payload()?)?;
            let header = SegmentHeader::read(&payload)?;
            if self.hash.is_some_and(|hash| hash != header.previous) {
                return Err(HistoryFault::Chain);
            }
            let next = self.step.checked_add(1).ok_or(malformed(TOO_MANY_STEPS))?;
            self.check_step(header.first_step, next)?;
            self.hash = Some(Sha256::digest(&payload).into());
            self.segment = Some(Reading {
                payload,
                cursor: Cursor::new(header),
                first: true,
            });
        }
    }

    /// Returns the type of the chunk before the one with this index.
    fn tag_before(&self, index: usize) -> Tag {
        let before = index.checked_sub(1).and_then(|i| self.chunks.get(i));
        before.map_or(HKEY, |chunk| chunk.tag)
    }

    fn check_step(&self, found: u64, expected: u64) -> Result<(), HistoryFault> {
        if found == expected {
            Ok(())
        } else {
            Err(HistoryFault::StepNumber { found, expected })
        }
    }

    /// Counts the raw bytes of chunks against the limit of a log.
    fn count(&mut self, chunks: &[Arc<OutChunk>]) -> Result<(), OctoError> {
        let lens = chunks.iter().map(|c| c.as_chunk().raw_len() as u64);
        self.raw = lens.fold(self.raw, u64::saturating_add);
        if self.raw > caps().log {
            return Err(OctoError::Limit(Limit::History));
        }
        Ok(())
    }

    /// Reads the keyframe that comes next, which must have the number of the last step.
    fn read_keyframe(&mut self) -> Result<Keyframe, HistoryFault> {
        let chunks = self.chunks.get(self.next..).unwrap_or_default();
        let len = keyframe_len(chunks)?;
        let parts = memory::copy(chunks.get(..len).unwrap_or_default())?;
        self.next += len;
        self.count(&parts)?;
        let keyframe = read_keyframe(&parts)?;
        self.check_step(keyframe.step, self.step)?;
        Ok(keyframe)
    }

    /// Goes on from a keyframe, without anything to undo. Its images may have other empty
    /// margins than those of the replay. It ends a session like a checkpoint.
    fn go_on_from(&mut self, keyframe: Keyframe) {
        let mut state = State {
            doc: keyframe.doc,
            info: keyframe.info,
            #[cfg(test)]
            last_work: 0,
        };
        // Ids that only undone steps used stay used.
        if let Ok(next) = u32::try_from(self.state.doc.next_id())
            && let Some(last) = next.checked_sub(1)
        {
            state.doc.reserve_id(last);
        }
        self.state = state;
        self.forget_steps();
        self.closed = self.closed.map(|_| true);
    }

    /// Drops the undo and the redo stack.
    fn forget_steps(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.held = 0;
        self.trimmed = false;
    }

    /// Makes the document the one that a reader gets from a file with it.
    pub(super) fn reopen(&mut self) -> Result<(), OctoError> {
        self.state.crop()?;
        self.forget_steps();
        Ok(())
    }

    /// Goes on from the keyframe after a gap.
    fn gap(&mut self, state: StateHash) -> Result<Event, HistoryFault> {
        let keyframe = self.read_keyframe()?;
        let checked = self.is_known(state.minor) && self.is_known(keyframe.minor);
        if checked && keyframe.hash()? != state {
            return Err(HistoryFault::Keyframe);
        }
        self.go_on_from(keyframe);
        Ok(Event::Gap { checked })
    }

    /// Does what an entry says. `len` is the length of its body, and `first` says whether
    /// it is the first one of its segment.
    fn entry(&mut self, entry: Entry, len: u64, first: bool) -> Result<Event, HistoryFault> {
        let session = matches!(entry, Entry::Session(_));
        match (session, self.closed) {
            (false, None) => return Err(malformed(NO_SESSION).into()),
            (true, _) if !first => return Err(malformed(SESSION_INSIDE).into()),
            (true, Some(false)) => return Err(malformed(SESSION_OPEN).into()),
            _ => {}
        }
        let checkpoint = matches!(entry, Entry::Checkpoint(_) | Entry::Reopened(_));
        let event = match entry {
            Entry::Session(session) => Event::Session(session),
            Entry::Step(step) => self.apply(step, len)?,
            Entry::Undo => {
                memory::reserve(&mut self.redo, 1)?;
                let done = self.undo.pop_back().ok_or(if self.trimmed {
                    HistoryFault::UndoLimit
                } else {
                    HistoryFault::NothingToUndo
                })?;
                let (redo, changes) = self.reverse(done)?;
                let number = redo.number;
                self.held = self.held.saturating_add(redo.cost());
                self.redo.push(redo);
                self.trim();
                Event::Undo { number, changes }
            }
            Entry::Redo => {
                self.reserve_undo()?;
                let done = self.redo.pop().ok_or(HistoryFault::NothingToRedo)?;
                let (undo, changes) = self.reverse(done)?;
                let number = undo.number;
                self.held = self.held.saturating_add(undo.cost());
                self.undo.push_back(undo);
                self.trim();
                Event::Redo { number, changes }
            }
            Entry::Checkpoint(hash) => {
                let checked = self.is_known(hash.minor);
                if checked && self.state.hash()? != hash {
                    return Err(HistoryFault::Checkpoint);
                }
                Event::Checkpoint { checked }
            }
            Entry::Reopened(hash) => {
                let checked = self.is_known(hash.minor);
                if checked && self.state.hash()? != hash {
                    return Err(HistoryFault::Checkpoint);
                }
                self.reopen()?;
                Event::Reopened { checked }
            }
            // Handled before, since it takes the keyframe after it.
            Entry::Gap(_) => return Err(malformed(GAP_NOT_ALONE).into()),
        };
        self.closed = Some(checkpoint);
        Ok(event)
    }

    /// Makes room for one more step on the undo stack.
    fn reserve_undo(&mut self) -> Result<(), OutOfMemory> {
        self.undo.try_reserve(1).map_err(|_| OutOfMemory)
    }

    fn apply(&mut self, step: Step, len: u64) -> Result<Event, HistoryFault> {
        self.reserve_undo()?;
        let edits = step.edits.len() as u64;
        let mut changes = Changes::default();
        let acts = self.state.apply_step(step.edits, &mut changes)?;
        for done in self.redo.drain(..) {
            self.held = self.held.saturating_sub(done.cost());
        }
        let done = Done {
            number: self.step,
            acts,
            base: UNDO_OVERHEAD
                .saturating_mul(edits.saturating_add(1))
                .saturating_add(len),
        };
        self.held = self.held.saturating_add(done.cost());
        self.undo.push_back(done);
        self.trim();
        Ok(Event::Step {
            number: self.step,
            delay: step.delay,
            source: step.source,
            tool: step.tool,
            changes: changes.into_vec(),
        })
    }

    /// Applies the inverse of a step and returns the inverse of that.
    fn reverse(&mut self, mut done: Done) -> Result<(Done, Vec<Change>), HistoryFault> {
        self.held = self.held.saturating_sub(done.cost());
        let mut changes = Changes::default();
        let acts = std::mem::take(&mut done.acts);
        let acts = self.state.reverse(acts, &mut changes)?;
        Ok((Done { acts, ..done }, changes.into_vec()))
    }

    /// Drops the oldest steps past the limit.
    fn trim(&mut self) {
        while self.held > caps().undo
            && let Some(done) = self.undo.pop_front()
        {
            self.held = self.held.saturating_sub(done.cost());
            self.trimmed = true;
        }
    }
}

impl Done {
    /// What the step counts against the limit of undo data, from what the file says and not from how
    /// this library keeps it, so every reader drops the same steps.
    fn cost(&self) -> u64 {
        let images = self.acts.iter().map(Act::image_bytes);
        images.fold(self.base, u64::saturating_add)
    }
}

impl Act {
    /// Returns the bytes of the images that left the document.
    fn image_bytes(&self) -> u64 {
        match self {
            Self::Model(edit) => edit.image_bytes(),
            _ => 0,
        }
    }
}

fn unknown(id: u32) -> OctoError {
    OctoError::BadReference { chunk: HIST, id }
}

impl State {
    fn hash(&self) -> Result<StateHash, OctoError> {
        state_hash(&self.doc, &self.info)
    }

    /// Crops every image to its visible pixels and drops the cels without one, as a file
    /// stores the document (spec/octo.md, section 7, rule 5).
    fn crop(&mut self) -> Result<(), OctoError> {
        self.check_small(0)?;
        let m = self.doc.model_mut();
        let transparent = m.transparent;
        for layer in m.layers.values_mut() {
            let Content::Pixel(pixels) = &mut layer.content else {
                continue;
            };
            let mut moved = BTreeMap::new();
            pixels.images.retain(|&id, image| {
                let own = image.area_at(0, 0);
                match image.content(transparent) {
                    Some(area) if area == own || image.crop(area) => {
                        moved.insert(id, (area.x, area.y));
                        true
                    }
                    _ => false,
                }
            });
            let cels: Vec<_> = pixels.cels.iter().collect();
            for (frame, mut cel) in cels {
                let Some(&(dx, dy)) = moved.get(&cel.image) else {
                    pixels.cels.set(frame, None);
                    continue;
                };
                if (dx, dy) != (0, 0) {
                    // The image lies inside its old area, which had valid coordinates.
                    (cel.x, cel.y) = position(Area::new(
                        i64::from(cel.x) + dx,
                        i64::from(cel.y) + dy,
                        1,
                        1,
                    ))?;
                    pixels.cels.set(frame, Some(cel));
                }
            }
        }
        Ok(())
    }

    /// Returns the work of an edit, which is about the pixels, layers and cels that a simple
    /// reader looks at (spec/octo.md, section 6.5).
    pub(super) fn work(&self, edit: &Op, added: &Added) -> u64 {
        let m = self.doc.model();
        let mut cels = 0;
        let mut indexed = 0;
        let recolors = match edit {
            // Another palette would not be the active one.
            Op::SetPalette { id, palette, .. } => {
                *id == m.palette_id && palette.colors().len() < m.palette.colors().len()
            }
            Op::SetHeader { transparent, .. } => *transparent != m.transparent,
            _ => false,
        };
        for layer in m.layers.values() {
            let Content::Pixel(pixels) = &layer.content else {
                continue;
            };
            cels += pixels.cels.len();
            if recolors && pixels.format == PixelFormat::Indexed {
                indexed += pixels.images.values().map(pixel_count).sum::<u64>();
            }
        }
        let own = match edit {
            Op::Pixels { rect, .. } => u64::from(rect.width) * u64::from(rect.height),
            Op::AddImage { pixels, .. } => pixel_count(pixels),
            Op::ResizeImage {
                image,
                width,
                height,
                ..
            } => {
                let old = owner(m, *image).ok();
                let old = old.and_then(|(_, pixels)| pixels.images.get(image));
                let new = u64::from(*width) * u64::from(*height);
                old.map_or(0, pixel_count).saturating_add(new)
            }
            _ if recolors => added.pixels + indexed,
            _ => 0,
        };
        let frames = edit.moves_frames().then_some(m.durations.len());
        work_of(m.layers.len(), cels, frames).saturating_add(own)
    }

    /// Checks that memory has room for the small parts of any edit, and for color names of
    /// `names` bytes besides those of the document.
    fn check_small(&self, names: usize) -> Result<(), OutOfMemory> {
        if names > 0 || !self.info.color_names.is_empty() {
            let old = self.info.color_names.iter().flatten().map(String::len);
            // Packed, unpacked and a text that doubles as it fills.
            room(&[(names + old.sum::<usize>(), 8)])?;
        }
        self.doc.check_room(0, 0).map_err(|_| OutOfMemory)
    }

    /// Allocates what an act needs besides small parts, and checks that those fit.
    fn prepare(&self, act: &mut Act) -> Result<(), OctoError> {
        match act {
            Act::Model(edit) => {
                self.check_small(0)?;
                history::prepare(std::slice::from_mut(edit)).map_err(DocumentError::from)?;
            }
            Act::PaletteNames(_, names) => self.check_small(names.text_len())?,
            Act::Header(..) => {}
        }
        Ok(())
    }

    /// Applies acts, last one first, and returns their inverses in the order applied. An
    /// image that grows gets its buffer right before its act, so a step that resizes one
    /// image many times holds one buffer at a time. If memory runs out, what was applied is
    /// taken back.
    fn reverse(&mut self, acts: Vec<Act>, changes: &mut Changes) -> Result<Vec<Act>, OctoError> {
        let mut done = list(acts.len())?;
        for mut act in acts.into_iter().rev() {
            if let Err(error) = self.prepare(&mut act) {
                // The replay stops, and what this frees is what it needs, so a second
                // failure is not worth handling.
                self.take_back(done);
                return Err(error);
            }
            done.push(self.act(act, changes));
        }
        Ok(done)
    }

    /// Takes back acts, as far as memory allows.
    fn take_back(&mut self, acts: Vec<Act>) {
        for mut act in acts.into_iter().rev() {
            if self.prepare(&mut act).is_err() {
                return;
            }
            self.act(act, &mut Changes::default());
        }
    }

    /// Applies an act and returns its inverse.
    fn act(&mut self, act: Act, changes: &mut Changes) -> Act {
        let info = &mut self.info;
        match act {
            Act::Model(edit) => Act::Model(edit.apply(self.doc.model_mut(), changes)),
            Act::PaletteNames(mut name, colors) => {
                std::mem::swap(&mut info.palette_name, &mut name);
                let old = std::mem::replace(&mut info.color_names, colors.unpack());
                Act::PaletteNames(name, PackedNames::pack(&old))
            }
            Act::Header(mut name, shape, grid) => {
                std::mem::swap(&mut info.name, &mut name);
                let old = Act::Header(name, (info.pixel_width, info.pixel_height), info.grid);
                (info.pixel_width, info.pixel_height) = shape;
                info.grid = grid;
                old
            }
        }
    }

    /// Applies the edits of a step and returns their inverses. If one does not fit, the
    /// ones before it are taken back.
    fn apply_step(
        &mut self,
        edits: Vec<Edit>,
        changes: &mut Changes,
    ) -> Result<Vec<Act>, HistoryFault> {
        let mut done = Vec::new();
        let mut added = Added::default();
        let mut renamed = false;
        let mut result = Ok(());
        let mut work = 0u64;
        for Edit(edit) in edits {
            renamed |= matches!(
                edit,
                Op::AddLayer { .. }
                    | Op::SetLayer { .. }
                    | Op::SetPalette { .. }
                    | Op::SetHeader { .. }
            );
            work = work.saturating_add(self.work(&edit, &added));
            let names = match &edit {
                Op::SetPalette { color_names, .. } => {
                    color_names.iter().flatten().map(String::len).sum()
                }
                _ => 0,
            };
            let ready = self.check_small(names).map_err(HistoryFault::from);
            let planned = ready.and_then(|()| self.plan(edit, &mut added));
            result = planned.and_then(|acts| {
                if work > caps().work {
                    return Err(OctoError::Limit(Limit::StepPixels).into());
                }
                memory::reserve(&mut done, acts.len())?;
                done.extend(acts.into_iter().map(|act| self.act(act, changes)));
                Ok(())
            });
            if result.is_err() {
                break;
            }
        }
        #[cfg(test)]
        (self.last_work = work);
        if result.is_ok() && !added.images.is_empty() {
            result = Err(malformed("a step adds an image that no cel shows").into());
        }
        if result.is_ok() && renamed && names_len(self.doc.model(), &self.info) > MAX_STRINGS as u64
        {
            result = Err(OctoError::Limit(Limit::Strings).into());
        }
        if let Err(error) = result {
            self.take_back(done);
            return Err(error);
        }
        done.shrink_to_fit();
        Ok(done)
    }

    /// Checks an edit against the document and returns what to apply. `added` holds the
    /// images the step has added and not yet shown.
    fn plan(&mut self, edit: Op, added: &mut Added) -> Result<Vec<Act>, HistoryFault> {
        use history::Edit as E;
        let m = self.doc.model();
        let edit = match edit {
            // Its op says that it leaves the critical chunks alone.
            Op::Unknown {
                op: FIRST_SKIPPED_OP..,
                ..
            } => return Ok(Vec::new()),
            Op::Unknown { op, .. } => return Err(HistoryFault::UnknownEdit(op)),
            Op::Pixels { image, rect, delta } => {
                let (layer, pixels) = owner(m, image)?;
                let bytes = patched(m, pixels, image, rect, delta)?;
                E::Pixels {
                    layer,
                    image,
                    rect,
                    bytes,
                }
            }
            Op::SetLayer { layer, props } => {
                m.layers.get(&layer).ok_or(unknown(layer.get()))?;
                E::Props { layer, props }
            }
            Op::AddLayer {
                layer,
                parent,
                index,
                format,
                props,
            } => {
                self.new_id(layer.get(), added)?;
                let m = self.doc.model();
                if m.layers.len() >= MAX_LAYERS {
                    return Err(OctoError::Limit(Limit::Layers).into());
                }
                check_place(m, parent, index, 0, 1)?;
                let content = match format {
                    Some(format) => Content::Pixel(Pixels::new(format)),
                    None => Content::Group,
                };
                E::Attach {
                    parent,
                    index,
                    nodes: vec![Layer {
                        id: layer,
                        props,
                        content,
                        parent,
                        children: Vec::new(),
                    }],
                }
            }
            Op::RemoveLayer { layer } => {
                m.layers.get(&layer).ok_or(unknown(layer.get()))?;
                E::Detach { layer }
            }
            Op::MoveLayer {
                layer,
                parent,
                index,
            } => {
                let old = m.layers.get(&layer).ok_or(unknown(layer.get()))?.parent;
                if parent.is_some_and(|parent| m.in_subtree(parent, layer)) {
                    return Err(malformed("a layer moves into its own subtree").into());
                }
                check_place(
                    m,
                    parent,
                    index,
                    usize::from(old == parent),
                    m.height(layer),
                )?;
                E::Move {
                    layer,
                    parent,
                    index,
                }
            }
            Op::InsertFrame { index, duration } => {
                if m.durations.len() >= super::super::MAX_FRAMES {
                    return Err(OctoError::Limit(Limit::Frames).into());
                }
                if index > m.durations.len() {
                    return Err(no_frame(m, index).into());
                }
                check_duration(duration)?;
                E::InsertFrame {
                    index,
                    duration,
                    cels: Vec::new(),
                    key: None,
                }
            }
            Op::RemoveFrame { index } => {
                check_frame(m, index)?;
                if m.durations.len() == 1 {
                    return Err(OctoError::from(DocumentError::LastFrame).into());
                }
                E::RemoveFrame { index }
            }
            Op::MoveFrame { from, to } => {
                check_frame(m, from)?;
                check_frame(m, to)?;
                E::MoveFrame { from, to }
            }
            Op::SetFrameDuration { frame, duration } => {
                check_frame(m, frame)?;
                check_duration(duration)?;
                E::Duration { frame, duration }
            }
            Op::ResizeCanvas {
                width,
                height,
                dx,
                dy,
            } => {
                check_canvas_size(width, height)?;
                let (dx, dy) = (i64::from(dx), i64::from(dy));
                for (_, area) in m.cels() {
                    position(area.offset(dx, dy))?;
                }
                E::Canvas {
                    width,
                    height,
                    dx,
                    dy,
                }
            }
            Op::SetCel { layer, frame, cel } => {
                let image = cel.image;
                let current = m.pixels(layer).ok_or(unknown(layer.get()))?.cels.get(frame);
                check_frame(m, frame)?;
                if current.is_none_or(|current| current.id != cel.id) {
                    self.new_id(cel.id, added)?;
                }
                let m = self.doc.model();
                let pixels = m.pixels(layer).ok_or(unknown(layer.get()))?;
                let new = added.remove(image);
                let shown = match (&new, pixels.images.get(&image)) {
                    (Some(new), _) => new,
                    (None, Some(shown)) => shown,
                    (None, None) if owner(m, image).is_ok() => {
                        return Err(OctoError::Unsupported(
                            "images shared by cels of different layers",
                        )
                        .into());
                    }
                    (None, None) => return Err(unknown(image.get()).into()),
                };
                if shown.format() != pixels.format {
                    return Err(malformed("an image's format differs from its layer's").into());
                }
                position(shown.area_at(i64::from(cel.x), i64::from(cel.y)))?;
                E::SetCel {
                    layer,
                    frame,
                    cel: Some(cel),
                    image: new.map(|new| (image, new)),
                }
            }
            Op::RemoveCel { cel } => {
                let (layer, frame) = find_cel(m, cel).ok_or(unknown(cel))?;
                E::SetCel {
                    layer,
                    frame,
                    cel: None,
                    image: None,
                }
            }
            Op::AddImage { image, pixels } => {
                check_pixels(m, pixels.format(), pixels.bytes())?;
                let more = pixel_count(&pixels);
                self.new_id(image.get(), added)?;
                check_total(self.doc.model(), added, more, 0)?;
                added.insert(image, pixels);
                return Ok(Vec::new());
            }
            Op::ResizeImage {
                image,
                x,
                y,
                width,
                height,
            } => {
                let (layer, pixels) = owner(m, image)?;
                let area = Area::new(
                    i64::from(x),
                    i64::from(y),
                    i64::from(width),
                    i64::from(height),
                );
                let buffer = resized(m, pixels, image, area, added)?;
                E::Resize {
                    layer,
                    image,
                    area,
                    buffer,
                }
            }
            Op::SetPalette {
                id,
                name,
                palette,
                color_names,
            } => {
                if id != m.palette_id {
                    return Err(OctoError::Unsupported("alternate palettes").into());
                }
                // Every pixel is valid now, so only a shorter palette needs a look at them.
                if palette.colors().len() < m.palette.colors().len() {
                    check_indices(m, added, &palette, m.transparent)?;
                }
                let mut acts = vec![Act::PaletteNames(name, PackedNames::pack(&color_names))];
                if palette != m.palette {
                    acts.push(Act::Model(E::Palette { palette }));
                }
                return Ok(acts);
            }
            Op::SetHeader {
                color_mode,
                transparent,
                pixel_width,
                pixel_height,
                grid,
                name,
            } => {
                let mut acts = vec![Act::Header(name, (pixel_width, pixel_height), grid)];
                if transparent != m.transparent {
                    check_indices(m, added, &m.palette, transparent)?;
                    acts.push(Act::Model(E::Transparent { index: transparent }));
                }
                if color_mode != m.color_mode {
                    acts.push(Act::Model(E::ColorMode { format: color_mode }));
                }
                return Ok(acts);
            }
        };
        Ok(vec![Act::Model(edit)])
    }

    /// Checks the id of a new object, not 0, not the largest `u32` and not in use, and
    /// keeps the document from handing it out.
    fn new_id(&mut self, id: u32, added: &Added) -> Result<(), OctoError> {
        let m = self.doc.model();
        let image = ImageId::new(id);
        // Every id in use is below the next id. Most new ids are not, which saves the search.
        let used = u64::from(id) < self.doc.next_id()
            && (id == m.palette_id
                || m.layers.contains_key(&LayerId::new(id))
                || added.images.contains_key(&image)
                || owner(m, image).is_ok()
                || find_cel(m, id).is_some());
        if id == 0 || id == u32::MAX || used {
            return Err(OctoError::InvalidId(id));
        }
        self.doc.reserve_id(id);
        Ok(())
    }
}

/// Returns the work of an edit besides its pixels. `frames` is the number of frames for an edit
/// that inserts, removes or moves one. That renumbers the cels, which takes a reader longer
/// than looking at them, and shifts a list of the frames, which takes less.
pub(super) fn work_of(layers: usize, cels: usize, frames: Option<usize>) -> u64 {
    let cels = cels as u64 * if frames.is_some() { 16 } else { 2 };
    1 + 16 * layers as u64 + cels + frames.unwrap_or(0) as u64 / 16
}

/// The images that a step has added and no cel shows yet.
#[derive(Default)]
pub(super) struct Added {
    images: BTreeMap<ImageId, Image>,
    /// The pixels of all of them. A step can add a million, so nothing counts them again for
    /// every edit.
    pixels: u64,
}

impl Added {
    /// Adds an image, whose id must be new.
    fn insert(&mut self, id: ImageId, image: Image) {
        self.pixels += pixel_count(&image);
        self.images.insert(id, image);
    }

    fn remove(&mut self, id: ImageId) -> Option<Image> {
        let image = self.images.remove(&id)?;
        self.pixels -= pixel_count(&image);
        Some(image)
    }
}

/// Returns the layer that owns an image, with its cels and images.
fn owner(m: &Model, image: ImageId) -> Result<(LayerId, &Pixels), OctoError> {
    m.layers
        .values()
        .find_map(|layer| match &layer.content {
            Content::Pixel(pixels) if pixels.images.contains_key(&image) => {
                Some((layer.id, pixels))
            }
            _ => None,
        })
        .ok_or(unknown(image.get()))
}

/// Returns the layer and the frame of a cel.
fn find_cel(m: &Model, id: u32) -> Option<(LayerId, usize)> {
    m.layers.values().find_map(|layer| {
        let Content::Pixel(pixels) = &layer.content else {
            return None;
        };
        let (frame, _) = pixels.cels.iter().find(|(_, cel)| cel.id == id)?;
        Some((layer.id, frame))
    })
}

fn no_frame(m: &Model, frame: usize) -> OctoError {
    let count = m.durations.len();
    DocumentError::FrameOutOfRange { frame, count }.into()
}

fn check_frame(m: &Model, frame: usize) -> Result<(), OctoError> {
    if frame < m.durations.len() {
        Ok(())
    } else {
        Err(no_frame(m, frame))
    }
}

fn check_duration(duration: u32) -> Result<(), OctoError> {
    if (1..=MAX_DURATION).contains(&duration) {
        Ok(())
    } else {
        Err(DocumentError::InvalidDuration(duration).into())
    }
}

/// Checks that a subtree of `height` levels fits into the list of `parent` at `index`.
/// `own` is 1 if the subtree is in that list now, since the index counts without it.
fn check_place(
    m: &Model,
    parent: Option<LayerId>,
    index: usize,
    own: usize,
    height: usize,
) -> Result<(), OctoError> {
    let list = m.list(parent);
    let len = list.ok_or(unknown(parent.map_or(0, LayerId::get)))?.len();
    if index.saturating_add(own) > len {
        return Err(malformed("a layer index is outside its list"));
    }
    if m.depth(parent) + height > MAX_DEPTH {
        return Err(OctoError::TooDeep);
    }
    Ok(())
}

/// Checks that every indexed pixel, those of images that no cel shows yet included, is in
/// the palette.
fn check_indices(
    m: &Model,
    added: &Added,
    palette: &Palette,
    transparent: Option<u8>,
) -> Result<(), OctoError> {
    let colors = palette.colors().len();
    let bad = |&index: &u8| usize::from(index) >= colors && Some(index) != transparent;
    let added = added
        .images
        .values()
        .filter(|i| i.format() == PixelFormat::Indexed);
    let added = added.flat_map(Image::bytes).copied().find(bad);
    match m.first_invalid_index(colors, transparent).or(added) {
        Some(index) => Err(DocumentError::IndexOutOfPalette { index, colors }.into()),
        None => Ok(()),
    }
}

/// Checks that indexed pixels are in the palette, and that RGBA pixels with alpha 0 have no
/// color.
fn check_pixels(m: &Model, format: PixelFormat, bytes: &[u8]) -> Result<(), OctoError> {
    match format {
        PixelFormat::Indexed => {
            let colors = m.palette.colors().len();
            let bad = |&&index: &&u8| usize::from(index) >= colors && Some(index) != m.transparent;
            match bytes.iter().find(bad) {
                Some(&index) => Err(DocumentError::IndexOutOfPalette { index, colors }.into()),
                None => Ok(()),
            }
        }
        PixelFormat::Rgba => {
            let hidden = |pixel: &[u8; 4]| pixel[3] == 0 && *pixel != [0; 4];
            if bytes.as_chunks::<4>().0.iter().any(hidden) {
                return Err(malformed("a pixel with alpha 0 has a color"));
            }
            Ok(())
        }
    }
}

/// Returns the new pixels of `rect` in an image.
fn patched(
    m: &Model,
    pixels: &Pixels,
    image: ImageId,
    rect: Rect,
    mut delta: Vec<u8>,
) -> Result<Vec<u8>, OctoError> {
    let target = pixels.images.get(&image).ok_or(unknown(image.get()))?;
    let own = target.area_at(0, 0);
    let bpp = target.format().bytes_per_pixel();
    if !own.contains_rect(rect) {
        return Err(malformed("a pixel edit reaches outside its image"));
    }
    // The rectangle lies inside an image, whose bytes fit in memory.
    let len = rect.width as usize * rect.height as usize * bpp;
    if delta.len() < len {
        return Err(malformed("a pixel edit is shorter than its rectangle"));
    }
    delta.truncate(len);
    let area = Area::from_rect(rect);
    crate::image::for_overlap(
        &mut delta,
        area,
        bpp,
        target.bytes(),
        own,
        bpp,
        |new, old| {
            for (new, old) in new.iter_mut().zip(old) {
                *new ^= old;
            }
        },
    );
    check_pixels(m, target.format(), &delta)?;
    Ok(delta)
}

/// Checks that an image can be resized to `area` in its own coordinates and returns the
/// buffer for it.
fn resized(
    m: &Model,
    pixels: &Pixels,
    image: ImageId,
    area: Area,
    added: &Added,
) -> Result<Buffer, OctoError> {
    let old = pixels.images.get(&image).ok_or(unknown(image.get()))?;
    if area.is_empty() {
        return Err(malformed("an image is empty"));
    }
    // Both sides fit in `u32`, so the product fits.
    let count = area.width as u64 * area.height as u64;
    if count > MAX_IMAGE_PIXELS {
        return Err(OctoError::Limit(Limit::ImagePixels));
    }
    check_total(m, added, count, pixel_count(old))?;
    for (_, cel) in pixels.showing(image) {
        position(area.offset(i64::from(cel.x), i64::from(cel.y)))?;
    }
    let own = old.area_at(0, 0);
    // What is cut off must be what growing back fills in, or undo could not restore it.
    if !area.contains(own)
        && let Some(content) = old.content(Some(m.empty_byte()))
        && !area.contains(content)
    {
        return Err(malformed(
            "an image resize cuts off pixels that are not empty",
        ));
    }
    if own.contains(area) {
        return Ok(Buffer::Crop);
    }
    let (width, height) = area.size().map_err(DocumentError::from)?;
    let blank = Image::filled(old.format(), width, height, 0).map_err(DocumentError::from)?;
    Ok(Buffer::Blank(blank))
}

#[cfg(test)]
thread_local! {
    /// How many images were counted, to test that a step does not count them again and again.
    pub(super) static IMAGES_COUNTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn pixel_count(image: &Image) -> u64 {
    #[cfg(test)]
    IMAGES_COUNTED.set(IMAGES_COUNTED.get() + 1);
    u64::from(image.width()) * u64::from(image.height())
}

/// Checks that the images stay within the limit of a file with `more` pixels added and
/// `less` taken away.
fn check_total(m: &Model, added: &Added, more: u64, less: u64) -> Result<(), OctoError> {
    let shown = m.layers.values().flat_map(|layer| match &layer.content {
        Content::Pixel(pixels) => Some(pixels.images.values()),
        Content::Group => None,
    });
    // Each image has at most 64 Mi pixels, so the sum fits.
    let total = shown.flatten().map(pixel_count).sum::<u64>() + added.pixels;
    if total.saturating_add(more).saturating_sub(less) > MAX_TOTAL_PIXELS {
        return Err(OctoError::Limit(Limit::TotalPixels));
    }
    Ok(())
}
