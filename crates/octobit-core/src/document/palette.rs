//! The palette, the transparent index and the color mode.

use super::{Change, Document, DocumentError};
use crate::history::Edit;
use crate::{Palette, PixelFormat, Rgba8};

impl Document {
    /// Replaces the palette. Indexed pixels keep their indices and show the new colors.
    ///
    /// The transparent index stays as it is, even if the new palette is shorter.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::IndexOutOfPalette`] if an indexed pixel uses an index the new
    /// palette does not have, other than the transparent index. Nothing is clamped.
    pub fn set_palette(&mut self, palette: Palette) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        if palette == self.model.palette {
            return Ok(Vec::new());
        }
        let colors = palette.colors().len();
        // Every pixel is valid now, so only a shorter palette needs a look at the pixels.
        if colors < self.model.palette.colors().len()
            && let Some(index) = self
                .model
                .first_invalid_index(colors, self.model.transparent)
        {
            return Err(DocumentError::IndexOutOfPalette { index, colors });
        }
        self.try_record_one(Edit::Palette { palette })
    }

    /// Sets one color of the palette, which recolors every indexed pixel that uses it.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::IndexOutOfPalette`] if the palette has no color at `index`.
    pub fn set_palette_color(
        &mut self,
        index: u8,
        color: Rgba8,
    ) -> Result<Vec<Change>, DocumentError> {
        let colors = self.model.palette.colors().len();
        self.check_room(colors, size_of::<Rgba8>())?;
        let mut palette = self.model.palette.clone();
        if !palette.set(index, color) {
            return Err(DocumentError::IndexOutOfPalette { index, colors });
        }
        self.set_palette(palette)
    }

    /// Sets the index that indexed pixels use for "no pixel", or `None` to make every index
    /// a color.
    ///
    /// Pixels keep their indices. Pixels with the new index become transparent, and pixels
    /// with the old one show its palette color. That includes the empty pixels a cel got
    /// when it grew, so they may become visible.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::IndexOutOfPalette`] if pixels use the old transparent index
    /// and the palette has no color there.
    pub fn set_transparent_index(
        &mut self,
        index: Option<u8>,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        if index == self.model.transparent {
            return Ok(Vec::new());
        }
        let colors = self.model.palette.colors().len();
        if let Some(invalid) = self.model.first_invalid_index(colors, index) {
            return Err(DocumentError::IndexOutOfPalette {
                index: invalid,
                colors,
            });
        }
        self.try_record_one(Edit::Transparent { index })
    }

    /// Sets the color mode, the format a UI offers for new layers and for export. Existing
    /// layers keep their format.
    ///
    /// It takes a little memory and returns no error, so without it the program ends.
    pub fn set_color_mode(&mut self, format: PixelFormat) -> Vec<Change> {
        self.settle();
        if format == self.model.color_mode {
            return Vec::new();
        }
        self.history.reserve_step();
        self.record_one(Edit::ColorMode { format })
    }
}
