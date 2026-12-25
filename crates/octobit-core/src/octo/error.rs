//! Errors of `.octo` reading and writing.

use std::fmt;

use super::v1::{MAX_CANVAS_PIXELS, MAX_FILE_PIXELS, MAX_METADATA, MAX_VALUES};
use crate::document::MAX_DEPTH;
use crate::memory::OutOfMemory;
use crate::png::PngError;
use crate::{BufferError, DocumentError, LayerId};

/// Errors from reading or writing `.octo` files.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum OctoError {
    /// The data does not start with the magic bytes of version 1 (`OCTO`) or version 2
    /// (`\x89OCTO\r\n\x1a\n`).
    NotOcto,
    /// The file has a version this library does not read: for version 2 files, the major
    /// version of the header.
    UnsupportedVersion(u16),
    /// The file ends before a length in it says it should, or a version 2 file ends before
    /// its `OEND` chunk.
    Truncated,
    /// The metadata is not valid gzip. Holds the decoder's message.
    Gzip(String),
    /// The metadata is not the JSON Studio writes. Holds the parser's message.
    Json(String),
    /// Layers are nested deeper than 32 levels.
    TooDeep,
    /// Two layers have the same id.
    DuplicateLayerId(String),
    /// A blob id is not valid UTF-8.
    InvalidBlobId,
    /// Two blobs have the same id.
    DuplicateBlob(String),
    /// A blob belongs to no pixel layer.
    UnknownBlob(String),
    /// A blob's image does not have the canvas size.
    BlobSize {
        /// The blob id.
        id: String,
        /// Width of the image.
        width: u32,
        /// Height of the image.
        height: u32,
    },
    /// A blob is not a valid PNG, or with [`PngError::Buffer`] its pixels do not fit in
    /// memory.
    Png(PngError),
    /// The document could not be built, for example for a zero canvas size or an indexed
    /// pixel outside the palette.
    Document(DocumentError),
    /// The document has no layers, and Studio cannot open a file without one.
    NoLayers,
    /// The document has more than one frame, and version 1 holds one.
    TooManyFrames {
        /// The number of frames in the document.
        frames: usize,
    },
    /// The layer is indexed. Version 1 holds only RGBA layers.
    IndexedLayer(LayerId),
    /// The cel of the layer has an opacity below 255, which version 1 cannot hold.
    CelOpacity(LayerId),
    /// The layer has a blend mode other than normal, which version 1 cannot hold.
    BlendMode(LayerId),
    /// The cel of the layer has pixels outside the canvas, which version 1 would drop.
    OffCanvas(LayerId),
    /// The version 2 file is a draft, and [`ReadOptions::allow_draft`](super::ReadOptions)
    /// is off.
    Draft,
    /// A chunk type has a byte that is not an ASCII letter. When writing, a chunk of
    /// [`Info::unknown_chunks`](super::Info::unknown_chunks) whose type is not that of an
    /// unknown safe-to-copy ancillary chunk.
    InvalidChunkType([u8; 4]),
    /// The CRC-32 of a chunk does not match its bytes.
    Crc([u8; 4]),
    /// The stored payload of a chunk is not one zlib stream that inflates to exactly its
    /// raw length.
    Zlib([u8; 4]),
    /// A critical chunk this library does not know. The file needs a newer reader.
    UnknownCriticalChunk([u8; 4]),
    /// A chunk is missing, repeated or in a place where it must not be, for example a file
    /// that does not start with `HEAD`, a second `FRAM` or an `ITIL` that does not follow
    /// its image.
    ChunkOrder([u8; 4]),
    /// A critical field holds a value this library does not know, for example a blend mode
    /// or a codec from a later version.
    UnsupportedValue {
        /// The chunk type.
        chunk: [u8; 4],
        /// The field, as the specification names it.
        field: &'static str,
        /// The value.
        value: u32,
    },
    /// The file uses a feature of the format that a [`Document`](crate::Document) cannot
    /// hold yet and that would change the picture, such as tilesets or layer masks. Holds a
    /// short description.
    Unsupported(&'static str),
    /// An object id is 0, not below the `next id` of `HEAD`, or used twice.
    InvalidId(u32),
    /// A reference names an object that does not exist or is of the wrong kind.
    BadReference {
        /// The chunk with the reference.
        chunk: [u8; 4],
        /// The id it names.
        id: u32,
    },
    /// A chunk's payload breaks the format, for example it ends before its fields or a field
    /// is out of range.
    Malformed {
        /// The chunk type.
        chunk: [u8; 4],
        /// What is wrong.
        reason: &'static str,
    },
    /// A limit of the format is exceeded, for example more than 65535 layers or a name
    /// longer than 64 KiB.
    Limit(Limit),
    /// Memory ran out while reading or writing. The file or document can be fine.
    OutOfMemory,
}

/// A limit of `.octo` files (spec/octo.md, section 8) that a file or document exceeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Limit {
    /// The canvas has a side of 0 or above 65535, or more than 64 Mi pixels.
    Canvas {
        /// Width of the canvas.
        width: u32,
        /// Height of the canvas.
        height: u32,
    },
    /// An image has more than 64 Mi pixels.
    ImagePixels,
    /// All images together, in version 1 each of the canvas size, have more than 256 Mi
    /// pixels.
    TotalPixels,
    /// A chunk's raw payload is longer than 256 MiB.
    ChunkLength,
    /// The file has more than 4 Mi chunks.
    Chunks,
    /// The file has more than 65535 layers.
    Layers,
    /// The file has more than 65535 frames.
    Frames,
    /// The file has more than 16 Mi cels.
    Cels,
    /// A palette has more than 256 colors.
    Colors,
    /// A palette has more than 256 ramps.
    Ramps,
    /// A name or key is longer than 64 KiB.
    Name,
    /// A `mETa` value or other text is longer than 1 MiB.
    Text,
    /// The names, keys and texts of a version 2 file hold more than 64 MiB together.
    Strings,
    /// Metadata maps hold more than 1 Mi entries together.
    MapEntries,
    /// Metadata lists and maps nest deeper than 16 levels.
    Nesting,
    /// The editor state has more than 65535 recent colors.
    RecentColors,
    /// Unknown chunks that are safe to copy, which reading keeps and writing puts back, hold
    /// more than 256 MiB together.
    UnknownChunks,
    /// A segment of the history log is longer than 256 MiB, for example because one step
    /// changes more pixels than that.
    HistorySegment,
    /// The history log, keyframes included, is longer than 4 GiB.
    History,
    /// A step of the history log has more than 1 Mi edits.
    StepEdits,
    /// A step of the history log is more work for a replay than one step may be, 512 Mi. The
    /// work is counted from the pixels, layers, cels and frames that its edits touch, as
    /// spec/octo.md, section 6.5 says.
    StepPixels,
    /// The metadata of a version 1 file is larger than 16 MiB once decompressed.
    Metadata,
    /// The metadata of a version 1 file has more than 1 Mi values, counted as 1 plus each
    /// `[`, `{` and `,` outside strings.
    MetadataValues,
    /// A length or count does not fit the field that stores it.
    Length,
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Canvas { width, height } => write!(
                f,
                "a {width}x{height} canvas has a side of 0 or above 65535 or more than \
                 {MAX_CANVAS_PIXELS} pixels"
            ),
            Self::ImagePixels => write!(f, "an image has more than 64 Mi pixels"),
            Self::TotalPixels => {
                write!(
                    f,
                    "the images have more than {MAX_FILE_PIXELS} pixels together"
                )
            }
            Self::ChunkLength => write!(f, "a chunk is longer than 256 MiB"),
            Self::Chunks => write!(f, "the file has more than 4 Mi chunks"),
            Self::Layers => write!(f, "the file has more than 65535 layers"),
            Self::Frames => write!(f, "the file has more than 65535 frames"),
            Self::Cels => write!(f, "the file has more than 16 Mi cels"),
            Self::Colors => write!(f, "a palette has more than 256 colors"),
            Self::Ramps => write!(f, "a palette has more than 256 ramps"),
            Self::Name => write!(f, "a name is longer than 64 KiB"),
            Self::Text => write!(f, "a text is longer than 1 MiB"),
            Self::Strings => write!(f, "the names and texts together hold more than 64 MiB"),
            Self::MapEntries => write!(f, "the metadata has more than 1 Mi entries"),
            Self::Nesting => write!(f, "the metadata nests deeper than 16 levels"),
            Self::RecentColors => write!(f, "there are more than 65535 recent colors"),
            Self::UnknownChunks => write!(f, "the unknown chunks hold more than 256 MiB"),
            Self::HistorySegment => write!(f, "a history segment is longer than 256 MiB"),
            Self::History => write!(f, "the history is longer than 4 GiB"),
            Self::StepEdits => write!(f, "a history step has more than 1 Mi edits"),
            Self::StepPixels => write!(f, "a history step takes more than 512 Mi of work"),
            Self::Metadata => write!(f, "the metadata is larger than {MAX_METADATA} bytes"),
            Self::MetadataValues => {
                write!(f, "the metadata has more than {MAX_VALUES} values")
            }
            Self::Length => write!(f, "a length does not fit the format"),
        }
    }
}

/// Shows a chunk type as text if it is printable ASCII, and as bytes otherwise.
struct Tag<'a>(&'a [u8; 4]);

impl fmt::Display for Tag<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match std::str::from_utf8(self.0) {
            Ok(text) if self.0.iter().all(u8::is_ascii_graphic) => write!(f, "{text}"),
            _ => write!(f, "{:?}", self.0),
        }
    }
}

impl fmt::Display for OctoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOcto => write!(f, "not an .octo file"),
            Self::UnsupportedVersion(v) => write!(f, ".octo version {v} is not supported"),
            Self::Truncated => write!(f, "the .octo file is truncated"),
            Self::Gzip(message) => write!(f, "invalid compressed metadata: {message}"),
            Self::Json(message) => write!(f, "invalid metadata: {message}"),
            Self::TooDeep => write!(f, "layers are nested deeper than {MAX_DEPTH} levels"),
            Self::DuplicateLayerId(id) => write!(f, "two layers have the id {id:?}"),
            Self::InvalidBlobId => write!(f, "a blob id is not valid UTF-8"),
            Self::DuplicateBlob(id) => write!(f, "two blobs have the id {id:?}"),
            Self::UnknownBlob(id) => write!(f, "blob {id:?} belongs to no pixel layer"),
            Self::BlobSize { id, width, height } => {
                write!(f, "blob {id:?} is {width}x{height}, not the canvas size")
            }
            // The blob can be fine, so the message does not blame it.
            Self::Png(PngError::Buffer(error @ BufferError::TooLarge { .. })) => {
                write!(f, "{error}")
            }
            Self::Png(error) => write!(f, "invalid blob: {error}"),
            Self::Document(error) => write!(f, "invalid document: {error}"),
            Self::NoLayers => write!(f, "an .octo file needs at least one layer"),
            Self::TooManyFrames { frames } => {
                write!(f, "an .octo version 1 file holds one frame, not {frames}")
            }
            Self::IndexedLayer(id) => {
                write!(
                    f,
                    "layer {id} is indexed, and .octo version 1 holds only RGBA"
                )
            }
            Self::CelOpacity(id) => write!(
                f,
                "layer {id} has a cel opacity, which .octo version 1 cannot hold"
            ),
            Self::BlendMode(id) => write!(
                f,
                "layer {id} has a blend mode, which .octo version 1 cannot hold"
            ),
            Self::OffCanvas(id) => write!(
                f,
                "layer {id} has pixels outside the canvas, which .octo version 1 would drop"
            ),
            Self::Draft => write!(f, "the .octo file is a draft, and drafts are not allowed"),
            Self::InvalidChunkType(tag) => write!(f, "invalid chunk type {}", Tag(tag)),
            Self::Crc(tag) => write!(f, "chunk {} has a wrong CRC", Tag(tag)),
            Self::Zlib(tag) => write!(f, "chunk {} has invalid compressed data", Tag(tag)),
            Self::UnknownCriticalChunk(tag) => {
                write!(f, "unknown critical chunk {}", Tag(tag))
            }
            Self::ChunkOrder(tag) => {
                write!(f, "chunk {} is missing, repeated or out of place", Tag(tag))
            }
            Self::UnsupportedValue {
                chunk,
                field,
                value,
            } => write!(
                f,
                "chunk {} has {field} {value}, which is not supported",
                Tag(chunk)
            ),
            Self::Unsupported(feature) => write!(f, "{feature} are not supported yet"),
            Self::InvalidId(id) => write!(f, "invalid or repeated object id {id}"),
            Self::BadReference { chunk, id } => write!(
                f,
                "chunk {} refers to object {id}, which is missing or of the wrong kind",
                Tag(chunk)
            ),
            Self::Malformed { chunk, reason } => {
                write!(f, "malformed chunk {}: {reason}", Tag(chunk))
            }
            Self::Limit(limit) => write!(f, "{limit}"),
            Self::OutOfMemory => write!(f, "the .octo file does not fit in memory"),
        }
    }
}

impl std::error::Error for OctoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Png(error) => Some(error),
            Self::Document(error) => Some(error),
            _ => None,
        }
    }
}

impl OctoError {
    /// Returns whether memory ran out, which says nothing about the file or the document.
    pub(super) fn is_out_of_memory(&self) -> bool {
        // Images are within their limits before they are allocated.
        let too_large = matches!(
            self,
            Self::Document(DocumentError::Buffer(BufferError::TooLarge { .. }))
        );
        too_large || *self == Self::OutOfMemory
    }
}

impl From<OutOfMemory> for OctoError {
    fn from(_: OutOfMemory) -> Self {
        Self::OutOfMemory
    }
}

impl From<PngError> for OctoError {
    fn from(error: PngError) -> Self {
        Self::Png(error)
    }
}

impl From<DocumentError> for OctoError {
    fn from(error: DocumentError) -> Self {
        Self::Document(error)
    }
}
