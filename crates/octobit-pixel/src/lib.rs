//! Pixel art algorithms of octo-lib: turn a photo or any RGBA image into pixel art in a given
//! palette.
//!
//! [`downscale`] shrinks an image by averaging the light that each output pixel covers.
//! [`map_to_palette`] replaces every color with its nearest palette color in OKLab, optionally
//! with [`Dither`]. Without a fixed palette, [`generate_palette`] picks one for the image. All
//! three give the same bits on every target, `wasm32` included.
//!
//! For print, [`upscale`] turns every pixel of an [`IndexedBuffer`](octobit_core::IndexedBuffer)
//! into a block of whole pixels, and [`scale2x`] doubles it while it rounds off diagonal edges.
//! Neither adds a palette index. [`outline`] draws a 1-pixel outline around the shapes of an
//! indexed image.
//!
//! ```
//! use octobit_core::{Palette, Rgba8, RgbaBuffer};
//! use octobit_pixel::{Dither, downscale, map_to_palette};
//!
//! let photo = RgbaBuffer::new(640, 480, Rgba8::opaque(200, 120, 40))?;
//! let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::opaque(255, 128, 0)])?;
//!
//! let small = downscale(&photo, 64, 48)?;
//! let template = map_to_palette(&small, &palette, Dither::None)?;
//!
//! assert_eq!((template.width(), template.height()), (64, 48));
//! assert_eq!(template.get(0, 0), Some(1));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod downscale;
mod generate;
mod linear;
mod outline;
mod palette_map;
mod upscale;

use std::fmt;

use octobit_core::BufferError;

pub use downscale::downscale;
pub use generate::generate_palette;
pub use outline::{OutlineSide, outline};
pub use palette_map::{Dither, map_to_palette};
pub use upscale::{scale2x, upscale};

/// Errors from the algorithms in this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PixelError {
    /// The requested size is zero or larger than the image.
    InvalidSize {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
    },
    /// The upscaling factor is zero.
    InvalidFactor {
        /// Requested factor.
        factor: u32,
    },
    /// The requested number of palette colors is 0 or more than 256.
    InvalidColorCount {
        /// Requested number of colors.
        colors: usize,
    },
    /// The output buffer could not be created.
    Buffer(BufferError),
}

impl fmt::Display for PixelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize { width, height } => write!(
                f,
                "cannot downscale to {width}x{height}: \
                 the size must be at least 1x1 and at most the image size"
            ),
            Self::InvalidFactor { factor } => write!(
                f,
                "cannot upscale by {factor}: the factor must be at least 1"
            ),
            Self::InvalidColorCount { colors } => write!(
                f,
                "cannot generate a palette of {colors} colors: the count must be from 1 to 256"
            ),
            Self::Buffer(error) => write!(f, "cannot create the output: {error}"),
        }
    }
}

impl std::error::Error for PixelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Buffer(error) => Some(error),
            Self::InvalidSize { .. }
            | Self::InvalidFactor { .. }
            | Self::InvalidColorCount { .. } => None,
        }
    }
}

/// Creates a list with room for `len` values, for working on an image of `width` x `height`. A
/// row can be almost as long as the memory is large, so rows need this too: a failed
/// allocation would abort, which on `wasm32` takes the whole module with it.
fn with_room<T>(len: usize, width: u32, height: u32) -> Result<Vec<T>, BufferError> {
    let mut list = Vec::new();
    list.try_reserve_exact(len)
        .map_err(|_| BufferError::TooLarge { width, height })?;
    Ok(list)
}

/// Returns `len` copies of `value`, like [`with_room`].
fn filled<T: Clone>(len: usize, value: T, width: u32, height: u32) -> Result<Vec<T>, BufferError> {
    let mut list = with_room(len, width, height)?;
    list.resize(len, value);
    Ok(list)
}

impl From<BufferError> for PixelError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}
