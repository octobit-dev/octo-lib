//! Selections: masks built from shapes and colors, and set operations on them.

use std::collections::TryReserveError;
use std::iter::FusedIterator;

use crate::indexed::pixel_count;
use crate::{BufferError, Connectivity, IndexedBuffer, Mask, Rect, Span};

impl Mask {
    /// Creates a mask with no pixels.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::ZeroSize`] if `width` or `height` is zero and
    /// [`BufferError::TooLarge`] if the mask does not fit in memory.
    pub fn empty(width: u32, height: u32) -> Result<Self, BufferError> {
        let len = pixel_count(width, height)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| BufferError::TooLarge { width, height })?;
        bytes.resize(len, 0);
        Ok(Self {
            width,
            height,
            bytes,
            count: 0,
        })
    }

    /// Creates a mask of the pixels in `spans`, for example a selection from
    /// [`rectangle()`](crate::rectangle()), [`ellipse()`](crate::ellipse()) or
    /// [`polygon()`](crate::polygon()). Pixels past the edges of the mask are left out.
    ///
    /// The cost is one step per span plus one per pixel inside the mask. Shapes reach past
    /// the canvas without limit, so [`clip`](crate::Ellipse::clip) them to the mask first:
    /// then they cost time for their rows on the canvas only.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::ZeroSize`] if `width` or `height` is zero and
    /// [`BufferError::TooLarge`] if the mask does not fit in memory.
    ///
    /// ```
    /// use octobit_core::{Mask, Rect, Style, ellipse, polygon};
    ///
    /// let canvas = Rect { x: 0, y: 0, width: 8, height: 8 };
    /// let circle = Mask::from_spans(8, 8, ellipse((0, 0), (4, 4), Style::Fill).clip(canvas))?;
    /// assert_eq!(circle.count(), 21);
    ///
    /// // A lasso partly off the canvas keeps the pixels on it.
    /// let lasso = polygon(&[(4, 4), (12, 4), (4, 12)], Style::Fill)?.clip(canvas);
    /// assert_eq!(Mask::from_spans(8, 8, lasso)?.count(), 16);
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn from_spans(
        width: u32,
        height: u32,
        spans: impl IntoIterator<Item = Span>,
    ) -> Result<Self, BufferError> {
        let mut mask = Self::empty(width, height)?;
        let w = width as usize;
        for span in spans {
            let Some((y, left, right)) = span.within(width, height) else {
                continue;
            };
            let row = y as usize * w;
            if let Some(pixels) = mask
                .bytes
                .get_mut(row + left as usize..=row + right as usize)
            {
                pixels.fill(1);
            }
        }
        mask.recount();
        Ok(mask)
    }

    /// Creates a mask of every pixel of `buffer` with palette index `index`: a magic wand
    /// that ignores whether the pixels touch.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the mask does not fit in memory.
    pub fn from_index(buffer: &IndexedBuffer, index: u8) -> Result<Self, BufferError> {
        let (width, height) = (buffer.width(), buffer.height());
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(buffer.pixels().len())
            .map_err(|_| BufferError::TooLarge { width, height })?;
        bytes.extend(buffer.pixels().iter().map(|&p| u8::from(p == index)));
        Ok(Self::with_count(width, height, bytes))
    }

    /// Creates a mask of the pixels of `buffer` that a flood fill from (`x`, `y`) reaches:
    /// the area of the seed's palette index that is connected to the seed. This is the magic
    /// wand of an editor.
    ///
    /// Runs in time proportional to the area, with a scanline fill and an explicit stack, so
    /// large areas do not grow the call stack.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::OutOfBounds`] if the seed lies outside `buffer` and
    /// [`BufferError::TooLarge`] if the mask or the fill stack does not fit in memory.
    ///
    /// ```
    /// use octobit_core::{Connectivity, IndexedBuffer, Mask};
    ///
    /// // 1 1 0
    /// // 0 0 1
    /// let buffer = IndexedBuffer::from_pixels(3, 2, vec![1, 1, 0, 0, 0, 1])?;
    ///
    /// let four = Mask::from_flood(&buffer, 0, 0, Connectivity::Four)?;
    /// assert_eq!(four.as_bytes(), &[1, 1, 0, 0, 0, 0]);
    ///
    /// // With diagonal neighbours the fill reaches the pixel at (2, 1).
    /// let eight = Mask::from_flood(&buffer, 0, 0, Connectivity::Eight)?;
    /// assert_eq!(eight.as_bytes(), &[1, 1, 0, 0, 0, 1]);
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn from_flood(
        buffer: &IndexedBuffer,
        x: u32,
        y: u32,
        connectivity: Connectivity,
    ) -> Result<Self, BufferError> {
        let index = buffer.get(x, y).ok_or(BufferError::OutOfBounds { x, y })?;
        let (width, height) = (buffer.width(), buffer.height());
        let mut mask = Self::empty(width, height)?;
        let seed = y as usize * width as usize + x as usize;
        flood(
            buffer.pixels(),
            &mut mask.bytes,
            width as usize,
            seed,
            index,
            connectivity,
        )
        .map_err(|_| BufferError::TooLarge { width, height })?;
        mask.recount();
        Ok(mask)
    }

    /// Returns whether the mask has no pixels.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns the smallest rectangle around the pixels of the mask, or `None` if it is empty.
    pub fn bounds(&self) -> Option<Rect> {
        if self.is_empty() {
            return None;
        }
        // Left, top, right and bottom edge, inclusive. `None` until a row has a pixel.
        let mut bounds: Option<(usize, usize, usize, usize)> = None;
        for (y, row) in self.bytes.chunks_exact(self.width as usize).enumerate() {
            let (Some(left), Some(right)) = (
                row.iter().position(|&b| b == 1),
                row.iter().rposition(|&b| b == 1),
            ) else {
                continue;
            };
            bounds = Some(match bounds {
                None => (left, y, right, y),
                Some((l, top, r, _)) => (l.min(left), top, r.max(right), y),
            });
        }
        // Every coordinate is below the width or the height, a u32.
        bounds.map(|(left, top, right, bottom)| Rect {
            x: left as u32,
            y: top as u32,
            width: (right - left + 1) as u32,
            height: (bottom - top + 1) as u32,
        })
    }

    /// Returns the pixels of the mask as spans, row by row from the top and left to right in a
    /// row. Each span is as long as possible, so two spans in one row never touch. Pixels
    /// past column or row `i32::MAX`, which only masks wider or taller than 2^31 pixels
    /// have, are left out.
    pub fn spans(&self) -> MaskSpans<'_> {
        MaskSpans {
            mask: self,
            offset: 0,
        }
    }

    /// Adds the pixels of `other` to this mask.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if the masks have different sizes. The mask
    /// stays unchanged in that case.
    pub fn union(&mut self, other: &Self) -> Result<(), BufferError> {
        self.combine(other, |a, b| a | b)
    }

    /// Keeps only the pixels that are also in `other`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if the masks have different sizes. The mask
    /// stays unchanged in that case.
    pub fn intersect(&mut self, other: &Self) -> Result<(), BufferError> {
        self.combine(other, |a, b| a & b)
    }

    /// Removes the pixels of `other` from this mask.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if the masks have different sizes. The mask
    /// stays unchanged in that case.
    ///
    /// ```
    /// use octobit_core::{Mask, Style, rectangle};
    ///
    /// let square = |x, y| rectangle((x, y), (x + 3, y + 3), Style::Fill);
    /// let mut a = Mask::from_spans(8, 8, square(0, 0))?;
    /// let b = Mask::from_spans(8, 8, square(2, 2))?;
    ///
    /// a.subtract(&b)?;
    /// assert_eq!(a.count(), 12);
    /// assert!(!a.contains(3, 3));
    /// assert!(a.contains(1, 3));
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn subtract(&mut self, other: &Self) -> Result<(), BufferError> {
        self.combine(other, |a, b| a & !b)
    }

    /// Swaps the pixels in the mask and the pixels outside it.
    pub fn invert(&mut self) {
        for b in &mut self.bytes {
            *b ^= 1;
        }
        self.count = self.bytes.len() - self.count;
    }

    fn combine(&mut self, other: &Self, op: impl Fn(u8, u8) -> u8) -> Result<(), BufferError> {
        if (self.width, self.height) != (other.width, other.height) {
            return Err(BufferError::SizeMismatch);
        }
        for (a, &b) in self.bytes.iter_mut().zip(&other.bytes) {
            *a = op(*a, b) & 1;
        }
        self.recount();
        Ok(())
    }

    fn recount(&mut self) {
        self.count = self.bytes.iter().filter(|&&b| b == 1).count();
    }
}

/// The spans of a [`Mask`]. Created by [`Mask::spans`].
#[derive(Debug, Clone)]
pub struct MaskSpans<'a> {
    mask: &'a Mask,
    /// Offset of the next byte to look at.
    offset: usize,
}

impl Iterator for MaskSpans<'_> {
    type Item = Span;

    fn next(&mut self) -> Option<Span> {
        let bytes = self.mask.as_bytes();
        let width = self.mask.width() as usize;
        loop {
            let start = self.offset + bytes.get(self.offset..)?.iter().position(|&b| b == 1)?;
            let row_end = (start / width + 1) * width;
            let end = bytes
                .get(start..row_end)
                .and_then(|run| run.iter().position(|&b| b == 0))
                .map_or(row_end, |n| start + n);
            self.offset = end;
            let Ok(y) = i32::try_from(start / width) else {
                // Every row from here on is past i32::MAX.
                self.offset = bytes.len();
                return None;
            };
            let Ok(left) = i32::try_from(start % width) else {
                // The rest of the row is past i32::MAX.
                self.offset = row_end;
                continue;
            };
            let right = i32::try_from((end - 1) % width).unwrap_or(i32::MAX);
            return Some(Span { y, left, right });
        }
    }
}

impl FusedIterator for MaskSpans<'_> {}

/// Sets to 1 every byte of `out` whose pixel has palette index `index` and is connected to
/// `seed`, with a scanline fill. Bytes already 1 count as filled, so the fill stops there.
///
/// `seed` must be an offset inside `pixels`, and `out` as long as `pixels`.
fn flood(
    pixels: &[u8],
    out: &mut [u8],
    width: usize,
    seed: usize,
    index: u8,
    connectivity: Connectivity,
) -> Result<(), TryReserveError> {
    let height = pixels.len() / width;
    let fits = |i: usize, out: &[u8]| pixels.get(i) == Some(&index) && out.get(i) == Some(&0);
    let mut stack = Vec::new();
    stack.try_reserve(1)?;
    stack.push(seed);
    while let Some(seed) = stack.pop() {
        if !fits(seed, out) {
            continue;
        }
        let y = seed / width;
        let row_start = y * width;
        let row_end = row_start + width - 1;
        let mut left = seed;
        while left > row_start && fits(left - 1, out) {
            left -= 1;
        }
        let mut right = seed;
        while right < row_end && fits(right + 1, out) {
            right += 1;
        }
        if let Some(run) = out.get_mut(left..=right) {
            run.fill(1);
        }
        // The neighbours of the run in the rows above and below, with the diagonal ones for
        // Eight, clamped to the row.
        let (from, to) = match connectivity {
            Connectivity::Four => (left, right),
            Connectivity::Eight => (left.max(row_start + 1) - 1, (right + 1).min(row_end)),
        };
        let mut rows = [None, None];
        if y > 0 {
            rows[0] = Some((from - width, to - width));
        }
        if y + 1 < height {
            rows[1] = Some((from + width, to + width));
        }
        for (from, to) in rows.into_iter().flatten() {
            // Push the first pixel of every run that still needs filling.
            let mut in_run = false;
            for i in from..=to {
                let fit = fits(i, out);
                if fit && !in_run {
                    stack.try_reserve(1)?;
                    stack.push(i);
                }
                in_run = fit;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::{Regions, Shape, Style, ellipse, rectangle};

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn mask(width: u32, rows: &[&str]) -> Mask {
        let bytes = rows
            .iter()
            .flat_map(|row| row.bytes().map(|b| u8::from(b == b'#')))
            .collect();
        Mask::from_bytes(width, rows.len() as u32, bytes).unwrap()
    }

    fn rows(mask: &Mask) -> Vec<String> {
        mask.as_bytes()
            .chunks(mask.width() as usize)
            .map(|row| {
                row.iter()
                    .map(|&b| if b == 1 { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    fn buffer(width: u32, rows: &[&str]) -> IndexedBuffer {
        let pixels = rows
            .iter()
            .flat_map(|row| row.bytes().map(|b| b - b'0'))
            .collect();
        IndexedBuffer::from_pixels(width, rows.len() as u32, pixels).unwrap()
    }

    #[test]
    fn empty_has_no_pixels_and_no_bounds() {
        let mask = Mask::empty(3, 2).unwrap();
        assert!(mask.is_empty());
        assert_eq!(mask.count(), 0);
        assert_eq!(mask.bounds(), None);
        assert_eq!(mask.spans().next(), None);
        assert_eq!(Mask::empty(0, 2), Err(BufferError::ZeroSize));
        assert_eq!(
            Mask::empty(u32::MAX, u32::MAX),
            Err(BufferError::TooLarge {
                width: u32::MAX,
                height: u32::MAX
            })
        );
    }

    #[test]
    fn from_spans_cuts_off_what_lies_outside() {
        let spans = [
            Span {
                y: 0,
                left: 2,
                right: 9,
            },
            Span {
                y: 1,
                left: 4,
                right: 9,
            },
            Span {
                y: 2,
                left: 3,
                right: 2,
            },
            Span {
                y: 3,
                left: 0,
                right: 3,
            },
            Span {
                y: -1,
                left: 0,
                right: 3,
            },
            Span {
                y: 2,
                left: i32::MIN,
                right: 0,
            },
            Span {
                y: 1,
                left: -9,
                right: -1,
            },
        ];
        let mask = Mask::from_spans(4, 3, spans).unwrap();
        assert_eq!(rows(&mask), ["..##", "....", "#..."]);
        assert_eq!(mask.count(), 3);
    }

    #[test]
    fn from_spans_of_shapes() {
        let circle = Mask::from_spans(7, 5, ellipse((1, 0), (5, 4), Style::Fill)).unwrap();
        assert_eq!(
            rows(&circle),
            ["..###..", ".#####.", ".#####.", ".#####.", "..###.."]
        );
        assert_eq!(circle.bounds(), Some(rect(1, 0, 5, 5)));
        let frame = Mask::from_spans(4, 3, rectangle((0, 0), (3, 2), Style::Outline)).unwrap();
        assert_eq!(rows(&frame), ["####", "#..#", "####"]);
    }

    #[test]
    fn from_index_takes_every_pixel_of_one_index() {
        let input = buffer(4, &["0120", "2100", "0002"]);
        let mask = Mask::from_index(&input, 2).unwrap();
        assert_eq!(rows(&mask), ["..#.", "#...", "...#"]);
        assert_eq!(mask.count(), 3);
        assert!(Mask::from_index(&input, 9).unwrap().is_empty());
    }

    #[test]
    fn from_flood_follows_the_connectivity() {
        let input = buffer(5, &["11011", "01010", "10011", "11100"]);
        let four = Mask::from_flood(&input, 0, 0, Connectivity::Four).unwrap();
        assert_eq!(rows(&four), ["##...", ".#...", ".....", "....."]);
        let eight = Mask::from_flood(&input, 0, 0, Connectivity::Eight).unwrap();
        // Through (0, 2) and the corner between (2, 3) and (3, 2) to the right side.
        assert_eq!(rows(&eight), ["##.##", ".#.#.", "#..##", "###.."]);
        let zeros = Mask::from_flood(&input, 2, 0, Connectivity::Four).unwrap();
        assert_eq!(rows(&zeros), ["..#..", "..#..", ".##..", "....."]);
        assert_eq!(
            Mask::from_flood(&input, 5, 0, Connectivity::Four),
            Err(BufferError::OutOfBounds { x: 5, y: 0 })
        );
        assert_eq!(
            Mask::from_flood(&input, 0, 4, Connectivity::Eight),
            Err(BufferError::OutOfBounds { x: 0, y: 4 })
        );
    }

    #[test]
    fn from_flood_follows_a_spiral() {
        let input = buffer(
            7,
            &[
                "1111111", //
                "0000001", //
                "1111101", //
                "1000101", //
                "1011101", //
                "1000001", //
                "1111111",
            ],
        );
        let ones = Mask::from_flood(&input, 3, 4, Connectivity::Four).unwrap();
        assert_eq!(ones, Mask::from_index(&input, 1).unwrap());
    }

    #[test]
    fn set_operations() {
        let a = mask(4, &["##..", "##..", "...."]);
        let b = mask(4, &[".##.", ".##.", ".##."]);
        let mut union = a.clone();
        union.union(&b).unwrap();
        assert_eq!(rows(&union), ["###.", "###.", ".##."]);
        assert_eq!(union.count(), 8);
        let mut both = a.clone();
        both.intersect(&b).unwrap();
        assert_eq!(rows(&both), [".#..", ".#..", "...."]);
        let mut rest = a.clone();
        rest.subtract(&b).unwrap();
        assert_eq!(rows(&rest), ["#...", "#...", "...."]);
        let mut inverse = a.clone();
        inverse.invert();
        assert_eq!(rows(&inverse), ["..##", "..##", "####"]);
        assert_eq!(inverse.count(), 8);
    }

    #[test]
    fn set_operations_need_equal_sizes() {
        let mut a = Mask::new(4, 3, Shape::Full).unwrap();
        let before = a.clone();
        let b = Mask::new(3, 4, Shape::Full).unwrap();
        assert_eq!(a.union(&b), Err(BufferError::SizeMismatch));
        assert_eq!(a.intersect(&b), Err(BufferError::SizeMismatch));
        assert_eq!(a.subtract(&b), Err(BufferError::SizeMismatch));
        assert_eq!(a, before);
    }

    #[test]
    fn spans_are_the_longest_runs() {
        let m = mask(5, &["##.##", "#####", ".....", "....#"]);
        let spans: Vec<(i32, i32, i32)> = m.spans().map(|s| (s.y, s.left, s.right)).collect();
        assert_eq!(spans, [(0, 0, 1), (0, 3, 4), (1, 0, 4), (3, 4, 4)]);
    }

    fn any_mask(width: u32, height: u32) -> impl Strategy<Value = Mask> {
        vec(0u8..2, (width * height) as usize)
            .prop_map(move |bytes| Mask::from_bytes(width, height, bytes).unwrap())
    }

    fn two_masks() -> impl Strategy<Value = (Mask, Mask)> {
        (1u32..12, 1u32..12).prop_flat_map(|(w, h)| (any_mask(w, h), any_mask(w, h)))
    }

    fn three_masks() -> impl Strategy<Value = (Mask, Mask, Mask)> {
        (1u32..10, 1u32..10)
            .prop_flat_map(|(w, h)| (any_mask(w, h), any_mask(w, h), any_mask(w, h)))
    }

    fn with(mut a: Mask, op: fn(&mut Mask, &Mask) -> Result<(), BufferError>, b: &Mask) -> Mask {
        op(&mut a, b).unwrap();
        a
    }

    proptest! {
        #[test]
        fn union_and_intersection_commute((a, b) in two_masks()) {
            prop_assert_eq!(with(a.clone(), Mask::union, &b), with(b.clone(), Mask::union, &a));
            prop_assert_eq!(
                with(a.clone(), Mask::intersect, &b),
                with(b.clone(), Mask::intersect, &a)
            );
        }

        #[test]
        fn set_laws((a, b, c) in three_masks()) {
            // A minus A is empty, and A minus B is A and not B.
            prop_assert!(with(a.clone(), Mask::subtract, &a).is_empty());
            let mut not_b = b.clone();
            not_b.invert();
            prop_assert_eq!(
                with(a.clone(), Mask::subtract, &b),
                with(a.clone(), Mask::intersect, &not_b)
            );
            // Inverting twice gives the original.
            let mut twice = a.clone();
            twice.invert();
            twice.invert();
            prop_assert_eq!(&twice, &a);
            // De Morgan: not (A or B) = not A and not B.
            let mut left = with(a.clone(), Mask::union, &b);
            left.invert();
            let mut not_a = a.clone();
            not_a.invert();
            prop_assert_eq!(left, with(not_a, Mask::intersect, &not_b));
            // Union distributes over intersection.
            let left = with(a.clone(), Mask::union, &with(b.clone(), Mask::intersect, &c));
            let right = with(
                with(a.clone(), Mask::union, &b),
                Mask::intersect,
                &with(a.clone(), Mask::union, &c),
            );
            prop_assert_eq!(left, right);
            // Union is associative, and counts add up.
            let ab = with(a.clone(), Mask::union, &b);
            prop_assert_eq!(
                with(ab.clone(), Mask::union, &c),
                with(a.clone(), Mask::union, &with(b.clone(), Mask::union, &c))
            );
            let both = with(a.clone(), Mask::intersect, &b);
            prop_assert_eq!(ab.count() + both.count(), a.count() + b.count());
        }

        #[test]
        fn bounds_hold_every_pixel_and_touch_each_side((a, _) in two_masks()) {
            let set: Vec<(u32, u32)> = (0..a.height())
                .flat_map(|y| (0..a.width()).map(move |x| (x, y)))
                .filter(|&(x, y)| a.contains(x, y))
                .collect();
            match a.bounds() {
                None => prop_assert!(set.is_empty()),
                Some(r) => {
                    let inside = |&(x, y): &(u32, u32)| {
                        (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
                    };
                    prop_assert!(set.iter().all(inside));
                    prop_assert!(set.iter().any(|p| p.0 == r.x));
                    prop_assert!(set.iter().any(|p| p.0 == r.x + r.width - 1));
                    prop_assert!(set.iter().any(|p| p.1 == r.y));
                    prop_assert!(set.iter().any(|p| p.1 == r.y + r.height - 1));
                }
            }
        }

        #[test]
        fn spans_round_trip((a, _) in two_masks()) {
            let spans: Vec<Span> = a.spans().collect();
            for pair in spans.windows(2) {
                prop_assert!(pair[0].y < pair[1].y || pair[0].right + 1 < pair[1].left);
            }
            prop_assert_eq!(Mask::from_spans(a.width(), a.height(), spans).unwrap(), a);
        }

        #[test]
        fn flood_is_the_region_of_the_seed(
            (w, h, pixels) in (1u32..16, 1u32..16).prop_flat_map(|(w, h)| {
                (Just(w), Just(h), vec(0u8..3, (w * h) as usize))
            }),
            seed in any::<(u32, u32)>(),
            eight in any::<bool>(),
        ) {
            let input = IndexedBuffer::from_pixels(w, h, pixels).unwrap();
            let (x, y) = (seed.0 % w, seed.1 % h);
            let connectivity = if eight { Connectivity::Eight } else { Connectivity::Four };
            let wand = Mask::from_flood(&input, x, y, connectivity).unwrap();
            let regions = Regions::find(&input, connectivity).unwrap();
            let label = regions.label(x, y).unwrap();
            let expected: Vec<u8> = regions.labels().iter().map(|&l| u8::from(l == label)).collect();
            prop_assert_eq!(wand.as_bytes(), expected.as_slice());
            prop_assert_eq!(wand.count(), regions.regions()[label as usize].size as usize);
            // A contiguous selection is part of the global one.
            let global = Mask::from_index(&input, input.get(x, y).unwrap()).unwrap();
            prop_assert!(with(wand, Mask::subtract, &global).is_empty());
        }
    }
}
