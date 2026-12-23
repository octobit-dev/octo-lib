//! Steps, undo and redo, and the cropping of images written in a step.

use std::collections::BTreeMap;

use super::{Change, Document, DocumentError, LayerId, Touched, change, position};
use crate::ImageId;
use crate::history::{self, Buffer, Edit, Mark};
use crate::image::Area;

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
    }

    /// Ends a step started with [`begin_step`](Self::begin_step). Without an open step it
    /// does nothing.
    pub fn end_step(&mut self) {
        if self.history.depth() > 0 {
            self.close_step();
        }
    }

    /// Returns whether a step is open.
    pub fn is_step_open(&self) -> bool {
        self.history.depth() > 0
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
    fn roll_back(&mut self, mark: Mark, touched: BTreeMap<(LayerId, ImageId), Touched>) {
        let Some(mut edits) = self.history.take_since(mark) else {
            return;
        };
        if history::prepare(&mut edits).is_err() {
            self.history.put_back(edits);
            return;
        }
        history::apply_step(edits, &mut self.model);
        self.touched = touched;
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
        if let Err(error) = history::prepare(&mut step) {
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
        if let Err(error) = history::prepare(&mut step) {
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
    }

    /// Ends one level of steps; the outermost one crops the images it wrote first.
    pub(super) fn close_step(&mut self) {
        if self.history.depth() == 1 {
            self.settle();
        }
        self.history.end();
    }

    /// Ends every open step.
    fn end_all_steps(&mut self) {
        if self.history.depth() > 0 {
            self.settle();
            self.history.close();
        }
    }

    /// Applies an edit, adds what changed to `changes` and keeps its inverse in history.
    pub(super) fn record(&mut self, edit: Edit, changes: &mut Vec<Change>) {
        let inverse = edit.apply(&mut self.model, changes);
        if !matches!(inverse, Edit::Nothing) {
            self.history.record(inverse);
        }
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
