//! Selections as history keeps them: row spans or one bit per pixel, whichever is smaller.

use octobit_core::{BufferError, Mask, Selection, Span};

/// The bytes one span takes: three `i32`.
const SPAN_BYTES: usize = 12;

/// A selection stored in the smaller of two forms. A rectangle or an ellipse costs one span
/// of 12 bytes per row; a selection with many short runs, such as a magic wand on a dither
/// pattern, costs one bit per pixel of the rectangle around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saved {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    pixels: Pixels,
}

/// The selected pixels of a [`Saved`] selection, relative to its top left pixel.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pixels {
    /// The runs of selected pixels, row by row.
    Spans(Vec<Span>),
    /// One bit per pixel, row by row with no padding between rows, the first pixel in the
    /// lowest bit of the first byte.
    Bits(Vec<u8>),
}

impl Saved {
    /// Stores `selection`. The form depends only on the selection, so two selections are
    /// equal exactly when their stored forms are, since a selection is always cropped to its
    /// pixels.
    fn save(selection: &Selection) -> Result<Self, BufferError> {
        let mask = selection.mask();
        let (width, height) = (mask.width(), mask.height());
        let too_large = BufferError::TooLarge { width, height };
        let bits_len = mask.as_bytes().len().div_ceil(8);
        // Counting stops once spans would cost more than bits.
        let most = bits_len / SPAN_BYTES;
        let spans = mask.spans().take(most.saturating_add(1)).count();
        let pixels = if spans <= most {
            let mut list = Vec::new();
            list.try_reserve_exact(spans).map_err(|_| too_large)?;
            list.extend(mask.spans());
            Pixels::Spans(list)
        } else {
            let mut bits = Vec::new();
            bits.try_reserve_exact(bits_len).map_err(|_| too_large)?;
            let (chunks, rest) = mask.as_bytes().as_chunks::<8>();
            bits.extend(chunks.iter().map(|chunk| pack(chunk)));
            if !rest.is_empty() {
                bits.push(pack(rest));
            }
            Pixels::Bits(bits)
        };
        Ok(Self {
            x: selection.x(),
            y: selection.y(),
            width,
            height,
            pixels,
        })
    }

    /// Builds the selection again, equal to the one saved.
    fn restore(&self) -> Result<Selection, BufferError> {
        let mask = match &self.pixels {
            Pixels::Spans(spans) => {
                Mask::from_spans(self.width, self.height, spans.iter().copied())?
            }
            Pixels::Bits(bits) => {
                let (width, height) = (self.width, self.height);
                let too_large = BufferError::TooLarge { width, height };
                let len = (width as usize)
                    .checked_mul(height as usize)
                    .ok_or(too_large.clone())?;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(len).map_err(|_| too_large)?;
                bytes.extend(
                    bits.iter()
                        .flat_map(|&byte| (0..8).map(move |bit| (byte >> bit) & 1))
                        .take(len),
                );
                // The mask takes the bytes without copying them.
                Mask::from_bytes(width, height, bytes)?
            }
        };
        Selection::from_mask(mask, self.x, self.y)
    }
}

/// Packs up to 8 mask bytes into one byte, the first in the lowest bit.
fn pack(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .enumerate()
        .fold(0, |acc, (bit, &b)| acc | ((b & 1) << bit))
}

/// Stores the selection of an editor, `None` when nothing is selected.
pub(crate) fn save(selection: Option<&Selection>) -> Result<Option<Saved>, BufferError> {
    selection.map(Saved::save).transpose()
}

/// Builds a stored selection again.
pub(crate) fn restore(saved: Option<&Saved>) -> Result<Option<Selection>, BufferError> {
    saved.map(Saved::restore).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use octobit_core::{Rect, Style, ellipse, rectangle};
    use proptest::prelude::*;

    fn round_trip(selection: &Selection) -> Selection {
        let saved = Saved::save(selection).unwrap();
        saved.restore().unwrap()
    }

    /// Returns the bytes the stored pixels take.
    fn cost(saved: &Saved) -> usize {
        match &saved.pixels {
            Pixels::Spans(spans) => spans.len() * SPAN_BYTES,
            Pixels::Bits(bits) => bits.len(),
        }
    }

    /// A `width` by `height` checkerboard at (`x`, `y`): the worst case for spans.
    fn checkerboard(x: i32, y: i32, width: u32, height: u32) -> Selection {
        let bytes = (0..height)
            .flat_map(|row| (0..width).map(move |col| u8::from((row + col).is_multiple_of(2))))
            .collect();
        let mask = Mask::from_bytes(width, height, bytes).unwrap();
        Selection::from_mask(mask, x, y).unwrap()
    }

    #[test]
    fn a_rectangle_costs_one_span_per_row() {
        let big = Selection::from_spans(rectangle((0, 0), (4095, 4095), Style::Fill)).unwrap();
        let saved = Saved::save(&big).unwrap();
        assert!(matches!(&saved.pixels, Pixels::Spans(spans) if spans.len() == 4096));
        assert_eq!(cost(&saved), 48 << 10);
        assert_eq!(saved.restore().unwrap(), big);
    }

    #[test]
    fn a_checkerboard_costs_one_bit_per_pixel() {
        // 3x3 with 5 spans: 60 bytes of spans against 2 bytes of bits.
        let small = checkerboard(-5, -9, 3, 3);
        let saved = Saved::save(&small).unwrap();
        assert!(matches!(&saved.pixels, Pixels::Bits(bits) if bits.len() == 2));
        assert_eq!(saved.restore().unwrap(), small);

        // The largest selection, 64 Mi pixels, keeps 8 MiB instead of 384 MiB of spans. It
        // takes 10 s on `wasm32`, so a smaller one has to do there.
        let side: u32 = if cfg!(target_arch = "wasm32") {
            1024
        } else {
            8192
        };
        let big = checkerboard(i32::MIN, i32::MIN, side, side);
        let saved = Saved::save(&big).unwrap();
        assert_eq!(cost(&saved), side as usize * side as usize / 8);
        assert!(matches!(saved.pixels, Pixels::Bits(_)));
        assert_eq!(saved.restore().unwrap(), big);
    }

    #[test]
    fn the_smaller_form_wins_at_the_edge() {
        // One row of 96 pixels with 1, then 2 spans: 12 bytes of bits either way. Spans win a
        // tie, so one span is kept as a span and two as bits.
        let one = Selection::from_spans(rectangle((0, 0), (95, 0), Style::Fill)).unwrap();
        assert!(matches!(
            Saved::save(&one).unwrap().pixels,
            Pixels::Spans(_)
        ));
        let mut two = one.clone();
        let gap = Selection::from_spans(rectangle((50, 0), (50, 0), Style::Fill)).unwrap();
        two.subtract(&gap).unwrap();
        let saved = Saved::save(&two).unwrap();
        assert!(matches!(saved.pixels, Pixels::Bits(_)));
        assert_eq!(cost(&saved), 12);
        assert_eq!(saved.restore().unwrap(), two);
    }

    #[test]
    fn shapes_come_back_equal() {
        let canvas = Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        };
        let mut ring = Selection::from_spans(ellipse((3, 5), (40, 30), Style::Fill)).unwrap();
        let hole = Selection::from_spans(ellipse((10, 10), (20, 20), Style::Fill)).unwrap();
        ring.subtract(&hole).unwrap();
        assert_eq!(round_trip(&ring), ring);

        // Off the canvas, at negative positions.
        let mut far = ring.clone();
        far.translate(-100, -7).unwrap();
        assert_eq!(round_trip(&far), far);

        let mut inverted = ring.clone();
        inverted.invert(canvas).unwrap();
        assert_eq!(round_trip(&inverted), inverted);
    }

    #[test]
    fn nothing_selected() {
        assert_eq!(save(None).unwrap(), None);
        assert_eq!(restore(None).unwrap(), None);
        let empty = Selection::empty();
        assert_eq!(round_trip(&empty), empty);
    }

    proptest! {
        #[test]
        fn any_mask_comes_back_equal_in_the_smaller_form(
            width in 1u32..40,
            height in 1u32..12,
            seed in any::<u64>(),
            density in 0u64..4,
            x in any::<i32>(),
            y in any::<i32>(),
        ) {
            // A deterministic pattern: each pixel is in with chance density / 4.
            let bytes: Vec<u8> = (0..u64::from(width) * u64::from(height))
                .map(|i| {
                    let h = (i ^ seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 62;
                    u8::from(h < density)
                })
                .collect();
            let mask = Mask::from_bytes(width, height, bytes).unwrap();
            let x = x.min(i32::MAX - 40);
            let y = y.min(i32::MAX - 12);
            let selection = Selection::from_mask(mask, x, y).unwrap();
            let saved = Saved::save(&selection).unwrap();
            prop_assert_eq!(saved.restore().unwrap(), selection.clone());
            let m = selection.mask();
            let spans = m.spans().count() * SPAN_BYTES;
            let bits = m.as_bytes().len().div_ceil(8);
            prop_assert_eq!(cost(&saved), spans.min(bits));
        }
    }
}
