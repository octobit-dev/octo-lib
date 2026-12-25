//! Documents: a canvas with frames, a palette and a tree of layers whose cels show images,
//! with compositing and history.
//!
//! # Model
//!
//! A [`Document`] holds a canvas size, a list of frames, a palette, a transparent index, a
//! color mode and a tree of layers. It is the engine side of the `.octo` chunks `HEAD`,
//! `PALT`, `FRAM`, `LAYR`, `CELL` and `IMAG` (spec/octo.md, section 4).
//!
//! - Canvas: width and height from 1 to 65535, at most 64 Mi pixels, the limits of `.octo`
//!   (spec/octo.md, section 8).
//! - Frames: at least one, each shown for 1 to 65535 milliseconds. Frames have no ids; they
//!   are numbered from 0 and renumber when frames are added, removed or moved.
//! - Palette: the document owns one [`Palette`], the palette indexed pixels refer to.
//!   Indexed pixels store positions in it, so changing a color recolors every pixel that
//!   uses it. `.octo` allows several palettes with one of them active; the document holds
//!   the active one, and alternate palettes can join later without changing indexed pixels.
//! - Transparent index: an index that indexed pixels use for "no pixel", whatever color the
//!   palette has at that position, or none, so that every index is a color. Every indexed
//!   pixel is below the palette's color count or equals the transparent index. Operations
//!   that would break this fail with [`DocumentError::IndexOutOfPalette`].
//! - Color mode: the [`PixelFormat`] a UI offers for new layers and export. Indexed for new
//!   documents. Layers keep their own format when it changes.
//! - Layers: a tree, each list bottom to top. A pixel layer has a [`PixelFormat`], fixed when
//!   it is created; a group has children and no pixels.
//! - Cels: a pixel layer has at most one cel per frame. A cel shows one image with its top
//!   left pixel at an `i32` position on the canvas, which may be negative, and an opacity.
//!   No cel, no pixels: a new layer or frame holds no pixel data. Pixels of an image outside
//!   the canvas are kept but not composited.
//! - Images: grids of pixels in the format of their layer, owned by the layer. Every image is
//!   shown by at least one cel of its layer and is dropped with the last one; history keeps
//!   it for undo. Cels of one layer that show the same image are linked: a pixel change
//!   through any of them changes all. Cels of different layers never share an image.
//! - Image size: no image holds more than 64 Mi pixels. An image that grows or is made by
//!   a write or a merge holds at most four times the canvas pixels or 16 Mi pixels,
//!   whichever is more, and never more than 64 Mi, so a write far from a cel fails instead
//!   of taking gigabytes. This limit is checked when an image grows; a smaller canvas does
//!   not shrink images that are already there.
//! - Empty pixels: the transparent index in indexed images, alpha 0 in RGBA images. RGBA
//!   pixels with alpha 0 are stored as `[0, 0, 0, 0]`, as `.octo` writes them, so pixels
//!   that look the same are the same bytes.
//! - Ids: the palette, layers, cels and images share one set of ids per document, as
//!   objects in `.octo` do. Each id is unique and never handed out twice, also across undo
//!   and redo. An id stays valid as long as its object exists. Linked cels have the same
//!   [`ImageId`].
//!
//! # Changing pixels
//!
//! [`Document::write_indexed`] and [`Document::write_rgba`] take canvas rectangles, with an
//! optional [`Mask`] that limits the write to some of its pixels. A write outside a cel
//! grows the cel's image to the smallest rectangle around the old image and the written
//! pixels that are not empty; a write of only empty pixels never grows a cel or creates one.
//! Growing fills new pixels with empty ones, so an indexed layer needs a transparent index
//! for it. [`Document::crop_cel`] shrinks an image back to its pixels that are not empty.
//! [`Document::read_indexed`] and [`Document::read_rgba`] read a layer in canvas
//! coordinates.
//!
//! # Changes
//!
//! Every method that changes the document returns the list of [`Change`]s it made, and
//! [`Document::undo`] and [`Document::redo`] return the same kind of list. The exceptions
//! are [`Document::add_layer`], [`Document::add_group`] and [`Document::group_layers`],
//! which return the new layer's id; their change is a [`Change::Layers`]. A pixel change
//! names the layer, the frame and the canvas rectangle to redraw, once for every linked cel.
//! A call reports each layer and frame at most once. An empty list means nothing changed
//! and no undo step was recorded.

mod cels;
mod change;
mod error;
mod frames;
mod layers;
mod merge;
mod model;
mod palette;
mod pixels;
mod spans;
mod steps;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;

pub use change::Change;
pub(crate) use change::Changes;
pub use error::DocumentError;
#[cfg(feature = "octo")]
pub(crate) use model::FrameKeys;
pub use model::{Cel, CelId, Layer};
pub(crate) use model::{CelData, Content, Model, Pixels, Props};
pub use steps::StepToken;
#[cfg(feature = "octo")]
pub(crate) use steps::{Last, Removed, Visitor};

use crate::history::History;
use crate::image::Area;
use crate::indexed::pixel_count;
use crate::{BufferError, ImageId, Palette, Rect, Rgba8, RgbaBuffer};

/// Duration of a new frame in milliseconds.
pub(crate) const DEFAULT_DURATION: u32 = 100;

/// Longest frame duration in milliseconds, Aseprite's `WORD`.
pub(crate) const MAX_DURATION: u32 = 65535;

/// Deepest nesting of layers: a layer at the root has depth 1.
pub(crate) const MAX_DEPTH: usize = 32;

/// Longest side of a canvas in pixels.
pub(crate) const MAX_CANVAS_SIDE: u32 = 65535;

/// Most pixels of a canvas, 64 Mi.
pub(crate) const MAX_CANVAS_PIXELS: u64 = 1 << 26;

/// Most pixels of an image on any canvas, 64 Mi.
pub(crate) const MAX_IMAGE_PIXELS: i128 = 1 << 26;

/// The fewest pixels a growing image may reach on any canvas, 16 Mi.
const MIN_IMAGE_LIMIT: i128 = 1 << 24;

/// Identifies a layer of a [`Document`].
///
/// An id is unique in its document and never reused, so it stays valid as long as its layer
/// exists, also across undo and redo. Nothing else about the number is promised: do not read
/// an order or an age from it. The palette, layers, cels and images share the ids. 0 and
/// `u32::MAX` are never handed out. When none are left, adding a layer, a cel or an image
/// fails with [`DocumentError::IdsExhausted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LayerId(u32);

impl LayerId {
    /// Creates an id from its number, for example one that crossed a language boundary.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the number of the id.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for LayerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What a layer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LayerKind {
    /// Pixels: at most one cel per frame, in the layer's [`PixelFormat`](crate::PixelFormat).
    Pixel,
    /// No pixels of its own, only child layers.
    Group,
}

/// Which way [`Document::flip_layer`] mirrors a cel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Flip {
    /// Mirrors left and right.
    Horizontal,
    /// Mirrors top and bottom.
    Vertical,
}

/// Where [`Document::add_layer`], [`Document::add_group`] and [`Document::move_layer`] put
/// a layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Place {
    /// Directly above a layer, in the same parent.
    Above(LayerId),
    /// Directly below a layer, in the same parent.
    Below(LayerId),
    /// On top of the children of a layer. Studio calls this "inside".
    Inside(LayerId),
    /// On top of the layers at the root of the tree.
    Top,
}

/// What the open step wrote into one image: the image as it was when the step first wrote
/// into it and the written pixels that are not empty, both in the image's current
/// coordinates. When the step ends, the image is cropped to the two together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Touched {
    pub(crate) original: Area,
    pub(crate) written: Area,
}

/// What the open step wrote into each image, by layer and image.
pub(crate) type TouchedImages = BTreeMap<(LayerId, ImageId), Touched>;

impl Touched {
    /// Returns the area the image keeps when the step ends.
    pub(crate) fn target(self) -> Area {
        self.original.union(self.written)
    }

    /// Moves both areas into the coordinates of an image resized to `area`.
    pub(crate) fn resized(self, area: Area) -> Self {
        Self {
            original: self.original.offset(-area.x, -area.y),
            written: self.written.offset(-area.x, -area.y),
        }
    }
}

/// A pixel art document: a canvas, frames, a palette, a tree of layers whose cels show
/// images, and the history of changes.
///
/// # Layers and cels
///
/// Layers form a tree. Every list of layers, the root list and the children of a layer, is
/// ordered bottom to top: index 0 is drawn first and lies at the bottom, the last index lies
/// on top. Studio stores the same lists top to bottom. A pixel layer is indexed or RGBA and
/// has at most one [`Cel`] per frame: an [`Image`](crate::Image) placed on the canvas at
/// any `i32` position, with its own size and opacity. Several cels of one layer can show one
/// image; such linked cels change together. A new layer or frame holds no cels.
///
/// A write outside a cel grows its image; [`crop_cel`](Self::crop_cel) shrinks it back to
/// its visible pixels. The canvas is 1 to 65535 pixels on a side with at most 64 Mi pixels.
/// An image holds at most 64 Mi pixels, and an image that grows at most four times the
/// canvas pixels or 16 Mi pixels, whichever is more. The palette, layers, cels and images
/// share ids that are never handed out twice, also across undo and redo.
///
/// # Palette
///
/// Indexed pixels are positions in the document [`Palette`], so changing a color recolors
/// every pixel that uses it. The transparent index draws nothing. A new document is
/// indexed.
///
/// # Compositing
///
/// [`composite`](Self::composite) blends visible layers bottom to top with integer
/// arithmetic, the same on every target, as spec/octo.md section 5 defines to the bit.
/// Indexed pixels turn into their palette color first. A cel's opacity multiplies its
/// layer's opacity, which multiplies the pixel alpha. Each layer mixes with what is below it
/// by its [`BlendMode`](crate::BlendMode). Layers clipped to a pixel layer draw onto its
/// pixels with their own modes, their alpha multiplied by its alpha, and the result blends
/// with the pixel layer's opacity and mode. A normal group draws its children onto the
/// layers below it and then mixes the result with them by its opacity, so at full opacity
/// it changes nothing. A group with another mode composites its children on their own and
/// blends the result with its opacity and mode. Hidden layers and their subtrees are
/// skipped.
///
/// # History
///
/// Every method that changes the document records one undo step and returns the
/// [`Change`]s it made, and [`undo`](Self::undo) and [`redo`](Self::redo) report what they
/// changed. A method that changes nothing returns no changes and records no step. A method
/// that fails changes nothing, with one exception described under
/// [`begin_step`](Self::begin_step). Every method that returns a [`DocumentError`] and
/// allocates can also return [`DocumentError::Buffer`] when memory runs out, for lists as
/// well as for pixels. Changes inside [`step`](Self::step), or between
/// [`begin_step`](Self::begin_step) and [`end_step`](Self::end_step), for example the
/// pixel writes of one stroke, form one step. Pixel changes store only the changed
/// rectangle. History keeps 50 steps unless [`set_history_limit`](Self::set_history_limit)
/// says otherwise.
///
/// Two documents are equal when their size, frames, palette, settings, layers, cels and
/// images, ids included, are equal. History is not compared.
///
/// ```
/// use octobit_core::{Document, Palette, PixelFormat, Place, Rect, Rgba8};
///
/// let red = Rgba8::opaque(255, 0, 0);
/// let palette = Palette::new(vec![Rgba8::TRANSPARENT, red])?;
/// let mut doc = Document::with_palette(16, 16, palette, Some(0))?;
///
/// let layer = doc.add_layer("ink", Place::Top, PixelFormat::Indexed)?;
/// let dot = Rect { x: 3, y: 4, width: 1, height: 1 };
/// doc.write_indexed(layer, 0, dot, &[1], None)?;
/// assert_eq!(doc.composite(0, dot)?.as_bytes(), &[255, 0, 0, 255]);
///
/// // The cel covers only the pixel that was written.
/// let cel = doc.layer(layer).and_then(|l| l.cel(0)).expect("a cel");
/// assert_eq!((cel.x(), cel.y(), cel.width(), cel.height()), (3, 4, 1, 1));
///
/// // Pixels are indices, so a new color recolors them.
/// doc.set_palette_color(1, Rgba8::opaque(0, 0, 255))?;
/// assert_eq!(doc.composite(0, dot)?.as_bytes(), &[0, 0, 255, 255]);
///
/// doc.undo()?;
/// doc.undo()?;
/// assert_eq!(doc.composite(0, dot)?.as_bytes(), &[0, 0, 0, 0]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct Document {
    model: Model,
    /// The next id to hand out. From `u32::MAX` on, ids are exhausted.
    next_id: u64,
    history: History,
    /// Images written in the open step.
    touched: TouchedImages,
    /// `touched` as it was when each step opened by `begin_step` or `step` began, with the
    /// depth of that step, innermost last, so cancelling a nested step restores it.
    saved: Vec<(usize, TouchedImages)>,
}

impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        self.model == other.model
    }
}

impl Eq for Document {}

impl Document {
    /// Creates an indexed document with one frame of 100 ms and no layers. Its palette has
    /// one color, transparent, which is also the transparent index 0.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::CanvasSize`] if `width` or `height` is 0 or above 65535, or
    /// the canvas has more than 64 Mi pixels.
    pub fn new(width: u32, height: u32) -> Result<Self, DocumentError> {
        Self::with_palette(width, height, Palette::one(Rgba8::TRANSPARENT), Some(0))
    }

    /// Creates an indexed document with a palette and a transparent index, one frame of
    /// 100 ms and no layers.
    ///
    /// The transparent index draws nothing, whatever color the palette has there. With
    /// `None` every index is a color, and indexed cels cannot grow, since growing needs
    /// empty pixels.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::CanvasSize`] if `width` or `height` is 0 or above 65535, or
    /// the canvas has more than 64 Mi pixels, and [`DocumentError::IndexOutOfPalette`] if
    /// `transparent` is not below the palette's color count.
    pub fn with_palette(
        width: u32,
        height: u32,
        palette: Palette,
        transparent: Option<u8>,
    ) -> Result<Self, DocumentError> {
        check_canvas_size(width, height)?;
        let colors = palette.colors().len();
        if let Some(index) = transparent.filter(|&i| usize::from(i) >= colors) {
            return Err(DocumentError::IndexOutOfPalette { index, colors });
        }
        let model = Model::new(width, height, palette, 1, transparent);
        Ok(Self::from_model(model, 2))
    }

    /// Wraps a model built by a file reader, with empty history. `next_id` must be greater
    /// than every id in the model.
    pub(crate) fn from_model(model: Model, next_id: u64) -> Self {
        Self {
            model,
            next_id,
            history: History::default(),
            touched: BTreeMap::new(),
            saved: Vec::new(),
        }
    }

    #[cfg(any(feature = "octo", test))]
    pub(crate) fn model(&self) -> &Model {
        &self.model
    }

    /// Returns the model for a history replay, which keeps its own undo stacks. The
    /// document must have no history of its own.
    #[cfg(feature = "octo")]
    pub(crate) fn model_mut(&mut self) -> &mut Model {
        self.history.lose_track();
        &mut self.model
    }

    /// Makes sure that `id` is not handed out.
    #[cfg(feature = "octo")]
    pub(crate) fn reserve_id(&mut self, id: u32) {
        self.next_id = self.next_id.max(u64::from(id) + 1);
    }

    /// Returns the next id the document hands out, above every id it has handed out.
    #[cfg(feature = "octo")]
    pub(crate) fn next_id(&self) -> u64 {
        self.next_id
    }

    /// Returns the canvas width in pixels.
    pub fn width(&self) -> u32 {
        self.model.width
    }

    /// Returns the canvas height in pixels.
    pub fn height(&self) -> u32 {
        self.model.height
    }

    /// Returns the number of frames, at least 1.
    pub fn frame_count(&self) -> usize {
        self.model.durations.len()
    }

    /// Returns a key that stays with `frame` while frames are added, removed and moved,
    /// or `None` if the frame does not exist. An editor keeps the key of its active frame
    /// to find that frame again after an edit, undo or redo.
    ///
    /// Keys are unique within one document. A frame that undo, redo or a failed
    /// [`step`](Self::step) adds back gets its old key again. Keys are not saved in files
    /// and not compared: documents with the same frames are equal whatever their keys.
    ///
    /// ```
    /// use octobit_core::Document;
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// doc.add_frame(1)?;
    /// let second = doc.frame_key(1);
    ///
    /// // A frame added in front moves the second frame to index 2.
    /// doc.add_frame(0)?;
    /// assert_eq!(doc.frame_key(2), second);
    /// assert_ne!(doc.frame_key(0), second);
    /// # Ok::<(), octobit_core::DocumentError>(())
    /// ```
    #[must_use]
    pub fn frame_key(&self, frame: usize) -> Option<u64> {
        self.model.frame_keys.get(frame)
    }

    /// Returns how long `frame` shows in milliseconds, or `None` if it does not exist.
    pub fn frame_duration(&self, frame: usize) -> Option<u32> {
        self.model.durations.get(frame).copied()
    }

    /// Returns the palette that indexed pixels refer to.
    pub fn palette(&self) -> &Palette {
        &self.model.palette
    }

    /// Returns the index that indexed pixels use for "no pixel", or `None` if every index is
    /// a color.
    pub fn transparent_index(&self) -> Option<u8> {
        self.model.transparent
    }

    /// Returns the color mode: the format a UI offers for new layers and for export.
    pub fn color_mode(&self) -> crate::PixelFormat {
        self.model.color_mode
    }

    /// Returns the layers at the root of the tree, bottom to top.
    pub fn roots(&self) -> &[LayerId] {
        &self.model.roots
    }

    /// Returns the layer with this id.
    pub fn layer(&self, id: LayerId) -> Option<&Layer> {
        self.model.layers.get(&id)
    }

    /// Composites `frame` inside `rect` and returns the pixels of the rectangle.
    ///
    /// A UI redraws only the rectangles that changes report.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] for a frame that does not exist,
    /// [`DocumentError::RectOutOfBounds`] for a rectangle outside the canvas and for an empty
    /// one, because a buffer cannot be empty, and [`DocumentError::Buffer`] if the pixels do
    /// not fit in memory.
    pub fn composite(&self, frame: usize, rect: Rect) -> Result<RgbaBuffer, DocumentError> {
        self.check_frame(frame)?;
        self.check_rect(rect)?;
        let bytes = crate::composite::composite(&self.model, frame, rect)?;
        Ok(RgbaBuffer::from_bytes(rect.width, rect.height, bytes)?)
    }

    /// Hands out the next id. An id is never handed out twice.
    fn new_id(&mut self) -> Result<u32, DocumentError> {
        let raw = u32::try_from(self.next_id)
            .ok()
            .filter(|&id| id < u32::MAX)
            .ok_or(DocumentError::IdsExhausted)?;
        self.next_id += 1;
        Ok(raw)
    }

    /// Checks that `count` more ids are left, so an edit that needs several fails before it
    /// changes anything.
    fn check_ids(&self, count: u64) -> Result<(), DocumentError> {
        if self.next_id.saturating_add(count) > u64::from(u32::MAX) {
            return Err(DocumentError::IdsExhausted);
        }
        Ok(())
    }

    fn get(&self, id: LayerId) -> Result<&Layer, DocumentError> {
        self.layer(id).ok_or(DocumentError::UnknownLayer(id))
    }

    fn pixels(&self, id: LayerId) -> Result<&Pixels, DocumentError> {
        match &self.get(id)?.content {
            Content::Pixel(pixels) => Ok(pixels),
            Content::Group => Err(DocumentError::NotPixelLayer(id)),
        }
    }

    /// Checks that an image that grows or is made to cover `area` stays within the image
    /// limit.
    fn check_image_area(&self, area: Area) -> Result<(), BufferError> {
        if area.pixels() > image_limit(self.model.canvas()) {
            let (width, height) = area.size()?;
            return Err(BufferError::TooLarge { width, height });
        }
        Ok(())
    }

    /// Checks that a layer takes pixel and cel changes and returns its format.
    fn check_writable(&self, id: LayerId) -> Result<crate::PixelFormat, DocumentError> {
        let format = self.pixels(id)?.format;
        if self.get(id)?.locked() {
            return Err(DocumentError::Locked(id));
        }
        Ok(format)
    }

    /// Returns the cel of a writable layer in an existing frame.
    fn existing_cel(&self, layer: LayerId, frame: usize) -> Result<CelData, DocumentError> {
        self.check_writable(layer)?;
        self.check_frame(frame)?;
        self.pixels(layer)?
            .cel(frame)
            .map(|(cel, _)| cel)
            .ok_or(DocumentError::NoCel { layer, frame })
    }

    fn frame_error(&self, frame: usize) -> DocumentError {
        DocumentError::FrameOutOfRange {
            frame,
            count: self.frame_count(),
        }
    }

    fn check_frame(&self, frame: usize) -> Result<(), DocumentError> {
        if frame < self.frame_count() {
            Ok(())
        } else {
            Err(self.frame_error(frame))
        }
    }

    /// Checks that a rectangle lies inside the canvas. An empty one fails.
    fn check_rect(&self, rect: Rect) -> Result<(), DocumentError> {
        if self.model.canvas().contains_rect(rect) {
            Ok(())
        } else {
            Err(DocumentError::RectOutOfBounds(rect))
        }
    }
}

/// Returns how many pixels an image that grows may hold on a canvas: four times the canvas
/// or 16 Mi, whichever is more, and at most 64 Mi.
fn image_limit(canvas: Area) -> i128 {
    canvas
        .pixels()
        .saturating_mul(4)
        .clamp(MIN_IMAGE_LIMIT, MAX_IMAGE_PIXELS)
}

/// Returns whether a rectangle has zero width or height.
fn is_empty(rect: Rect) -> bool {
    rect.width == 0 || rect.height == 0
}

/// Returns the top left corner of a cel's canvas area as its position, after checking that
/// the whole area has `i32` coordinates: x and y fit in `i32`, and x + width and y + height
/// are at most 2^31. Every cel keeps to this, so a writer can crop a cel and add the offset
/// without overflow.
pub(crate) fn position(area: Area) -> Result<(i32, i32), DocumentError> {
    const END: i64 = 1 << 31;
    let fits = |start: i64, len: i64| start.checked_add(len).is_some_and(|end| end <= END);
    match (i32::try_from(area.x), i32::try_from(area.y)) {
        (Ok(x), Ok(y)) if fits(area.x, area.width) && fits(area.y, area.height) => Ok((x, y)),
        _ => Err(DocumentError::PositionOutOfRange),
    }
}

/// Checks the canvas limits: 1 to 65535 pixels on a side and at most 64 Mi pixels.
pub(crate) fn check_canvas_size(width: u32, height: u32) -> Result<(), DocumentError> {
    let side = |v: u32| (1..=MAX_CANVAS_SIDE).contains(&v);
    if side(width) && side(height) && u64::from(width) * u64::from(height) <= MAX_CANVAS_PIXELS {
        Ok(())
    } else {
        Err(DocumentError::CanvasSize { width, height })
    }
}

/// Copies `area` out of a grid of `bpp` bytes per pixel that covers `grid`.
fn crop_grid(bytes: &[u8], grid: Area, area: Area, bpp: usize) -> Result<Vec<u8>, BufferError> {
    let (width, height) = area.size()?;
    let too_large = BufferError::TooLarge { width, height };
    let len = pixel_count(width, height)?
        .checked_mul(bpp)
        .ok_or(too_large.clone())?;
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| too_large)?;
    out.resize(len, 0);
    crate::image::for_overlap(&mut out, area, bpp, bytes, grid, bpp, |d, s| {
        d.copy_from_slice(s);
    });
    Ok(out)
}
