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
//!
//! Ending a step cannot fail, so it must not allocate: an edit that is recorded has the room
//! that ending its step takes reserved, see [`History::reserve_edits`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::document::{
    CelData, Change, Changes, Content, Layer, LayerId, Model, Pixels, Props, TouchedImages,
};
use crate::image::Area;
use crate::memory::OutOfMemory;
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
    /// Returns the bytes of the images that the edit holds, which left the document.
    #[cfg(feature = "octo")]
    pub(crate) fn image_bytes(&self) -> u64 {
        let len = |image: &Option<(ImageId, Image)>| match image {
            Some((_, image)) => image.bytes().len() as u64,
            None => 0,
        };
        match self {
            Self::SetCel { image, .. } => len(image),
            Self::InsertFrame { cels, .. } => cels.iter().map(|(_, _, image)| len(image)).sum(),
            Self::Attach { nodes, .. } => {
                let images = nodes.iter().filter_map(|layer| match &layer.content {
                    Content::Pixel(pixels) => Some(pixels.images.values()),
                    Content::Group => None,
                });
                images.flatten().map(|i| i.bytes().len() as u64).sum()
            }
            _ => 0,
        }
    }

    /// Applies the edit, adds what changed to `changes` and returns the inverse.
    ///
    /// History is linear, so the model always has the state the edit was made for, and the
    /// lookups below always succeed. Should one fail anyway, the edit changes nothing.
    pub(crate) fn apply(self, m: &mut Model, changes: &mut Changes) -> Edit {
        self.apply_with(m, changes, false)
    }

    /// Applies the edit as [`apply`](Self::apply) does. With `keep`, the inverse of a
    /// resize that has a buffer keeps the image from before as its own buffer.
    fn apply_with(self, m: &mut Model, changes: &mut Changes, keep: bool) -> Edit {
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
                let mut kept = None;
                match buffer {
                    Buffer::Crop => {
                        if !old.crop(area) {
                            return Edit::Nothing;
                        }
                    }
                    Buffer::Blank(mut new) => {
                        #[cfg(test)]
                        blank::remove(&new);
                        new.clear(empty);
                        new.paste(old, area);
                        kept = keep.then_some(std::mem::replace(old, new));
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
                    buffer: match kept {
                        Some(old) => Buffer::Blank(old),
                        None if size.contains(previous) => Buffer::Crop,
                        None => Buffer::Missing(format),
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

/// Returns a number that no other state of any document has. The recorder of a log compares
/// them to find out how a document got from one state to another, so clones that went
/// different ways must not share numbers. They are never stored or shown.
fn new_state() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A closed step.
#[derive(Debug, Clone)]
pub(crate) struct Step {
    /// The number of the state after the step.
    pub(crate) state: u64,
    /// Inverse edits, applied last to first.
    pub(crate) edits: Vec<Edit>,
}

impl Step {
    /// Applies the edits, which must be prepared, keeps those that reverse it and returns
    /// what changed.
    pub(crate) fn reverse(&mut self, m: &mut Model) -> Changes {
        let mut changes = Changes::default();
        for slot in self.edits.iter_mut().rev() {
            let edit = std::mem::replace(slot, Edit::Nothing);
            *slot = edit.apply(m, &mut changes);
        }
        self.edits.reverse();
        changes
    }

    /// Reverses the step like [`reverse`](Self::reverse), without preparing it first, and
    /// keeps the buffers that reversing it again needs, so that cannot fail. If memory runs
    /// out, nothing changes.
    #[cfg(feature = "octo")]
    pub(crate) fn take_back(&mut self, m: &mut Model) -> Result<(), BufferError> {
        let mut ignored = Changes::ignored();
        let mut failed = None;
        for (at, slot) in self.edits.iter_mut().enumerate().rev() {
            if let Edit::Resize {
                layer,
                image,
                area,
                buffer,
            } = slot
                && !matches!(buffer, Buffer::Blank(_))
                && let Some(old) = m.pixels(*layer).and_then(|p| p.images.get(image))
            {
                let new = area
                    .size()
                    .and_then(|(w, h)| Image::filled(old.format(), w, h, 0));
                match new {
                    Ok(new) => *buffer = Buffer::Blank(new),
                    Err(error) => {
                        failed = Some((at, error));
                        break;
                    }
                }
            }
            let edit = std::mem::replace(slot, Edit::Nothing);
            *slot = edit.apply_with(m, &mut ignored, true);
        }
        if let Some((at, error)) = failed {
            for slot in self.edits.iter_mut().skip(at + 1) {
                let edit = std::mem::replace(slot, Edit::Nothing);
                *slot = edit.apply(m, &mut ignored);
            }
            return Err(error);
        }
        self.edits.reverse();
        Ok(())
    }
}

/// An open step.
#[derive(Debug, Clone)]
struct Level {
    /// Steps are numbered as they begin.
    number: u64,
    /// The length of `open` when the step began.
    start: usize,
    /// What the open steps had written into each image when this one began, if that has
    /// changed since. A copy at the beginning would need memory, and beginning cannot fail.
    touched: Option<TouchedImages>,
}

/// How many steps can be open at once before beginning one allocates.
const LEVELS: usize = 8;

/// Undo and redo stacks of steps.
#[derive(Debug)]
pub(crate) struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// The number of the state before the first step in `undo`.
    base: u64,
    open: Vec<Edit>,
    /// The open steps, innermost last.
    levels: Vec<Level>,
    /// How many steps have begun.
    begun: u64,
    limit: usize,
    /// How many steps were recorded, trimmed ones included.
    recorded: u64,
}

/// Copies the reserved room too, so that the copy of an open step can end without memory.
impl Clone for History {
    fn clone(&self) -> Self {
        let mut undo = VecDeque::with_capacity(self.undo.len() + 1);
        undo.extend(self.undo.iter().cloned());
        let mut open = Vec::with_capacity(self.open.capacity());
        open.extend_from_slice(&self.open);
        let mut levels = Vec::with_capacity(self.levels.capacity());
        levels.extend_from_slice(&self.levels);
        Self {
            undo,
            redo: self.redo.clone(),
            open,
            levels,
            ..*self
        }
    }
}

impl Default for History {
    fn default() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            base: new_state(),
            open: Vec::new(),
            levels: Vec::with_capacity(LEVELS),
            begun: 0,
            limit: DEFAULT_LIMIT,
            recorded: 0,
        }
    }
}

impl History {
    /// Starts a step, or a nested one inside an open step.
    pub(crate) fn begin(&mut self) {
        // 2^64 steps never begin, so numbers do not repeat.
        self.begun = self.begun.wrapping_add(1);
        self.levels.push(Level {
            number: self.begun,
            start: self.open.len(),
            touched: None,
        });
    }

    /// Ends a step. When the outermost step ends, its edits become one undo step.
    pub(crate) fn end(&mut self) {
        if self.levels.len() < 2 {
            self.close();
            return;
        }
        // If the outer step has no copy, nothing changed between the two beginnings.
        if let Some(Level {
            touched: Some(touched),
            ..
        }) = self.levels.pop()
        {
            self.save_touched(|| touched);
        }
    }

    /// Returns how many steps are open, nested ones included.
    pub(crate) fn depth(&self) -> usize {
        self.levels.len()
    }

    /// Returns the number of the innermost open step, or `None` without an open step.
    pub(crate) fn number(&self) -> Option<u64> {
        self.levels.last().map(|level| level.number)
    }

    /// Keeps what the open steps have written into each image for
    /// [`take_touched`](Self::take_touched), if the innermost one has no copy yet. Call it
    /// before that changes.
    pub(crate) fn save_touched(&mut self, touched: impl FnOnce() -> TouchedImages) {
        if let Some(level) = self.levels.last_mut() {
            level.touched.get_or_insert_with(touched);
        }
    }

    /// Returns what the open steps had written into each image when the innermost one began,
    /// or `None` if that has not changed.
    pub(crate) fn take_touched(&mut self) -> Option<TouchedImages> {
        self.levels.last_mut()?.touched.take()
    }

    /// Returns the edits of the innermost open step, oldest first.
    pub(crate) fn innermost(&mut self) -> &mut [Edit] {
        let start = self.levels.last().map_or(0, |level| level.start);
        self.open.get_mut(start..).unwrap_or_default()
    }

    /// Takes the newest edit of the innermost open step.
    pub(crate) fn pop_edit(&mut self) -> Option<Edit> {
        let start = self.levels.last()?.start;
        (self.open.len() > start).then(|| self.open.pop()).flatten()
    }

    /// Makes room for `edits` more edits, for the crops of `images` images when the step
    /// ends, and for the step itself, so that none of them allocates.
    pub(crate) fn reserve_edits(&mut self, edits: usize, images: usize) -> Result<(), OutOfMemory> {
        self.open
            .try_reserve(edits.saturating_add(images))
            .map_err(|_| OutOfMemory)?;
        self.levels.try_reserve(1).map_err(|_| OutOfMemory)?;
        self.undo.try_reserve(1).map_err(|_| OutOfMemory)
    }

    /// Makes room for one edit and its undo step, or ends the program without memory.
    pub(crate) fn reserve_step(&mut self) {
        self.open.reserve(1);
        self.undo.reserve(1);
    }

    /// Ends every open step.
    pub(crate) fn close(&mut self) {
        self.levels.clear();
        if self.open.is_empty() {
            return;
        }
        debug_assert!(
            self.undo.len() < self.undo.capacity(),
            "a step without room"
        );
        self.undo.push_back(Step {
            state: new_state(),
            edits: std::mem::take(&mut self.open),
        });
        self.redo.clear();
        // 2^64 steps are never recorded, so the count does not repeat.
        self.recorded = self.recorded.wrapping_add(1);
        self.trim();
    }

    /// Returns how many steps were recorded so far, trimmed ones included.
    pub(crate) fn recorded(&self) -> u64 {
        self.recorded
    }

    /// Stores the inverse of an applied edit in the open step, or as its own step. The room
    /// must be reserved: debug builds stop here if an edit forgot it.
    pub(crate) fn record(&mut self, inverse: Edit) {
        debug_assert!(
            self.open.len() < self.open.capacity(),
            "an edit without room"
        );
        self.open.push(inverse);
        if self.levels.is_empty() {
            self.close();
        }
    }

    pub(crate) fn pop_undo(&mut self) -> Option<Step> {
        self.close();
        self.undo.pop_back()
    }

    /// Puts back a step from [`pop_undo`](Self::pop_undo) that could not be applied.
    pub(crate) fn unpop_undo(&mut self, step: Step) {
        self.undo.push_back(step);
    }

    pub(crate) fn push_redo(&mut self, step: Step) {
        self.redo.push(step);
    }

    pub(crate) fn pop_redo(&mut self) -> Option<Step> {
        self.close();
        self.redo.pop()
    }

    /// Stores a step that redo applied. Unlike a new step, it keeps the redo stack.
    pub(crate) fn push_undo(&mut self, step: Step) {
        self.undo.push_back(step);
        self.trim();
    }

    /// Makes room for one more step to undo and to redo.
    pub(crate) fn reserve(&mut self) -> Result<(), OutOfMemory> {
        self.undo.try_reserve(1).map_err(|_| OutOfMemory)?;
        self.redo.try_reserve(1).map_err(|_| OutOfMemory)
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

    #[cfg(feature = "octo")]
    pub(crate) fn last_undo(&self) -> Option<&Step> {
        self.undo.back()
    }

    #[cfg(feature = "octo")]
    pub(crate) fn last_redo(&self) -> Option<&Step> {
        self.redo.last()
    }

    /// Returns how many edits the newest `count` undo steps hold together, or the newest redo
    /// steps.
    #[cfg(feature = "octo")]
    pub(crate) fn edits(&self, redo: bool, count: usize) -> usize {
        let len = |step: &Step| step.edits.len();
        match redo {
            true => self.redo.iter().rev().take(count).map(len).sum(),
            false => self.undo.iter().rev().take(count).map(len).sum(),
        }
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

    /// Forgets every step. An open step ends.
    pub(crate) fn clear(&mut self) {
        self.base = match self.open.is_empty() {
            true => self.state(),
            false => new_state(),
        };
        self.undo.clear();
        self.redo.clear();
        self.open.clear();
        self.levels.clear();
    }

    /// Returns the number of the state after the last closed step that is not undone.
    pub(crate) fn state(&self) -> u64 {
        self.undo.back().map_or(self.base, |step| step.state)
    }

    /// Returns the numbers of the states that undo and redo reach, from the lowest to the
    /// highest: a step gets a higher number than those before it.
    #[cfg(feature = "octo")]
    pub(crate) fn states(&self) -> impl Iterator<Item = u64> + '_ {
        // The step that redo makes next is the last one in the list.
        let steps = self.undo.iter().chain(self.redo.iter().rev());
        std::iter::once(self.base).chain(steps.map(|step| step.state))
    }

    /// Returns the highest number of those states.
    #[cfg(feature = "octo")]
    pub(crate) fn newest(&self) -> u64 {
        // A step gets its number when it is made, so the last one that can be redone has the
        // highest.
        self.redo.first().map_or(self.state(), |step| step.state)
    }

    /// Returns how many redos lead to a state, less than 0 for undos, or `None` if neither
    /// does.
    #[cfg(feature = "octo")]
    pub(crate) fn offset_of(&self, state: u64) -> Option<isize> {
        let mut undo = self.undo.iter().rev().map(|step| step.state);
        let mut redo = self.redo.iter().rev().map(|step| step.state);
        let undos = undo.position(|other| other == state);
        let undos = undos.or((self.base == state).then_some(self.undo.len()));
        // Fewer steps than bytes in memory, so they fit.
        match undos {
            Some(undos) => Some(-undos.cast_signed()),
            None => Some((redo.position(|other| other == state)? + 1).cast_signed()),
        }
    }

    /// Gives the current state a new number, after a change that is in no step.
    #[cfg(feature = "octo")]
    pub(crate) fn lose_track(&mut self) {
        self.clear();
        self.base = new_state();
    }

    fn trim(&mut self) {
        while self.undo.len() > self.limit
            && let Some(step) = self.undo.pop_front()
        {
            self.base = step.state;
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
            Ok(image) => {
                #[cfg(test)]
                blank::add(&image);
                *buffer = Buffer::Blank(image);
            }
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

/// Counts the pixels in buffers of [`prepare`] that no edit has used yet, for tests of the
/// memory an undo takes.
#[cfg(test)]
pub(crate) mod blank {
    use std::cell::Cell;

    use crate::Image;

    thread_local! {
        static LIVE: Cell<u64> = const { Cell::new(0) };
        static PEAK: Cell<u64> = const { Cell::new(0) };
    }

    fn pixels(image: &Image) -> u64 {
        u64::from(image.width()) * u64::from(image.height())
    }

    pub(super) fn add(image: &Image) {
        LIVE.set(LIVE.get() + pixels(image));
        PEAK.set(PEAK.get().max(LIVE.get()));
    }

    pub(super) fn remove(image: &Image) {
        LIVE.set(LIVE.get().saturating_sub(pixels(image)));
    }

    /// Returns the most pixels held at once since the last call.
    pub(crate) fn take_peak() -> u64 {
        LIVE.set(0);
        PEAK.replace(0)
    }
}
