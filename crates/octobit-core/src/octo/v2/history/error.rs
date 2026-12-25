//! Why a history log could not be read or replayed.

use std::fmt;

use crate::octo::OctoError;

/// Where and why reading or replaying a history log stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HistoryError {
    /// The `hIST` segment being read, counted from 1, or 0 before the first one.
    pub segment: usize,
    /// The number of the step that failed. For anything else, the number of the last step
    /// before the failure, 0 before the first one.
    pub step: u64,
    /// What went wrong.
    pub reason: HistoryFault,
}

/// What is wrong with a history log.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HistoryFault {
    /// A chunk, entry or edit is malformed, over a limit or not supported, or an edit does
    /// not fit the state it is made on, such as one that names a layer that does not exist.
    Invalid(OctoError),
    /// The entry has a kind this library does not know and may change the document, so
    /// nothing after it can be replayed.
    UnknownEntry(u8),
    /// The step has an edit this library does not know and that changes the picture, so
    /// nothing after it can be replayed.
    UnknownEdit(u16),
    /// The previous hash of the segment is not the hash of what comes before it: a segment
    /// or the first keyframe was changed, removed or moved.
    Chain,
    /// The segment or keyframe does not go on from the step before it.
    StepNumber {
        /// The step number it has.
        found: u64,
        /// The step number that belongs there.
        expected: u64,
    },
    /// An undo entry without a step to undo.
    NothingToUndo,
    /// A redo entry without a step to redo.
    NothingToRedo,
    /// An undo entry for a step whose undo data was dropped, because a replay keeps at most
    /// 1 GiB of it.
    UndoLimit,
    /// A checkpoint, keyframe or gap holds a state with fields of this later minor version
    /// of the format, so this library cannot compare it with its own.
    NewerVersion(u16),
    /// The state differs from the one a checkpoint recorded: the replay diverged.
    Checkpoint,
    /// The state differs from a keyframe at the same place, or a keyframe after a gap from
    /// the state that the gap names.
    Keyframe,
    /// The log replays, and its last state is not the document.
    Document,
}

impl fmt::Display for HistoryFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(error) => write!(f, "{error}"),
            Self::UnknownEntry(kind) => write!(f, "unknown entry kind {kind}"),
            Self::UnknownEdit(op) => write!(f, "unknown edit {op}"),
            Self::Chain => write!(f, "the hash chain is broken"),
            Self::StepNumber { found, expected } => {
                write!(f, "step number {found} where {expected} belongs")
            }
            Self::NothingToUndo => write!(f, "there is no step to undo"),
            Self::NothingToRedo => write!(f, "there is no step to redo"),
            Self::UndoLimit => write!(f, "the undo data of the step was dropped"),
            Self::NewerVersion(minor) => {
                write!(f, "a state uses fields of the newer version 2.{minor}")
            }
            Self::Checkpoint => write!(f, "the replay does not match a checkpoint"),
            Self::Keyframe => write!(f, "a keyframe does not match the log"),
            Self::Document => write!(f, "the history does not match the document"),
        }
    }
}

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "history segment {}, step {}: {}",
            self.segment, self.step, self.reason
        )
    }
}

impl std::error::Error for HistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            HistoryFault::Invalid(error) => Some(error),
            _ => None,
        }
    }
}

impl<E: Into<OctoError>> From<E> for HistoryFault {
    fn from(error: E) -> Self {
        Self::Invalid(error.into())
    }
}
