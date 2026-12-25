//! Rectangle, ellipse, lasso and magic wand selections.

use octobit_core::{
    BufferError, Connectivity, Mask, Rect, Selection, Style, ellipse, polygon, rectangle,
};

use crate::fill::area;
use crate::paint::{canvas, copy, on_canvas, pixel_format};
use crate::shape::corners;
use crate::{Context, Modifiers, Point, Tool, ToolError, Update};

/// How a new selection combines with the selection of the [`Context`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SelectionMode {
    /// The new selection replaces the old one.
    #[default]
    Replace,
    /// The new pixels join the old selection.
    Add,
    /// The new pixels leave the old selection.
    Subtract,
    /// Only pixels in both stay selected.
    Intersect,
}

/// The shape a [`SelectTool`] selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SelectShape {
    /// A rectangle with corners at the pointer down point and the pointer.
    Rectangle,
    /// The ellipse inside that rectangle.
    Ellipse,
    /// The polygon through every pointer position of the drag, closed back to the first, by
    /// the nonzero rule, so a lasso that crosses itself keeps its area.
    Lasso,
}

/// Selects a rectangle, an ellipse or a lasso by dragging.
///
/// The selection in the [`Context`] shows the result while dragging and is final on pointer
/// up; [`cancel`](Tool::cancel) puts back the selection from before pointer down. New
/// selections are clipped to the canvas, and an empty result leaves `None`, so painting is
/// not limited. With no selection before, [`SelectionMode::Subtract`] and
/// [`SelectionMode::Intersect`] give `None`, and [`SelectionMode::Add`] works like
/// [`SelectionMode::Replace`]. [`Modifiers::constrain`] makes a rectangle a square and an
/// ellipse a circle, and [`Modifiers::from_center`] makes the pointer down point their
/// center. A lasso ignores both.
///
/// Nothing changes until the pointer leaves the pointer down point. A click without a drag
/// clears the selection in [`SelectionMode::Replace`], as in other editors, and changes
/// nothing in the other modes.
///
/// Of the document only the canvas size matters: the layer, frame and color of the
/// [`Context`] are not looked at and need not exist.
///
/// The selection tools change no pixel and no undo step; their updates have no changes and
/// [`Update::selection`] set when the selection changed.
///
/// ```
/// use octobit_core::{Document, PixelFormat, Place, Rgba8};
/// use octobit_tools::{Color, Context, Modifiers, SelectShape, SelectTool, SelectionMode, Tool};
///
/// let mut doc = Document::new(8, 8)?;
/// let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
/// let mut selection = None;
/// let black = Color::Rgba(Rgba8::opaque(0, 0, 0));
/// let mut ctx = Context::new(&mut doc, layer, 0, black, &mut selection);
///
/// let none = Modifiers::new();
/// let mut select = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
/// select.pointer_down(&mut ctx, (-3, -3), none)?;
/// select.pointer_up(&mut ctx, (3, 1), none)?;
///
/// // Cut a hole into it with a 1x1 drag.
/// select.mode = SelectionMode::Subtract;
/// select.pointer_down(&mut ctx, (1, 1), none)?;
/// select.pointer_move(&mut ctx, (2, 1), none)?;
/// select.pointer_up(&mut ctx, (1, 1), none)?;
///
/// let selected = ctx.selection.clone().expect("a selection");
/// assert_eq!(selected.bounds(), Some((0, 0, 4, 2)));
/// assert_eq!(selected.count(), 7);
///
/// // A click deselects.
/// select.mode = SelectionMode::Replace;
/// select.pointer_down(&mut ctx, (5, 5), none)?;
/// select.pointer_up(&mut ctx, (5, 5), none)?;
/// assert!(ctx.selection.is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct SelectTool {
    /// The shape. Read on pointer down.
    pub shape: SelectShape,
    /// How the new pixels combine with the selection. Read on pointer down.
    pub mode: SelectionMode,
    drag: Option<Drag>,
}

#[derive(Debug, Clone)]
struct Drag {
    shape: SelectShape,
    mode: SelectionMode,
    /// The selection from before pointer down.
    base: Option<Selection>,
    /// Every pointer position of a lasso; the pointer down point of other shapes.
    points: Vec<Point>,
    /// The corners of the shape last applied, or `None` before the pointer moved.
    applied: Option<(Point, Point)>,
}

impl SelectTool {
    /// Creates a tool that selects `shape` in `mode`.
    #[must_use]
    pub fn new(shape: SelectShape, mode: SelectionMode) -> Self {
        Self {
            shape,
            mode,
            drag: None,
        }
    }
}

/// Returns a copy of `selection`, or an error if it does not fit in memory.
fn copied(selection: &Selection) -> Result<Selection, BufferError> {
    let mask = selection.mask();
    let bytes = copy(mask.as_bytes())?;
    let mask = Mask::from_bytes(mask.width(), mask.height(), bytes)?;
    Selection::from_mask(mask, selection.x(), selection.y())
}

/// Combines `base` and `new` by `mode`. An empty result is `None`.
fn combine(
    base: Option<&Selection>,
    new: Selection,
    mode: SelectionMode,
) -> Result<Option<Selection>, BufferError> {
    let result = match (mode, base) {
        (SelectionMode::Replace, _) | (SelectionMode::Add, None) => new,
        (SelectionMode::Subtract | SelectionMode::Intersect, None) => return Ok(None),
        (SelectionMode::Add, Some(base)) => {
            let mut out = new;
            out.union(base)?;
            out
        }
        (SelectionMode::Subtract, Some(base)) => {
            let mut out = copied(base)?;
            out.subtract(&new)?;
            out
        }
        (SelectionMode::Intersect, Some(base)) => {
            let mut out = new;
            out.intersect(base)?;
            out
        }
    };
    Ok((!result.is_empty()).then_some(result))
}

impl Drag {
    /// Moves the drag to `point` and sets the selection of `ctx` to the base combined with
    /// the shape. Returns whether the selection changed; nothing changes while the pointer
    /// has not left the pointer down point.
    fn update(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<bool, ToolError> {
        let Some(&from) = self.points.first() else {
            return Ok(false);
        };
        let ends = match self.shape {
            SelectShape::Rectangle | SelectShape::Ellipse => {
                if self.applied.is_none() && point == from {
                    return Ok(false);
                }
                corners(from, point, modifiers, true)
            }
            SelectShape::Lasso => {
                if self.points.last() == Some(&point) {
                    return Ok(false);
                }
                self.points
                    .try_reserve(1)
                    .map_err(|_| BufferError::TooLarge {
                        width: u32::MAX,
                        height: 1,
                    })?;
                self.points.push(point);
                (from, point)
            }
        };
        if self.shape != SelectShape::Lasso && self.applied == Some(ends) {
            return Ok(false);
        }
        match self.select(ends, canvas(ctx.document)) {
            Ok(selection) => {
                *ctx.selection = selection;
                self.applied = Some(ends);
                Ok(true)
            }
            Err(error) => {
                // The next event at this point tries again.
                if self.shape == SelectShape::Lasso {
                    self.points.pop();
                }
                Err(error.into())
            }
        }
    }

    /// Returns the base combined with the shape between two corners, or with the lasso.
    fn select(&self, (a, b): (Point, Point), area: Rect) -> Result<Option<Selection>, BufferError> {
        let new = match self.shape {
            SelectShape::Rectangle => {
                Selection::from_spans(rectangle(a, b, Style::Fill).clip(area))?
            }
            SelectShape::Ellipse => Selection::from_spans(ellipse(a, b, Style::Fill).clip(area))?,
            // The polygon is built again from every point on each move, so a drag of n moves
            // costs O(n^2). A lasso of thousands of moves takes seconds.
            SelectShape::Lasso => {
                Selection::from_spans(polygon(&self.points, Style::Fill)?.clip(area))?
            }
        };
        combine(self.base.as_ref(), new, self.mode)
    }
}

impl Tool for SelectTool {
    fn pointer_down(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        if self.drag.is_some() {
            return Err(ToolError::InProgress);
        }
        let mut points = Vec::new();
        points.try_reserve(1).map_err(|_| BufferError::TooLarge {
            width: u32::MAX,
            height: 1,
        })?;
        points.push(point);
        self.drag = Some(Drag {
            shape: self.shape,
            mode: self.mode,
            base: ctx.selection.as_ref().map(copied).transpose()?,
            points,
            applied: None,
        });
        Ok(Update::default())
    }

    fn pointer_move(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        let Some(drag) = &mut self.drag else {
            return Ok(Update::default());
        };
        if drag.update(ctx, point, modifiers)? {
            Ok(Update::selection_changed())
        } else {
            Ok(Update::default())
        }
    }

    fn pointer_up(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        let Some(drag) = &mut self.drag else {
            return Ok(Update::default());
        };
        let changed = drag.update(ctx, point, modifiers)?;
        let click = drag.applied.is_none();
        let deselect = click && drag.mode == SelectionMode::Replace && ctx.selection.is_some();
        if deselect {
            *ctx.selection = None;
        }
        self.drag = None;
        if changed || deselect {
            Ok(Update::selection_changed())
        } else {
            Ok(Update::default())
        }
    }

    fn cancel(&mut self, ctx: &mut Context<'_>) -> Result<Update, ToolError> {
        let Some(drag) = self.drag.take() else {
            return Ok(Update::default());
        };
        if drag.applied.is_none() {
            return Ok(Update::default());
        }
        *ctx.selection = drag.base;
        Ok(Update::selection_changed())
    }

    fn is_active(&self) -> bool {
        self.drag.is_some()
    }
}

/// Selects the area of the clicked pixel's value on the layer of the [`Context`], as
/// [`FloodFill`](crate::FloodFill) would fill it: contiguous or global, with 4 or 8
/// neighbours. The selection of pointer down combines with the selection in `mode`, as for
/// [`SelectTool`]; a click outside the canvas selects nothing new.
///
/// The selection changes on pointer down. Pointer up ends the click, and
/// [`cancel`](Tool::cancel) puts back the selection from before. Locked layers can be
/// picked from.
#[derive(Debug, Clone)]
pub struct MagicWand {
    /// Whether to select only pixels connected to the clicked one. Read on pointer down.
    pub contiguous: bool,
    /// Which neighbours connect pixels. Read on pointer down.
    pub connectivity: Connectivity,
    /// How the new pixels combine with the selection. Read on pointer down.
    pub mode: SelectionMode,
    /// The selection from before pointer down, while a click is in progress.
    base: Option<Option<Selection>>,
}

impl MagicWand {
    /// Creates a contiguous magic wand with 4 neighbours that replaces the selection.
    #[must_use]
    pub fn new() -> Self {
        Self {
            contiguous: true,
            connectivity: Connectivity::Four,
            mode: SelectionMode::Replace,
            base: None,
        }
    }
}

impl Default for MagicWand {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for MagicWand {
    fn pointer_down(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        if self.base.is_some() {
            return Err(ToolError::InProgress);
        }
        let doc = &*ctx.document;
        pixel_format(doc, ctx.layer, ctx.frame)?;
        let new = if on_canvas(point, doc.width(), doc.height()) {
            let mask = area(
                doc,
                ctx.layer,
                ctx.frame,
                point,
                self.contiguous,
                self.connectivity,
            )?;
            Selection::from_mask(mask, 0, 0)?
        } else {
            Selection::empty()
        };
        let base = ctx.selection.as_ref().map(copied).transpose()?;
        *ctx.selection = combine(base.as_ref(), new, self.mode)?;
        self.base = Some(base);
        Ok(Update::selection_changed())
    }

    fn pointer_move(
        &mut self,
        _ctx: &mut Context<'_>,
        _point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        Ok(Update::default())
    }

    fn pointer_up(
        &mut self,
        _ctx: &mut Context<'_>,
        _point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        self.base = None;
        Ok(Update::default())
    }

    fn cancel(&mut self, ctx: &mut Context<'_>) -> Result<Update, ToolError> {
        let Some(base) = self.base.take() else {
            return Ok(Update::default());
        };
        *ctx.selection = base;
        Ok(Update::selection_changed())
    }

    fn is_active(&self) -> bool {
        self.base.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot(x: i32, y: i32) -> Selection {
        Selection::from_spans(rectangle((x, y), (x, y), Style::Fill)).unwrap()
    }

    #[test]
    fn combine_by_mode() {
        let a = dot(0, 0);
        let b = dot(1, 0);
        assert_eq!(
            combine(Some(&a), b.clone(), SelectionMode::Replace),
            Ok(Some(b.clone()))
        );
        let both = combine(Some(&a), b.clone(), SelectionMode::Add)
            .unwrap()
            .unwrap();
        assert_eq!(both.count(), 2);
        assert_eq!(
            combine(Some(&a), b.clone(), SelectionMode::Subtract),
            Ok(Some(a.clone()))
        );
        assert_eq!(
            combine(Some(&a), b.clone(), SelectionMode::Intersect),
            Ok(None)
        );
        assert_eq!(
            combine(None, b.clone(), SelectionMode::Add),
            Ok(Some(b.clone()))
        );
        assert_eq!(combine(None, b.clone(), SelectionMode::Subtract), Ok(None));
        assert_eq!(combine(None, b, SelectionMode::Intersect), Ok(None));
        assert_eq!(
            combine(Some(&a), a.clone(), SelectionMode::Subtract),
            Ok(None)
        );
    }
}
