use std::cmp::Ordering;
use std::iter::FusedIterator;

use crate::line::row_run;
use crate::{BufferError, Rect};

/// The pixels from column `left` to column `right` of row `y`, both included.
///
/// Shapes and masks give their pixels as spans, so a tool can fill a row at a time.
/// Coordinates are signed, because a shape dragged past the top or left edge of a canvas
/// has pixels at negative positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    /// The row.
    pub y: i32,
    /// The first column.
    pub left: i32,
    /// The last column, never less than `left` in spans from this crate.
    pub right: i32,
}

impl Span {
    /// Returns the number of pixels: `right - left + 1`, or 0 if `right` is less than `left`.
    #[must_use]
    pub fn len(&self) -> u64 {
        u64::try_from(i64::from(self.right) - i64::from(self.left) + 1).unwrap_or(0)
    }

    /// Returns whether the span has no pixels, because `right` is less than `left`. Spans
    /// from this crate are never empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.right < self.left
    }

    /// Returns whether column `x` is part of the span.
    #[must_use]
    pub fn contains(&self, x: i32) -> bool {
        self.left <= x && x <= self.right
    }

    /// Returns the row and the first and last column of the part of the span inside a
    /// `width` x `height` buffer, or `None` if nothing is left.
    pub(crate) fn within(self, width: u32, height: u32) -> Option<(u32, u32, u32)> {
        let y = u32::try_from(self.y).ok().filter(|&y| y < height)?;
        let left = u32::try_from(self.left.max(0)).ok()?;
        let right = u32::try_from(self.right).ok()?.min(width.checked_sub(1)?);
        (left <= right).then_some((y, left, right))
    }

    /// Returns the part of the span inside `area`, or `None` if nothing is left.
    fn clip(self, area: Window) -> Option<Self> {
        let y = i64::from(self.y);
        let left = i64::from(self.left).max(area.left);
        let right = i64::from(self.right).min(area.right);
        if y < area.top || y > area.bottom || left > right {
            return None;
        }
        Some(Self {
            y: self.y,
            left: i32::try_from(left).ok()?,
            right: i32::try_from(right).ok()?,
        })
    }
}

/// Whether a shape gives its outline or all of its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    /// The 1-pixel border of the shape.
    Outline,
    /// The border and everything inside it. A filled shape covers its outline.
    Fill,
}

/// The columns and rows a shape keeps, all four edges included. Empty when `left > right`
/// or `top > bottom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

impl Window {
    /// Every `i32` point.
    const ALL: Self = Self {
        left: i32::MIN as i64,
        top: i32::MIN as i64,
        right: i32::MAX as i64,
        bottom: i32::MAX as i64,
    };

    /// The part of this window inside `area`.
    fn and(self, area: Rect) -> Self {
        let (left, top) = (i64::from(area.x), i64::from(area.y));
        Self {
            left: self.left.max(left),
            top: self.top.max(top),
            right: self.right.min(left + i64::from(area.width) - 1),
            bottom: self.bottom.min(top + i64::from(area.height) - 1),
        }
    }
}

/// Returns the pixels of the rectangle with corners `from` and `to` as spans, row by row
/// from the top and left to right in a row.
///
/// Both corners are part of the rectangle and may be given in any order, the way a drag
/// gives them, so a rectangle is never empty: equal corners give a single pixel. The outline
/// is the first and last row and the first and last column.
///
/// The iterator does not allocate. Use [`Rectangle::clip`] to keep only the pixels on a
/// canvas; then a rectangle costs time for its rows on the canvas only.
///
/// ```
/// use octobit_core::{Span, Style, rectangle};
///
/// let spans: Vec<Span> = rectangle((4, 3), (1, 1), Style::Outline).collect();
/// assert_eq!(
///     spans,
///     [
///         Span { y: 1, left: 1, right: 4 },
///         Span { y: 2, left: 1, right: 1 },
///         Span { y: 2, left: 4, right: 4 },
///         Span { y: 3, left: 1, right: 4 },
///     ]
/// );
/// ```
pub fn rectangle(from: (i32, i32), to: (i32, i32), style: Style) -> Rectangle {
    Rectangle {
        rows: Rows::new(from, to),
        style,
        pending: None,
    }
}

/// The spans of a rectangle. Created by [`rectangle()`].
#[derive(Debug, Clone)]
pub struct Rectangle {
    rows: Rows,
    style: Style,
    /// The right span of an outline row, given after the left one.
    pending: Option<Span>,
}

impl Rectangle {
    /// Keeps only the pixels inside `area`, for example the canvas. The iterator then starts
    /// at the first row of `area` and ends after its last, so it costs time for the rows
    /// inside `area` only.
    ///
    /// ```
    /// use octobit_core::{Rect, Span, Style, rectangle};
    ///
    /// let canvas = Rect { x: 0, y: 0, width: 4, height: 4 };
    /// let spans: Vec<Span> = rectangle((-2, -100_000), (1, 1), Style::Fill)
    ///     .clip(canvas)
    ///     .collect();
    /// assert_eq!(
    ///     spans,
    ///     [Span { y: 0, left: 0, right: 1 }, Span { y: 1, left: 0, right: 1 }]
    /// );
    /// ```
    #[must_use]
    pub fn clip(mut self, area: Rect) -> Self {
        self.rows.clip(area);
        self.pending = self.pending.and_then(|s| s.clip(self.rows.window));
        self
    }

    /// Returns the runs of `row`, counted from the left side of the rectangle: the whole row,
    /// or its two ends for an outline.
    fn runs(&self, row: u64) -> [Option<(u64, u64)>; 2] {
        let last = self.rows.width - 1;
        let edge = row == 0 || row == self.rows.height - 1;
        if self.style == Style::Fill || edge || last <= 1 {
            [Some((0, last)), None]
        } else {
            [Some((0, 0)), Some((last, last))]
        }
    }
}

impl Iterator for Rectangle {
    type Item = Span;

    fn next(&mut self) -> Option<Span> {
        loop {
            if let Some(span) = self.pending.take() {
                return Some(span);
            }
            let row = self.rows.next()?;
            let [first, second] = self.runs(row);
            let first = first.and_then(|run| self.rows.span(row, run));
            let second = second.and_then(|run| self.rows.span(row, run));
            match (first, second) {
                (Some(first), second) => {
                    self.pending = second;
                    return Some(first);
                }
                (None, second) => self.pending = second,
            }
        }
    }
}

impl FusedIterator for Rectangle {}

/// Returns the pixels of the ellipse that fits in the rectangle with corners `from` and `to`
/// as spans, row by row from the top and left to right in a row.
///
/// Both corners are part of the rectangle and may be given in any order, the way a drag
/// gives them, so an ellipse is never empty: equal corners give a single pixel. The ellipse
/// touches all four sides of the rectangle and is symmetric about its middle row and middle
/// column, and swapping width and height gives the same shape on its side. Each row of the
/// filled ellipse is one span, so a tool can fill it without a flood fill. The outline is the
/// border of the filled ellipse: 8-connected, 1 pixel thin, with at most two spans per row.
///
/// Which pixels belong to the ellipse, for a rectangle of `width` x `height` pixels:
///
/// - The ideal ellipse fits in the rectangle shrunk by half a pixel on every side, so it runs
///   through the centers of the outermost rows and columns. Its semi-axes are
///   `(width - 1) / 2` and `(height - 1) / 2` pixels.
/// - A pixel is inside when the point half a pixel from its center towards the middle row,
///   or the one towards the middle column, lies strictly inside the ideal ellipse. So each
///   row and each column ends at the pixel nearest to the ideal ellipse, and the pixels in
///   the middle row and column are always inside.
/// - A pixel at the end of a row is left out when the row towards the middle has the same
///   ends and the row towards the edge is at least 2 pixels shorter on each side, or there is
///   no row towards the edge. Without this, the outline would turn a corner with a doubled
///   pixel there. The one or two middle rows and middle columns keep their pixels, so the
///   ellipse still touches all four sides.
///
/// Circle outlines from 1 to 64 pixels across are the same as those of `plotEllipseRect`
/// from A. Zingl, "A Rasterizing Algorithm for Drawing Curves" (2012): a plus for 3x3 and a
/// square without its corners for 4x4 and 5x5, for example. 1xN, Nx1 and 2xN ellipses fill
/// their rectangle.
///
/// The iterator does not allocate. It uses integer arithmetic only and gives the same pixels
/// on every target. Each row is computed on its own, so [`Ellipse::clip`] starts right at the
/// first row of a canvas and the cost does not depend on how far the ellipse reaches past it.
///
/// ```
/// use octobit_core::{Span, Style, ellipse};
///
/// let rows: Vec<(i32, i32)> = ellipse((0, 0), (4, 4), Style::Fill)
///     .map(|span| (span.left, span.right))
///     .collect();
/// assert_eq!(rows, [(1, 3), (0, 4), (0, 4), (0, 4), (1, 3)]);
///
/// // The outline of the middle row is its two ends.
/// let outline: Vec<Span> = ellipse((0, 0), (4, 4), Style::Outline).collect();
/// assert_eq!(outline[3], Span { y: 2, left: 0, right: 0 });
/// assert_eq!(outline[4], Span { y: 2, left: 4, right: 4 });
/// ```
pub fn ellipse(from: (i32, i32), to: (i32, i32), style: Style) -> Ellipse {
    Ellipse {
        rows: Rows::new(from, to),
        style,
        pending: None,
    }
}

/// The spans of an ellipse. Created by [`ellipse()`].
#[derive(Debug, Clone)]
pub struct Ellipse {
    rows: Rows,
    style: Style,
    /// The right span of an outline row, given after the left one.
    pending: Option<Span>,
}

impl Ellipse {
    /// Keeps only the pixels inside `area`, for example the canvas. The iterator then starts
    /// at the first row of `area` and ends after its last, so it costs time for the rows
    /// inside `area` only.
    ///
    /// ```
    /// use octobit_core::{Mask, Rect, Style, ellipse};
    ///
    /// // An ellipse 2^32 pixels tall, through a 64x64 canvas.
    /// let canvas = Rect { x: 0, y: 0, width: 64, height: 64 };
    /// let tall = ellipse((-1000, i32::MIN), (1000, i32::MAX), Style::Fill).clip(canvas);
    /// let mask = Mask::from_spans(64, 64, tall)?;
    /// assert_eq!(mask.count(), 64 * 64);
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    #[must_use]
    pub fn clip(mut self, area: Rect) -> Self {
        self.rows.clip(area);
        self.pending = self.pending.and_then(|s| s.clip(self.rows.window));
        self
    }

    /// Returns how many pixels row `t` of the top half, counted from the top, starts after
    /// the left side of the rectangle, before trimming doubled corners. `t` is at most
    /// `(height - 1) / 2`.
    ///
    /// Coordinates are doubled, so pixel centers and the ideal ellipse's semi-axes are
    /// integers: a pixel center is `X` columns and `Y` rows from the middle, where
    /// `X = |2x + 1 - width|` and `Y = |2y + 1 - height|`, and the semi-axes are
    /// `a = width - 1` and `b = height - 1`. A point (X, Y) is strictly inside the ideal
    /// ellipse when `b^2 X^2 + a^2 Y^2 < a^2 b^2`.
    fn raw_inset(&self, t: u64) -> u64 {
        let a = self.rows.width - 1;
        let b = self.rows.height - 1;
        // t <= (height - 1) / 2, so this is at least 0.
        let y = b - 2 * t;
        let x = if y <= 1 {
            // The middle row or rows: always the full width.
            a
        } else {
            // b >= y >= 2. a, b < 2^32, so a^2 and b^2 are below 2^64 and their products
            // below 2^128.
            let (a, b, y) = (u128::from(a), u128::from(b), u128::from(y));
            let a2 = a * a;
            // Along the row: the last X whose point X - 1 is inside, so
            // b^2 (X - 1)^2 < a^2 (b^2 - Y^2).
            let rest = a2 * (b * b - y * y);
            let along_row = match rest.checked_sub(1) {
                Some(r) => r.isqrt() / b + 1,
                None => 0,
            };
            // Along the columns: the last X whose point Y - 1 is inside, so
            // b^2 X^2 < a^2 (b^2 - (Y - 1)^2).
            let rest = a2 * (b * b - (y - 1) * (y - 1));
            let along_column = match rest.checked_sub(1) {
                Some(r) => r.isqrt() / b,
                None => 0,
            };
            // Both are at most a < 2^32. Pixel centers have X of the same parity as a, and
            // the one or two middle columns are always inside.
            let x = along_row.max(along_column);
            let x = if (x ^ a) & 1 == 1 {
                x.saturating_sub(1)
            } else {
                x
            };
            u64::try_from(x.max(a & 1)).unwrap_or(0)
        };
        (a - x) / 2
    }

    /// Returns the inset of row `t` of the top half after trimming a doubled corner.
    fn inset(&self, t: u64) -> u64 {
        let inset = self.raw_inset(t);
        // The one or two middle rows keep their ends. Every other row has a row towards the
        // middle, t + 1, that is not its own mirror image.
        if 2 * t + 2 >= self.rows.height {
            return inset;
        }
        let doubled = match t.checked_sub(1) {
            Some(edge) => self.raw_inset(edge) >= inset + 2,
            // The ends of the top row are the top pixels of their columns. The first column
            // and the one or two middle ones keep theirs.
            None => inset > 0 && 2 * inset + 2 < self.rows.width,
        };
        if doubled && self.raw_inset(t + 1) == inset {
            inset + 1
        } else {
            inset
        }
    }

    /// Returns the runs of `row`, counted from the left side of the rectangle: the whole row,
    /// or its two ends for an outline.
    fn runs(&self, row: u64) -> [Option<(u64, u64)>; 2] {
        // The ellipse is symmetric, so every row is computed from its mirror in the top half.
        let t = row.min(self.rows.height - 1 - row);
        let left = self.inset(t);
        let last = self.rows.width - 1;
        let right = last - left;
        if self.style == Style::Fill || t == 0 {
            return [Some((left, right)), None];
        }
        // The left run ends next to where the row towards the edge starts, so the outline
        // steps diagonally from there.
        let end = left.max(self.inset(t - 1).saturating_sub(1));
        if end + 1 >= last - end {
            return [Some((left, right)), None];
        }
        [Some((left, end)), Some((last - end, right))]
    }
}

impl Iterator for Ellipse {
    type Item = Span;

    fn next(&mut self) -> Option<Span> {
        loop {
            if let Some(span) = self.pending.take() {
                return Some(span);
            }
            let row = self.rows.next()?;
            let [first, second] = self.runs(row);
            let first = first.and_then(|run| self.rows.span(row, run));
            let second = second.and_then(|run| self.rows.span(row, run));
            match (first, second) {
                (Some(first), second) => {
                    self.pending = second;
                    return Some(first);
                }
                (None, second) => self.pending = second,
            }
        }
    }
}

impl FusedIterator for Ellipse {}

/// The rows of the rectangle around a shape and the window that clips them.
#[derive(Debug, Clone)]
struct Rows {
    /// The left column and top row.
    x: i64,
    y: i64,
    /// The size, 1 to 2^32 pixels.
    width: u64,
    height: u64,
    /// The next row, counted from the top of the rectangle.
    next: u64,
    /// One past the last row to give.
    end: u64,
    /// The pixels to keep.
    window: Window,
}

impl Rows {
    fn new(from: (i32, i32), to: (i32, i32)) -> Self {
        let height = u64::from(from.1.abs_diff(to.1)) + 1;
        Self {
            x: i64::from(from.0.min(to.0)),
            y: i64::from(from.1.min(to.1)),
            width: u64::from(from.0.abs_diff(to.0)) + 1,
            height,
            next: 0,
            end: height,
            window: Window::ALL,
        }
    }

    /// Keeps only the rows and columns inside `area` as well.
    fn clip(&mut self, area: Rect) {
        self.window = self.window.and(area);
        let Window {
            left,
            top,
            right,
            bottom,
        } = self.window;
        if left > right || top > bottom {
            self.end = 0;
            return;
        }
        // Rows of the window counted from the top of the rectangle. Both differences lie
        // within +-2^33, so they do not overflow.
        let first = u64::try_from(top - self.y).unwrap_or(0);
        let end = u64::try_from(bottom - self.y + 1).unwrap_or(0);
        self.next = self.next.max(first);
        self.end = self.end.min(end);
    }

    /// Returns the run from `left` to `right`, both counted from the left side, in `row`,
    /// clipped to the window, or `None` if nothing is left of it.
    fn span(&self, row: u64, (left, right): (u64, u64)) -> Option<Span> {
        Span {
            y: i32::try_from(self.y.saturating_add_unsigned(row)).ok()?,
            left: i32::try_from(self.x.saturating_add_unsigned(left)).ok()?,
            right: i32::try_from(self.x.saturating_add_unsigned(right)).ok()?,
        }
        .clip(self.window)
    }
}

impl Iterator for Rows {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        if self.next >= self.end {
            return None;
        }
        self.next += 1;
        Some(self.next - 1)
    }
}

/// Returns the pixels of the closed polygon through `points` as spans, row by row from the
/// top and left to right in a row.
///
/// Each point is a pixel. The outline is the [`line()`](crate::line()) from every point to
/// the next and from the last point back to the first. The filled polygon adds every pixel
/// whose center is inside the outline by the nonzero rule: walking along a row from outside,
/// a pixel is inside when the edges crossed so far do not cancel out by direction. Unlike
/// the even-odd rule, this keeps an area selected where a lasso path goes around it twice
/// or crosses itself.
///
/// The polygon may have any number of points. No points give no pixels, one point gives
/// that pixel and two points give a line.
///
/// The iterator allocates working memory for the points once and nothing per row or pixel.
/// It keeps the edges sorted by their top row, so each row looks only at the edges that
/// cross it. With [`Polygon::clip`] it starts at the first row of a canvas, after sorting
/// the edges once. It uses integer arithmetic only and gives the same pixels on every
/// target.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the working memory, a few words per point, cannot
/// be allocated. The width and height in the error are those of the polygon's bounding box.
///
/// ```
/// use octobit_core::{Span, Style, polygon};
///
/// let triangle = [(0, 0), (4, 4), (0, 4)];
/// let rows: Vec<(i32, i32)> = polygon(&triangle, Style::Fill)?
///     .map(|span| (span.left, span.right))
///     .collect();
/// assert_eq!(rows, [(0, 0), (0, 1), (0, 2), (0, 3), (0, 4)]);
///
/// // The outline of the same triangle.
/// let outline: Vec<Span> = polygon(&triangle, Style::Outline)?.collect();
/// assert_eq!(outline[2], Span { y: 2, left: 0, right: 0 });
/// assert_eq!(outline[3], Span { y: 2, left: 2, right: 2 });
/// # Ok::<(), octobit_core::BufferError>(())
/// ```
pub fn polygon(points: &[(i32, i32)], style: Style) -> Result<Polygon, BufferError> {
    let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for &(x, y) in points {
        (left, top) = (left.min(x), top.min(y));
        (right, bottom) = (right.max(x), bottom.max(y));
    }
    let too_large = || BufferError::TooLarge {
        width: right.abs_diff(left).saturating_add(1),
        height: bottom.abs_diff(top).saturating_add(1),
    };
    let n = points.len();
    let mut edges = Vec::new();
    edges.try_reserve_exact(n).map_err(|_| too_large())?;
    let next = points.iter().cycle().skip(1);
    edges.extend(points.iter().zip(next).map(|(&a, &b)| Edge {
        top: a.1.min(b.1),
        bottom: a.1.max(b.1),
        a,
        b,
    }));
    // Equal keys are equal edges, so the order is fully determined.
    edges.sort_unstable_by_key(|e| (e.top, e.bottom, e.a, e.b));
    let mut active = Vec::new();
    active.try_reserve_exact(n).map_err(|_| too_large())?;
    // Every edge gives at most one outline run and one crossing per row, and every two
    // crossings at most one run inside.
    let mut runs = Vec::new();
    runs.try_reserve_exact(n.saturating_mul(2))
        .map_err(|_| too_large())?;
    let mut crossings = Vec::new();
    if style == Style::Fill {
        crossings.try_reserve_exact(n).map_err(|_| too_large())?;
    }
    Ok(Polygon {
        style,
        edges,
        added: 0,
        active,
        next_row: i64::from(top),
        end_row: if n == 0 { 0 } else { i64::from(bottom) + 1 },
        window: Window::ALL,
        row: 0,
        runs,
        given: 0,
        crossings,
    })
}

/// The spans of a polygon. Created by [`polygon()`].
#[derive(Debug, Clone)]
pub struct Polygon {
    style: Style,
    /// The edges, sorted by their top row.
    edges: Vec<Edge>,
    /// How many of `edges` have been looked at for `active`.
    added: usize,
    /// The edges that reach the current row.
    active: Vec<Edge>,
    next_row: i64,
    end_row: i64,
    /// The pixels to keep.
    window: Window,
    /// The merged runs of row `row` as (left, right), and how many were given.
    row: i32,
    runs: Vec<(i32, i32)>,
    given: usize,
    /// Where the edges cross the current row, for the fill.
    crossings: Vec<Crossing>,
}

/// An edge of a polygon from `a` to `b`, which reaches the rows `top` to `bottom`.
#[derive(Debug, Clone, Copy)]
struct Edge {
    top: i32,
    bottom: i32,
    a: (i32, i32),
    b: (i32, i32),
}

/// An edge crossing a row at column `num / den`, going down (`+1`) or up (`-1`).
#[derive(Debug, Clone, Copy)]
struct Crossing {
    num: i128,
    den: i128,
    dir: i64,
}

impl Crossing {
    fn cmp_x(&self, other: &Self) -> Ordering {
        // Denominators are positive and below 2^32, and numerators below 2^66 in size, so
        // the products fit in i128.
        (self.num * other.den).cmp(&(other.num * self.den))
    }

    fn floor(&self) -> i128 {
        self.num.div_euclid(self.den)
    }

    fn ceil(&self) -> i128 {
        -(-self.num).div_euclid(self.den)
    }
}

impl Polygon {
    /// Keeps only the pixels inside `area`, for example the canvas. The iterator then starts
    /// at the first row of `area` and ends after its last, so it costs time for the rows
    /// inside `area` only.
    ///
    /// ```
    /// use octobit_core::{Rect, Span, Style, polygon};
    ///
    /// let canvas = Rect { x: 0, y: 0, width: 8, height: 8 };
    /// let lasso = [(-50, -3_000_000), (60, 2), (-10, 3_000_000)];
    /// let spans: Vec<Span> = polygon(&lasso, Style::Fill)?.clip(canvas).collect();
    /// assert_eq!(spans.len(), 8);
    /// assert!(spans.iter().all(|s| (s.left, s.right) == (0, 7)));
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    #[must_use]
    pub fn clip(mut self, area: Rect) -> Self {
        self.window = self.window.and(area);
        self.next_row = self.next_row.max(self.window.top);
        self.end_row = self.end_row.min(self.window.bottom + 1);
        if self.window.left > self.window.right {
            self.end_row = self.next_row;
        }
        self
    }

    /// Fills `runs` with the merged runs of row `y`.
    fn build_row(&mut self, y: i32) {
        // Activate the edges that start at or above this row and still reach it, then drop
        // the ones that end above it.
        while let Some(edge) = self.edges.get(self.added)
            && edge.top <= y
        {
            if edge.bottom >= y {
                // At most every edge, within the capacity reserved up front.
                self.active.push(*edge);
            }
            self.added += 1;
        }
        self.active.retain(|e| e.bottom >= y);
        let mut runs = std::mem::take(&mut self.runs);
        runs.clear();
        // At most one run per edge, within the capacity reserved up front.
        runs.extend(self.active.iter().filter_map(|e| row_run(e.a, e.b, y)));
        if self.style == Style::Fill {
            self.inside_runs(y, &mut runs);
        }
        // By a key, as the other lists, so that WebAssembly gets less code for sorting.
        runs.sort_unstable_by_key(|&run| run);
        // Merge runs that overlap or touch, in place.
        let mut merged = 0;
        for i in 0..runs.len() {
            let (left, right) = runs[i];
            if merged > 0 && i64::from(left) <= i64::from(runs[merged - 1].1) + 1 {
                let last = &mut runs[merged - 1].1;
                *last = (*last).max(right);
            } else {
                runs[merged] = (left, right);
                merged += 1;
            }
        }
        runs.truncate(merged);
        self.runs = runs;
        self.row = y;
        self.given = 0;
    }

    /// Adds the runs of pixel centers in row `y` that the nonzero rule puts inside.
    fn inside_runs(&mut self, y: i32, runs: &mut Vec<(i32, i32)>) {
        let mut crossings = std::mem::take(&mut self.crossings);
        crossings.clear();
        let row = i128::from(y);
        for &Edge {
            a: (x0, y0),
            b: (x1, y1),
            ..
        } in &self.active
        {
            // Half-open in y, so an edge that ends on the row and the next edge that starts
            // there count once together. Horizontal edges cross nothing.
            if y0 == y1 || y < y0.min(y1) || y >= y0.max(y1) {
                continue;
            }
            let (x0, y0, x1, y1) = (
                i128::from(x0),
                i128::from(y0),
                i128::from(x1),
                i128::from(y1),
            );
            // x = x0 + (row - y0) (x1 - x0) / (y1 - y0), with a positive denominator.
            let (num, den) = (x0 * (y1 - y0) + (row - y0) * (x1 - x0), y1 - y0);
            let (num, den, dir) = if den < 0 {
                (-num, -den, -1)
            } else {
                (num, den, 1)
            };
            crossings.push(Crossing { num, den, dir });
        }
        crossings.sort_unstable_by(Crossing::cmp_x);
        let mut winding = 0i64;
        let mut start = None;
        for c in &crossings {
            let before = winding;
            winding += c.dir;
            if before == 0 {
                start = Some(c);
            } else if winding == 0
                && let Some(s) = start.take()
            {
                // Pixel centers from the entering crossing to the leaving one. Centers on a
                // crossing are on an edge and in the outline anyway.
                let (left, right) = (s.ceil(), c.floor());
                if let (Ok(left), Ok(right)) = (i32::try_from(left), i32::try_from(right))
                    && left <= right
                {
                    runs.push((left, right));
                }
            }
        }
        self.crossings = crossings;
    }
}

impl Iterator for Polygon {
    type Item = Span;

    fn next(&mut self) -> Option<Span> {
        loop {
            while let Some(&(left, right)) = self.runs.get(self.given) {
                self.given += 1;
                let span = Span {
                    y: self.row,
                    left,
                    right,
                };
                if let Some(span) = span.clip(self.window) {
                    return Some(span);
                }
            }
            if self.next_row >= self.end_row {
                return None;
            }
            // Rows run from the top point to the bottom one, so they fit in i32.
            let y = i32::try_from(self.next_row).ok()?;
            self.next_row += 1;
            self.build_row(y);
        }
    }
}

impl FusedIterator for Polygon {}

#[cfg(test)]
mod tests {
    use std::collections::{HashSet, VecDeque};
    use std::time::{Duration, Instant};

    use proptest::prelude::*;

    use super::*;
    use crate::line;

    type Point = (i32, i32);

    /// The corners of the `w` x `h` rectangle with its top left pixel at (`x`, `y`).
    fn corners(x: i32, y: i32, w: i32, h: i32) -> (Point, Point) {
        ((x, y), (x + w - 1, y + h - 1))
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn rectangle_at(x: i32, y: i32, w: i32, h: i32, style: Style) -> Rectangle {
        let (from, to) = corners(x, y, w, h);
        rectangle(from, to, style)
    }

    fn ellipse_at(x: i32, y: i32, w: i32, h: i32, style: Style) -> Ellipse {
        let (from, to) = corners(x, y, w, h);
        ellipse(from, to, style)
    }

    fn span(y: i32, left: i32, right: i32) -> Span {
        Span { y, left, right }
    }

    fn pixels(spans: impl IntoIterator<Item = Span>) -> HashSet<Point> {
        spans
            .into_iter()
            .flat_map(|s| (s.left..=s.right).map(move |x| (x, s.y)))
            .collect()
    }

    /// Draws the spans of a shape inside a `width` by `height` area at the origin.
    fn picture(spans: impl IntoIterator<Item = Span>, width: i32, height: i32) -> Vec<String> {
        let set = pixels(spans);
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| if set.contains(&(x, y)) { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    fn ellipse_picture(width: i32, height: i32, style: Style) -> Vec<String> {
        picture(ellipse_at(0, 0, width, height, style), width, height)
    }

    /// Checks that spans come row by row, left to right, and never overlap or touch in a row.
    fn assert_ordered(spans: &[Span]) {
        for pair in spans.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(a.left <= a.right);
            assert!(a.y < b.y || (a.y == b.y && i64::from(a.right) + 1 < i64::from(b.left)));
        }
    }

    /// The spans cut to `area` the slow way, for comparison with `clip`.
    fn cut(spans: impl IntoIterator<Item = Span>, area: Rect) -> Vec<Span> {
        let (left, top) = (i64::from(area.x), i64::from(area.y));
        let (right, bottom) = (left + i64::from(area.width), top + i64::from(area.height));
        spans
            .into_iter()
            .filter(|s| (top..bottom).contains(&i64::from(s.y)))
            .filter_map(|s| {
                let l = i64::from(s.left).max(left);
                let r = i64::from(s.right).min(right - 1);
                (l <= r).then(|| span(s.y, l as i32, r as i32))
            })
            .collect()
    }

    #[test]
    fn span_len_and_contains() {
        assert_eq!(span(0, 3, 3).len(), 1);
        assert_eq!(span(0, -2, 5).len(), 8);
        assert_eq!(span(0, i32::MIN, i32::MAX).len(), 1 << 32);
        assert_eq!(span(0, 4, 3).len(), 0);
        assert!(span(0, 4, 3).is_empty());
        assert!(!span(0, 3, 3).is_empty());
        assert!(span(0, -2, 5).contains(-2));
        assert!(span(0, -2, 5).contains(5));
        assert!(!span(0, -2, 5).contains(6));
        assert!(!span(0, 4, 3).contains(4));
    }

    #[test]
    fn rectangle_outline_and_fill() {
        assert_eq!(
            picture(rectangle_at(1, 1, 4, 3, Style::Outline), 6, 5),
            ["......", ".####.", ".#..#.", ".####.", "......"]
        );
        assert_eq!(
            picture(rectangle_at(1, 1, 4, 3, Style::Fill), 6, 5),
            ["......", ".####.", ".####.", ".####.", "......"]
        );
        let narrow: Vec<Span> = rectangle_at(3, 0, 2, 3, Style::Outline).collect();
        assert_eq!(narrow.len(), 3);
        assert!(narrow.iter().all(|s| (s.left, s.right) == (3, 4)));
        assert_eq!(
            rectangle((5, 6), (5, 6), Style::Outline).collect::<Vec<_>>(),
            [span(6, 5, 5)]
        );
    }

    #[test]
    fn corners_may_come_in_any_order() {
        for style in [Style::Outline, Style::Fill] {
            let spans: Vec<Span> = rectangle((-1, 2), (4, -3), style).collect();
            assert_eq!(
                spans,
                rectangle((4, 2), (-1, -3), style).collect::<Vec<_>>()
            );
            assert_eq!(spans, rectangle_at(-1, -3, 6, 6, style).collect::<Vec<_>>());
            let spans: Vec<Span> = ellipse((-1, 2), (4, -3), style).collect();
            assert_eq!(spans, ellipse((4, -3), (-1, 2), style).collect::<Vec<_>>());
            assert_eq!(spans, ellipse_at(-1, -3, 6, 6, style).collect::<Vec<_>>());
        }
    }

    #[test]
    fn shapes_reach_both_ends_of_i32() {
        let (min, max) = (i32::MIN, i32::MAX);
        let all: Vec<Span> = rectangle((min, min), (max, max), Style::Outline)
            .take(3)
            .collect();
        assert_eq!(
            all,
            [
                span(min, min, max),
                span(min + 1, min, min),
                span(min + 1, max, max)
            ]
        );
        let corner: Vec<Span> = rectangle((max - 1, max - 2), (max, max), Style::Fill).collect();
        assert_eq!(corner.len(), 3);
        assert!(corner.iter().all(|s| (s.left, s.right) == (max - 1, max)));
    }

    #[test]
    fn huge_ellipses_do_not_overflow() {
        let (min, max) = (i32::MIN, i32::MAX);
        let mut fill = ellipse((min, min), (max, max), Style::Fill);
        let top = fill.next().unwrap();
        assert_eq!(top.y, min);
        // Symmetric about the middle between columns -1 and 0.
        assert_eq!(top.left + top.right, -1);
        // The middle rows span the full width, and the rows next to them nearly so.
        let middle = (1 << 31) - 1;
        assert_eq!(fill.inset(middle), 0);
        assert!(fill.inset(middle - 1) <= 1);
        assert!(fill.inset(1) < fill.inset(0));
        let flat: Vec<Span> = ellipse((min, 0), (max, 2), Style::Outline).collect();
        assert_eq!(flat.len(), 4);
        assert_eq!((flat[1].left, flat[2].right), (min, max));
    }

    /// A shape with 2^32 rows clipped to a 64x64 canvas: the iterator starts at the canvas.
    #[test]
    fn clipping_skips_rows_above_the_area() {
        let (min, max) = (i32::MIN, i32::MAX);
        let canvas = rect(0, 0, 64, 64);
        let started = Instant::now();
        for style in [Style::Outline, Style::Fill] {
            let shape = ellipse((-1000, min), (1000, max), style).clip(canvas);
            assert_eq!(shape.rows.next, 1 << 31);
            assert_eq!(shape.rows.end, (1 << 31) + 64);
            let rows: Vec<Span> = shape.collect();
            if style == Style::Fill {
                assert_eq!(rows.len(), 64);
                assert!(rows.iter().all(|s| (s.left, s.right) == (0, 63)));
            } else {
                // The outline passes the canvas far to the left and right of it.
                assert!(rows.is_empty());
            }
            let shape = rectangle((-5, min), (5, max), style).clip(canvas);
            assert_eq!(shape.rows.next, 1 << 31);
            assert_eq!(shape.count(), 64);
            let shape = polygon(&[(0, min), (40, max), (-40, 0)], style)
                .unwrap()
                .clip(canvas);
            assert_eq!(shape.next_row, 0);
            assert_eq!(shape.end_row, 64);
            assert!(shape.count() >= 64);
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        // An empty area keeps nothing.
        for area in [rect(0, 0, 0, 5), rect(0, 0, 5, 0)] {
            assert_eq!(
                rectangle((0, 0), (9, 9), Style::Fill).clip(area).next(),
                None
            );
            assert_eq!(ellipse((0, 0), (9, 9), Style::Fill).clip(area).next(), None);
            let square = [(0, 0), (9, 0), (9, 9)];
            assert_eq!(
                polygon(&square, Style::Fill).unwrap().clip(area).next(),
                None
            );
        }
        // An area past i32::MAX keeps nothing either.
        let far = rect(u32::MAX - 10, u32::MAX - 10, 10, 10);
        assert_eq!(
            rectangle((min, min), (max, max), Style::Fill)
                .clip(far)
                .next(),
            None
        );
    }

    #[test]
    fn clipping_twice_keeps_the_overlap_and_works_midway() {
        let mut shape = rectangle((0, 0), (9, 9), Style::Outline).clip(rect(2, 0, 8, 8));
        assert_eq!(shape.next(), Some(span(0, 2, 9)));
        // Row 1 has its left end clipped off, so the right end comes next.
        assert_eq!(shape.next(), Some(span(1, 9, 9)));
        let rest: Vec<Span> = shape.clip(rect(0, 3, 10, 2)).collect();
        assert_eq!(rest, [span(3, 9, 9), span(4, 9, 9)]);
        let none: Vec<Span> = rectangle((0, 0), (9, 9), Style::Outline)
            .clip(rect(2, 0, 8, 8))
            .clip(rect(0, 3, 9, 2))
            .collect();
        assert_eq!(none, []);
    }

    #[test]
    fn small_circles_look_like_pixel_art() {
        assert_eq!(ellipse_picture(1, 1, Style::Outline), ["#"]);
        assert_eq!(ellipse_picture(2, 2, Style::Outline), ["##", "##"]);
        assert_eq!(ellipse_picture(3, 3, Style::Outline), [".#.", "#.#", ".#."]);
        assert_eq!(ellipse_picture(3, 3, Style::Fill), [".#.", "###", ".#."]);
        assert_eq!(
            ellipse_picture(4, 4, Style::Outline),
            [".##.", "#..#", "#..#", ".##."]
        );
        assert_eq!(
            ellipse_picture(5, 5, Style::Outline),
            [".###.", "#...#", "#...#", "#...#", ".###."]
        );
        assert_eq!(
            ellipse_picture(6, 6, Style::Outline),
            ["..##..", ".#..#.", "#....#", "#....#", ".#..#.", "..##.."]
        );
        // Without trimming, rows 1 and 7 would start at column 1 and double the corner.
        assert_eq!(
            ellipse_picture(9, 9, Style::Outline),
            [
                "...###...",
                "..#...#..",
                ".#.....#.",
                "#.......#",
                "#.......#",
                "#.......#",
                ".#.....#.",
                "..#...#..",
                "...###...",
            ]
        );
        assert_eq!(
            ellipse_picture(12, 12, Style::Outline),
            [
                "....####....",
                "..##....##..",
                ".#........#.",
                ".#........#.",
                "#..........#",
                "#..........#",
                "#..........#",
                "#..........#",
                ".#........#.",
                ".#........#.",
                "..##....##..",
                "....####....",
            ]
        );
    }

    /// `plotEllipseRect` from A. Zingl, "A Rasterizing Algorithm for Drawing Curves" (2012),
    /// section 2.6: the ellipse inside the rectangle from (x0, y0) to (x1, y1), with an
    /// error term stepped one pixel at a time.
    fn zingl_ellipse_rect(mut x0: i64, mut y0: i64, mut x1: i64, mut y1: i64) -> HashSet<Point> {
        let mut set = HashSet::new();
        let mut plot = |x: i64, y: i64| {
            set.insert((x as i32, y as i32));
        };
        let a = (x1 - x0).abs();
        let b = (y1 - y0).abs();
        let odd = b & 1;
        // The error increments of the first step and the error after it.
        let mut dx = 4 * (1 - a) * b * b;
        let mut dy = 4 * (odd + 1) * a * a;
        let mut err = dx + dy + odd * a * a;
        if x0 > x1 {
            x0 = x1;
            x1 += a;
        }
        if y0 > y1 {
            y0 = y1;
        }
        // Start at the middle row or rows and walk out to the top and bottom.
        y0 += (b + 1) / 2;
        y1 = y0 - odd;
        let (a8, b8) = (8 * a * a, 8 * b * b);
        loop {
            plot(x1, y0);
            plot(x0, y0);
            plot(x0, y1);
            plot(x1, y1);
            let e2 = 2 * err;
            if e2 <= dy {
                y0 += 1;
                y1 -= 1;
                dy += a8;
                err += dy;
            }
            if e2 >= dx || 2 * err > dy {
                x0 += 1;
                x1 -= 1;
                dx += b8;
                err += dx;
            }
            if x0 > x1 {
                break;
            }
        }
        // Flat ellipses stop too early: finish the tips.
        while y0 - y1 < b {
            plot(x0 - 1, y0);
            plot(x1 + 1, y0);
            y0 += 1;
            plot(x0 - 1, y1);
            plot(x1 + 1, y1);
            y1 -= 1;
        }
        set
    }

    #[test]
    fn circles_match_zingl_up_to_64_pixels() {
        for d in 1..=64 {
            let ours = pixels(ellipse((0, 0), (d - 1, d - 1), Style::Outline));
            let zingl = zingl_ellipse_rect(0, 0, i64::from(d) - 1, i64::from(d) - 1);
            assert_eq!(ours, zingl, "diameter {d}");
        }
    }

    #[test]
    fn tall_ellipses_lose_doubled_corners_like_wide_ones() {
        let wide = ["..###..", ".#####.", "#######", ".#####.", "..###.."];
        assert_eq!(ellipse_picture(7, 5, Style::Fill), wide);
        let tall = [
            "..#..", ".###.", "#####", "#####", "#####", ".###.", "..#..",
        ];
        assert_eq!(ellipse_picture(5, 7, Style::Fill), tall);
        // The two middle columns of an even width keep their pixels.
        let even = ["..##..", ".####.", "######", "######", ".####.", "..##.."];
        assert_eq!(ellipse_picture(6, 6, Style::Fill), even);
    }

    #[test]
    fn thin_and_flat_ellipses_reach_every_side() {
        assert_eq!(ellipse_picture(1, 4, Style::Outline), ["#", "#", "#", "#"]);
        assert_eq!(ellipse_picture(5, 1, Style::Outline), ["#####"]);
        assert_eq!(
            ellipse_picture(2, 5, Style::Outline),
            ["##", "##", "##", "##", "##"]
        );
        assert_eq!(
            ellipse_picture(3, 6, Style::Outline),
            [".#.", "#.#", "#.#", "#.#", "#.#", ".#."]
        );
        assert_eq!(
            ellipse_picture(12, 3, Style::Outline),
            [".##########.", "#..........#", ".##########."]
        );
        // The two middle rows of an even height keep their ends, so the doubled corners there
        // stay.
        assert_eq!(
            ellipse_picture(12, 4, Style::Outline),
            [
                "..########..",
                "##........##",
                "##........##",
                "..########.."
            ]
        );
        assert_eq!(
            ellipse_picture(16, 5, Style::Outline),
            [
                "...##########...",
                ".##..........##.",
                "#..............#",
                ".##..........##.",
                "...##########...",
            ]
        );
    }

    /// Returns whether `set` is 8-connected.
    fn connected(set: &HashSet<Point>) -> bool {
        let Some(&first) = set.iter().min() else {
            return true;
        };
        let mut seen = HashSet::from([first]);
        let mut queue = VecDeque::from([first]);
        while let Some((x, y)) = queue.pop_front() {
            for nx in x - 1..=x + 1 {
                for ny in y - 1..=y + 1 {
                    if set.contains(&(nx, ny)) && seen.insert((nx, ny)) {
                        queue.push_back((nx, ny));
                    }
                }
            }
        }
        seen.len() == set.len()
    }

    /// The pixels of `set` with a 4-neighbour outside it.
    fn border(set: &HashSet<Point>) -> HashSet<Point> {
        set.iter()
            .copied()
            .filter(|&(x, y)| {
                [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
                    .iter()
                    .any(|p| !set.contains(p))
            })
            .collect()
    }

    /// Rows of the outline pixels that have an outline neighbour to the left or right and one
    /// above or below: corners that could go without breaking the outline.
    fn doubled_corner_rows(set: &HashSet<Point>) -> HashSet<i32> {
        set.iter()
            .filter(|&&(x, y)| {
                let side = set.contains(&(x + 1, y)) || set.contains(&(x - 1, y));
                let vertical = set.contains(&(x, y + 1)) || set.contains(&(x, y - 1));
                side && vertical
            })
            .map(|&(_, y)| y)
            .collect()
    }

    fn mirrored(set: &HashSet<Point>, w: i32, h: i32) -> bool {
        set.iter().all(|&(x, y)| {
            set.contains(&(w - 1 - x, y))
                && set.contains(&(x, h - 1 - y))
                && (0..w).contains(&x)
                && (0..h).contains(&y)
        })
    }

    fn polygon_points() -> impl Strategy<Value = Vec<Point>> {
        proptest::collection::vec((0i32..24, 0i32..24), 0..8)
    }

    /// The winding number of the polygon around pixel center (px, py), for a center not on an
    /// edge.
    fn winding(points: &[Point], (px, py): Point) -> i64 {
        let mut winding = 0;
        let (px, py) = (i64::from(px), i64::from(py));
        for (i, &(x0, y0)) in points.iter().enumerate() {
            let (x1, y1) = points[(i + 1) % points.len()];
            let (x0, y0, x1, y1) = (i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1));
            let side = (x1 - x0) * (py - y0) - (px - x0) * (y1 - y0);
            if y0 <= py && py < y1 && side > 0 {
                winding += 1;
            } else if y1 <= py && py < y0 && side < 0 {
                winding -= 1;
            }
        }
        winding
    }

    #[test]
    fn polygons_of_few_points() {
        for style in [Style::Outline, Style::Fill] {
            assert_eq!(polygon(&[], style).unwrap().next(), None);
            assert_eq!(
                polygon(&[(4, -7)], style).unwrap().collect::<Vec<_>>(),
                [span(-7, 4, 4)]
            );
            assert_eq!(
                pixels(polygon(&[(0, 0), (4, 2)], style).unwrap()),
                line((0, 0), (4, 2)).collect()
            );
        }
    }

    #[test]
    fn a_square_polygon_is_a_rectangle() {
        let corners = [(1, -2), (6, -2), (6, 5), (1, 5)];
        for style in [Style::Outline, Style::Fill] {
            let spans: Vec<Span> = polygon(&corners, style).unwrap().collect();
            assert_eq!(spans, rectangle((1, -2), (6, 5), style).collect::<Vec<_>>());
        }
    }

    #[test]
    fn nonzero_fills_a_star_and_a_path_around_twice() {
        // A pentagram: with even-odd its middle would be a hole.
        let star = [(10, 0), (16, 19), (0, 7), (20, 7), (4, 19)];
        let filled = pixels(polygon(&star, Style::Fill).unwrap());
        assert!(filled.contains(&(10, 10)));
        // A square traced twice in the same direction.
        let twice = [
            (0, 0),
            (8, 0),
            (8, 8),
            (0, 8),
            (0, 0),
            (8, 0),
            (8, 8),
            (0, 8),
        ];
        let spans: Vec<Span> = polygon(&twice, Style::Fill).unwrap().collect();
        assert_eq!(
            spans,
            rectangle((0, 0), (8, 8), Style::Fill).collect::<Vec<_>>()
        );
    }

    #[test]
    fn polygons_at_the_ends_of_i32() {
        let (min, max) = (i32::MIN, i32::MAX);
        let corners = [(min, max - 2), (max, max - 2), (max, max), (min, max)];
        let spans: Vec<Span> = polygon(&corners, Style::Fill).unwrap().collect();
        assert_eq!(spans.len(), 3);
        assert!(spans.iter().all(|s| (s.left, s.right) == (min, max)));
        let thin = [(max, min), (min, max)];
        let mut outline = polygon(&thin, Style::Outline).unwrap();
        assert_eq!(outline.next(), Some(span(min, max, max)));
        let mut fill = polygon(&[(min, min), (max, min), (min, max)], Style::Fill).unwrap();
        assert_eq!(fill.next(), Some(span(min, min, max)));
        assert_eq!(fill.next(), Some(span(min + 1, min, max - 1)));
    }

    fn style() -> impl Strategy<Value = Style> {
        prop_oneof![Just(Style::Outline), Just(Style::Fill)]
    }

    fn point() -> impl Strategy<Value = Point> {
        (-12i32..30, -12i32..30)
    }

    fn area() -> impl Strategy<Value = Rect> {
        (0u32..20, 0u32..20, 0u32..20, 0u32..20).prop_map(|(x, y, w, h)| rect(x, y, w, h))
    }

    proptest! {
        #[test]
        fn ellipses_are_symmetric_and_stay_in_their_rectangle(w in 1i32..48, h in 1i32..48) {
            for style in [Style::Outline, Style::Fill] {
                let set = pixels(ellipse_at(0, 0, w, h, style));
                prop_assert!(mirrored(&set, w, h));
            }
        }

        #[test]
        fn swapping_width_and_height_turns_an_ellipse(w in 1i32..200, h in 1i32..200) {
            for style in [Style::Outline, Style::Fill] {
                let turned: HashSet<Point> =
                    pixels(ellipse_at(0, 0, h, w, style)).iter().map(|&(x, y)| (y, x)).collect();
                prop_assert_eq!(pixels(ellipse_at(0, 0, w, h, style)), turned);
            }
        }

        #[test]
        fn ellipse_outline_is_the_border_of_the_fill(w in 1i32..48, h in 1i32..48) {
            let fill: Vec<Span> = ellipse_at(0, 0, w, h, Style::Fill).collect();
            let outline: Vec<Span> = ellipse_at(0, 0, w, h, Style::Outline).collect();
            assert_ordered(&fill);
            assert_ordered(&outline);
            // One span per row, and every side of the rectangle touched.
            prop_assert_eq!(fill.len(), h as usize);
            prop_assert!(fill.iter().any(|s| s.left == 0 && s.right == w - 1));
            prop_assert!(fill[0].left + fill[0].right == w - 1);
            let fill = pixels(fill);
            let outline = pixels(outline);
            prop_assert!(outline.is_subset(&fill));
            prop_assert_eq!(&border(&fill), &outline);
            prop_assert!(connected(&outline));
        }

        #[test]
        fn ellipse_outlines_double_corners_only_where_they_must(w in 1i32..64, h in 1i32..64) {
            let outline = pixels(ellipse_at(0, 0, w, h, Style::Outline));
            // The ends of the top and bottom row may sit on a column, the two middle rows of
            // an even height mirror each other, and a row that is all outline has no pixel
            // to spare.
            let mut allowed = HashSet::from([0, h - 1]);
            if h % 2 == 0 {
                allowed.extend([h / 2 - 1, h / 2]);
            }
            let fill = pixels(ellipse_at(0, 0, w, h, Style::Fill));
            allowed.extend((0..h).filter(|&y| {
                (0..w).all(|x| fill.contains(&(x, y)) == outline.contains(&(x, y)))
            }));
            prop_assert!(doubled_corner_rows(&outline).is_subset(&allowed));
        }

        #[test]
        fn shapes_keep_their_form_anywhere(
            w in 1i32..32,
            h in 1i32..32,
            at in prop_oneof![-4i32..4, i32::MIN..=(i32::MIN + 9), (i32::MAX - 40)..=(i32::MAX - 31)],
            style in style(),
        ) {
            let shift = |s: Span| span(s.y.wrapping_sub(at), s.left.wrapping_sub(at), s.right.wrapping_sub(at));
            let near: Vec<Span> = ellipse_at(0, 0, w, h, style).collect();
            let far: Vec<Span> = ellipse_at(at, at, w, h, style).map(shift).collect();
            prop_assert_eq!(far, near);
            let near: Vec<Span> = rectangle_at(0, 0, w, h, style).collect();
            let far: Vec<Span> = rectangle_at(at, at, w, h, style).map(shift).collect();
            prop_assert_eq!(far, near);
            let points = [(0, 0), (w, h / 2), (w / 3, h)];
            let near: Vec<Span> = polygon(&points, style).unwrap().collect();
            let moved = points.map(|(x, y)| (x + at, y + at));
            let far: Vec<Span> = polygon(&moved, style).unwrap().map(shift).collect();
            prop_assert_eq!(far, near);
        }

        #[test]
        fn rectangles_cover_their_outline(x in -8i32..8, y in -8i32..8, w in 1i32..16, h in 1i32..16) {
            let fill = pixels(rectangle_at(x, y, w, h, Style::Fill));
            let outline: Vec<Span> = rectangle_at(x, y, w, h, Style::Outline).collect();
            assert_ordered(&outline);
            prop_assert_eq!(fill.len(), (w * h) as usize);
            prop_assert_eq!(&border(&fill), &pixels(outline));
        }

        #[test]
        fn clipped_shapes_are_the_shapes_cut_to_the_area(
            a in point(),
            b in point(),
            points in proptest::collection::vec(point(), 0..8),
            style in style(),
            area in area(),
            skip in 0usize..3,
        ) {
            let clipped: Vec<Span> = rectangle(a, b, style).clip(area).collect();
            prop_assert_eq!(clipped, cut(rectangle(a, b, style), area));
            let clipped: Vec<Span> = ellipse(a, b, style).clip(area).collect();
            prop_assert_eq!(clipped, cut(ellipse(a, b, style), area));
            let clipped: Vec<Span> = polygon(&points, style).unwrap().clip(area).collect();
            prop_assert_eq!(clipped, cut(polygon(&points, style).unwrap(), area));
            // Clipping midway keeps the spans given so far and cuts the rest.
            let mut shape = ellipse(a, b, style);
            let head: Vec<Span> = shape.by_ref().take(skip).collect();
            let rest: Vec<Span> = shape.clip(area).collect();
            let all: Vec<Span> = ellipse(a, b, style).collect();
            prop_assert_eq!(&head[..], &all[..head.len()]);
            prop_assert_eq!(rest, cut(all[head.len()..].iter().copied(), area));
        }

        #[test]
        fn polygon_outline_is_its_lines(points in polygon_points()) {
            let spans: Vec<Span> = polygon(&points, Style::Outline).unwrap().collect();
            assert_ordered(&spans);
            let lines: HashSet<Point> = (0..points.len())
                .flat_map(|i| line(points[i], points[(i + 1) % points.len()]))
                .collect();
            prop_assert_eq!(pixels(spans), lines);
        }

        #[test]
        fn polygon_fill_is_the_outline_and_every_center_it_winds_around(
            points in polygon_points(),
        ) {
            let spans: Vec<Span> = polygon(&points, Style::Fill).unwrap().collect();
            assert_ordered(&spans);
            let fill = pixels(spans);
            let outline = pixels(polygon(&points, Style::Outline).unwrap());
            prop_assert!(outline.is_subset(&fill));
            for x in -1..26 {
                for y in -1..26 {
                    if !outline.contains(&(x, y)) {
                        let inside = winding(&points, (x, y)) != 0;
                        prop_assert_eq!(fill.contains(&(x, y)), inside, "pixel ({}, {})", x, y);
                    }
                }
            }
            if let Some(&(px, py)) = points.first() {
                let (left, right) = points.iter().fold((px, px), |(l, r), p| (l.min(p.0), r.max(p.0)));
                let (top, bottom) = points.iter().fold((py, py), |(t, b), p| (t.min(p.1), b.max(p.1)));
                prop_assert!(fill.iter().all(|&(x, y)| (left..=right).contains(&x) && (top..=bottom).contains(&y)));
            }
        }
    }
}
