use crate::indexed::push;
use crate::{BufferError, IndexedBuffer, PixelChange};

/// An image placed on a canvas at an offset, to compare the canvas with.
///
/// The image uses the canvas palette. Pixels with the [`skip`](Self::skip) index mean "no
/// pixel here" and do not count. The offset is never negative, so the image can only reach
/// past the right and bottom edges of the canvas; those parts are clipped.
///
/// ```
/// use octobit_core::{IndexedBuffer, Template};
///
/// let image = IndexedBuffer::from_pixels(2, 1, vec![1, 0])?;
/// let mut canvas = IndexedBuffer::new(4, 4, 0)?;
/// let template = Template::new(&image, 1, 1).skip(0);
///
/// let progress = template.progress(&canvas)?;
/// assert_eq!((progress.matched, progress.total), (0, 1));
///
/// canvas.apply(&progress.remaining)?;
/// assert_eq!(template.progress(&canvas)?.matched, 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Template<'a> {
    image: &'a IndexedBuffer,
    x: u32,
    y: u32,
    skip: Option<u8>,
}

/// How much of a [`Template`] a canvas already shows. [`Template::progress`] returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// Template pixels that the canvas already matches.
    pub matched: usize,
    /// Template pixels that count: not skipped and inside the canvas.
    pub total: usize,
    /// Canvas pixels that still differ, in row order, each with the template index.
    /// Applying them with [`IndexedBuffer::apply`] completes the template.
    pub remaining: Vec<PixelChange>,
}

impl<'a> Template<'a> {
    /// Places `image` with its top left corner at (`x`, `y`) on the canvas.
    pub fn new(image: &'a IndexedBuffer, x: u32, y: u32) -> Self {
        Self {
            image,
            x,
            y,
            skip: None,
        }
    }

    /// Makes template pixels with `index` not count, for example a transparent palette index.
    pub fn skip(self, index: u8) -> Self {
        Self {
            skip: Some(index),
            ..self
        }
    }

    /// Compares the template with `canvas`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the pixels that differ do not fit in memory. A
    /// change takes 12 bytes, so their list can be 12 times as large as the canvas.
    pub fn progress(&self, canvas: &IndexedBuffer) -> Result<Progress, BufferError> {
        let mut progress = Progress {
            matched: 0,
            total: 0,
            remaining: Vec::new(),
        };
        self.for_each_row(canvas, |y, x, template_row, canvas_row| {
            for ((&t, &c), x) in template_row.iter().zip(canvas_row).zip(x..) {
                if Some(t) == self.skip {
                    continue;
                }
                progress.total += 1;
                if c == t {
                    progress.matched += 1;
                } else {
                    let change = PixelChange { x, y, index: t };
                    push(&mut progress.remaining, change, canvas)?;
                }
            }
            Ok(())
        })?;
        Ok(progress)
    }

    /// Returns the pixels that matched the template in `before` and differ in `after`, in row
    /// order, each with the template index. Applying them to `after` repairs the damage.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if `before` and `after` have different sizes and
    /// [`BufferError::TooLarge`] if the changes do not fit in memory.
    pub fn damage(
        &self,
        before: &IndexedBuffer,
        after: &IndexedBuffer,
    ) -> Result<Vec<PixelChange>, BufferError> {
        if (before.width(), before.height()) != (after.width(), after.height()) {
            return Err(BufferError::SizeMismatch);
        }
        let width = after.width() as usize;
        let mut changes = Vec::new();
        self.for_each_row(before, |y, x, template_row, before_row| {
            let start = y as usize * width + x as usize;
            let Some(after_row) = after.pixels().get(start..start + template_row.len()) else {
                return Ok(());
            };
            for (((&t, &b), &a), x) in template_row.iter().zip(before_row).zip(after_row).zip(x..) {
                if Some(t) != self.skip && b == t && a != t {
                    push(&mut changes, PixelChange { x, y, index: t }, after)?;
                }
            }
            Ok(())
        })?;
        Ok(changes)
    }

    /// Calls `f` for every template row that overlaps `canvas`, with the canvas row, the
    /// canvas column of the first pixel, the visible part of the template row and the
    /// canvas pixels under it. Stops at the first error.
    fn for_each_row(
        &self,
        canvas: &IndexedBuffer,
        mut f: impl FnMut(u32, u32, &[u8], &[u8]) -> Result<(), BufferError>,
    ) -> Result<(), BufferError> {
        let (canvas_width, canvas_height) = (canvas.width(), canvas.height());
        if self.x >= canvas_width || self.y >= canvas_height {
            return Ok(());
        }
        // Both differences are positive, so the visible part never overflows.
        let cols = self.image.width().min(canvas_width - self.x) as usize;
        let rows = self.image.height().min(canvas_height - self.y);
        let template_rows = self
            .image
            .pixels()
            .chunks_exact(self.image.width() as usize);
        let canvas_rows = canvas
            .pixels()
            .chunks_exact(canvas_width as usize)
            .skip(self.y as usize);
        let x = self.x as usize;
        for ((template_row, canvas_row), y) in
            template_rows.zip(canvas_rows).zip(self.y..self.y + rows)
        {
            if let (Some(t), Some(c)) = (template_row.get(..cols), canvas_row.get(x..x + cols)) {
                f(y, self.x, t, c)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    const SKIP: u8 = 3;

    fn buffer(width: u32, height: u32, pixels: &[u8]) -> IndexedBuffer {
        IndexedBuffer::from_pixels(width, height, pixels.to_vec()).unwrap()
    }

    #[test]
    fn progress_counts_matched_and_lists_remaining_in_row_order() {
        let image = buffer(2, 2, &[1, 2, SKIP, 1]);
        let canvas = buffer(3, 3, &[0, 0, 0, 0, 1, 0, 0, 0, 0]);
        let template = Template::new(&image, 1, 1).skip(SKIP);

        assert_eq!(
            template.progress(&canvas).unwrap(),
            Progress {
                matched: 1,
                total: 3,
                remaining: vec![
                    PixelChange {
                        x: 2,
                        y: 1,
                        index: 2
                    },
                    PixelChange {
                        x: 2,
                        y: 2,
                        index: 1
                    },
                ],
            }
        );
    }

    #[test]
    fn without_skip_every_pixel_counts() {
        let image = buffer(2, 1, &[SKIP, SKIP]);
        let canvas = IndexedBuffer::new(2, 1, 0).unwrap();

        assert_eq!(
            Template::new(&image, 0, 0).progress(&canvas).unwrap().total,
            2
        );
        assert_eq!(
            Template::new(&image, 0, 0)
                .skip(SKIP)
                .progress(&canvas)
                .unwrap()
                .total,
            0
        );
    }

    #[test]
    fn clips_the_template_at_the_canvas_edges() {
        let image = buffer(3, 2, &[1, 1, 1, 1, 1, 1]);
        let canvas = IndexedBuffer::new(4, 3, 0).unwrap();

        let progress = Template::new(&image, 2, 2).progress(&canvas).unwrap();
        assert_eq!((progress.matched, progress.total), (0, 2));
        assert_eq!(
            progress.remaining,
            vec![
                PixelChange {
                    x: 2,
                    y: 2,
                    index: 1
                },
                PixelChange {
                    x: 3,
                    y: 2,
                    index: 1
                },
            ]
        );
    }

    #[test]
    fn template_far_outside_the_canvas_has_nothing_to_do() {
        let image = buffer(2, 2, &[1, 1, 1, 1]);
        let canvas = IndexedBuffer::new(4, 4, 0).unwrap();

        for (x, y) in [
            (4, 0),
            (0, 4),
            (u32::MAX, 0),
            (0, u32::MAX),
            (u32::MAX, u32::MAX),
        ] {
            let template = Template::new(&image, x, y);
            assert_eq!(template.progress(&canvas).unwrap().total, 0);
            assert_eq!(template.damage(&canvas, &canvas), Ok(Vec::new()));
        }
    }

    #[test]
    fn damage_lists_pixels_that_matched_and_now_differ() {
        let image = buffer(3, 1, &[1, 2, SKIP]);
        let before = buffer(4, 1, &[0, 1, 0, 0]);
        let after = buffer(4, 1, &[0, 0, 5, 5]);
        let template = Template::new(&image, 1, 0).skip(SKIP);

        // (2, 0) did not match before and (3, 0) is skipped, so only (1, 0) is damage.
        assert_eq!(
            template.damage(&before, &after),
            Ok(vec![PixelChange {
                x: 1,
                y: 0,
                index: 1
            }])
        );
    }

    #[test]
    fn damage_rejects_buffers_of_different_sizes() {
        let image = buffer(1, 1, &[1]);
        let a = IndexedBuffer::new(2, 3, 0).unwrap();
        let b = IndexedBuffer::new(3, 2, 0).unwrap();

        assert_eq!(
            Template::new(&image, 0, 0).damage(&a, &b),
            Err(BufferError::SizeMismatch)
        );
    }

    fn pixels(width: u32, height: u32) -> impl Strategy<Value = IndexedBuffer> {
        vec(0u8..5, (width * height) as usize)
            .prop_map(move |p| IndexedBuffer::from_pixels(width, height, p).unwrap())
    }

    /// A template image, an offset that may put it partly or fully outside the canvas, and
    /// two canvases of one size.
    fn case() -> impl Strategy<Value = (IndexedBuffer, u32, u32, IndexedBuffer, IndexedBuffer)> {
        (1u32..10, 1u32..10, 1u32..14, 1u32..14).prop_flat_map(|(tw, th, cw, ch)| {
            let offset = prop_oneof![0u32..16, Just(u32::MAX - 1), Just(u32::MAX)];
            (
                pixels(tw, th),
                offset.clone(),
                offset,
                pixels(cw, ch),
                pixels(cw, ch),
            )
        })
    }

    /// Whether the template wants `index` at canvas pixel (`x`, `y`), checked per pixel.
    fn wanted(image: &IndexedBuffer, tx: u32, ty: u32, x: u32, y: u32) -> Option<u8> {
        let index = image.get(x.checked_sub(tx)?, y.checked_sub(ty)?)?;
        (index != SKIP).then_some(index)
    }

    proptest! {
        #[test]
        fn applying_remaining_completes_the_template(
            (image, x, y, mut canvas, _) in case()
        ) {
            let template = Template::new(&image, x, y).skip(SKIP);
            let progress = template.progress(&canvas).unwrap();
            prop_assert_eq!(progress.matched + progress.remaining.len(), progress.total);
            prop_assert!(progress.remaining.iter().all(|c| c.index != SKIP));
            let mut total = 0;
            for py in 0..canvas.height() {
                for px in 0..canvas.width() {
                    total += usize::from(wanted(&image, x, y, px, py).is_some());
                }
            }
            prop_assert_eq!(progress.total, total);

            canvas.apply(&progress.remaining).unwrap();
            let done = template.progress(&canvas).unwrap();
            prop_assert_eq!(done.matched, done.total);
            prop_assert_eq!(done.total, progress.total);
            prop_assert!(done.remaining.is_empty());
        }

        #[test]
        fn damage_is_every_pixel_that_matched_and_now_differs(
            (image, x, y, before, after) in case()
        ) {
            let template = Template::new(&image, x, y).skip(SKIP);
            let mut expected = Vec::new();
            for py in 0..before.height() {
                for px in 0..before.width() {
                    if let Some(index) = wanted(&image, x, y, px, py)
                        && before.get(px, py) == Some(index)
                        && after.get(px, py) != Some(index)
                    {
                        expected.push(PixelChange { x: px, y: py, index });
                    }
                }
            }
            let damage = template.damage(&before, &after).unwrap();
            prop_assert_eq!(&damage, &expected);

            let mut repaired = after.clone();
            repaired.apply(&damage).unwrap();
            for py in 0..before.height() {
                for px in 0..before.width() {
                    if let Some(index) = wanted(&image, x, y, px, py)
                        && before.get(px, py) == Some(index)
                    {
                        prop_assert_eq!(repaired.get(px, py), Some(index));
                    }
                }
            }
        }
    }
}
