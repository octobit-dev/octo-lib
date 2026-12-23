//! A selection that can sit anywhere on the `i32` plane: a [`Mask`] with an offset.

use crate::{BufferError, Mask, Rect, Span};

/// A set of selected pixels at any `i32` position, also past the canvas edges.
///
/// A selection is a [`Mask`] whose top left pixel sits at ([`x`](Self::x),
/// [`y`](Self::y)). Moving it past the canvas edge and back keeps every pixel, which a
/// canvas-sized `Mask` cannot do. Every operation crops the mask to the selected pixels, so
/// two selections of the same pixels are equal, and an empty selection is a 1x1 mask
/// without pixels at (0, 0). The rectangle around the selected pixels holds at most 64 Mi
/// pixels, the largest image of a document, so a union of two selections far apart fails
/// with an error instead of allocating gigabytes.
///
/// Build one from shapes with [`from_spans`](Self::from_spans), or from a magic wand or any
/// other mask with [`from_mask`](Self::from_mask). Combine selections with
/// [`union`](Self::union), [`intersect`](Self::intersect), [`subtract`](Self::subtract) and
/// [`invert`](Self::invert), also when they have different positions and sizes. A tool
/// that paints through a selection takes the part inside the rectangle it writes with
/// [`to_mask`](Self::to_mask).
///
/// ```
/// use octobit_core::{Rect, Selection, Style, rectangle};
///
/// let canvas = Rect { x: 0, y: 0, width: 8, height: 8 };
/// let mut selection = Selection::from_spans(rectangle((1, 1), (3, 2), Style::Fill))?;
/// assert_eq!(selection.bounds(), Some((1, 1, 3, 2)));
///
/// // Past the left edge and back: nothing is lost.
/// selection.translate(-10, 0)?;
/// assert_eq!(selection.to_mask(canvas)?.count(), 0);
/// selection.translate(10, 0)?;
/// assert_eq!(selection.to_mask(canvas)?.count(), 6);
///
/// // A magic wand selection from a canvas-sized mask.
/// let wand = octobit_core::Mask::from_bytes(2, 1, vec![0, 1])?;
/// let picked = Selection::from_mask(wand, 0, 0)?;
/// assert_eq!(picked.bounds(), Some((1, 0, 1, 1)));
/// # Ok::<(), octobit_core::BufferError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    x: i32,
    y: i32,
    /// Cropped to the selected pixels, or 1x1 without pixels when nothing is selected.
    mask: Mask,
}

/// An area on the `i32` plane in `i64`, so edges and sizes never overflow. Empty when the
/// width or height is 0 or less.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bounds {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

impl Bounds {
    fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    fn from_rect(rect: Rect) -> Self {
        Self {
            x: i64::from(rect.x),
            y: i64::from(rect.y),
            width: i64::from(rect.width),
            height: i64::from(rect.height),
        }
    }

    /// Returns the width and height as `u32`, or `TooLarge` if they do not fit.
    fn size(self) -> Result<(u32, u32), BufferError> {
        let side = |v: i64| u32::try_from(v.max(0)).unwrap_or(u32::MAX);
        let (width, height) = (side(self.width), side(self.height));
        if i64::from(width) != self.width || i64::from(height) != self.height {
            return Err(BufferError::TooLarge { width, height });
        }
        Ok((width, height))
    }
}

/// Whether every pixel of `bounds` lies in the `i32` range.
fn fits_i32(bounds: Bounds) -> bool {
    let min = i64::from(i32::MIN);
    let max = i64::from(i32::MAX);
    bounds.x >= min
        && bounds.y >= min
        && bounds.x + bounds.width - 1 <= max
        && bounds.y + bounds.height - 1 <= max
}

impl Selection {
    /// Creates a selection without pixels.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            x: 0,
            y: 0,
            mask: Mask {
                width: 1,
                height: 1,
                bytes: vec![0],
                count: 0,
            },
        }
    }

    /// Creates a selection of the pixels of `mask`, with its top left pixel at (`x`, `y`).
    /// A canvas-sized mask, for example from [`Mask::from_flood`], sits at (0, 0).
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::PositionOutOfRange`] if a selected pixel would lie past
    /// `i32::MAX`, and [`BufferError::TooLarge`] if the rectangle around the selected pixels
    /// holds more than 64 Mi pixels or does not fit in memory.
    pub fn from_mask(mask: Mask, x: i32, y: i32) -> Result<Self, BufferError> {
        Self::cropped(x.into(), y.into(), mask)
    }

    /// Creates a selection of the pixels in `spans`, for example a rectangle, an ellipse or a
    /// lasso from [`rectangle()`](crate::rectangle()), [`ellipse()`](crate::ellipse()) or
    /// [`polygon()`](crate::polygon()).
    ///
    /// The selection allocates one byte per pixel of the rectangle around the spans, at most
    /// 64 Mi, and keeps the spans in a list while it is built. Shapes reach past the canvas without
    /// limit, so [`clip`](crate::Ellipse::clip) them to the canvas or to the largest area a
    /// selection may cover.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the spans do not fit in memory or the rectangle
    /// around them holds more than 64 Mi pixels.
    ///
    /// ```
    /// use octobit_core::{Selection, Style, polygon};
    ///
    /// // A lasso that starts off the canvas.
    /// let lasso = Selection::from_spans(polygon(&[(-4, 0), (4, 0), (0, 4)], Style::Fill)?)?;
    /// assert_eq!(lasso.bounds(), Some((-4, 0, 9, 5)));
    /// assert!(lasso.contains(-4, 0));
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn from_spans(spans: impl IntoIterator<Item = Span>) -> Result<Self, BufferError> {
        let mut list: Vec<Span> = Vec::new();
        let mut area: Option<(i32, i32, i32, i32)> = None;
        for span in spans {
            if span.is_empty() {
                continue;
            }
            list.try_reserve(1).map_err(|_| BufferError::TooLarge {
                width: u32::MAX,
                height: u32::MAX,
            })?;
            list.push(span);
            area = Some(match area {
                None => (span.left, span.y, span.right, span.y),
                Some((l, t, r, b)) => (
                    l.min(span.left),
                    t.min(span.y),
                    r.max(span.right),
                    b.max(span.y),
                ),
            });
        }
        let Some((left, top, right, bottom)) = area else {
            return Ok(Self::empty());
        };
        let bounds = Bounds {
            x: left.into(),
            y: top.into(),
            width: i64::from(right) - i64::from(left) + 1,
            height: i64::from(bottom) - i64::from(top) + 1,
        };
        let (width, height) = bounds.size()?;
        let mut mask = Mask::with_count(width, height, zeros(bounds)?);
        let w = width as usize;
        for span in list {
            // Every span lies inside the bounds, so these offsets are in range.
            let row = (i64::from(span.y) - bounds.y) as usize * w;
            let from = row + (i64::from(span.left) - bounds.x) as usize;
            let to = row + (i64::from(span.right) - bounds.x) as usize;
            if let Some(pixels) = mask.bytes.get_mut(from..=to) {
                pixels.fill(1);
            }
        }
        mask.count = mask.bytes.iter().filter(|&&b| b == 1).count();
        Ok(Self {
            x: left,
            y: top,
            mask,
        })
    }

    /// Returns the column of the left edge of the selected pixels, 0 when nothing is
    /// selected.
    pub fn x(&self) -> i32 {
        self.x
    }

    /// Returns the row of the top edge of the selected pixels, 0 when nothing is selected.
    pub fn y(&self) -> i32 {
        self.y
    }

    /// Returns the mask of the selection, cropped to the selected pixels. Its top left pixel
    /// sits at ([`x`](Self::x), [`y`](Self::y)).
    pub fn mask(&self) -> &Mask {
        &self.mask
    }

    /// Returns the smallest rectangle around the selected pixels as left, top, width and
    /// height, or `None` if nothing is selected.
    pub fn bounds(&self) -> Option<(i32, i32, u32, u32)> {
        (!self.is_empty()).then_some((self.x, self.y, self.mask.width, self.mask.height))
    }

    /// Returns the number of selected pixels.
    pub fn count(&self) -> usize {
        self.mask.count
    }

    /// Returns whether no pixel is selected.
    pub fn is_empty(&self) -> bool {
        self.mask.count == 0
    }

    /// Returns whether the pixel at (`x`, `y`) is selected.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let column = u32::try_from(i64::from(x) - i64::from(self.x));
        let row = u32::try_from(i64::from(y) - i64::from(self.y));
        match (column, row) {
            (Ok(column), Ok(row)) => self.mask.contains(column, row),
            _ => false,
        }
    }

    /// Moves the selection by `dx` columns and `dy` rows.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::PositionOutOfRange`] if a selected pixel would leave the
    /// `i32` range. The selection stays unchanged in that case.
    pub fn translate(&mut self, dx: i32, dy: i32) -> Result<(), BufferError> {
        if self.is_empty() {
            return Ok(());
        }
        let moved = Bounds {
            x: i64::from(self.x) + i64::from(dx),
            y: i64::from(self.y) + i64::from(dy),
            ..self.bounds_i64()
        };
        if !fits_i32(moved) {
            return Err(BufferError::PositionOutOfRange);
        }
        // fits_i32 checked both corners.
        self.x = i32::try_from(moved.x).map_err(|_| BufferError::PositionOutOfRange)?;
        self.y = i32::try_from(moved.y).map_err(|_| BufferError::PositionOutOfRange)?;
        Ok(())
    }

    /// Adds the pixels of `other`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the rectangle around both selections holds more
    /// than 64 Mi pixels or does not fit in memory. The selection stays unchanged in that
    /// case.
    ///
    /// ```
    /// use octobit_core::{Selection, Style, rectangle};
    ///
    /// let mut a = Selection::from_spans(rectangle((-2, 0), (0, 0), Style::Fill))?;
    /// let b = Selection::from_spans(rectangle((5, 3), (5, 3), Style::Fill))?;
    /// a.union(&b)?;
    /// assert_eq!(a.count(), 4);
    /// assert_eq!(a.bounds(), Some((-2, 0, 8, 4)));
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn union(&mut self, other: &Self) -> Result<(), BufferError> {
        let area = self.bounds_i64().union(other.bounds_i64());
        let mut bytes = zeros(area)?;
        self.paint(&mut bytes, area, |a, b| a | b);
        other.paint(&mut bytes, area, |a, b| a | b);
        self.replace(area, bytes)
    }

    /// Keeps only the pixels that are also in `other`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the result does not fit in memory. The selection
    /// stays unchanged in that case.
    pub fn intersect(&mut self, other: &Self) -> Result<(), BufferError> {
        let area = self.bounds_i64().intersect(other.bounds_i64());
        if area.is_empty() {
            *self = Self::empty();
            return Ok(());
        }
        let mut bytes = zeros(area)?;
        self.paint(&mut bytes, area, |a, b| a | b);
        // `other` covers the whole area, so every byte outside it is already 0.
        other.paint(&mut bytes, area, |a, b| a & b);
        self.replace(area, bytes)
    }

    /// Removes the pixels of `other`.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the result does not fit in memory. The selection
    /// stays unchanged in that case.
    pub fn subtract(&mut self, other: &Self) -> Result<(), BufferError> {
        let area = self.bounds_i64();
        if area.intersect(other.bounds_i64()).is_empty() {
            return Ok(());
        }
        let mut bytes = zeros(area)?;
        self.paint(&mut bytes, area, |a, b| a | b);
        other.paint(&mut bytes, area, |a, b| a & !b);
        self.replace(area, bytes)
    }

    /// Selects the pixels of `area` that are not selected, and drops every pixel outside
    /// `area`. Inverting twice with the same `area` keeps the pixels of the selection inside
    /// it.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if `area` holds more than 64 Mi pixels or does not
    /// fit in memory, and
    /// [`BufferError::PositionOutOfRange`] if it reaches past `i32::MAX`. The selection stays
    /// unchanged in that case.
    ///
    /// ```
    /// use octobit_core::{Rect, Selection, Style, rectangle};
    ///
    /// let canvas = Rect { x: 0, y: 0, width: 4, height: 4 };
    /// let mut selection = Selection::from_spans(rectangle((0, 0), (1, 3), Style::Fill))?;
    /// selection.invert(canvas)?;
    /// assert_eq!(selection.bounds(), Some((2, 0, 2, 4)));
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn invert(&mut self, area: Rect) -> Result<(), BufferError> {
        let area = Bounds::from_rect(area);
        if area.is_empty() {
            *self = Self::empty();
            return Ok(());
        }
        if !fits_i32(area) {
            return Err(BufferError::PositionOutOfRange);
        }
        let (width, height) = area.size()?;
        let mut bytes = zeros(area)?;
        bytes.fill(1);
        self.paint(&mut bytes, area, |a, b| a & !b);
        let mask = Mask::with_count(width, height, bytes);
        *self = Self::cropped(area.x, area.y, mask)?;
        Ok(())
    }

    /// Returns the selected pixels inside `rect` as a mask of the size of `rect`, the mask
    /// that [`Document::write_indexed`](crate::Document::write_indexed) and
    /// [`write_rgba`](crate::Document::write_rgba) take for a write into `rect`. With the
    /// whole canvas as `rect` this is a canvas-sized mask; a tool that writes a small
    /// rectangle asks for that rectangle only.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::ZeroSize`] if `rect` is empty and [`BufferError::TooLarge`]
    /// if it holds more than 64 Mi pixels or does not fit in memory.
    pub fn to_mask(&self, rect: Rect) -> Result<Mask, BufferError> {
        if rect.width == 0 || rect.height == 0 {
            return Err(BufferError::ZeroSize);
        }
        let area = Bounds::from_rect(rect);
        let mut mask = Mask::with_count(rect.width, rect.height, zeros(area)?);
        self.paint(&mut mask.bytes, area, |a, b| a | b);
        mask.count = mask.bytes.iter().filter(|&&b| b == 1).count();
        Ok(mask)
    }

    fn bounds_i64(&self) -> Bounds {
        if self.is_empty() {
            return Bounds {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
        }
        Bounds {
            x: self.x.into(),
            y: self.y.into(),
            width: self.mask.width.into(),
            height: self.mask.height.into(),
        }
    }

    /// Combines the bytes of the selection into `out`, which covers `area` row by row, with
    /// `op(out, selected)` for every pixel of `area` that the selection's mask covers.
    fn paint(&self, out: &mut [u8], area: Bounds, op: impl Fn(u8, u8) -> u8) {
        let own = self.bounds_i64();
        let overlap = own.intersect(area);
        if overlap.is_empty() {
            return;
        }
        // The overlap lies inside both areas, so every offset below is in range and fits in
        // usize: the areas are buffers that already exist.
        let len = overlap.width as usize;
        let src_width = own.width as usize;
        let dst_width = area.width as usize;
        for row in 0..overlap.height {
            let y = overlap.y + row;
            let src = (y - own.y) as usize * src_width + (overlap.x - own.x) as usize;
            let dst = (y - area.y) as usize * dst_width + (overlap.x - area.x) as usize;
            let (Some(src), Some(dst)) = (
                self.mask.bytes.get(src..src + len),
                out.get_mut(dst..dst + len),
            ) else {
                continue;
            };
            for (d, &s) in dst.iter_mut().zip(src) {
                *d = op(*d, s) & 1;
            }
        }
    }

    /// Replaces the selection with `bytes` covering `area`, cropped.
    fn replace(&mut self, area: Bounds, bytes: Vec<u8>) -> Result<(), BufferError> {
        let (width, height) = area.size()?;
        let mask = Mask::with_count(width, height, bytes);
        *self = Self::cropped(area.x, area.y, mask)?;
        Ok(())
    }

    /// Creates a selection of `mask` at (`x`, `y`), cropped to its pixels.
    fn cropped(x: i64, y: i64, mask: Mask) -> Result<Self, BufferError> {
        let Some(inner) = mask.bounds() else {
            return Ok(Self::empty());
        };
        let bounds = Bounds {
            x: x + i64::from(inner.x),
            y: y + i64::from(inner.y),
            width: inner.width.into(),
            height: inner.height.into(),
        };
        if !fits_i32(bounds) {
            return Err(BufferError::PositionOutOfRange);
        }
        if u64::from(inner.width) * u64::from(inner.height) > MAX_PIXELS {
            return Err(BufferError::TooLarge {
                width: inner.width,
                height: inner.height,
            });
        }
        let (x, y) = (
            i32::try_from(bounds.x).map_err(|_| BufferError::PositionOutOfRange)?,
            i32::try_from(bounds.y).map_err(|_| BufferError::PositionOutOfRange)?,
        );
        if (inner.width, inner.height) == (mask.width, mask.height) {
            return Ok(Self { x, y, mask });
        }
        let mut cropped = Mask::with_count(inner.width, inner.height, zeros(bounds)?);
        let (w, src_width) = (inner.width as usize, mask.width as usize);
        for row in 0..inner.height as usize {
            let src = (inner.y as usize + row) * src_width + inner.x as usize;
            let dst = row * w;
            if let (Some(src), Some(dst)) = (
                mask.bytes.get(src..src + w),
                cropped.bytes.get_mut(dst..dst + w),
            ) {
                dst.copy_from_slice(src);
            }
        }
        cropped.count = mask.count;
        Ok(Self {
            x,
            y,
            mask: cropped,
        })
    }
}

impl Default for Selection {
    fn default() -> Self {
        Self::empty()
    }
}

/// The most pixels a selection's mask, or a mask from [`Selection::to_mask`], may cover.
const MAX_PIXELS: u64 = 64 << 20;

/// Allocates a zeroed buffer for `area`, at most [`MAX_PIXELS`].
fn zeros(area: Bounds) -> Result<Vec<u8>, BufferError> {
    let (width, height) = area.size()?;
    let too_large = BufferError::TooLarge { width, height };
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(too_large);
    }
    let len = usize::try_from(pixels).map_err(|_| too_large.clone())?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| too_large)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::{Style, rectangle};

    type Pixels = BTreeSet<(i64, i64)>;

    fn pixels(selection: &Selection) -> Pixels {
        let mask = selection.mask();
        let mut out = Pixels::new();
        for row in 0..mask.height() {
            for column in 0..mask.width() {
                if mask.contains(column, row) {
                    out.insert((
                        i64::from(selection.x()) + i64::from(column),
                        i64::from(selection.y()) + i64::from(row),
                    ));
                }
            }
        }
        out
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Checks the invariants: cropped to its pixels, or the canonical empty selection.
    fn assert_normal(selection: &Selection) {
        if selection.is_empty() {
            assert_eq!(selection, &Selection::empty());
            return;
        }
        let mask = selection.mask();
        assert_eq!(mask.bounds(), Some(rect(0, 0, mask.width(), mask.height())));
        assert_eq!(
            mask.count(),
            mask.as_bytes().iter().filter(|&&b| b == 1).count()
        );
    }

    #[test]
    fn empty_selection() {
        let empty = Selection::empty();
        assert!(empty.is_empty());
        assert_eq!(empty.bounds(), None);
        assert_eq!(empty.count(), 0);
        assert_eq!(Selection::default(), empty);
        assert_eq!(Selection::from_spans([]).unwrap(), empty);
        let none = Mask::empty(3, 3).unwrap();
        assert_eq!(Selection::from_mask(none, 5, 5).unwrap(), empty);
        let mut moved = empty.clone();
        moved.translate(i32::MAX, i32::MIN).unwrap();
        assert_eq!(moved, empty);
        assert_eq!(empty.to_mask(rect(0, 0, 2, 2)).unwrap().count(), 0);
    }

    #[test]
    fn from_mask_crops_and_offsets() {
        let mask = Mask::from_bytes(3, 3, vec![0, 0, 0, 0, 1, 1, 0, 0, 0]).unwrap();
        let selection = Selection::from_mask(mask, -5, 7).unwrap();
        assert_eq!(selection.bounds(), Some((-4, 8, 2, 1)));
        assert!(selection.contains(-4, 8) && selection.contains(-3, 8));
        assert!(!selection.contains(-5, 7));
        assert!(!selection.contains(i32::MIN, i32::MAX));
        assert_normal(&selection);
    }

    #[test]
    fn from_mask_rejects_pixels_past_i32() {
        let mask = Mask::from_bytes(2, 1, vec![0, 1]).unwrap();
        assert_eq!(
            Selection::from_mask(mask.clone(), i32::MAX, 0),
            Err(BufferError::PositionOutOfRange)
        );
        // The pixel at column 1 lands exactly on i32::MAX.
        let edge = Selection::from_mask(mask, i32::MAX - 1, i32::MAX).unwrap();
        assert_eq!(edge.bounds(), Some((i32::MAX, i32::MAX, 1, 1)));
    }

    #[test]
    fn spans_at_the_i32_limits() {
        let spans = [
            Span {
                y: i32::MIN,
                left: i32::MIN,
                right: i32::MIN + 1,
            },
            Span {
                y: i32::MIN + 1,
                left: i32::MIN,
                right: i32::MIN,
            },
            Span {
                y: 3,
                left: 5,
                right: 4,
            },
        ];
        let selection = Selection::from_spans(spans).unwrap();
        assert_eq!(selection.bounds(), Some((i32::MIN, i32::MIN, 2, 2)));
        assert_eq!(selection.count(), 3);
        // Spans across the whole plane need 2^64 bytes.
        let huge = rectangle((i32::MIN, i32::MIN), (i32::MAX, i32::MIN + 1), Style::Fill);
        assert!(matches!(
            Selection::from_spans(huge),
            Err(BufferError::TooLarge { .. })
        ));
    }

    #[test]
    fn selections_stay_within_64_mi_pixels() {
        // 8193 x 8193 pixels is just over 64 Mi.
        let a = Selection::from_spans(rectangle((0, 0), (0, 0), Style::Fill)).unwrap();
        let b = Selection::from_spans(rectangle((8192, 8192), (8192, 8192), Style::Fill)).unwrap();
        let mut union = a.clone();
        assert_eq!(
            union.union(&b),
            Err(BufferError::TooLarge {
                width: 8193,
                height: 8193
            })
        );
        assert_eq!(union, a);
        let mut inverted = Selection::empty();
        assert!(matches!(
            inverted.invert(rect(0, 0, 8193, 8193)),
            Err(BufferError::TooLarge { .. })
        ));
        assert!(matches!(
            a.to_mask(rect(0, 0, 8193, 8193)),
            Err(BufferError::TooLarge { .. })
        ));
        // A mask that is already cropped is checked too.
        let big = Mask::from_bytes(8193, 8193, vec![1; 8193 * 8193]).unwrap();
        assert!(matches!(
            Selection::from_mask(big, 0, 0),
            Err(BufferError::TooLarge { .. })
        ));
    }

    #[test]
    fn translate_stops_at_i32() {
        let mut selection = Selection::from_spans(rectangle((0, 0), (1, 1), Style::Fill)).unwrap();
        let before = selection.clone();
        assert_eq!(
            selection.translate(i32::MAX, 0),
            Err(BufferError::PositionOutOfRange)
        );
        assert_eq!(selection, before);
        selection.translate(i32::MAX - 1, i32::MIN).unwrap();
        assert_eq!(selection.bounds(), Some((i32::MAX - 1, i32::MIN, 2, 2)));
        assert_eq!(
            selection.translate(0, -1),
            Err(BufferError::PositionOutOfRange)
        );
    }

    #[test]
    fn to_mask_clips_to_the_rectangle() {
        let selection = Selection::from_spans(rectangle((-2, -2), (1, 1), Style::Fill)).unwrap();
        let mask = selection.to_mask(rect(0, 0, 4, 4)).unwrap();
        assert_eq!(mask.count(), 4);
        assert_eq!(mask.bounds(), Some(rect(0, 0, 2, 2)));
        let far = selection.to_mask(rect(u32::MAX - 1, 0, 1, 1)).unwrap();
        assert_eq!(far.count(), 0);
        assert_eq!(
            selection.to_mask(rect(0, 0, 0, 4)),
            Err(BufferError::ZeroSize)
        );
    }

    #[test]
    fn invert_rejects_areas_past_i32() {
        let mut selection = Selection::empty();
        assert_eq!(
            selection.invert(rect(u32::MAX - 1, 0, 1, 1)),
            Err(BufferError::PositionOutOfRange)
        );
        selection.invert(rect(0, 0, 0, 0)).unwrap();
        assert!(selection.is_empty());
        selection.invert(rect(2, 3, 2, 1)).unwrap();
        assert_eq!(selection.bounds(), Some((2, 3, 2, 1)));
    }

    #[test]
    fn operations_between_far_apart_selections() {
        let a =
            Selection::from_spans(rectangle((i32::MIN, 0), (i32::MIN, 0), Style::Fill)).unwrap();
        let b =
            Selection::from_spans(rectangle((i32::MAX, 0), (i32::MAX, 0), Style::Fill)).unwrap();
        // The union would need a mask 2^32 pixels wide.
        let mut union = a.clone();
        assert!(matches!(union.union(&b), Err(BufferError::TooLarge { .. })));
        assert_eq!(union, a);
        let mut both = a.clone();
        both.intersect(&b).unwrap();
        assert!(both.is_empty());
        let mut rest = a.clone();
        rest.subtract(&b).unwrap();
        assert_eq!(rest, a);
    }

    /// A small random selection: a mask up to 12x12 at an offset that is either small or
    /// near the `i32` limits.
    fn selection() -> impl Strategy<Value = Selection> {
        let offset = prop_oneof![
            -20i32..20,
            Just(i32::MIN),
            (i32::MAX - 30)..=(i32::MAX - 11),
        ];
        (1u32..12, 1u32..12, offset.clone(), offset).prop_flat_map(|(w, h, x, y)| {
            vec(0u8..2, (w * h) as usize).prop_map(move |bytes| {
                Selection::from_mask(Mask::from_bytes(w, h, bytes).unwrap(), x, y).unwrap()
            })
        })
    }

    fn small_selection() -> impl Strategy<Value = Selection> {
        (1u32..10, 1u32..10, -12i32..12, -12i32..12).prop_flat_map(|(w, h, x, y)| {
            vec(0u8..2, (w * h) as usize).prop_map(move |bytes| {
                Selection::from_mask(Mask::from_bytes(w, h, bytes).unwrap(), x, y).unwrap()
            })
        })
    }

    proptest! {
        #[test]
        fn translate_there_and_back_keeps_every_pixel(
            s in selection(),
            dx in (i32::MIN + 1)..=i32::MAX,
            dy in (i32::MIN + 1)..=i32::MAX,
        ) {
            let mut moved = s.clone();
            if moved.translate(dx, dy).is_ok() {
                prop_assert_eq!(moved.count(), s.count());
                let shifted: Pixels = pixels(&s)
                    .into_iter()
                    .map(|(x, y)| (x + i64::from(dx), y + i64::from(dy)))
                    .collect();
                prop_assert_eq!(pixels(&moved), shifted);
                moved.translate(-dx, -dy).unwrap();
                prop_assert_eq!(moved, s);
            } else {
                prop_assert_eq!(moved, s);
            }
        }

        #[test]
        fn set_operations_match_per_pixel(a in small_selection(), b in small_selection()) {
            let (pa, pb) = (pixels(&a), pixels(&b));
            let mut union = a.clone();
            union.union(&b).unwrap();
            prop_assert_eq!(pixels(&union), pa.union(&pb).copied().collect::<Pixels>());
            assert_normal(&union);
            let mut both = a.clone();
            both.intersect(&b).unwrap();
            prop_assert_eq!(pixels(&both), pa.intersection(&pb).copied().collect::<Pixels>());
            assert_normal(&both);
            let mut rest = a.clone();
            rest.subtract(&b).unwrap();
            prop_assert_eq!(pixels(&rest), pa.difference(&pb).copied().collect::<Pixels>());
            assert_normal(&rest);
        }

        #[test]
        fn set_operations_near_the_limits(a in selection(), b in selection()) {
            let (pa, pb) = (pixels(&a), pixels(&b));
            let mut both = a.clone();
            both.intersect(&b).unwrap();
            prop_assert_eq!(pixels(&both), pa.intersection(&pb).copied().collect::<Pixels>());
            let mut rest = a.clone();
            rest.subtract(&b).unwrap();
            prop_assert_eq!(pixels(&rest), pa.difference(&pb).copied().collect::<Pixels>());
            let mut union = a.clone();
            match union.union(&b) {
                Ok(()) => prop_assert_eq!(
                    pixels(&union),
                    pa.union(&pb).copied().collect::<Pixels>()
                ),
                Err(e) => {
                    prop_assert!(matches!(e, BufferError::TooLarge { .. }), "{e:?}");
                    prop_assert_eq!(union, a);
                }
            }
        }

        #[test]
        fn invert_twice_keeps_the_pixels_inside(
            s in small_selection(),
            x in 0u32..8,
            y in 0u32..8,
            w in 0u32..10,
            h in 0u32..10,
        ) {
            let area = rect(x, y, w, h);
            let inside: Pixels = pixels(&s)
                .into_iter()
                .filter(|&(px, py)| {
                    (i64::from(x)..i64::from(x) + i64::from(w)).contains(&px)
                        && (i64::from(y)..i64::from(y) + i64::from(h)).contains(&py)
                })
                .collect();
            let mut once = s.clone();
            once.invert(area).unwrap();
            prop_assert_eq!(once.count(), (w * h) as usize - inside.len());
            prop_assert!(pixels(&once).is_disjoint(&inside));
            once.invert(area).unwrap();
            prop_assert_eq!(pixels(&once), inside);
            assert_normal(&once);
        }

        #[test]
        fn to_mask_matches_contains(s in small_selection(), x in 0u32..6, y in 0u32..6) {
            let area = rect(x, y, 7, 5);
            let mask = s.to_mask(area).unwrap();
            for row in 0..5 {
                for column in 0..7 {
                    let selected = s.contains((x + column) as i32, (y + row) as i32);
                    prop_assert_eq!(mask.contains(column, row), selected);
                }
            }
        }
    }
}
