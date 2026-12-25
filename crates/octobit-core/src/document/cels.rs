//! Editing cels: position, opacity, removal, cropping, links and flips.

use super::change::Changes;
use super::model::at;
use super::{CelData, Change, Document, DocumentError, Flip, LayerId, crop_grid, position};
use crate::history::{Buffer, Edit};
use crate::image::{Area, diff_bounds};
use crate::{BufferError, ImageId};

impl Document {
    /// Moves the cel of a layer in one frame so its top left pixel lies at (`x`, `y`). Cels
    /// may lie partly or fully off the canvas; their pixels are kept. The cel's image must
    /// end within `i32` coordinates: `x` plus its width and `y` plus its height at most 2^31.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`], [`DocumentError::FrameOutOfRange`],
    /// [`DocumentError::NoCel`] and [`DocumentError::PositionOutOfRange`] if the image would
    /// reach past 2^31.
    pub fn set_cel_position(
        &mut self,
        layer: LayerId,
        frame: usize,
        x: i32,
        y: i32,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        let cel = self.existing_cel(layer, frame)?;
        let moved = CelData { x, y, ..cel };
        position(self.pixels(layer)?.area(moved))?;
        self.set_cel(layer, frame, moved)
    }

    /// Sets the opacity of the cel of a layer in one frame, from 0 to 255. Compositing
    /// multiplies it with the layer opacity.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`], [`DocumentError::FrameOutOfRange`] and
    /// [`DocumentError::NoCel`].
    pub fn set_cel_opacity(
        &mut self,
        layer: LayerId,
        frame: usize,
        opacity: u8,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        let cel = self.existing_cel(layer, frame)?;
        self.set_cel(layer, frame, CelData { opacity, ..cel })
    }

    /// Records a cel that shows an image the layer already has, unless nothing changes.
    fn set_cel(
        &mut self,
        layer: LayerId,
        frame: usize,
        cel: CelData,
    ) -> Result<Vec<Change>, DocumentError> {
        let current = self.model.pixels(layer).and_then(|p| p.cels.get(frame));
        if current == Some(cel) {
            return Ok(Vec::new());
        }
        self.try_record_one(Edit::SetCel {
            layer,
            frame,
            cel: Some(cel),
            image: None,
        })
    }

    /// Removes the cel of a layer in one frame. Without a cel it changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`] and [`DocumentError::FrameOutOfRange`].
    pub fn remove_cel(
        &mut self,
        layer: LayerId,
        frame: usize,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.check_writable(layer)?;
        self.check_frame(frame)?;
        if self.pixels(layer)?.cel(frame).is_none() {
            return Ok(Vec::new());
        }
        self.try_record_one(Edit::SetCel {
            layer,
            frame,
            cel: None,
            image: None,
        })
    }

    /// Crops the image of a cel to its pixels that are not empty and moves every cel that
    /// shows it, so nothing looks different. If the image has no such pixels, every cel that
    /// shows it is removed. Without a cel it changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`], [`DocumentError::FrameOutOfRange`] and
    /// [`DocumentError::PositionOutOfRange`] if a cel would move beyond `i32`.
    pub fn crop_cel(&mut self, layer: LayerId, frame: usize) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.check_writable(layer)?;
        self.check_frame(frame)?;
        let pixels = self.pixels(layer)?;
        let Some((cel, _)) = pixels.cel(frame) else {
            return Ok(Vec::new());
        };
        let linked = pixels.showing(cel.image).count();
        self.make_room(linked, 0, 0)?;
        let pixels = self.pixels(layer)?;
        let Some((cel, image)) = pixels.cel(frame) else {
            return Ok(Vec::new());
        };
        let frames: Vec<(usize, CelData)> = pixels.showing(cel.image).collect();
        let Some(content) = image.content(self.model.transparent) else {
            let mut changes = Changes::default();
            self.history.begin();
            for (frame, _) in frames {
                let remove = Edit::SetCel {
                    layer,
                    frame,
                    cel: None,
                    image: None,
                };
                self.record(remove, &mut changes);
            }
            self.close_step();
            return Ok(changes.into_vec());
        };
        if content == image.area_at(0, 0) {
            return Ok(Vec::new());
        }
        for (_, other) in &frames {
            let moved = Area::new(i64::from(other.x), i64::from(other.y), 0, 0)
                .offset(content.x, content.y);
            position(Area {
                width: content.width,
                height: content.height,
                ..moved
            })?;
        }
        self.try_record_one(Edit::Resize {
            layer,
            image: cel.image,
            area: content,
            buffer: Buffer::Crop,
        })
    }

    /// Links the cel of `target` to the cel of `source` in the same layer: the target frame
    /// then shows the same image, at the same position and opacity, and a pixel change in
    /// either shows in both. The target's own image is replaced; a target cel keeps its id.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`], [`DocumentError::FrameOutOfRange`],
    /// [`DocumentError::NoCel`] if `source` has no cel and [`DocumentError::IdsExhausted`]
    /// if the target needs a new cel and no id is left.
    pub fn link_cel(
        &mut self,
        layer: LayerId,
        source: usize,
        target: usize,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.check_frame(target)?;
        let cel = self.existing_cel(layer, source)?;
        let existing = self.pixels(layer)?.cels.get(target);
        let id = match existing {
            Some(existing) => existing.id,
            None => self.new_id()?,
        };
        self.set_cel(layer, target, CelData { id, ..cel })
    }

    /// Gives the cel of a layer in one frame its own copy of its image, so it no longer
    /// changes with the cels it was linked to. A cel that is not linked stays as it is.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`], [`DocumentError::FrameOutOfRange`],
    /// [`DocumentError::NoCel`], [`DocumentError::Buffer`] if the copy does not fit in memory
    /// and [`DocumentError::IdsExhausted`].
    pub fn unlink_cel(
        &mut self,
        layer: LayerId,
        frame: usize,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        let cel = self.existing_cel(layer, frame)?;
        let pixels = self.pixels(layer)?;
        if pixels.showing(cel.image).nth(1).is_none() {
            return Ok(Vec::new());
        }
        let Some(image) = pixels.images.get(&cel.image) else {
            return Ok(Vec::new());
        };
        let copy = image.region(image.area_at(0, 0), self.model.empty_byte())?;
        let id = ImageId::new(self.new_id()?);
        self.try_record_one(Edit::SetCel {
            layer,
            frame,
            cel: Some(CelData { image: id, ..cel }),
            image: Some((id, copy)),
        })
    }

    /// Mirrors the cel of a pixel layer in one frame across the middle of the canvas: its
    /// image flips and its position mirrors. Cels linked to it show the flipped image at
    /// their own positions. Without a cel, or for an image and position that the flip
    /// leaves as they are, it changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`],
    /// [`DocumentError::Locked`], [`DocumentError::FrameOutOfRange`],
    /// [`DocumentError::PositionOutOfRange`] if the mirrored position does not fit in `i32`
    /// and [`DocumentError::Buffer`] if the flipped pixels do not fit in memory.
    pub fn flip_layer(
        &mut self,
        layer: LayerId,
        frame: usize,
        flip: Flip,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.check_writable(layer)?;
        self.check_frame(frame)?;
        let Some((cel, image)) = self.pixels(layer)?.cel(frame) else {
            return Ok(Vec::new());
        };
        let horizontal = flip == Flip::Horizontal;
        let canvas = self.model.canvas();
        let mirrored = at(cel, image).mirror(canvas.width, canvas.height, horizontal);
        let (x, y) = position(mirrored)?;

        let own = image.area_at(0, 0);
        let bpp = image.format().bytes_per_pixel();
        let flipped = flipped(image.bytes(), image.width() as usize * bpp, bpp, horizontal)?;
        let patch = match diff_bounds(image.bytes(), &flipped, image.width(), bpp) {
            Some(changed) => Some((changed, crop_grid(&flipped, own, changed, bpp)?)),
            None => None,
        };
        let moved = (x, y) != (cel.x, cel.y);
        if patch.is_none() && !moved {
            return Ok(Vec::new());
        }

        self.make_room(2, 0, 0)?;
        let mut changes = Changes::default();
        self.history.begin();
        if let Some((changed, bytes)) = patch
            && let Some(rect) = changed.to_rect()
        {
            let edit = Edit::Pixels {
                layer,
                image: cel.image,
                rect,
                bytes,
            };
            self.record(edit, &mut changes);
        }
        if moved {
            let edit = Edit::SetCel {
                layer,
                frame,
                cel: Some(CelData { x, y, ..cel }),
                image: None,
            };
            self.record(edit, &mut changes);
        }
        self.close_step();
        Ok(changes.into_vec())
    }
}

/// Returns the rows of a grid mirrored left to right or top to bottom.
fn flipped(
    bytes: &[u8],
    stride: usize,
    bpp: usize,
    horizontal: bool,
) -> Result<Vec<u8>, BufferError> {
    let mut out = Vec::new();
    out.try_reserve_exact(bytes.len())
        .map_err(|_| BufferError::TooLarge {
            width: u32::try_from(stride / bpp.max(1)).unwrap_or(u32::MAX),
            height: u32::try_from(bytes.len() / stride.max(1)).unwrap_or(u32::MAX),
        })?;
    if stride == 0 {
        return Ok(out);
    }
    let rows = bytes.chunks_exact(stride);
    if horizontal {
        out.extend(rows.flat_map(|row| row.chunks_exact(bpp).rev().flatten()));
    } else {
        out.extend(rows.rev().flatten());
    }
    Ok(out)
}
