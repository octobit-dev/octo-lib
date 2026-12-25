//! Merging layers.

use super::change::Changes;
use super::model::at;
use super::{CelData, Change, Content, Document, DocumentError, LayerId, LayerKind, position};
use crate::composite::{self, mul255};
use crate::history::Edit;
use crate::image::{Area, for_overlap};
use crate::{BlendMode, Image, ImageId, PixelFormat};

/// What merging layers gives the receiving layer in one frame.
enum Merged {
    /// No other layer has a visible cel in the frame.
    Unchanged,
    /// Every pixel is empty, so the frame has no cel.
    Empty,
    /// A new cel with its own image.
    Cel { x: i32, y: i32, image: Image },
}

/// A cel to draw in a merge, with the opacity and blend mode it is drawn with.
type Input<'a> = (CelData, &'a Image, (u8, BlendMode));

impl Document {
    /// Merges layers like Studio: the lowest one in the layer panel receives the others.
    ///
    /// Panel order lists layers top to bottom with each layer before its children. In every
    /// frame where another layer has a visible cel, the other layers are drawn onto the
    /// lowest one, bottom to top, each with its layer and cel opacity and its blend mode;
    /// hidden ones are skipped. The receiving layer gets a new image there, cropped to its
    /// pixels that are not empty, with cel opacity 255; its cel keeps its id. Every merged
    /// frame gets its own image, so links between cels of the receiving layer in those
    /// frames are gone. Then the other layers are removed with their children. The receiving
    /// layer keeps its name, opacity, blend mode, visibility and clipped layers.
    ///
    /// The picture can change unless the receiving layer is normal, at full opacity, without
    /// clipped layers and opaque under every source pixel, and the merged layers are not
    /// clipped to pixels below full alpha. These conditions are needed, but the list is not
    /// complete. Over an empty pixel a multiply source no longer mixes with the layers below,
    /// the mode of the receiving layer now also applies to the merged sources, its clipped
    /// layers now draw over them, and two layers clipped to a half-transparent pixel raise its
    /// alpha differently once merged.
    ///
    /// An indexed layer can receive only indexed layers at full layer and cel opacity with
    /// normal blending, and their pixels that are not transparent replace its own.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::InvalidSelection`] for fewer than two different layers or if
    /// one contains another, [`DocumentError::UnknownLayer`],
    /// [`DocumentError::NotPixelLayer`] if a layer is a group, [`DocumentError::Locked`] if
    /// the receiving layer is locked, [`DocumentError::IndexedBlend`] for a layer that an
    /// indexed layer cannot take without blending, [`DocumentError::NoTransparentIndex`] if
    /// an indexed result would need empty pixels, and [`DocumentError::Buffer`],
    /// [`DocumentError::PositionOutOfRange`] and [`DocumentError::IdsExhausted`] if the
    /// result does not fit. A merged image above the limit described on [`Document`] is
    /// [`BufferError::TooLarge`](crate::BufferError::TooLarge).
    pub fn merge_layers(&mut self, ids: &[LayerId]) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        let lists = self.frame_count() + ids.len();
        self.check_room(lists, 4 * size_of::<Edit>())?;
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

        let mut merged = Vec::new();
        for frame in 0..self.frame_count() {
            merged.push((frame, self.merge_frame(target, sources, frame)?));
        }
        let mut cels = Vec::with_capacity(merged.len());
        for (frame, result) in merged {
            let existing = self.pixels(target)?.cels.get(frame);
            let cel = match result {
                Merged::Unchanged => continue,
                Merged::Empty if existing.is_none() => continue,
                Merged::Empty => (None, None),
                Merged::Cel { x, y, image } => {
                    let image_id = ImageId::new(self.new_id()?);
                    let id = match existing {
                        Some(cel) => cel.id,
                        None => self.new_id()?,
                    };
                    (
                        Some(CelData::new(id, image_id, x, y)),
                        Some((image_id, image)),
                    )
                }
            };
            cels.push((frame, cel));
        }

        self.make_room(lists, lists, 4 * size_of::<Edit>())?;
        let mut changes = Changes::default();
        self.history.begin();
        for (frame, (cel, image)) in cels {
            let set = Edit::SetCel {
                layer: target,
                frame,
                cel,
                image,
            };
            self.record(set, &mut changes);
        }
        for &source in sources {
            self.record(Edit::Detach { layer: source }, &mut changes);
        }
        self.close_step();
        Ok(changes.into_vec())
    }

    /// Merges a layer into the sibling directly below it, as
    /// [`merge_layers`](Self::merge_layers) does with the two.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::NothingBelow`] if the layer is the lowest in its list, and
    /// the errors of [`merge_layers`](Self::merge_layers).
    pub fn merge_down(&mut self, id: LayerId) -> Result<Vec<Change>, DocumentError> {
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

    /// Draws the visible cels of `sources` in one frame onto the cel of `target`.
    fn merge_frame(
        &self,
        target: LayerId,
        sources: &[LayerId],
        frame: usize,
    ) -> Result<Merged, DocumentError> {
        let format = self.check_writable(target)?;
        let Some(cels) = self.merge_inputs(target, sources, frame, format)? else {
            return Ok(Merged::Unchanged);
        };
        let area = cels
            .iter()
            .fold(Area::new(0, 0, 0, 0), |area, &(cel, image, _)| {
                area.union(at(cel, image))
            });
        self.check_image_area(area)?;
        let (width, height) = area.size()?;
        let empty = self.model.empty_byte();
        let mut out = Image::filled(format, width, height, empty)?;
        match format {
            PixelFormat::Indexed => self.draw_indexed(&mut out, area, &cels)?,
            PixelFormat::Rgba => {
                let lut = composite::lut(&self.model.palette, self.model.transparent);
                for &(cel, image, how) in &cels {
                    composite::draw(
                        out.bytes_mut(),
                        area,
                        image,
                        at(cel, image),
                        how,
                        &lut,
                        None,
                    );
                }
            }
        }
        let Some(content) = out.content(self.model.transparent) else {
            return Ok(Merged::Empty);
        };
        let (x, y) = position(content.offset(area.x, area.y))?;
        let image = if content == out.area_at(0, 0) {
            out
        } else {
            out.region(content, empty)?
        };
        Ok(Merged::Cel { x, y, image })
    }

    /// Returns the cels to draw in one frame, the target's own first, or `None` if no source
    /// has a visible cel there.
    fn merge_inputs(
        &self,
        target: LayerId,
        sources: &[LayerId],
        frame: usize,
        format: PixelFormat,
    ) -> Result<Option<Vec<Input<'_>>>, DocumentError> {
        let mut layers = Vec::new();
        for &source in sources.iter().rev() {
            let layer = self.get(source)?;
            let Content::Pixel(pixels) = &layer.content else {
                continue;
            };
            let Some((cel, image)) = pixels.cel(frame) else {
                continue;
            };
            if !layer.visible() {
                continue;
            }
            let opacity = mul255(layer.opacity(), cel.opacity);
            let mode = layer.blend_mode();
            if format == PixelFormat::Indexed
                && (image.format() != PixelFormat::Indexed
                    || opacity != 255
                    || mode != BlendMode::Normal)
            {
                return Err(DocumentError::IndexedBlend(source));
            }
            layers.push((cel, image, (opacity, mode)));
        }
        if layers.is_empty() {
            return Ok(None);
        }
        let base = self.pixels(target)?.cel(frame);
        if let Some((cel, _)) = base
            && format == PixelFormat::Indexed
            && cel.opacity != 255
        {
            return Err(DocumentError::IndexedBlend(target));
        }
        let mut cels = Vec::with_capacity(layers.len() + 1);
        if let Some((cel, image)) = base {
            cels.push((cel, image, (cel.opacity, BlendMode::Normal)));
        }
        cels.extend(layers);
        Ok(Some(cels))
    }

    /// Draws indexed cels into `out`, which covers `area`: pixels that are not transparent
    /// replace what is below.
    fn draw_indexed(
        &self,
        out: &mut Image,
        area: Area,
        cels: &[Input<'_>],
    ) -> Result<(), DocumentError> {
        let transparent = self.model.transparent;
        // Without a transparent index every pixel of the result must come from a cel.
        let mut covered = match transparent {
            Some(_) => None,
            None => {
                let (width, height) = area.size()?;
                Some(Image::filled(PixelFormat::Indexed, width, height, 0)?)
            }
        };
        for &(cel, image, _) in cels {
            let source = at(cel, image);
            for_overlap(
                out.bytes_mut(),
                area,
                1,
                image.bytes(),
                source,
                1,
                |d, s| {
                    for (d, &s) in d.iter_mut().zip(s) {
                        if Some(s) != transparent {
                            *d = s;
                        }
                    }
                },
            );
            if let Some(covered) = &mut covered {
                for_overlap(
                    covered.bytes_mut(),
                    area,
                    1,
                    image.bytes(),
                    source,
                    1,
                    |d, _| {
                        d.fill(1);
                    },
                );
            }
        }
        if covered.is_some_and(|c| c.bytes().contains(&0)) {
            return Err(DocumentError::NoTransparentIndex);
        }
        Ok(())
    }
}
