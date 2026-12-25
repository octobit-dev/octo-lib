//! Log edits from the undo data of a document.

use super::super::{MAX_FRAMES, MAX_LAYERS, MAX_TOTAL_PIXELS};
use super::entry::{Edit, Op};
use super::replay::{pixel_count, work_of};
use super::{Info, Limit, OctoError, caps};
use crate::document::{CelData, Content, Last, Layer, Model, Removed, Visitor};
use crate::history;
use crate::image::{Area, for_overlap};
use crate::memory::{self, OutOfMemory, list, push, room};
use crate::{Document, Image, ImageId, LayerId, PixelFormat, Rect};

/// The edits of one step.
pub(super) struct Collected {
    pub(super) edits: Vec<Edit>,
    /// The work of the step as a replay counts it (spec/octo.md, section 6.5).
    pub(super) work: u64,
    /// The bytes of the images that left the document.
    pub(super) removed: Removed,
    /// The limit that stops a replay in this step, if there is one. Then `edits` is not
    /// complete.
    pub(super) limit: Option<Limit>,
}

/// Returns the edits of the newest undo step of a document, or of the undo that was made
/// last, or `None` if there is no such step. An open step is ended first.
///
/// The pixel writes of a stroke are joined into few rectangles, and an image that grows
/// during a step changes its size only once, but no edit makes an image of more than
/// `limit` pixels unless the step itself did. `info` gives the names and the header fields
/// for edits that set them along with what the document holds.
///
/// The document undoes the step and redoes it to see the pixels from before, so it is the
/// same afterwards, also after an error.
///
/// # Errors
///
/// Returns [`OctoError::OutOfMemory`], or [`OctoError::Document`] for images, if memory runs
/// out.
pub(super) fn collect(
    doc: &mut Document,
    info: &Info,
    last: Last,
    limit: u64,
) -> Result<Option<Collected>, OctoError> {
    let mut collector = Collector {
        image_limit: limit,
        info,
        edits: Vec::new(),
        pixels: None,
        counts: Counts::default(),
        counted: false,
        work: 0,
        limit: None,
    };
    let removed = doc.visit_last(last, &mut collector)?;
    collector.flush()?;
    Ok(removed.map(|removed| Collected {
        edits: collector.edits,
        work: collector.work,
        removed,
        limit: collector.limit,
    }))
}

/// What a replay looks at in a document.
#[derive(Debug, Clone, Copy, Default)]
struct Counts {
    layers: usize,
    frames: usize,
    cels: usize,
    /// The pixels of all images.
    pixels: u64,
}

struct Collector<'a> {
    /// Most pixels of an image.
    image_limit: u64,
    info: &'a Info,
    edits: Vec<Edit>,
    /// The pixel changes since the last other edit.
    pixels: Option<PixelRun>,
    /// The document before the next edit in `edits`.
    counts: Counts,
    /// Whether `counts` still holds for an edit of pixels.
    counted: bool,
    work: u64,
    limit: Option<Limit>,
}

/// Consecutive pixel changes and resizes of one image. All areas are in the coordinates the
/// image had before the first of them.
struct PixelRun {
    image: ImageId,
    bpp: usize,
    before: Area,
    /// The area the image covers now.
    now: Area,
    /// The area of the image before and of every patch.
    bounds: Area,
    patches: Vec<Patch>,
}

/// Changes of nearby pixels, which become one edit with the rectangle around them. They are
/// put together once, at the end, so a fill of many rows costs no more than its pixels.
struct Patch {
    area: Area,
    /// Old pixels XOR new pixels of each write, one write after the other.
    delta: Vec<u8>,
    /// The area of each write.
    writes: Vec<Area>,
}

impl Visitor for Collector<'_> {
    fn visit(&mut self, m: &Model, edit: &history::Edit) -> Result<(), OutOfMemory> {
        self.add(m, edit)
    }

    fn give_up(&mut self) {
        self.edits = Vec::new();
        self.pixels = None;
    }
}

impl Collector<'_> {
    /// Adds an edit about to be made on `m`.
    fn add(&mut self, m: &Model, edit: &history::Edit) -> Result<(), OutOfMemory> {
        use history::Edit as E;
        if self.limit.is_some() {
            return Ok(());
        }
        // Edits of pixels are put into `edits` later, and they do not change these counts
        // but for the pixels, which `add_op` follows.
        let pixels = matches!(edit, E::Pixels { .. } | E::Runs { .. } | E::Resize { .. });
        if !pixels || !self.counted {
            self.flush()?;
            self.counts = Counts::of(m);
            self.counted = pixels;
        }
        match edit {
            E::Nothing => {}
            E::Pixels {
                layer,
                image,
                rect,
                bytes,
            } => self.pixels(m, *layer, *image, std::slice::from_ref(rect), bytes)?,
            E::Runs {
                layer,
                image,
                runs,
                bytes,
            } => self.pixels(m, *layer, *image, runs, bytes)?,
            E::Resize {
                layer, image, area, ..
            } => {
                if self.pixels.as_ref().is_some_and(|run| {
                    run.image == *image
                        && !run.patches.is_empty()
                        && !run.has_room(area.offset(run.now.x, run.now.y), self.image_limit)
                }) {
                    self.flush()?;
                }
                if let Some(run) = self.run(m, *layer, *image)? {
                    run.now = area.offset(run.now.x, run.now.y);
                }
            }
            E::SetCel {
                layer,
                frame,
                cel,
                image,
            } => {
                self.add_image(image.as_ref())?;
                let current = m.pixels(*layer).and_then(|pixels| pixels.cels.get(*frame));
                match (cel, current) {
                    (Some(cel), _) => self.set_cel(*layer, *frame, *cel)?,
                    (None, Some(current)) => self.push(Op::RemoveCel { cel: current.id })?,
                    (None, None) => {}
                }
            }
            E::Props { layer, props } => {
                room(&[(props.name.len(), 1)])?;
                self.push(Op::SetLayer {
                    layer: *layer,
                    props: props.clone(),
                })?;
            }
            E::Attach {
                parent,
                index,
                nodes,
            } => self.attach(*parent, *index, nodes)?,
            E::Detach { layer } => self.push(Op::RemoveLayer { layer: *layer })?,
            E::Move {
                layer,
                parent,
                index,
            } => self.push(Op::MoveLayer {
                layer: *layer,
                parent: *parent,
                index: *index,
            })?,
            E::InsertFrame {
                index,
                duration,
                cels,
                ..
            } => {
                self.push(Op::InsertFrame {
                    index: *index,
                    duration: *duration,
                })?;
                for (layer, cel, image) in cels {
                    self.add_image(image.as_ref())?;
                    self.set_cel(*layer, *index, *cel)?;
                }
            }
            E::RemoveFrame { index } => self.push(Op::RemoveFrame { index: *index })?,
            E::MoveFrame { from, to } => self.push(Op::MoveFrame {
                from: *from,
                to: *to,
            })?,
            E::Duration { frame, duration } => self.push(Op::SetFrameDuration {
                frame: *frame,
                duration: *duration,
            })?,
            E::Canvas {
                width,
                height,
                dx,
                dy,
            } => {
                // `Document::resize_canvas` takes `i32` offsets, so they always fit.
                let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                self.push(Op::ResizeCanvas {
                    width: *width,
                    height: *height,
                    dx: clamp(*dx),
                    dy: clamp(*dy),
                })?;
            }
            E::Palette { palette } => {
                if palette.colors().len() < m.palette.colors().len() {
                    self.add_work(indexed_pixels(m));
                }
                let names = &self.info.color_names;
                let texts = names.iter().flatten().map(String::len).sum::<usize>();
                let texts = texts + self.info.palette_name.len();
                room(&[(texts, 1), (names.len(), size_of::<Option<String>>())])?;
                self.push(Op::SetPalette {
                    id: m.palette_id,
                    name: self.info.palette_name.clone(),
                    palette: palette.clone(),
                    color_names: names.clone(),
                })?;
            }
            E::Transparent { index } => {
                if *index != m.transparent {
                    self.add_work(indexed_pixels(m));
                }
                room(&[(self.info.name.len(), 1)])?;
                self.push(Edit::header(m.color_mode, *index, self.info).0)?;
            }
            E::ColorMode { format } => {
                room(&[(self.info.name.len(), 1)])?;
                self.push(Edit::header(*format, m.transparent, self.info).0)?;
            }
        }
        Ok(())
    }

    fn push(&mut self, op: Op) -> Result<(), OutOfMemory> {
        self.flush()?;
        self.add_op(op, 0)
    }

    /// Adds an edit, unless it takes a replay past a limit. An image that is resized had
    /// `old` pixels.
    fn add_op(&mut self, op: Op, old: u64) -> Result<(), OutOfMemory> {
        let counts = &mut self.counts;
        let area = |width: u32, height: u32| u64::from(width) * u64::from(height);
        let frames = op.moves_frames().then_some(counts.frames);
        let work = work_of(counts.layers, counts.cels, frames);
        let mut own = 0;
        match &op {
            Op::Pixels { rect, .. } => own = area(rect.width, rect.height),
            Op::AddImage { pixels, .. } => {
                own = area(pixels.width(), pixels.height());
                counts.pixels += own;
            }
            Op::ResizeImage { width, height, .. } => {
                let new = area(*width, *height);
                own = old + new;
                counts.pixels = (counts.pixels + new).saturating_sub(old);
            }
            // One edit of the document can become several of these.
            Op::AddLayer { .. } => counts.layers += 1,
            Op::SetCel { .. } => counts.cels += 1,
            Op::InsertFrame { .. } => counts.frames += 1,
            _ => {}
        }
        // The limits of `State::plan`, which hold after every edit. The document itself
        // keeps the others.
        let limit = [
            (counts.layers > MAX_LAYERS, Limit::Layers),
            (counts.frames > MAX_FRAMES, Limit::Frames),
            (counts.pixels > MAX_TOTAL_PIXELS, Limit::TotalPixels),
        ];
        let limit = limit.into_iter().find(|(over, _)| *over);
        self.limit = self.limit.or(limit.map(|(_, limit)| limit));
        self.add_work(work + own);
        match self.limit {
            None => push(&mut self.edits, Edit(op)),
            Some(_) => Ok(()),
        }
    }

    fn add_work(&mut self, work: u64) {
        self.work = self.work.saturating_add(work);
        if self.work > caps().work {
            self.limit = self.limit.or(Some(Limit::StepPixels));
        }
    }

    fn add_image(&mut self, image: Option<&(ImageId, Image)>) -> Result<(), OutOfMemory> {
        match image {
            Some((id, pixels)) => self.push_image(*id, pixels),
            None => Ok(()),
        }
    }

    fn push_image(&mut self, image: ImageId, pixels: &Image) -> Result<(), OutOfMemory> {
        let copy = pixels.region(pixels.area_at(0, 0), 0);
        self.push(Op::AddImage {
            image,
            pixels: copy.map_err(|_| OutOfMemory)?,
        })
    }

    fn set_cel(&mut self, layer: LayerId, frame: usize, cel: CelData) -> Result<(), OutOfMemory> {
        self.push(Op::SetCel { layer, frame, cel })
    }

    /// Adds a subtree, its root first and parents before their children.
    fn attach(
        &mut self,
        parent: Option<LayerId>,
        index: usize,
        nodes: &[Layer],
    ) -> Result<(), OutOfMemory> {
        for (i, node) in nodes.iter().enumerate() {
            let (parent, index) = if i == 0 {
                (parent, index)
            } else {
                let above = nodes.iter().find(|other| Some(other.id) == node.parent);
                let place = above.and_then(|p| p.children.iter().position(|&id| id == node.id));
                (node.parent, place.unwrap_or(0))
            };
            room(&[(node.props.name.len(), 1)])?;
            self.push(Op::AddLayer {
                layer: node.id,
                parent,
                index,
                format: node.format(),
                props: node.props.clone(),
            })?;
            let Content::Pixel(pixels) = &node.content else {
                continue;
            };
            let mut shown = std::collections::BTreeSet::new();
            for (frame, cel) in pixels.cels.iter() {
                room(&[])?;
                if shown.insert(cel.image)
                    && let Some(image) = pixels.images.get(&cel.image)
                {
                    self.push_image(cel.image, image)?;
                }
                self.set_cel(node.id, frame, cel)?;
            }
        }
        Ok(())
    }

    /// Returns the open pixel run of an image, and starts one if there is none.
    fn run(
        &mut self,
        m: &Model,
        layer: LayerId,
        image: ImageId,
    ) -> Result<Option<&mut PixelRun>, OutOfMemory> {
        if self.pixels.as_ref().is_some_and(|run| run.image != image) {
            self.flush()?;
        }
        if self.pixels.is_none() {
            let Some(current) = m.pixels(layer).and_then(|p| p.images.get(&image)) else {
                return Ok(None);
            };
            self.pixels = Some(PixelRun {
                image,
                bpp: current.format().bytes_per_pixel(),
                before: current.area_at(0, 0),
                now: current.area_at(0, 0),
                bounds: current.area_at(0, 0),
                patches: Vec::new(),
            });
        }
        Ok(self.pixels.as_mut())
    }

    /// Adds the change of `rects` in an image to `bytes`, which hold them one after the
    /// other.
    fn pixels(
        &mut self,
        m: &Model,
        layer: LayerId,
        image: ImageId,
        rects: &[Rect],
        bytes: &[u8],
    ) -> Result<(), OutOfMemory> {
        let Some(current) = m.pixels(layer).and_then(|pixels| pixels.images.get(&image)) else {
            return Ok(());
        };
        let bpp = current.format().bytes_per_pixel();
        let own = current.area_at(0, 0);
        let mut rest = bytes;
        for &rect in rects {
            let len = rect.width as usize * rect.height as usize * bpp;
            let Some((new, tail)) = rest.split_at_checked(len) else {
                return Ok(());
            };
            rest = tail;
            let area = Area::from_rect(rect);
            let place = |run: &PixelRun| area.offset(run.now.x, run.now.y);
            let full =
                |run: &PixelRun| run.image == image && !run.has_room(place(run), self.image_limit);
            if self.pixels.as_ref().is_some_and(full) {
                self.flush()?;
            }
            let Some(run) = self.run(m, layer, image)? else {
                return Ok(());
            };
            let delta = run.add(place(run), new)?;
            for_overlap(delta, area, bpp, current.bytes(), own, bpp, xor);
        }
        Ok(())
    }

    /// Turns the open pixel run into edits.
    fn flush(&mut self) -> Result<(), OutOfMemory> {
        let Some(run) = self.pixels.take() else {
            return Ok(());
        };
        let mut patches: Vec<(Area, Vec<u8>)> = list(run.patches.len())?;
        for patch in run.patches {
            let (area, delta) = (patch.area, patch.join(run.bpp)?);
            if delta.iter().any(|&byte| byte != 0) {
                patches.push((area, delta));
            }
        }
        // The smallest area with the image before, the image after and every change, which
        // may lie outside both.
        let whole = if patches.is_empty() {
            run.now
        } else {
            patches
                .iter()
                .fold(run.before.union(run.now), |whole, (area, _)| {
                    whole.union(*area)
                })
        };
        let pixels = |area: Area| u64::try_from(area.pixels()).unwrap_or(0);
        if let Some(op) = resize(run.image, run.before, whole) {
            self.add_op(op, pixels(run.before))?;
        }
        for (area, delta) in patches {
            if let Some(rect) = area.offset(-whole.x, -whole.y).to_rect() {
                self.add_op(
                    Op::Pixels {
                        image: run.image,
                        rect,
                        delta,
                    },
                    0,
                )?;
            }
        }
        if let Some(op) = resize(run.image, whole, run.now) {
            self.add_op(op, pixels(whole))?;
        }
        Ok(())
    }
}

/// Returns the edit that takes an image from one area to another, if they differ.
fn resize(image: ImageId, from: Area, to: Area) -> Option<Op> {
    if from == to {
        return None;
    }
    let area = to.offset(-from.x, -from.y);
    // Cels end within `i32` coordinates, so the areas of one image do too, and this always
    // fits.
    let (width, height) = area.size().ok()?;
    Some(Op::ResizeImage {
        image,
        x: i32::try_from(area.x).ok()?,
        y: i32::try_from(area.y).ok()?,
        width,
        height,
    })
}

impl PixelRun {
    /// Returns whether an image around everything so far and `area` is one that a document
    /// can hold. A replay sees that image for a moment.
    fn has_room(&self, area: Area, limit: u64) -> bool {
        let whole = self.bounds.union(self.now).union(area);
        whole.pixels() <= i128::from(limit)
    }

    /// Adds a write and returns where its bytes are, `new` so far. It joins the last patch
    /// if the rectangle around both holds not much more than what was written.
    fn add(&mut self, area: Area, new: &[u8]) -> Result<&mut [u8], OutOfMemory> {
        /// Bytes that a patch may always waste: about what a patch of its own costs.
        const SLACK: usize = 256;
        self.bounds = self.bounds.union(area);
        let joins = self.patches.last().is_some_and(|last| {
            let written = last.delta.len().saturating_add(new.len());
            let pixels = usize::try_from(last.area.union(area).pixels()).ok();
            let len = pixels.and_then(|pixels| pixels.checked_mul(self.bpp));
            len.is_some_and(|len| len <= written.saturating_mul(4).saturating_add(SLACK))
        });
        if !joins {
            let patch = Patch {
                area,
                delta: Vec::new(),
                writes: Vec::new(),
            };
            push(&mut self.patches, patch)?;
        }
        let Some(patch) = self.patches.last_mut() else {
            return Ok(&mut []);
        };
        memory::reserve(&mut patch.delta, new.len())?;
        push(&mut patch.writes, area)?;
        patch.area = patch.area.union(area);
        let start = patch.delta.len();
        patch.delta.extend_from_slice(new);
        Ok(patch.delta.get_mut(start..).unwrap_or_default())
    }
}

#[cfg(test)]
thread_local! {
    /// How many pixels of patches were put together, to test that it happens once.
    pub(super) static PIXELS_JOINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Patch {
    /// Returns the change of the whole area, row by row.
    fn join(self, bpp: usize) -> Result<Vec<u8>, OutOfMemory> {
        if self.writes == [self.area] {
            return Ok(self.delta);
        }
        // `PixelRun::add` keeps the area to about four times what was written.
        let len = usize::try_from(self.area.pixels()).unwrap_or(0) * bpp;
        #[cfg(test)]
        PIXELS_JOINED.set(PIXELS_JOINED.get() + len / bpp);
        let mut joined = list(len)?;
        joined.resize(len, 0);
        let mut rest = self.delta.as_slice();
        for write in self.writes {
            let len = usize::try_from(write.pixels()).unwrap_or(0) * bpp;
            let (delta, tail) = rest.split_at_checked(len).unwrap_or_default();
            for_overlap(&mut joined, self.area, bpp, delta, write, bpp, xor);
            rest = tail;
        }
        Ok(joined)
    }
}

impl Counts {
    fn of(m: &Model) -> Self {
        let mut counts = Self {
            layers: m.layers.len(),
            frames: m.durations.len(),
            cels: 0,
            pixels: 0,
        };
        for layer in m.layers.values() {
            if let Content::Pixel(pixels) = &layer.content {
                counts.cels += pixels.cels.len();
                counts.pixels += pixels.images.values().map(pixel_count).sum::<u64>();
            }
        }
        counts
    }
}

/// Returns the pixels of all indexed images.
fn indexed_pixels(m: &Model) -> u64 {
    let images = m.layers.values().filter_map(|layer| match &layer.content {
        Content::Pixel(pixels) if pixels.format == PixelFormat::Indexed => {
            Some(pixels.images.values())
        }
        _ => None,
    });
    images.flatten().map(pixel_count).sum()
}

fn xor(target: &mut [u8], source: &[u8]) {
    for (target, source) in target.iter_mut().zip(source) {
        *target ^= source;
    }
}
