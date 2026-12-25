//! Undo and redo.
//!
//! Every change to a [`Document`](crate::Document) is made by applying an [`Edit`]. Applying
//! an edit returns its inverse, which history stores: pixel edits keep the bytes of the
//! changed rectangle that the document no longer holds, image resizes keep only the old
//! size, and structural edits keep a command and the data needed to reverse it, such as a
//! removed subtree or the image of a removed cel. Undo applies the inverses of a step in
//! reverse order and keeps their inverses for redo.
//!
//! Applying an edit never fails and never allocates pixels. An image that grows needs a
//! larger buffer, so [`prepare`] allocates every such buffer of a step first, and a step
//! that does not fit in memory is not applied at all.

use std::collections::VecDeque;

use crate::document::{CelData, Change, Content, Layer, LayerId, Model, Pixels, Props};
use crate::image::Area;
use crate::{BufferError, Image, ImageId, Palette, PixelFormat, Rect};

/// Number of steps history keeps unless the caller sets another limit, as in Studio.
pub(crate) const DEFAULT_LIMIT: usize = 50;

/// A cel with the image it brings into a layer, if the layer does not have it yet.
pub(crate) type CelWithImage = (LayerId, CelData, Option<(ImageId, Image)>);

/// Where a [`Edit::Resize`] puts the resized pixels.
#[derive(Debug, Clone)]
pub(crate) enum Buffer {
    /// `area` lies inside the image, which shrinks in place.
    Crop,
    /// A buffer of the size of `area`, which the edit clears and fills.
    Blank(Image),
    /// A buffer of this format is needed. [`prepare`] allocates it.
    Missing(PixelFormat),
}

/// One reversible change of the document model.
#[derive(Debug, Clone)]
pub(crate) enum Edit {
    /// Changes nothing. The inverse of an edit that found nothing to change.
    Nothing,
    /// Swaps `bytes` with the pixels of `rect` in one image, so in every cel that shows it.
    Pixels {
        layer: LayerId,
        image: ImageId,
        rect: Rect,
        bytes: Vec<u8>,
    },
    /// Swaps `bytes` with the pixels of `runs`, rectangles one row high, in one image. The
    /// bytes of each run follow those of the run before.
    Runs {
        layer: LayerId,
        image: ImageId,
        runs: Vec<Rect>,
        bytes: Vec<u8>,
    },
    /// Replaces an image with its pixels inside `area`, in the image's own coordinates, and
    /// moves every cel that shows it by the top left corner of `area`. Pixels outside the
    /// old image are empty; pixels outside `area` are dropped and must be empty.
    Resize {
        layer: LayerId,
        image: ImageId,
        area: Area,
        buffer: Buffer,
    },
    /// Puts `cel` into the slot of a frame and adds `image` to the layer. An image that no
    /// cel shows any more leaves the layer.
    SetCel {
        layer: LayerId,
        frame: usize,
        cel: Option<CelData>,
        image: Option<(ImageId, Image)>,
    },
    /// Swaps the properties of a layer.
    Props { layer: LayerId, props: Props },
    /// Inserts a detached subtree, its root first, into a parent's list at `index`.
    Attach {
        parent: Option<LayerId>,
        index: usize,
        nodes: Vec<Layer>,
    },
    /// Removes a layer and its subtree.
    Detach { layer: LayerId },
    /// Moves a layer to `index` in the list of `parent`, counted without the layer itself.
    Move {
        layer: LayerId,
        parent: Option<LayerId>,
        index: usize,
    },
    /// Inserts a frame with no cels, then puts `cels` into it. The frame gets `key`, the
    /// key it had before it was removed, or a new key for `None`.
    InsertFrame {
        index: usize,
        duration: u32,
        cels: Vec<CelWithImage>,
        key: Option<u64>,
    },
    /// Removes a frame and its cels.
    RemoveFrame { index: usize },
    /// Moves a frame and its cels from one index to another.
    MoveFrame { from: usize, to: usize },
    /// Swaps the duration of a frame.
    Duration { frame: usize, duration: u32 },
    /// Swaps the canvas size and moves every cel by (`dx`, `dy`).
    Canvas {
        width: u32,
        height: u32,
        dx: i64,
        dy: i64,
    },
    /// Swaps the palette.
    Palette { palette: Palette },
    /// Swaps the transparent index.
    Transparent { index: Option<u8> },
    /// Swaps the color mode.
    ColorMode { format: PixelFormat },
}

impl Edit {
    /// Applies the edit, adds what changed to `changes` and returns the inverse.
    ///
    /// History is linear, so the model always has the state the edit was made for, and the
    /// lookups below always succeed. Should one fail anyway, the edit changes nothing.
    pub(crate) fn apply(self, m: &mut Model, changes: &mut Vec<Change>) -> Edit {
        let canvas = m.canvas();
        match self {
            Edit::Nothing => Edit::Nothing,
            Edit::Pixels {
                layer,
                image,
                rect,
                mut bytes,
            } => {
                let Some(pixels) = m.pixels_mut(layer) else {
                    return Edit::Nothing;
                };
                if let Some(target) = pixels.images.get_mut(&image) {
                    swap_rect(target, rect, &mut bytes);
                }
                // A frame whose changed pixels lie off the canvas still reports its cel, so a
                // change is never silent.
                for (frame, cel) in pixels.showing(image) {
                    let shown = Area::from_rect(rect)
                        .offset(i64::from(cel.x), i64::from(cel.y))
                        .intersect(canvas);
                    changes.push(match shown.to_rect() {
                        Some(rect) => Change::Pixels { layer, frame, rect },
                        None => Change::Cel { layer, frame },
                    });
                }
                Edit::Pixels {
                    layer,
                    image,
                    rect,
                    bytes,
                }
            }
            Edit::Runs {
                layer,
                image,
                runs,
                mut bytes,
            } => {
                let Some(pixels) = m.pixels_mut(layer) else {
                    return Edit::Nothing;
                };
                let mut bounds = Area::new(0, 0, 0, 0);
                if let Some(target) = pixels.images.get_mut(&image) {
                    let bpp = target.format().bytes_per_pixel();
                    let mut rest = bytes.as_mut_slice();
                    for &run in &runs {
                        let len = run.width as usize * bpp;
                        let Some((patch, tail)) = rest.split_at_mut_checked(len) else {
                            break;
                        };
                        swap_rect(target, run, patch);
                        bounds = bounds.union(Area::from_rect(run));
                        rest = tail;
                    }
                }
                for (frame, cel) in pixels.showing(image) {
                    let shown = bounds
                        .offset(i64::from(cel.x), i64::from(cel.y))
                        .intersect(canvas);
                    changes.push(match shown.to_rect() {
                        Some(rect) => Change::Pixels { layer, frame, rect },
                        None => Change::Cel { layer, frame },
                    });
                }
                Edit::Runs {
                    layer,
                    image,
                    runs,
                    bytes,
                }
            }
            Edit::Resize {
                layer,
                image,
                area,
                buffer,
            } => {
                let empty = m.empty_byte();
                // Without a transparent index, the pixels a resize adds or removes are seen.
                let visible = m.transparent.is_none();
                let Some(pixels) = m.pixels_mut(layer) else {
                    return Edit::Nothing;
                };
                let Some(old) = pixels.images.get_mut(&image) else {
                    return Edit::Nothing;
                };
                let format = old.format();
                let visible = visible && format == PixelFormat::Indexed;
                let old_size = old.area_at(0, 0);
                let previous = old_size.offset(-area.x, -area.y);
                match buffer {
                    Buffer::Crop => {
                        if !old.crop(area) {
                            return Edit::Nothing;
                        }
                    }
                    Buffer::Blank(mut new) => {
                        new.clear(empty);
                        new.paste(old, area);
                        *old = new;
                    }
                    Buffer::Missing(_) => return Edit::Nothing,
                }
                for (frame, cel) in pixels.cels.iter_mut() {
                    if cel.image == image {
                        let (x, y) = (i64::from(cel.x), i64::from(cel.y));
                        cel.x = shift(cel.x, area.x);
                        cel.y = shift(cel.y, area.y);
                        changes.push(Change::Cel { layer, frame });
                        let seen = old_size.union(area).offset(x, y).intersect(canvas);
                        if let Some(rect) = seen.to_rect().filter(|_| visible) {
                            changes.push(Change::Pixels { layer, frame, rect });
                        }
                    }
                }
                let size = Area::new(0, 0, area.width, area.height);
                Edit::Resize {
                    layer,
                    image,
                    area: previous,
                    buffer: if size.contains(previous) {
                        Buffer::Crop
                    } else {
                        Buffer::Missing(format)
                    },
                }
            }
            Edit::SetCel {
                layer,
                frame,
                cel,
                image,
            } => {
                if frame >= m.durations.len() {
                    return Edit::Nothing;
                }
                let Some(pixels) = m.pixels_mut(layer) else {
                    return Edit::Nothing;
                };
                let old = pixels.cels.get(frame);
                let old_area = old.map(|c| pixels.area(c));
                if let Some((id, image)) = image {
                    pixels.images.insert(id, image);
                }
                pixels.cels.set(frame, cel);
                let removed = old.and_then(|old| take_unshown(pixels, old.image));
                let new_area = cel.map(|c| pixels.area(c));
                changes.push(Change::Cel { layer, frame });
                // Clipped first, so a cel that moves between two places off the canvas
                // reports nothing to redraw.
                let clip = |area: Option<Area>| {
                    area.map_or(Area::new(0, 0, 0, 0), |a| a.intersect(canvas))
                };
                let area = clip(old_area).union(clip(new_area));
                if let Some(rect) = area.to_rect() {
                    changes.push(Change::Pixels { layer, frame, rect });
                }
                Edit::SetCel {
                    layer,
                    frame,
                    cel: old,
                    image: removed,
                }
            }
            Edit::Props { layer, mut props } => {
                if let Some(node) = m.layers.get_mut(&layer) {
                    std::mem::swap(&mut node.props, &mut props);
                }
                changes.push(Change::Layer(layer));
                Edit::Props { layer, props }
            }
            Edit::Attach {
                parent,
                index,
                nodes,
            } => {
                let root = nodes.first().map(|node| node.id);
                m.attach(parent, index, nodes);
                changes.push(Change::Layers);
                match root {
                    Some(layer) => Edit::Detach { layer },
                    None => Edit::Nothing,
                }
            }
            Edit::Detach { layer } => {
                changes.push(Change::Layers);
                match m.detach(layer) {
                    Some((parent, index, nodes)) => Edit::Attach {
                        parent,
                        index,
                        nodes,
                    },
                    None => Edit::Nothing,
                }
            }
            Edit::Move {
                layer,
                parent,
                index,
            } => {
                changes.push(Change::Layers);
                match m.relocate(layer, parent, index) {
                    Some((parent, index)) => Edit::Move {
                        layer,
                        parent,
                        index,
                    },
                    None => Edit::Nothing,
                }
            }
            Edit::InsertFrame {
                index,
                duration,
                cels,
                key,
            } => {
                let index = index.min(m.durations.len());
                m.durations.insert(index, duration);
                m.frame_keys.insert(index, key);
                for node in m.layers.values_mut() {
                    if let Content::Pixel(pixels) = &mut node.content {
                        pixels.cels.insert_frame(index);
                    }
                }
                for (layer, cel, image) in cels {
                    let Some(pixels) = m.pixels_mut(layer) else {
                        continue;
                    };
                    pixels.cels.set(index, Some(cel));
                    if let Some((id, image)) = image {
                        pixels.images.insert(id, image);
                    }
                }
                changes.push(Change::Frames);
                Edit::RemoveFrame { index }
            }
            Edit::RemoveFrame { index } => {
                if index >= m.durations.len() {
                    return Edit::Nothing;
                }
                let duration = m.durations.remove(index);
                let key = m.frame_keys.remove(index);
                let mut cels = Vec::new();
                for (&id, node) in &mut m.layers {
                    let Content::Pixel(pixels) = &mut node.content else {
                        continue;
                    };
                    if let Some(cel) = pixels.cels.remove_frame(index) {
                        let image = take_unshown(pixels, cel.image);
                        cels.push((id, cel, image));
                    }
                }
                changes.push(Change::Frames);
                Edit::InsertFrame {
                    index,
                    duration,
                    cels,
                    key,
                }
            }
            Edit::MoveFrame { from, to } => {
                let frames = m.durations.len();
                if from < frames && to < frames {
                    move_item(&mut m.durations, from, to);
                    m.frame_keys.move_frame(from, to);
                    for node in m.layers.values_mut() {
                        if let Content::Pixel(pixels) = &mut node.content {
                            pixels.cels.move_frame(from, to);
                        }
                    }
                }
                changes.push(Change::Frames);
                Edit::MoveFrame { from: to, to: from }
            }
            Edit::Duration {
                frame,
                mut duration,
            } => {
                if let Some(current) = m.durations.get_mut(frame) {
                    std::mem::swap(current, &mut duration);
                }
                changes.push(Change::Frames);
                Edit::Duration { frame, duration }
            }
            Edit::Canvas {
                mut width,
                mut height,
                dx,
                dy,
            } => {
                std::mem::swap(&mut m.width, &mut width);
                std::mem::swap(&mut m.height, &mut height);
                for node in m.layers.values_mut() {
                    if let Content::Pixel(pixels) = &mut node.content {
                        for (_, cel) in pixels.cels.iter_mut() {
                            cel.x = shift(cel.x, dx);
                            cel.y = shift(cel.y, dy);
                        }
                    }
                }
                changes.push(Change::Canvas);
                Edit::Canvas {
                    width,
                    height,
                    dx: -dx,
                    dy: -dy,
                }
            }
            Edit::Palette { mut palette } => {
                std::mem::swap(&mut m.palette, &mut palette);
                changes.push(Change::Palette);
                Edit::Palette { palette }
            }
            Edit::Transparent { mut index } => {
                std::mem::swap(&mut m.transparent, &mut index);
                changes.push(Change::Palette);
                Edit::Transparent { index }
            }
            Edit::ColorMode { mut format } => {
                std::mem::swap(&mut m.color_mode, &mut format);
                changes.push(Change::ColorMode);
                Edit::ColorMode { format }
            }
        }
    }
}

/// Removes an image from a layer if no cel shows it any more, and returns it.
fn take_unshown(pixels: &mut Pixels, image: ImageId) -> Option<(ImageId, Image)> {
    if pixels.showing(image).next().is_some() {
        return None;
    }
    pixels.images.remove(&image).map(|removed| (image, removed))
}

/// Moves a cel coordinate. Documents check positions before they record an edit, so the
/// result fits; should it not, the coordinate stays.
fn shift(value: i32, by: i64) -> i32 {
    i32::try_from(i64::from(value) + by).unwrap_or(value)
}

/// Swaps the pixels of `rect` in `image` with `bytes`, which hold the rectangle row by row.
fn swap_rect(image: &mut Image, rect: Rect, bytes: &mut [u8]) {
    let bpp = image.format().bytes_per_pixel();
    let stride = image.width() as usize * bpp;
    let start = rect.x as usize * bpp;
    let len = rect.width as usize * bpp;
    if len == 0 {
        return;
    }
    let pixels = image.bytes_mut();
    for (row, patch) in bytes.chunks_exact_mut(len).enumerate() {
        let offset = (rect.y as usize + row) * stride + start;
        if let Some(target) = pixels.get_mut(offset..offset + len) {
            target.swap_with_slice(patch);
        }
    }
}

fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) {
    if from < items.len() && to < items.len() {
        let item = items.remove(from);
        items.insert(to, item);
    }
}

/// Undo and redo stacks of steps. A step is a list of inverse edits, applied last to first.
#[derive(Debug, Clone)]
pub(crate) struct History {
    undo: VecDeque<Vec<Edit>>,
    redo: Vec<Vec<Edit>>,
    open: Vec<Edit>,
    depth: usize,
    /// The length of `open` when each nested step began, innermost last. The outermost step
    /// begins at 0 and is not listed.
    starts: Vec<usize>,
    /// The number of each open step, innermost last. Steps are numbered as they begin.
    numbers: Vec<u64>,
    /// How many steps have begun.
    begun: u64,
    limit: usize,
    /// How often an open step was closed, so a [`Mark`] can tell that its step is gone.
    closed: u64,
    /// How many steps were recorded, trimmed ones included.
    recorded: u64,
}

/// A position in the open step, to roll back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mark {
    closed: u64,
    len: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            open: Vec::new(),
            depth: 0,
            starts: Vec::new(),
            numbers: Vec::new(),
            begun: 0,
            limit: DEFAULT_LIMIT,
            closed: 0,
            recorded: 0,
        }
    }
}

impl History {
    /// Starts a step, or a nested one inside an open step.
    pub(crate) fn begin(&mut self) {
        if self.depth > 0 {
            self.starts.push(self.open.len());
        }
        self.depth = self.depth.saturating_add(1);
        // 2^64 steps never begin, so numbers do not repeat.
        self.begun = self.begun.wrapping_add(1);
        self.numbers.push(self.begun);
    }

    /// Ends a step. When the outermost step ends, its edits become one undo step.
    pub(crate) fn end(&mut self) {
        match self.depth {
            0 => {}
            1 => self.close(),
            _ => {
                self.depth -= 1;
                self.starts.pop();
                self.numbers.pop();
            }
        }
    }

    /// Returns how many steps are open, nested ones included.
    pub(crate) fn depth(&self) -> usize {
        self.depth
    }

    /// Returns the number of the innermost open step, or `None` without an open step.
    pub(crate) fn number(&self) -> Option<u64> {
        self.numbers.last().copied()
    }

    /// Returns the current position in the open step.
    pub(crate) fn mark(&self) -> Mark {
        Mark {
            closed: self.closed,
            len: self.open.len(),
        }
    }

    /// Returns where the innermost open step began, or `None` without an open step.
    pub(crate) fn start(&self) -> Option<Mark> {
        (self.depth > 0).then(|| Mark {
            closed: self.closed,
            len: self.starts.last().copied().unwrap_or(0),
        })
    }

    /// Takes the edits recorded since `mark`, oldest first, or `None` if the step of `mark`
    /// has been closed since.
    pub(crate) fn take_since(&mut self, mark: Mark) -> Option<Vec<Edit>> {
        if mark.closed != self.closed || mark.len > self.open.len() {
            return None;
        }
        Some(self.open.split_off(mark.len))
    }

    /// Puts back edits from [`take_since`](Self::take_since).
    pub(crate) fn put_back(&mut self, edits: Vec<Edit>) {
        self.open.extend(edits);
    }

    /// Ends every open step.
    pub(crate) fn close(&mut self) {
        self.depth = 0;
        self.starts.clear();
        self.numbers.clear();
        self.closed += 1;
        if self.open.is_empty() {
            return;
        }
        let step = std::mem::take(&mut self.open);
        self.undo.push_back(step);
        self.redo.clear();
        // 2^64 steps are never recorded, so the count does not repeat.
        self.recorded = self.recorded.wrapping_add(1);
        self.trim();
    }

    /// Returns how many steps were recorded so far, trimmed ones included.
    pub(crate) fn recorded(&self) -> u64 {
        self.recorded
    }

    /// Stores the inverse of an applied edit in the open step, or as its own step.
    pub(crate) fn record(&mut self, inverse: Edit) {
        self.open.push(inverse);
        if self.depth == 0 {
            self.close();
        }
    }

    pub(crate) fn pop_undo(&mut self) -> Option<Vec<Edit>> {
        self.close();
        self.undo.pop_back()
    }

    /// Puts back a step from [`pop_undo`](Self::pop_undo) that could not be applied.
    pub(crate) fn unpop_undo(&mut self, step: Vec<Edit>) {
        self.undo.push_back(step);
    }

    pub(crate) fn push_redo(&mut self, step: Vec<Edit>) {
        self.redo.push(step);
    }

    pub(crate) fn pop_redo(&mut self) -> Option<Vec<Edit>> {
        self.close();
        self.redo.pop()
    }

    /// Stores a step that redo applied. Unlike a new step, it keeps the redo stack.
    pub(crate) fn push_undo(&mut self, step: Vec<Edit>) {
        self.undo.push_back(step);
        self.trim();
    }

    /// Returns how many edits the open step makes room for when it takes a few more.
    pub(crate) fn growth(&self) -> usize {
        if self.open.capacity() - self.open.len() > 4 {
            return 0;
        }
        self.open.capacity() * 2
    }

    /// Returns whether [`pop_undo`](Self::pop_undo) returns a step. Closing an open step
    /// keeps it only if the limit is above 0.
    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty() || (!self.open.is_empty() && self.limit > 0)
    }

    /// Returns whether [`pop_redo`](Self::pop_redo) returns a step. Closing an open step
    /// with edits clears the redo stack.
    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty() && self.open.is_empty()
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    /// Returns the number of closed steps that undo can take back.
    #[cfg(test)]
    pub(crate) fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        self.trim();
    }

    /// Forgets every step. An open step ends, so its marks no longer roll anything back.
    pub(crate) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open.clear();
        self.depth = 0;
        self.starts.clear();
        self.numbers.clear();
        self.closed += 1;
    }

    fn trim(&mut self) {
        while self.undo.len() > self.limit {
            self.undo.pop_front();
        }
    }
}

/// Allocates the buffers that the resizes of a step need, so applying it cannot run out of
/// memory halfway. On failure the step is as before.
pub(crate) fn prepare(step: &mut [Edit]) -> Result<(), BufferError> {
    for i in 0..step.len() {
        let Some(Edit::Resize { area, buffer, .. }) = step.get_mut(i) else {
            continue;
        };
        let Buffer::Missing(format) = *buffer else {
            continue;
        };
        match area
            .size()
            .and_then(|(w, h)| Image::filled(format, w, h, 0))
        {
            Ok(image) => *buffer = Buffer::Blank(image),
            Err(error) => {
                release(step.get_mut(..i).unwrap_or_default());
                return Err(error);
            }
        }
    }
    Ok(())
}

/// Frees the buffers [`prepare`] allocated.
pub(crate) fn release(step: &mut [Edit]) {
    for edit in step {
        if let Edit::Resize { buffer, .. } = edit
            && let Buffer::Blank(image) = buffer
        {
            *buffer = Buffer::Missing(image.format());
        }
    }
}

/// Applies a step, last edit first, and returns the step that reverses it and the changes.
/// The step must be prepared.
pub(crate) fn apply_step(step: Vec<Edit>, m: &mut Model) -> (Vec<Edit>, Vec<Change>) {
    let mut inverse = Vec::with_capacity(step.len());
    let mut changes = Vec::with_capacity(step.len());
    for edit in step.into_iter().rev() {
        inverse.push(edit.apply(m, &mut changes));
    }
    (inverse, changes)
}
