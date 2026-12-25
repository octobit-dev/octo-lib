//! Core types of octo-lib: colors, palettes, pixel buffers and documents.
//!
//! [`Rgba8`] is an 8-bit sRGB color. It converts to [`LinearRgb`] for mixing, to [`Oklab`]
//! for comparing colors the way people see them and to [`Oklch`] for shifting hue, with the
//! same bits on every target.
//!
//! A canvas is an [`IndexedBuffer`] of palette indices. A snapshot is its pixels plus its
//! size. [`IndexedBuffer::diff`] lists the pixels that changed between two snapshots,
//! [`IndexedBuffer::changed_rect`] returns the smallest [`Rect`] around them, and
//! [`IndexedBuffer::diff_rect`] lists the changes inside one rectangle. A
//! [`Template`] is an image placed on a canvas: it reports progress and the damage between
//! two snapshots as pixel changes that complete or repair it. [`line()`] gives the pixels of
//! a straight line between two points, in drawing order. [`rectangle()`], [`ellipse()`] and
//! [`polygon()`] give the outline or the filled area of a shape as [`Span`]s, one row at a
//! time, and [`IndexedBuffer::fill_spans`] paints them. A [`Mask`] is a set of pixels: the usable pixels of a canvas that is not a full
//! rectangle, built from a [`Shape`] or from the alpha channel of an image, or a selection,
//! built from shapes or with a magic wand and combined with set operations. A [`Selection`]
//! is a mask with an `i32` offset, so it can move past the canvas edge and back, and gives its
//! outline as closed loops.
//! [`Regions::find`] splits a canvas into connected areas of one palette index, each a
//! [`Region`] with its size and bounding [`Rect`], and labels every pixel with its region.
//!
//! [`RgbaBuffer`] holds any image as RGBA bytes. The `png` module, on by default, reads and
//! writes indexed PNG for a canvas and its palette, and RGBA PNG for everything else. The
//! `gif` module, also on by default, writes animated GIF, for example a canvas timelapse.
//! The `palette_file` module reads and writes palette files: Lospec `.hex`, GIMP `.gpl`
//! and JASC `.pal`. The `sheet` module puts frames into one sprite sheet image and, with the
//! `json` feature, also on by default, writes the JSON data that Aseprite writes for it. The
//! `animation` module holds tags, the named frame ranges of an animation.
//!
//! A [`Document`] is what an editor works on: a canvas with frames, a palette and a tree of
//! indexed or RGBA layers and groups. Each layer has at most one [`Cel`] per frame, an
//! [`Image`] at a position on the canvas; linked cels share one image. A document composites
//! any rectangle of a frame and keeps undo history. The `octo` module, on by default, reads
//! and writes `.octo` files: version 2, the format of octo-lib, and version 1 from the legacy
//! Studio.
//!
//! ```
//! use octobit_core::{IndexedBuffer, Palette, PixelChange, Rgba8};
//!
//! let white = Rgba8::opaque(255, 255, 255);
//! let black = Rgba8::opaque(0, 0, 0);
//! let palette = Palette::new(vec![white, black])?;
//!
//! let mut canvas = IndexedBuffer::new(16, 16, 0)?;
//! let before = canvas.clone();
//!
//! // A placed pixel arrives as a color and is stored as its palette index.
//! let index = palette.index_of(black).expect("black is in the palette");
//! canvas.set(3, 4, index)?;
//!
//! assert_eq!(before.diff(&canvas)?, vec![PixelChange { x: 3, y: 4, index: 1 }]);
//!
//! // Restore a snapshot from its raw bytes.
//! let restored = IndexedBuffer::from_pixels(16, 16, canvas.pixels().to_vec())?;
//! assert_eq!(restored, canvas);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod animation;
mod color;
mod composite;
mod document;
mod fill;
#[cfg(feature = "gif")]
pub mod gif;
mod history;
mod image;
mod indexed;
mod line;
mod mask;
mod memory;
#[cfg(feature = "octo")]
pub mod octo;
mod oklch;
mod palette;
pub mod palette_file;
#[cfg(feature = "png")]
pub mod png;
mod rect;
mod regions;
mod rgba;
mod select;
mod selection;
mod shapes;
pub mod sheet;
mod srgb;
mod template;
mod trig;

pub use color::{LinearRgb, Oklab, Rgba8};
pub use composite::BlendMode;
pub use document::{
    Cel, CelId, Change, Document, DocumentError, Flip, Layer, LayerId, LayerKind, Place, StepToken,
};
pub use image::{Image, ImageId, PixelFormat};
pub use indexed::{BufferError, IndexedBuffer, PixelChange};
pub use line::{Line, line};
pub use mask::{Mask, Shape};
pub use oklch::Oklch;
pub use palette::{MAX_COLORS, Palette, PaletteError};
pub use rect::Rect;
pub use regions::{Connectivity, Region, Regions};
pub use rgba::RgbaBuffer;
pub use select::Selection;
pub use selection::MaskSpans;
pub use shapes::{Ellipse, Polygon, Rectangle, Span, Style, ellipse, polygon, rectangle};
pub use template::{Progress, Template};
