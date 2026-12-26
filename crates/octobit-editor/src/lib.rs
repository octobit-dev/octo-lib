//! The editor facade of octo-lib: one [`Editor`] that a UI shell drives with pointer
//! events and commands, without any editor logic of its own.
//!
//! The editor owns the [`Document`], the active layer and frame, the tool, the colors and
//! the selection. A shell forwards pointer events in canvas pixel coordinates, calls
//! commands such as [`undo`](Editor::undo) or [`select_all`](Editor::select_all), and
//! updates its screen from the returned [`Events`]: the rectangle to draw again, and flags
//! for the selection, history, tool, layer, frame and color. Nothing returns pixels; the
//! shell reads them from [`Editor::document`] with [`Document::composite`].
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
//! edits that the program makes then, for example a script that runs on a timer, and applies
//! them in order after the stroke ends, each as its own step. Commands that would end the
//! stroke's step or change the tool or the selection under it, such as undo, redo or
//! [`set_tool`](Editor::set_tool), fail with [`EditorError::StrokeInProgress`]; call
//! [`cancel`](Editor::cancel) first. A new color, layer or frame applies from the next
//! stroke.
//!
//! A pointer event that fails returns an error and no events, but the document may have
//! changed. The next pointer event that succeeds, or cancel, reports those changes too.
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
//! // A pencil stroke: one step, and the rectangle to draw again.
//! editor.set_color(Color::Rgba(Rgba8::opaque(255, 0, 0)))?;
//! let none = Modifiers::new();
//! editor.pointer_down((2, 2), none)?;
//! editor.pointer_move((6, 2), none)?;
//! let events = editor.pointer_up((6, 4), none)?;
//! let rect = events.redraw(editor.document(), editor.frame()).expect("a rectangle");
//! let _pixels = editor.document().composite(editor.frame(), rect)?;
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
#![cfg_attr(
    feature = "octo",
    doc = "
# Recording

[`Editor::start_recording`] keeps a history log for `.octo` files: every step, undo and redo,
with the tool that made it. [`Editor::save_log`] puts the log into the
[`Info`](octobit_core::octo::Info) before a save. Nothing is recorded unless a program asks,
and a problem with the log never stops the drawing: [`Events::log_trouble`] reports it, and
[`Editor::recording`] tells how the recording goes. The feature `octo`, on by default, turns
this on.

The log shows everything that was ever drawn, erased drafts included. To write one copy
without it, clone the info, set [`history`](octobit_core::octo::Info::history) of the clone to
`None` and write the file with the clone. To switch history off for good, call
[`Editor::stop_recording`] and set `history` to `None` in the info itself. During a recording
that alone does not help, because the next `save_log` puts the whole log back. Files that were
written before keep what they have."
)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod clear;
mod events;
#[cfg(feature = "octo")]
mod recording;
#[cfg(not(feature = "octo"))]
#[path = "no_recording.rs"]
mod recording;
mod saved;
mod tool;

use std::collections::VecDeque;
use std::fmt;

pub use octobit_core;
#[cfg(feature = "octo")]
use octobit_core::octo::OctoError;
use octobit_core::{
    BufferError, Change, Document, DocumentError, LayerId, PixelFormat, Place, Rect, Rgba8,
    Selection,
};
pub use octobit_tools;
pub use octobit_tools::{Color, Modifiers, Point};
use octobit_tools::{Context, Tool, ToolError, Update};

use clear::Clear;
pub use events::Events;
use events::Pending;
use recording::{EditorLog, Label};
#[cfg(feature = "octo")]
pub use recording::{LogTrouble, Recording};
use saved::Saved;
pub use tool::AnyTool;

/// An edit waiting for the stroke to end, with its id and what the log says about it.
type Queued = (
    u64,
    Label,
    Box<dyn FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync>,
);

/// A step of editor history: a document step, a selection to swap back, or both.
#[derive(Debug, Clone)]
struct Entry {
    /// Whether undo and redo of this entry undo and redo one document step.
    document: bool,
    restore: Restore,
}

/// What undo of a step puts back besides the document.
#[derive(Debug, Clone, Default)]
struct Restore {
    /// The selection to put back. Undo and redo swap it with the current one.
    selection: Option<Option<Saved>>,
    /// The active layer and frame to put back, kept when the step changed them: it removed
    /// the active layer or frame, or made a new layer active. Undo and redo swap them with
    /// the current ones, so undo returns to the layer and frame from before the step.
    active: Option<Active>,
    /// The indexed color to put back, kept when the palette of the step lost it, and
    /// [`Editor::color_sets`] of that time. Undo and redo swap it with the current one,
    /// unless a color was set since.
    index: Option<(u8, u64)>,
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
    /// The selection the shell was last told about in this stroke, so [`Events::selection`]
    /// is set only when it really changed. `None` is the one from before.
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
    /// Counts the calls of [`set_color`](Self::set_color) with an index.
    color_sets: u64,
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
    log: EditorLog,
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
            .field("recording", &self.log.is_on())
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
    /// A selection, the edit queue or the list of steps did not fit in memory.
    Buffer(BufferError),
    /// The command cannot run during a stroke. Finish the stroke with pointer up or take it
    /// back with [`Editor::cancel`] first.
    StrokeInProgress,
    /// Pointer down or [`Editor::clear`] came while there is no active layer.
    NoLayer,
    /// [`Editor::start_recording`] cannot start the history log: the end of the one it should
    /// go on with is broken, the document or a name is beyond the limits of the format, or
    /// memory ran out. Or [`Editor::edit_from`] got a tool name above 64 KiB. Trouble with a
    /// log that is being recorded is no error, see [`LogTrouble`].
    #[cfg(feature = "octo")]
    Log(OctoError),
    /// [`Editor::start_recording`] came while the editor records already.
    #[cfg(feature = "octo")]
    AlreadyRecording,
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tool(error) => write!(f, "{error}"),
            Self::Document(error) => write!(f, "{error}"),
            Self::Buffer(error) => write!(f, "{error}"),
            Self::StrokeInProgress => write!(f, "a stroke is in progress"),
            Self::NoLayer => write!(f, "there is no layer to draw on"),
            #[cfg(feature = "octo")]
            Self::Log(error) => write!(f, "{error}"),
            #[cfg(feature = "octo")]
            Self::AlreadyRecording => write!(f, "the editor records already"),
        }
    }
}

impl std::error::Error for EditorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Tool(error) => Some(error),
            Self::Document(error) => Some(error),
            Self::Buffer(error) => Some(error),
            #[cfg(feature = "octo")]
            Self::Log(error) => Some(error),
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

#[cfg(feature = "octo")]
impl From<OctoError> for EditorError {
    fn from(error: OctoError) -> Self {
        Self::Log(error)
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
        let layer = topmost_pixel_layer(&document, document.roots());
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
            color_sets: 0,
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
            log: EditorLog::OFF,
        }
    }

    /// Returns the document.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.document
    }

    /// Ends the session and returns the document with its history cleared, since the
    /// document alone cannot undo selection steps in the right order. A stroke in progress
    /// stays in it as drawn so far, and queued edits are dropped. A recording ends too, and its
    /// log is dropped; call `save_log` first to keep it.
    #[must_use]
    pub fn into_document(mut self) -> Document {
        self.document.clear_history();
        self.log.stop(&mut self.document, self.limit);
        self.document
    }

    /// Returns the active layer, which may be a group, or `None` without one.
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

    /// Returns the color for indexed layers, also while an RGBA layer is active. It is a
    /// color of the palette or the transparent index, so it can change when the palette
    /// does, see [`set_color`](Self::set_color).
    #[must_use]
    pub fn indexed_color(&self) -> u8 {
        self.index
    }

    /// Returns the color for RGBA layers, also while an indexed layer is active.
    #[must_use]
    pub fn rgba_color(&self) -> Rgba8 {
        self.rgba
    }

    /// Returns the tool, with its options.
    #[must_use]
    pub fn tool(&self) -> &AnyTool {
        &self.tool
    }

    /// Returns the selection, or `None` when nothing is selected and tools paint
    /// everywhere. An empty selection is always `None`. [`Selection::outline`] gives the
    /// border to draw around it.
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
            ed.log.prepare(&mut ed.document, ed.limit);
            ed.limit = limit;
            ed.document.set_history_limit(ed.log.limit(limit));
            ed.trim();
            Ok(())
        })
    }

    /// Starts a stroke of the tool at `point`, on the active layer and frame, with the
    /// color and inside the selection. A [`SelectTool`](octobit_tools::SelectTool) needs no
    /// layer, so it also selects in a document without any.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke, [`EditorError::NoLayer`]
    /// without an active layer for every other tool, [`EditorError::Tool`] when the tool
    /// refuses, for example a locked layer, and [`EditorError::Buffer`] when a selection
    /// tool cannot keep the selection from before. Then no stroke started.
    pub fn pointer_down(
        &mut self,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Events, EditorError> {
        self.idle()?;
        let layer = match (self.layer, &self.tool) {
            (Some(layer), _) => layer,
            // The tool does not look at the layer, and no layer ever has id 0.
            (None, AnyTool::Select(_)) => LayerId::new(0),
            (None, _) => return Err(EditorError::NoLayer),
        };
        let before = if self.tool.selects() {
            Some(saved::save(self.selection.as_ref())?)
        } else {
            None
        };
        self.track(|ed, events| {
            ed.log.prepare(&mut ed.document, ed.limit);
            ed.stroke = Some(Stroke {
                layer,
                frame: ed.frame,
                color: ed.color(),
                recorded: ed.document.recorded_steps(),
                before,
                shown: None,
            });
            let result = ed.forward(events, &mut |tool, ctx| {
                tool.pointer_down(ctx, point, modifiers)
            });
            if result.is_err() {
                // A tool that failed halfway gets the chance to take back what it began.
                if ed.tool.is_active() {
                    let _ = ed.forward(events, &mut |tool, ctx| tool.cancel(ctx));
                }
                // Nothing was queued yet, so ending the stroke here loses no edit.
                ed.end_stroke(events, None);
            }
            result
        })
    }

    /// Moves the pointer to `point`. Without a stroke it does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Tool`] when the tool's edit fails, and [`EditorError::Buffer`]
    /// when a list of the editor does not fit in memory. The stroke stays, and the queued
    /// edits wait for the call that ends it.
    pub fn pointer_move(
        &mut self,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Events, EditorError> {
        self.track(|ed, events| {
            ed.forward(events, &mut |tool, ctx| {
                tool.pointer_move(ctx, point, modifiers)
            })
        })
    }

    /// Moves the pointer to `point` and ends the stroke, which becomes one undo step, then
    /// applies the edits queued during the stroke. Without a stroke it does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Tool`] when the tool's edit fails, and [`EditorError::Buffer`]
    /// when a list of the editor does not fit in memory; the stroke stays and the queued
    /// edits wait. A later pointer event or cancel ends it.
    pub fn pointer_up(
        &mut self,
        point: Point,
        modifiers: Modifiers,
    ) -> Result<Events, EditorError> {
        self.track(|ed, events| {
            ed.forward(events, &mut |tool, ctx| {
                tool.pointer_up(ctx, point, modifiers)
            })
        })
    }

    /// Takes the stroke back and ends it, without a step, then applies the edits queued
    /// during the stroke. Without a stroke it does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Tool`] when the document cannot allocate what it needs to
    /// take the stroke back, and [`EditorError::Buffer`] when a list of the editor does not
    /// fit in memory; the stroke stays and the queued edits wait.
    pub fn cancel(&mut self) -> Result<Events, EditorError> {
        self.track(|ed, events| ed.forward(events, &mut |tool, ctx| tool.cancel(ctx)))
    }

    /// Takes back the last step of this editor's user: a stroke, an edit, a selection
    /// change, or both of a stroke that drew and selected.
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
    /// An index is a color of the palette or the transparent index, which erases. When an
    /// edit, undo or redo leaves the palette without the current index, as a shorter palette
    /// does, the last color of the palette that is not the transparent index takes its
    /// place. Going back over that step, with undo after an edit or redo after an undo,
    /// brings the old index back, unless one was set since, even the same one.
    ///
    /// [`Events::color`] is set when the color of either format changed.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Document`] with [`DocumentError::IndexOutOfPalette`] for an
    /// index outside the palette. The color stays as it was.
    pub fn set_color(&mut self, color: Color) -> Result<Events, EditorError> {
        let before = (self.index, self.rgba);
        match color {
            Color::Index(index) if !has_index(&self.document, index) => {
                let colors = self.document.palette().colors().len();
                return Err(DocumentError::IndexOutOfPalette { index, colors }.into());
            }
            Color::Index(index) => {
                self.index = index;
                self.color_sets = self.color_sets.wrapping_add(1);
            }
            Color::Rgba(rgba) => self.rgba = rgba,
        }
        Ok(Events {
            color: before != (self.index, self.rgba),
            ..Events::default()
        })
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
                let mut inverted = self.whole_canvas()?;
                inverted.subtract(selection)?;
                (!inverted.is_empty()).then_some(inverted)
            }
        };
        self.replace_selection(inverted)
    }

    /// Erases the selected pixels of the active layer in the active frame, or every pixel on
    /// the canvas without a selection, as one undo step: to the transparent index on an
    /// indexed layer and to `[0, 0, 0, 0]` on an RGBA layer, as the
    /// [`Eraser`](octobit_tools::Eraser) does. The selection stays.
    ///
    /// Pixels off the canvas are kept, and so is the cel when none of its pixels are left. A
    /// linked cel shares its pixels, so they go in every frame it is linked to, and the
    /// changes name each of them. Where the layer has no cel or the pixels are empty
    /// already, nothing changes and no step is recorded.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke, [`EditorError::NoLayer`]
    /// without an active layer, and [`EditorError::Document`] with
    /// [`DocumentError::NotPixelLayer`] for a group, [`DocumentError::Locked`],
    /// [`DocumentError::NoTransparentIndex`] for an indexed layer in a document without a
    /// transparent index, whether or not there is a pixel to erase, or
    /// [`DocumentError::Buffer`] if the pixels do not fit in memory. Then nothing changed.
    ///
    /// ```
    /// use octobit_editor::octobit_core::{Document, PixelFormat, Place, Rect};
    /// use octobit_editor::octobit_tools::{SelectShape, SelectTool, SelectionMode};
    /// use octobit_editor::{Editor, Modifiers};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// let row = Rect { x: 0, y: 0, width: 2, height: 1 };
    /// doc.write_rgba(ink, 0, row, &[255; 8], None)?;
    /// let mut editor = Editor::new(doc);
    ///
    /// // Only the selected pixel at (0, 0) goes.
    /// editor.set_tool(SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace))?;
    /// editor.pointer_down((0, 1), Modifiers::new())?;
    /// editor.pointer_up((0, 0), Modifiers::new())?;
    /// editor.clear()?;
    /// let pixels = editor.document().read_rgba(ink, 0, row)?;
    /// assert_eq!(pixels.as_bytes(), &[0, 0, 0, 0, 255, 255, 255, 255]);
    ///
    /// // Without a selection the whole canvas is cleared.
    /// editor.deselect()?;
    /// editor.clear()?;
    /// assert_eq!(editor.document().read_rgba(ink, 0, row)?.as_bytes(), &[0; 8]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn clear(&mut self) -> Result<Events, EditorError> {
        self.idle()?;
        let layer = self.layer.ok_or(EditorError::NoLayer)?;
        let selection = self.selection.as_ref();
        match Clear::new(&self.document, selection, layer, self.frame)? {
            Some(clear) => self.run(Label::tool("clear"), |doc| clear.write(doc)),
            None => Ok(Events::default()),
        }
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
        self.add(|doc| doc.add_layer(name, place, format))
    }

    /// Adds an empty group at `place` as one undo step and makes it the active layer, as
    /// [`add_layer`](Self::add_layer) does. Tools that draw need a pixel layer, so make one
    /// active with [`set_layer`](Self::set_layer) or add one with [`Place::Inside`] the
    /// group before the next stroke.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke and the errors of
    /// [`Document::add_group`].
    pub fn add_group(
        &mut self,
        name: &str,
        place: Place,
    ) -> Result<(LayerId, Events), EditorError> {
        self.add(|doc| doc.add_group(name, place))
    }

    /// Runs `add` as one undo step and makes the layer it returns the active one.
    fn add(
        &mut self,
        add: impl FnOnce(&mut Document) -> Result<LayerId, DocumentError>,
    ) -> Result<(LayerId, Events), EditorError> {
        self.idle()?;
        let mut added = None;
        let events = self.track(|ed, events| {
            ed.log.prepare(&mut ed.document, ed.limit);
            let (before, active) = (ed.document.recorded_steps(), ed.active());
            let id = add(&mut ed.document)?;
            ed.layer = Some(id);
            let steps = ed.document.recorded_steps().checked_sub(before);
            let restore = Restore {
                active: ed.moved(active),
                ..Restore::default()
            };
            ed.record(steps, restore, Label::SCRIPT);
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
    /// `edit` is an edit by this user or this program, such as removing a layer or a filter
    /// over the pixels, and [`undo`](Self::undo) takes it back like any other step. So it is
    /// not the way to apply the edits of another person who works on the same document:
    /// undo would take those back too.
    ///
    /// The closure returns every change the document reported, joined in order, or the
    /// shell will not redraw what is missing. [`Document::add_layer`],
    /// [`Document::add_group`] and [`Document::group_layers`] return an id; add a
    /// [`Change::Layers`] for them. It runs inside [`Document::step`]: if it fails, what it
    /// did is taken back. It must not undo, redo, end or cancel the step it runs in, clear
    /// history, change the history limit, or replace the document, which would put the
    /// editor's history out of step with it; use the editor's commands for that. If the
    /// document's step count goes down all the same, the editor clears both histories.
    ///
    /// During a stroke the edit waits in a queue, and the call returns no events. The call
    /// that ends the stroke applies the queue in order, each edit as its own step after the
    /// stroke's, and reports what the edits changed, and in [`Events::failed`] the ids and
    /// errors of those that failed. If memory runs out for the list of changes, the events
    /// report the canvas, frames, layers, palette and color mode as changed, so that all is
    /// redrawn.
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
        self.submit(Label::SCRIPT, edit)
    }

    /// Applies `edit` now or, during a stroke, after it, with this label in the log.
    fn submit(
        &mut self,
        label: Label,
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
            self.queue.push_back((id, label, Box::new(edit)));
            return Ok((id, Events::default()));
        }
        Ok((id, self.run(label, edit)?))
    }

    /// Applies `edit` at once as one undo step and returns what changed.
    fn run(
        &mut self,
        label: Label,
        edit: impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError>,
    ) -> Result<Events, EditorError> {
        self.track(|ed, events| {
            let changes = ed.apply(label, edit)?;
            events.changes = events::valid(&ed.document, changes);
            Ok(())
        })
    }

    /// Fails with [`EditorError::StrokeInProgress`] during a stroke.
    fn idle(&self) -> Result<(), EditorError> {
        match self.stroke {
            Some(_) => Err(EditorError::StrokeInProgress),
            None => Ok(()),
        }
    }

    /// Runs `f` and fills in the flags of what it changed. `f` reports changes that are
    /// already merged and fit the document: those of one tool event, or what
    /// [`events::valid`] and [`Pending::finish`] return.
    ///
    /// Fails before `f` runs if the lists of steps cannot grow, because a step that is done
    /// can no longer fail.
    fn track(
        &mut self,
        f: impl FnOnce(&mut Self, &mut Events) -> Result<(), EditorError>,
    ) -> Result<Events, EditorError> {
        let before = self.begin()?;
        let mut events = Events::default();
        let result = f(self, &mut events);
        self.finish(&before, events, result)
    }

    /// The part of [`track`](Self::track) before `f`. It is apart, as [`finish`](Self::finish)
    /// is, so that not every caller has a copy.
    fn begin(&mut self) -> Result<State, EditorError> {
        // A step beyond the limit goes in before the oldest one is dropped.
        let steps = self.queue.len().saturating_add(1).min(self.limit).max(1);
        let too_large = BufferError::TooLarge {
            width: u32::MAX,
            height: 1,
        };
        if self.undo.try_reserve(steps).is_err() || self.redo.try_reserve(1).is_err() {
            return Err(too_large.into());
        }
        Ok(self.state())
    }

    /// The part of [`track`](Self::track) after `f`.
    fn finish(
        &mut self,
        before: &State,
        mut events: Events,
        result: Result<(), EditorError>,
    ) -> Result<Events, EditorError> {
        // During a stroke only the tool writes, and it cannot remove a layer or a frame.
        if self.stroke.is_none() {
            self.fix_active();
        }
        result?;
        let after = self.state();
        events.history = before.version != after.version;
        events.layer = before.layer != after.layer;
        events.frame = before.frame != after.frame;
        events.active = events.frame.then_some(self.frame);
        events.color = before.color != after.color;
        #[cfg(feature = "octo")]
        {
            events.log_trouble = self.log.take_trouble();
        }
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
        f: &mut dyn FnMut(&mut dyn Tool, &mut Context<'_>) -> Result<Update, ToolError>,
    ) -> Result<(), EditorError> {
        let Some((layer, frame, color)) = self.stroke.as_ref().map(|s| (s.layer, s.frame, s.color))
        else {
            return Ok(());
        };
        // The event may end the stroke, and then nothing about the queue can fail.
        let mut pending = None;
        if !self.queue.is_empty() {
            let too_large = |_| BufferError::TooLarge {
                width: u32::MAX,
                height: 1,
            };
            pending = Some(Pending::new().map_err(too_large)?);
            let edits = self.queue.len();
            events.failed.try_reserve_exact(edits).map_err(too_large)?;
        }
        let mut ctx = Context::new(&mut self.document, layer, frame, color, &mut self.selection);
        let update = f(self.tool.as_tool(), &mut ctx)?;
        events.changes = update.changes;
        if update.selection {
            self.show_selection(events);
        }
        if !self.tool.is_active() {
            self.end_stroke(events, pending);
        }
        Ok(())
    }

    /// Sets [`Events::selection`] if the selection differs from the one the shell saw
    /// last in this stroke.
    fn show_selection(&mut self, events: &mut Events) {
        let stroke = self.stroke.as_mut();
        let Some((before, shown)) = stroke.and_then(|s| Some((s.before.as_ref()?, &mut s.shown)))
        else {
            events.selection = true;
            return;
        };
        match saved::save(self.selection.as_ref()) {
            Ok(now) if now == *shown.as_ref().unwrap_or(before) => {}
            Ok(now) => {
                *shown = Some(now);
                events.selection = true;
            }
            // Without a copy to compare with, assume it changed.
            Err(_) => events.selection = true,
        }
    }

    /// Records the step of the stroke that just ended and applies the queued edits, if there
    /// are any and with them `pending`.
    fn end_stroke(&mut self, events: &mut Events, pending: Option<Pending>) {
        let Some(stroke) = self.stroke.take() else {
            return;
        };
        let steps = self.document.recorded_steps().checked_sub(stroke.recorded);
        let selection = stroke.before.and_then(|before| {
            match saved::save(self.selection.as_ref()) {
                Ok(now) => {
                    if now != *stroke.shown.as_ref().unwrap_or(&before) {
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
        let restore = Restore {
            selection,
            ..Restore::default()
        };
        self.record(steps, restore, Label::tool(self.tool.id()));
        let Some(mut pending) = pending else {
            return;
        };
        // Each edit reports frames by their index right after it, and the edits behind it
        // may move them, so the changes wait with the keys of their frames.
        pending.add(&self.document, std::mem::take(&mut events.changes));
        while let Some((id, label, edit)) = self.queue.pop_front() {
            let before = self.document.recorded_steps();
            match self.apply(label, edit) {
                Ok(changes) => pending.add(&self.document, changes),
                Err(error) => {
                    events.failed.push((id, error));
                    // There was no memory to take the edit back.
                    if self.document.recorded_steps() != before {
                        pending.lose();
                    }
                }
            }
        }
        events.changes = pending.finish(&self.document);
    }

    /// Applies one edit as a document step and records it, with the active layer and frame
    /// and the indexed color from before if the edit changed them. Returns the changes the
    /// edit reported, as they are.
    fn apply(
        &mut self,
        label: Label,
        edit: impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError>,
    ) -> Result<Vec<Change>, DocumentError> {
        self.log.prepare(&mut self.document, self.limit);
        let (before, active, index) = (self.document.recorded_steps(), self.active(), self.index);
        let result = self.document.step(edit);
        self.fix_active();
        let steps = self.document.recorded_steps().checked_sub(before);
        let restore = Restore {
            selection: None,
            active: self.moved(active),
            index: self.replaced(index),
        };
        self.record(steps, restore, label);
        result
    }

    /// Records `steps` new document steps, the last one together with what else it changed,
    /// and puts them into the log with `label`. `None` means the document's count went down,
    /// which only a replaced document does; then both histories are cleared.
    fn record(&mut self, steps: Option<u64>, restore: Restore, label: Label) {
        let Some(steps) = steps else {
            self.reset_history();
            self.log.record(&mut self.document, label);
            return;
        };
        // A step that changed nothing in the document cannot have moved the active layer
        // or frame or changed the palette.
        if steps == 0 && restore.selection.is_none() {
            return;
        }
        // Steps beyond the limit would be trimmed right away.
        let limit = u64::try_from(self.limit).unwrap_or(u64::MAX);
        for _ in 0..steps.saturating_sub(1).min(limit) {
            self.push(Entry {
                document: true,
                restore: Restore::default(),
            });
        }
        self.push(Entry {
            document: steps > 0,
            restore,
        });
        if steps > 0 {
            self.log.record(&mut self.document, label);
        }
    }

    /// Clears the history of the editor and the document.
    fn reset_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.document.clear_history();
        let limit = self.log.limit(self.limit);
        self.document.set_history_limit(limit);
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
    /// The document has the same limit, or 1 for a limit of 0 while the editor records. It
    /// has at most as many steps as the editor has document entries, plus older ones the
    /// editor dropped first, so when the document drops a step the editor drops the entry of
    /// the same step.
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
        let swap = match &entry.restore.selection {
            Some(saved) => Some((
                saved::restore(saved.as_ref())?,
                saved::save(self.selection.as_ref())?,
            )),
            None => None,
        };
        let (target, current) = (entry.restore.active, self.active());
        if entry.document {
            self.log.prepare(&mut self.document, self.limit);
            let changes = if forward {
                self.document.redo()?
            } else {
                self.document.undo()?
            };
            events.changes = events::valid(&self.document, changes);
            self.log.record(&mut self.document, Label::Undo);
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
            entry.restore.selection = Some(now);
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
            entry.restore.active = Some(current);
        }
        let index = self.index;
        if let Some((target, sets)) = entry.restore.index
            && sets == self.color_sets
        {
            self.index = target;
        }
        self.fix_active();
        entry.restore.index = self.replaced(index);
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
            let restore = Restore {
                selection: Some(before),
                ..Restore::default()
            };
            ed.record(Some(0), restore, Label::SCRIPT);
            events.selection = true;
            Ok(())
        })
    }

    /// Makes another layer active if the active one is gone, follows the active frame to its
    /// new index, or to a neighbor if it is gone, and picks another indexed color if the
    /// palette lost the current one.
    fn fix_active(&mut self) {
        if self
            .layer
            .is_none_or(|id| self.document.layer(id).is_none())
        {
            self.layer = topmost_pixel_layer(&self.document, self.document.roots());
        }
        self.format = layer_format(&self.document, self.layer);
        if self.document.frame_key(self.frame) != self.frame_key {
            let count = self.document.frame_count();
            let found = self.find_frame(self.frame_key);
            self.frame = found.unwrap_or(self.frame.min(count.saturating_sub(1)));
            self.frame_key = self.document.frame_key(self.frame);
        }
        if !has_index(&self.document, self.index) {
            self.index = last_index(&self.document);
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

    /// Returns what puts the indexed color `before` back if it is no longer the current one.
    fn replaced(&self, before: u8) -> Option<(u8, u64)> {
        (self.index != before).then_some((before, self.color_sets))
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

/// Returns the topmost pixel layer of `list` in drawing order, looking into groups. It keeps no
/// list, which could be too long for the memory: layers are at most 32 levels deep.
fn topmost_pixel_layer(doc: &Document, list: &[LayerId]) -> Option<LayerId> {
    list.iter().rev().find_map(|&id| {
        let layer = doc.layer(id)?;
        if layer.format().is_some() {
            Some(id)
        } else {
            topmost_pixel_layer(doc, layer.children())
        }
    })
}

/// Returns whether `index` can be drawn with: a color of the palette or the transparent
/// index.
fn has_index(doc: &Document, index: u8) -> bool {
    usize::from(index) < doc.palette().colors().len() || Some(index) == doc.transparent_index()
}

/// Returns the last color of the palette that is not the transparent index, or 0.
fn last_index(doc: &Document) -> u8 {
    let colors = doc.palette().colors().len();
    let transparent = doc.transparent_index();
    (0..=u8::MAX)
        .take(colors)
        .rev()
        .find(|&i| Some(i) != transparent)
        .unwrap_or(0)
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
