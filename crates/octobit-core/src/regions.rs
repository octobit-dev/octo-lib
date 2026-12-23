use std::collections::TryReserveError;

use crate::{BufferError, IndexedBuffer, Rect};

/// Marks a pixel that no region has claimed yet. Labels are always smaller than the pixel
/// count, which fits in `u32`, so no region gets this label.
const UNSET: u32 = u32::MAX;

/// Which neighbours of a pixel count as connected to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Connectivity {
    /// The pixels left, right, above and below. Two pixels that touch only at a corner are
    /// separate regions.
    #[default]
    Four,
    /// The four pixels of [`Four`](Self::Four) plus the four diagonal ones.
    Eight,
}

/// A connected area of pixels with the same palette index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Region {
    /// The palette index of every pixel in the region.
    pub index: u8,
    /// The number of pixels in the region, at least 1.
    pub size: u32,
    /// The smallest rectangle around the region.
    pub rect: Rect,
}

/// The connected color regions of an [`IndexedBuffer`] and the region of every pixel.
///
/// Regions are numbered in the order a scan meets their first pixel, row by row from the
/// top and left to right in each row. A region's label is its position in
/// [`regions`](Self::regions).
///
/// ```
/// use octobit_core::{Connectivity, IndexedBuffer, Regions};
///
/// // 0 0 1
/// // 0 1 0
/// let buffer = IndexedBuffer::from_pixels(3, 2, vec![0, 0, 1, 0, 1, 0])?;
///
/// let four = Regions::find(&buffer, Connectivity::Four)?;
/// assert_eq!(four.regions().len(), 4);
/// assert_eq!(four.labels(), &[0, 0, 1, 0, 2, 3]);
///
/// // With diagonal neighbours the two 1 pixels form one region, and so do the 0 pixels.
/// let eight = Regions::find(&buffer, Connectivity::Eight)?;
/// assert_eq!(eight.labels(), &[0, 0, 1, 0, 1, 0]);
/// assert_eq!(eight.regions()[1].size, 2);
/// # Ok::<(), octobit_core::BufferError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Regions {
    width: u32,
    height: u32,
    labels: Vec<u32>,
    regions: Vec<Region>,
}

impl Regions {
    /// Splits `buffer` into connected areas, each of a single palette index.
    ///
    /// Runs in time proportional to the pixel count, with a scanline flood fill and an
    /// explicit stack, so large regions do not grow the call stack.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the pixel count does not fit in `u32` or the
    /// labels, regions or fill stack do not fit in memory.
    pub fn find(buffer: &IndexedBuffer, connectivity: Connectivity) -> Result<Self, BufferError> {
        let (width, height) = (buffer.width(), buffer.height());
        let too_large = || BufferError::TooLarge { width, height };
        let pixels = buffer.pixels();
        let len = pixels.len();
        if u32::try_from(len).is_err() {
            return Err(too_large());
        }
        let mut labels = Vec::new();
        labels.try_reserve_exact(len).map_err(|_| too_large())?;
        labels.resize(len, UNSET);

        let mut fill = Fill {
            pixels,
            labels: &mut labels,
            width: width as usize,
            connectivity,
            stack: Vec::new(),
        };
        let mut regions = Vec::new();
        for start in 0..len {
            if fill.labels[start] == UNSET {
                // `regions.len()` is below the pixel count, which fits in `u32`.
                let label = regions.len() as u32;
                let region = fill.region(start, label).map_err(|_| too_large())?;
                regions.try_reserve(1).map_err(|_| too_large())?;
                regions.push(region);
            }
        }

        Ok(Self {
            width,
            height,
            labels,
            regions,
        })
    }

    /// Returns the regions, ordered by their first pixel in row-major order.
    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    /// Returns the label of every pixel, row by row from the top left corner. A label is the
    /// position of the pixel's region in [`regions`](Self::regions).
    pub fn labels(&self) -> &[u32] {
        &self.labels
    }

    /// Returns the label of the pixel at (`x`, `y`), or `None` outside the buffer.
    pub fn label(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.labels
            .get(y as usize * self.width as usize + x as usize)
            .copied()
    }

    /// Returns the width of the buffer in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Returns the height of the buffer in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }
}

/// State of a scanline flood fill over one buffer. The stack is reused between regions.
struct Fill<'a> {
    pixels: &'a [u8],
    labels: &'a mut [u32],
    width: usize,
    connectivity: Connectivity,
    /// Offsets of pixels that belong to the current region and may still be unlabeled.
    stack: Vec<usize>,
}

impl Fill<'_> {
    /// Labels every pixel connected to `start` with `label` and returns their region.
    ///
    /// Offsets on the stack are always inside the buffer: they come from `start` and from
    /// spans clamped to their row.
    fn region(&mut self, start: usize, label: u32) -> Result<Region, TryReserveError> {
        let index = self.pixels[start];
        let width = self.width;
        let height = self.pixels.len() / width;
        let (mut min_x, mut max_x) = (usize::MAX, 0);
        let (mut min_y, mut max_y) = (usize::MAX, 0);
        let mut size = 0;

        self.push(start)?;
        while let Some(seed) = self.stack.pop() {
            if self.labels[seed] != UNSET {
                continue;
            }
            let y = seed / width;
            let row_start = y * width;
            let row_end = row_start + width - 1;
            let fits = |i: usize, labels: &[u32]| self.pixels[i] == index && labels[i] == UNSET;

            let mut left = seed;
            while left > row_start && fits(left - 1, self.labels) {
                left -= 1;
            }
            let mut right = seed;
            while right < row_end && fits(right + 1, self.labels) {
                right += 1;
            }
            self.labels[left..=right].fill(label);

            size += right - left + 1;
            min_x = min_x.min(left - row_start);
            max_x = max_x.max(right - row_start);
            min_y = min_y.min(y);
            max_y = max_y.max(y);

            let (from, to) = match self.connectivity {
                Connectivity::Four => (left, right),
                Connectivity::Eight => (left.max(row_start + 1) - 1, (right + 1).min(row_end)),
            };
            if y > 0 {
                self.push_runs(from - width, to - width, index)?;
            }
            if y + 1 < height {
                self.push_runs(from + width, to + width, index)?;
            }
        }

        // Every coordinate and the size are at most the pixel count, which fits in `u32`.
        Ok(Region {
            index,
            size: size as u32,
            rect: Rect {
                x: min_x as u32,
                y: min_y as u32,
                width: (max_x - min_x + 1) as u32,
                height: (max_y - min_y + 1) as u32,
            },
        })
    }

    /// Pushes the first pixel of every run of unlabeled `index` pixels in `from..=to`.
    fn push_runs(&mut self, from: usize, to: usize, index: u8) -> Result<(), TryReserveError> {
        let mut in_run = false;
        for i in from..=to {
            let fits = self.pixels[i] == index && self.labels[i] == UNSET;
            if fits && !in_run {
                self.push(i)?;
            }
            in_run = fits;
        }
        Ok(())
    }

    /// Pushes `offset` on the stack, which can grow with the pixel count, without aborting
    /// when memory runs out.
    fn push(&mut self, offset: usize) -> Result<(), TryReserveError> {
        self.stack.try_reserve(1)?;
        self.stack.push(offset);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    fn buffer(width: u32, rows: &[&str]) -> IndexedBuffer {
        let pixels = rows
            .iter()
            .flat_map(|row| row.bytes().map(|b| b - b'0'))
            .collect();
        IndexedBuffer::from_pixels(width, rows.len() as u32, pixels).unwrap()
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn four_is_the_default() {
        assert_eq!(Connectivity::default(), Connectivity::Four);
    }

    #[test]
    fn one_color_is_one_region() {
        let regions =
            Regions::find(&IndexedBuffer::new(5, 3, 7).unwrap(), Connectivity::Four).unwrap();

        assert_eq!(
            regions.regions(),
            &[Region {
                index: 7,
                size: 15,
                rect: rect(0, 0, 5, 3)
            }]
        );
        assert!(regions.labels().iter().all(|&l| l == 0));
        assert_eq!((regions.width(), regions.height()), (5, 3));
    }

    #[test]
    fn an_orphan_pixel_is_a_region_of_size_one() {
        let regions =
            Regions::find(&buffer(3, &["000", "010", "000"]), Connectivity::Four).unwrap();

        assert_eq!(regions.regions().len(), 2);
        assert_eq!(
            regions.regions()[1],
            Region {
                index: 1,
                size: 1,
                rect: rect(1, 1, 1, 1)
            }
        );
        assert_eq!(regions.label(1, 1), Some(1));
        assert_eq!(regions.label(0, 2), Some(0));
        assert_eq!(regions.label(3, 0), None);
        assert_eq!(regions.label(0, 3), None);
    }

    #[test]
    fn diagonal_neighbours_connect_only_with_eight() {
        let input = buffer(4, &["1000", "0100", "0010", "0001"]);

        let four = Regions::find(&input, Connectivity::Four).unwrap();
        let eight = Regions::find(&input, Connectivity::Eight).unwrap();

        // With Four the zeros above and below the line are two regions, with Eight they
        // connect through the gaps between the diagonal pixels.
        assert_eq!(four.regions().len(), 6);
        assert_eq!(eight.regions().len(), 2);
        assert_eq!(
            eight.regions()[0],
            Region {
                index: 1,
                size: 4,
                rect: rect(0, 0, 4, 4)
            }
        );
    }

    #[test]
    fn numbers_regions_by_their_first_pixel() {
        // The 1 region's first pixel is at (2, 0) even though most of it lies further down,
        // and the 2 region starts at (0, 1).
        let input = buffer(3, &["001", "201", "211", "000"]);

        let regions = Regions::find(&input, Connectivity::Four).unwrap();

        let indices: Vec<u8> = regions.regions().iter().map(|r| r.index).collect();
        assert_eq!(indices, vec![0, 1, 2, 0]);
        assert_eq!(regions.labels(), &[0, 0, 1, 2, 0, 1, 2, 1, 1, 3, 3, 3]);
    }

    #[test]
    fn fills_a_spiral_that_turns_back_on_itself() {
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

        let regions = Regions::find(&input, Connectivity::Four).unwrap();

        let ones: Vec<&Region> = regions.regions().iter().filter(|r| r.index == 1).collect();
        assert_eq!(ones.len(), 1);
        assert_eq!(ones[0].rect, rect(0, 0, 7, 7));
        assert_eq!(
            ones[0].size as usize,
            input.pixels().iter().filter(|&&p| p == 1).count()
        );
    }

    fn any_buffer() -> impl Strategy<Value = IndexedBuffer> {
        (1u32..24, 1u32..24, 1u8..4).prop_flat_map(|(width, height, colors)| {
            vec(0..colors, (width * height) as usize)
                .prop_map(move |pixels| IndexedBuffer::from_pixels(width, height, pixels).unwrap())
        })
    }

    fn any_connectivity() -> impl Strategy<Value = Connectivity> {
        prop_oneof![Just(Connectivity::Four), Just(Connectivity::Eight)]
    }

    /// The neighbours of a pixel that come later in row-major order, as offsets.
    fn later_neighbours(connectivity: Connectivity) -> &'static [(i64, i64)] {
        match connectivity {
            Connectivity::Four => &[(1, 0), (0, 1)],
            Connectivity::Eight => &[(1, 0), (-1, 1), (0, 1), (1, 1)],
        }
    }

    proptest! {
        #[test]
        fn sizes_add_up_to_the_pixel_count(
            input in any_buffer(),
            connectivity in any_connectivity(),
        ) {
            let regions = Regions::find(&input, connectivity).unwrap();
            let total: u64 = regions.regions().iter().map(|r| u64::from(r.size)).sum();
            prop_assert_eq!(total, u64::from(input.width() * input.height()));
            prop_assert_eq!(regions.labels().len(), input.pixels().len());
        }

        #[test]
        fn regions_match_their_pixels(
            input in any_buffer(),
            connectivity in any_connectivity(),
        ) {
            let regions = Regions::find(&input, connectivity).unwrap();
            let count = regions.regions().len();
            let mut sizes = vec![0u32; count];
            let mut bounds = vec![(u32::MAX, u32::MAX, 0u32, 0u32); count];
            let mut seen = 0usize;
            for y in 0..input.height() {
                for x in 0..input.width() {
                    let label = regions.label(x, y).unwrap() as usize;
                    prop_assert!(label < count);
                    prop_assert_eq!(regions.regions()[label].index, input.get(x, y).unwrap());
                    // First pixels in row-major order have increasing labels.
                    if label == seen {
                        seen += 1;
                    } else {
                        prop_assert!(label < seen);
                    }
                    sizes[label] += 1;
                    let b = &mut bounds[label];
                    *b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
                }
            }
            prop_assert_eq!(seen, count);
            for (region, (size, (x0, y0, x1, y1))) in
                regions.regions().iter().zip(sizes.into_iter().zip(bounds))
            {
                prop_assert_eq!(region.size, size);
                prop_assert_eq!(region.rect, rect(x0, y0, x1 - x0 + 1, y1 - y0 + 1));
            }
        }

        #[test]
        fn neighbours_share_a_label_exactly_when_they_share_an_index(
            input in any_buffer(),
            connectivity in any_connectivity(),
        ) {
            let regions = Regions::find(&input, connectivity).unwrap();
            for y in 0..input.height() {
                for x in 0..input.width() {
                    for &(dx, dy) in later_neighbours(connectivity) {
                        let (nx, ny) = (i64::from(x) + dx, i64::from(y) + dy);
                        let (Ok(nx), Ok(ny)) = (u32::try_from(nx), u32::try_from(ny)) else {
                            continue;
                        };
                        let Some(other) = input.get(nx, ny) else { continue };
                        let same_index = input.get(x, y) == Some(other);
                        let same_label = regions.label(x, y) == regions.label(nx, ny);
                        prop_assert_eq!(same_index, same_label);
                    }
                }
            }
        }

        #[test]
        fn eight_never_gives_more_regions_than_four(input in any_buffer()) {
            let four = Regions::find(&input, Connectivity::Four).unwrap();
            let eight = Regions::find(&input, Connectivity::Eight).unwrap();
            prop_assert!(eight.regions().len() <= four.regions().len());
        }
    }
}
