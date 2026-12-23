//! Indexing RGBA images by exact color, for rules and exports that work on palette indices.

use std::collections::HashMap;

use octobit_core::{IndexedBuffer, MAX_COLORS, Palette, Rgba8, RgbaBuffer};

/// Gives each distinct color an index, in the order the colors first appear. Several images
/// can share one table, as frames of a GIF do.
#[derive(Debug, Default)]
pub struct ColorTable {
    /// Every color seen so far, by index.
    colors: Vec<Rgba8>,
    /// The index of each color. Only looked up, never iterated, so the order stays fixed.
    lookup: HashMap<[u8; 4], u8>,
    /// Whether every color with alpha 0 counts as one color, `[0, 0, 0, 0]`.
    merge_transparent: bool,
}

impl ColorTable {
    /// An empty table. With `merge_transparent`, all colors with alpha 0 share one index and
    /// the color `[0, 0, 0, 0]`; otherwise every RGBA value is its own color.
    pub fn new(merge_transparent: bool) -> ColorTable {
        ColorTable {
            merge_transparent,
            ..ColorTable::default()
        }
    }

    /// Returns the image as indices into this table, adding the colors it has not seen.
    ///
    /// Fails if the table would hold more than 256 colors, with a message ready to print. The
    /// table may then hold some of the image's colors.
    pub fn index(&mut self, image: &RgbaBuffer) -> Result<IndexedBuffer, String> {
        let (pixels, _) = image.as_bytes().as_chunks::<4>();
        let mut indices = Vec::new();
        indices
            .try_reserve_exact(pixels.len())
            .map_err(|_| "the image does not fit in memory".to_string())?;
        let mut last: Option<([u8; 4], u8)> = None;
        for &pixel in pixels {
            let key = if self.merge_transparent && pixel[3] == 0 {
                [0; 4]
            } else {
                pixel
            };
            let index = match last {
                Some((color, index)) if color == key => index,
                _ => self.index_of(key)?,
            };
            last = Some((key, index));
            indices.push(index);
        }
        IndexedBuffer::from_pixels(image.width(), image.height(), indices)
            .map_err(|e| e.to_string())
    }

    fn index_of(&mut self, key: [u8; 4]) -> Result<u8, String> {
        if let Some(&index) = self.lookup.get(&key) {
            return Ok(index);
        }
        let index = u8::try_from(self.colors.len()).map_err(|_| too_many_colors())?;
        let [r, g, b, a] = key;
        self.colors.push(Rgba8::new(r, g, b, a));
        self.lookup.insert(key, index);
        Ok(index)
    }

    /// The colors as a palette, or `None` before the first color.
    pub fn palette(&self) -> Option<Palette> {
        Palette::new(self.colors.clone()).ok()
    }
}

/// Indexes one image by exact color. See [`ColorTable::new`] for `merge_transparent`.
pub fn index_image(
    image: &RgbaBuffer,
    merge_transparent: bool,
) -> Result<(IndexedBuffer, Palette), String> {
    let mut table = ColorTable::new(merge_transparent);
    let pixels = table.index(image)?;
    // `RgbaBuffer` is never empty, so the table has at least one color.
    let palette = table
        .palette()
        .ok_or_else(|| "the image has no pixels".to_string())?;
    Ok((pixels, palette))
}

/// The message for an image with too many colors.
pub fn too_many_colors() -> String {
    format!("the image has more than {MAX_COLORS} colors")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(colors: &[Rgba8], width: u32) -> RgbaBuffer {
        let bytes = colors.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
        RgbaBuffer::from_bytes(width, colors.len() as u32 / width, bytes).unwrap()
    }

    #[test]
    fn colors_get_indices_in_order_of_first_appearance() {
        let (red, blue) = (Rgba8::opaque(255, 0, 0), Rgba8::opaque(0, 0, 255));
        let (pixels, palette) = index_image(&image(&[blue, red, blue, red], 2), true).unwrap();
        assert_eq!(pixels.pixels(), [0, 1, 0, 1]);
        assert_eq!(palette.colors(), [blue, red]);
    }

    #[test]
    fn transparent_colors_merge_only_when_asked() {
        let colors = [Rgba8::new(1, 2, 3, 0), Rgba8::new(4, 5, 6, 0)];
        let (pixels, palette) = index_image(&image(&colors, 2), true).unwrap();
        assert_eq!(pixels.pixels(), [0, 0]);
        assert_eq!(palette.colors(), [Rgba8::TRANSPARENT]);

        let (pixels, palette) = index_image(&image(&colors, 2), false).unwrap();
        assert_eq!(pixels.pixels(), [0, 1]);
        assert_eq!(palette.colors(), colors);
    }

    #[test]
    fn a_table_holds_at_most_256_colors() {
        let gray: Vec<Rgba8> = (0..=255).map(|v| Rgba8::opaque(v, v, v)).collect();
        let mut table = ColorTable::new(true);
        let pixels = table.index(&image(&gray, 16)).unwrap();
        assert_eq!(pixels.pixels()[255], 255);
        assert_eq!(table.palette().unwrap().colors().len(), 256);
        // The same colors again fit; one more does not.
        assert!(table.index(&image(&gray, 16)).is_ok());
        let more = image(&[Rgba8::opaque(1, 0, 0)], 1);
        assert_eq!(table.index(&more), Err(too_many_colors()));
    }

    #[test]
    fn frames_share_one_table() {
        let (red, blue) = (Rgba8::opaque(255, 0, 0), Rgba8::opaque(0, 0, 255));
        let mut table = ColorTable::new(true);
        let first = table.index(&image(&[red], 1)).unwrap();
        let second = table.index(&image(&[blue, red], 2)).unwrap();
        assert_eq!((first.pixels(), second.pixels()), (&[0][..], &[1, 0][..]));
        assert_eq!(table.palette().unwrap().colors(), [red, blue]);
    }
}
