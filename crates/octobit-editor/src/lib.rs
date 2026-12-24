//! The editor facade of octo-lib: one [`Editor`] that a UI shell drives with pointer
//! events and commands, without any editor logic of its own.
//!
//! The editor owns the [`Document`], the active layer and frame, the tool, the colors and
//! the selection. A shell forwards pointer events in canvas pixel coordinates, calls
//! commands such as [`undo`](Editor::undo) or [`select_all`](Editor::select_all), and
//! redraws what the returned [`Events`] name: changed rectangles per layer and frame, and
//! flags for the selection, history, tool, layer, frame and color. Nothing returns pixels;
//! the shell reads them from [`Editor::document`] for the rectangles that changed.
//!
//! The crate re-exports [`octobit_core`] and [`octobit_tools`], so a shell needs only this
//! one dependency.
//!
//! # History
//!
//! Undo covers pixels and the selection, as in Aseprite and Photoshop. A stroke from
//! pointer down to pointer up is one step; a selection tool's result, select all, deselect
//! and invert are steps too, and a stroke that does not change the selection leaves the
//! selection out. The document keeps its own history for pixels and the editor keeps the
//! order: each editor step names a document step, a selection to swap back, or both, so
//! the document stays the only place that stores pixels. Selections are kept as row spans
//! or as one bit per pixel, whichever is smaller. Undo of a step that removed the active
//! layer or frame, or made a new layer active, makes the layer and frame from before the
//! step active again.
//!
//! # Strokes
//!
//! During a stroke only the tool writes to the document. [`edit`](Editor::edit) queues
//! edits that arrive then, for example from a collaborator, and applies them in order
//! after the stroke ends, each as its own step. Commands that would end the stroke's step
//! or change the tool or the selection under it, such as undo, redo or
//! [`set_tool`](Editor::set_tool), fail with [`EditorError::StrokeInProgress`]; call
//! [`cancel`](Editor::cancel) first. A new color, layer or frame applies from the next
//! stroke.
//!
//! ```
//! use octobit_editor::octobit_core::{Document, PixelFormat, Place, Rgba8};
//! use octobit_editor::octobit_tools::{SelectShape, SelectTool, SelectionMode};
//! use octobit_editor::{Color, Editor, Modifiers};
//!
//! let mut doc = Document::new(16, 16)?;
//! let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
//! let mut editor = Editor::new(doc);
//! assert_eq!(editor.layer(), Some(ink));
//!
//! // A pencil stroke: one step, and the rectangle to redraw.
//! editor.set_color(Color::Rgba(Rgba8::opaque(255, 0, 0)));
//! let none = Modifiers::new();
//! editor.pointer_down((2, 2), none)?;
//! editor.pointer_move((6, 2), none)?;
//! let events = editor.pointer_up((6, 4), none)?;
//! assert!(!events.changes.is_empty());
//! assert!(events.history && editor.can_undo());
//!
//! // A rectangle selection is a step of its own.
//! editor.set_tool(SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace))?;
//! editor.pointer_down((0, 0), none)?;
//! editor.pointer_up((7, 7), none)?;
//! assert!(editor.selection().is_some());
//!
//! // Undo takes back the selection, then the stroke.
//! assert!(editor.undo()?.selection);
//! assert!(editor.selection().is_none());
//! editor.undo()?;
//! assert!(editor.document().layer(ink).and_then(|l| l.cel(0)).is_none());
//! assert!(!editor.can_undo());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod events;
mod saved;
mod tool;

use std::collections::VecDeque;
use std::fmt;

pub use octobit_core;
use octobit_core::{
    BufferError, Change, Document, DocumentError, LayerId, PixelFormat, Place, Rect, Rgba8,
    Selection,
};
pub use octobit_tools;
pub use octobit_tools::{Color, Modifiers, Point};
use octobit_tools::{Context, Tool, ToolError, Update};

pub use events::Events;
use saved::Saved;
pub use tool::AnyTool;

/// An edit waiting for the stroke to end, with its id.
type Queued = (
    u64,
    Box<dyn FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync>,
);

/// A step of editor history: a document step, a selection to swap back, or both.
#[derive(Debug, Clone)]
struct Entry {
    /// Whether undo and redo of this entry undo and redo one document step.
    document: bool,
    /// The selection to put back. Undo and redo swap it with the current one.
    selection: Option<Option<Saved>>,
    /// The active layer and frame to put back, kept when the step changed them: it removed
    /// the active layer or frame, or made a new layer active. Undo and redo swap them with
    /// the current ones, so undo returns to the layer and frame from before the step.
    active: Option<Active>,
}

/// The active layer and the key of the active frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Active {
    layer: Option<LayerId>,
    frame: Option<u64>,
}

/// What the editor keeps from pointer down until the stroke ends.
#[derive(Debug)]
struct Stroke {
    /// The layer, frame and color of pointer down, lent to the tool for every event of the
    /// stroke.
    layer: LayerId,
    frame: usize,
    color: Color,
    /// [`Document::recorded_steps`] at pointer down.
    recorded: u64,
    /// The selection from before pointer down, kept only for tools that select.
    before: Option<Option<Saved>>,
    /// The selection the shell was last told about, kept only for tools that select, so
    /// [`Events::selection`] is set only when it really changed.
    shown: Option<Option<Saved>>,
}

/// The state of one editing session, driven by a UI shell.
///
/// See the [crate documentation](crate) for an example. Every call is deterministic: the
/// same calls on the same document give the same document, selection and events on every
/// target. An editor is [`Send`] and [`Sync`], so a binding can hand it to another thread
/// or share it behind a lock.
pub struct Editor {
    document: Document,
    layer: Option<LayerId>,
    /// The format of the active layer, or the color mode without a pixel layer.
    format: PixelFormat,
    frame: usize,
    /// [`Document::frame_key`] of the active frame, to follow it through edits.
    frame_key: Option<u64>,
    index: u8,
    rgba: Rgba8,
    tool: AnyTool,
    selection: Option<Selection>,
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    limit: usize,
    /// Counts steps added, undone, redone and dropped, for [`Events::history`].
    version: u64,
    stroke: Option<Stroke>,
    queue: VecDeque<Queued>,
    next_edit: u64,
}

impl fmt::Debug for Editor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Editor")
            .field("document", &self.document)
            .field("layer", &self.layer)
            .field("frame", &self.frame)
            .field("color", &self.color())
            .field("tool", &self.tool)
            .field("selection", &self.selection)
            .field("undo", &self.undo.len())
            .field("redo", &self.redo.len())
            .field("in_stroke", &self.stroke.is_some())
            .field("queued_edits", &self.queue.len())
            .finish_non_exhaustive()
    }
}

/// Errors from an [`Editor`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditorError {
    /// The tool refused a pointer event, or [`Editor::set_tool`] got a tool that is in
    /// the middle of a stroke ([`ToolError::InProgress`]).
    Tool(ToolError),
    /// The document refused a command, for example [`DocumentError::UnknownLayer`] for
    /// [`Editor::set_layer`], or an undo step did not fit in memory.
    Document(DocumentError),
    /// A selection or the edit queue did not fit in memory.
    Buffer(BufferError),
    /// The command cannot run during a stroke. Finish the stroke with pointer up or take it
    /// back with [`Editor::cancel`] first.
    StrokeInProgress,
    /// Pointer down came while the document has no pixel layer to draw on.
    NoLayer,
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tool(error) => write!(f, "{error}"),
            Self::Document(error) => write!(f, "{error}"),
            Self::Buffer(error) => write!(f, "{error}"),
            Self::StrokeInProgress => write!(f, "a stroke is in progress"),
            Self::NoLayer => write!(f, "there is no layer to draw on"),
        }
    }
}

impl std::error::Error for EditorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Tool(error) => Some(error),
            Self::Document(error) => Some(error),
            Self::Buffer(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ToolError> for EditorError {
    fn from(error: ToolError) -> Self {
        Self::Tool(error)
    }
}

impl From<DocumentError> for EditorError {
    fn from(error: DocumentError) -> Self {
        Self::Document(error)
    }
}

impl From<BufferError> for EditorError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}

impl Editor {
    /// Starts editing `document`.
    ///
    /// The document's history is cleared, since the editor keeps the order of all steps,
    /// and an open step ends; the history limit stays. The active layer is the topmost
    /// pixel layer, or `None` without one, and the frame is 0. The tool is a [`Pencil`]
    /// and nothing is selected. The RGBA color is opaque black, and the indexed color the
    /// first palette index that is not the transparent index, or 0.
    ///
    /// [`Pencil`]: octobit_tools::Pencil
    #[must_use]
    pub fn new(mut document: Document) -> Self {
        document.clear_history();
        let limit = document.history_limit();
        let layer = topmost_pixel_layer(&document);
        let format = layer_format(&document, layer);
        let index = default_index(&document);
        let frame_key = document.frame_key(0);
        Self {
            document,
            layer,
            format,
            frame: 0,
            frame_key,
            index,
            rgba: Rgba8::opaque(0, 0, 0),
            tool: AnyTool::default(),
            selection: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            limit,
            version: 0,
            stroke: None,
            queue: VecDeque::new(),
            next_edit: 0,
        }
    }

    /// Returns the document.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.document
    }

    /// Ends the session and returns the document with its history cleared, since the
    /// document alone cannot undo selection steps in the right order. A stroke in progress
    /// stays in it as drawn so far, and queued edits are dropped.
    #[must_use]
    pub fn into_document(mut self) -> Document {
        self.document.clear_history();
        self.document
    }

    /// Returns the active layer, or `None` when the document has no pixel layer.
    #[must_use]
    pub fn layer(&self) -> Option<LayerId> {
        self.layer
    }

    /// Returns the active frame.
    #[must_use]
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// Returns the color to draw with: the indexed or the RGBA color, whichever matches
    /// the format of the active layer. Without an active pixel layer it matches the
    /// document's color mode.
    #[must_use]
    pub fn color(&self) -> Color {
        match self.format {
            PixelFormat::Rgba => Color::Rgba(self.rgba),
            _ => Color::Index(self.index),
        }
    }

    /// Returns the tool, with its options.
    #[must_use]
    pub fn tool(&self) -> &AnyTool {
        &self.tool
    }

    /// Returns the selection, or `None` when nothing is selected and tools paint
    /// everywhere. An empty selection is always `None`.
    #[must_use]
    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    /// Returns whether [`undo`](Self::undo) has a step to take back. During a stroke undo
    /// fails all the same.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Returns whether [`redo`](Self::redo) has a step to apply again.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Returns whether a stroke is in progress: pointer down came and the stroke has not
    /// ended yet.
    #[must_use]
    pub fn in_stroke(&self) -> bool {
        self.stroke.is_some()
    }

    /// Returns how many edits wait for the stroke to end.
    #[must_use]
    pub fn queued_edits(&self) -> usize {
        self.queue.len()
    }

    /// Returns how many steps history keeps, selection steps included. It starts as the
    /// document's limit, 50 unless the document had another.
    #[must_use]
    pub fn history_limit(&self) -> usize {
        self.limit
    }

    /// Sets how many steps history keeps, selection steps included, and drops the oldest
    /// beyond it. 0 turns history off.
    ///
    /// A step that changed pixels keeps the changed rectangle in the document's history.
    /// A step that changed the selection keeps the selection from before it, in the
    /// smaller of two forms: row spans, 12 bytes per run of selected pixels in a row, or
    /// one bit per pixel of the rectangle around the selection. A rectangle or an ellipse
    /// costs 12 bytes per row, so a select all on a 4096x4096 canvas keeps 48 KiB. The
    /// worst case is 1/8 byte per pixel of that rectangle, for example 2 MiB for a magic
    /// wand pick of every other pixel of a 4096x4096 dither, and at most 8 MiB, since a
    /// selection covers at most 64 Mi pixels.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke.
    pub fn set_history_limit(&mut self, limit: usize) -> Result<Events, EditorError> {
        self.idle()?;
        self.track(|ed, _| {
            ed.limit = limit;
            ed.document.set_history_limit(limit);
            ed.trim();
            Ok(())
        })
    }

    /// Starts a stroke of the tool at `point`, on the active layer and frame, with the
    /// color and inside the selection.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke, [`EditorError::NoLayer`]
    /// without an active layer, [`EditorError::Tool`] when the tool refuses, for example
    /// a locked layer, and [`EditorError::Buffer`] when a selection tool cannot keep the
    /// selection from before. Then no stroke started.
    pub fn pointer_down(
        &mut self,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Events, EditorError> {
        self.idle()?;
        let layer = self.layer.ok_or(EditorError::NoLayer)?;
        let before = if self.tool.selects() {
            Some(saved::save(self.selection.as_ref())?)
        } else {
            None
        };
        self.track(|ed, events| {
            ed.stroke = Some(Stroke {
                layer,
                frame: ed.frame,
                color: ed.color(),
                recorded: ed.document.recorded_steps(),
                shown: before.clone(),
                before,
            });
            let result = ed.forward(events, |tool, ctx| tool.pointer_down(ctx, point, modifiers));
            if result.is_err() {
                // A tool that failed halfway gets the chance to take back what it began.
                if ed.tool.is_active() {
                    let _ = ed.forward(events, |tool, ctx| tool.cancel(ctx));
                }
                // Nothing was queued yet, so ending the stroke here loses no edit.
                ed.end_stroke(events);
            }
            result
        })
    }

    /// Moves the pointer to `point`. Without a stroke it does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Tool`] when the tool's edit fails. The stroke stays, and the
    /// queued edits wait for the call that ends it.
    pub fn pointer_move(
        &mut self,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Events, EditorError> {
        self.track(|ed, events| {
            ed.forward(events, |tool, ctx| tool.pointer_move(ctx, point, modifiers))
        })
    }

    /// Moves the pointer to `point` and ends the stroke, which becomes one undo step, then
    /// applies the edits queued during the stroke. Without a stroke it does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Tool`] when the tool's edit fails; the stroke stays and the
    /// queued edits wait. A later pointer event or cancel ends it.
    pub fn pointer_up(
        &mut self,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Events, EditorError> {
        self.track(|ed, events| {
            ed.forward(events, |tool, ctx| tool.pointer_up(ctx, point, modifiers))
        })
    }

    /// Takes the stroke back and ends it, without a step, then applies the edits queued
    /// during the stroke. Without a stroke it does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Tool`] when the document cannot allocate what it needs to
    /// take the stroke back; the stroke stays and the queued edits wait.
    pub fn cancel(&mut self) -> Result<Events, EditorError> {
        self.track(|ed, events| ed.forward(events, |tool, ctx| tool.cancel(ctx)))
    }

    /// Takes back the last step: a stroke, an edit, a selection change, or both of a
    /// stroke that drew and selected.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke,
    /// [`EditorError::Document`] when the document step does not fit in memory, and
    /// [`EditorError::Buffer`] when the selection does not. Then nothing changed.
    pub fn undo(&mut self) -> Result<Events, EditorError> {
        self.idle()?;
        self.track(|ed, events| ed.step(events, false))
    }

    /// Applies the last undone step again. Any new step clears what could be redone.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke,
    /// [`EditorError::Document`] when the document step does not fit in memory, and
    /// [`EditorError::Buffer`] when the selection does not. Then nothing changed.
    pub fn redo(&mut self) -> Result<Events, EditorError> {
        self.idle()?;
        self.track(|ed, events| ed.step(events, true))
    }

    /// Sets the tool, for example `editor.set_tool(Pencil::new())`.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke, because the stroke
    /// belongs to the current tool, and [`EditorError::Tool`] with
    /// [`ToolError::InProgress`] for a tool in the middle of a stroke, such as a copy of
    /// [`tool`](Self::tool) taken during one. Build a new tool instead.
    pub fn set_tool(&mut self, tool: impl Into<AnyTool>) -> Result<Events, EditorError> {
        self.idle()?;
        let tool = tool.into();
        if tool.is_active() {
            return Err(ToolError::InProgress.into());
        }
        self.tool = tool;
        Ok(Events {
            tool: true,
            ..Events::default()
        })
    }

    /// Sets the color for layers of its format: an index for indexed layers or RGBA for
    /// RGBA layers. The editor keeps one of each and draws with the one that matches the
    /// active layer, see [`color`](Self::color). A stroke in progress keeps the color it
    /// started with.
    ///
    /// [`Events::color`] is set when the color of either format changed.
    pub fn set_color(&mut self, color: Color) -> Events {
        let before = (self.index, self.rgba);
        match color {
            Color::Index(index) => self.index = index,
            Color::Rgba(rgba) => self.rgba = rgba,
        }
        Events {
            color: before != (self.index, self.rgba),
            ..Events::default()
        }
    }

    /// Makes `layer` the active layer. It may be a group, though tools draw only on pixel
    /// layers. A stroke in progress stays on the layer it started on. When the new layer
    /// has the other format, [`color`](Self::color) changes and [`Events::color`] is set.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Document`] with [`DocumentError::UnknownLayer`] if the layer
    /// does not exist.
    pub fn set_layer(&mut self, layer: LayerId) -> Result<Events, EditorError> {
        if self.document.layer(layer).is_none() {
            return Err(DocumentError::UnknownLayer(layer).into());
        }
        self.track(|ed, _| {
            ed.layer = Some(layer);
            ed.format = layer_format(&ed.document, ed.layer);
            Ok(())
        })
    }

    /// Makes `frame` the active frame. A stroke in progress stays in the frame it started
    /// in.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Document`] with [`DocumentError::FrameOutOfRange`] if the
    /// frame does not exist.
    pub fn set_frame(&mut self, frame: usize) -> Result<Events, EditorError> {
        let count = self.document.frame_count();
        let Some(key) = self.document.frame_key(frame) else {
            return Err(DocumentError::FrameOutOfRange { frame, count }.into());
        };
        self.track(|ed, _| {
            ed.frame = frame;
            ed.frame_key = Some(key);
            Ok(())
        })
    }

    /// Selects the whole canvas, as one undo step.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke and
    /// [`EditorError::Buffer`] if the selection does not fit in memory.
    pub fn select_all(&mut self) -> Result<Events, EditorError> {
        self.idle()?;
        let all = self.whole_canvas()?;
        self.replace_selection(Some(all))
    }

    /// Clears the selection, as one undo step. Without a selection it does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke and
    /// [`EditorError::Buffer`] if the selection cannot be kept for undo.
    pub fn deselect(&mut self) -> Result<Events, EditorError> {
        self.idle()?;
        self.replace_selection(None)
    }

    /// Selects the pixels of the canvas that are not selected, as one undo step. Without a
    /// selection it selects the whole canvas; selected pixels off the canvas are dropped.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke and
    /// [`EditorError::Buffer`] if the selection does not fit in memory.
    pub fn invert_selection(&mut self) -> Result<Events, EditorError> {
        self.idle()?;
        let inverted = match &self.selection {
            None => Some(self.whole_canvas()?),
            Some(selection) => {
                let mut inverted = selection.clone();
                inverted.invert(self.canvas())?;
                (!inverted.is_empty()).then_some(inverted)
            }
        };
        self.replace_selection(inverted)
    }

    /// Adds a pixel layer at `place` as one undo step and makes it the active layer. Undo
    /// makes the layer from before active again.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke and the errors of
    /// [`Document::add_layer`].
    pub fn add_layer(
        &mut self,
        name: &str,
        place: Place,
        format: PixelFormat,
    ) -> Result<(LayerId, Events), EditorError> {
        self.idle()?;
        let mut added = None;
        let events = self.track(|ed, events| {
            let (before, active) = (ed.document.recorded_steps(), ed.active());
            let id = ed.document.add_layer(name, place, format)?;
            ed.layer = Some(id);
            let steps = ed.document.recorded_steps().checked_sub(before);
            ed.record(steps, None, ed.moved(active));
            events.changes.push(Change::Layers);
            added = Some(id);
            Ok(())
        })?;
        // `track` returns only after the closure set it.
        let id = added.ok_or(EditorError::NoLayer)?;
        Ok((id, events))
    }

    /// Applies `edit` to the document as one undo step, now or, during a stroke, after
    /// the stroke. Returns an id for the edit, which counts up from 0 with every call, and
    /// what changed.
    ///
    /// `edit` is any document edit, such as removing a layer or a remote edit from a
    /// collaborator, and returns the changes the document reported. It runs inside
    /// [`Document::step`]: if it fails, what it did is taken back. It must not undo, redo,
    /// end or cancel the step it runs in, clear history, change the history limit, or
    /// replace the document, which would put the editor's history out of step with it;
    /// use the editor's commands for that. If the document's step count goes down all
    /// the same, the editor clears both histories.
    ///
    /// During a stroke the edit waits in a queue, and the call returns no events. The call
    /// that ends the stroke applies the queue in order, each edit as its own step after the
    /// stroke's, and reports what the edits changed, and in [`Events::failed`] the ids and
    /// errors of those that failed. Changes for a layer that a queued edit removed are
    /// left out.
    ///
    /// When the edit adds, removes or moves frames, the active frame follows its frame. If
    /// that frame is removed, the frame that takes its index becomes active, or the last
    /// frame when it was the last. If the edit removes the active layer, the topmost pixel
    /// layer becomes active. Either sets its flag in [`Events`]. Undo of such a step makes
    /// the layer and frame from before it active again, and redo the ones from after it.
    ///
    /// ```
    /// use octobit_editor::octobit_core::{Document, PixelFormat, Place, Rect};
    /// use octobit_editor::{Editor, Modifiers};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let ink = doc.add_layer("ink", Place::Top, PixelFormat::Indexed)?;
    /// let mut editor = Editor::new(doc);
    /// let dot = Rect { x: 6, y: 6, width: 1, height: 1 };
    ///
    /// editor.pointer_down((0, 0), Modifiers::new())?;
    /// let (id, _) = editor.edit(move |doc| doc.write_indexed(ink, 0, dot, &[0], None))?;
    /// // Index 9 is outside the palette.
    /// let (bad, _) = editor.edit(move |doc| doc.write_indexed(ink, 0, dot, &[9], None))?;
    /// assert_eq!((id, bad, editor.queued_edits()), (0, 1, 2));
    ///
    /// let events = editor.pointer_up((2, 0), Modifiers::new())?;
    /// assert_eq!(editor.queued_edits(), 0);
    /// assert_eq!(events.failed.len(), 1);
    /// assert_eq!(events.failed[0].0, bad);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Document`] with the error of an edit that ran at once, and
    /// [`EditorError::Buffer`] if the queue does not fit in memory.
    pub fn edit(
        &mut self,
        edit: impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync + 'static,
    ) -> Result<(u64, Events), EditorError> {
        let id = self.next_edit;
        // 2^64 edits never come, so ids do not repeat.
        self.next_edit = id.wrapping_add(1);
        if self.stroke.is_some() {
            self.queue
                .try_reserve(1)
                .map_err(|_| BufferError::TooLarge {
                    width: u32::MAX,
                    height: 1,
                })?;
            self.queue.push_back((id, Box::new(edit)));
            return Ok((id, Events::default()));
        }
        let events = self.track(|ed, events| ed.apply(edit, events).map_err(EditorError::from))?;
        Ok((id, events))
    }

    /// Fails with [`EditorError::StrokeInProgress`] during a stroke.
    fn idle(&self) -> Result<(), EditorError> {
        match self.stroke {
            Some(_) => Err(EditorError::StrokeInProgress),
            None => Ok(()),
        }
    }

    /// Runs `f` and fills in the flags of what it changed. `f` reports changes that are
    /// already merged: those of one tool event or one undo or redo, or merged by
    /// [`apply`](Self::apply) and [`end_stroke`](Self::end_stroke).
    fn track(
        &mut self,
        f: impl FnOnce(&mut Self, &mut Events) -> Result<(), EditorError>,
    ) -> Result<Events, EditorError> {
        let before = self.state();
        let mut events = Events::default();
        let result = f(self, &mut events);
        // During a stroke only the tool writes, and it cannot remove a layer or a frame.
        if self.stroke.is_none() {
            self.fix_active();
        }
        result?;
        let after = self.state();
        events.history = before.version != after.version;
        events.layer = before.layer != after.layer;
        events.frame = before.frame != after.frame;
        events.color = before.color != after.color;
        Ok(events)
    }

    /// What [`track`](Self::track) compares to set the flags.
    fn state(&self) -> State {
        State {
            version: self.version,
            layer: self.layer,
            frame: (self.frame, self.frame_key),
            color: (self.color(), self.index, self.rgba),
        }
    }

    /// Lends the document and selection to the tool for one event of the stroke and ends
    /// the stroke if the tool is done.
    ///
    /// When the tool fails, the stroke stays and nothing else happens, so the queued edits
    /// wait for an event that can report them.
    fn forward(
        &mut self,
        events: &mut Events,
        f: impl FnOnce(&mut dyn Tool, &mut Context<'_>) -> Result<Update, ToolError>,
    ) -> Result<(), EditorError> {
        let Some((layer, frame, color)) = self.stroke.as_ref().map(|s| (s.layer, s.frame, s.color))
        else {
            return Ok(());
        };
        let mut ctx = Context::new(&mut self.document, layer, frame, color, &mut self.selection);
        let mut update = f(self.tool.as_tool(), &mut ctx)?;
        // Moved rather than copied, so an event of a long stroke allocates nothing here.
        if events.changes.is_empty() {
            events.changes = std::mem::take(&mut update.changes);
        } else {
            events.changes.append(&mut update.changes);
            events.changes = events::merge(std::mem::take(&mut events.changes));
        }
        if update.selection {
            self.show_selection(events);
        }
        if !self.tool.is_active() {
            self.end_stroke(events);
        }
        Ok(())
    }

    /// Sets [`Events::selection`] if the selection differs from the one the shell saw
    /// last in this stroke.
    fn show_selection(&mut self, events: &mut Events) {
        let Some(shown) = self.stroke.as_mut().and_then(|s| s.shown.as_mut()) else {
            events.selection = true;
            return;
        };
        match saved::save(self.selection.as_ref()) {
            Ok(now) if now == *shown => {}
            Ok(now) => {
                *shown = now;
                events.selection = true;
            }
            // Without a copy to compare with, assume it changed.
            Err(_) => events.selection = true,
        }
    }

    /// Records the step of the stroke that just ended and applies the queued edits.
    fn end_stroke(&mut self, events: &mut Events) {
        let Some(stroke) = self.stroke.take() else {
            return;
        };
        let steps = self.document.recorded_steps().checked_sub(stroke.recorded);
        let selection = stroke.before.and_then(|before| {
            match saved::save(self.selection.as_ref()) {
                Ok(now) => {
                    if stroke.shown.as_ref() != Some(&now) {
                        events.selection = true;
                    }
                    (now != before).then_some(before)
                }
                // Keeping the selection from before is right whether or not it changed.
                Err(_) => {
                    events.selection = true;
                    Some(before)
                }
            }
        });
        self.record(steps, selection, None);
        if self.queue.is_empty() {
            return;
        }
        while let Some((id, edit)) = self.queue.pop_front() {
            if let Err(error) = self.apply(edit, events) {
                events.failed.push((id, error));
            }
        }
        events.changes = events::merge(std::mem::take(&mut events.changes));
        // The stroke reported its layer before a queued edit could remove it.
        let doc = &self.document;
        events.changes.retain(|change| match change {
            Change::Pixels { layer, .. } | Change::Cel { layer, .. } | Change::Layer(layer) => {
                doc.layer(*layer).is_some()
            }
            _ => true,
        });
    }

    /// Applies one edit as a document step and records it, with the active layer and frame
    /// from before if the edit changed them.
    fn apply(
        &mut self,
        edit: impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError>,
        events: &mut Events,
    ) -> Result<(), DocumentError> {
        let (before, active) = (self.document.recorded_steps(), self.active());
        let result = self.document.step(edit);
        self.fix_active();
        let steps = self.document.recorded_steps().checked_sub(before);
        self.record(steps, None, self.moved(active));
        // An edit may join the changes of several document calls.
        events.changes.extend(events::merge(result?));
        Ok(())
    }

    /// Records `steps` new document steps, the last one together with the selection and
    /// the active layer and frame from before, if they changed. `None` means the document's
    /// count went down, which only a replaced document does; then both histories are
    /// cleared.
    fn record(
        &mut self,
        steps: Option<u64>,
        selection: Option<Option<Saved>>,
        active: Option<Active>,
    ) {
        let Some(steps) = steps else {
            self.reset_history();
            return;
        };
        // A step that changed nothing in the document cannot have moved the active layer
        // or frame.
        if steps == 0 && selection.is_none() {
            return;
        }
        // Steps beyond the limit would be trimmed right away.
        let limit = u64::try_from(self.limit).unwrap_or(u64::MAX);
        for _ in 0..steps.saturating_sub(1).min(limit) {
            self.push(Entry {
                document: true,
                selection: None,
                active: None,
            });
        }
        self.push(Entry {
            document: steps > 0,
            selection,
            active,
        });
    }

    /// Clears the history of the editor and the document.
    fn reset_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.document.clear_history();
        self.document.set_history_limit(self.limit);
        self.version = self.version.wrapping_add(1);
    }

    /// Adds a new step, which clears what could be redone.
    fn push(&mut self, entry: Entry) {
        self.redo.clear();
        self.undo.push_back(entry);
        self.version = self.version.wrapping_add(1);
        self.trim();
    }

    /// Drops the oldest steps beyond the limit.
    ///
    /// The document has the same limit and at most as many steps as the editor has
    /// document entries, plus older ones the editor dropped first, so when the document
    /// drops a step the editor drops the entry of the same step.
    fn trim(&mut self) {
        while self.undo.len() > self.limit {
            self.undo.pop_front();
            self.version = self.version.wrapping_add(1);
        }
    }

    /// Undoes the last step, or redoes the last undone one when `forward`. Everything that
    /// can fail runs first, so a failure changes nothing.
    fn step(&mut self, events: &mut Events, forward: bool) -> Result<(), EditorError> {
        let entry = if forward {
            self.redo.last()
        } else {
            self.undo.back()
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        let swap = match &entry.selection {
            Some(saved) => Some((
                saved::restore(saved.as_ref())?,
                saved::save(self.selection.as_ref())?,
            )),
            None => None,
        };
        let (target, current) = (entry.active, self.active());
        if entry.document {
            let changes = if forward {
                self.document.redo()?
            } else {
                self.document.undo()?
            };
            events.changes.extend(changes);
        }
        let entry = if forward {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        };
        let Some(mut entry) = entry else {
            return Ok(());
        };
        if let Some((selection, now)) = swap {
            self.selection = selection;
            entry.selection = Some(now);
            events.selection = true;
        }
        if let Some(target) = target {
            // What no longer exists is left to `fix_active`.
            if target
                .layer
                .is_some_and(|id| self.document.layer(id).is_some())
            {
                self.layer = target.layer;
            }
            if let Some(frame) = self.find_frame(target.frame) {
                self.frame = frame;
                self.frame_key = target.frame;
            }
            entry.active = Some(current);
        }
        self.version = self.version.wrapping_add(1);
        if forward {
            self.undo.push_back(entry);
            self.trim();
        } else {
            self.redo.push(entry);
        }
        Ok(())
    }

    /// Sets the selection as one undo step, if it changes.
    fn replace_selection(&mut self, selection: Option<Selection>) -> Result<Events, EditorError> {
        if selection == self.selection {
            return Ok(Events::default());
        }
        let before = saved::save(self.selection.as_ref())?;
        self.track(|ed, events| {
            ed.selection = selection;
            ed.record(Some(0), Some(before), None);
            events.selection = true;
            Ok(())
        })
    }

    /// Makes another layer active if the active one is gone, and follows the active frame
    /// to its new index, or to a neighbor if it is gone.
    fn fix_active(&mut self) {
        if self
            .layer
            .is_none_or(|id| self.document.layer(id).is_none())
        {
            self.layer = topmost_pixel_layer(&self.document);
        }
        self.format = layer_format(&self.document, self.layer);
        if self.document.frame_key(self.frame) != self.frame_key {
            let count = self.document.frame_count();
            let found = self.find_frame(self.frame_key);
            self.frame = found.unwrap_or(self.frame.min(count.saturating_sub(1)));
            self.frame_key = self.document.frame_key(self.frame);
        }
    }

    /// Returns the index of the frame with `key`.
    fn find_frame(&self, key: Option<u64>) -> Option<usize> {
        let key = key?;
        (0..self.document.frame_count()).find(|&i| self.document.frame_key(i) == Some(key))
    }

    fn active(&self) -> Active {
        Active {
            layer: self.layer,
            frame: self.frame_key,
        }
    }

    /// Returns `before` if the active layer or frame is no longer the one in it.
    fn moved(&self, before: Active) -> Option<Active> {
        (self.active() != before).then_some(before)
    }

    fn canvas(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.document.width(),
            height: self.document.height(),
        }
    }

    fn whole_canvas(&self) -> Result<Selection, BufferError> {
        let mut all = Selection::empty();
        all.invert(self.canvas())?;
        Ok(all)
    }
}

/// The parts of an editor whose change sets a flag of [`Events`].
#[derive(Debug, PartialEq)]
struct State {
    version: u64,
    layer: Option<LayerId>,
    frame: (usize, Option<u64>),
    color: (Color, u8, Rgba8),
}

/// Returns the format of `layer`, or the document's color mode for a group or no layer.
fn layer_format(doc: &Document, layer: Option<LayerId>) -> PixelFormat {
    layer
        .and_then(|id| doc.layer(id))
        .and_then(|layer| layer.format())
        .unwrap_or(doc.color_mode())
}

/// Returns the topmost pixel layer in drawing order, looking into groups.
fn topmost_pixel_layer(doc: &Document) -> Option<LayerId> {
    // Lists run bottom to top, so the last pushed is the topmost.
    let mut stack: Vec<LayerId> = doc.roots().to_vec();
    while let Some(id) = stack.pop() {
        let Some(layer) = doc.layer(id) else {
            continue;
        };
        if layer.format().is_some() {
            return Some(id);
        }
        stack.extend_from_slice(layer.children());
    }
    None
}

/// Returns the indexed color a new editor starts with, see [`Editor::new`].
fn default_index(doc: &Document) -> u8 {
    let colors = doc.palette().colors().len();
    let transparent = doc.transparent_index();
    (0..=u8::MAX)
        .take(colors)
        .find(|&i| Some(i) != transparent)
        .unwrap_or(0)
}
