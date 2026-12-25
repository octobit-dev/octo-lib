//! Checks of the layer and color, painting through the selection, and merging changes.

use octobit_core::{
    BufferError, Change, Document, DocumentError, LayerId, Mask, PixelFormat, Rect, Selection, Span,
};

use crate::{Color, Context, Point, ToolError};

/// The layer, frame and pixel bytes a painting stroke writes, checked on pointer down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) layer: LayerId,
    pub(crate) frame: usize,
    pub(crate) format: PixelFormat,
    /// The bytes of one pixel: the index, or red, green, blue and alpha.
    ink: [u8; 4],
}

/// What a stroke paints with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ink {
    /// The color of the context.
    Color,
    /// The transparent index, or RGBA `[0, 0, 0, 0]`.
    Erase,
}

impl Target {
    /// Checks the layer, frame and color of `ctx` for painting with `ink`.
    pub(crate) fn new(ctx: &Context<'_>, ink: Ink) -> Result<Self, ToolError> {
        let doc = &*ctx.document;
        let (layer, frame) = (ctx.layer, ctx.frame);
        let format = pixel_format(doc, layer, frame)?;
        if doc.layer(layer).is_some_and(|l| l.locked()) {
            return Err(DocumentError::Locked(layer).into());
        }
        let bytes = match (ink, ctx.color, format) {
            (Ink::Erase, _, PixelFormat::Indexed) => {
                let index = doc
                    .transparent_index()
                    .ok_or(DocumentError::NoTransparentIndex)?;
                [index, 0, 0, 0]
            }
            (Ink::Erase, _, PixelFormat::Rgba) => [0; 4],
            (Ink::Color, Color::Index(index), PixelFormat::Indexed) => {
                let colors = doc.palette().colors().len();
                if usize::from(index) >= colors && Some(index) != doc.transparent_index() {
                    return Err(DocumentError::IndexOutOfPalette { index, colors }.into());
                }
                [index, 0, 0, 0]
            }
            (Ink::Color, Color::Rgba(c), PixelFormat::Rgba) => [c.r, c.g, c.b, c.a],
            _ => return Err(ToolError::ColorMismatch { layer, format }),
        };
        Ok(Self {
            layer,
            frame,
            format,
            ink: bytes,
        })
    }

    /// Returns the bytes of one pixel of the ink.
    pub(crate) fn pixel(&self) -> &[u8] {
        match self.format {
            PixelFormat::Indexed => &self.ink[..1],
            _ => &self.ink,
        }
    }

    /// Returns the bytes of the layer at `point`, which lies on the canvas.
    pub(crate) fn read(&self, doc: &Document, point: Point) -> Result<Vec<u8>, ToolError> {
        let rect = pixel_rect(point).ok_or(BufferError::OutOfBounds { x: 0, y: 0 })?;
        Ok(match self.format {
            PixelFormat::Indexed => doc
                .read_indexed(self.layer, self.frame, rect)?
                .pixels()
                .to_vec(),
            _ => doc
                .read_rgba(self.layer, self.frame, rect)?
                .as_bytes()
                .to_vec(),
        })
    }

    /// Returns the bytes of the layer from column `left` to `right` of row `y`, which lie on
    /// the canvas.
    pub(crate) fn read_run(
        &self,
        doc: &Document,
        y: i32,
        left: i32,
        right: i32,
    ) -> Result<Vec<u8>, ToolError> {
        let outside = BufferError::OutOfBounds { x: 0, y: 0 };
        let rect = Rect {
            x: u32::try_from(left).map_err(|_| outside.clone())?,
            y: u32::try_from(y).map_err(|_| outside.clone())?,
            width: u32::try_from(i64::from(right) - i64::from(left) + 1).map_err(|_| outside)?,
            height: 1,
        };
        Ok(match self.format {
            PixelFormat::Indexed => copy(doc.read_indexed(self.layer, self.frame, rect)?.pixels())?,
            _ => copy(doc.read_rgba(self.layer, self.frame, rect)?.as_bytes())?,
        })
    }

    /// Paints the pixels of `coverage`, one byte per pixel of `rect` with 1 for a pixel to
    /// paint, inside the selection. `rect` lies on the canvas.
    pub(crate) fn paint(
        &self,
        doc: &mut Document,
        selection: Option<&Selection>,
        rect: Rect,
        mut coverage: Vec<u8>,
    ) -> Result<Vec<Change>, ToolError> {
        if let Some(selection) = selection {
            let selected = selection.to_mask(rect)?;
            for (c, &s) in coverage.iter_mut().zip(selected.as_bytes()) {
                *c &= s;
            }
        }
        if !coverage.contains(&1) {
            return Ok(Vec::new());
        }
        let mask = Mask::from_bytes(rect.width, rect.height, coverage)?;
        let pixel = self.pixel();
        let len = mask
            .as_bytes()
            .len()
            .checked_mul(pixel.len())
            .ok_or(BufferError::TooLarge {
                width: rect.width,
                height: rect.height,
            })?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| BufferError::TooLarge {
                width: rect.width,
                height: rect.height,
            })?;
        for _ in 0..mask.as_bytes().len() {
            bytes.extend_from_slice(pixel);
        }
        let changes = match self.format {
            PixelFormat::Indexed => {
                doc.write_indexed(self.layer, self.frame, rect, &bytes, Some(&mask))
            }
            _ => doc.write_rgba(self.layer, self.frame, rect, &bytes, Some(&mask)),
        }?;
        Ok(changes)
    }

    /// Paints `points` on the canvas, inside the selection. Points off the canvas are left
    /// out.
    pub(crate) fn paint_points(
        &self,
        doc: &mut Document,
        selection: Option<&Selection>,
        points: &[Point],
    ) -> Result<Vec<Change>, ToolError> {
        let spans = points.iter().map(|&(x, y)| Span {
            y,
            left: x,
            right: x,
        });
        self.paint_spans(doc, selection, spans)
    }

    /// Paints `points` on the canvas, inside the selection, and gives the pixel `restored`
    /// back the bytes next to it, in one write. If it is also in `points`, it is painted. The
    /// points do not repeat.
    pub(crate) fn paint_and_restore(
        &self,
        doc: &mut Document,
        selection: Option<&Selection>,
        points: &[Point],
        restored: (Point, &[u8]),
    ) -> Result<Vec<Change>, ToolError> {
        let (width, height) = (doc.width(), doc.height());
        let too_large = |_| BufferError::TooLarge { width, height };
        let most = points.len().saturating_add(1);
        let mut pixels: Vec<(Point, &[u8])> = Vec::new();
        pixels.try_reserve_exact(most).map_err(too_large)?;
        pixels.extend(
            points
                .iter()
                .filter(|&&(x, y)| {
                    on_canvas((x, y), width, height) && selection.is_none_or(|s| s.contains(x, y))
                })
                .map(|&point| (point, self.pixel())),
        );
        if !points.contains(&restored.0) {
            pixels.push(restored);
        }
        pixels.sort_unstable_by_key(|&((x, y), _)| (y, x));
        let mut spans = Vec::new();
        spans.try_reserve_exact(most).map_err(too_large)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(most.saturating_mul(self.pixel().len()))
            .map_err(too_large)?;
        for ((x, y), pixel) in pixels {
            spans.push(Span {
                y,
                left: x,
                right: x,
            });
            bytes.extend_from_slice(pixel);
        }
        Ok(doc.write_spans(self.layer, self.frame, &spans, &bytes)?)
    }

    /// Paints `spans` on the canvas, inside the selection. Pixels off the canvas are left
    /// out. The spans should be clipped to the canvas, so the cost does not depend on how
    /// far they reach past it.
    pub(crate) fn paint_spans(
        &self,
        doc: &mut Document,
        selection: Option<&Selection>,
        spans: impl IntoIterator<Item = Span>,
    ) -> Result<Vec<Change>, ToolError> {
        let (width, height) = (doc.width(), doc.height());
        let mut list: Vec<(u32, u32, u32)> = Vec::new();
        let mut bounds: Option<(u32, u32, u32, u32)> = None;
        for span in spans {
            let Some((y, left, right)) = within(span, width, height) else {
                continue;
            };
            list.try_reserve(1)
                .map_err(|_| BufferError::TooLarge { width, height })?;
            list.push((y, left, right));
            bounds = Some(bounds.map_or((left, y, right, y), |(l, t, r, b)| {
                (l.min(left), t.min(y), r.max(right), b.max(y))
            }));
        }
        let Some((left, top, right, bottom)) = bounds else {
            return Ok(Vec::new());
        };
        let rect = Rect {
            x: left,
            y: top,
            width: right - left + 1,
            height: bottom - top + 1,
        };
        let mut coverage = zeros(rect)?;
        let w = rect.width as usize;
        for (y, l, r) in list {
            let row = (y - top) as usize * w;
            if let Some(run) =
                coverage.get_mut(row + (l - left) as usize..=row + (r - left) as usize)
            {
                run.fill(1);
            }
        }
        self.paint(doc, selection, rect, coverage)
    }
}

/// Returns the format of a pixel layer in an existing frame.
pub(crate) fn pixel_format(
    doc: &Document,
    layer: LayerId,
    frame: usize,
) -> Result<PixelFormat, ToolError> {
    let format = doc
        .layer(layer)
        .ok_or(DocumentError::UnknownLayer(layer))?
        .format()
        .ok_or(DocumentError::NotPixelLayer(layer))?;
    if frame >= doc.frame_count() {
        return Err(DocumentError::FrameOutOfRange {
            frame,
            count: doc.frame_count(),
        }
        .into());
    }
    Ok(format)
}

/// Returns the whole canvas of `doc` as a rectangle.
pub(crate) fn canvas(doc: &Document) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: doc.width(),
        height: doc.height(),
    }
}

/// Returns the corner opposite `from` of a square toward `to`, clamped to `i32`.
pub(crate) fn square(from: Point, to: Point) -> Point {
    let side = i64::from(from.0.abs_diff(to.0).max(from.1.abs_diff(to.1)));
    let toward = |a: i32, b: i32| {
        let at = if b < a {
            i64::from(a) - side
        } else {
            i64::from(a) + side
        };
        i32::try_from(at.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(b)
    };
    (toward(from.0, to.0), toward(from.1, to.1))
}

/// Returns the 1x1 rectangle of `point`, or `None` if it has a negative coordinate.
pub(crate) fn pixel_rect(point: Point) -> Option<Rect> {
    Some(Rect {
        x: u32::try_from(point.0).ok()?,
        y: u32::try_from(point.1).ok()?,
        width: 1,
        height: 1,
    })
}

/// Returns whether `point` lies on a `width` x `height` canvas.
pub(crate) fn on_canvas(point: Point, width: u32, height: u32) -> bool {
    u32::try_from(point.0).is_ok_and(|x| x < width)
        && u32::try_from(point.1).is_ok_and(|y| y < height)
}

/// Returns the row and first and last column of the part of `span` on the canvas.
fn within(span: Span, width: u32, height: u32) -> Option<(u32, u32, u32)> {
    let y = u32::try_from(span.y).ok().filter(|&y| y < height)?;
    let left = u32::try_from(span.left.max(0)).ok()?;
    let right = u32::try_from(span.right).ok()?.min(width.checked_sub(1)?);
    (left <= right).then_some((y, left, right))
}

/// Allocates one zero byte per pixel of `rect`.
fn zeros(rect: Rect) -> Result<Vec<u8>, BufferError> {
    let too_large = BufferError::TooLarge {
        width: rect.width,
        height: rect.height,
    };
    let len = (rect.width as usize)
        .checked_mul(rect.height as usize)
        .ok_or(too_large.clone())?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| too_large)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

/// Adds `more` to `out` so each change comes once per kind, layer and frame, with the
/// rectangles of one layer and frame joined, as one [`Document`] call reports them.
pub(crate) fn merge(out: &mut Vec<Change>, more: Vec<Change>) {
    for change in more {
        if let Change::Pixels { layer, frame, rect } = change
            && let Some(Change::Pixels { rect: joined, .. }) = out.iter_mut().find(|c| {
                matches!(c, Change::Pixels { layer: l, frame: f, .. } if *l == layer && *f == frame)
            })
        {
            *joined = union(*joined, rect);
            continue;
        }
        if !out.contains(&change) {
            out.push(change);
        }
    }
}

/// Returns the smallest rectangle around two non-empty rectangles on one canvas.
fn union(a: Rect, b: Rect) -> Rect {
    let right = |r: Rect| u64::from(r.x) + u64::from(r.width);
    let bottom = |r: Rect| u64::from(r.y) + u64::from(r.height);
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    // Both lie on a canvas whose edges fit in u32, so the sizes do too.
    let width = u32::try_from(right(a).max(right(b)) - u64::from(x)).unwrap_or(u32::MAX);
    let height = u32::try_from(bottom(a).max(bottom(b)) - u64::from(y)).unwrap_or(u32::MAX);
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Returns the pixels of the line from `from` to `to` that lie on a `width` x `height`
/// canvas, in drawing order. Only the part of the line that crosses the canvas is walked,
/// so a line between far-away points costs no more than one across the canvas.
pub(crate) fn line_on_canvas(
    from: Point,
    to: Point,
    width: u32,
    height: u32,
) -> impl Iterator<Item = Point> {
    let dx = u64::from(from.0.abs_diff(to.0));
    let dy = u64::from(from.1.abs_diff(to.1));
    let steps = dx.max(dy);
    // Pixel i has the coordinate from + i (or from - i) on the longer axis, one pixel per
    // step, so the pixels on the canvas are one range of i.
    let (start, end, side) = if dx >= dy {
        (from.0, to.0, width)
    } else {
        (from.1, to.1, height)
    };
    let (start, end, last) = (i64::from(start), i64::from(end), i64::from(side) - 1);
    // At most 2^32, so it fits in i64.
    let steps = i64::try_from(steps).unwrap_or(i64::MAX);
    let (lo, hi) = if end >= start {
        ((-start).max(0), (last - start).min(steps))
    } else {
        ((start - last).max(0), start.min(steps))
    };
    let mut line = octobit_core::line(from, to);
    let count = if lo <= hi {
        advance(&mut line, lo.unsigned_abs());
        (hi - lo).unsigned_abs() + 1
    } else {
        0
    };
    line.take(usize::try_from(count).unwrap_or(usize::MAX))
        .filter(move |&p| on_canvas(p, width, height))
}

/// Skips `n` items of `line`, also more than `usize::MAX`.
fn advance(line: &mut octobit_core::Line, mut n: u64) {
    while n > 0 {
        let step = usize::try_from(n).unwrap_or(usize::MAX);
        if let Some(skip) = step.checked_sub(1) {
            line.nth(skip);
        }
        n -= step as u64;
    }
}

/// Copies a list that may be too long for the memory that is left.
pub(crate) fn copy<T: Copy>(list: &[T]) -> Result<Vec<T>, BufferError> {
    let mut out = Vec::new();
    out.try_reserve_exact(list.len())
        .map_err(|_| list_too_large(list.len()))?;
    out.extend_from_slice(list);
    Ok(out)
}

/// Collects items that may be too many for the memory that is left.
pub(crate) fn collect<T>(items: impl Iterator<Item = T>) -> Result<Vec<T>, BufferError> {
    let mut out = Vec::new();
    for item in items {
        out.try_reserve(1).map_err(|_| list_too_large(out.len()))?;
        out.push(item);
    }
    Ok(out)
}

/// The error for a list of `len` items that does not fit in memory.
fn list_too_large(len: usize) -> BufferError {
    BufferError::TooLarge {
        width: u32::try_from(len).unwrap_or(u32::MAX),
        height: 1,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn line_on_canvas_is_the_line_filtered(
            from in (-40i32..40, -40i32..40),
            to in (-40i32..40, -40i32..40),
            w in 1u32..20,
            h in 1u32..20,
        ) {
            let expected: Vec<Point> = octobit_core::line(from, to)
                .filter(|&p| on_canvas(p, w, h))
                .collect();
            let actual: Vec<Point> = line_on_canvas(from, to, w, h).collect();
            prop_assert_eq!(actual, expected);
        }
    }

    #[test]
    fn square_is_clamped() {
        assert_eq!(square((0, 0), (3, -1)), (3, -3));
        assert_eq!(square((5, 5), (4, 1)), (1, 1));
        assert_eq!(square((i32::MAX, 0), (i32::MIN, 0)), (i32::MIN, i32::MAX));
        assert_eq!(square((i32::MAX - 1, 0), (i32::MAX, 10)), (i32::MAX, 10));
    }

    #[test]
    fn line_on_canvas_between_far_points() {
        let from = (i32::MIN, i32::MIN);
        let to = (i32::MAX, i32::MAX);
        let pixels: Vec<Point> = line_on_canvas(from, to, 4, 4).collect();
        assert_eq!(pixels, [(0, 0), (1, 1), (2, 2), (3, 3)]);
        let back: Vec<Point> = line_on_canvas(to, from, 4, 4).collect();
        assert_eq!(back, [(3, 3), (2, 2), (1, 1), (0, 0)]);
        let flat: Vec<Point> = line_on_canvas((i32::MAX, 1), (i32::MIN, 1), 3, 3).collect();
        assert_eq!(flat, [(2, 1), (1, 1), (0, 1)]);
        assert_eq!(line_on_canvas((-5, 9), (-1, 9), 3, 3).count(), 0);
    }

    #[test]
    fn merge_joins_rectangles() {
        let layer = LayerId::new(2);
        let rect = |x, y| Rect {
            x,
            y,
            width: 1,
            height: 1,
        };
        let mut out = vec![Change::Pixels {
            layer,
            frame: 0,
            rect: rect(1, 1),
        }];
        merge(
            &mut out,
            vec![
                Change::Pixels {
                    layer,
                    frame: 0,
                    rect: rect(4, 0),
                },
                Change::Cel { layer, frame: 0 },
                Change::Cel { layer, frame: 0 },
            ],
        );
        assert_eq!(
            out,
            [
                Change::Pixels {
                    layer,
                    frame: 0,
                    rect: Rect {
                        x: 1,
                        y: 0,
                        width: 4,
                        height: 2
                    }
                },
                Change::Cel { layer, frame: 0 },
            ]
        );
    }
}
