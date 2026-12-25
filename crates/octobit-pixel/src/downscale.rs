use octobit_core::{LinearRgb, Rgba8, RgbaBuffer};

use crate::linear::{add, scale};
use crate::{PixelError, filled, with_room};

/// Shrinks `image` to `width` x `height` pixels.
///
/// Every output pixel is the average of the source area it covers. A source pixel that an
/// output pixel covers only in part counts with that part, so any ratio works, not only whole
/// numbers. Colors are averaged in linear light and weighted by alpha: a black and white
/// checkerboard turns into the gray it looks like from afar, not a darker one, and a fully
/// transparent pixel adds no color. An output pixel whose alpha rounds to 0 is
/// [`Rgba8::TRANSPARENT`].
///
/// # Errors
///
/// Returns [`PixelError::InvalidSize`] if `width` or `height` is zero or larger than the image,
/// and [`PixelError::Buffer`] if the output or the row sums do not fit in memory.
pub fn downscale(image: &RgbaBuffer, width: u32, height: u32) -> Result<RgbaBuffer, PixelError> {
    if width == 0 || height == 0 || width > image.width() || height > image.height() {
        return Err(PixelError::InvalidSize { width, height });
    }
    let sums = || filled(width as usize, Sum::default(), width, height);
    let mut columns = with_room(image.width() as usize, width, height)?;
    columns.extend(spans(image.width(), width));
    // Weights count in units of 1 / (target size) of a source pixel, so a whole output pixel
    // collects a weight of `image.width() * image.height()`.
    let area = (f64::from(image.width()) * f64::from(image.height())) as f32;

    let mut output = RgbaBuffer::new(width, height, Rgba8::TRANSPARENT)?;
    let mut row_sums = sums()?;
    let mut current = sums()?;
    let mut next = sums()?;
    let mut output_row = 0;

    let (pixels, _) = image.as_bytes().as_chunks::<4>();
    let rows = spans(image.height(), height);
    for (source_row, row) in pixels.chunks_exact(image.width() as usize).zip(rows) {
        // A new output row starts, so the previous one has all its source rows.
        if row.index > output_row {
            write_row(&mut output, output_row, &current, area)?;
            std::mem::swap(&mut current, &mut next);
            next.fill(Sum::default());
            output_row = row.index;
        }

        row_sums.fill(Sum::default());
        for (&[r, g, b, a], column) in source_row.iter().zip(&columns) {
            let pixel = Sum::premultiplied(Rgba8::new(r, g, b, a));
            row_sums[column.index as usize].add(pixel, column.first);
            if column.second > 0.0 {
                row_sums[column.index as usize + 1].add(pixel, column.second);
            }
        }

        for (x, &sum) in row_sums.iter().enumerate() {
            current[x].add(sum, row.first);
            if row.second > 0.0 {
                next[x].add(sum, row.second);
            }
        }
    }
    write_row(&mut output, output_row, &current, area)?;
    Ok(output)
}

/// How one source column or row splits between output pixels: `first` goes to the output
/// pixel `index` and `second` to the one after it. A source pixel is never wider than an
/// output pixel, so it touches at most two of them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    index: u32,
    first: f32,
    second: f32,
}

/// Splits `source` pixels into `target` output pixels. In units of 1 / `target` of a source
/// pixel, source pixel `i` covers `[i * target, (i + 1) * target)` and output pixel `j`
/// covers `[j * source, (j + 1) * source)`, so all borders are whole numbers.
fn spans(source: u32, target: u32) -> impl Iterator<Item = Span> {
    let (source, target) = (u64::from(source), u64::from(target));
    (0..source).map(move |i| {
        let start = i * target;
        let index = start / source;
        let border = (index + 1) * source;
        let first = border.min(start + target) - start;
        Span {
            index: index as u32,
            first: first as f32,
            second: (target - first) as f32,
        }
    })
}

/// A weighted sum of premultiplied linear colors: red, green and blue times alpha, and alpha.
#[derive(Debug, Clone, Copy, Default)]
struct Sum {
    color: LinearRgb,
    alpha: f32,
}

impl Sum {
    fn premultiplied(pixel: Rgba8) -> Self {
        let alpha = f32::from(pixel.a) / 255.0;
        Self {
            color: scale(pixel.to_linear(), alpha),
            alpha,
        }
    }

    fn add(&mut self, other: Self, weight: f32) {
        self.color = add(self.color, scale(other.color, weight));
        self.alpha += other.alpha * weight;
    }

    fn to_rgba(self, area: f32) -> Rgba8 {
        let alpha = (self.alpha / area * 255.0 + 0.5) as u8;
        if alpha == 0 {
            return Rgba8::TRANSPARENT;
        }
        Rgba8::from_linear(scale(self.color, 1.0 / self.alpha), alpha)
    }
}

fn write_row(output: &mut RgbaBuffer, y: u32, sums: &[Sum], area: f32) -> Result<(), PixelError> {
    for (x, sum) in (0..).zip(sums) {
        output.set(x, y, sum.to_rgba(area))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn image(width: u32, height: u32, colors: &[Rgba8]) -> RgbaBuffer {
        let bytes = colors.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
        RgbaBuffer::from_bytes(width, height, bytes).unwrap()
    }

    #[test]
    fn spans_split_pixels_at_borders() {
        // 5 source pixels into 2: each output pixel covers 2.5 source pixels.
        let span = |index, first, second| Span {
            index,
            first,
            second,
        };
        assert_eq!(
            spans(5, 2).collect::<Vec<_>>(),
            vec![
                span(0, 2.0, 0.0),
                span(0, 2.0, 0.0),
                span(0, 1.0, 1.0),
                span(1, 2.0, 0.0),
                span(1, 2.0, 0.0),
            ]
        );
    }

    #[test]
    fn averages_light_not_srgb_values() {
        let black = Rgba8::opaque(0, 0, 0);
        let white = Rgba8::opaque(255, 255, 255);
        let checkerboard = image(2, 2, &[black, white, white, black]);

        let gray = downscale(&checkerboard, 1, 1).unwrap();

        // Half the light of white is sRGB 188, not 128.
        assert_eq!(gray.get(0, 0), Some(Rgba8::opaque(188, 188, 188)));
    }

    #[test]
    fn weights_partly_covered_pixels() {
        // Output pixel 0 covers red, red and half of blue; pixel 1 the other half and two blues.
        let red = Rgba8::opaque(255, 0, 0);
        let blue = Rgba8::opaque(0, 0, 255);
        let row = image(5, 1, &[red, red, blue, blue, blue]);

        let small = downscale(&row, 2, 1).unwrap();

        let expected = Rgba8::from_linear(
            LinearRgb {
                r: 0.8,
                g: 0.0,
                b: 0.2,
            },
            255,
        );
        assert_eq!(small.get(0, 0), Some(expected));
        assert_eq!(small.get(1, 0), Some(blue));
    }

    #[test]
    fn transparent_pixels_add_no_color() {
        let red = Rgba8::opaque(255, 0, 0);
        let clear_green = Rgba8::new(0, 255, 0, 0);
        let pair = image(2, 1, &[red, clear_green]);

        let small = downscale(&pair, 1, 1).unwrap();

        assert_eq!(small.get(0, 0), Some(Rgba8::new(255, 0, 0, 128)));
        let clear = image(2, 1, &[clear_green, clear_green]);
        assert_eq!(
            downscale(&clear, 1, 1).unwrap().get(0, 0),
            Some(Rgba8::TRANSPARENT)
        );
    }

    #[test]
    fn rejects_sizes_outside_the_image() {
        let img = RgbaBuffer::new(4, 3, Rgba8::opaque(1, 2, 3)).unwrap();
        for (width, height) in [(0, 1), (1, 0), (5, 3), (4, 4)] {
            assert_eq!(
                downscale(&img, width, height),
                Err(PixelError::InvalidSize { width, height })
            );
        }
    }

    fn any_image() -> impl Strategy<Value = RgbaBuffer> {
        (1u32..12, 1u32..12).prop_flat_map(|(width, height)| {
            proptest::collection::vec(any::<u8>(), (width * height * 4) as usize)
                .prop_map(move |bytes| RgbaBuffer::from_bytes(width, height, bytes).unwrap())
        })
    }

    proptest! {
        #[test]
        fn same_size_keeps_every_visible_pixel(img in any_image()) {
            let copy = downscale(&img, img.width(), img.height()).unwrap();
            for y in 0..img.height() {
                for x in 0..img.width() {
                    let pixel = img.get(x, y).unwrap();
                    let expected = if pixel.a == 0 { Rgba8::TRANSPARENT } else { pixel };
                    prop_assert_eq!(copy.get(x, y), Some(expected));
                }
            }
        }

        #[test]
        fn one_color_stays_that_color(
            r in any::<u8>(), g in any::<u8>(), b in any::<u8>(),
            width in 1u32..40, height in 1u32..40,
            target_width in 1u32..40, target_height in 1u32..40,
        ) {
            prop_assume!(target_width <= width && target_height <= height);
            let color = Rgba8::opaque(r, g, b);
            let img = RgbaBuffer::new(width, height, color).unwrap();
            let small = downscale(&img, target_width, target_height).unwrap();
            for y in 0..target_height {
                for x in 0..target_width {
                    prop_assert_eq!(small.get(x, y), Some(color));
                }
            }
        }
    }
}
