//! Documents: a canvas with frames and a tree of layers, compositing and history.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::composite;
use crate::history::{Edit, History, apply_step};
use crate::indexed::pixel_count;
use crate::{BufferError, Rect, Rgba8, RgbaBuffer};

/// Duration of a new frame in milliseconds.
pub(crate) const DEFAULT_DURATION: u32 = 100;

/// Deepest nesting of layers: a layer at the root has depth 1.
pub(crate) const MAX_DEPTH: usize = 32;

/// Identifies a layer of a [`Document`].
///
/// The document hands out ids in increasing order, starting at 1, and never reuses one, so an
/// id stays valid as long as its layer exists, also across undo and redo. Once it has handed
/// out `u32::MAX`, adding a layer fails with [`DocumentError::IdsExhausted`].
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
pub enum LayerKind {
    /// Pixels: one cel per frame, each of the canvas size.
    Pixel,
    /// No pixels of its own, only child layers.
    Group,
}

/// Which way [`Document::flip_layer`] mirrors a cel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Flip {
    /// Mirrors left and right.
    Horizontal,
    /// Mirrors top and bottom.
    Vertical,
}

/// Where [`Document::add_layer`], [`Document::add_group`] and [`Document::move_layer`] put
/// a layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

/// What an operation, undo or redo changed, so a UI knows what to redraw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Change {
    /// Pixels of one cel changed inside a rectangle.
    Pixels {
        /// The pixel layer.
        layer: LayerId,
        /// The frame of the cel.
        frame: usize,
        /// The changed rectangle.
        rect: Rect,
    },
    /// Properties of one layer changed: name, visibility, lock, collapsed state or opacity.
    Layer(LayerId),
    /// The layer tree changed: layers were added, removed, moved, merged or grouped. Every
    /// frame may look different.
    Layers,
    /// Frames were added, removed or moved, or a duration changed.
    Frames,
    /// The canvas size changed, and with it every cel.
    Canvas,
}

/// Errors from changing or reading a [`Document`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentError {
    /// No layer has this id.
    UnknownLayer(LayerId),
    /// The operation needs a pixel layer, and this layer is a group.
    NotPixelLayer(LayerId),
    /// The layer is locked and does not accept pixel changes.
    Locked(LayerId),
    /// The frame does not exist.
    FrameOutOfRange {
        /// The requested frame.
        frame: usize,
        /// Number of frames in the document.
        count: usize,
    },
    /// The rectangle reaches outside the canvas, or is empty where pixels are returned.
    RectOutOfBounds(Rect),
    /// The layer would be placed relative to itself or inside its own subtree.
    InvalidMove(LayerId),
    /// The layers would be nested deeper than 32 levels.
    TooDeep,
    /// The only frame of a document cannot be removed.
    LastFrame,
    /// Merging or grouping needs at least two different layers, none inside another.
    InvalidSelection,
    /// The layer has no sibling below it to merge into.
    NothingBelow(LayerId),
    /// A buffer could not be created, or pixel data has the wrong length.
    Buffer(BufferError),
    /// Every layer id up to `u32::MAX` has been handed out, so no new layer can be added.
    IdsExhausted,
}

impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownLayer(id) => write!(f, "no layer has id {id}"),
            Self::NotPixelLayer(id) => write!(f, "layer {id} is a group, not a pixel layer"),
            Self::Locked(id) => write!(f, "layer {id} is locked"),
            Self::FrameOutOfRange { frame, count } => {
                write!(f, "frame {frame} does not exist, the document has {count}")
            }
            Self::RectOutOfBounds(r) => write!(
                f,
                "rectangle {}x{} at ({}, {}) is outside the canvas or empty",
                r.width, r.height, r.x, r.y
            ),
            Self::InvalidMove(id) => {
                write!(
                    f,
                    "layer {id} cannot be placed relative to itself or its subtree"
                )
            }
            Self::TooDeep => write!(f, "layers cannot be nested deeper than {MAX_DEPTH} levels"),
            Self::LastFrame => write!(f, "the only frame cannot be removed"),
            Self::InvalidSelection => write!(
                f,
                "the operation needs at least two different layers, none inside another"
            ),
            Self::NothingBelow(id) => write!(f, "layer {id} has no layer below it"),
            Self::Buffer(error) => write!(f, "invalid pixels: {error}"),
            Self::IdsExhausted => write!(f, "every layer id has been used"),
        }
    }
}

impl std::error::Error for DocumentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Buffer(error) => Some(error),
            _ => None,
        }
    }
}

impl From<BufferError> for DocumentError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}

/// Properties of a layer that history swaps as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Props {
    pub(crate) name: String,
    pub(crate) visible: bool,
    pub(crate) locked: bool,
    pub(crate) collapsed: bool,
    pub(crate) opacity: u8,
}

impl Props {
    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            visible: true,
            locked: false,
            collapsed: false,
            opacity: 255,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Content {
    Pixel(Vec<RgbaBuffer>),
    Group,
}

/// One layer of a [`Document`]: a pixel layer or a group, with its place in the tree.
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

    /// Returns whether the layer is locked against pixel changes.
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

    /// Returns whether the layer holds pixels or is a group.
    pub fn kind(&self) -> LayerKind {
        match self.content {
            Content::Pixel(_) => LayerKind::Pixel,
            Content::Group => LayerKind::Group,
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

    /// Returns the pixels of a pixel layer in `frame`, or `None` for groups and frames that
    /// do not exist.
    pub fn cel(&self, frame: usize) -> Option<&RgbaBuffer> {
        match &self.content {
            Content::Pixel(cels) => cels.get(frame),
            Content::Group => None,
        }
    }
}

/// The state of a document without its history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Model {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) durations: Vec<u32>,
    pub(crate) roots: Vec<LayerId>,
    pub(crate) layers: BTreeMap<LayerId, Layer>,
}

impl Model {
    fn list(&self, parent: Option<LayerId>) -> Option<&Vec<LayerId>> {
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
    fn position(&self, id: LayerId) -> Option<(Option<LayerId>, usize)> {
        let parent = self.layers.get(&id)?.parent;
        let index = self.list(parent)?.iter().position(|&l| l == id)?;
        Some((parent, index))
    }

    pub(crate) fn cel_mut(&mut self, layer: LayerId, frame: usize) -> Option<&mut RgbaBuffer> {
        match &mut self.layers.get_mut(&layer)?.content {
            Content::Pixel(cels) => cels.get_mut(frame),
            Content::Group => None,
        }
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
    fn depth(&self, id: Option<LayerId>) -> usize {
        let mut depth = 0;
        let mut current = id;
        while let Some(node) = current.and_then(|id| self.layers.get(&id)) {
            depth += 1;
            current = node.parent;
        }
        depth
    }

    /// Returns the number of levels of a subtree, 1 for a layer without children.
    fn height(&self, id: LayerId) -> usize {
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
    fn in_subtree(&self, id: LayerId, root: LayerId) -> bool {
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

    fn transparent_cel(&self) -> Result<RgbaBuffer, BufferError> {
        RgbaBuffer::new(self.width, self.height, Rgba8::TRANSPARENT)
    }
}

/// A pixel art document: a canvas size, frames, a tree of layers and the history of changes.
///
/// # Layers
///
/// Layers form a tree. Every list of layers, the root list and the children of a layer, is
/// ordered bottom to top: index 0 is drawn first and lies at the bottom, the last index lies
/// on top. Studio stores the same lists top to bottom. A pixel layer has one cel per frame,
/// an [`RgbaBuffer`] of the canvas size with straight-alpha sRGB colors.
///
/// # Compositing
///
/// [`composite`](Self::composite) blends visible layers bottom to top with integer
/// source-over arithmetic, the same on every target. A layer's opacity multiplies its alpha.
/// A group below full opacity is composited on its own and then blended with its opacity, as
/// Studio does; a group at full opacity draws its children directly, which gives the same
/// colors up to rounding. Hidden layers and their subtrees are skipped.
///
/// # History
///
/// Every method that changes the document records one undo step, and
/// [`undo`](Self::undo) and [`redo`](Self::redo) report what they changed. Changes between
/// [`begin_step`](Self::begin_step) and [`end_step`](Self::end_step), for example the pixel
/// writes of one stroke, form one step. Pixel changes store only the changed rectangle.
/// History keeps 50 steps unless [`set_history_limit`](Self::set_history_limit) says
/// otherwise.
///
/// Two documents are equal when their size, frames and layers are equal. History is not
/// compared.
///
/// ```
/// use octobit_core::{Document, Place, Rect};
///
/// let mut doc = Document::new(4, 4)?;
/// let layer = doc.add_layer("ink", Place::Top)?;
/// let dot = Rect { x: 1, y: 1, width: 1, height: 1 };
/// doc.write_pixels(layer, 0, dot, &[255, 0, 0, 255])?;
/// assert_eq!(doc.composite(0, dot)?.as_bytes(), &[255, 0, 0, 255]);
///
/// doc.undo();
/// assert_eq!(doc.composite(0, dot)?.as_bytes(), &[0, 0, 0, 0]);
/// # Ok::<(), octobit_core::DocumentError>(())
/// ```
#[derive(Debug, Clone)]
pub struct Document {
    model: Model,
    /// The next layer id to hand out. Past `u32::MAX`, ids are exhausted.
    next_id: u64,
    history: History,
}

impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        self.model == other.model
    }
}

impl Eq for Document {}

impl Document {
    /// Creates a document with one frame of 100 ms and no layers.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::Buffer`] if `width` or `height` is zero or a cel of this size
    /// would not fit in memory.
    pub fn new(width: u32, height: u32) -> Result<Self, DocumentError> {
        check_canvas_size(width, height)?;
        Ok(Self::from_model(
            Model {
                width,
                height,
                durations: vec![DEFAULT_DURATION],
                roots: Vec::new(),
                layers: BTreeMap::new(),
            },
            1,
        ))
    }

    /// Wraps a model built by a file reader, with empty history. `next_id` must be greater
    /// than every layer id in the model.
    pub(crate) fn from_model(model: Model, next_id: u64) -> Self {
        Self {
            model,
            next_id,
            history: History::default(),
        }
    }

    #[cfg(feature = "octo")]
    pub(crate) fn model(&self) -> &Model {
        &self.model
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

    /// Returns how long `frame` shows in milliseconds, or `None` if it does not exist.
    pub fn frame_duration(&self, frame: usize) -> Option<u32> {
        self.model.durations.get(frame).copied()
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
        if is_empty(rect) {
            return Err(DocumentError::RectOutOfBounds(rect));
        }
        self.check_rect(rect)?;
        let bytes = composite::composite(&self.model, frame, rect)?;
        Ok(RgbaBuffer::from_bytes(rect.width, rect.height, bytes)?)
    }

    /// Adds an empty pixel layer with one transparent cel per frame and returns its id.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if `place` names a missing layer,
    /// [`DocumentError::TooDeep`] beyond 32 levels, [`DocumentError::Buffer`] if the cels do
    /// not fit in memory and [`DocumentError::IdsExhausted`] if no id is left.
    pub fn add_layer(&mut self, name: &str, place: Place) -> Result<LayerId, DocumentError> {
        let cels = (0..self.frame_count())
            .map(|_| self.model.transparent_cel())
            .collect::<Result<Vec<_>, _>>()?;
        self.add(name, place, Content::Pixel(cels))
    }

    /// Adds an empty group and returns its id.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if `place` names a missing layer,
    /// [`DocumentError::TooDeep`] beyond 32 levels and [`DocumentError::IdsExhausted`] if no
    /// id is left.
    pub fn add_group(&mut self, name: &str, place: Place) -> Result<LayerId, DocumentError> {
        self.add(name, place, Content::Group)
    }

    fn add(
        &mut self,
        name: &str,
        place: Place,
        content: Content,
    ) -> Result<LayerId, DocumentError> {
        let (parent, index) = self.resolve(place)?;
        if self.model.depth(parent) + 1 > MAX_DEPTH {
            return Err(DocumentError::TooDeep);
        }
        let id = self.new_id()?;
        let layer = Layer {
            id,
            props: Props::new(name),
            content,
            parent,
            children: Vec::new(),
        };
        self.record(Edit::Attach {
            parent,
            index,
            nodes: vec![layer],
        });
        Ok(id)
    }

    /// Hands out the next layer id. An id is never handed out twice.
    fn new_id(&mut self) -> Result<LayerId, DocumentError> {
        let raw = u32::try_from(self.next_id).map_err(|_| DocumentError::IdsExhausted)?;
        self.next_id += 1;
        Ok(LayerId(raw))
    }

    /// Removes a layer with all its children.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn remove_layer(&mut self, id: LayerId) -> Result<Change, DocumentError> {
        self.get(id)?;
        Ok(self.record(Edit::Detach { layer: id }))
    }

    /// Moves a layer with its children to another place in the tree.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if a layer does not exist,
    /// [`DocumentError::InvalidMove`] if `place` names the layer itself or a layer inside it
    /// and [`DocumentError::TooDeep`] beyond 32 levels.
    pub fn move_layer(&mut self, id: LayerId, place: Place) -> Result<Change, DocumentError> {
        self.get(id)?;
        let target = match place {
            Place::Above(t) | Place::Below(t) | Place::Inside(t) => Some(t),
            Place::Top => None,
        };
        if let Some(target) = target {
            self.get(target)?;
            if self.model.in_subtree(target, id) {
                return Err(DocumentError::InvalidMove(id));
            }
        }
        let (parent, mut index) = self.resolve(place)?;
        let current = self.model.position(id);
        if let Some((old_parent, old_index)) = current
            && old_parent == parent
            && old_index < index
        {
            index -= 1;
        }
        if self.model.depth(parent) + self.model.height(id) > MAX_DEPTH {
            return Err(DocumentError::TooDeep);
        }
        if current == Some((parent, index)) {
            return Ok(Change::Layers);
        }
        Ok(self.record(Edit::Move {
            layer: id,
            parent,
            index,
        }))
    }

    /// Renames a layer.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn rename_layer(&mut self, id: LayerId, name: &str) -> Result<Change, DocumentError> {
        self.set_props(id, |props| props.name = name.to_owned())
    }

    /// Shows or hides a layer.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_visible(&mut self, id: LayerId, visible: bool) -> Result<Change, DocumentError> {
        self.set_props(id, |props| props.visible = visible)
    }

    /// Locks a layer against pixel changes, or unlocks it.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_locked(&mut self, id: LayerId, locked: bool) -> Result<Change, DocumentError> {
        self.set_props(id, |props| props.locked = locked)
    }

    /// Folds or unfolds a layer's children in a UI. Compositing ignores it.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_collapsed(&mut self, id: LayerId, collapsed: bool) -> Result<Change, DocumentError> {
        self.set_props(id, |props| props.collapsed = collapsed)
    }

    /// Sets the opacity of a layer, from 0 (transparent) to 255 (opaque).
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_opacity(&mut self, id: LayerId, opacity: u8) -> Result<Change, DocumentError> {
        self.set_props(id, |props| props.opacity = opacity)
    }

    /// Changes properties of a layer. A change to the same values records no step.
    fn set_props(
        &mut self,
        id: LayerId,
        change: impl FnOnce(&mut Props),
    ) -> Result<Change, DocumentError> {
        let mut props = self.get(id)?.props.clone();
        change(&mut props);
        if props == self.get(id)?.props {
            return Ok(Change::Layer(id));
        }
        Ok(self.record(Edit::Props { layer: id, props }))
    }

    /// Inserts an empty frame of 100 ms at `index`, from 0 to the frame count.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] if `index` is greater than the frame count
    /// and [`DocumentError::Buffer`] if the new cels do not fit in memory.
    pub fn add_frame(&mut self, index: usize) -> Result<Change, DocumentError> {
        if index > self.frame_count() {
            return Err(self.frame_error(index));
        }
        let mut cels = Vec::new();
        for (id, layer) in &self.model.layers {
            if let Content::Pixel(_) = layer.content {
                cels.push((*id, self.model.transparent_cel()?));
            }
        }
        Ok(self.record(Edit::InsertFrame {
            index,
            duration: DEFAULT_DURATION,
            cels,
        }))
    }

    /// Removes a frame and its cels.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] for a missing frame and
    /// [`DocumentError::LastFrame`] if it is the only one.
    pub fn remove_frame(&mut self, index: usize) -> Result<Change, DocumentError> {
        self.check_frame(index)?;
        if self.frame_count() == 1 {
            return Err(DocumentError::LastFrame);
        }
        Ok(self.record(Edit::RemoveFrame { index }))
    }

    /// Moves a frame and its cels so it ends up at index `to`.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] if either frame does not exist.
    pub fn move_frame(&mut self, from: usize, to: usize) -> Result<Change, DocumentError> {
        self.check_frame(from)?;
        self.check_frame(to)?;
        if from == to {
            return Ok(Change::Frames);
        }
        Ok(self.record(Edit::MoveFrame { from, to }))
    }

    /// Sets how long a frame shows, in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] if the frame does not exist.
    pub fn set_frame_duration(
        &mut self,
        frame: usize,
        duration: u32,
    ) -> Result<Change, DocumentError> {
        self.check_frame(frame)?;
        if self.frame_duration(frame) == Some(duration) {
            return Ok(Change::Frames);
        }
        Ok(self.record(Edit::Duration { frame, duration }))
    }

    /// Replaces the pixels of `rect` in one cel with `bytes`, RGBA row by row.
    ///
    /// An empty `rect`, with zero width or height, is valid at any position. It changes
    /// nothing and records no step, like [`IndexedBuffer::diff_rect`](crate::IndexedBuffer::diff_rect).
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`] for a group,
    /// [`DocumentError::Locked`] for a locked layer, [`DocumentError::FrameOutOfRange`],
    /// [`DocumentError::RectOutOfBounds`] for a rectangle outside the canvas and
    /// [`DocumentError::Buffer`] if `bytes` does not hold `width * height * 4` bytes.
    pub fn write_pixels(
        &mut self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
        bytes: &[u8],
    ) -> Result<Change, DocumentError> {
        self.check_writable(layer)?;
        self.check_frame(frame)?;
        if !is_empty(rect) {
            self.check_rect(rect)?;
        }
        // Inside the canvas, so the length fits in memory, as Document::new checked.
        let expected = rect.width as usize * rect.height as usize * 4;
        if bytes.len() != expected {
            return Err(BufferError::LengthMismatch {
                expected,
                actual: bytes.len(),
            }
            .into());
        }
        if is_empty(rect) {
            return Ok(Change::Pixels { layer, frame, rect });
        }
        Ok(self.record(Edit::Pixels {
            layer,
            frame,
            rect,
            bytes: bytes.to_vec(),
        }))
    }

    /// Mirrors the cel of a pixel layer in one frame.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`] and [`DocumentError::FrameOutOfRange`].
    pub fn flip_layer(
        &mut self,
        layer: LayerId,
        frame: usize,
        flip: Flip,
    ) -> Result<Change, DocumentError> {
        self.check_writable(layer)?;
        self.check_frame(frame)?;
        let cel = self.get(layer)?.cel(frame).ok_or(self.frame_error(frame))?;
        let row_len = cel.width() as usize * 4;
        let rows = cel.as_bytes().chunks_exact(row_len);
        let bytes: Vec<u8> = match flip {
            Flip::Horizontal => rows
                .flat_map(|row| row.as_chunks::<4>().0.iter().rev().flatten().copied())
                .collect(),
            Flip::Vertical => rows.rev().flatten().copied().collect(),
        };
        Ok(self.record(Edit::Pixels {
            layer,
            frame,
            rect: self.full_rect(),
            bytes,
        }))
    }

    /// Merges layers like Studio: the lowest one in the layer panel receives the others.
    ///
    /// Panel order lists layers top to bottom with each layer before its children. The other
    /// layers are drawn onto the lowest one in every frame, bottom to top, each with its own
    /// opacity; hidden ones are skipped. Then they are removed with their children. The
    /// receiving layer keeps its name, opacity and visibility.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::InvalidSelection`] for fewer than two different layers or if
    /// one contains another, [`DocumentError::UnknownLayer`],
    /// [`DocumentError::NotPixelLayer`] if a layer is a group and [`DocumentError::Locked`]
    /// if the receiving layer is locked.
    pub fn merge_layers(&mut self, ids: &[LayerId]) -> Result<Change, DocumentError> {
        let selected = self.selection(ids)?;
        for &id in &selected {
            if self.get(id)?.kind() != LayerKind::Pixel {
                return Err(DocumentError::NotPixelLayer(id));
            }
        }
        let (&target, sources) = selected
            .split_last()
            .ok_or(DocumentError::InvalidSelection)?;
        self.check_writable(target)?;

        let mut merged = Vec::with_capacity(self.frame_count());
        for frame in 0..self.frame_count() {
            let mut bytes = self
                .get(target)?
                .cel(frame)
                .map(|cel| cel.as_bytes().to_vec())
                .unwrap_or_default();
            for &source in sources.iter().rev() {
                let layer = self.get(source)?;
                if let (true, Some(cel)) = (layer.visible(), layer.cel(frame)) {
                    composite::blend(&mut bytes, cel.as_bytes(), layer.opacity());
                }
            }
            merged.push(bytes);
        }

        let rect = self.full_rect();
        self.history.begin();
        for (frame, bytes) in merged.into_iter().enumerate() {
            self.record(Edit::Pixels {
                layer: target,
                frame,
                rect,
                bytes,
            });
        }
        for &source in sources {
            self.record(Edit::Detach { layer: source });
        }
        self.history.end();
        Ok(Change::Layers)
    }

    /// Merges a layer into the sibling directly below it, as
    /// [`merge_layers`](Self::merge_layers) does with the two.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::NothingBelow`] if the layer is the lowest in its list, and
    /// the errors of [`merge_layers`](Self::merge_layers).
    pub fn merge_down(&mut self, id: LayerId) -> Result<Change, DocumentError> {
        self.get(id)?;
        let below = self
            .model
            .position(id)
            .and_then(|(parent, index)| {
                let index = index.checked_sub(1)?;
                self.model.list(parent)?.get(index).copied()
            })
            .ok_or(DocumentError::NothingBelow(id))?;
        self.merge_layers(&[id, below])
    }

    /// Puts layers into a new group, like Studio, and returns the group's id.
    ///
    /// The group takes the place of the selected layer that is highest in the layer panel.
    /// The layers keep their panel order inside it.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::InvalidSelection`] for fewer than two different layers or if
    /// one contains another, [`DocumentError::UnknownLayer`], [`DocumentError::TooDeep`]
    /// beyond 32 levels and [`DocumentError::IdsExhausted`] if no id is left.
    pub fn group_layers(&mut self, ids: &[LayerId], name: &str) -> Result<LayerId, DocumentError> {
        let selected = self.selection(ids)?;
        let first = *selected.first().ok_or(DocumentError::InvalidSelection)?;
        let (parent, index) = self
            .model
            .position(first)
            .ok_or(DocumentError::UnknownLayer(first))?;
        let above = self
            .model
            .list(parent)
            .and_then(|list| list.get(index + 1).copied());
        let height = selected
            .iter()
            .map(|&id| self.model.height(id))
            .max()
            .unwrap_or(0);
        if self.model.depth(parent) + 1 + height > MAX_DEPTH {
            return Err(DocumentError::TooDeep);
        }

        let group = self.new_id()?;
        let top = self.model.list(parent).map_or(0, Vec::len);
        self.history.begin();
        self.record(Edit::Attach {
            parent,
            index: top,
            nodes: vec![Layer {
                id: group,
                props: Props::new(name),
                content: Content::Group,
                parent,
                children: Vec::new(),
            }],
        });
        for (count, &id) in selected.iter().rev().enumerate() {
            self.record(Edit::Move {
                layer: id,
                parent: Some(group),
                index: count,
            });
        }
        if let Some(above) = above
            && let Some((_, index)) = self.model.position(above)
        {
            self.record(Edit::Move {
                layer: group,
                parent,
                index,
            });
        }
        self.history.end();
        Ok(group)
    }

    /// Returns the selected layers in panel order, after checking them.
    fn selection(&self, ids: &[LayerId]) -> Result<Vec<LayerId>, DocumentError> {
        let set: BTreeSet<LayerId> = ids.iter().copied().collect();
        for &id in &set {
            self.get(id)?;
        }
        if set.len() < 2 {
            return Err(DocumentError::InvalidSelection);
        }
        for &id in &set {
            let mut ancestor = self.get(id)?.parent;
            while let Some(a) = ancestor {
                if set.contains(&a) {
                    return Err(DocumentError::InvalidSelection);
                }
                ancestor = self.model.layers.get(&a).and_then(|node| node.parent);
            }
        }
        Ok(self
            .model
            .panel_order()
            .into_iter()
            .filter(|id| set.contains(id))
            .collect())
    }

    /// Changes the canvas size. Old pixels move by (`offset_x`, `offset_y`); pixels outside
    /// the new canvas are cut off and new areas are transparent.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::Buffer`] if the new size is zero or does not fit in memory.
    pub fn resize_canvas(
        &mut self,
        width: u32,
        height: u32,
        offset_x: i32,
        offset_y: i32,
    ) -> Result<Change, DocumentError> {
        check_canvas_size(width, height)?;
        let old_width = i64::from(self.width());
        let old_height = i64::from(self.height());
        let (dx, dy) = (i64::from(offset_x), i64::from(offset_y));
        let x0 = dx.max(0);
        let x1 = (old_width + dx).min(i64::from(width));
        let y0 = dy.max(0);
        let y1 = (old_height + dy).min(i64::from(height));

        let mut cels = Vec::new();
        for (id, layer) in &self.model.layers {
            let Content::Pixel(old_cels) = &layer.content else {
                continue;
            };
            let mut new_cels = Vec::with_capacity(old_cels.len());
            for old in old_cels {
                let mut cel = RgbaBuffer::new(width, height, Rgba8::TRANSPARENT)?;
                if x0 < x1 {
                    let len = ((x1 - x0) * 4) as usize;
                    let new_stride = width as usize * 4;
                    let old_stride = old.width() as usize * 4;
                    let target = cel.as_bytes_mut();
                    for y in y0..y1 {
                        let to = y as usize * new_stride + x0 as usize * 4;
                        let from = (y - dy) as usize * old_stride + (x0 - dx) as usize * 4;
                        if let (Some(t), Some(s)) = (
                            target.get_mut(to..to + len),
                            old.as_bytes().get(from..from + len),
                        ) {
                            t.copy_from_slice(s);
                        }
                    }
                }
                new_cels.push(cel);
            }
            cels.push((*id, new_cels));
        }
        Ok(self.record(Edit::Canvas {
            width,
            height,
            cels,
        }))
    }

    /// Starts a step: changes until the matching [`end_step`](Self::end_step) are undone and
    /// redone together, for example the pixel writes of one stroke. Steps may nest; the
    /// outermost one counts.
    pub fn begin_step(&mut self) {
        self.history.begin();
    }

    /// Ends a step started with [`begin_step`](Self::begin_step). Without an open step it
    /// does nothing.
    pub fn end_step(&mut self) {
        self.history.end();
    }

    /// Undoes the last step and returns what changed, or `None` if there is nothing to undo.
    /// An open step is ended first.
    pub fn undo(&mut self) -> Option<Vec<Change>> {
        let step = self.history.pop_undo()?;
        let (redo, changes) = apply_step(step, &mut self.model);
        self.history.push_redo(redo);
        Some(changes)
    }

    /// Redoes the last undone step and returns what changed, or `None` if there is nothing
    /// to redo. Any new change clears what could be redone.
    pub fn redo(&mut self) -> Option<Vec<Change>> {
        let step = self.history.pop_redo()?;
        let (undo, changes) = apply_step(step, &mut self.model);
        self.history.push_undo(undo);
        Some(changes)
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

    /// Forgets every step, for example after loading a file.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    fn record(&mut self, edit: Edit) -> Change {
        let (inverse, change) = edit.apply(&mut self.model);
        self.history.record(inverse);
        change
    }

    fn get(&self, id: LayerId) -> Result<&Layer, DocumentError> {
        self.layer(id).ok_or(DocumentError::UnknownLayer(id))
    }

    fn check_writable(&self, id: LayerId) -> Result<(), DocumentError> {
        let layer = self.get(id)?;
        if layer.kind() != LayerKind::Pixel {
            return Err(DocumentError::NotPixelLayer(id));
        }
        if layer.locked() {
            return Err(DocumentError::Locked(id));
        }
        Ok(())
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
        let fits = |start: u32, len: u32, max: u32| {
            len > 0 && start.checked_add(len).is_some_and(|end| end <= max)
        };
        if fits(rect.x, rect.width, self.width()) && fits(rect.y, rect.height, self.height()) {
            Ok(())
        } else {
            Err(DocumentError::RectOutOfBounds(rect))
        }
    }

    fn full_rect(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.width(),
            height: self.height(),
        }
    }

    /// Returns the parent list and index where `place` puts a new layer.
    fn resolve(&self, place: Place) -> Result<(Option<LayerId>, usize), DocumentError> {
        let position = |t: LayerId| self.model.position(t).ok_or(DocumentError::UnknownLayer(t));
        match place {
            Place::Above(t) => position(t).map(|(parent, index)| (parent, index + 1)),
            Place::Below(t) => position(t),
            Place::Inside(t) => Ok((Some(t), self.get(t)?.children.len())),
            Place::Top => Ok((None, self.model.roots.len())),
        }
    }
}

/// Returns whether a rectangle has zero width or height.
fn is_empty(rect: Rect) -> bool {
    rect.width == 0 || rect.height == 0
}

/// Checks that a cel of this size fits in memory: the pixel and the byte count fit in
/// `usize`.
fn check_canvas_size(width: u32, height: u32) -> Result<(), BufferError> {
    pixel_count(width, height)?
        .checked_mul(4)
        .ok_or(BufferError::TooLarge { width, height })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_ids_run_out_instead_of_repeating() {
        let mut doc = Document::new(1, 1).unwrap();
        doc.next_id = u64::from(u32::MAX);
        let last = doc.add_group("last", Place::Top).unwrap();
        assert_eq!(last, LayerId::new(u32::MAX));
        assert_eq!(
            doc.add_layer("a", Place::Top),
            Err(DocumentError::IdsExhausted)
        );
        assert_eq!(
            doc.add_group("g", Place::Top),
            Err(DocumentError::IdsExhausted)
        );
        assert_eq!(doc.roots(), &[last]);
        assert!(doc.can_undo());
    }
}
