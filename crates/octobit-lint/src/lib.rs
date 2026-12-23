//! Pixel art lint rules of octo-lib: find pixels that break common pixel art conventions.
//!
//! Each rule is a function that takes an image and returns a [`Finding`] for every pixel that
//! breaks the rule, in row-major order: top to bottom, left to right.
//!
//! - [`orphan_pixels`]: a pixel with no neighbour of its own color ([`Rule::OrphanPixel`]).
//! - [`off_palette`] and [`off_palette_indexed`]: a pixel whose color is not in the palette
//!   ([`Rule::OffPalette`]).
//!
//! The rules only read the image and cannot fail. They give the same findings on every target,
//! `wasm32` included.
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
//! let orphans = orphan_pixels(&image);
//! assert_eq!(orphans, [
//!     Finding { rule: Rule::OrphanPixel, x: 1, y: 1 },
//!     Finding { rule: Rule::OrphanPixel, x: 3, y: 2 },
//! ]);
//!
//! // The palette has two colors, so index 2 is outside it.
//! let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::opaque(255, 255, 255)])?;
//! let off = off_palette_indexed(&image, &palette);
//! assert_eq!(off, [Finding { rule: Rule::OffPalette, x: 3, y: 2 }]);
//! assert_eq!(off[0].rule.id(), "off-palette");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod off_palette;
mod orphan;

pub use off_palette::{off_palette, off_palette_indexed};
pub use orphan::orphan_pixels;

/// A lint rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Rule {
    /// A pixel with no neighbour of its own color. See [`orphan_pixels`].
    OrphanPixel,
    /// A pixel whose color is not in the palette. See [`off_palette`].
    OffPalette,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_ids_are_stable() {
        assert_eq!(Rule::OrphanPixel.id(), "orphan-pixel");
        assert_eq!(Rule::OffPalette.id(), "off-palette");
    }
}
