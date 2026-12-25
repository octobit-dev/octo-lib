//! Pixel art lint rules of octo-lib: find pixels that break common pixel art conventions.
//!
//! Each pixel rule is a function that takes an image and returns a [`Finding`] for every pixel
//! that breaks the rule, in row-major order: top to bottom, left to right.
//!
//! - [`orphan_pixels`]: a pixel with no neighbour of its own color ([`Rule::OrphanPixel`]).
//! - [`double_pixels`]: the corner pixel of an L in a 1-pixel line ([`Rule::DoublePixel`]).
//! - [`off_palette`] and [`off_palette_indexed`]: a pixel whose color is not in the palette
//!   ([`Rule::OffPalette`]).
//! - [`semi_transparent_pixels`]: a pixel that is neither opaque nor fully transparent
//!   ([`Rule::SemiTransparentPixel`]).
//!
//! Palette rules return a [`PaletteFinding`] for a palette entry or a pair of entries:
//!
//! - [`unused_colors`]: an entry no pixel uses ([`Rule::UnusedColor`]).
//! - [`near_duplicate_colors`]: two entries that look almost the same
//!   ([`Rule::NearDuplicateColor`]).
//!
//! Every rule has a fix, a function named `fix_` plus the rule function's name. A fix takes the
//! same input as the rule and the findings to fix, and returns changes for the caller to apply:
//! [`PixelChange`](octobit_core::PixelChange)s for [`IndexedBuffer::apply`](octobit_core::IndexedBuffer::apply),
//! [`RgbaChange`]s for [`RgbaBuffer::set`](octobit_core::RgbaBuffer::set) or a [`PaletteFix`].
//! Pixel fixes skip findings the rule does not report for that input. The palette fixes trust
//! their findings, so pass them findings for the current palette. No fix uses a color or index
//! outside the palette, and pixel fixes leave no finding of their rule at the pixels they change.
//!
//! The rules and fixes only read their input. They fail only when their result does not fit in
//! memory, with [`BufferError::TooLarge`](octobit_core::BufferError::TooLarge). [`unused_colors`]
//! and the palette fixes always work, since a palette has at most 256 colors. All of them give the same results on every target, `wasm32` included.
//!
//! ```
//! use octobit_core::{IndexedBuffer, Palette, Rgba8};
//! use octobit_lint::{Finding, Rule, off_palette_indexed, orphan_pixels};
//!
//! // A 4x3 image of color 0 with a lone pixel of color 1 and a pixel of color 2.
//! let mut image = IndexedBuffer::new(4, 3, 0)?;
//! image.set(1, 1, 1)?;
//! image.set(3, 2, 2)?;
//!
//! let orphans = orphan_pixels(&image)?;
//! assert_eq!(orphans, [
//!     Finding { rule: Rule::OrphanPixel, x: 1, y: 1 },
//!     Finding { rule: Rule::OrphanPixel, x: 3, y: 2 },
//! ]);
//!
//! // The palette has two colors, so index 2 is outside it.
//! let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::opaque(255, 255, 255)])?;
//! let off = off_palette_indexed(&image, &palette)?;
//! assert_eq!(off, [Finding { rule: Rule::OffPalette, x: 3, y: 2 }]);
//! assert_eq!(off[0].rule.id(), "off-palette");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod double;
mod memory;
mod nearest;
mod neighbours;
mod off_palette;
mod orphan;
mod palette_rules;
mod semi_transparent;

pub use double::{double_pixels, fix_double_pixels};
pub use off_palette::{fix_off_palette, off_palette, off_palette_indexed};
pub use orphan::{fix_orphan_pixels, orphan_pixels};
pub use palette_rules::{
    NEAR_DUPLICATE_DISTANCE, PaletteFix, fix_near_duplicate_colors, fix_unused_colors,
    near_duplicate_colors, unused_colors,
};
pub use semi_transparent::{fix_semi_transparent_pixels, semi_transparent_pixels};

use octobit_core::Rgba8;

/// A lint rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Rule {
    /// A pixel with no neighbour of its own color. See [`orphan_pixels`].
    OrphanPixel,
    /// A pixel whose color is not in the palette. See [`off_palette`].
    OffPalette,
    /// The corner pixel of an L that makes a 1-pixel line look 2 pixels thick. See
    /// [`double_pixels`].
    DoublePixel,
    /// A palette entry no pixel uses. See [`unused_colors`].
    UnusedColor,
    /// Two palette entries that look almost the same. See [`near_duplicate_colors`].
    NearDuplicateColor,
    /// A pixel with alpha between 0 and 255. See [`semi_transparent_pixels`].
    SemiTransparentPixel,
}

impl Rule {
    /// Returns the stable kebab-case id of the rule, for example `"orphan-pixel"`.
    ///
    /// Ids never change once released, so they can name the rule in JSON, SARIF or as a
    /// feature name.
    pub fn id(self) -> &'static str {
        match self {
            Self::OrphanPixel => "orphan-pixel",
            Self::OffPalette => "off-palette",
            Self::DoublePixel => "double-pixel",
            Self::UnusedColor => "unused-color",
            Self::NearDuplicateColor => "near-duplicate-color",
            Self::SemiTransparentPixel => "semi-transparent-pixel",
        }
    }
}

/// One pixel that breaks a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Finding {
    /// The rule the pixel breaks.
    pub rule: Rule,
    /// Column of the pixel, 0 on the left.
    pub x: u32,
    /// Row of the pixel, 0 at the top.
    pub y: u32,
}

/// One palette entry, or a pair of entries, that breaks a palette rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaletteFinding {
    /// The rule the entry breaks.
    pub rule: Rule,
    /// The palette index of the entry. For a pair, the lower index.
    pub index: u8,
    /// For a pair, the higher index. `None` for a rule about one entry.
    pub other: Option<u8>,
}

/// One pixel of an [`RgbaBuffer`](octobit_core::RgbaBuffer) set to a new color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RgbaChange {
    /// Column, counted from the left edge.
    pub x: u32,
    /// Row, counted from the top edge.
    pub y: u32,
    /// The new color.
    pub color: Rgba8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_ids_are_stable() {
        assert_eq!(Rule::OrphanPixel.id(), "orphan-pixel");
        assert_eq!(Rule::OffPalette.id(), "off-palette");
        assert_eq!(Rule::DoublePixel.id(), "double-pixel");
        assert_eq!(Rule::UnusedColor.id(), "unused-color");
        assert_eq!(Rule::NearDuplicateColor.id(), "near-duplicate-color");
        assert_eq!(Rule::SemiTransparentPixel.id(), "semi-transparent-pixel");
    }
}
