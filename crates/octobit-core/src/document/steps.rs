//! Steps, undo and redo, and the cropping of images written in a step.

use super::{Change, Content, Document, DocumentError, Layer, TouchedImages, change, position};
use crate::BufferError;
use crate::history::{self, Buffer, Edit, Mark};
use crate::image::Area;
use crate::memory;

/// Names one open step of a [`Document`], from [`Document::step_token`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StepToken(u64);

impl Document {
    /// Starts a step: changes until the matching [`end_step`](Self::end_step) are undone and
    /// redone together, for example the pixel writes of one stroke. Steps may nest; the
    /// outermost one counts. [`step`](Self::step) does the same for a closure and always
    /// ends the step.
    ///
    /// A step that is never ended swallows every later change into one undo step, so a
    /// tool that fails or is cancelled must still call `end_step`. Bindings that cannot
    /// pass a closure use this pair; [`is_step_open`](Self::is_step_open) tells whether a
    /// step was left open.
    ///
    /// While a step is open, a cel that a write grows may be larger than its pixels need,
    /// so that a long stroke does not copy its image for every pixel, and
    /// [`Layer::cel`](super::Layer::cel) reports that larger size. Ending the outermost
    /// step crops such cels to the size a write without a step gives them. Any edit other
    /// than a pixel write may crop them first, so an edit that fails inside a step may
    /// still have cropped them. Cropping changes no pixel and reports no
    /// [`Change`](super::Change), so read cel positions and sizes again after the step.
    pub fn begin_step(&mut self) {
        self.history.begin();
        self.save_touched();
    }

    /// Ends a step started with [`begin_step`](Self::begin_step). Without an open step it
    /// does nothing.
    pub fn end_step(&mut self) {
        if self.history.depth() > 0 {
            self.close_step();
        }
    }

    /// Takes back the edits of the innermost open step, ends it and returns what changed.
    /// Nothing is recorded for the step and redo keeps its steps. Without an open step it
    /// does nothing.
    ///
    /// This is [`step`](Self::step) failing, for a step that spans several calls: a tool
    /// cancels a stroke with it, or redraws a preview by cancelling the step of the last
    /// preview and beginning a new one. Ids handed out in the step are not handed out again.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::Buffer`] if an image that shrinks back cannot be allocated.
    /// Then nothing is taken back and the step stays open.
    ///
    /// ```
    /// use octobit_core::{Change, Document, PixelFormat, Place, Rect};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// let dot = Rect { x: 2, y: 2, width: 1, height: 1 };
    ///
    /// doc.begin_step();
    /// doc.write_rgba(ink, 0, dot, &[255, 0, 0, 255], None)?;
    /// let changes = doc.cancel_step()?;
    /// assert!(changes.contains(&Change::Pixels { layer: ink, frame: 0, rect: dot }));
    /// assert!(doc.layer(ink).and_then(|l| l.cel(0)).is_none());
    /// assert!(!doc.is_step_open());
    /// # Ok::<(), octobit_core::DocumentError>(())
    /// ```
    pub fn cancel_step(&mut self) -> Result<Vec<Change>, DocumentError> {
        let Some(mut edits) = self
            .history
            .start()
            .and_then(|mark| self.history.take_since(mark))
        else {
            return Ok(Vec::new());
        };
        if let Err(error) = self.prepare(&mut edits) {
            self.history.put_back(edits);
            return Err(error.into());
        }
        let (_, changes) = history::apply_step(edits, &mut self.model);
        let depth = self.history.depth();
        if let Some((_, touched)) = self.saved.pop_if(|(at, _)| *at == depth) {
            self.touched = touched;
        }
        self.close_step();
        Ok(change::merge(changes))
    }

    /// Returns whether a step is open.
    pub fn is_step_open(&self) -> bool {
        self.history.depth() > 0
    }

    /// Returns the token of the innermost open step, or `None` without an open step.
    ///
    /// Every step that begins gets a new token, also one that begins at the same depth
    /// after another step was ended, undone or cancelled. A tool that keeps its step open
    /// across several calls keeps the token from right after its
    /// [`begin_step`](Self::begin_step) and compares it on every call, so it notices when
    /// something else ended its step, for example [`undo`](Self::undo), or began one inside
    /// it. Tokens of two documents, a document and its clone included, say nothing about
    /// each other.
    ///
    /// ```
    /// use octobit_core::Document;
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// doc.begin_step();
    /// let token = doc.step_token();
    /// doc.undo()?;
    /// doc.begin_step();
    /// assert!(doc.step_token().is_some());
    /// assert_ne!(doc.step_token(), token);
    /// # Ok::<(), octobit_core::DocumentError>(())
    /// ```
    #[must_use]
    pub fn step_token(&self) -> Option<StepToken> {
        self.history.number().map(StepToken)
    }

    /// Runs `f` inside a step and ends the step afterwards, also if `f` fails or leaves
    /// steps open that it started.
    ///
    /// If `f` returns an error, the edits it made are undone before the step ends, and no
    /// step is recorded for them; the changes they reported should then be redrawn. Ids
    /// handed out to objects of those edits are not handed out again. Nothing is undone if
    /// `f` ended the step itself, with [`undo`](Self::undo), [`redo`](Self::redo),
    /// [`clear_history`](Self::clear_history) or an extra [`end_step`](Self::end_step),
    /// and should memory run out while undoing, the edits stay as part of the step.
    ///
    /// ```
    /// use octobit_core::{Document, DocumentError, PixelFormat, Place, Rect};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// let dot = |x| Rect { x, y: 0, width: 1, height: 1 };
    /// let red = [255, 0, 0, 255];
    ///
    /// // One undo step for the whole stroke.
    /// doc.step(|d| -> Result<(), DocumentError> {
    ///     for x in 0..4 {
    ///         d.write_rgba(ink, 0, dot(x), &red, None)?;
    ///     }
    ///     Ok(())
    /// })?;
    /// assert_eq!(doc.layer(ink).and_then(|l| l.cel(0)).map(|c| c.width()), Some(4));
    ///
    /// // A stroke that fails halfway leaves nothing behind.
    /// let failed = doc.step(|d| {
    ///     d.write_rgba(ink, 0, dot(6), &red, None)?;
    ///     d.write_rgba(ink, 0, dot(9), &red, None)
    /// });
    /// assert!(failed.is_err());
    /// assert_eq!(doc.layer(ink).and_then(|l| l.cel(0)).map(|c| c.width()), Some(4));
    /// # Ok::<(), DocumentError>(())
    /// ```
    pub fn step<T, E>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, E>) -> Result<T, E> {
        let depth = self.history.depth();
        let mark = self.history.mark();
        let touched = self.touched.clone();
        self.history.begin();
        self.save_touched();
        let result = f(self);
        if result.is_err() {
            self.roll_back(mark, touched);
        }
        while self.history.depth() > depth {
            self.close_step();
        }
        result
    }

    /// Undoes the edits recorded since `mark`, if its step is still open.
    fn roll_back(&mut self, mark: Mark, touched: TouchedImages) {
        let Some(mut edits) = self.history.take_since(mark) else {
            return;
        };
        if self.prepare(&mut edits).is_err() {
            self.history.put_back(edits);
            return;
        }
        history::apply_step(edits, &mut self.model);
        self.touched = touched;
    }

    /// Allocates what applying a step needs, as [`history::prepare`] does, and checks that its
    /// lists fit too.
    fn prepare(&self, step: &mut [Edit]) -> Result<(), BufferError> {
        history::prepare(step)?;
        self.check_room(step.len(), 8 * size_of::<Edit>())
            .inspect_err(|_| history::release(step))
    }

    /// Undoes the last step and returns what changed, or no changes if there is nothing to
    /// undo. An open step is ended first.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::Buffer`] if an image that grows back does not fit in
    /// memory. Then nothing is undone and the step stays, but an open step has been ended.
    pub fn undo(&mut self) -> Result<Vec<Change>, DocumentError> {
        self.end_all_steps();
        let Some(mut step) = self.history.pop_undo() else {
            return Ok(Vec::new());
        };
        if let Err(error) = self.prepare(&mut step) {
            self.history.unpop_undo(step);
            return Err(error.into());
        }
        let (redo, changes) = history::apply_step(step, &mut self.model);
        self.history.push_redo(redo);
        Ok(change::merge(changes))
    }

    /// Redoes the last undone step and returns what changed, or no changes if there is
    /// nothing to redo. Any new change clears what could be redone.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::Buffer`] if an image that grows does not fit in memory. Then
    /// nothing is redone and the step stays.
    pub fn redo(&mut self) -> Result<Vec<Change>, DocumentError> {
        self.end_all_steps();
        let Some(mut step) = self.history.pop_redo() else {
            return Ok(Vec::new());
        };
        if let Err(error) = self.prepare(&mut step) {
            self.history.push_redo(step);
            return Err(error.into());
        }
        let (undo, changes) = history::apply_step(step, &mut self.model);
        self.history.push_undo(undo);
        Ok(change::merge(changes))
    }

    /// Returns whether [`undo`](Self::undo) would change something.
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Returns whether [`redo`](Self::redo) would change something.
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Returns how many undo steps the document has recorded since it was created or read.
    /// Undo and redo do not count, and a step the history limit drops counts all the same.
    ///
    /// The count goes up by one for each new step, so a caller that keeps its own history
    /// next to the document's, as the editor facade does for selections, can tell whether
    /// an edit or a stroke made one. A step left open does not count until it ends.
    ///
    /// ```
    /// use octobit_core::{Document, PixelFormat, Place};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let before = doc.recorded_steps();
    /// let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// assert_eq!(doc.recorded_steps(), before + 1);
    ///
    /// // Renaming to the same name changes nothing and records nothing.
    /// doc.rename_layer(ink, "ink")?;
    /// doc.undo()?;
    /// assert_eq!(doc.recorded_steps(), before + 1);
    /// # Ok::<(), octobit_core::DocumentError>(())
    /// ```
    #[must_use]
    pub fn recorded_steps(&self) -> u64 {
        self.history.recorded()
    }

    /// Returns how many steps history keeps. The default is 50.
    pub fn history_limit(&self) -> usize {
        self.history.limit()
    }

    /// Sets how many steps history keeps and drops the oldest steps beyond it. 0 turns
    /// history off.
    pub fn set_history_limit(&mut self, limit: usize) {
        self.history.set_limit(limit);
    }

    /// Forgets every step, for example after loading a file. An open step ends.
    pub fn clear_history(&mut self) {
        self.settle();
        self.history.clear();
        self.saved.clear();
    }

    /// Ends one level of steps; the outermost one crops the images it wrote first.
    pub(super) fn close_step(&mut self) {
        if self.history.depth() == 1 {
            self.settle();
        }
        self.history.end();
        let depth = self.history.depth();
        while self.saved.pop_if(|(at, _)| *at > depth).is_some() {}
    }

    /// Ends every open step.
    fn end_all_steps(&mut self) {
        if self.history.depth() > 0 {
            self.settle();
            self.history.close();
        }
        self.saved.clear();
    }

    /// Keeps `touched` for the step that just began, so cancelling it can restore it.
    fn save_touched(&mut self) {
        self.saved
            .push((self.history.depth(), self.touched.clone()));
    }

    /// Applies an edit, adds what changed to `changes` and keeps its inverse in history.
    pub(super) fn record(&mut self, edit: Edit, changes: &mut Vec<Change>) {
        let inverse = edit.apply(&mut self.model, changes);
        if !matches!(inverse, Edit::Nothing) {
            self.history.record(inverse);
        }
    }

    /// Checks that the small lists and map nodes of an edit fit in memory: the changes, the
    /// step, and the cels, layers and frames that move, and besides them `count` items of
    /// `size` bytes. Call it after the pixels of the edit are allocated and before the document
    /// changes.
    pub(super) fn check_room(&self, count: usize, size: usize) -> Result<(), BufferError> {
        // The sizes take time to add up, and only WebAssembly checks them.
        if !cfg!(target_family = "wasm") {
            return Ok(());
        }
        let mut cels = 0;
        for layer in self.model.layers.values() {
            if let Content::Pixel(pixels) = &layer.content {
                cels += pixels.cels.len();
            }
        }
        memory::room(&[
            (count, size),
            (self.model.layers.len(), 3 * size_of::<Layer>()),
            (cels, 256),
            (self.model.durations.len(), 36),
            (self.history.growth(), size_of::<Edit>()),
        ])
        .map_err(|_| BufferError::TooLarge {
            width: self.model.width,
            height: self.model.height,
        })
    }

    /// Applies one edit as its own step and returns what changed. If memory runs out it
    /// changes nothing.
    #[cfg_attr(target_family = "wasm", inline(never))]
    pub(super) fn try_record_one(&mut self, edit: Edit) -> Result<Vec<Change>, DocumentError> {
        self.check_room(0, 0)?;
        Ok(self.record_one(edit))
    }

    /// Applies one edit as its own step and returns what changed.
    pub(super) fn record_one(&mut self, edit: Edit) -> Vec<Change> {
        let mut changes = Vec::new();
        self.record(edit, &mut changes);
        change::merge(changes)
    }

    /// Crops every image written in the open step to the area a write without a step gives
    /// it. Crops happen in place and change no pixel, so nothing is reported.
    pub(super) fn settle(&mut self) {
        let touched = std::mem::take(&mut self.touched);
        let mut ignored = Vec::new();
        for ((layer, image), written) in touched {
            let target = written.target();
            let Some(pixels) = self.model.pixels(layer) else {
                continue;
            };
            let Some(current) = pixels.images.get(&image) else {
                continue;
            };
            let own = current.area_at(0, 0);
            if target.is_empty() || target == own || !own.contains(target) {
                continue;
            }
            // Cels move toward where they were before the step grew them, so this holds
            // unless something moved them in between, which crops first.
            let fits = pixels.showing(image).all(|(_, cel)| {
                let at = Area::new(
                    i64::from(cel.x),
                    i64::from(cel.y),
                    target.width,
                    target.height,
                );
                position(at.offset(target.x, target.y)).is_ok()
            });
            if fits {
                let crop = Edit::Resize {
                    layer,
                    image,
                    area: target,
                    buffer: Buffer::Crop,
                };
                self.record(crop, &mut ignored);
            }
        }
    }
}
