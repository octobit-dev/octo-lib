//! The state of a document without its history: layers, cels, images and the palette.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;

use super::{DEFAULT_DURATION, LayerId, LayerKind};
use crate::image::Area;
use crate::{BlendMode, Image, ImageId, Palette, PixelFormat};

/// Properties of a layer that history swaps as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Props {
    pub(crate) name: String,
    pub(crate) visible: bool,
    pub(crate) locked: bool,
    pub(crate) collapsed: bool,
    pub(crate) opacity: u8,
    pub(crate) blend: BlendMode,
}

impl Props {
    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            visible: true,
            locked: false,
            collapsed: false,
            opacity: 255,
            blend: BlendMode::Normal,
        }
    }
}

/// A cel as the document stores it: its id, which image it shows, where, and how opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CelData {
    /// The cel's id, from the same counter as layers, images and the palette. It stays when
    /// the cel moves or shows another image.
    pub(crate) id: u32,
    pub(crate) image: ImageId,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) opacity: u8,
}

impl CelData {
    pub(crate) fn new(id: u32, image: ImageId, x: i32, y: i32) -> Self {
        Self {
            id,
            image,
            x,
            y,
            opacity: 255,
        }
    }
}

/// The cels of a pixel layer by frame. Only frames with a cel take memory, so a document
/// with many layers and frames but few cels stays small.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Cels(BTreeMap<usize, CelData>);

impl Cels {
    /// Returns the cel of `frame`.
    pub(crate) fn get(&self, frame: usize) -> Option<CelData> {
        self.0.get(&frame).copied()
    }

    /// Returns how many frames have a cel.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Sets or removes the cel of `frame`.
    pub(crate) fn set(&mut self, frame: usize, cel: Option<CelData>) {
        match cel {
            Some(cel) => self.0.insert(frame, cel),
            None => self.0.remove(&frame),
        };
    }

    /// Returns the cels with their frames, in frame order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, CelData)> + '_ {
        self.0.iter().map(|(&frame, &cel)| (frame, cel))
    }

    /// Returns the cels with their frames, in frame order, to change them.
    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut CelData)> + '_ {
        self.0.iter_mut().map(|(&frame, cel)| (frame, cel))
    }

    /// Makes room for a frame at `index`: cels from `index` on move one frame later.
    pub(crate) fn insert_frame(&mut self, index: usize) {
        let later = self.0.split_off(&index);
        self.0
            .extend(later.into_iter().map(|(frame, cel)| (frame + 1, cel)));
    }

    /// Removes the frame at `index` and returns its cel: later cels move one frame earlier.
    pub(crate) fn remove_frame(&mut self, index: usize) -> Option<CelData> {
        let mut later = self.0.split_off(&index);
        let removed = later.remove(&index);
        self.0
            .extend(later.into_iter().map(|(frame, cel)| (frame - 1, cel)));
        removed
    }

    /// Moves the cel of frame `from` so it ends up at frame `to`, as removing the frame and
    /// inserting it again at `to` would.
    pub(crate) fn move_frame(&mut self, from: usize, to: usize) {
        let cel = self.remove_frame(from);
        self.insert_frame(to);
        self.set(to, cel);
    }

    /// Returns whether the frames in `range` all have the same cel or all have none.
    pub(crate) fn alike(&self, range: RangeInclusive<usize>) -> bool {
        if range.is_empty() {
            return true;
        }
        let frames = range.end().saturating_sub(*range.start()).saturating_add(1);
        let mut cels = self.0.range(range).map(|(_, cel)| cel);
        match cels.next() {
            None => true,
            Some(first) => {
                let mut count = 1;
                for cel in cels {
                    if cel != first {
                        return false;
                    }
                    count += 1;
                }
                count == frames
            }
        }
    }
}

/// The cels and images of a pixel layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pixels {
    pub(crate) format: PixelFormat,
    /// The cels by frame. Every frame of a cel exists in the document.
    pub(crate) cels: Cels,
    /// Every image that a cel in `cels` shows, and no other.
    pub(crate) images: BTreeMap<ImageId, Image>,
}

impl Pixels {
    pub(crate) fn new(format: PixelFormat) -> Self {
        Self {
            format,
            cels: Cels::default(),
            images: BTreeMap::new(),
        }
    }

    /// Returns the cel of `frame` and its image.
    pub(crate) fn cel(&self, frame: usize) -> Option<(CelData, &Image)> {
        let cel = self.cels.get(frame)?;
        Some((cel, self.images.get(&cel.image)?))
    }

    /// Returns the canvas area a cel covers, or an empty area if its image is missing.
    pub(crate) fn area(&self, cel: CelData) -> Area {
        self.images
            .get(&cel.image)
            .map_or(Area::new(0, 0, 0, 0), |image| at(cel, image))
    }

    /// Returns the frames whose cel shows `image`, with those cels.
    pub(crate) fn showing(&self, image: ImageId) -> impl Iterator<Item = (usize, CelData)> + '_ {
        self.cels.iter().filter(move |(_, cel)| cel.image == image)
    }
}

/// Returns the canvas area of a cel's image.
pub(crate) fn at(cel: CelData, image: &Image) -> Area {
    image.area_at(i64::from(cel.x), i64::from(cel.y))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Content {
    Pixel(Pixels),
    Group,
}

/// One layer of a [`Document`](crate::Document): a pixel layer or a group, with its place in
/// the tree.
///
/// Children are listed bottom to top. The children of a group are composited inside it. A
/// pixel layer may have children too, as in Studio: they are clipped to its pixels, so they
/// show only where the layer itself is not transparent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub(crate) id: LayerId,
    pub(crate) props: Props,
    pub(crate) content: Content,
    pub(crate) parent: Option<LayerId>,
    pub(crate) children: Vec<LayerId>,
}

impl Layer {
    /// Returns the id of the layer.
    pub fn id(&self) -> LayerId {
        self.id
    }

    /// Returns the name of the layer.
    pub fn name(&self) -> &str {
        &self.props.name
    }

    /// Returns whether the layer is shown. Hidden layers and their children are not
    /// composited.
    pub fn visible(&self) -> bool {
        self.props.visible
    }

    /// Returns whether the layer is locked against pixel and cel changes.
    pub fn locked(&self) -> bool {
        self.props.locked
    }

    /// Returns whether a UI shows the layer's children folded. Compositing ignores it.
    pub fn collapsed(&self) -> bool {
        self.props.collapsed
    }

    /// Returns the opacity, from 0 (transparent) to 255 (opaque).
    pub fn opacity(&self) -> u8 {
        self.props.opacity
    }

    /// Returns how the layer mixes with what is below it, as
    /// [`Document::set_blend_mode`](crate::Document::set_blend_mode) describes.
    pub fn blend_mode(&self) -> BlendMode {
        self.props.blend
    }

    /// Returns whether the layer holds pixels or is a group.
    pub fn kind(&self) -> LayerKind {
        match self.content {
            Content::Pixel(_) => LayerKind::Pixel,
            Content::Group => LayerKind::Group,
        }
    }

    /// Returns the pixel format of a pixel layer, or `None` for a group.
    pub fn format(&self) -> Option<PixelFormat> {
        match &self.content {
            Content::Pixel(pixels) => Some(pixels.format),
            Content::Group => None,
        }
    }

    /// Returns the parent layer, or `None` at the root of the tree.
    pub fn parent(&self) -> Option<LayerId> {
        self.parent
    }

    /// Returns the child layers, bottom to top.
    pub fn children(&self) -> &[LayerId] {
        &self.children
    }

    /// Returns the cel in `frame`, or `None` for groups, frames without a cel and frames that
    /// do not exist. The cel borrows its image, so reading its pixels copies nothing.
    pub fn cel(&self, frame: usize) -> Option<Cel<'_>> {
        match &self.content {
            Content::Pixel(pixels) => pixels.cel(frame).map(|(data, image)| Cel { data, image }),
            Content::Group => None,
        }
    }
}

/// Identifies a [`Cel`] of a [`Document`](crate::Document).
///
/// Cels take their ids from the same sequence as layers and images, and an id is never
/// reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CelId(u32);

impl CelId {
    /// Creates an id from its number, for example one that crossed a language boundary.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the number of the id.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for CelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The cel of a pixel layer in one frame: an image placed on the canvas with an opacity.
///
/// Returned by [`Layer::cel`]. Cels whose [`image_id`](Self::image_id) is the same are
/// linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cel<'a> {
    data: CelData,
    image: &'a Image,
}

impl<'a> Cel<'a> {
    /// Returns the id of the cel, from the same sequence as layers and images. It stays
    /// when the cel moves or shows another image, and names the cel in the history log of
    /// a `.octo` file.
    pub fn id(&self) -> CelId {
        CelId(self.data.id)
    }

    /// Returns the id of the image the cel shows.
    pub fn image_id(&self) -> ImageId {
        self.data.image
    }

    /// Returns the image the cel shows.
    pub fn image(&self) -> &'a Image {
        self.image
    }

    /// Returns the canvas column of the image's left edge. It may be negative.
    pub fn x(&self) -> i32 {
        self.data.x
    }

    /// Returns the canvas row of the image's top edge. It may be negative.
    pub fn y(&self) -> i32 {
        self.data.y
    }

    /// Returns the width of the image.
    pub fn width(&self) -> u32 {
        self.image.width()
    }

    /// Returns the height of the image.
    pub fn height(&self) -> u32 {
        self.image.height()
    }

    /// Returns the cel opacity, from 0 to 255. It multiplies the layer opacity.
    pub fn opacity(&self) -> u8 {
        self.data.opacity
    }
}

/// Keys that stay with frames while frames are added, removed and moved, so a caller can
/// follow a frame. A frame that comes back by undo, redo or a failed step gets its old key
/// back, since the edit that adds it again keeps the key.
///
/// Keys are not content: any two key lists are equal, so two documents with the same
/// frames compare equal whatever their keys.
#[derive(Debug, Clone)]
pub(crate) struct FrameKeys {
    keys: Vec<u64>,
    /// The next key to hand out. 2^64 frames are never added, so keys do not repeat.
    next: u64,
}

impl FrameKeys {
    /// Returns keys 0 to `count - 1`, for a new or loaded document.
    pub(crate) fn new(count: usize) -> Self {
        let next = u64::try_from(count).unwrap_or(u64::MAX);
        Self {
            keys: (0..next).collect(),
            next,
        }
    }

    pub(crate) fn get(&self, frame: usize) -> Option<u64> {
        self.keys.get(frame).copied()
    }

    /// Gives a frame at `index` the key `key`, or a new key for `None`. `index` is clamped
    /// to the end. A kept key is one that [`remove`](Self::remove) returned, so it is not in
    /// the list.
    pub(crate) fn insert(&mut self, index: usize, key: Option<u64>) {
        let index = index.min(self.keys.len());
        let key = key.unwrap_or_else(|| {
            let key = self.next;
            self.next = self.next.wrapping_add(1);
            key
        });
        self.keys.insert(index, key);
    }

    /// Removes the key of the frame at `index` and returns it.
    pub(crate) fn remove(&mut self, index: usize) -> Option<u64> {
        (index < self.keys.len()).then(|| self.keys.remove(index))
    }

    pub(crate) fn move_frame(&mut self, from: usize, to: usize) {
        if from < self.keys.len() && to < self.keys.len() {
            let key = self.keys.remove(from);
            self.keys.insert(to, key);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.keys.len()
    }
}

impl PartialEq for FrameKeys {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for FrameKeys {}

/// The state of a document without its history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Model {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) durations: Vec<u32>,
    /// One key per frame, see [`Document::frame_key`](super::Document::frame_key).
    pub(crate) frame_keys: FrameKeys,
    pub(crate) roots: Vec<LayerId>,
    pub(crate) layers: BTreeMap<LayerId, Layer>,
    pub(crate) palette: Palette,
    /// The id of the palette, from the same counter as layers, so a `.octo` version 2 file
    /// can name it.
    pub(crate) palette_id: u32,
    pub(crate) transparent: Option<u8>,
    pub(crate) color_mode: PixelFormat,
}

impl Model {
    /// Creates an indexed model with one frame of 100 ms and no layers.
    pub(crate) fn new(
        width: u32,
        height: u32,
        palette: Palette,
        palette_id: u32,
        transparent: Option<u8>,
    ) -> Self {
        Self {
            width,
            height,
            durations: vec![DEFAULT_DURATION],
            frame_keys: FrameKeys::new(1),
            roots: Vec::new(),
            layers: BTreeMap::new(),
            palette,
            palette_id,
            transparent,
            color_mode: PixelFormat::Indexed,
        }
    }

    pub(crate) fn canvas(&self) -> Area {
        Area::new(0, 0, i64::from(self.width), i64::from(self.height))
    }

    /// Returns the byte of an empty indexed pixel. Without a transparent index, no pixel is
    /// empty, and callers write over every byte they fill.
    pub(crate) fn empty_byte(&self) -> u8 {
        self.transparent.unwrap_or(0)
    }

    pub(crate) fn pixels(&self, layer: LayerId) -> Option<&Pixels> {
        match &self.layers.get(&layer)?.content {
            Content::Pixel(pixels) => Some(pixels),
            Content::Group => None,
        }
    }

    pub(crate) fn pixels_mut(&mut self, layer: LayerId) -> Option<&mut Pixels> {
        match &mut self.layers.get_mut(&layer)?.content {
            Content::Pixel(pixels) => Some(pixels),
            Content::Group => None,
        }
    }

    /// Returns every cel of every pixel layer with the canvas area it covers.
    pub(crate) fn cels(&self) -> impl Iterator<Item = (CelData, Area)> + '_ {
        self.layers.values().flat_map(|layer| {
            let pixels = match &layer.content {
                Content::Pixel(pixels) => Some(pixels),
                Content::Group => None,
            };
            pixels
                .into_iter()
                .flat_map(|p| p.cels.iter().map(move |(_, cel)| (cel, p.area(cel))))
        })
    }

    /// Returns the smallest index that an indexed pixel uses and that a palette of `colors`
    /// colors with this transparent index would not allow.
    pub(crate) fn first_invalid_index(&self, colors: usize, transparent: Option<u8>) -> Option<u8> {
        let mut used = [false; 256];
        for layer in self.layers.values() {
            let Content::Pixel(pixels) = &layer.content else {
                continue;
            };
            if pixels.format != PixelFormat::Indexed {
                continue;
            }
            for image in pixels.images.values() {
                for &index in image.bytes() {
                    used[usize::from(index)] = true;
                }
            }
        }
        (0..=u8::MAX).find(|&index| {
            used[usize::from(index)] && usize::from(index) >= colors && Some(index) != transparent
        })
    }

    pub(crate) fn list(&self, parent: Option<LayerId>) -> Option<&Vec<LayerId>> {
        match parent {
            None => Some(&self.roots),
            Some(id) => self.layers.get(&id).map(|layer| &layer.children),
        }
    }

    fn list_mut(&mut self, parent: Option<LayerId>) -> Option<&mut Vec<LayerId>> {
        match parent {
            None => Some(&mut self.roots),
            Some(id) => self.layers.get_mut(&id).map(|layer| &mut layer.children),
        }
    }

    /// Returns the parent of a layer and its index in the parent's list.
    pub(crate) fn position(&self, id: LayerId) -> Option<(Option<LayerId>, usize)> {
        let parent = self.layers.get(&id)?.parent;
        let index = self.list(parent)?.iter().position(|&l| l == id)?;
        Some((parent, index))
    }

    /// Removes a layer and its subtree. Returns where it was and its nodes, root first.
    pub(crate) fn detach(&mut self, id: LayerId) -> Option<(Option<LayerId>, usize, Vec<Layer>)> {
        let (parent, index) = self.position(id)?;
        self.list_mut(parent)?.remove(index);
        let mut nodes = Vec::new();
        let mut pending = vec![id];
        while let Some(next) = pending.pop() {
            if let Some(node) = self.layers.remove(&next) {
                pending.extend(node.children.iter().rev());
                nodes.push(node);
            }
        }
        Some((parent, index, nodes))
    }

    /// Inserts nodes from [`detach`](Self::detach) into the list of `parent` at `index`.
    pub(crate) fn attach(&mut self, parent: Option<LayerId>, index: usize, nodes: Vec<Layer>) {
        let Some(root) = nodes.first().map(|node| node.id) else {
            return;
        };
        for mut node in nodes {
            if node.id == root {
                node.parent = parent;
            }
            self.layers.insert(node.id, node);
        }
        if let Some(list) = self.list_mut(parent) {
            let index = index.min(list.len());
            list.insert(index, root);
        }
    }

    /// Moves a layer to `index` in the list of `parent`, counted without the layer. Returns
    /// where it was.
    pub(crate) fn relocate(
        &mut self,
        id: LayerId,
        parent: Option<LayerId>,
        index: usize,
    ) -> Option<(Option<LayerId>, usize)> {
        let (old_parent, old_index) = self.position(id)?;
        self.list(parent)?;
        self.list_mut(old_parent)?.remove(old_index);
        let list = self.list_mut(parent)?;
        let index = index.min(list.len());
        list.insert(index, id);
        if let Some(node) = self.layers.get_mut(&id) {
            node.parent = parent;
        }
        Some((old_parent, old_index))
    }

    /// Returns the depth of a layer, 1 at the root, or 0 for `None`.
    pub(crate) fn depth(&self, id: Option<LayerId>) -> usize {
        let mut depth = 0;
        let mut current = id;
        while let Some(node) = current.and_then(|id| self.layers.get(&id)) {
            depth += 1;
            current = node.parent;
        }
        depth
    }

    /// Returns the number of levels of a subtree, 1 for a layer without children.
    pub(crate) fn height(&self, id: LayerId) -> usize {
        let Some(node) = self.layers.get(&id) else {
            return 0;
        };
        1 + node
            .children
            .iter()
            .map(|&child| self.height(child))
            .max()
            .unwrap_or(0)
    }

    /// Returns whether `id` is `root` or lies inside the subtree of `root`.
    pub(crate) fn in_subtree(&self, id: LayerId, root: LayerId) -> bool {
        let mut current = Some(id);
        while let Some(layer) = current {
            if layer == root {
                return true;
            }
            current = self.layers.get(&layer).and_then(|node| node.parent);
        }
        false
    }

    /// Returns every layer in the order of Studio's layer panel: top to bottom, each layer
    /// before its children.
    pub(crate) fn panel_order(&self) -> Vec<LayerId> {
        fn visit(model: &Model, list: &[LayerId], out: &mut Vec<LayerId>) {
            for &id in list.iter().rev() {
                out.push(id);
                if let Some(node) = model.layers.get(&id) {
                    visit(model, &node.children, out);
                }
            }
        }
        let mut out = Vec::with_capacity(self.layers.len());
        visit(self, &self.roots, &mut out);
        out
    }
}
