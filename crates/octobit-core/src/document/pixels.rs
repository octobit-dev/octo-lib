//! Reading and writing the pixels of a layer in canvas coordinates.

use std::borrow::Cow;

use super::change::Changes;
use super::model::at;
use super::{
    CelData, Change, Document, DocumentError, LayerId, Touched, crop_grid, is_empty, position,
};
use crate::history::{Buffer, Edit};
use crate::image::{self, Area};
use crate::{BufferError, Image, ImageId, IndexedBuffer, Mask, PixelFormat, Rect, RgbaBuffer};

/// The smallest margin, in pixels, that an image grows by inside a step.
const MIN_MARGIN: i64 = 64;

/// What a write puts into an image, checked and normalized.
struct Write<'a> {
    layer: LayerId,
    frame: usize,
    format: PixelFormat,
    /// The canvas area of the written rectangle.
    written: Area,
    /// The pixels of the rectangle, RGBA alpha 0 stored as zeros.
    data: Cow<'a, [u8]>,
    mask: Option<&'a [u8]>,
    /// The canvas bounds of the written pixels that are not empty, if any.
    content: Option<Area>,
}

impl Document {
    /// Writes palette indices into `rect` of an indexed layer in one frame, one byte per
    /// pixel, row by row. Each index is below the palette's color count or is the
    /// transparent index, which erases. With a `mask` of the size of `rect`, only pixels
    /// whose mask byte is 1 are written, and the others keep their value whatever `indices`
    /// holds there.
    ///
    /// The write goes into the cel of the frame and so into every cel linked to it. Without
    /// a cel, it creates one around the written pixels that are not transparent. Outside the
    /// cel, it grows the cel to take them in. An empty `rect`, with zero width or height, is
    /// valid at any position and changes nothing, as does a write of the values that are
    /// already there.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`] for a group,
    /// [`DocumentError::Locked`], [`DocumentError::FormatMismatch`] for an RGBA layer,
    /// [`DocumentError::FrameOutOfRange`], [`DocumentError::RectOutOfBounds`] for a rectangle
    /// outside the canvas, [`DocumentError::Buffer`] if `indices` does not hold
    /// `width * height` bytes, if `mask` has another size than `rect` or a grown cel does
    /// not fit in memory, [`DocumentError::IndexOutOfPalette`] for a written index,
    /// [`DocumentError::NoTransparentIndex`] if the cel would need empty pixels and the
    /// document has no transparent index, [`DocumentError::PositionOutOfRange`] if growing
    /// would move a linked cel beyond `i32`, and [`DocumentError::IdsExhausted`] if a new cel
    /// needs ids and none are left. A grown image above the limit described on [`Document`]
    /// is [`BufferError::TooLarge`].
    pub fn write_indexed(
        &mut self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
        indices: &[u8],
        mask: Option<&Mask>,
    ) -> Result<Vec<Change>, DocumentError> {
        self.write(layer, frame, rect, indices, mask, PixelFormat::Indexed)
    }

    /// Writes RGBA colors into `rect` of an RGBA layer in one frame, four bytes per pixel,
    /// row by row. A pixel with alpha 0 erases and is stored as `[0, 0, 0, 0]`. A `mask`
    /// limits the write as for [`write_indexed`](Self::write_indexed).
    ///
    /// Cels grow and are created as with [`write_indexed`](Self::write_indexed).
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`] for a group,
    /// [`DocumentError::Locked`], [`DocumentError::FormatMismatch`] for an indexed layer,
    /// [`DocumentError::FrameOutOfRange`], [`DocumentError::RectOutOfBounds`] for a rectangle
    /// outside the canvas, [`DocumentError::Buffer`] if `bytes` does not hold
    /// `width * height * 4` bytes, if `mask` has another size than `rect` or a grown cel
    /// does not fit in memory or the image limit, [`DocumentError::PositionOutOfRange`] and
    /// [`DocumentError::IdsExhausted`] as for [`write_indexed`](Self::write_indexed).
    pub fn write_rgba(
        &mut self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
        bytes: &[u8],
        mask: Option<&Mask>,
    ) -> Result<Vec<Change>, DocumentError> {
        self.write(layer, frame, rect, bytes, mask, PixelFormat::Rgba)
    }

    /// Returns the pixels of an indexed layer in one frame inside `rect`, in canvas
    /// coordinates: the cel's pixels where it covers the rectangle and the transparent index
    /// elsewhere. Linked cels read the same image at their own positions.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::UnknownLayer`], [`DocumentError::NotPixelLayer`] for a group,
    /// [`DocumentError::FormatMismatch`] for an RGBA layer,
    /// [`DocumentError::FrameOutOfRange`], [`DocumentError::RectOutOfBounds`] for a rectangle
    /// outside the canvas or an empty one, [`DocumentError::NoTransparentIndex`] if the cel
    /// does not cover the rectangle and the document has no transparent index, and
    /// [`DocumentError::Buffer`] if the pixels do not fit in memory.
    pub fn read_indexed(
        &self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
    ) -> Result<IndexedBuffer, DocumentError> {
        let bytes = self.read(layer, frame, rect, PixelFormat::Indexed)?;
        Ok(IndexedBuffer::from_pixels(rect.width, rect.height, bytes)?)
    }

    /// Returns the pixels of an RGBA layer in one frame inside `rect`, in canvas
    /// coordinates: the cel's pixels where it covers the rectangle and `[0, 0, 0, 0]`
    /// elsewhere. The cel opacity is not applied.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`read_indexed`](Self::read_indexed), with
    /// [`DocumentError::FormatMismatch`] for an indexed layer and never
    /// [`DocumentError::NoTransparentIndex`].
    pub fn read_rgba(
        &self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
    ) -> Result<RgbaBuffer, DocumentError> {
        let bytes = self.read(layer, frame, rect, PixelFormat::Rgba)?;
        Ok(RgbaBuffer::from_bytes(rect.width, rect.height, bytes)?)
    }

    fn read(
        &self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
        format: PixelFormat,
    ) -> Result<Vec<u8>, DocumentError> {
        let pixels = self.pixels(layer)?;
        if pixels.format != format {
            return Err(DocumentError::FormatMismatch {
                layer,
                format: pixels.format,
            });
        }
        self.check_frame(frame)?;
        self.check_rect(rect)?;
        let area = Area::from_rect(rect);
        let cel = pixels.cel(frame);
        let covered = cel.is_some_and(|(cel, image)| at(cel, image).contains(area));
        if format == PixelFormat::Indexed && self.model.transparent.is_none() && !covered {
            return Err(DocumentError::NoTransparentIndex);
        }
        let mut out = empty_grid(area, format, self.model.empty_byte())?;
        if let Some((cel, image)) = cel {
            let bpp = format.bytes_per_pixel();
            image::for_overlap(
                &mut out,
                area,
                bpp,
                image.bytes(),
                at(cel, image),
                bpp,
                |d, s| {
                    d.copy_from_slice(s);
                },
            );
        }
        Ok(out)
    }

    fn write(
        &mut self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
        bytes: &[u8],
        mask: Option<&Mask>,
        format: PixelFormat,
    ) -> Result<Vec<Change>, DocumentError> {
        let Some(write) = self.check_write(layer, frame, rect, bytes, mask, format)? else {
            return Ok(Vec::new());
        };
        match self.model.pixels(layer).and_then(|p| p.cel(frame)) {
            Some((cel, _)) => self.write_into(cel, write),
            None => self.write_new(write),
        }
    }

    /// Checks the arguments of a write. Returns `None` for an empty rectangle.
    fn check_write<'a>(
        &self,
        layer: LayerId,
        frame: usize,
        rect: Rect,
        bytes: &'a [u8],
        mask: Option<&'a Mask>,
        format: PixelFormat,
    ) -> Result<Option<Write<'a>>, DocumentError> {
        let layer_format = self.check_writable(layer)?;
        if layer_format != format {
            return Err(DocumentError::FormatMismatch {
                layer,
                format: layer_format,
            });
        }
        self.check_frame(frame)?;
        if !is_empty(rect) {
            self.check_rect(rect)?;
        }
        let too_large = BufferError::TooLarge {
            width: rect.width,
            height: rect.height,
        };
        let pixels = (rect.width as usize)
            .checked_mul(rect.height as usize)
            .ok_or(too_large.clone())?;
        let expected = pixels
            .checked_mul(format.bytes_per_pixel())
            .ok_or(too_large)?;
        if bytes.len() != expected {
            return Err(BufferError::LengthMismatch {
                expected,
                actual: bytes.len(),
            }
            .into());
        }
        if mask.is_some_and(|m| (m.width(), m.height()) != (rect.width, rect.height)) {
            return Err(BufferError::SizeMismatch.into());
        }
        if is_empty(rect) {
            return Ok(None);
        }
        let mask = mask.map(Mask::as_bytes);
        let transparent = self.model.transparent;
        let too_large = BufferError::TooLarge {
            width: rect.width,
            height: rect.height,
        };
        let data = self.checked_values(format, bytes, mask, too_large)?;
        let written = Area::from_rect(rect);
        let content = image::content(&data, rect.width, format, transparent, mask)
            .map(|area| area.offset(written.x, written.y));
        Ok(Some(Write {
            layer,
            frame,
            format,
            written,
            data,
            mask,
            content,
        }))
    }

    /// Checks the written values of the pixels inside `mask`: indices inside the palette or
    /// transparent, and RGBA alpha 0 stored as zeros, which may copy `bytes`.
    pub(super) fn checked_values<'a>(
        &self,
        format: PixelFormat,
        bytes: &'a [u8],
        mask: Option<&[u8]>,
        too_large: BufferError,
    ) -> Result<Cow<'a, [u8]>, DocumentError> {
        let transparent = self.model.transparent;
        let mut data = Cow::Borrowed(bytes);
        match format {
            PixelFormat::Indexed => {
                let colors = self.model.palette.colors().len();
                let masked = |i: usize| mask.is_none_or(|m| m.get(i) == Some(&1));
                if let Some(index) = bytes
                    .iter()
                    .enumerate()
                    .filter(|&(i, &v)| masked(i) && usize::from(v) >= colors)
                    .map(|(_, &v)| v)
                    .filter(|&v| Some(v) != transparent)
                    .min()
                {
                    return Err(DocumentError::IndexOutOfPalette { index, colors });
                }
            }
            PixelFormat::Rgba => {
                let hidden = |p: &[u8; 4]| p[3] == 0 && *p != [0; 4];
                if bytes.as_chunks::<4>().0.iter().any(hidden) {
                    let mut owned = Vec::new();
                    owned
                        .try_reserve_exact(bytes.len())
                        .map_err(|_| too_large)?;
                    owned.extend_from_slice(bytes);
                    for pixel in owned.as_chunks_mut::<4>().0 {
                        if pixel[3] == 0 {
                            *pixel = [0; 4];
                        }
                    }
                    data = Cow::Owned(owned);
                }
            }
        }
        Ok(data)
    }

    /// Writes into a frame without a cel: a new cel around the written pixels that are not
    /// empty.
    fn write_new(&mut self, write: Write<'_>) -> Result<Vec<Change>, DocumentError> {
        let Some(content) = write.content else {
            return Ok(Vec::new());
        };
        if write.format == PixelFormat::Indexed
            && self.model.transparent.is_none()
            && !all_masked(write.mask, write.written, content)
        {
            return Err(DocumentError::NoTransparentIndex);
        }
        self.check_ids(2)?;
        let (width, height) = content.size()?;
        let mut image = Image::filled(write.format, width, height, self.model.empty_byte())?;
        let bpp = write.format.bytes_per_pixel();
        paste_masked(
            image.bytes_mut(),
            content,
            &write.data,
            write.written,
            write.mask,
            bpp,
        );
        let (x, y) = position(content)?;
        let id = ImageId::new(self.new_id()?);
        let cel = CelData::new(self.new_id()?, id, x, y);
        self.make_room(1, 0, 0)?;
        let mut changes = Changes::default();
        let own = self.begin_write();
        let set = Edit::SetCel {
            layer: write.layer,
            frame: write.frame,
            cel: Some(cel),
            image: Some((id, image)),
        };
        self.record(set, &mut changes);
        let full = Area::new(0, 0, content.width, content.height);
        let touched = Touched {
            original: Area::new(0, 0, 0, 0),
            written: full,
        };
        self.touched.insert((write.layer, id), touched);
        self.end_write(own);
        Ok(changes.into_vec())
    }

    /// Writes into the image of an existing cel, growing it if needed.
    fn write_into(&mut self, cel: CelData, write: Write<'_>) -> Result<Vec<Change>, DocumentError> {
        let layer = write.layer;
        let pixels = self.pixels(layer)?;
        let current = pixels.images.get(&cel.image).ok_or(DocumentError::NoCel {
            layer,
            frame: write.frame,
        })?;
        let bounds = at(cel, current);
        let before = self
            .touched
            .get(&(layer, cel.image))
            .copied()
            .unwrap_or(Touched {
                original: current.area_at(0, 0),
                written: Area::new(0, 0, 0, 0),
            });

        // The canvas area of the image after the write, and the edit that grows it.
        let grow = match write.content {
            Some(content) if !bounds.contains(content) => {
                // Without empty pixels, the grown image must be covered by the old image and
                // the written pixels inside the mask.
                let written = write.written;
                let covers = |exact: Area| {
                    let covered =
                        bounds.pixels() + written.pixels() - bounds.intersect(written).pixels();
                    exact.pixels() == covered && all_masked(write.mask, written, written)
                };
                Some(self.grow(cel, bounds, layer, write.format, content, covers)?)
            }
            _ => None,
        };
        let area = grow.as_ref().map_or(bounds, |(area, _)| *area);

        // The pixels of the written rectangle inside the image as they will be.
        let target = write.written.intersect(area);
        let bpp = write.format.bytes_per_pixel();
        let mut next = current_grid(current, bounds, target, self.model.empty_byte())?;
        let changed = paste_masked(
            &mut next,
            target,
            &write.data,
            write.written,
            write.mask,
            bpp,
        );
        if changed.is_none() && grow.is_none() {
            return Ok(Vec::new());
        }
        let patch = match changed {
            Some(changed) if changed == target => Some((changed.offset(-area.x, -area.y), next)),
            Some(changed) => Some((
                changed.offset(-area.x, -area.y),
                crop_grid(&next, target, changed, bpp)?,
            )),
            None => None,
        };

        self.make_room(2, 0, 0)?;
        let mut changes = Changes::default();
        let own = self.begin_write();
        let mut touched = before;
        if let Some((grown, blank)) = grow {
            let relative = grown.offset(-bounds.x, -bounds.y);
            let resize = Edit::Resize {
                layer,
                image: cel.image,
                area: relative,
                buffer: Buffer::Blank(blank),
            };
            self.record(resize, &mut changes);
            touched = touched.resized(relative);
        }
        if let Some((rect, bytes)) = patch
            && let Some(rect) = rect.to_rect()
        {
            let edit = Edit::Pixels {
                layer,
                image: cel.image,
                rect,
                bytes,
            };
            self.record(edit, &mut changes);
        }
        if let Some(content) = write.content {
            let after = Touched {
                written: touched.written.union(content.offset(-area.x, -area.y)),
                ..touched
            };
            if after.target() != touched.target()
                && let Ok(pixels) = self.pixels(layer)
            {
                changes.extend(
                    pixels
                        .showing(cel.image)
                        .map(|(frame, _)| Change::Cel { layer, frame }),
                );
            }
            touched = after;
        }
        self.touched.insert((layer, cel.image), touched);
        self.end_write(own);
        Ok(changes.into_vec())
    }

    /// Plans the growth of an image at `bounds` on the canvas to take in `content`. Returns
    /// the new canvas area and an empty buffer for it.
    ///
    /// Inside an open step the image grows by a margin, at least its own size and
    /// [`MIN_MARGIN`] on each side that grows, within the canvas, so a stroke copies its
    /// image only a few times. The step crops it when it ends.
    ///
    /// Without a transparent index an indexed image has no empty pixels, so `covers` must
    /// tell that the old image and the written pixels cover the grown image, given as an
    /// argument.
    pub(super) fn grow(
        &self,
        cel: CelData,
        bounds: Area,
        layer: LayerId,
        format: PixelFormat,
        content: Area,
        covers: impl FnOnce(Area) -> bool,
    ) -> Result<(Area, Image), DocumentError> {
        let exact = bounds.union(content);
        let no_empty = format == PixelFormat::Indexed && self.model.transparent.is_none();
        if no_empty && !covers(exact) {
            return Err(DocumentError::NoTransparentIndex);
        }
        position(exact)?;
        self.check_image_area(exact)?;
        self.check_shift(layer, cel.image, exact, bounds)?;
        let mut area = exact;
        if self.history.depth() > 0 && !no_empty {
            let wide = widen(exact, bounds).intersect(self.model.canvas().union(exact));
            if position(wide).is_ok()
                && self.check_image_area(wide).is_ok()
                && self.check_shift(layer, cel.image, wide, bounds).is_ok()
            {
                area = wide;
            }
        }
        let (width, height) = area.size()?;
        let blank = Image::filled(format, width, height, 0)?;
        Ok((area, blank))
    }

    /// Checks that every cel that shows `image` can move as the image grows from `bounds` to
    /// `area`.
    fn check_shift(
        &self,
        layer: LayerId,
        image: ImageId,
        area: Area,
        bounds: Area,
    ) -> Result<(), DocumentError> {
        for (_, other) in self.pixels(layer)?.showing(image) {
            let moved = Area::new(
                i64::from(other.x),
                i64::from(other.y),
                area.width,
                area.height,
            )
            .offset(area.x - bounds.x, area.y - bounds.y);
            position(moved)?;
        }
        Ok(())
    }
}

/// Returns `exact` with a margin on each side where it reaches past `old`: the size of `old`
/// in that direction, at least [`MIN_MARGIN`].
fn widen(exact: Area, old: Area) -> Area {
    let (mx, my) = (old.width.max(MIN_MARGIN), old.height.max(MIN_MARGIN));
    let left = if exact.x < old.x {
        exact.x - mx
    } else {
        exact.x
    };
    let top = if exact.y < old.y {
        exact.y - my
    } else {
        exact.y
    };
    let right = if exact.right() > old.right() {
        exact.right() + mx
    } else {
        exact.right()
    };
    let bottom = if exact.bottom() > old.bottom() {
        exact.bottom() + my
    } else {
        exact.bottom()
    };
    Area::new(left, top, right - left, bottom - top)
}

/// Returns whether every pixel of `area` inside the written rectangle `written` is inside
/// the mask. Without a mask, every pixel is.
fn all_masked(mask: Option<&[u8]>, written: Area, area: Area) -> bool {
    let Some(mask) = mask else {
        return true;
    };
    let part = area.intersect(written);
    let width = written.width;
    (part.y..part.bottom()).all(|y| {
        (part.x..part.right()).all(|x| {
            let i = (y - written.y) * width + (x - written.x);
            usize::try_from(i).is_ok_and(|i| mask.get(i) == Some(&1))
        })
    })
}

/// Returns empty pixels for `area`: `empty` for indexed pixels, zeros for RGBA.
fn empty_grid(area: Area, format: PixelFormat, empty: u8) -> Result<Vec<u8>, BufferError> {
    let (width, height) = area.size()?;
    let too_large = BufferError::TooLarge { width, height };
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(format.bytes_per_pixel()))
        .ok_or(too_large.clone())?;
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| too_large)?;
    let fill = match format {
        PixelFormat::Indexed => empty,
        PixelFormat::Rgba => 0,
    };
    out.resize(len, fill);
    Ok(out)
}

/// Returns the pixels of `image`, placed at `bounds`, inside the canvas area `target`, with
/// empty pixels where the image does not reach.
fn current_grid(
    image: &Image,
    bounds: Area,
    target: Area,
    empty: u8,
) -> Result<Vec<u8>, BufferError> {
    if target.is_empty() {
        return Ok(Vec::new());
    }
    let format = image.format();
    let bpp = format.bytes_per_pixel();
    let mut out = empty_grid(target, format, empty)?;
    image::for_overlap(&mut out, target, bpp, image.bytes(), bounds, bpp, |d, s| {
        d.copy_from_slice(s);
    });
    Ok(out)
}

/// Copies the pixels of `src`, covering `src_area`, that lie inside `mask` into `dst`,
/// covering `dst_area`. Returns the canvas bounds of the pixels that changed.
fn paste_masked(
    dst: &mut [u8],
    dst_area: Area,
    src: &[u8],
    src_area: Area,
    mask: Option<&[u8]>,
    bpp: usize,
) -> Option<Area> {
    let overlap = dst_area.intersect(src_area);
    let width = usize::try_from(overlap.width).ok()?;
    let start =
        |area: Area, y: i64| usize::try_from((y - area.y) * area.width + overlap.x - area.x).ok();
    let mut changed = Area::new(0, 0, 0, 0);
    for y in overlap.y..overlap.bottom() {
        let (Some(s), Some(d)) = (start(src_area, y), start(dst_area, y)) else {
            continue;
        };
        let (Some(from), Some(to)) = (
            src.get(s * bpp..(s + width) * bpp),
            dst.get_mut(d * bpp..(d + width) * bpp),
        ) else {
            continue;
        };
        let keep = match mask.map(|m| m.get(s..s + width)) {
            Some(None) => continue,
            Some(keep) => keep,
            None => None,
        };
        let mut first = None;
        let mut last = 0;
        if keep.is_none() && from == to {
            continue;
        }
        for (x, (from, to)) in from
            .chunks_exact(bpp)
            .zip(to.chunks_exact_mut(bpp))
            .enumerate()
        {
            if keep.is_some_and(|k| k.get(x) != Some(&1)) || from == to {
                continue;
            }
            to.copy_from_slice(from);
            first.get_or_insert(x);
            last = x;
        }
        if let Some(first) = first {
            // Both values are below the overlap width, an i64.
            let row = Area::new(overlap.x + first as i64, y, (last - first + 1) as i64, 1);
            changed = changed.union(row);
        }
    }
    (!changed.is_empty()).then_some(changed)
}
