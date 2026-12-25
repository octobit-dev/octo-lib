//! `.octo` files: version 2, the format of octo-lib, and version 1, the format of the legacy
//! TypeScript OctoBit Studio. Requires the `octo` feature, which is on by default.
//!
//! [`read`] reads both versions and tells them apart by the first byte. [`write`](fn@write)
//! writes version 2, and [`write_v1`] writes version 1, which the legacy Studio opens.
//!
//! ```
//! use octobit_core::octo::{self, Info, ReadOptions};
//! use octobit_core::{Document, PixelFormat, Place, Rect};
//!
//! let mut doc = Document::new(8, 8)?;
//! let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
//! let dot = Rect { x: 2, y: 3, width: 1, height: 1 };
//! doc.write_rgba(layer, 0, dot, &[255, 0, 77, 255], None)?;
//!
//! let bytes = octo::write(&doc, &Info::default())?;
//!
//! // Until the format is frozen, files are drafts, which a reader opens only on request.
//! let mut options = ReadOptions::default();
//! options.allow_draft = true;
//! let (read, _info) = octo::read(&bytes, &options)?.into_parts();
//! assert_eq!(read, doc);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Version 2
//!
//! Version 2 is specified in `spec/octo.md` in the repository: a 16-byte header and a stream
//! of typed chunks, little-endian, each with a CRC-32. Pixels are deflated with zlib, and
//! images larger than 256x256 are stored as 256x256 tiles, leaving out tiles without
//! visible pixels.
//!
//! [`write`](fn@write) writes canonically: the same document and [`Info`] give the same
//! bytes on every target, with no dates, names or random ids added. It crops each image to
//! its visible pixels, so a cel's position in the file can differ from the document's, and
//! a cel without visible pixels is not written. Deflate output depends on the version of
//! `flate2` and `miniz_oxide`, so the bytes are the same for one version of this library,
//! not across versions. Every file sets the draft flag of the header, because the format
//! can still change until it is frozen.
//!
//! [`read`] checks the whole file before it builds the document: header, CRC of every
//! chunk, chunk order, ids and references, image sizes and palette indices. It never
//! allocates past the limits of the specification (section 8), whatever the file claims:
//! 64 Mi pixels per image, 256 Mi pixels for all images together, 64 MiB for all names, keys
//! and texts together, 256 MiB for the unknown chunks it keeps, 256 MiB per chunk, and no
//! more than the declared length of a compressed chunk. [`write`](fn@write) keeps to the
//! same limits, so what it writes reads back.
//!
//! ## What this version reads
//!
//! This version of the library reads what a [`Document`] holds: one palette with color
//! names, frames with durations, pixel layers and groups with their blend modes, indexed
//! and RGBA cels with their own position and opacity, linked cels, the transparent index,
//! the `mETa` metadata and the `vIEW` editor state, which land in [`Info`].
//!
//! It refuses, with [`OctoError::Unsupported`] or [`OctoError::UnsupportedValue`], the
//! features of the format that would change the picture and that a document cannot hold
//! yet: tilesets and tilemap layers, adjustment and reference layers, layer masks, the
//! blend modes that section 5.3 reserves, alternate palettes, cel z-indices and images
//! shared by cels of different layers. An unknown critical chunk is
//! [`OctoError::UnknownCriticalChunk`].
//!
//! It drops what does not change the picture and has no place in a document yet: palette
//! ramps, the locked flag of palette colors, layer flags 3 to 5, `mETa` values that are not
//! text, the ancillary chunks of later milestones (tags, slices, user data, the color
//! profile and the preview) and unknown ancillary chunks that are unsafe to copy.
//! Unknown ancillary chunks that are safe to copy are kept in [`Info::unknown_chunks`] and
//! written back, as section 3.5 asks of an editor.
//!
//! The history log of a file is kept in [`Info::history`] as stored. A broken log never
//! keeps the document from opening; the [`history`] module reads, checks and replays it.
//! Writing puts it back, with a marked gap if the document changed without a record in it.
//! A log without room for a gap starts over at the document.
//!
//! A version 1 document saved as version 2 keeps the Studio state that version 2 has room
//! for: [`OctoFile::into_parts`] turns it into an [`Info`].
//!
//! # Version 1
//!
//! All numbers are big-endian.
//!
//! ```text
//! magic        4 bytes   "OCTO"
//! version      u16       1
//! meta length  u32       length of the compressed metadata
//! blob count   u32
//! metadata               gzip-compressed UTF-8 JSON
//! blobs, each:
//!   id length  u16
//!   id                   UTF-8
//!   PNG length u32
//!   PNG                  an image of the canvas size
//! ```
//!
//! The metadata holds `id`, `name`, `width`, `height`, `primaryColor`, `secondaryColor`,
//! `colorHistory`, `scale`, `activeLayerIndex`, `documentPalette` and `layers`. `layers` is
//! a tree of `{id, name, visible, locked, collapsed, opacity, type, children}` with `type`
//! `"pixel"` or `"group"` and `opacity` from 0 to 1. Lists run top to bottom, the reverse
//! of [`Document`] order. `activeLayerIndex` counts layers in that order, each layer before
//! its children.
//!
//! A version 1 file holds one frame and no frame duration. Each pixel layer has at most one
//! blob, whose id is the layer id; a layer without a blob is transparent. [`read`] gives the
//! frame the default duration of 100 ms, and [`write_v1`] does not store it.
//!
//! ## Mapping to documents
//!
//! [`read`] gives an RGBA document: every layer is RGBA, and so is the color mode. A blob
//! becomes a cel cropped to its pixels with alpha above 0; a layer without such pixels has
//! no cel. Pixels with alpha 0 lose their hidden color. The colors of `documentPalette`
//! become the document palette when each is a hex color such as `#ff004d` and there are 1
//! to 256 of them; otherwise the palette is one transparent color. The transparent index is
//! the first color with alpha 0, if there is one. [`V1Info`] keeps the full Studio
//! palette. [`write_v1`] stores it unchanged when its colors are the document
//! palette, and otherwise stores the document palette, keeping the id of each swatch and
//! its name where its color is the same.
//!
//! [`write_v1`] refuses what version 1 cannot hold: more than one frame, indexed
//! layers, cel opacity below 255, blend modes other than normal and pixels outside the
//! canvas. Linked cels need two frames, so they are refused with them.
//!
//! ## Layer ids
//!
//! [`write_v1`] uses the number of each [`LayerId`](crate::LayerId) as the layer's id
//! in the file. [`read`] keeps these numbers when every layer id in a file is such a number
//! and the largest leaves room for the other ids below `u32::MAX`, so layer ids survive a
//! round trip. Otherwise, for example in files from Studio, which uses random strings, it
//! numbers the layers from 1 in file order. The palette takes id 1 if no layer has it, as in
//! a new document, and otherwise the next id. Each cel's image and the cel take the ids
//! after that, in file order of their layers. Version 1 has no image or cel ids, so they do
//! not survive a round trip.
//!
//! ## Limits
//!
//! The canvas may have at most 64 Mi pixels, all blobs of a file together at most 256 Mi
//! pixels, each counted at the canvas size, and the metadata at most 16 MiB and 1 Mi values
//! once decompressed. The values are counted as 1 plus each `[`, `{` and `,` outside
//! strings. Layers nest at most 32 levels deep. [`write_v1`] keeps to the same limits.
//! Studio sets no upper bound on the canvas size, so [`read`] rejects larger canvases that
//! Studio saved.
//!
//! [`write_v1`] needs a document with at least one layer, because Studio cannot open
//! a file without one, and with exactly one frame.

mod error;
mod v1;
mod v2;

pub use error::{Limit, OctoError};
pub use v1::{DocumentPalette, Swatch, V1Info, write_v1};
pub use v2::{Grid, Info, View, history};

use crate::Document;

/// Options for [`read`].
///
/// ```
/// use octobit_core::octo::ReadOptions;
///
/// let mut options = ReadOptions::default();
/// options.allow_draft = true;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub struct ReadOptions {
    /// Open version 2 files with the draft flag set. Until the format is frozen,
    /// [`write`](fn@write) writes only drafts, and a reader opens them only when the caller
    /// asks, so drafts do not spread as if they were stable. Off by default.
    pub allow_draft: bool,
}

/// A document read by [`read`], with what its file keeps next to it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum OctoFile {
    /// A version 1 file from the legacy Studio, with the Studio state, which
    /// [`write_v1`] takes back.
    V1(Document, V1Info),
    /// A version 2 file, with its name, metadata, editor state and unknown chunks that are
    /// safe to copy.
    V2(Document, Info),
}

impl OctoFile {
    /// Returns the document and drops the rest.
    #[must_use]
    pub fn into_document(self) -> Document {
        match self {
            Self::V1(doc, _) | Self::V2(doc, _) => doc,
        }
    }

    /// Returns the document and the [`Info`] to save it as version 2.
    ///
    /// For a version 1 file the info holds what version 2 keeps of the Studio state
    /// (spec/octo.md, sections 4.11 and 9.3): the project name, the palette name, the names
    /// of swatches whose color is the document palette's color at their index, and the
    /// editor state, with the selected layer, Studio's scale as a zoom in percent, and the
    /// primary, secondary and recent colors. Colors that are not hex colors take the values
    /// of a new Studio project, and recent colors that are not hex colors are left out. The
    /// project id and the palette's id and times are dropped.
    ///
    /// ```
    /// use octobit_core::octo::{self, ReadOptions, V1Info};
    /// use octobit_core::{Document, PixelFormat, Place};
    ///
    /// let mut doc = Document::new(4, 4)?;
    /// doc.set_color_mode(PixelFormat::Rgba);
    /// doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// let mut studio = V1Info::default();
    /// studio.name = "hero".to_owned();
    /// let v1 = octo::write_v1(&doc, &studio)?;
    ///
    /// let (doc, info) = octo::read(&v1, &ReadOptions::default())?.into_parts();
    /// assert_eq!(info.name, "hero");
    /// let v2 = octo::write(&doc, &info)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn into_parts(self) -> (Document, Info) {
        match self {
            Self::V1(doc, studio) => {
                let info = v1::v2_info(&doc, studio);
                (doc, info)
            }
            Self::V2(doc, info) => (doc, info),
        }
    }
}

/// Reads an `.octo` file of version 1 or 2. The first byte tells them apart: `O` starts
/// version 1, `0x89` version 2.
///
/// A version 2 file is checked whole before the document is built. What this version of
/// the library reads, refuses and drops is listed in the [module documentation](self): in
/// short, it refuses features that would change the picture and that a [`Document`] cannot
/// hold, drops editor data it has no place for, and keeps unknown ancillary chunks that are
/// safe to copy in [`Info::unknown_chunks`]. `options` apply only to version 2.
///
/// # Errors
///
/// Returns [`OctoError::Truncated`] for empty input and for a file that ends early,
/// [`OctoError::NotOcto`] for data that starts like neither version,
/// [`OctoError::Draft`] for a draft without [`ReadOptions::allow_draft`],
/// [`OctoError::Limit`] for a file past a limit of the format, and another [`OctoError`]
/// for every other kind of malformed or unsupported file described in the
/// [module documentation](self). If memory runs out it is [`OctoError::OutOfMemory`], or for
/// the pixels of an image [`OctoError::Document`] or [`OctoError::Png`] with
/// [`BufferError::TooLarge`](crate::BufferError::TooLarge) inside.
pub fn read(bytes: &[u8], options: &ReadOptions) -> Result<OctoFile, OctoError> {
    match bytes.first() {
        Some(b'O') => {
            let (doc, info) = v1::read(bytes)?;
            Ok(OctoFile::V1(doc, info))
        }
        Some(0x89) => {
            let (doc, info) = v2::read(bytes, options)?;
            Ok(OctoFile::V2(doc, info))
        }
        Some(_) => Err(OctoError::NotOcto),
        None => Err(OctoError::Truncated),
    }
}

/// Writes a document as a version 2 `.octo` file, canonically: the same document and info
/// give the same bytes on every target. The draft flag is set.
///
/// Images are cropped to their visible pixels: indexed pixels other than the transparent
/// index and RGBA pixels with alpha above 0. Cels without visible pixels are left out. The
/// document's ids are kept, so [`read`] gives back a document with the same layer, image
/// and cel ids. A [`View::active_layer`] that the document does not have is written as no
/// layer. [`Info::unknown_chunks`] go last, before `OEND`.
///
/// The log in [`Info::history`] goes in as it is if it ends at the document. If not, the file
/// gets a marked gap after it, and a log without room for the gap starts over at the
/// document.
///
/// # Errors
///
/// Returns [`OctoError::Limit`] for a document or info beyond the limits of the format,
/// such as more than 65535 layers or frames, a name longer than 64 KiB, names and texts that
/// together hold more than 64 MiB or cropped images of more than 256 Mi pixels together,
/// [`OctoError::InvalidChunkType`] for an entry of [`Info::unknown_chunks`] that is not an
/// unknown safe-to-copy ancillary chunk, [`OctoError::OutOfMemory`] if memory runs out, and
/// [`OctoError::Document`] with [`DocumentError::Buffer`](crate::DocumentError::Buffer) if a
/// cropped image does not fit in memory.
pub fn write(doc: &Document, info: &Info) -> Result<Vec<u8>, OctoError> {
    v2::write(doc, info)
}
