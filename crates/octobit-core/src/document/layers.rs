//! The layer tree: adding, removing, moving and grouping layers, and their properties.

use std::collections::BTreeSet;

use super::change::Changes;
use super::{
    Change, Content, Document, DocumentError, Layer, LayerId, MAX_DEPTH, Pixels, Place, Props,
};
use crate::history::Edit;
use crate::{BlendMode, PixelFormat};

impl Document {
    /// Adds a pixel layer without cels and returns its id. The change to redraw is a
    /// [`Change::Layers`].
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if `place` names a missing layer,
    /// [`DocumentError::TooDeep`] beyond 32 levels and [`DocumentError::IdsExhausted`] if no
    /// id is left.
    pub fn add_layer(
        &mut self,
        name: &str,
        place: Place,
        format: PixelFormat,
    ) -> Result<LayerId, DocumentError> {
        let pixels = Pixels::new(format);
        self.add(name, place, Content::Pixel(pixels))
    }

    /// Adds an empty group and returns its id. The change to redraw is a
    /// [`Change::Layers`].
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
        self.settle();
        let (parent, index) = self.resolve(place)?;
        if self.model.depth(parent) + 1 > MAX_DEPTH {
            return Err(DocumentError::TooDeep);
        }
        self.make_room(1, name.len(), 1)?;
        let id = LayerId(self.new_id()?);
        let layer = Layer {
            id,
            props: Props::new(name),
            content,
            parent,
            children: Vec::new(),
        };
        self.record_one(Edit::Attach {
            parent,
            index,
            nodes: vec![layer],
        });
        Ok(id)
    }

    /// Removes a layer with all its children.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn remove_layer(&mut self, id: LayerId) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.get(id)?;
        self.try_record_one(Edit::Detach { layer: id })
    }

    /// Moves a layer with its children to another place in the tree.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if a layer does not exist,
    /// [`DocumentError::InvalidMove`] if `place` names the layer itself or a layer inside it
    /// and [`DocumentError::TooDeep`] beyond 32 levels.
    pub fn move_layer(&mut self, id: LayerId, place: Place) -> Result<Vec<Change>, DocumentError> {
        self.settle();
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
            return Ok(Vec::new());
        }
        self.try_record_one(Edit::Move {
            layer: id,
            parent,
            index,
        })
    }

    /// Renames a layer.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn rename_layer(&mut self, id: LayerId, name: &str) -> Result<Vec<Change>, DocumentError> {
        self.set_props(id, name.len(), |props| props.name = name.to_owned())
    }

    /// Shows or hides a layer.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_visible(
        &mut self,
        id: LayerId,
        visible: bool,
    ) -> Result<Vec<Change>, DocumentError> {
        self.set_props(id, 0, |props| props.visible = visible)
    }

    /// Locks a layer against pixel and cel changes, or unlocks it.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_locked(&mut self, id: LayerId, locked: bool) -> Result<Vec<Change>, DocumentError> {
        self.set_props(id, 0, |props| props.locked = locked)
    }

    /// Folds or unfolds a layer's children in a UI. Compositing ignores it.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_collapsed(
        &mut self,
        id: LayerId,
        collapsed: bool,
    ) -> Result<Vec<Change>, DocumentError> {
        self.set_props(id, 0, |props| props.collapsed = collapsed)
    }

    /// Sets the opacity of a layer, from 0 (transparent) to 255 (opaque).
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_opacity(&mut self, id: LayerId, opacity: u8) -> Result<Vec<Change>, DocumentError> {
        self.set_props(id, 0, |props| props.opacity = opacity)
    }

    /// Sets how a layer mixes with what is below it (spec/octo.md 5.3 and 5.4).
    ///
    /// A layer clipped to a pixel layer mixes with that layer's pixels and never reaches
    /// outside them. A normal group draws its children onto the layers below it at every
    /// opacity, and a group with another mode composites its children on their own first.
    ///
    /// ```
    /// use octobit_core::{BlendMode, Document, PixelFormat, Place};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let shade = doc.add_layer("shade", Place::Top, PixelFormat::Rgba)?;
    /// doc.set_blend_mode(shade, BlendMode::Multiply)?;
    /// assert_eq!(doc.layer(shade).map(|l| l.blend_mode()), Some(BlendMode::Multiply));
    /// doc.undo()?;
    /// assert_eq!(doc.layer(shade).map(|l| l.blend_mode()), Some(BlendMode::Normal));
    /// # Ok::<(), octobit_core::DocumentError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`] if the layer does not exist.
    pub fn set_blend_mode(
        &mut self,
        id: LayerId,
        mode: BlendMode,
    ) -> Result<Vec<Change>, DocumentError> {
        self.set_props(id, 0, |props| props.blend = mode)
    }

    /// Changes properties of a layer, with the length of a new name or 0. A change to the same
    /// values records no step.
    fn set_props(
        &mut self,
        id: LayerId,
        name: usize,
        change: impl FnOnce(&mut Props),
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        let old = self.get(id)?.props.name.len();
        self.check_room(old + name, 1)?;
        let mut props = self.get(id)?.props.clone();
        change(&mut props);
        if props == self.get(id)?.props {
            return Ok(Vec::new());
        }
        self.try_record_one(Edit::Props { layer: id, props })
    }

    /// Puts layers into a new group, like Studio, and returns the group's id.
    ///
    /// The group takes the place of the selected layer that is highest in the layer panel.
    /// The layers keep their panel order inside it, so the picture may change: redraw as for
    /// a [`Change::Layers`].
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::InvalidSelection`] for fewer than two different layers or if
    /// one contains another, [`DocumentError::UnknownLayer`], [`DocumentError::TooDeep`]
    /// beyond 32 levels and [`DocumentError::IdsExhausted`] if no id is left.
    pub fn group_layers(&mut self, ids: &[LayerId], name: &str) -> Result<LayerId, DocumentError> {
        self.settle();
        // The name goes into the group once, and every layer takes two edits.
        self.make_room(ids.len() + 2, ids.len() + name.len(), 4 * size_of::<Edit>())?;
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

        let group = LayerId(self.new_id()?);
        let top = self.model.list(parent).map_or(0, Vec::len);
        let mut changes = Changes::default();
        self.history.begin();
        let node = Layer {
            id: group,
            props: Props::new(name),
            content: Content::Group,
            parent,
            children: Vec::new(),
        };
        let attach = Edit::Attach {
            parent,
            index: top,
            nodes: vec![node],
        };
        self.record(attach, &mut changes);
        for (count, &id) in selected.iter().rev().enumerate() {
            let inside = Edit::Move {
                layer: id,
                parent: Some(group),
                index: count,
            };
            self.record(inside, &mut changes);
        }
        if let Some(above) = above
            && let Some((_, index)) = self.model.position(above)
        {
            let into_place = Edit::Move {
                layer: group,
                parent,
                index,
            };
            self.record(into_place, &mut changes);
        }
        self.close_step();
        Ok(group)
    }

    /// Returns the selected layers in panel order, after checking them.
    pub(super) fn selection(&self, ids: &[LayerId]) -> Result<Vec<LayerId>, DocumentError> {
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
