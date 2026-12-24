//! The pencil and the eraser: 1-pixel strokes, with an optional pixel-perfect mode.

use octobit_core::{BufferError, Change, Document, StepToken};

use crate::paint::{Ink, Target, line_on_canvas, on_canvas};
use crate::{Context, Modifiers, Point, Tool, ToolError, Update};

/// Draws 1-pixel strokes in the color of the [`Context`].
///
/// Pointer down paints its pixel, and each move paints the line from the last point to the
/// new one. With [`pixel_perfect`](Self::pixel_perfect), the stroke drops the corner pixels
/// of L shapes as it goes, so a slow freehand curve stays one pixel thin.
///
/// The pixel-perfect rule: take the painted pixels of a stroke in order, without repeats.
/// When three of them in a row, `a`, `b` and `c`, form an L, that is, `b` shares an edge
/// with `a` and with `c` while `a` and `c` touch only at a corner, `b` is dropped and gets
/// back the value it had before the stroke painted it, and the stroke goes on from `a` and
/// `c`. Every pixel is checked against the two kept pixels before it, so no three kept
/// pixels in a row form an L. Only pixels on the canvas count, and painting stays inside
/// the selection.
///
/// ```
/// use octobit_core::{Document, Palette, PixelFormat, Place, Rect, Rgba8};
/// use octobit_tools::{Color, Context, Modifiers, Pencil, Tool};
///
/// let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(0, 0, 0)])?;
/// let mut doc = Document::with_palette(4, 4, palette, Some(0))?;
/// let layer = doc.add_layer("ink", Place::Top, PixelFormat::Indexed)?;
/// let mut selection = None;
/// let mut ctx = Context::new(&mut doc, layer, 0, Color::Index(1), &mut selection);
///
/// // A stroke one pixel at a time, right then down: (1, 0) is the corner of an L.
/// let mut pencil = Pencil::new();
/// pencil.pixel_perfect = true;
/// let none = Modifiers::new();
/// pencil.pointer_down(&mut ctx, (0, 0), none)?;
/// pencil.pointer_move(&mut ctx, (1, 0), none)?;
/// pencil.pointer_move(&mut ctx, (1, 1), none)?;
/// pencil.pointer_up(&mut ctx, (1, 1), none)?;
///
/// let row = doc.read_indexed(layer, 0, Rect { x: 0, y: 0, width: 2, height: 2 })?;
/// assert_eq!(row.pixels(), &[1, 0, 0, 1]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Default)]
pub struct Pencil {
    /// Whether to drop the corners of L shapes. Read on pointer down.
    pub pixel_perfect: bool,
    stroke: Option<Stroke>,
}

impl Pencil {
    /// Creates a pencil without pixel-perfect mode.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Erases 1-pixel strokes: to the transparent index on an indexed layer, and to
/// `[0, 0, 0, 0]` on an RGBA layer. It ignores the color of the [`Context`] and otherwise
/// works like the [`Pencil`], pixel-perfect mode included.
///
/// Erasing on an indexed layer of a document without a transparent index fails with
/// [`DocumentError::NoTransparentIndex`](octobit_core::DocumentError::NoTransparentIndex).
#[derive(Debug, Clone, Default)]
pub struct Eraser {
    /// Whether to drop the corners of L shapes. Read on pointer down.
    pub pixel_perfect: bool,
    stroke: Option<Stroke>,
}

impl Eraser {
    /// Creates an eraser without pixel-perfect mode.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// A stroke in progress.
#[derive(Debug, Clone)]
struct Stroke {
    target: Target,
    /// The step pointer down began.
    step: Option<StepToken>,
    /// The last pointer position.
    last: Point,
    /// The pixel-perfect filter, or `None` to keep every pixel.
    filter: Option<Filter>,
    /// The last painted pixel without pixel-perfect mode, to skip it when the next line
    /// starts there.
    previous: Option<Point>,
}

/// The pixel-perfect filter: the last two kept pixels of the stroke.
#[derive(Debug, Clone, Default)]
pub(crate) struct Filter {
    a: Option<Point>,
    b: Option<Point>,
    /// The value `b` had before the stroke painted it, if `b` was painted by an earlier
    /// event and lies on the canvas.
    saved: Option<Vec<u8>>,
}

/// What one event of a pixel-perfect stroke does.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Filtered {
    /// A pixel an earlier event painted that the filter dropped, with its old value.
    pub(crate) restore: Option<(Point, Vec<u8>)>,
    /// The pixels to paint, in order.
    pub(crate) paint: Vec<Point>,
}

/// Returns whether `b` is the corner of an L from `a` to `c`.
fn is_corner(a: Point, b: Point, c: Point) -> bool {
    let edge = |p: Point, q: Point| p.0.abs_diff(q.0) + p.1.abs_diff(q.1) == 1;
    a.0.abs_diff(c.0) == 1 && a.1.abs_diff(c.1) == 1 && edge(a, b) && edge(b, c)
}

impl Filter {
    /// Runs the pixels of one event through the filter.
    pub(crate) fn run(
        &mut self,
        pixels: impl IntoIterator<Item = Point>,
    ) -> Result<Filtered, BufferError> {
        let mut out = Filtered::default();
        for c in pixels {
            if self.b == Some(c) {
                continue;
            }
            match (self.a, self.b) {
                (Some(a), Some(b)) if is_corner(a, b, c) => {
                    if out.paint.last() == Some(&b) {
                        out.paint.pop();
                    } else if let Some(saved) = self.saved.take() {
                        out.restore = Some((b, saved));
                    }
                }
                _ => self.a = self.b,
            }
            self.b = Some(c);
            self.saved = None;
            out.paint
                .try_reserve(1)
                .map_err(|_| BufferError::TooLarge {
                    width: u32::MAX,
                    height: 1,
                })?;
            out.paint.push(c);
        }
        Ok(out)
    }
}

impl Stroke {
    fn start(ctx: &mut Context<'_>, ink: Ink, pixel_perfect: bool) -> Result<Self, ToolError> {
        let target = Target::new(ctx, ink)?;
        Ok(Self {
            target,
            step: None,
            last: (0, 0),
            filter: pixel_perfect.then(Filter::default),
            previous: None,
        })
    }

    /// Paints the pixels from the last point to `point`, or `point` alone on pointer down.
    /// It writes once, so if it fails the document and the stroke stay as they were.
    fn draw(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        first: bool,
    ) -> Result<Vec<Change>, ToolError> {
        let doc: &mut Document = ctx.document;
        let (width, height) = (doc.width(), doc.height());
        let from = if first { point } else { self.last };
        let pixels = line_on_canvas(from, point, width, height);
        let selection = ctx.selection.as_ref();
        let changes = match &mut self.filter {
            Some(filter) => {
                let mut next = filter.clone();
                let filtered = next.run(pixels)?;
                // The value of the new last pixel, before this event paints it.
                if let Some(b) = next.b.filter(|b| filtered.paint.last() == Some(b))
                    && on_canvas(b, width, height)
                {
                    next.saved = Some(match &filtered.restore {
                        Some((pixel, saved)) if *pixel == b => saved.clone(),
                        _ => self.target.read(doc, b)?,
                    });
                }
                let changes = match &filtered.restore {
                    Some((pixel, saved)) => self.target.paint_and_restore(
                        doc,
                        selection,
                        &filtered.paint,
                        (*pixel, saved),
                    )?,
                    None => self.target.paint_points(doc, selection, &filtered.paint)?,
                };
                *filter = next;
                changes
            }
            None => {
                let mut points = Vec::new();
                for p in pixels {
                    if self.previous != Some(p) {
                        points
                            .try_reserve(1)
                            .map_err(|_| BufferError::TooLarge { width, height })?;
                        points.push(p);
                    }
                }
                let changes = self.target.paint_points(doc, selection, &points)?;
                if let Some(&p) = points.last() {
                    self.previous = Some(p);
                }
                changes
            }
        };
        self.last = point;
        Ok(changes)
    }
}

/// The events of the pencil and the eraser.
fn down(
    stroke: &mut Option<Stroke>,
    ctx: &mut Context<'_>,
    point: Point,
    ink: Ink,
    pixel_perfect: bool,
) -> Result<Update, ToolError> {
    if in_progress(stroke, ctx.document, |s| s.step) {
        return Err(ToolError::InProgress);
    }
    let mut new = Stroke::start(ctx, ink, pixel_perfect)?;
    ctx.document.begin_step();
    new.step = ctx.document.step_token();
    match new.draw(ctx, point, true) {
        Ok(changes) => {
            *stroke = Some(new);
            Ok(Update::from_changes(changes))
        }
        Err(error) => {
            abandon(ctx.document);
            Err(error)
        }
    }
}

/// Takes back the step of a stroke that failed to start, or keeps it if that fails too, so
/// no step stays open.
pub(crate) fn abandon(doc: &mut Document) {
    if doc.cancel_step().is_err() {
        doc.end_step();
    }
}

/// Returns whether `stroke` is still drawing in the open step of `doc`. `step` gives the
/// token of the step the stroke began.
fn current<T>(stroke: &T, doc: &Document, step: impl Fn(&T) -> Option<StepToken>) -> bool {
    step(stroke).is_some() && step(stroke) == doc.step_token()
}

/// Returns whether a stroke is in progress, for pointer down. A stroke whose step is gone
/// is dropped without a word, and no step is touched, since none of the open steps is its.
pub(crate) fn in_progress<T>(
    stroke: &mut Option<T>,
    doc: &Document,
    step: impl Fn(&T) -> Option<StepToken>,
) -> bool {
    if stroke.as_ref().is_some_and(|s| !current(s, doc, &step)) {
        *stroke = None;
    }
    stroke.is_some()
}

/// Returns the stroke if its step is still the innermost open step, or drops it and fails
/// if something else ended its step, replaced it or began one inside it. `step` gives the
/// token of the step the stroke began.
pub(crate) fn active<'s, T>(
    stroke: &'s mut Option<T>,
    doc: &Document,
    step: impl Fn(&T) -> Option<StepToken>,
) -> Result<Option<&'s mut T>, ToolError> {
    if stroke.as_ref().is_some_and(|s| !current(s, doc, &step)) {
        *stroke = None;
        return Err(ToolError::Interrupted);
    }
    Ok(stroke.as_mut())
}

fn moved(
    stroke: &mut Option<Stroke>,
    ctx: &mut Context<'_>,
    point: Point,
) -> Result<Update, ToolError> {
    match active(stroke, ctx.document, |s| s.step)? {
        Some(s) if s.last != point => Ok(Update::from_changes(s.draw(ctx, point, false)?)),
        _ => Ok(Update::default()),
    }
}

fn up(
    stroke: &mut Option<Stroke>,
    ctx: &mut Context<'_>,
    point: Point,
) -> Result<Update, ToolError> {
    let update = moved(stroke, ctx, point)?;
    if stroke.take().is_some() {
        ctx.document.end_step();
    }
    Ok(update)
}

fn cancel(stroke: &mut Option<Stroke>, ctx: &mut Context<'_>) -> Result<Update, ToolError> {
    if active(stroke, ctx.document, |s| s.step)?.is_none() {
        return Ok(Update::default());
    }
    let changes = ctx.document.cancel_step()?;
    *stroke = None;
    Ok(Update::from_changes(changes))
}

impl Tool for Pencil {
    fn pointer_down(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        down(&mut self.stroke, ctx, point, Ink::Color, self.pixel_perfect)
    }

    fn pointer_move(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        moved(&mut self.stroke, ctx, point)
    }

    fn pointer_up(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        up(&mut self.stroke, ctx, point)
    }

    fn cancel(&mut self, ctx: &mut Context<'_>) -> Result<Update, ToolError> {
        cancel(&mut self.stroke, ctx)
    }

    fn is_active(&self) -> bool {
        self.stroke.is_some()
    }
}

impl Tool for Eraser {
    fn pointer_down(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        down(&mut self.stroke, ctx, point, Ink::Erase, self.pixel_perfect)
    }

    fn pointer_move(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        moved(&mut self.stroke, ctx, point)
    }

    fn pointer_up(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        up(&mut self.stroke, ctx, point)
    }

    fn cancel(&mut self, ctx: &mut Context<'_>) -> Result<Update, ToolError> {
        cancel(&mut self.stroke, ctx)
    }

    fn is_active(&self) -> bool {
        self.stroke.is_some()
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    fn kept(points: &[Point]) -> Vec<Point> {
        // A stroke of 1-pixel moves, as the pointer events would give it.
        let mut filter = Filter::default();
        let mut kept: Vec<Point> = Vec::new();
        let mut last = None;
        for &p in points {
            let from = last.unwrap_or(p);
            let pixels: Vec<Point> = octobit_core::line(from, p).collect();
            let out = filter.run(pixels).unwrap();
            if let Some((b, _)) = out.restore {
                assert_eq!(kept.pop(), Some(b));
            }
            kept.extend(out.paint);
            last = Some(p);
            // Simulate the saved value of the last kept pixel.
            filter.saved = filter.b.map(|_| vec![0]);
        }
        kept
    }

    #[test]
    fn drops_the_corner_of_an_l() {
        assert_eq!(kept(&[(0, 0), (1, 0), (1, 1)]), [(0, 0), (1, 1)]);
        // A straight line and a diagonal keep every pixel.
        assert_eq!(kept(&[(0, 0), (3, 0)]), [(0, 0), (1, 0), (2, 0), (3, 0)]);
        assert_eq!(kept(&[(0, 0), (2, 2)]), [(0, 0), (1, 1), (2, 2)]);
        // A staircase of 1-pixel steps becomes a diagonal.
        assert_eq!(
            kept(&[(0, 0), (1, 0), (1, 1), (2, 1), (2, 2)]),
            [(0, 0), (1, 1), (2, 2)]
        );
        // Going back over the last pixel is not a new pixel.
        assert_eq!(kept(&[(0, 0), (1, 0), (1, 0)]), [(0, 0), (1, 0)]);
    }

    #[test]
    fn a_corner_inside_one_event_is_dropped_before_it_is_painted() {
        let mut filter = Filter::default();
        let out = filter.run([(0, 0), (1, 0), (1, 1)]).unwrap();
        assert_eq!(out.restore, None);
        assert_eq!(out.paint, [(0, 0), (1, 1)]);
    }

    #[test]
    fn a_corner_from_an_earlier_event_is_restored() {
        let mut filter = Filter::default();
        filter.run([(0, 0), (1, 0)]).unwrap();
        filter.saved = Some(vec![7]);
        let out = filter.run([(1, 0), (1, 1)]).unwrap();
        assert_eq!(out.restore, Some(((1, 0), vec![7])));
        assert_eq!(out.paint, [(1, 1)]);
    }

    proptest! {
        #[test]
        fn kept_pixels_never_form_an_l(points in vec((-8i32..8, -8i32..8), 1..40)) {
            let kept = kept(&points);
            for w in kept.windows(3) {
                prop_assert!(!is_corner(w[0], w[1], w[2]), "{:?}", w);
            }
            // Consecutive kept pixels still touch, so the stroke stays connected.
            for w in kept.windows(2) {
                prop_assert!(w[0].0.abs_diff(w[1].0) <= 1 && w[0].1.abs_diff(w[1].1) <= 1);
                prop_assert_ne!(w[0], w[1]);
            }
        }
    }
}
