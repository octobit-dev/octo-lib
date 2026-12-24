//! A selection that can sit anywhere on the `i32` plane: a [`Mask`] with an offset.

use std::collections::TryReserveError;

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
/// [`to_mask`](Self::to_mask), and a UI draws the border from [`outline`](Self::outline).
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

    /// Returns the outline of the selection as closed loops along the pixel corners, for a
    /// UI to draw as an animated border.
    ///
    /// The pixel at (x, y) has its corners at (x, y) and (x + 1, y + 1), so the outline of
    /// that one pixel is (x, y), (x + 1, y), (x + 1, y + 1), (x, y + 1). Points are `i64`,
    /// because the right edge of a pixel at `i32::MAX` does not fit in `i32`. A loop holds
    /// only the points where it turns, and its last point connects back to its first.
    ///
    /// - The selected pixels are always on the right hand side: with y down, a loop around
    ///   selected pixels runs clockwise and a loop around a hole counterclockwise.
    /// - Two selected pixels that touch only at a corner are not connected there: each has
    ///   its own loop, or the loop passes the corner twice without crossing itself. So
    ///   every group of pixels connected by their edges has one loop around it, and holes
    ///   that touch at a corner share one.
    /// - A loop starts at the left end of the first top edge of a selected pixel on it, row
    ///   by row and left to right, and runs right from there. The loops come in the order of
    ///   their first points.
    ///
    /// Filling the loops with the even-odd or the nonzero rule gives the selected pixels
    /// back. An empty selection has no loops.
    ///
    /// The time is proportional to the pixels of the [`mask`](Self::mask) plus the length of
    /// the outline. A dithered selection has millions of points, more than a UI can draw, so
    /// `max_points` limits the points of all loops together. The points are counted first,
    /// row by row, so an outline past the limit fails at the row that passes it, before
    /// anything is allocated. A UI can then draw [`bounds`](Self::bounds) or the pixels
    /// themselves.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooManyPoints`] if the outline has more than `max_points`
    /// points, and [`BufferError::TooLarge`] if it does not fit in memory.
    ///
    /// ```
    /// use octobit_core::{Selection, Style, rectangle};
    ///
    /// let mut frame = Selection::from_spans(rectangle((-1, 0), (3, 4), Style::Fill))?;
    /// let hole = Selection::from_spans(rectangle((1, 2), (1, 2), Style::Fill))?;
    /// frame.subtract(&hole)?;
    ///
    /// let loops = frame.outline(1000)?;
    /// assert_eq!(loops[0], [(-1, 0), (4, 0), (4, 5), (-1, 5)]);
    /// // The hole starts at the top edge of the pixel below it.
    /// assert_eq!(loops[1], [(1, 3), (2, 3), (2, 2), (1, 2)]);
    /// assert!(frame.outline(7).is_err());
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn outline(&self, max_points: usize) -> Result<Vec<Vec<(i64, i64)>>, BufferError> {
        let mut loops = Vec::new();
        if self.is_empty() {
            return Ok(loops);
        }
        if turns_exceed(&self.mask, max_points) {
            return Err(BufferError::TooManyPoints { limit: max_points });
        }
        let too_large = || BufferError::TooLarge {
            width: self.mask.width,
            height: self.mask.height,
        };
        let width = self.mask.width as usize;
        let mut edges = top_edges(&self.mask).map_err(|_| too_large())?;
        for word in 0..edges.len() {
            // Tracing a loop clears the bits of its top edges, this one first.
            while let Some(bits) = edges.get(word).copied().filter(|&bits| bits != 0) {
                let pixel = word * 64 + bits.trailing_zeros() as usize;
                let start = (pixel % width, pixel / width);
                let mut points = Vec::new();
                self.trace(start, &mut edges, |(x, y)| {
                    points.try_reserve(1).map_err(|_| too_large())?;
                    // At most 2^26 from the top left pixel, so nothing is lost.
                    points.push((i64::from(self.x) + x as i64, i64::from(self.y) + y as i64));
                    Ok(())
                })?;
                loops.try_reserve(1).map_err(|_| too_large())?;
                loops.push(points);
            }
        }
        Ok(loops)
    }

    /// Walks the loop that runs right from the corner `start`, relative to the top left
    /// pixel, calls `turn` for `start` and every later corner where it turns, and clears the
    /// bit of every top edge it passes.
    fn trace(
        &self,
        start: (usize, usize),
        edges: &mut [u64],
        mut turn: impl FnMut((usize, usize)) -> Result<(), BufferError>,
    ) -> Result<(), BufferError> {
        let width = self.mask.width as usize;
        // Column -1 and row -1 wrap to `usize::MAX`, which is outside too.
        let selected = |x: usize, y: usize| {
            x < width
                && y.checked_mul(width)
                    .and_then(|row| self.mask.bytes.get(row + x))
                    == Some(&1)
        };
        let (mut x, mut y) = start;
        let mut heading = Heading::Right;
        turn(start)?;
        loop {
            // The two pixels ahead of the corner the loop moves to: the one on the right hand
            // side, where the selected pixels are, and the one on the left.
            let (right, left) = match heading {
                Heading::Right => {
                    let pixel = y * width + x;
                    if let Some(bits) = edges.get_mut(pixel / 64) {
                        *bits &= !(1 << (pixel % 64));
                    }
                    x += 1;
                    ((x, y), (x, y.wrapping_sub(1)))
                }
                Heading::Down => {
                    y += 1;
                    ((x.wrapping_sub(1), y), (x, y))
                }
                Heading::Left => {
                    x -= 1;
                    (
                        (x.wrapping_sub(1), y.wrapping_sub(1)),
                        (x.wrapping_sub(1), y),
                    )
                }
                Heading::Up => {
                    y -= 1;
                    (
                        (x, y.wrapping_sub(1)),
                        (x.wrapping_sub(1), y.wrapping_sub(1)),
                    )
                }
            };
            // Without a pixel ahead on the right the loop turns right, also when the one on
            // the left is selected: pixels that touch at a corner are not connected.
            let next = if !selected(right.0, right.1) {
                heading.turned_right()
            } else if selected(left.0, left.1) {
                heading.turned_left()
            } else {
                heading
            };
            // The loop came to `start` from another direction, or an earlier top edge would
            // have started it, so `start` is a turn as well.
            if (x, y) == start && next == Heading::Right {
                return Ok(());
            }
            if next != heading {
                turn((x, y))?;
            }
            heading = next;
        }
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

/// The direction an outline runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heading {
    Right,
    Down,
    Left,
    Up,
}

impl Heading {
    fn turned_right(self) -> Self {
        match self {
            Self::Right => Self::Down,
            Self::Down => Self::Left,
            Self::Left => Self::Up,
            Self::Up => Self::Right,
        }
    }

    fn turned_left(self) -> Self {
        match self {
            Self::Right => Self::Up,
            Self::Up => Self::Left,
            Self::Left => Self::Down,
            Self::Down => Self::Right,
        }
    }
}

/// Returns whether the outline of `mask` has more than `limit` points.
///
/// The outline turns once at a corner where one or three of the four pixels around it are
/// selected, and twice where only two that touch at the corner are.
fn turns_exceed(mask: &Mask, limit: usize) -> bool {
    let width = mask.width as usize;
    // Two turns at every corner is more than there can be.
    let most = (width as u64 + 1)
        .saturating_mul(u64::from(mask.height) + 1)
        .saturating_mul(2);
    if limit as u64 >= most {
        return false;
    }
    let row = |y: usize| {
        let start = y.checked_mul(width)?;
        mask.bytes.get(start..start.checked_add(width)?)
    };
    let mut left = limit;
    for y in 0..=mask.height as usize {
        let turns = match (y.checked_sub(1).and_then(row), row(y)) {
            (Some(above), Some(below)) => turns_between(above, below),
            // The edge of the mask: a turn at both ends of every run.
            (Some(only), None) | (None, Some(only)) => only
                .chunk_by(|a, b| a == b)
                .filter(|run| run.first() == Some(&1))
                .count()
                .saturating_mul(2),
            (None, None) => 0,
        };
        match left.checked_sub(turns) {
            Some(rest) => left = rest,
            None => return true,
        }
    }
    false
}

/// Returns how often the outline turns at the corners between two rows of a mask.
fn turns_between(above: &[u8], below: &[u8]) -> usize {
    // The first and last corner have pixels on one side only.
    let ends = [
        above.first().zip(below.first()),
        above.last().zip(below.last()),
    ];
    let mut turns = ends.into_iter().flatten().filter(|(a, b)| a != b).count();
    // At most 2 turns per corner, so 64 corners fit in a byte, which adds up faster.
    let columns = |from: usize| {
        let rows = (above.get(from..), below.get(from..));
        let (a, b) = (rows.0.unwrap_or_default(), rows.1.unwrap_or_default());
        a.chunks(64).zip(b.chunks(64))
    };
    for ((a, b), (c, d)) in columns(0).zip(columns(1)) {
        let left = a.iter().zip(b);
        let right = c.iter().zip(d);
        let sum = left.zip(right).fold(0u8, |sum, ((a, b), (c, d))| {
            let odd = a ^ b ^ c ^ d;
            let crossing = (a ^ b) & (a ^ c) & !odd & 1;
            sum.wrapping_add(odd + 2 * crossing)
        });
        turns += usize::from(sum);
    }
    turns
}

/// Returns one bit per pixel of `mask`, the first in the lowest bit of the first word, set
/// for each pixel in the mask without a pixel above it.
fn top_edges(mask: &Mask) -> Result<Vec<u64>, TryReserveError> {
    let width = mask.width as usize;
    let mut edges = Vec::new();
    edges.try_reserve_exact(mask.bytes.len().div_ceil(64))?;
    let mut word = 0;
    let mut bit = 0;
    let above = std::iter::repeat_n(&0, width).chain(&mask.bytes);
    for (&pixel, &above) in mask.bytes.iter().zip(above) {
        word |= u64::from(pixel & !above & 1) << bit;
        bit += 1;
        if bit == 64 {
            edges.push(word);
            (word, bit) = (0, 0);
        }
    }
    if bit > 0 {
        edges.push(word);
    }
    Ok(edges)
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
    use crate::{Connectivity, IndexedBuffer, Regions, Style, rectangle};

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

    #[test]
    fn outline_of_nothing_and_of_one_pixel() {
        assert_eq!(Selection::empty().outline(0), Ok(Vec::new()));
        let dot = |x, y| Selection::from_spans(rectangle((x, y), (x, y), Style::Fill)).unwrap();
        assert_eq!(
            dot(-1, 2).outline(4),
            Ok(vec![vec![(-1, 2), (0, 2), (0, 3), (-1, 3)]])
        );
        // The right and bottom edges of the last pixel lie past i32::MAX.
        let (min, max) = (i64::from(i32::MIN), i64::from(i32::MAX));
        assert_eq!(
            dot(i32::MAX, i32::MIN).outline(4),
            Ok(vec![vec![
                (max, min),
                (max + 1, min),
                (max + 1, min + 1),
                (max, min + 1)
            ]])
        );
        assert_eq!(
            dot(i32::MIN, i32::MAX).outline(4).unwrap()[0][2],
            (min + 1, max + 1)
        );
    }

    #[test]
    fn outline_stops_at_the_limit() {
        let mask = Mask::from_bytes(5, 1, vec![1, 0, 1, 0, 1]).unwrap();
        let dots = Selection::from_mask(mask, 0, 0).unwrap();
        assert_eq!(dots.outline(12).map(|loops| loops.len()), Ok(3));
        for limit in [0, 1, 4, 11] {
            assert_eq!(
                dots.outline(limit),
                Err(BufferError::TooManyPoints { limit })
            );
        }
        // A pixel at a corner of another counts twice there: 8 points, not 7.
        let two = Mask::from_bytes(2, 2, vec![0, 1, 1, 0]).unwrap();
        let two = Selection::from_mask(two, 0, 0).unwrap();
        assert!(two.outline(8).is_ok() && two.outline(7).is_err());
        // Only turns count, however long the edges are.
        let long = Selection::from_spans(rectangle((0, 0), (99_999, 99), Style::Fill)).unwrap();
        assert_eq!(long.outline(4).map(|loops| loops.len()), Ok(1));
    }

    #[test]
    fn outline_at_corners_that_touch() {
        // Two pixels that touch at a corner are two loops.
        let mask = Mask::from_bytes(2, 2, vec![1, 0, 0, 1]).unwrap();
        let two = Selection::from_mask(mask, 0, 0).unwrap();
        assert_eq!(
            two.outline(8),
            Ok(vec![
                vec![(0, 0), (1, 0), (1, 1), (0, 1)],
                vec![(1, 1), (2, 1), (2, 2), (1, 2)],
            ])
        );
        // Two holes that touch at (2, 2) share a loop, which passes that corner twice.
        #[rustfmt::skip]
        let bytes = vec![
            1, 1, 1, 1,
            1, 0, 1, 1,
            1, 1, 0, 1,
            1, 1, 1, 1,
        ];
        let holes = Selection::from_mask(Mask::from_bytes(4, 4, bytes).unwrap(), 0, 0).unwrap();
        let loops = holes.outline(100).unwrap();
        assert_eq!(loops.len(), 2);
        assert_eq!(
            loops[1],
            [
                (1, 2),
                (2, 2),
                (2, 3),
                (3, 3),
                (3, 2),
                (2, 2),
                (2, 1),
                (1, 1)
            ]
        );
    }

    /// Returns how often `loops` run around the pixel at (`x`, `y`) clockwise, and how many
    /// of their edges lie to its left.
    fn winding(loops: &[Vec<(i64, i64)>], x: i64, y: i64) -> (i32, u32) {
        let (mut turns, mut edges) = (0, 0);
        for points in loops {
            for (i, &(x0, y0)) in points.iter().enumerate() {
                let (_, y1) = points[(i + 1) % points.len()];
                if x0 <= x && (y0.min(y1)..y0.max(y1)).contains(&y) {
                    // Up on the left side is clockwise with y down.
                    turns += if y1 < y0 { 1 } else { -1 };
                    edges += 1;
                }
            }
        }
        (turns, edges)
    }

    proptest! {
        #[test]
        fn outline_filled_gives_the_pixels_back(s in selection()) {
            let loops = s.outline(usize::MAX).unwrap();
            let (left, top) = (i64::from(s.x()), i64::from(s.y()));
            for y in top - 1..=top + 13 {
                for x in left - 1..=left + 13 {
                    let selected = match (i32::try_from(x), i32::try_from(y)) {
                        (Ok(x), Ok(y)) => s.contains(x, y),
                        _ => false,
                    };
                    let (turns, edges) = winding(&loops, x, y);
                    prop_assert_eq!(edges % 2 == 1, selected, "even-odd at ({}, {})", x, y);
                    prop_assert_eq!(turns, i32::from(selected), "nonzero at ({}, {})", x, y);
                }
            }
            let mut starts = Vec::new();
            for points in &loops {
                prop_assert!(points.len() >= 4 && points.len() % 2 == 0);
                // Right first, then every point is a turn between a row and a column.
                for (i, &(x0, y0)) in points.iter().enumerate() {
                    let (x1, y1) = points[(i + 1) % points.len()];
                    if i % 2 == 0 {
                        prop_assert!(y0 == y1 && x0 != x1);
                    } else {
                        prop_assert!(x0 == x1 && y0 != y1);
                    }
                }
                prop_assert!(points[1].0 > points[0].0);
                starts.push((points[0].1, points[0].0));
            }
            prop_assert!(starts.is_sorted());
            // The limit is exact.
            let total: usize = loops.iter().map(Vec::len).sum();
            if let Some(limit) = total.checked_sub(1) {
                prop_assert_eq!(s.outline(total), Ok(loops));
                prop_assert_eq!(s.outline(limit), Err(BufferError::TooManyPoints { limit }));
            }
        }

        #[test]
        fn outline_has_one_clockwise_loop_per_connected_area(s in selection()) {
            let mask = s.mask();
            let image =
                IndexedBuffer::from_pixels(mask.width(), mask.height(), mask.as_bytes().to_vec())
                    .unwrap();
            let regions = Regions::find(&image, Connectivity::Four).unwrap();
            let areas = regions.regions().iter().filter(|r| r.index == 1).count();
            let loops = s.outline(usize::MAX).unwrap();
            let clockwise = loops.iter().filter(|points| {
                let twice: i64 = (0..points.len())
                    .map(|i| {
                        let ((x0, y0), (x1, y1)) = (points[i], points[(i + 1) % points.len()]);
                        // Relative to the first point, so nothing overflows.
                        let (x, y) = points[0];
                        (x0 - x) * (y1 - y) - (x1 - x) * (y0 - y)
                    })
                    .sum();
                twice > 0
            });
            prop_assert_eq!(clockwise.count(), areas);
        }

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
