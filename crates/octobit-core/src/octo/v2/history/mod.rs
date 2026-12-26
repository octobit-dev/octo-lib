//! The history log of a version 2 file: how the document was made, step by step
//! (spec/octo.md, section 6).
//!
//! A [`Log`] starts with a keyframe, the whole document at step 0, and goes on in segments
//! of [`Entry`]s: sessions, steps, undo, redo, checkpoints, gaps, and entries that say that
//! the document was reopened. A [`Step`] lists its [`Edit`]s, which hold results and not
//! algorithm calls, so a log replays to the same document on every version of the library.
//! [`octo::read`](crate::octo::read) puts the log of a file into [`Info::history`], and
//! [`octo::write`](fn@crate::octo::write) puts it back.
//!
//! [`Log::verify`] checks a log against its document. [`Log::replay`] goes through it entry
//! by entry and reports the changed rectangles, for example for a timelapse.
//!
//! Reading a file never fails because of its log. The chunks are kept as stored and first
//! looked at by the methods here, which return a [`HistoryError`] with the segment and step
//! where they stopped.
//!
//! [`Recorder`] writes the log. It sits next to the document that the user edits, with its
//! undo, and is told after each action.

mod collect;
mod entry;
mod error;
#[cfg(test)]
mod random;
mod recorder;
mod replay;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::sync::Arc;

use sha2::{Digest, Sha256};

pub use entry::{Edit, Entry, Session, Source, Step};
pub use error::{HistoryError, HistoryFault};
pub use recorder::{Recorder, Status};
pub use replay::{Event, Replay};

use self::entry::{ENTRY_CHECKPOINT, ENTRY_GAP, ENTRY_REOPENED, ENTRY_STEP, FIRST_NOTE};
use super::container::{
    CHUNK_OVERHEAD, Deflater, Fields, MAX_RAW, MINOR, Out, OutChunk, Tag, append_stored, parts_len,
    raw_len,
};
use super::read::NestedReader;
use super::tag::{HIST, HKEY, HSIG, OEND};
use super::write::{self, Margins, Sink, critical_chunks};
use super::{Info, LIMITS, MAX_LOG_CHUNKS};
use crate::document::{Content, Model};
use crate::memory::{self, OutOfMemory, list, owned, push, room};
use crate::octo::{Limit, OctoError};
use crate::{Document, DocumentError};

/// The limits of a log (spec/octo.md, sections 6.5 and 8), and when a recorder starts another
/// chunk.
#[derive(Debug, Clone, Copy)]
struct Caps {
    /// Longest raw payload of a segment, 256 MiB like any chunk.
    segment: usize,
    /// Longest raw payload of all segments and keyframes together, 4 GiB: more than three
    /// keyframes of the largest document.
    log: u64,
    /// Most chunks of a log.
    chunks: usize,
    /// Most that the steps a replay keeps for undo and redo may cost together, 1 GiB.
    undo: u64,
    /// Most work of one step.
    work: u64,
    /// Entries are compressed into a segment once they pass 256 KiB. The last step waits for
    /// that, about 5 ms in WebAssembly. Compared with 1 MiB, files grow by about 1% in drawing
    /// sessions and by up to 25% with large flat areas.
    flush: usize,
    /// A log gets no new keyframe before this many raw bytes after the last one.
    keyframe_distance: u64,
}

const CAPS: Caps = Caps {
    segment: MAX_RAW,
    log: 4 << 30,
    chunks: MAX_LOG_CHUNKS,
    undo: 1 << 30,
    work: 1 << 29,
    flush: 256 << 10,
    keyframe_distance: 1 << 20,
};

#[cfg(not(test))]
fn caps() -> Caps {
    CAPS
}

#[cfg(test)]
thread_local! {
    /// Lower caps, to reach them with small documents.
    static TEST_CAPS: std::cell::Cell<Caps> = const { std::cell::Cell::new(CAPS) };
}

#[cfg(test)]
fn caps() -> Caps {
    TEST_CAPS.get()
}

/// Lower caps until the end of a test.
#[cfg(test)]
struct LowCaps;

#[cfg(test)]
impl LowCaps {
    #[must_use]
    fn set(caps: Caps) -> Self {
        TEST_CAPS.set(caps);
        Self
    }
}

#[cfg(test)]
impl Drop for LowCaps {
    fn drop(&mut self) {
        TEST_CAPS.set(CAPS);
    }
}

/// A keyframe goes on in another chunk before its payload passes 16 MiB, unless one chunk
/// inside it is longer.
const KEYFRAME_PART: usize = 16 << 20;
/// Segment flag bit 0: compaction merged steps in the segment.
const FLAG_COMPACTED: u32 = 1;
/// Keyframe flag bit 0: the keyframe goes on in the next chunk.
const FLAG_MORE: u16 = 1;

type Hash = [u8; 32];

/// The stored chunks of a log that a file keeps, and new ones after them.
type FileLog<'a> = (&'a [Arc<OutChunk>], Vec<Arc<OutChunk>>);

/// Returns whether an entry of this kind holds the state of the document after it, so a
/// session may end there.
fn is_state(kind: u8) -> bool {
    matches!(kind, ENTRY_CHECKPOINT | ENTRY_REOPENED)
}

/// Whether the error is about something that this version does not support, and not about
/// damage.
fn is_unsupported(error: &OctoError) -> bool {
    matches!(
        error,
        OctoError::Unsupported(_) | OctoError::UnsupportedValue { .. }
    )
}

/// Returns whether a state of this minor version may have fields this library does not know.
fn is_newer(minor: u16) -> bool {
    minor > MINOR
}

/// Turns an error into `None`, unless memory ran out, which says nothing about the log.
fn readable<T, E: Into<HistoryFault>>(result: Result<T, E>) -> Result<Option<T>, OctoError> {
    match result.map_err(Into::into) {
        Ok(value) => Ok(Some(value)),
        Err(HistoryFault::Invalid(error)) if error.is_out_of_memory() => Err(error),
        Err(_) => Ok(None),
    }
}

/// Shares a new chunk.
fn shared(chunk: OutChunk) -> Result<Arc<OutChunk>, OutOfMemory> {
    // For the chunk itself. Its payload is allocated.
    room(&[])?;
    Ok(Arc::new(chunk))
}

/// The history log of a document: its keyframes, segments and signatures as the file stores
/// them.
///
/// A log read from a file may be broken in any way; see the [module documentation](self).
/// Signatures are kept in place and not checked. A clone shares the stored bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Log {
    /// `hKEY`, `hIST` and `hSIG` chunks in file order.
    chunks: Vec<Arc<OutChunk>>,
}

impl Log {
    pub(super) fn empty() -> Self {
        Self { chunks: Vec::new() }
    }

    pub(super) fn push_stored(&mut self, chunk: OutChunk) -> Result<(), OutOfMemory> {
        push(&mut self.chunks, shared(chunk)?)
    }

    /// Clones the log, which shares the chunks.
    fn try_clone(&self) -> Result<Self, OutOfMemory> {
        let chunks = memory::copy(&self.chunks)?;
        Ok(Self { chunks })
    }

    /// Starts a log at a document. The first step is then made on this document. Returns the log
    /// with the hash that its first segment has.
    fn new(doc: &Document, info: &Info) -> Result<(Self, Hash), OctoError> {
        let (chunks, hash) = first_keyframe(doc, info, 0)?;
        Ok((Self { chunks }, hash))
    }

    /// Adds a segment with these entries, to build logs that a recorder would not write. The
    /// entries are not checked but for the places of sessions and gaps.
    #[cfg(test)]
    fn append(&mut self, entries: &[Entry]) -> Result<(), OctoError> {
        if entries.is_empty() {
            return Ok(());
        }
        let tail = self.tail()?;
        let session = |entry: &Entry| matches!(entry, Entry::Session(_));
        if entries.iter().skip(1).any(session) {
            return Err(malformed(SESSION_INSIDE));
        }
        if entries.iter().any(|entry| matches!(entry, Entry::Gap(_))) {
            return Err(malformed(GAP_WITHOUT_KEYFRAME));
        }
        match (entries.first().is_some_and(session), tail.closed) {
            (false, None) => return Err(malformed(NO_SESSION)),
            (true, Some(false)) => return Err(malformed(SESSION_OPEN)),
            _ => {}
        }
        let first = tail.step.checked_add(1).ok_or(malformed(TOO_MANY_STEPS))?;
        let mut out = Out::default();
        for entry in entries {
            entry.write(&mut out)?;
            if out.bytes.len() + SegmentHeader::LEN > caps().segment {
                return Err(OctoError::Limit(Limit::HistorySegment));
            }
        }
        let (chunk, _) = segment(first, &tail.hash, entries.len(), &out.bytes)?;
        self.replace_end(self.chunks.len(), vec![chunk])
    }

    /// Adds a keyframe, or replaces the one at the end.
    fn set_keyframe(&mut self, doc: &Document, info: &Info) -> Result<(), OctoError> {
        let at = self.last_keyframe()?;
        let step = match at {
            Some(at) => self.keyframe_header(at)?.step,
            None => self.tail()?.step,
        };
        let chunks = keyframe(doc, info, step, Margins::Kept, KEYFRAME_PART)?;
        self.replace_end(at.unwrap_or(self.chunks.len()), chunks)
    }

    /// Replaces the chunks from `keep` on, if the log stays within its limit. On an error the
    /// log is as before.
    fn replace_end(&mut self, keep: usize, chunks: Vec<Arc<OutChunk>>) -> Result<(), OctoError> {
        if !self.has_room(keep, &chunks) {
            return Err(OctoError::Limit(Limit::History));
        }
        memory::reserve(&mut self.chunks, chunks.len())?;
        self.chunks.truncate(keep);
        self.chunks.extend(chunks);
        Ok(())
    }

    /// Returns whether the first `keep` chunks and `chunks` fit the limit of a log.
    fn has_room(&self, keep: usize, chunks: &[Arc<OutChunk>]) -> bool {
        let all = self.chunks.iter().take(keep).chain(chunks);
        if keep.saturating_add(chunks.len()) > caps().chunks {
            return false;
        }
        // At most 1 Mi chunks of a `u32` length each, so the sum fits.
        let lens = all.filter(|chunk| chunk.tag != HSIG);
        lens.map(|c| c.as_chunk().raw_len() as u64).sum::<u64>() <= caps().log
    }

    /// Returns whether the lengths of the chunks are ones that a writer can store. A log that
    /// claims more was damaged, and nothing can say what belongs in it.
    fn has_valid_lengths(&self) -> bool {
        let mut chunks = self.chunks.iter();
        chunks.all(|chunk| chunk.as_chunk().raw_len() <= MAX_RAW)
            && self.has_room(self.chunks.len(), &[])
    }

    /// Returns what a file with this document stores of the log: all of it, and a gap with
    /// a keyframe if the log does not end at the document. A log whose end cannot be read or
    /// that claims impossible lengths is stored as it is. A sound log without room for the
    /// gap loses its start, as compaction does (spec/octo.md, section 6.4).
    ///
    /// `ends` is whether the caller knows that the log ends at the document. Then nothing is
    /// hashed.
    pub(super) fn for_file(
        &self,
        doc: &Document,
        info: &Info,
        ends: bool,
    ) -> Result<FileLog<'_>, OctoError> {
        let as_it_is = Ok((&self.chunks[..], Vec::new()));
        if !self.has_valid_lengths() {
            return as_it_is;
        }
        // A reader counts the chunks of the log together with the unknown ones.
        let most = caps().chunks.saturating_sub(info.unknown_chunks.len());
        if ends && self.chunks.len() <= most {
            return as_it_is;
        }
        let Some(end) = readable(self.end_state())? else {
            return as_it_is;
        };
        if end == Some(state_hash(doc, info)?) && self.chunks.len() <= most {
            return as_it_is;
        }
        let Some(base) = readable(self.gap_base())? else {
            return as_it_is;
        };
        let mut chunks = gap(&base, doc, info, Margins::Cropped)?;
        if !self.has_room(base.keep, &chunks) || base.keep + chunks.len() > most {
            // Without the gap entry only the keyframe is left, which starts a log.
            chunks.remove(0);
            return Ok((&[], chunks));
        }
        let kept = self.chunks.get(..base.keep).unwrap_or_default();
        Ok((kept, chunks))
    }

    /// Returns whether the log ends at this document: whether its last entry is a
    /// checkpoint of the document, or it ends with a keyframe of it. If not, something changed
    /// the document without recording it, and [`octo::write`](fn@crate::octo::write) and
    /// [`Recorder`] mark a gap. A log without room for one starts over at the document.
    ///
    /// This looks only at the end of the log; [`verify`](Self::verify) checks all of it. A
    /// log whose end is broken does not end at any document.
    ///
    /// The document name, pixel shape, grid, palette name and color names of `info` are
    /// part of the state. The metadata and the editor state are not.
    ///
    /// # Errors
    ///
    /// Returns [`OctoError::Limit`] for a document beyond the limits of the format, and
    /// [`OctoError::OutOfMemory`], or [`OctoError::Document`] for images, if memory runs out.
    pub fn ends_at(&self, doc: &Document, info: &Info) -> Result<bool, OctoError> {
        let state = state_hash(doc, info)?;
        Ok(readable(self.end_state())?.flatten() == Some(state))
    }

    /// Returns what the log ends with, or `None` for a log without a keyframe. Signatures
    /// and entries that never change the document do not count.
    fn end(&self) -> Result<Option<End>, OctoError> {
        for (at, chunk) in self.chunks.iter().enumerate().rev() {
            match chunk.tag {
                HKEY => return Ok(Some(End::Keyframe(self.keyframe_start(at)?))),
                HIST => {
                    let payload = chunk.as_chunk().payload()?;
                    let mut cursor = Cursor::new(SegmentHeader::read(&payload)?);
                    let mut last = None;
                    while let Some(entry) = cursor.next(&payload) {
                        last = Some(entry?);
                    }
                    if let Some((kind, body)) = last {
                        let state = is_state(kind)
                            .then(|| StateHash::read(&mut Fields::new(HIST, body)).ok());
                        return Ok(Some(End::Entry(kind, state.flatten())));
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// Returns the state that the log ends at, or `None` if its end does not tell or holds
    /// something that this version does not know or support. Fails if the last segment or the keyframe after it cannot be read, so
    /// nothing can go on from there.
    fn end_state(&self) -> Result<Option<StateHash>, OctoError> {
        let at = match self.end()? {
            Some(End::Keyframe(at)) => at,
            Some(End::Entry(_, state)) => return Ok(state),
            None => return Ok(None),
        };
        let (chunks, _) = split_signatures(self.chunks.get(at..).unwrap_or_default())?;
        match read_keyframe(&chunks) {
            Ok(keyframe) if is_newer(keyframe.minor) => Ok(None),
            Ok(keyframe) => keyframe.hash().map(Some),
            Err(HistoryFault::Invalid(error)) if !is_unsupported(&error) => Err(error),
            // Something in it is of a later version or not supported, such as palette ramps.
            // That is no damage if its parts are whole.
            Err(_) => {
                keyframe_hash(chunks.get(..keyframe_len(&chunks)?))?;
                Ok(None)
            }
        }
    }

    /// Returns the raw length of the segments after the last keyframe.
    fn raw_after_keyframe(&self) -> u64 {
        let chunks = self.chunks.iter().rev();
        let after = chunks.take_while(|chunk| chunk.tag != HKEY);
        let segments = after.filter(|chunk| chunk.tag == HIST);
        segments.map(|c| c.as_chunk().raw_len() as u64).sum()
    }

    /// Returns the segments in order, to look at entries without replaying them.
    ///
    /// ```
    /// use octobit_core::octo::Info;
    /// use octobit_core::octo::history::{Entry, Recorder, Source};
    /// use octobit_core::{Document, Place};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let mut info = Info::default();
    /// let mut recorder = Recorder::new(&doc, &info)?;
    /// doc.add_group("pasted", Place::Top)?;
    /// recorder.record(&mut doc, &info, Source::Import, "")?;
    /// recorder.save(&mut doc, &mut info)?;
    ///
    /// let log = info.history.as_ref().expect("saving puts the log there");
    /// let mut imported = 0;
    /// for segment in log.segments() {
    ///     for entry in segment?.entries() {
    ///         if let Entry::Step(step) = entry? {
    ///             imported += usize::from(step.source == Source::Import);
    ///         }
    ///     }
    /// }
    /// assert_eq!(imported, 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn segments(&self) -> impl Iterator<Item = Result<Segment, HistoryError>> + '_ {
        let segments = self.chunks.iter().filter(|chunk| chunk.tag == HIST);
        segments.enumerate().map(|(i, chunk)| {
            let error = |error: OctoError| HistoryError {
                segment: i + 1,
                step: 0,
                reason: error.into(),
            };
            let payload = chunk.as_chunk().payload().map_err(error)?;
            let payload = owned(payload).map_err(|e| error(e.into()))?;
            let header = SegmentHeader::read(&payload).map_err(error)?;
            Ok(Segment {
                number: i + 1,
                header,
                payload,
            })
        })
    }

    /// Starts a replay at the first keyframe. It checks the hash chain, the step numbers,
    /// every checkpoint and every later keyframe on the way.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryFault::Invalid`] if the log does not start with a keyframe or it
    /// cannot be read, and [`HistoryFault::NewerVersion`] for one of a later version.
    pub fn replay(&self) -> Result<Replay, HistoryError> {
        Replay::start(self, 0)
    }

    /// Returns the number of the last step, 0 before the first one. Steps count from 1, and
    /// an undo does not lower the number.
    ///
    /// # Errors
    ///
    /// Returns an [`OctoError`] if the end of the log is broken.
    pub fn last_step(&self) -> Result<u64, OctoError> {
        self.tail().map(|tail| tail.step)
    }

    /// Checks the whole log against its document: the hash chain is complete, in order and
    /// starts at the first keyframe, every entry replays, and every checkpoint, every
    /// keyframe and the document match the replay. A log with gaps passes; a replay reports
    /// them as [`Event::Gap`].
    ///
    /// This is a consistency check. It does not show who made the document or how
    /// (spec/octo.md, section 6.7): anyone can write a log that passes.
    ///
    /// # Errors
    ///
    /// Returns the first [`HistoryError`]. [`HistoryFault::NewerVersion`] means that the log
    /// replays and that a part of it could not be compared, and
    /// [`HistoryFault::Document`] that it is sound and belongs to another document.
    pub fn verify(&self, doc: &Document, info: &Info) -> Result<(), HistoryError> {
        let mut replay = self.replay()?;
        while replay.advance()?.is_some() {}
        replay.compare(doc, info)
    }

    /// Returns the index of the newest keyframe with a step below `step`, or 0. The only error
    /// is that memory ran out.
    fn keyframe_before(&self, step: u64) -> Result<usize, OctoError> {
        let mut found = 0;
        // Whether the last chunk was a part that another one follows.
        let mut more = false;
        let chunks = self.chunks.iter().enumerate();
        for (at, chunk) in chunks.filter(|(_, chunk)| chunk.tag != HSIG) {
            let header = match chunk.tag {
                HKEY => readable(KeyframeHeader::read(chunk))?,
                _ => None,
            };
            if !more && header.is_some_and(|header| header.step < step) {
                found = at;
            }
            more = header.is_some_and(|header| header.more);
        }
        Ok(found)
    }

    fn keyframe_header(&self, at: usize) -> Result<KeyframeHeader, OctoError> {
        let chunk = self.chunks.get(at).ok_or(OctoError::ChunkOrder(HKEY))?;
        KeyframeHeader::read(chunk)
    }

    /// Returns the index of the first chunk of the keyframe that ends the log, if one does.
    /// The only error is that memory ran out.
    fn last_keyframe(&self) -> Result<Option<usize>, OctoError> {
        let mut chunks = self.chunks.iter().enumerate().rev();
        match chunks.find(|(_, chunk)| chunk.tag != HSIG) {
            Some((at, chunk)) if chunk.tag == HKEY => self.keyframe_start(at).map(Some),
            _ => Ok(None),
        }
    }

    /// Returns the index of the first part of the keyframe whose last part has the index
    /// `last`. Signatures between the parts do not count. The only error is that memory ran
    /// out.
    fn keyframe_start(&self, last: usize) -> Result<usize, OctoError> {
        let mut start = last;
        let before = self.chunks.iter().enumerate().take(last).rev();
        for (at, chunk) in before.filter(|(_, chunk)| chunk.tag != HSIG) {
            let more = chunk.tag == HKEY
                && readable(KeyframeHeader::read(chunk))?.is_some_and(|header| header.more);
            if !more {
                break;
            }
            start = at;
        }
        Ok(start)
    }

    /// Reads what the next segment or keyframe goes on from.
    fn tail(&self) -> Result<Tail, OctoError> {
        let Some(at) = self.chunks.iter().rposition(|chunk| chunk.tag == HIST) else {
            let (chunks, _) = split_signatures(&self.chunks)?;
            let hash = keyframe_hash(chunks.get(..keyframe_len(&chunks)?))?;
            let first = chunks.first().ok_or(OctoError::ChunkOrder(HKEY))?;
            let step = KeyframeHeader::read(first)?.step;
            return Ok(Tail {
                step,
                hash,
                closed: None,
            });
        };
        let after = self.chunks.get(at + 1..).unwrap_or_default();
        let keyframe = after.iter().any(|chunk| chunk.tag == HKEY);
        let payload = self.segment_payload(at)?;
        let header = SegmentHeader::read(&payload)?;
        let mut cursor = Cursor::new(header);
        let mut step = header.first_step.saturating_sub(1);
        let mut last = None;
        while let Some(entry) = cursor.next(&payload) {
            let (kind, _) = entry?;
            last = Some(kind);
            step = step.saturating_add(u64::from(kind == ENTRY_STEP));
        }
        if last.is_none()
            && !keyframe
            && let Some(End::Entry(kind, _)) = self.end()?
        {
            last = Some(kind);
        }
        // Without an entry, the log ends with a keyframe.
        let last = last.unwrap_or(ENTRY_CHECKPOINT);
        if last == ENTRY_GAP && !keyframe {
            return Err(OctoError::ChunkOrder(HKEY));
        }
        Ok(Tail {
            step,
            hash: Sha256::digest(&payload).into(),
            closed: has_session(&self.chunks)?.then_some(keyframe || is_state(last)),
        })
    }

    fn segment_payload(&self, at: usize) -> Result<Cow<'_, [u8]>, OctoError> {
        let chunk = self.chunks.get(at).ok_or(OctoError::ChunkOrder(HIST))?;
        chunk.as_chunk().payload()
    }

    /// Returns where a gap goes: at the end, or in the place of a gap that is there.
    fn gap_base(&self) -> Result<GapBase, OctoError> {
        if let Some(at) = self.chunks.iter().rposition(|chunk| chunk.tag != HKEY)
            && at + 1 < self.chunks.len()
            && let Some(chunk) = self.chunks.get(at)
            && chunk.tag == HIST
        {
            let payload = chunk.as_chunk().payload()?;
            if first_kind(&payload)? == Some(ENTRY_GAP) {
                let header = SegmentHeader::read(&payload)?;
                return Ok(GapBase {
                    keep: at,
                    first_step: header.first_step,
                    previous: header.previous,
                });
            }
        }
        let tail = self.tail()?;
        Ok(GapBase {
            keep: self.chunks.len(),
            first_step: tail.step.checked_add(1).ok_or(malformed(TOO_MANY_STEPS))?,
            previous: tail.hash,
        })
    }
}

const NO_SESSION: &str = "the log does not start with a session";
const SESSION_INSIDE: &str = "a session starts inside a segment";
const SESSION_OPEN: &str = "a session starts before the last one ended with a checkpoint";
const SESSION_STARTED: &str = "the session already has an entry";
const NOT_CLOSED: &str = "the log does not end with a checkpoint";
const TOO_MANY_STEPS: &str = "the step number does not fit";
#[cfg(test)]
const GAP_WITHOUT_KEYFRAME: &str = "a gap has no keyframe after it";
const GAP_NOT_ALONE: &str = "a gap shares its segment with other entries";

fn malformed(reason: &'static str) -> OctoError {
    OctoError::Malformed {
        chunk: HIST,
        reason,
    }
}

/// What a log ends with.
enum End {
    /// A keyframe, by the index of its first chunk.
    Keyframe(usize),
    /// An entry of this kind, with the state it holds.
    Entry(u8, Option<StateHash>),
}

/// The end of a log.
struct Tail {
    /// The number of the last step.
    step: u64,
    /// The previous hash of the next segment.
    hash: Hash,
    /// Whether the last session ended, or `None` before the first one.
    closed: Option<bool>,
}

/// What a gap follows.
struct GapBase {
    /// How many chunks of the log stay.
    keep: usize,
    first_step: u64,
    previous: Hash,
}

/// Returns the kind of the first entry of a segment, or `None` for one with only notes.
fn first_kind(payload: &[u8]) -> Result<Option<u8>, OctoError> {
    let mut cursor = Cursor::new(SegmentHeader::read(payload)?);
    let first = cursor.next(payload).transpose()?;
    Ok(first.map(|(kind, _)| kind))
}

/// Returns whether these chunks hold a segment other than gaps and notes, so a session has
/// started. The only error is that memory ran out.
fn has_session(chunks: &[Arc<OutChunk>]) -> Result<bool, OctoError> {
    for chunk in chunks.iter().filter(|chunk| chunk.tag == HIST) {
        let payload = readable(chunk.as_chunk().payload())?;
        let first = payload.map(|payload| first_kind(&payload));
        if !matches!(first, Some(Ok(None | Some(ENTRY_GAP)))) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Chunks of a log and positions in them.
type Split = (Vec<Arc<OutChunk>>, Vec<usize>);

/// Returns the chunks without the signatures, and for each signature how many of those
/// chunks come before it. A signature never changes what the log says, wherever it stands.
fn split_signatures(chunks: &[Arc<OutChunk>]) -> Result<Split, OutOfMemory> {
    let mut rest = list(chunks.len())?;
    let mut signatures = Vec::new();
    for chunk in chunks {
        match chunk.tag {
            HSIG => push(&mut signatures, rest.len())?,
            _ => rest.push(chunk.clone()),
        }
    }
    Ok((rest, signatures))
}

/// Builds a segment of `count` entries, whose bytes are `entries`. Returns it with the hash that
/// the next one starts with.
fn segment(
    first: u64,
    previous: &Hash,
    count: usize,
    entries: &[u8],
) -> Result<(Arc<OutChunk>, Hash), OctoError> {
    let mut header = Out::default();
    header.reserve(SegmentHeader::LEN)?;
    header.u64(first);
    header.count(count)?;
    header.u32(0);
    header.bytes.extend_from_slice(previous);
    let parts = [&header.bytes[..], entries];
    let chunk = OutChunk::deflated(HIST, &parts, &mut Deflater::new()?)?;
    let mut hash = Sha256::new();
    parts.iter().for_each(|part| hash.update(part));
    Ok((shared(chunk)?, hash.finalize().into()))
}

/// Returns the bytes of all images of a document.
fn image_bytes(m: &Model) -> u64 {
    let images = m.layers.values().filter_map(|layer| match &layer.content {
        Content::Pixel(pixels) => Some(pixels.images.values()),
        Content::Group => None,
    });
    images.flatten().map(|i| i.bytes().len() as u64).sum()
}

/// Builds a gap and the keyframe after it.
fn gap(
    base: &GapBase,
    doc: &Document,
    info: &Info,
    margins: Margins,
) -> Result<Vec<Arc<OutChunk>>, OctoError> {
    let hash = state_hash(doc, info)?;
    // Written here and not by `Entry::write`, so a program that only writes files, such as
    // the WebAssembly module, does not carry the code for steps.
    let mut entry = Out::default();
    entry.reserve(0)?;
    entry.u8(ENTRY_GAP);
    entry.framed(|out| {
        hash.write(out);
        Ok(())
    })?;
    let (chunk, _) = segment(base.first_step, &base.previous, 1, &entry.bytes)?;
    let step = base.first_step.saturating_sub(1);
    let keyframe = keyframe(doc, info, step, margins, KEYFRAME_PART)?;
    let mut chunks = list(1 + keyframe.len())?;
    chunks.push(chunk);
    chunks.extend(keyframe);
    Ok(chunks)
}

/// One segment of a log, inflated and not replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    number: usize,
    header: SegmentHeader,
    payload: Vec<u8>,
}

impl Segment {
    /// Returns the number of the first step in the segment. Steps count from 1.
    #[must_use]
    pub fn first_step(&self) -> u64 {
        self.header.first_step
    }

    /// Returns whether compaction merged steps in this segment.
    #[must_use]
    pub fn is_compacted(&self) -> bool {
        self.header.compacted
    }

    /// Returns the entries in order. An entry that cannot be read, such as one of a kind
    /// from a later version, is an error, and the entries after it follow. If the segment
    /// itself is broken, the error is the last item.
    pub fn entries(&self) -> impl Iterator<Item = Result<Entry, HistoryError>> + '_ {
        let mut cursor = Cursor::new(self.header);
        let mut step = self.header.first_step.saturating_sub(1);
        std::iter::from_fn(move || {
            let entry = match cursor.next(&self.payload)? {
                Ok((kind, body)) => {
                    step = step.saturating_add(u64::from(kind == ENTRY_STEP));
                    Entry::read(kind, body)
                }
                Err(error) => Err(error.into()),
            };
            Some(entry.map_err(|reason| HistoryError {
                segment: self.number,
                step,
                reason,
            }))
        })
    }
}

/// The fields of a segment before its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SegmentHeader {
    first_step: u64,
    entries: u32,
    compacted: bool,
    previous: Hash,
}

impl SegmentHeader {
    const LEN: usize = 8 + 4 + 4 + 32;

    fn read(payload: &[u8]) -> Result<Self, OctoError> {
        let mut f = Fields::new(HIST, payload);
        let (first_step, entries) = (f.u64()?, f.u32()?);
        if entries == 0 {
            return Err(f.error("a segment has no entries"));
        }
        Ok(Self {
            first_step,
            entries,
            compacted: f.u32()? & FLAG_COMPACTED != 0,
            previous: f.array()?,
        })
    }
}

/// A position in the entries of a segment. Entries are read one at a time, so a segment of
/// tiny entries takes no more memory than its payload.
#[derive(Debug, Clone, Copy)]
struct Cursor {
    /// Offset of the next entry in the payload.
    at: usize,
    left: u32,
}

impl Cursor {
    fn new(header: SegmentHeader) -> Self {
        Self {
            at: SegmentHeader::LEN,
            left: header.entries,
        }
    }

    /// Returns the kind and the body of the next entry without reading the body, or `None`
    /// after the last one. Unknown entries that never change the document are skipped. An
    /// error ends the entries.
    fn next<'a>(&mut self, payload: &'a [u8]) -> Option<Result<(u8, &'a [u8]), OctoError>> {
        loop {
            self.left = self.left.checked_sub(1)?;
            let mut f = Fields::new(HIST, payload.get(self.at..).unwrap_or_default());
            let entry = read_frame(&mut f, self.left == 0);
            // Both lengths are of the same payload, so this is the offset after the entry.
            self.at = payload.len().saturating_sub(f.remaining());
            match entry {
                Ok((FIRST_NOTE.., _)) => {}
                Ok(entry) => return Some(Ok(entry)),
                Err(error) => {
                    self.left = 0;
                    return Some(Err(error));
                }
            }
        }
    }
}

/// Reads the kind, the length and the body of an entry. Nothing may follow the last one.
fn read_frame<'a>(f: &mut Fields<'a>, last: bool) -> Result<(u8, &'a [u8]), OctoError> {
    let kind = f.u8()?;
    let len = f.u32()? as usize;
    let body = f.take(len)?;
    if last && f.remaining() > 0 {
        return Err(f.error("data follows the entries of a segment"));
    }
    Ok((kind, body))
}

#[cfg(test)]
thread_local! {
    /// How many keyframe headers were read, to test that a search is linear.
    static HEADERS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The fields of an `hKEY` chunk before the chunks in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyframeHeader {
    step: u64,
    minor: u16,
    /// Whether the keyframe goes on in the next chunk.
    more: bool,
}

impl KeyframeHeader {
    const LEN: usize = 8 + 2 + 2;

    /// Reads the header without inflating the rest of the chunk.
    fn read(chunk: &OutChunk) -> Result<Self, OctoError> {
        if chunk.tag != HKEY {
            return Err(OctoError::ChunkOrder(HKEY));
        }
        #[cfg(test)]
        HEADERS_READ.set(HEADERS_READ.get() + 1);
        let bytes: [u8; Self::LEN] = chunk.as_chunk().start()?;
        let mut f = Fields::new(HKEY, &bytes);
        Ok(Self {
            step: f.u64()?,
            minor: f.u16()?,
            more: f.u16()? & FLAG_MORE != 0,
        })
    }
}

/// Returns how many chunks the keyframe at the start of `chunks` takes.
fn keyframe_len(chunks: &[Arc<OutChunk>]) -> Result<usize, OctoError> {
    let mut len = 0;
    loop {
        let chunk = chunks.get(len).ok_or(OctoError::ChunkOrder(HKEY))?;
        len += 1;
        if !KeyframeHeader::read(chunk)?.more {
            return Ok(len);
        }
    }
}

/// Returns the SHA-256 of the raw payloads of the first keyframe, one after the other.
fn keyframe_hash(chunks: Option<&[Arc<OutChunk>]>) -> Result<Hash, OctoError> {
    let mut hash = Sha256::new();
    for chunk in chunks.unwrap_or_default() {
        hash.update(chunk.as_chunk().payload()?);
    }
    Ok(hash.finalize().into())
}

/// A keyframe that was read.
struct Keyframe {
    step: u64,
    /// The minor version of its state.
    minor: u16,
    doc: Document,
    info: Info,
}

impl Keyframe {
    fn hash(&self) -> Result<StateHash, OctoError> {
        state_hash(&self.doc, &self.info)
    }
}

/// Reads the keyframe at the start of `chunks`, one part at a time.
fn read_keyframe(chunks: &[Arc<OutChunk>]) -> Result<Keyframe, HistoryFault> {
    let first = chunks.first().ok_or(OctoError::ChunkOrder(HKEY))?;
    let header = KeyframeHeader::read(first)?;
    read_document(chunks, header)
        .map(|(doc, info)| Keyframe {
            step: header.step,
            minor: header.minor,
            doc,
            info,
        })
        .map_err(|error| match header.minor {
            minor if is_newer(minor) && !error.is_out_of_memory() => {
                HistoryFault::NewerVersion(minor)
            }
            _ => error.into(),
        })
}

fn read_document(
    chunks: &[Arc<OutChunk>],
    first: KeyframeHeader,
) -> Result<(Document, Info), OctoError> {
    let malformed = |reason| OctoError::Malformed {
        chunk: HKEY,
        reason,
    };
    let mut reader = NestedReader::new();
    for chunk in chunks.iter().take(keyframe_len(chunks)?) {
        let header = KeyframeHeader::read(chunk)?;
        if (header.step, header.minor) != (first.step, first.minor) {
            return Err(malformed(
                "the parts of a keyframe differ in step or version",
            ));
        }
        let payload = chunk.as_chunk().payload()?;
        let ended = reader.part(payload.get(KeyframeHeader::LEN..).unwrap_or_default())?;
        if ended == header.more {
            return Err(malformed("a keyframe does not end with its last part"));
        }
    }
    reader.finish()
}

/// Builds a keyframe with the critical chunks of a document, not compressed inside, because
/// the keyframe is compressed as a whole. A part takes chunks until the next one would make
/// it longer than `max`.
fn keyframe(
    doc: &Document,
    info: &Info,
    step: u64,
    margins: Margins,
    max: usize,
) -> Result<Vec<Arc<OutChunk>>, OctoError> {
    build_keyframe(doc, info, step, margins, max, |_| {})
}

/// Builds the keyframe that a log starts with, and the hash that its first segment has. The hash
/// is of the raw parts, so taking it here saves inflating them again.
fn first_keyframe(
    doc: &Document,
    info: &Info,
    step: u64,
) -> Result<(Vec<Arc<OutChunk>>, Hash), OctoError> {
    let mut hash = Sha256::new();
    let chunks = build_keyframe(doc, info, step, Margins::Kept, KEYFRAME_PART, |raw| {
        hash.update(raw);
    })?;
    Ok((chunks, hash.finalize().into()))
}

/// Builds a keyframe as [`keyframe`] does and gives its raw bytes to `seen`. Generic, so a
/// WebAssembly module that never takes the hash has no code for it.
fn build_keyframe<F: FnMut(&[u8])>(
    doc: &Document,
    info: &Info,
    step: u64,
    margins: Margins,
    max: usize,
    seen: F,
) -> Result<Vec<Arc<OutChunk>>, OctoError> {
    struct Stream<F> {
        seen: F,
        step: u64,
        max: usize,
        parts: Vec<Arc<OutChunk>>,
        part: Vec<u8>,
        chunks: usize,
        deflater: Deflater,
    }
    impl<F: FnMut(&[u8])> Stream<F> {
        fn end_part(&mut self, more: bool) -> Result<(), OctoError> {
            let mut header = Out::default();
            header.reserve(KeyframeHeader::LEN)?;
            header.u64(self.step);
            // This library writes only fields of its own minor version, 2.0.
            header.u16(MINOR);
            header.u16(if more { FLAG_MORE } else { 0 });
            let parts = [&header.bytes[..], &self.part[..]];
            parts.iter().for_each(|part| (self.seen)(part));
            let chunk = OutChunk::deflated(HKEY, &parts, &mut self.deflater)?;
            push(&mut self.parts, shared(chunk)?)?;
            self.part.clear();
            Ok(())
        }
    }
    impl<F: FnMut(&[u8])> Sink for Stream<F> {
        fn chunk(&mut self, tag: Tag, _: write::Entry, parts: &[&[u8]]) -> Result<(), OctoError> {
            self.chunks += 1;
            if self.chunks > LIMITS.chunks {
                return Err(OctoError::Limit(Limit::Chunks));
            }
            let len = KeyframeHeader::LEN + self.part.len() + parts_len(parts)? + CHUNK_OVERHEAD;
            if !self.part.is_empty() && len > self.max {
                self.end_part(true)?;
            }
            append_stored(&mut self.part, tag, parts)
        }
    }
    let next_id = u32::try_from(doc.next_id()).map_err(|_| DocumentError::IdsExhausted)?;
    let mut stream = Stream {
        seen,
        step,
        max,
        parts: Vec::new(),
        part: Vec::new(),
        chunks: 0,
        deflater: Deflater::new()?,
    };
    critical_chunks(doc.model(), info, next_id, margins, &LIMITS, &mut stream)?;
    stream.chunk(OEND, write::Entry::NONE, &[])?;
    stream.end_part(false)?;
    Ok(stream.parts)
}

/// The state of a document as an [`Entry::Checkpoint`], [`Entry::Gap`] or
/// [`Entry::Reopened`] holds it: a SHA-256 hash of what a file stores of it, and the lowest
/// minor version of the format that has all the fields the state uses. A library that knows
/// only older versions does not compare it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StateHash {
    minor: u16,
    hash: Hash,
}

impl StateHash {
    fn read(f: &mut Fields<'_>) -> Result<Self, OctoError> {
        Ok(Self {
            minor: f.u16()?,
            hash: f.array()?,
        })
    }

    fn write(&self, out: &mut Out) {
        out.u16(self.minor);
        out.bytes.extend_from_slice(&self.hash);
    }
}

/// Returns the state hash of a document, which an [`Entry::Checkpoint`] holds: SHA-256 over
/// its critical chunks in the frozen form of spec/octo.md, section 6.5. It is the same on
/// every target and in every later version of the library, and does not depend on
/// compression.
///
/// Documents that a file stores the same way have the same hash, also when their images
/// differ in empty margins. The name, pixel shape, grid, palette name and color names of
/// `info` count, the metadata and the editor state do not. The next id does not count
/// either, since a cancelled edit uses up ids that no log knows about.
///
/// # Errors
///
/// Returns [`OctoError::Limit`] for a document beyond the limits of the format.
fn state_hash(doc: &Document, info: &Info) -> Result<StateHash, OctoError> {
    // The writer gives the form of 2.0. A version that adds a field or changes how files
    // are cropped or tiled must keep that form here and add the field only when it is used.
    const { assert!(MINOR == 0, "see spec/octo.md, section 6.5") };
    struct State(Sha256);
    impl Sink for State {
        fn chunk(&mut self, tag: Tag, _: write::Entry, parts: &[&[u8]]) -> Result<(), OctoError> {
            self.0.update(tag);
            self.0.update(raw_len(parts_len(parts)?)?.to_le_bytes());
            for part in parts {
                self.0.update(part);
            }
            Ok(())
        }
    }
    let mut state = State(Sha256::new());
    critical_chunks(doc.model(), info, 0, Margins::Cropped, &LIMITS, &mut state)?;
    Ok(StateHash {
        minor: 0,
        hash: state.0.finalize().into(),
    })
}
