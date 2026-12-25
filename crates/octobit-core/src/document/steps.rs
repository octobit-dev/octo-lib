//! Steps, undo and redo, and the cropping of images written in a step.

#[cfg(feature = "octo")]
use super::Model;
use super::change::Changes;
use super::{Change, Content, Document, DocumentError, Layer, LayerId, Touched, position};
use crate::history::{self, Buffer, Edit};
#[cfg(feature = "octo")]
use crate::history::{History, Step};
use crate::image::Area;
#[cfg(feature = "octo")]
use crate::memory::OutOfMemory;
use crate::memory::{self, Room};
use crate::{BufferError, ImageId};

/// Which edits [`Document::visit_last`] visits.
#[cfg(feature = "octo")]
#[derive(Debug, Clone, Copy)]
pub(crate) enum Last {
    /// Those of the newest undo step.
    Step,
    /// Those of the undo that was made last.
    Undo,
}

/// Undo and redo mirror each other: what one applies, the other takes back.
#[cfg(feature = "octo")]
impl Last {
    fn newest(self, history: &History) -> Option<&Step> {
        match self {
            Self::Step => history.last_undo(),
            Self::Undo => history.last_redo(),
        }
    }

    fn pop(self, history: &mut History) -> Option<Step> {
        match self {
            Self::Step => history.pop_undo(),
            Self::Undo => history.pop_redo(),
        }
    }

    /// Puts back a step from [`pop`](Self::pop).
    fn put_back(self, history: &mut History, step: Step) {
        match self {
            Self::Step => history.unpop_undo(step),
            Self::Undo => history.push_redo(step),
        }
    }

    /// Takes a step from the stack that a step goes to when it is taken back.
    fn pop_other(self, history: &mut History) -> Option<Step> {
        match self {
            Self::Step => history.pop_redo(),
            Self::Undo => history.pop_undo(),
        }
    }

    fn put_other(self, history: &mut History, step: Step) {
        match self {
            Self::Step => history.push_redo(step),
            Self::Undo => history.unpop_undo(step),
        }
    }
}

/// Looks at the edits of a step in [`Document::visit_last`].
#[cfg(feature = "octo")]
pub(crate) trait Visitor {
    /// Takes an edit about to be made on `m`.
    fn visit(&mut self, m: &Model, edit: &Edit) -> Result<(), OutOfMemory>;

    /// Frees everything taken so far, because memory ran out. No edit comes after this.
    fn give_up(&mut self);
}

/// Bytes of the images that left the document in a step.
#[cfg(feature = "octo")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Removed {
    /// When the step was made.
    pub(crate) made: u64,
    /// When it is taken back.
    pub(crate) taken_back: u64,
}

/// Bytes of one entry of [`TouchedImages`](super::TouchedImages).
const TOUCHED: usize = size_of::<((LayerId, ImageId), Touched)>();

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
    /// step was left open. Steps more than 8 levels deep need memory, and without it the
    /// program ends.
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
    /// does nothing. It needs no memory: the edits of the step reserved what it takes.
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
        if self.history.depth() == 0 {
            return Ok(Vec::new());
        }
        let mut changes = Changes::default();
        self.take_back(&mut changes)?;
        self.close_step();
        Ok(changes.into_vec())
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
    /// [`clear_history`](Self::clear_history) or an extra [`end_step`](Self::end_step) or
    /// [`cancel_step`](Self::cancel_step), and should memory run out while undoing, the edits
    /// stay as part of the step.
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
        self.history.begin();
        let number = self.history.number();
        let result = f(self);
        if result.is_err() {
            while self.history.depth() > depth + 1 {
                self.close_step();
            }
            if self.history.number() == number {
                // Without the memory for it, the edits stay.
                let _ = self.take_back(&mut Changes::ignored());
            }
        }
        while self.history.depth() > depth {
            self.close_step();
        }
        result
    }

    /// Takes back the edits of the innermost open step, which stays open. If memory runs out,
    /// nothing changes.
    fn take_back(&mut self, changes: &mut Changes) -> Result<(), BufferError> {
        history::prepare(self.history.innermost())?;
        let count = self.history.innermost().len();
        if let Err(error) = self.check_edits(count) {
            history::release(self.history.innermost());
            return Err(error);
        }
        while let Some(edit) = self.history.pop_edit() {
            edit.apply(&mut self.model, changes);
        }
        if let Some(touched) = self.history.take_touched() {
            self.touched = touched;
        }
        Ok(())
    }

    /// Allocates what undoing or redoing a step needs, as [`history::prepare`] does, with a
    /// place for the step on the other stack, and checks that its lists fit too.
    fn prepare_step(&mut self, step: &mut [Edit]) -> Result<(), BufferError> {
        self.history.reserve().map_err(|_| self.too_large())?;
        history::prepare(step)?;
        self.check_edits(step.len())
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
        if let Err(error) = self.prepare_step(&mut step.edits) {
            self.history.unpop_undo(step);
            return Err(error.into());
        }
        let changes = step.reverse(&mut self.model);
        self.history.push_redo(step);
        Ok(changes.into_vec())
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
        if let Err(error) = self.prepare_step(&mut step.edits) {
            self.history.push_redo(step);
            return Err(error.into());
        }
        let changes = step.reverse(&mut self.model);
        self.history.push_undo(step);
        Ok(changes.into_vec())
    }

    /// Shows `visitor` each edit of the newest undo step in the order they were made, or of
    /// the undo that was made last, with the model as it was right before that edit. To see
    /// those states it takes the edits back and makes them again. An open step is ended
    /// first. Returns `None` if there was no step.
    ///
    /// The document is the same afterwards, with the same undo and redo steps, also if memory
    /// runs out.
    #[cfg(feature = "octo")]
    pub(crate) fn visit_last(
        &mut self,
        last: Last,
        visitor: &mut dyn Visitor,
    ) -> Result<Option<Removed>, DocumentError> {
        self.end_all_steps();
        let bytes = |edits: &[Edit]| edits.iter().map(Edit::image_bytes).sum();
        let Some(made) = last.newest(&self.history).map(|step| bytes(&step.edits)) else {
            return Ok(None);
        };
        let after = self.small_parts(0, 0);
        self.step_back(last)?;
        // From here on the document must get back to where it was. The step holds the buffers
        // for that, and the visitor gives back what it took before the small parts do not fit.
        let Some(mut step) = last.pop_other(&mut self.history) else {
            return Ok(None);
        };
        let taken_back = bytes(&step.edits);
        // Added up once: a step can have many edits, and a document many layers and cels.
        let before = self.small_parts(step.edits.len(), 8 * size_of::<Edit>());
        let check = || memory::room(&before).and_then(|()| memory::room(&after));
        let mut ignored = Changes::ignored();
        let mut result = Ok(());
        for slot in step.edits.iter_mut().rev() {
            let edit = std::mem::replace(slot, Edit::Nothing);
            if result.is_ok() {
                let visited = visitor.visit(&self.model, &edit).and_then(|()| check());
                result = visited.map_err(|_| self.too_large());
                if result.is_err() {
                    visitor.give_up();
                }
            }
            *slot = edit.apply(&mut self.model, &mut ignored);
        }
        step.edits.reverse();
        last.put_back(&mut self.history, step);
        result?;
        Ok(Some(Removed { made, taken_back }))
    }

    /// Undoes the newest step, or redoes the undo that was made last, and keeps all pixels
    /// that [`step_forward`](Self::step_forward) needs. If memory runs out, nothing changes.
    #[cfg(feature = "octo")]
    pub(crate) fn step_back(&mut self, last: Last) -> Result<(), DocumentError> {
        self.history.reserve().map_err(|_| self.too_large())?;
        let Some(mut step) = last.pop(&mut self.history) else {
            return Ok(());
        };
        let taken_back = self
            .check_edits(step.edits.len())
            .and_then(|()| step.take_back(&mut self.model));
        match taken_back {
            Ok(()) => last.put_other(&mut self.history, step),
            Err(_) => last.put_back(&mut self.history, step),
        }
        Ok(taken_back?)
    }

    /// Takes a [`step_back`](Self::step_back) back. It cannot fail: the step has its pixels,
    /// and the caller drops the [`Room`] for its small parts right before.
    #[cfg(feature = "octo")]
    pub(crate) fn step_forward(&mut self, last: Last) {
        if let Some(mut step) = last.pop_other(&mut self.history) {
            step.reverse(&mut self.model);
            last.put_back(&mut self.history, step);
        }
    }

    /// Sets memory aside for the small parts of `count` edits.
    #[cfg(feature = "octo")]
    pub(crate) fn hold_edits(&self, count: usize) -> Result<Room, DocumentError> {
        Ok(self.hold_room(count, 8 * size_of::<Edit>())?)
    }

    /// Checks that the small parts of a step of `count` edits fit in memory.
    fn check_edits(&self, count: usize) -> Result<(), BufferError> {
        self.check_room(count, 8 * size_of::<Edit>())
    }

    /// Returns the error for lists that do not fit in memory.
    fn too_large(&self) -> BufferError {
        BufferError::TooLarge {
            width: self.model.width,
            height: self.model.height,
        }
    }

    /// Returns the history, for the recorder of a log.
    #[cfg(feature = "octo")]
    pub(crate) fn history(&self) -> &History {
        &self.history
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
    }

    /// Ends one level of steps; the outermost one crops the images it wrote first.
    pub(super) fn close_step(&mut self) {
        if self.history.depth() == 1 {
            self.settle();
        }
        self.history.end();
    }

    /// Starts a step for the edits of a write, unless one is open, and returns whether it did.
    /// The write changes `touched`, so cancelling an open step needs a copy, for which
    /// [`make_room`](Self::make_room) has checked the memory.
    pub(super) fn begin_write(&mut self) -> bool {
        self.history.save_touched(|| self.touched.clone());
        let own = self.history.depth() == 0;
        if own {
            self.history.begin();
        }
        own
    }

    /// Ends the step of [`begin_write`](Self::begin_write).
    pub(super) fn end_write(&mut self, own: bool) {
        if own {
            self.close_step();
        }
    }

    /// Ends every open step.
    fn end_all_steps(&mut self) {
        if self.history.depth() > 0 {
            self.settle();
            self.history.close();
        }
    }

    /// Applies an edit, adds what changed to `changes` and keeps its inverse in history.
    pub(super) fn record(&mut self, edit: Edit, changes: &mut Changes) {
        let inverse = edit.apply(&mut self.model, changes);
        if !matches!(inverse, Edit::Nothing) {
            self.history.record(inverse);
        }
    }

    /// Makes room to record `edits` edits, so that neither they nor the end of the step can run
    /// out of memory, and checks the small parts with [`check_room`](Self::check_room).
    pub(super) fn make_room(
        &mut self,
        edits: usize,
        count: usize,
        size: usize,
    ) -> Result<(), BufferError> {
        // A write touches at most one more image.
        self.history
            .reserve_edits(edits, self.touched.len() + 1)
            .map_err(|_| self.too_large())?;
        self.check_room(count, size)
    }

    /// Checks that the small lists and map nodes of an edit fit in memory: the changes, and the
    /// cels, layers and frames that move, and besides them `count` items of `size` bytes. Call
    /// it after the pixels of the edit are allocated and before the document changes.
    pub(crate) fn check_room(&self, count: usize, size: usize) -> Result<(), BufferError> {
        self.hold_room(count, size).map(drop)
    }

    /// Sets the memory aside that [`check_room`](Self::check_room) checks.
    fn hold_room(&self, count: usize, size: usize) -> Result<Room, BufferError> {
        memory::hold(&self.small_parts(count, size)).map_err(|_| self.too_large())
    }

    /// Returns the small parts of an edit, and of `count` items of `size` bytes: how many
    /// there are of each kind, and their size.
    fn small_parts(&self, count: usize, size: usize) -> [(usize, usize); 5] {
        // They take time to add up, and only WebAssembly checks them.
        if !cfg!(target_family = "wasm") {
            return Default::default();
        }
        let mut cels = 0;
        for layer in self.model.layers.values() {
            if let Content::Pixel(pixels) = &layer.content {
                cels += pixels.cels.len();
            }
        }
        [
            (count, size),
            (self.model.layers.len(), 3 * size_of::<Layer>()),
            (cels, 256),
            (self.model.durations.len(), 36),
            // A copy of the map and a new node.
            (self.touched.len(), 4 * TOUCHED),
        ]
    }

    /// Applies one edit as its own step and returns what changed. If memory runs out it
    /// changes nothing.
    #[cfg_attr(target_family = "wasm", inline(never))]
    pub(super) fn try_record_one(&mut self, edit: Edit) -> Result<Vec<Change>, DocumentError> {
        self.make_room(1, 0, 0)?;
        Ok(self.record_one(edit))
    }

    /// Applies one edit as its own step and returns what changed.
    pub(super) fn record_one(&mut self, edit: Edit) -> Vec<Change> {
        let mut changes = Changes::default();
        self.record(edit, &mut changes);
        changes.into_vec()
    }

    /// Crops every image written in the open step to the area a write without a step gives
    /// it. Crops happen in place and change no pixel, so nothing is reported. It cannot
    /// fail and allocates nothing: [`make_room`](Self::make_room) reserved the edits.
    pub(super) fn settle(&mut self) {
        if self.touched.is_empty() {
            return;
        }
        let touched = std::mem::take(&mut self.touched);
        let mut ignored = Changes::ignored();
        for (&(layer, image), &written) in &touched {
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
        self.history.save_touched(|| touched);
    }
}
