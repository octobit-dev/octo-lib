use octobit_core::{BufferError, IndexedBuffer};

use crate::{PixelError, with_room};

/// Enlarges `image` by a whole number: every pixel becomes a `factor` x `factor` block of the
/// same palette index.
///
/// This is nearest neighbour scaling, so edges stay sharp and no new index appears. A factor
/// of 1 returns a copy.
///
/// # Errors
///
/// Returns [`PixelError::InvalidFactor`] if `factor` is zero, and [`PixelError::Buffer`] with
/// [`BufferError::TooLarge`] if the output size does not fit in `u32` or in memory.
pub fn upscale(image: &IndexedBuffer, factor: u32) -> Result<IndexedBuffer, PixelError> {
    if factor == 0 {
        return Err(PixelError::InvalidFactor { factor });
    }
    if factor == 1 {
        let (width, height) = (image.width(), image.height());
        let mut pixels = with_room(image.pixels().len(), width, height)?;
        pixels.extend_from_slice(image.pixels());
        return Ok(IndexedBuffer::from_pixels(width, height, pixels)?);
    }
    let (width, height, mut pixels) = output(image, factor)?;
    let row_len = width as usize;
    let block = factor as usize;
    for row in image.pixels().chunks_exact(image.width() as usize) {
        // Build the output row once, then repeat it `factor - 1` times.
        let start = pixels.len();
        for &index in row {
            pixels.extend(std::iter::repeat_n(index, block));
        }
        for _ in 1..factor {
            pixels.extend_from_within(start..start + row_len);
        }
    }
    Ok(IndexedBuffer::from_pixels(width, height, pixels)?)
}

/// Doubles both sides of `image` with Scale2x, also known as EPX or AdvMAME2x.
///
/// Every pixel P becomes a 2x2 block. Where two neighbours of P meet at a corner of P and
/// match, that corner takes their index, which rounds off diagonal staircases. Otherwise the
/// block is P, as in [`upscale`] by 2. With A above, B right, C left and D below P, the
/// top-left output is A if `C == A`, `C != D` and `A != B`; the other three corners follow by
/// symmetry. At the image edge a missing neighbour counts as P itself.
///
/// Scale2x compares palette indices, never colors, so every output index is P or one of its
/// four neighbours and no new index appears. Apply it twice for 4x.
///
/// # Errors
///
/// Returns [`PixelError::Buffer`] with [`BufferError::TooLarge`] if the output size does not
/// fit in `u32` or in memory.
pub fn scale2x(image: &IndexedBuffer) -> Result<IndexedBuffer, PixelError> {
    let (width, height, mut pixels) = output(image, 2)?;
    let rows = image.pixels().chunks_exact(image.width() as usize);
    // The row above and below each row, with the first and last row standing in for the
    // missing ones at the edges.
    let ups = rows.clone().take(1).chain(rows.clone());
    let downs = rows.clone().skip(1).chain(rows.clone().last());
    let mut bottom = with_room(width as usize, width, height)?;
    for ((row, up), down) in rows.zip(ups).zip(downs) {
        bottom.clear();
        let lefts = row.first().into_iter().chain(row);
        let rights = row.iter().skip(1).chain(row.last());
        for ((((&p, &a), &d), &c), &b) in row.iter().zip(up).zip(down).zip(lefts).zip(rights) {
            let corner =
                |x: u8, y: u8, z: u8, w: u8| if x == y && x != z && y != w { x } else { p };
            pixels.push(corner(c, a, d, b));
            pixels.push(corner(b, a, d, c));
            bottom.push(corner(c, d, a, b));
            bottom.push(corner(b, d, a, c));
        }
        pixels.extend_from_slice(&bottom);
    }
    Ok(IndexedBuffer::from_pixels(width, height, pixels)?)
}

/// Returns the size of `image` scaled by `factor` and an empty pixel vector with room for it.
fn output(image: &IndexedBuffer, factor: u32) -> Result<(u32, u32, Vec<u8>), PixelError> {
    let too_large = BufferError::TooLarge {
        width: image.width().saturating_mul(factor),
        height: image.height().saturating_mul(factor),
    };
    let (Some(width), Some(height)) = (
        image.width().checked_mul(factor),
        image.height().checked_mul(factor),
    ) else {
        return Err(too_large.into());
    };
    let len = (width as usize)
        .checked_mul(height as usize)
        .ok_or(too_large)?;
    let pixels = with_room(len, width, height)?;
    Ok((width, height, pixels))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn image(width: u32, height: u32, pixels: &[u8]) -> IndexedBuffer {
        IndexedBuffer::from_pixels(width, height, pixels.to_vec()).unwrap()
    }

    #[test]
    fn upscale_makes_blocks() {
        let img = image(2, 1, &[1, 2]);
        let big = upscale(&img, 3).unwrap();
        assert_eq!((big.width(), big.height()), (6, 3));
        assert_eq!(big.pixels(), &[1, 1, 1, 2, 2, 2].repeat(3)[..]);
    }

    #[test]
    fn upscale_by_one_copies() {
        let img = image(2, 2, &[1, 2, 3, 4]);
        assert_eq!(upscale(&img, 1).unwrap(), img);
    }

    #[test]
    fn upscale_by_zero_fails() {
        let img = image(1, 1, &[0]);
        assert_eq!(
            upscale(&img, 0),
            Err(PixelError::InvalidFactor { factor: 0 })
        );
    }

    #[test]
    fn upscale_overflow_fails() {
        let img = image(3, 1, &[0, 0, 0]);
        assert_eq!(
            upscale(&img, u32::MAX / 2),
            Err(PixelError::Buffer(BufferError::TooLarge {
                width: u32::MAX,
                height: u32::MAX / 2,
            }))
        );
        // Fits in u32 on both sides, but not in memory.
        let img = image(1, 1, &[0]);
        assert!(matches!(
            upscale(&img, u32::MAX),
            Err(PixelError::Buffer(BufferError::TooLarge { .. }))
        ));
    }

    #[test]
    fn scale2x_rounds_a_diagonal() {
        // A staircase of 1 on 0:
        // 1 0
        // 1 1
        let img = image(2, 2, &[1, 0, 1, 1]);
        let big = scale2x(&img).unwrap();
        // The 0 pixel has A = 0 (edge), B = 0 (edge), C = 1, D = 1. Its bottom-left corner
        // takes 1 from C and D; the other corners stay 0.
        #[rustfmt::skip]
        let expected = [
            1, 1, 0, 0,
            1, 1, 1, 0,
            1, 1, 1, 1,
            1, 1, 1, 1,
        ];
        assert_eq!((big.width(), big.height()), (4, 4));
        assert_eq!(big.pixels(), &expected[..]);
    }

    #[test]
    fn scale2x_keeps_a_lone_pixel() {
        let img = image(3, 3, &[0, 0, 0, 0, 5, 0, 0, 0, 0]);
        let big = scale2x(&img).unwrap();
        assert_eq!(big, upscale(&img, 2).unwrap());
    }

    fn any_image() -> impl Strategy<Value = IndexedBuffer> {
        (1u32..10, 1u32..10, 1u8..5).prop_flat_map(|(width, height, colors)| {
            proptest::collection::vec(0..colors, (width * height) as usize)
                .prop_map(move |pixels| IndexedBuffer::from_pixels(width, height, pixels).unwrap())
        })
    }

    /// The four neighbours of (`x`, `y`), clamped at the edges, and the pixel itself.
    fn neighbourhood(img: &IndexedBuffer, x: u32, y: u32) -> [u8; 5] {
        let at = |x: u32, y: u32| img.get(x, y).unwrap();
        [
            at(x, y),
            at(x, y.saturating_sub(1)),
            at((x + 1).min(img.width() - 1), y),
            at(x.saturating_sub(1), y),
            at(x, (y + 1).min(img.height() - 1)),
        ]
    }

    proptest! {
        #[test]
        fn upscale_repeats_every_pixel(img in any_image(), factor in 1u32..6) {
            let big = upscale(&img, factor).unwrap();
            prop_assert_eq!(
                (big.width(), big.height()),
                (img.width() * factor, img.height() * factor)
            );
            for y in 0..big.height() {
                for x in 0..big.width() {
                    prop_assert_eq!(big.get(x, y), img.get(x / factor, y / factor));
                }
            }
        }

        #[test]
        fn upscale_composes(img in any_image(), a in 1u32..4, b in 1u32..4) {
            let twice = upscale(&upscale(&img, a).unwrap(), b).unwrap();
            prop_assert_eq!(twice, upscale(&img, a * b).unwrap());
        }

        #[test]
        fn scale2x_takes_p_or_a_neighbour(img in any_image()) {
            let big = scale2x(&img).unwrap();
            prop_assert_eq!((big.width(), big.height()), (img.width() * 2, img.height() * 2));
            for y in 0..big.height() {
                for x in 0..big.width() {
                    let near = neighbourhood(&img, x / 2, y / 2);
                    prop_assert!(near.contains(&big.get(x, y).unwrap()));
                }
            }
        }

        #[test]
        fn scale2x_adds_no_index(img in any_image()) {
            let big = scale2x(&img).unwrap();
            for index in big.pixels() {
                prop_assert!(img.pixels().contains(index));
            }
        }

        #[test]
        fn scale2x_keeps_a_flat_image(
            width in 1u32..10,
            height in 1u32..10,
            index in any::<u8>(),
        ) {
            let img = IndexedBuffer::new(width, height, index).unwrap();
            let big = scale2x(&img).unwrap();
            prop_assert!(big.pixels().iter().all(|&i| i == index));
        }
    }
}
