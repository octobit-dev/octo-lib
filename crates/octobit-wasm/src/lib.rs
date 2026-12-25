//! WebAssembly bindings of octo-lib, without wasm-bindgen. The npm package `@octobit-dev/lib`
//! wraps them in a JavaScript layer with TypeScript types; use that, not these functions.
//!
//! Every exported function takes and returns numbers. Objects stay in Rust and JavaScript
//! holds handles to them. Bytes travel through buffers that Rust owns: JavaScript asks for an
//! input buffer, writes into it through a view of the WebAssembly memory and makes one call;
//! results land in an output buffer that JavaScript reads the same way. A negative return
//! value is an error [`Code`]. No function panics on any input.
//!
//! The feature `canvas`, on by default, builds the canvas API of the main entry into
//! `octobit.wasm`; `document` builds documents and `.octo` files into
//! `octobit-document.wasm`, the entry `@octobit-dev/lib/document`; `editor` builds the same and
//! the editor into `octobit-editor.wasm`, the entry `@octobit-dev/lib/editor`.

#![deny(unsafe_code)]
#![deny(missing_docs)]
// Without a feature the module has only its buffers, and the shared helpers go unused.
#![cfg_attr(
    not(any(feature = "canvas", feature = "document")),
    allow(dead_code, unused_imports)
)]

mod exports;
mod state;
mod table;

#[cfg(any(feature = "canvas", feature = "document"))]
use octobit_core::png::PngError;
use octobit_core::{BufferError, PaletteError};
#[cfg(feature = "canvas")]
use octobit_pixel::PixelError;

/// Error codes that exported functions return as negative numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Code {
    /// The handle is freed or was never returned.
    InvalidHandle = -1,
    /// A size, length or option is not allowed.
    InvalidArgument = -2,
    /// The result does not fit in memory.
    OutOfMemory = -3,
    /// A pixel or rectangle lies outside the canvas.
    OutOfBounds = -4,
    /// A palette index is not in the palette.
    IndexOutOfPalette = -5,
    /// The bytes are not a PNG this function can read.
    InvalidPng = -6,
    /// The palette has no colors or more than 256.
    InvalidPalette = -7,
    /// The text is not a palette file this function can read, or the palette cannot be
    /// written in the format. The output holds the message.
    InvalidPaletteFile = -8,
    /// No layer has this id. This and every later code put the message into the output.
    UnknownLayer = -9,
    /// The layer is a group and the call needs pixels.
    NotPixelLayer = -10,
    /// The layer is locked.
    Locked = -11,
    /// The frame does not exist.
    FrameOutOfRange = -12,
    /// The layer would go next to itself or inside its own subtree.
    InvalidMove = -13,
    /// Layers would nest deeper than 32 levels.
    TooDeep = -14,
    /// The only frame cannot be removed.
    LastFrame = -15,
    /// The pixels have another format than the layer.
    FormatMismatch = -16,
    /// Empty indexed pixels need a transparent index, and the document has none.
    NoTransparentIndex = -17,
    /// The bytes are not a valid `.octo` file.
    InvalidOcto = -18,
    /// The `.octo` file has a version or feature this library does not read.
    UnsupportedOcto = -19,
    /// The `.octo` file is a draft, and drafts were not allowed.
    Draft = -20,
    /// A limit of the `.octo` format is exceeded, or no layer id is left.
    Limit = -21,
    /// An earlier call crashed, so the state of the module is unknown. No call works any
    /// more, and unlike the other codes from -9 down this one has no message in the output.
    Crashed = -22,
    /// The call cannot run while a stroke is in progress.
    StrokeInProgress = -23,
    /// The editor has no active layer to draw on.
    NoLayer = -24,
    /// Something else ended the undo step of the stroke.
    Interrupted = -25,
    /// The editor records its history already.
    AlreadyRecording = -26,
}

impl From<BufferError> for Code {
    fn from(error: BufferError) -> Self {
        match error {
            BufferError::TooLarge { .. } => Self::OutOfMemory,
            BufferError::OutOfBounds { .. } => Self::OutOfBounds,
            _ => Self::InvalidArgument,
        }
    }
}

impl From<PaletteError> for Code {
    fn from(_: PaletteError) -> Self {
        Self::InvalidPalette
    }
}

/// The codes for reading a PNG. Encoding has its own for an image that is too large.
#[cfg(any(feature = "canvas", feature = "document"))]
impl From<PngError> for Code {
    fn from(error: PngError) -> Self {
        match error {
            PngError::Buffer(error) => error.into(),
            _ => Self::InvalidPng,
        }
    }
}

#[cfg(feature = "canvas")]
impl From<PixelError> for Code {
    fn from(error: PixelError) -> Self {
        match error {
            PixelError::Buffer(error) => error.into(),
            _ => Self::InvalidArgument,
        }
    }
}
