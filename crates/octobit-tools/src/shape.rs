//! Lines, rectangles and ellipses from a drag, with a preview while dragging.

use octobit_core::{BufferError, Document, Span, StepToken, Style, ellipse, rectangle};

use crate::freehand::{abandon, active, in_progress};
use crate::paint::{Ink, Target, canvas, collect, line_on_canvas, square};
use crate::preview::Preview;
use crate::{Context, Modifiers, Point, Tool, ToolError, Update};

/// The shape a [`ShapeTool`] draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ShapeKind {
    /// A straight line from the pointer down point to the pointer. It has no fill, and
    /// [`Modifiers::constrain`] does not change it.
    Line,
    /// A rectangle with corners at the pointer down point and the pointer.
    Rectangle,
    /// The ellipse inside that rectangle.
    Ellipse,
}

impl ShapeKind {
    /// Returns the stable id of the shape: `line`, `rectangle` or `ellipse`. The history log of
    /// `.octo` files keeps it as the tool of a step.
    ///
    /// ```
    /// use octobit_tools::ShapeKind;
    ///
    /// assert_eq!(ShapeKind::Ellipse.id(), "ellipse");
    /// ```
    #[must_use]
    pub const fn id(self) -> &'static str {
        // The ids are in files, so they never change. A new one goes into spec/octo.md too.
        match self {
            Self::Line => "line",
            Self::Rectangle => "rectangle",
            Self::Ellipse => "ellipse",
        }
    }
}

/// Draws a line, a rectangle or an ellipse from a drag, in the color of the [`Context`].
///
/// The shape spans from the pointer down point to the pointer, both corners included, and
/// shows in the document while dragging. With [`Modifiers::constrain`] a rectangle is a
/// square and an ellipse a circle, with the side of the longer drag axis. With
/// [`Modifiers::from_center`] the pointer down point is the center of the shape, or the
/// middle of a line, and the shape reaches as far past it as the pointer on the other side.
///
/// The drag is one step. Each move writes only the pixels where the new shape differs from
/// the last preview: new pixels get the color and the others get back their value from
/// before the drag, so a move costs about the pixels that change. Pointer up leaves the
/// document, cels included, as drawing the final shape once would, as one undo step. The
/// tool paints inside the selection of pointer down.
///
/// ```
/// use octobit_core::{Document, PixelFormat, Place, Rect, Rgba8, Style};
/// use octobit_tools::{Color, Context, Modifiers, ShapeKind, ShapeTool, Tool};
///
/// let mut doc = Document::new(8, 8)?;
/// let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
/// let mut selection = None;
/// let blue = Color::Rgba(Rgba8::opaque(0, 0, 255));
/// let mut ctx = Context::new(&mut doc, layer, 0, blue, &mut selection);
///
/// let mut tool = ShapeTool::new(ShapeKind::Rectangle, Style::Fill);
/// let square = Modifiers::new().with_constrain(true);
/// tool.pointer_down(&mut ctx, (1, 1), square)?;
/// // The preview of a 6x6 square, then a 3x3 one: the update covers the pixels of both.
/// tool.pointer_move(&mut ctx, (6, 2), square)?;
/// let update = tool.pointer_up(&mut ctx, (3, 2), square)?;
/// assert!(update.changes.iter().any(|c| matches!(
///     c,
///     octobit_core::Change::Pixels { rect, .. } if rect.width == 6
/// )));
///
/// let cel = doc.layer(layer).and_then(|l| l.cel(0)).expect("a cel");
/// assert_eq!((cel.x(), cel.y(), cel.width(), cel.height()), (1, 1, 3, 3));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct ShapeTool {
    /// The shape. Read on pointer down.
    pub kind: ShapeKind,
    /// The outline or the filled shape. Read on pointer down; lines ignore it.
    pub style: Style,
    drag: Option<Drag>,
}

#[derive(Debug, Clone)]
struct Drag {
    kind: ShapeKind,
    style: Style,
    from: Point,
    /// The two corners of the shape in the document, or `None` after an event that failed,
    /// so the next one draws whatever its corners are.
    corners: Option<(Point, Point)>,
    /// The step of the drag. A preview that redraws begins a new one.
    step: Option<StepToken>,
    preview: Preview,
}

impl ShapeTool {
    /// Creates a tool for `kind` in `style`.
    #[must_use]
    pub fn new(kind: ShapeKind, style: Style) -> Self {
        Self {
            kind,
            style,
            drag: None,
        }
    }
}

/// Returns the corners of a shape dragged from `from` to `to`.
pub(crate) fn corners(
    from: Point,
    to: Point,
    modifiers: Modifiers,
    square_allowed: bool,
) -> (Point, Point) {
    let to = if modifiers.constrain && square_allowed {
        square(from, to)
    } else {
        to
    };
    if modifiers.from_center {
        (mirror(from, to), to)
    } else {
        (from, to)
    }
}

/// Returns `point` mirrored through `center`, clamped to `i32`.
fn mirror(center: Point, point: Point) -> Point {
    let flip = |c: i32, p: i32| {
        let at = 2 * i64::from(c) - i64::from(p);
        i32::try_from(at.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(c)
    };
    (flip(center.0, point.0), flip(center.1, point.1))
}

impl Drag {
    /// Returns the spans of the shape on the canvas of `doc`.
    fn spans(&self, doc: &Document, (a, b): (Point, Point)) -> Result<Vec<Span>, BufferError> {
        let area = canvas(doc);
        match self.kind {
            ShapeKind::Line => collect(line_on_canvas(a, b, area.width, area.height).map(
                |(x, y)| Span {
                    y,
                    left: x,
                    right: x,
                },
            )),
            ShapeKind::Rectangle => collect(rectangle(a, b, self.style).clip(area)),
            ShapeKind::Ellipse => collect(ellipse(a, b, self.style).clip(area)),
        }
    }

    /// Shows the shape with `corners`, unless it is shown already.
    fn show(&mut self, doc: &mut Document, corners: (Point, Point)) -> Result<(), ToolError> {
        if self.corners.replace(corners) == Some(corners) {
            return Ok(());
        }
        let shown = match self.spans(doc, corners) {
            Ok(spans) => self.preview.show(doc, spans),
            Err(error) => Err(error.into()),
        };
        // The innermost open step is the drag's, a new one if the preview redrew.
        self.step = doc.step_token();
        if shown.is_err() {
            self.corners = None;
        }
        shown
    }

    /// Makes the step end as drawing the shown shape once.
    fn finish(&mut self, doc: &mut Document) -> Result<(), ToolError> {
        let finished = self.preview.finish(doc);
        self.step = doc.step_token();
        if finished.is_err() {
            self.corners = None;
        }
        finished
    }
}

impl ShapeTool {
    /// Returns the drag if its step is still open. Drops it and fails if not.
    fn drag(&mut self, doc: &Document) -> Result<Option<&mut Drag>, ToolError> {
        active(&mut self.drag, doc, |drag| drag.step)
    }
}

impl Tool for ShapeTool {
    fn pointer_down(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        if in_progress(&mut self.drag, ctx.document, |drag| drag.step) {
            return Err(ToolError::InProgress);
        }
        let target = Target::new(ctx, Ink::Color)?;
        let preview = Preview::new(ctx, target)?;
        ctx.document.begin_step();
        let mut drag = Drag {
            kind: self.kind,
            style: self.style,
            from: point,
            corners: None,
            step: ctx.document.step_token(),
            preview,
        };
        let square = drag.kind != ShapeKind::Line;
        match drag.show(ctx.document, corners(point, point, modifiers, square)) {
            Ok(()) => {
                let changes = drag.preview.take_changes();
                self.drag = Some(drag);
                Ok(Update::from_changes(changes))
            }
            Err(error) => {
                abandon(ctx.document);
                Err(error)
            }
        }
    }

    fn pointer_move(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        let Some(drag) = self.drag(ctx.document)? else {
            return Ok(Update::default());
        };
        let square = drag.kind != ShapeKind::Line;
        let corners = corners(drag.from, point, modifiers, square);
        drag.show(ctx.document, corners)?;
        Ok(Update::from_changes(drag.preview.take_changes()))
    }

    fn pointer_up(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        let Some(drag) = self.drag(ctx.document)? else {
            return Ok(Update::default());
        };
        let square = drag.kind != ShapeKind::Line;
        let corners = corners(drag.from, point, modifiers, square);
        drag.show(ctx.document, corners)?;
        drag.finish(ctx.document)?;
        let changes = drag.preview.take_changes();
        self.drag = None;
        ctx.document.end_step();
        Ok(Update::from_changes(changes))
    }

    fn cancel(&mut self, ctx: &mut Context<'_>) -> Result<Update, ToolError> {
        let Some(drag) = self.drag(ctx.document)? else {
            return Ok(Update::default());
        };
        let changes = ctx.document.cancel_step()?;
        let mut all = drag.preview.take_changes();
        crate::paint::merge(&mut all, changes);
        self.drag = None;
        Ok(Update::from_changes(all))
    }

    fn is_active(&self) -> bool {
        self.drag.is_some()
    }
}
