//! WebAssembly bindings of octo-lib, without wasm-bindgen. The npm package `@octobit-dev/lib`
//! wraps them in a JavaScript layer with TypeScript types; use that, not these functions.
//!
//! Every exported function takes and returns numbers. Objects stay in Rust and JavaScript
//! holds handles to them. Bytes travel through buffers that Rust owns: JavaScript asks for an
//! input buffer, writes into it through a view of the WebAssembly memory and makes one call;
//! results land in an output buffer that JavaScript reads the same way. A negative return
//! value is an error [`Code`]. No function panics on any input.

#![deny(unsafe_code)]
#![deny(missing_docs)]

mod exports;
mod state;
mod table;

use octobit_core::{BufferError, PaletteError};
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

impl From<PixelError> for Code {
    fn from(error: PixelError) -> Self {
        match error {
            PixelError::Buffer(error) => error.into(),
            _ => Self::InvalidArgument,
        }
    }
}
