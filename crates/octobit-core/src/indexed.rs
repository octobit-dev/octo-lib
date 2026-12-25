use std::fmt;

use crate::Rect;

// Coordinates are `u32` and offsets are `usize`. The casts between them are lossless on
// 32-bit and 64-bit targets, the only ones octo-lib supports.
const _: () = assert!(usize::BITS >= 32);

/// A grid of palette indices, one byte per pixel.
///
/// Pixels are stored row by row, starting at the top left corner. The buffer does not hold
/// a palette: callers check indices against their own [`Palette`](crate::Palette).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedBuffer {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// One pixel set to a palette index. [`IndexedBuffer::diff`] returns a list of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelChange {
    /// Column, counted from the left edge.
    pub x: u32,
    /// Row, counted from the top edge.
    pub y: u32,
    /// The new palette index.
    pub index: u8,
}

/// Errors from creating or changing an [`IndexedBuffer`], an [`RgbaBuffer`](crate::RgbaBuffer),
/// a [`Mask`](crate::Mask) or a [`Selection`](crate::Selection), or reading the outline of a
/// selection.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BufferError {
    /// The width or the height is zero.
    ZeroSize,
    /// The pixels, or a list of pixels, changes or findings about them, do not fit in memory.
    TooLarge {
        /// Width of the image, or the length of the input when it is a list.
        width: u32,
        /// Height of the image, or 1.
        height: u32,
    },
    /// The pixel data does not have the length that the width and height require.
    LengthMismatch {
        /// The length in bytes that the width and height require.
        expected: usize,
        /// The length of the pixel data.
        actual: usize,
    },
    /// The pixel lies outside the buffer.
    OutOfBounds {
        /// Column of the pixel.
        x: u32,
        /// Row of the pixel.
        y: u32,
    },
    /// Two buffers that must have the same size do not.
    SizeMismatch,
    /// A [`Mask`](crate::Mask) byte is neither 0 nor 1.
    InvalidMaskByte {
        /// Position of the byte, counted from the start.
        offset: usize,
        /// The byte.
        value: u8,
    },
    /// A pixel of a [`Selection`](crate::Selection) would lie outside the `i32` range.
    PositionOutOfRange,
    /// The outline of a [`Selection`](crate::Selection) has more points than the caller
    /// allows.
    TooManyPoints {
        /// The most points the caller allows.
        limit: usize,
    },
}

impl fmt::Display for BufferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroSize => write!(f, "buffer width and height must be at least 1"),
            Self::TooLarge { width, height } => {
                write!(f, "a {width}x{height} buffer does not fit in memory")
            }
            Self::LengthMismatch { expected, actual } => {
                write!(f, "expected {expected} bytes of pixel data, got {actual}")
            }
            Self::OutOfBounds { x, y } => write!(f, "pixel ({x}, {y}) is outside the buffer"),
            Self::SizeMismatch => write!(f, "buffers have different sizes"),
            Self::InvalidMaskByte { offset, value } => {
                write!(f, "mask byte {offset} is {value}, expected 0 or 1")
            }
            Self::PositionOutOfRange => write!(f, "a selected pixel would lie outside i32"),
            Self::TooManyPoints { limit } => {
                write!(f, "the outline has more than {limit} points")
            }
        }
    }
}

impl std::error::Error for BufferError {}

impl IndexedBuffer {
    /// Creates a buffer with every pixel set to `fill`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::ZeroSize`] if `width` or `height` is zero and
    /// [`BufferError::TooLarge`] if the pixels do not fit in memory.
    pub fn new(width: u32, height: u32, fill: u8) -> Result<Self, BufferError> {
        let len = pixel_count(width, height)?;
        #[cfg(test)]
        crate::memory::failing::check().map_err(|_| BufferError::TooLarge { width, height })?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(len)
            .map_err(|_| BufferError::TooLarge { width, height })?;
        pixels.resize(len, fill);
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Creates a buffer from pixels stored row by row, for example ones saved from
    /// [`pixels`](Self::pixels).
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::ZeroSize`] if `width` or `height` is zero,
    /// [`BufferError::TooLarge`] if `width * height` does not fit in `usize` and
    /// [`BufferError::LengthMismatch`] if `pixels` does not hold exactly `width * height` bytes.
    pub fn from_pixels(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, BufferError> {
        let expected = pixel_count(width, height)?;
        if pixels.len() != expected {
            return Err(BufferError::LengthMismatch {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Returns the width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Returns the height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Returns all pixels row by row, starting at the top left corner.
    ///
    /// Together with the width and height this is a full snapshot of the buffer.
    /// [`from_pixels`](Self::from_pixels) restores it.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Returns all pixels as mutable bytes, for code in this crate that writes rows.
    pub(crate) fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Shrinks the buffer to `rect` in place. Returns `false` and changes nothing if `rect` is
    /// empty or reaches outside the buffer.
    pub(crate) fn crop(&mut self, rect: Rect) -> bool {
        let fits = crop_rows(&mut self.pixels, self.width, self.height, 1, rect);
        if fits {
            (self.width, self.height) = (rect.width, rect.height);
        }
        fits
    }

    /// Returns the palette index at (`x`, `y`), or `None` outside the buffer.
    pub fn get(&self, x: u32, y: u32) -> Option<u8> {
        self.offset(x, y).and_then(|i| self.pixels.get(i).copied())
    }

    /// Sets the pixel at (`x`, `y`) to `index`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::OutOfBounds`] if the pixel lies outside the buffer.
    pub fn set(&mut self, x: u32, y: u32, index: u8) -> Result<(), BufferError> {
        let pixel = self
            .offset(x, y)
            .and_then(|i| self.pixels.get_mut(i))
            .ok_or(BufferError::OutOfBounds { x, y })?;
        *pixel = index;
        Ok(())
    }

    /// Returns the pixels that differ in `newer`, in row order.
    ///
    /// Applying the result to this buffer with [`apply`](Self::apply) gives `newer`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if the buffers have different sizes and
    /// [`BufferError::TooLarge`] if the changes do not fit in memory.
    pub fn diff(&self, newer: &Self) -> Result<Vec<PixelChange>, BufferError> {
        if (self.width, self.height) != (newer.width, newer.height) {
            return Err(BufferError::SizeMismatch);
        }
        let mut changes = Vec::new();
        for ((old_row, new_row), y) in self.rows().zip(newer.rows()).zip(0..) {
            for ((&old, &new), x) in old_row.iter().zip(new_row).zip(0..) {
                if old != new {
                    push(&mut changes, PixelChange { x, y, index: new }, newer)?;
                }
            }
        }
        Ok(changes)
    }

    /// Returns the smallest rectangle that holds every pixel that differs in `newer`, or
    /// `None` if the buffers are equal.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if the buffers have different sizes.
    pub fn changed_rect(&self, newer: &Self) -> Result<Option<Rect>, BufferError> {
        if (self.width, self.height) != (newer.width, newer.height) {
            return Err(BufferError::SizeMismatch);
        }
        // Left, top, right and bottom edge, inclusive. `None` until a pixel differs.
        let mut bounds: Option<(u32, u32, u32, u32)> = None;
        for ((old_row, new_row), y) in self.rows().zip(newer.rows()).zip(0..) {
            if old_row == new_row {
                continue;
            }
            for ((old, new), x) in old_row.iter().zip(new_row).zip(0..) {
                if old != new {
                    bounds = Some(match bounds {
                        None => (x, y, x, y),
                        Some((left, top, right, _)) => (left.min(x), top, right.max(x), y),
                    });
                }
            }
        }
        Ok(bounds.map(|(left, top, right, bottom)| Rect {
            x: left,
            y: top,
            width: right - left + 1,
            height: bottom - top + 1,
        }))
    }

    /// Sets every pixel listed in `changes`, in order, so a later change to the same pixel wins.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::OutOfBounds`] for the first change outside the buffer. The buffer
    /// stays unchanged in that case.
    pub fn apply(&mut self, changes: &[PixelChange]) -> Result<(), BufferError> {
        if let Some(c) = changes.iter().find(|c| self.offset(c.x, c.y).is_none()) {
            return Err(BufferError::OutOfBounds { x: c.x, y: c.y });
        }
        for c in changes {
            self.set(c.x, c.y, c.index)?;
        }
        Ok(())
    }

    /// Returns the pixels inside `rect` that differ from `snapshot`, in row order, each with
    /// the snapshot index. Applying them with [`apply`](Self::apply) brings the rectangle back
    /// to its state in the snapshot and leaves the rest of the buffer unchanged.
    ///
    /// An empty `rect`, with zero width or height, returns no changes.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if the buffers have different sizes,
    /// [`BufferError::OutOfBounds`] if `rect` does not lie fully inside the buffer and
    /// [`BufferError::TooLarge`] if the changes do not fit in memory. For `OutOfBounds` the
    /// error holds the top left corner of `rect` if that lies outside, otherwise the bottom
    /// right corner.
    pub fn diff_rect(&self, snapshot: &Self, rect: Rect) -> Result<Vec<PixelChange>, BufferError> {
        if (self.width, self.height) != (snapshot.width, snapshot.height) {
            return Err(BufferError::SizeMismatch);
        }
        if rect.width == 0 || rect.height == 0 {
            return Ok(Vec::new());
        }
        if rect.x >= self.width || rect.y >= self.height {
            return Err(BufferError::OutOfBounds {
                x: rect.x,
                y: rect.y,
            });
        }
        let right = rect.x.saturating_add(rect.width - 1);
        let bottom = rect.y.saturating_add(rect.height - 1);
        if right >= self.width || bottom >= self.height {
            return Err(BufferError::OutOfBounds {
                x: right,
                y: bottom,
            });
        }
        let (left, width) = (rect.x as usize, rect.width as usize);
        let mut changes = Vec::new();
        let rows = self.rows().zip(snapshot.rows()).skip(rect.y as usize);
        for ((current, old), y) in rows.zip(rect.y..=bottom) {
            let span = left..left + width;
            let (Some(current), Some(old)) = (current.get(span.clone()), old.get(span)) else {
                continue;
            };
            for ((&now, &then), x) in current.iter().zip(old).zip(rect.x..) {
                if now != then {
                    push(&mut changes, PixelChange { x, y, index: then }, self)?;
                }
            }
        }
        Ok(changes)
    }

    fn offset(&self, x: u32, y: u32) -> Option<usize> {
        (x < self.width && y < self.height).then(|| y as usize * self.width as usize + x as usize)
    }

    fn rows(&self) -> std::slice::ChunksExact<'_, u8> {
        self.pixels.chunks_exact(self.width as usize)
    }
}

/// Moves the pixels of `rect` to the front of `bytes`, a grid of `width` by `height` pixels
/// of `bpp` bytes, and drops the rest. Returns `false` and changes nothing if `rect` is empty
/// or reaches outside the grid.
///
/// Rows only move toward the front, so no allocation is needed. A grid that loses more than
/// half of its bytes moves into a new, smaller allocation if one is available.
pub(crate) fn crop_rows(
    bytes: &mut Vec<u8>,
    width: u32,
    height: u32,
    bpp: usize,
    rect: Rect,
) -> bool {
    let inside = |start: u32, len: u32, max: u32| {
        len > 0 && start.checked_add(len).is_some_and(|end| end <= max)
    };
    if !inside(rect.x, rect.width, width) || !inside(rect.y, rect.height, height) {
        return false;
    }
    // Every value is inside the grid, whose byte length fits in usize.
    let stride = width as usize * bpp;
    let row = rect.width as usize * bpp;
    let left = rect.x as usize * bpp;
    for y in 0..rect.height as usize {
        let from = (rect.y as usize + y) * stride + left;
        bytes.copy_within(from..from + row, y * row);
    }
    let len = row * rect.height as usize;
    bytes.truncate(len);
    if len < bytes.capacity() / 2 {
        let mut smaller = Vec::new();
        if smaller.try_reserve_exact(len).is_ok() {
            smaller.extend_from_slice(bytes);
            *bytes = smaller;
        }
    }
    true
}

/// Adds a pixel of `image` to `changes`. A list of every pixel takes 12 times the memory of the
/// image, so it can run out.
pub(crate) fn push(
    changes: &mut Vec<PixelChange>,
    change: PixelChange,
    image: &IndexedBuffer,
) -> Result<(), BufferError> {
    if changes.len() == changes.capacity() {
        changes.try_reserve(1).map_err(|_| BufferError::TooLarge {
            width: image.width,
            height: image.height,
        })?;
    }
    changes.push(change);
    Ok(())
}

pub(crate) fn pixel_count(width: u32, height: u32) -> Result<usize, BufferError> {
    if width == 0 || height == 0 {
        return Err(BufferError::ZeroSize);
    }
    (width as usize)
        .checked_mul(height as usize)
        .ok_or(BufferError::TooLarge { width, height })
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn rejects_zero_width_or_height() {
        assert_eq!(IndexedBuffer::new(0, 4, 0), Err(BufferError::ZeroSize));
        assert_eq!(IndexedBuffer::new(4, 0, 0), Err(BufferError::ZeroSize));
    }

    #[test]
    fn rejects_buffers_that_do_not_fit_in_memory() {
        assert_eq!(
            IndexedBuffer::new(u32::MAX, u32::MAX, 0),
            Err(BufferError::TooLarge {
                width: u32::MAX,
                height: u32::MAX
            })
        );
    }

    #[test]
    fn rejects_pixel_data_of_the_wrong_length() {
        assert_eq!(
            IndexedBuffer::from_pixels(2, 2, vec![0; 3]),
            Err(BufferError::LengthMismatch {
                expected: 4,
                actual: 3
            })
        );
    }

    #[test]
    fn stores_pixels_row_by_row() {
        let buffer = IndexedBuffer::from_pixels(2, 2, vec![0, 1, 2, 3]).unwrap();

        assert_eq!(buffer.get(1, 0), Some(1));
        assert_eq!(buffer.get(0, 1), Some(2));
        assert_eq!(buffer.get(2, 0), None);
        assert_eq!(buffer.get(0, 2), None);
    }

    #[test]
    fn sets_pixels_inside_the_buffer_only() {
        let mut buffer = IndexedBuffer::new(3, 2, 0).unwrap();

        assert_eq!(buffer.set(2, 1, 7), Ok(()));
        assert_eq!(buffer.pixels(), &[0, 0, 0, 0, 0, 7]);
        assert_eq!(
            buffer.set(3, 0, 7),
            Err(BufferError::OutOfBounds { x: 3, y: 0 })
        );
    }

    #[test]
    fn restores_a_snapshot_from_its_pixels() {
        let mut buffer = IndexedBuffer::new(3, 2, 1).unwrap();
        buffer.set(1, 1, 5).unwrap();

        let restored =
            IndexedBuffer::from_pixels(buffer.width(), buffer.height(), buffer.pixels().to_vec());

        assert_eq!(restored, Ok(buffer));
    }

    #[test]
    fn diff_lists_changed_pixels_in_row_order() {
        let old = IndexedBuffer::new(3, 2, 0).unwrap();
        let mut newer = old.clone();
        newer.set(0, 1, 4).unwrap();
        newer.set(2, 0, 9).unwrap();

        assert_eq!(
            old.diff(&newer),
            Ok(vec![
                PixelChange {
                    x: 2,
                    y: 0,
                    index: 9
                },
                PixelChange {
                    x: 0,
                    y: 1,
                    index: 4
                },
            ])
        );
        assert_eq!(old.diff(&old), Ok(Vec::new()));
    }

    #[test]
    fn diff_rejects_buffers_of_different_sizes() {
        let a = IndexedBuffer::new(2, 3, 0).unwrap();
        let b = IndexedBuffer::new(3, 2, 0).unwrap();

        assert_eq!(a.diff(&b), Err(BufferError::SizeMismatch));
    }

    #[test]
    fn apply_leaves_the_buffer_unchanged_on_error() {
        let mut buffer = IndexedBuffer::new(2, 2, 0).unwrap();
        let changes = [
            PixelChange {
                x: 0,
                y: 0,
                index: 1,
            },
            PixelChange {
                x: 5,
                y: 0,
                index: 1,
            },
        ];

        assert_eq!(
            buffer.apply(&changes),
            Err(BufferError::OutOfBounds { x: 5, y: 0 })
        );
        assert_eq!(buffer.pixels(), &[0, 0, 0, 0]);
    }

    #[test]
    fn changed_rect_covers_every_changed_pixel() {
        let old = IndexedBuffer::new(5, 4, 0).unwrap();
        let mut newer = old.clone();
        newer.set(3, 1, 2).unwrap();
        newer.set(1, 2, 2).unwrap();

        assert_eq!(
            old.changed_rect(&newer),
            Ok(Some(Rect {
                x: 1,
                y: 1,
                width: 3,
                height: 2
            }))
        );
    }

    #[test]
    fn changed_rect_is_none_for_equal_buffers() {
        let buffer = IndexedBuffer::new(3, 3, 1).unwrap();

        assert_eq!(buffer.changed_rect(&buffer), Ok(None));
    }

    #[test]
    fn changed_rect_rejects_buffers_of_different_sizes() {
        let a = IndexedBuffer::new(2, 3, 0).unwrap();
        let b = IndexedBuffer::new(3, 2, 0).unwrap();

        assert_eq!(a.changed_rect(&b), Err(BufferError::SizeMismatch));
    }

    #[test]
    fn diff_rect_lists_snapshot_pixels_inside_the_rect() {
        let snapshot = IndexedBuffer::new(4, 3, 0).unwrap();
        let mut canvas = snapshot.clone();
        canvas.set(1, 1, 5).unwrap();
        canvas.set(3, 1, 5).unwrap();
        canvas.set(2, 2, 5).unwrap();
        let rect = Rect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        };

        assert_eq!(
            canvas.diff_rect(&snapshot, rect),
            Ok(vec![
                PixelChange {
                    x: 1,
                    y: 1,
                    index: 0
                },
                PixelChange {
                    x: 2,
                    y: 2,
                    index: 0
                },
            ])
        );
    }

    #[test]
    fn diff_rect_rejects_rects_outside_the_buffer() {
        let canvas = IndexedBuffer::new(4, 3, 0).unwrap();
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };

        assert_eq!(
            canvas.diff_rect(&canvas, rect(4, 0, 1, 1)),
            Err(BufferError::OutOfBounds { x: 4, y: 0 })
        );
        assert_eq!(
            canvas.diff_rect(&canvas, rect(2, 1, 3, 2)),
            Err(BufferError::OutOfBounds { x: 4, y: 2 })
        );
        assert_eq!(
            canvas.diff_rect(&canvas, rect(3, 2, u32::MAX, u32::MAX)),
            Err(BufferError::OutOfBounds {
                x: u32::MAX,
                y: u32::MAX
            })
        );
        assert_eq!(canvas.diff_rect(&canvas, rect(9, 9, 0, 5)), Ok(Vec::new()));
        assert_eq!(canvas.diff_rect(&canvas, rect(0, 0, 4, 3)), Ok(Vec::new()));
    }

    #[test]
    fn diff_rect_rejects_buffers_of_different_sizes() {
        let a = IndexedBuffer::new(2, 3, 0).unwrap();
        let b = IndexedBuffer::new(3, 2, 0).unwrap();
        let rect = Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };

        assert_eq!(a.diff_rect(&b, rect), Err(BufferError::SizeMismatch));
    }

    fn two_buffers_of_one_size() -> impl Strategy<Value = (IndexedBuffer, IndexedBuffer)> {
        (1u32..16, 1u32..16).prop_flat_map(|(width, height)| {
            let len = (width * height) as usize;
            (vec(0u8..4, len), vec(0u8..4, len)).prop_map(move |(a, b)| {
                (
                    IndexedBuffer::from_pixels(width, height, a).unwrap(),
                    IndexedBuffer::from_pixels(width, height, b).unwrap(),
                )
            })
        })
    }

    proptest! {
        #[test]
        fn applying_a_diff_gives_the_newer_buffer((old, newer) in two_buffers_of_one_size()) {
            let mut patched = old.clone();
            patched.apply(&old.diff(&newer).unwrap()).unwrap();
            prop_assert_eq!(patched, newer);
        }

        #[test]
        fn changed_rect_holds_every_change((old, newer) in two_buffers_of_one_size()) {
            let changes = old.diff(&newer).unwrap();
            match old.changed_rect(&newer).unwrap() {
                None => prop_assert!(changes.is_empty()),
                Some(r) => {
                    for c in changes {
                        prop_assert!(c.x >= r.x && c.x < r.x + r.width);
                        prop_assert!(c.y >= r.y && c.y < r.y + r.height);
                    }
                }
            }
        }

        #[test]
        fn diff_rect_brings_the_rect_back_and_nothing_else(
            (current, snapshot) in two_buffers_of_one_size(),
            corners in (0u32..16, 0u32..16, 0u32..16, 0u32..16),
        ) {
            let (x0, x1) = (corners.0.min(corners.1), corners.0.max(corners.1));
            let (y0, y1) = (corners.2.min(corners.3), corners.2.max(corners.3));
            let x1 = x1.min(current.width());
            let y1 = y1.min(current.height());
            let rect = Rect {
                x: x0.min(x1),
                y: y0.min(y1),
                width: x1 - x0.min(x1),
                height: y1 - y0.min(y1),
            };
            let mut restored = current.clone();
            restored.apply(&current.diff_rect(&snapshot, rect).unwrap()).unwrap();
            for y in 0..current.height() {
                for x in 0..current.width() {
                    let inside = x >= rect.x
                        && x < rect.x + rect.width
                        && y >= rect.y
                        && y < rect.y + rect.height;
                    let expected = if inside { &snapshot } else { &current };
                    prop_assert_eq!(restored.get(x, y), expected.get(x, y));
                }
            }
        }
    }
}
