//! Undo and redo.
//!
//! Every change to a [`Document`](crate::Document) is made by applying an [`Edit`]. Applying
//! an edit returns its inverse, which history stores: pixel edits keep the bytes of the
//! changed rectangle that the document no longer holds, structural edits keep a command and
//! the data needed to reverse it, such as a removed subtree. Undo applies the inverses of a
//! step in reverse order and keeps their inverses for redo.

use std::collections::VecDeque;

use crate::document::{Change, Content, Layer, LayerId, Model, Props};
use crate::{Rect, RgbaBuffer};

/// Number of steps history keeps unless the caller sets another limit, as in Studio.
pub(crate) const DEFAULT_LIMIT: usize = 50;

/// One reversible change of the document model.
#[derive(Debug, Clone)]
pub(crate) enum Edit {
    /// Swaps `bytes` with the pixels of `rect` in one cel.
    Pixels {
        layer: LayerId,
        frame: usize,
        rect: Rect,
        bytes: Vec<u8>,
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
    /// Inserts a frame with one cel for every pixel layer.
    InsertFrame {
        index: usize,
        duration: u32,
        cels: Vec<(LayerId, RgbaBuffer)>,
    },
    /// Removes a frame and its cels.
    RemoveFrame { index: usize },
    /// Moves a frame and its cels from one index to another.
    MoveFrame { from: usize, to: usize },
    /// Swaps the duration of a frame.
    Duration { frame: usize, duration: u32 },
    /// Swaps the canvas size and the cels of every pixel layer.
    Canvas {
        width: u32,
        height: u32,
        cels: Vec<(LayerId, Vec<RgbaBuffer>)>,
    },
}

impl Edit {
    /// Applies the edit and returns its inverse and what changed.
    ///
    /// History is linear, so the model always has the state the edit was made for, and the
    /// lookups below always succeed. Should one fail anyway, the edit changes nothing.
    pub(crate) fn apply(self, m: &mut Model) -> (Edit, Change) {
        match self {
            Edit::Pixels {
                layer,
                frame,
                rect,
                mut bytes,
            } => {
                if let Some(cel) = m.cel_mut(layer, frame) {
                    swap_rect(cel, rect, &mut bytes);
                }
                let change = Change::Pixels { layer, frame, rect };
                (
                    Edit::Pixels {
                        layer,
                        frame,
                        rect,
                        bytes,
                    },
                    change,
                )
            }
            Edit::Props { layer, mut props } => {
                if let Some(node) = m.layers.get_mut(&layer) {
                    std::mem::swap(&mut node.props, &mut props);
                }
                (Edit::Props { layer, props }, Change::Layer(layer))
            }
            Edit::Attach {
                parent,
                index,
                nodes,
            } => {
                let root = nodes.first().map(|node| node.id);
                m.attach(parent, index, nodes);
                let inverse = match root {
                    Some(layer) => Edit::Detach { layer },
                    None => Edit::Attach {
                        parent,
                        index,
                        nodes: Vec::new(),
                    },
                };
                (inverse, Change::Layers)
            }
            Edit::Detach { layer } => {
                let inverse = match m.detach(layer) {
                    Some((parent, index, nodes)) => Edit::Attach {
                        parent,
                        index,
                        nodes,
                    },
                    None => Edit::Detach { layer },
                };
                (inverse, Change::Layers)
            }
            Edit::Move {
                layer,
                parent,
                index,
            } => {
                let (parent, index) = m.relocate(layer, parent, index).unwrap_or((parent, index));
                (
                    Edit::Move {
                        layer,
                        parent,
                        index,
                    },
                    Change::Layers,
                )
            }
            Edit::InsertFrame {
                index,
                duration,
                cels,
            } => {
                let index = index.min(m.durations.len());
                m.durations.insert(index, duration);
                for (id, cel) in cels {
                    if let Some(Content::Pixel(layer_cels)) =
                        m.layers.get_mut(&id).map(|node| &mut node.content)
                    {
                        let at = index.min(layer_cels.len());
                        layer_cels.insert(at, cel);
                    }
                }
                (Edit::RemoveFrame { index }, Change::Frames)
            }
            Edit::RemoveFrame { index } => {
                let duration = if index < m.durations.len() {
                    m.durations.remove(index)
                } else {
                    0
                };
                let mut cels = Vec::new();
                for (id, node) in &mut m.layers {
                    if let Content::Pixel(layer_cels) = &mut node.content
                        && index < layer_cels.len()
                    {
                        cels.push((*id, layer_cels.remove(index)));
                    }
                }
                (
                    Edit::InsertFrame {
                        index,
                        duration,
                        cels,
                    },
                    Change::Frames,
                )
            }
            Edit::MoveFrame { from, to } => {
                move_item(&mut m.durations, from, to);
                for node in m.layers.values_mut() {
                    if let Content::Pixel(cels) = &mut node.content {
                        move_item(cels, from, to);
                    }
                }
                (Edit::MoveFrame { from: to, to: from }, Change::Frames)
            }
            Edit::Duration {
                frame,
                mut duration,
            } => {
                if let Some(current) = m.durations.get_mut(frame) {
                    std::mem::swap(current, &mut duration);
                }
                (Edit::Duration { frame, duration }, Change::Frames)
            }
            Edit::Canvas {
                mut width,
                mut height,
                cels,
            } => {
                std::mem::swap(&mut m.width, &mut width);
                std::mem::swap(&mut m.height, &mut height);
                let mut old = Vec::with_capacity(cels.len());
                for (id, mut layer_cels) in cels {
                    if let Some(Content::Pixel(current)) =
                        m.layers.get_mut(&id).map(|node| &mut node.content)
                    {
                        std::mem::swap(current, &mut layer_cels);
                        old.push((id, layer_cels));
                    }
                }
                (
                    Edit::Canvas {
                        width,
                        height,
                        cels: old,
                    },
                    Change::Canvas,
                )
            }
        }
    }
}

/// Swaps the pixels of `rect` in `cel` with `bytes`, which hold the rectangle row by row.
fn swap_rect(cel: &mut RgbaBuffer, rect: Rect, bytes: &mut [u8]) {
    let stride = cel.width() as usize * 4;
    let start = rect.x as usize * 4;
    let len = rect.width as usize * 4;
    if len == 0 {
        return;
    }
    let pixels = cel.as_bytes_mut();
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
    limit: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            open: Vec::new(),
            depth: 0,
            limit: DEFAULT_LIMIT,
        }
    }
}

impl History {
    /// Starts a step, or a nested one inside an open step.
    pub(crate) fn begin(&mut self) {
        self.depth = self.depth.saturating_add(1);
    }

    /// Ends a step. When the outermost step ends, its edits become one undo step.
    pub(crate) fn end(&mut self) {
        match self.depth {
            0 => {}
            1 => self.close(),
            _ => self.depth -= 1,
        }
    }

    /// Ends every open step.
    pub(crate) fn close(&mut self) {
        self.depth = 0;
        if self.open.is_empty() {
            return;
        }
        let step = std::mem::take(&mut self.open);
        self.undo.push_back(step);
        self.redo.clear();
        self.trim();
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

    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        self.trim();
    }

    pub(crate) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open.clear();
        self.depth = 0;
    }

    fn trim(&mut self) {
        while self.undo.len() > self.limit {
            self.undo.pop_front();
        }
    }
}

/// Applies a step, last edit first, and returns the step that reverses it and the changes.
pub(crate) fn apply_step(step: Vec<Edit>, m: &mut Model) -> (Vec<Edit>, Vec<Change>) {
    let mut inverse = Vec::with_capacity(step.len());
    let mut changes = Vec::with_capacity(step.len());
    for edit in step.into_iter().rev() {
        let (undo, change) = edit.apply(m);
        inverse.push(undo);
        changes.push(change);
    }
    (inverse, changes)
}
