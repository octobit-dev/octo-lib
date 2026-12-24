//! Drawing tools of octo-lib as state machines over a [`Document`].
//!
//! A UI shell, or the editor facade that owns the current tool, forwards pointer events in
//! canvas pixel coordinates to a [`Tool`]: [`pointer_down`](Tool::pointer_down),
//! [`pointer_move`](Tool::pointer_move), [`pointer_up`](Tool::pointer_up) and
//! [`cancel`](Tool::cancel). Each call returns an [`Update`]: the document [`Change`]s to
//! redraw and whether the selection changed. The tools are deterministic: the same events
//! give the same pixels on every target.
//!
//! - [`Pencil`] and [`Eraser`] draw 1-pixel strokes, with an optional pixel-perfect mode.
//! - [`ShapeTool`] draws a line, a rectangle or an ellipse from a drag, outline or filled.
//! - [`FloodFill`] fills the area of one color, contiguous or global, with 4 or 8 neighbours.
//! - [`SelectTool`] selects a rectangle, an ellipse or a lasso, and [`MagicWand`] the area of
//!   one color, each replacing, adding to, subtracting from or intersecting the selection.
//!
//! # Steps, previews and cancel
//!
//! A painting tool calls [`Document::begin_step`] on pointer down and
//! [`Document::end_step`] on pointer up, so one stroke or shape is one undo step. Shapes
//! show a preview in the document while dragging: each move writes only the pixels where
//! the new shape differs from the last one, so the document always holds what pointer up
//! would leave and a UI only redraws the changed rectangles. [`cancel`](Tool::cancel) takes
//! the stroke back with [`Document::cancel_step`] and records nothing.
//!
//! Between pointer down and pointer up, nothing else may edit the document or end its step:
//! cancel the tool first. The tool keeps the layer, frame and color of pointer down until
//! pointer up, and a shape also its selection. A tool that returns an error during a stroke
//! stays active; call [`cancel`](Tool::cancel) to take the stroke back or
//! [`pointer_up`](Tool::pointer_up) to keep what was drawn. An event that fails, for example
//! on an indexed layer without a transparent index that cannot grow, leaves the stroke or
//! the shape as the event before it did. Only when memory runs out while a shape is drawn
//! again can its preview be gone until the next event. The next update of the stroke reports
//! what a failed event changed. A tool whose step was ended by something else, for example
//! [`Document::undo`], drops its stroke and returns [`ToolError::Interrupted`].
//!
//! # Selection
//!
//! Painting tools paint only inside the selection of the [`Context`], when there is one.
//! Selection tools change it. The selection is not part of the document history; the
//! `octobit-editor` facade keeps selection changes in its own history.
//!
//! Moving, scaling and rotating the selected pixels are planned as further tools in this
//! crate; they will lift the pixels into a floating image and write them back on pointer up.
//!
//! ```
//! use octobit_core::{Document, PixelFormat, Place, Rect, Selection};
//! use octobit_tools::{Color, Context, Modifiers, Pencil, Tool};
//!
//! let mut doc = Document::new(16, 16)?;
//! let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
//! let mut selection: Option<Selection> = None;
//! let red = Color::Rgba(octobit_core::Rgba8::opaque(255, 0, 0));
//! let mut ctx = Context::new(&mut doc, layer, 0, red, &mut selection);
//!
//! let mut pencil = Pencil::new();
//! let none = Modifiers::default();
//! pencil.pointer_down(&mut ctx, (2, 2), none)?;
//! pencil.pointer_move(&mut ctx, (6, 2), none)?;
//! let update = pencil.pointer_up(&mut ctx, (6, 4), none)?;
//! assert!(!update.changes.is_empty());
//!
//! // One stroke is one undo step.
//! doc.undo()?;
//! assert!(doc.layer(layer).and_then(|l| l.cel(0)).is_none());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod fill;
mod freehand;
mod paint;
mod preview;
mod select;
mod shape;

use std::fmt;

pub use fill::FloodFill;
pub use freehand::{Eraser, Pencil};
use octobit_core::{
    BufferError, Change, Document, DocumentError, LayerId, PixelFormat, Rgba8, Selection,
};
pub use select::{MagicWand, SelectShape, SelectTool, SelectionMode};
pub use shape::{ShapeKind, ShapeTool};

/// A point in canvas pixel coordinates: the pixel whose top left corner is at (x, y).
/// Points may lie outside the canvas.
///
/// A shell turns a pointer position into a point by flooring, not truncating, so -0.5
/// becomes -1, the pixel left of the canvas, and not 0, the first pixel on it.
pub type Point = (i32, i32);

/// What a tool works on, passed to every event.
///
/// The editor that owns the tool owns the document, the current layer, frame and color, and
/// the selection, and lends them to the tool for one event. It may get more fields, for
/// example a brush, a secondary color or symmetry, so it is built with
/// [`Context::new`].
#[derive(Debug)]
#[non_exhaustive]
pub struct Context<'a> {
    /// The document to draw on.
    pub document: &'a mut Document,
    /// The layer to draw on, or to pick colors from for [`MagicWand`]. [`SelectTool`] does not
    /// look at it, so any id will do for a document without layers.
    pub layer: LayerId,
    /// The frame to draw on.
    pub frame: usize,
    /// The color to draw with. It must match the format of the layer.
    pub color: Color,
    /// The selected pixels, or `None` when nothing is selected and tools paint everywhere.
    /// Selection tools never leave an empty selection here; they leave `None`.
    pub selection: &'a mut Option<Selection>,
}

impl<'a> Context<'a> {
    /// Lends `document` and `selection` to a tool, to draw on `layer` in `frame` with
    /// `color`.
    #[must_use]
    pub fn new(
        document: &'a mut Document,
        layer: LayerId,
        frame: usize,
        color: Color,
        selection: &'a mut Option<Selection>,
    ) -> Self {
        Self {
            document,
            layer,
            frame,
            color,
            selection,
        }
    }
}

/// A color to draw with: a palette index for an indexed layer, or RGBA for an RGBA layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    /// A position in the document palette, or the transparent index.
    Index(u8),
    /// A straight-alpha sRGB color. Alpha 0 erases.
    Rgba(Rgba8),
}

/// Keys held during a pointer event. More may come, so it is built with
/// [`Modifiers::new`] and the `with_` methods.
///
/// ```
/// use octobit_tools::Modifiers;
///
/// let shift_alt = Modifiers::new().with_constrain(true).with_from_center(true);
/// assert!(shift_alt.constrain && shift_alt.from_center);
/// assert_eq!(Modifiers::new(), Modifiers::default());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub struct Modifiers {
    /// Makes a rectangle a square and an ellipse a circle, for shapes and selections.
    /// Usually Shift.
    pub constrain: bool,
    /// Makes the pointer down point the center of a shape or selection shape instead of a
    /// corner, or the middle of a line. Usually Alt.
    pub from_center: bool,
}

impl Modifiers {
    /// Returns modifiers with no key held.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            constrain: false,
            from_center: false,
        }
    }

    /// Returns these modifiers with [`constrain`](Self::constrain) set to `on`.
    #[must_use]
    pub const fn with_constrain(mut self, on: bool) -> Self {
        self.constrain = on;
        self
    }

    /// Returns these modifiers with [`from_center`](Self::from_center) set to `on`.
    #[must_use]
    pub const fn with_from_center(mut self, on: bool) -> Self {
        self.from_center = on;
        self
    }
}

/// What a pointer event changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Update {
    /// What changed in the document, merged as [`Document`] edits report it: at most one
    /// rectangle per layer and frame.
    pub changes: Vec<Change>,
    /// Whether the selection in the [`Context`] changed.
    pub selection: bool,
}

impl Update {
    fn from_changes(changes: Vec<Change>) -> Self {
        Self {
            changes,
            selection: false,
        }
    }

    fn selection_changed() -> Self {
        Self {
            changes: Vec::new(),
            selection: true,
        }
    }
}

/// Errors from a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolError {
    /// The document refused the layer, the frame or an edit, for example
    /// [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`] for a group or
    /// [`DocumentError::Locked`].
    Document(DocumentError),
    /// A buffer or selection could not be created, for example because it does not fit in
    /// memory.
    Buffer(BufferError),
    /// The color does not fit the layer: an index for an RGBA layer or RGBA for an indexed
    /// one.
    ColorMismatch {
        /// The layer.
        layer: LayerId,
        /// The format of the layer.
        format: PixelFormat,
    },
    /// Pointer down came while a stroke was in progress. End or cancel it first.
    InProgress,
    /// The step of the stroke was ended, for example by [`Document::undo`], or another step
    /// was begun inside it, while the stroke was in progress. A new step at the same depth
    /// counts too. The tool has dropped the stroke without touching any step; what it drew
    /// so far stays as the document has it.
    Interrupted,
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Document(error) => write!(f, "{error}"),
            Self::Buffer(error) => write!(f, "{error}"),
            Self::ColorMismatch { layer, format } => {
                write!(
                    f,
                    "the color does not fit layer {layer}, which is {format:?}"
                )
            }
            Self::InProgress => write!(f, "a stroke is already in progress"),
            Self::Interrupted => write!(f, "the step of the stroke ended before the stroke"),
        }
    }
}

impl std::error::Error for ToolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Document(error) => Some(error),
            Self::Buffer(error) => Some(error),
            _ => None,
        }
    }
}

impl From<DocumentError> for ToolError {
    fn from(error: DocumentError) -> Self {
        Self::Document(error)
    }
}

impl From<BufferError> for ToolError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}

/// A drawing tool: a state machine driven by pointer events.
///
/// A stroke starts with [`pointer_down`](Self::pointer_down), continues with any number of
/// [`pointer_move`](Self::pointer_move) calls and ends with [`pointer_up`](Self::pointer_up)
/// or [`cancel`](Self::cancel). Move, up and cancel without a stroke do nothing and return
/// an empty [`Update`].
///
/// Between pointer down and pointer up or cancel, only the tool writes to the document. A
/// painting tool may give pixels back the values it read at pointer down, or take its step
/// back and draw again, so writes by others in that window may be reverted. An editor
/// applies them after the stroke ends.
pub trait Tool {
    /// Starts a stroke at `point`.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError::InProgress`] during a stroke, [`ToolError::Document`] for a
    /// layer that does not exist, is a group or is locked, a frame that does not exist or an
    /// index outside the palette, [`ToolError::ColorMismatch`] for a color of the other
    /// format, and the errors of the edit. A painting tool that fails here has not started a stroke and left no step.
    ///
    /// A stroke whose step is gone, for example after [`Document::undo`], does not count as
    /// in progress: the tool drops it without touching any step and starts the new one.
    fn pointer_down(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError>;

    /// Moves the pointer to `point` during a stroke.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError::Interrupted`] if the step of the stroke is gone, and otherwise
    /// the errors of the edit, after which the stroke stays active.
    fn pointer_move(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError>;

    /// Moves the pointer to `point` and ends the stroke, which becomes one undo step.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError::Interrupted`] if the step of the stroke is gone, and otherwise
    /// the errors of the edit, after which the stroke stays active.
    fn pointer_up(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Update, ToolError>;

    /// Takes the stroke back and ends it. Nothing is recorded in history.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError::Interrupted`] if the step of the stroke is gone, and
    /// [`ToolError::Document`] if the document cannot allocate what it needs to take the
    /// stroke back, after which the stroke stays active.
    fn cancel(&mut self, ctx: &mut Context<'_>) -> Result<Update, ToolError>;

    /// Returns whether a stroke is in progress.
    fn is_active(&self) -> bool;
}
