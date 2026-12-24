//! `OctoError` and its stable codes.

use std::fmt::Display;

use pyo3::exceptions::{PyOverflowError, PyValueError};
use pyo3::prelude::*;
use pyo3::{Borrowed, PyErr, PyTypeInfo};

use octobit_core::octo::OctoError as FileError;
use octobit_core::palette_file::PaletteFileError;
use octobit_core::png::PngError;
use octobit_core::{BufferError, DocumentError, PaletteError};
use octobit_pixel::PixelError;

pyo3::create_exception!(
    octobit,
    OctoError,
    PyValueError,
    "An invalid value for the engine: a size, palette, coordinate, palette index, layer, \
     frame, PNG, palette file or .octo file. `code` holds a stable code such as \
     `unknown-layer`."
);

/// The stable code of an [`OctoError`], the same string as `OctoError.code` in the npm
/// package. Codes never change once released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Code {
    InvalidArgument,
    OutOfMemory,
    OutOfBounds,
    IndexOutOfPalette,
    InvalidPng,
    InvalidPalette,
    InvalidPaletteFile,
    UnknownLayer,
    NotPixelLayer,
    Locked,
    FrameOutOfRange,
    InvalidMove,
    TooDeep,
    LastFrame,
    FormatMismatch,
    NoTransparentIndex,
    InvalidOcto,
    UnsupportedOcto,
    Draft,
    Limit,
}

impl Code {
    /// Returns the code as `OctoError.code` holds it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid-argument",
            Self::OutOfMemory => "out-of-memory",
            Self::OutOfBounds => "out-of-bounds",
            Self::IndexOutOfPalette => "index-out-of-palette",
            Self::InvalidPng => "invalid-png",
            Self::InvalidPalette => "invalid-palette",
            Self::InvalidPaletteFile => "invalid-palette-file",
            Self::UnknownLayer => "unknown-layer",
            Self::NotPixelLayer => "not-pixel-layer",
            Self::Locked => "locked",
            Self::FrameOutOfRange => "frame-out-of-range",
            Self::InvalidMove => "invalid-move",
            Self::TooDeep => "too-deep",
            Self::LastFrame => "last-frame",
            Self::FormatMismatch => "format-mismatch",
            Self::NoTransparentIndex => "no-transparent-index",
            Self::InvalidOcto => "invalid-octo",
            Self::UnsupportedOcto => "unsupported-octo",
            Self::Draft => "draft",
            Self::Limit => "limit",
        }
    }
}

/// Creates an [`OctoError`] with `message` and `code`.
pub(crate) fn error(code: Code, message: impl Into<String>) -> PyErr {
    let message = message.into();
    Python::attach(|py| {
        let made = OctoError::type_object(py)
            .call1((message,))
            .and_then(|value| {
                value.setattr("code", code.as_str())?;
                Ok(value)
            });
        match made {
            Ok(value) => PyErr::from_value(value),
            Err(error) => error,
        }
    })
}

/// An integer argument. A Python `int` outside `i64` raises `OctoError` `invalid-argument`
/// instead of `OverflowError`, so a value out of range raises the same error at any size.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Int(pub(crate) i64);

impl<'a, 'py> FromPyObject<'a, 'py> for Int {
    type Error = PyErr;

    fn extract(value: Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        value.extract::<i64>().map(Self).map_err(|cause| {
            if cause.is_instance_of::<PyOverflowError>(value.py()) {
                error(
                    Code::InvalidArgument,
                    "the integer is outside the range -2^63 to 2^63-1",
                )
            } else {
                cause
            }
        })
    }
}

/// An engine error with a stable code.
pub(crate) trait Coded: Display {
    /// Returns the code of the error.
    fn code(&self) -> Code;
}

/// Turns an engine error into an [`OctoError`] with its message and code.
pub(crate) fn octo_error(cause: impl Coded) -> PyErr {
    error(cause.code(), cause.to_string())
}

impl Coded for BufferError {
    fn code(&self) -> Code {
        match self {
            Self::TooLarge { .. } => Code::OutOfMemory,
            Self::OutOfBounds { .. } => Code::OutOfBounds,
            _ => Code::InvalidArgument,
        }
    }
}

impl Coded for PaletteError {
    fn code(&self) -> Code {
        Code::InvalidPalette
    }
}

impl Coded for PaletteFileError {
    fn code(&self) -> Code {
        Code::InvalidPaletteFile
    }
}

/// The codes for reading a PNG. `Canvas.to_png` has its own for an image that is too large.
impl Coded for PngError {
    fn code(&self) -> Code {
        match self {
            Self::Buffer(error) => error.code(),
            _ => Code::InvalidPng,
        }
    }
}

impl Coded for PixelError {
    fn code(&self) -> Code {
        match self {
            Self::Buffer(error) => error.code(),
            _ => Code::InvalidArgument,
        }
    }
}

impl Coded for DocumentError {
    fn code(&self) -> Code {
        match self {
            Self::UnknownLayer(_) => Code::UnknownLayer,
            Self::NotPixelLayer(_) => Code::NotPixelLayer,
            Self::Locked(_) => Code::Locked,
            Self::FrameOutOfRange { .. } => Code::FrameOutOfRange,
            Self::RectOutOfBounds(_) | Self::PositionOutOfRange => Code::OutOfBounds,
            Self::InvalidMove(_) => Code::InvalidMove,
            Self::TooDeep => Code::TooDeep,
            Self::LastFrame => Code::LastFrame,
            Self::Buffer(error) => error.code(),
            Self::IdsExhausted => Code::Limit,
            Self::FormatMismatch { .. } => Code::FormatMismatch,
            Self::IndexOutOfPalette { .. } => Code::IndexOutOfPalette,
            Self::NoTransparentIndex => Code::NoTransparentIndex,
            // `CanvasSize`, `InvalidDuration`, and variants the bound functions cannot
            // return, such as `InvalidSelection` or `NoCel`.
            _ => Code::InvalidArgument,
        }
    }
}

impl Coded for FileError {
    fn code(&self) -> Code {
        match self {
            Self::Document(error) => error.code(),
            Self::Png(PngError::Buffer(error)) => error.code(),
            Self::TooDeep => Code::TooDeep,
            Self::Draft => Code::Draft,
            Self::Limit(_) => Code::Limit,
            Self::UnsupportedVersion(_)
            | Self::UnknownCriticalChunk(_)
            | Self::UnsupportedValue { .. }
            | Self::Unsupported(_) => Code::UnsupportedOcto,
            // The version 1 write errors; `write_octo` writes version 2 only.
            Self::NoLayers
            | Self::TooManyFrames { .. }
            | Self::IndexedLayer(_)
            | Self::CelOpacity(_)
            | Self::BlendMode(_)
            | Self::OffCanvas(_) => Code::InvalidArgument,
            _ => Code::InvalidOcto,
        }
    }
}
