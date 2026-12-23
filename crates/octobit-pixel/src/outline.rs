use octobit_core::{BufferError, Connectivity, IndexedBuffer};

use crate::PixelError;

/// Which side of a shape's edge [`outline`] draws on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum OutlineSide {
    /// Transparent pixels next to the shape become the outline. The shape grows by one pixel.
    #[default]
    Outside,
    /// The shape's own pixels next to a transparent pixel become the outline. The shape keeps
    /// its size.
    Inside,
}

/// Draws a 1-pixel outline of palette index `index` around the shapes in `image`.
///
/// A shape is every pixel whose index is not `transparent`. With [`Connectivity::Four`] a
/// pixel is next to another one if it is left, right, above or below it; with
/// [`Connectivity::Eight`] the diagonal ones count too, which closes the corners. Pixels
/// outside the image count as neither transparent nor shape: the image's own border never
/// gets an outline, and an outside outline that would fall off the image is not drawn. The
/// size stays the same and the only index added is `index`.
///
/// # Errors
///
/// Returns [`PixelError::Buffer`] if the output does not fit in memory.
pub fn outline(
    image: &IndexedBuffer,
    index: u8,
    transparent: u8,
    side: OutlineSide,
    connectivity: Connectivity,
) -> Result<IndexedBuffer, PixelError> {
    let (width, height) = (image.width(), image.height());
    let source = image.pixels();
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(source.len())
        .map_err(|_| BufferError::TooLarge { width, height })?;
    pixels.extend_from_slice(source);

    let neighbours: &[(isize, isize)] = match connectivity {
        Connectivity::Four => &[(0, -1), (-1, 0), (1, 0), (0, 1)],
        Connectivity::Eight => &[
            (-1, -1),
            (0, -1),
            (1, -1),
            (-1, 0),
            (1, 0),
            (-1, 1),
            (0, 1),
            (1, 1),
        ],
    };
    // Outside, a transparent pixel looks for a shape pixel; inside, the other way round.
    let inside = side == OutlineSide::Inside;
    let (w, h) = (width as usize, height as usize);
    for y in 0..h {
        for x in 0..w {
            if (source[y * w + x] == transparent) == inside {
                continue;
            }
            let touches = neighbours.iter().any(|&(dx, dy)| {
                match (x.checked_add_signed(dx), y.checked_add_signed(dy)) {
                    (Some(nx), Some(ny)) if nx < w && ny < h => {
                        (source[ny * w + nx] == transparent) == inside
                    }
                    _ => false,
                }
            });
            if touches {
                pixels[y * w + x] = index;
            }
        }
    }
    Ok(IndexedBuffer::from_pixels(width, height, pixels)?)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn draw(rows: &[&str]) -> IndexedBuffer {
        let pixels = rows
            .iter()
            .flat_map(|row| row.bytes().map(|b| b - b'0'))
            .collect();
        IndexedBuffer::from_pixels(rows[0].len() as u32, rows.len() as u32, pixels).unwrap()
    }

    #[test]
    fn outside_with_four_and_eight_neighbours() {
        let dot = draw(&["00000", "00000", "00100", "00000", "00000"]);

        let four = outline(&dot, 9, 0, OutlineSide::Outside, Connectivity::Four).unwrap();
        assert_eq!(four, draw(&["00000", "00900", "09190", "00900", "00000"]));

        let eight = outline(&dot, 9, 0, OutlineSide::Outside, Connectivity::Eight).unwrap();
        assert_eq!(eight, draw(&["00000", "09990", "09190", "09990", "00000"]));
    }

    #[test]
    fn inside_with_four_and_eight_neighbours() {
        let block = draw(&["00000", "01110", "01110", "01110", "00000"]);

        let four = outline(&block, 9, 0, OutlineSide::Inside, Connectivity::Four).unwrap();
        assert_eq!(four, draw(&["00000", "09990", "09190", "09990", "00000"]));

        // A pixel that touches transparency only at a corner.
        let notch = draw(&["0111", "1111", "1111"]);
        let four = outline(&notch, 9, 0, OutlineSide::Inside, Connectivity::Four).unwrap();
        assert_eq!(four, draw(&["0911", "9111", "1111"]));
        let eight = outline(&notch, 9, 0, OutlineSide::Inside, Connectivity::Eight).unwrap();
        assert_eq!(eight, draw(&["0911", "9911", "1111"]));
    }

    #[test]
    fn the_image_border_is_not_an_edge() {
        let full = draw(&["11", "11"]);
        for side in [OutlineSide::Outside, OutlineSide::Inside] {
            let outlined = outline(&full, 9, 0, side, Connectivity::Eight).unwrap();
            assert_eq!(outlined, full);
        }

        let corner = draw(&["10", "00"]);
        let outlined = outline(&corner, 9, 0, OutlineSide::Outside, Connectivity::Eight).unwrap();
        assert_eq!(outlined, draw(&["19", "99"]));
    }

    #[test]
    fn any_index_can_be_transparent() {
        let image = draw(&["555", "525", "555"]);
        let outlined = outline(&image, 7, 5, OutlineSide::Outside, Connectivity::Four).unwrap();
        assert_eq!(outlined, draw(&["575", "727", "575"]));
    }

    fn any_image() -> impl Strategy<Value = IndexedBuffer> {
        (1u32..12, 1u32..12).prop_flat_map(|(width, height)| {
            proptest::collection::vec(0u8..4, (width * height) as usize)
                .prop_map(move |pixels| IndexedBuffer::from_pixels(width, height, pixels).unwrap())
        })
    }

    fn any_connectivity() -> impl Strategy<Value = Connectivity> {
        prop_oneof![Just(Connectivity::Four), Just(Connectivity::Eight)]
    }

    proptest! {
        #[test]
        fn only_edge_pixels_change_and_only_to_the_outline(
            image in any_image(),
            index in 0u8..6,
            transparent in 0u8..4,
            connectivity in any_connectivity(),
        ) {
            let (w, h) = (image.width() as i64, image.height() as i64);
            let at = |x: i64, y: i64| {
                (0..w).contains(&x) && (0..h).contains(&y)
            }
            .then(|| image.pixels()[(y * w + x) as usize]);
            let touches = |x: i64, y: i64, wanted_transparent: bool| {
                (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx, dy))).any(|(dx, dy)| {
                    let diagonal = dx != 0 && dy != 0;
                    (dx, dy) != (0, 0)
                        && !(diagonal && connectivity == Connectivity::Four)
                        && at(x + dx, y + dy).is_some_and(|p| (p == transparent) == wanted_transparent)
                })
            };

            for side in [OutlineSide::Outside, OutlineSide::Inside] {
                let outlined = outline(&image, index, transparent, side, connectivity).unwrap();
                prop_assert_eq!((outlined.width(), outlined.height()), (image.width(), image.height()));
                for change in image.diff(&outlined).unwrap() {
                    let (x, y) = (i64::from(change.x), i64::from(change.y));
                    let old = image.get(change.x, change.y).unwrap();
                    prop_assert_eq!(change.index, index);
                    match side {
                        OutlineSide::Outside => {
                            // Outside never changes a shape pixel, only transparent ones next to it.
                            prop_assert_eq!(old, transparent);
                            prop_assert!(touches(x, y, false));
                        }
                        OutlineSide::Inside => {
                            // Inside never changes a transparent pixel, only shape pixels at the edge.
                            prop_assert_ne!(old, transparent);
                            prop_assert!(touches(x, y, true));
                        }
                    }
                }
            }
        }
    }
}
