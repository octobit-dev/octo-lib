//! Writing documents as version 2 files, canonically (spec/octo.md, section 7).

use std::borrow::Cow;
use std::collections::BTreeMap;

use super::container::{CHUNK_OVERHEAD, Deflater, HEADER_LEN, Out, OutChunk, Tag, header};
use super::tag::{self, CELL, FRAM, HEAD, IMAG, INDX, ITIL, LAYR, META, OEND, PALT, VIEW};
use super::{
    COLOR_NAMED, Info, LAYER_COLLAPSED, LAYER_LOCKED, LAYER_VISIBLE, LIMITS, Limits,
    NO_TRANSPARENT, NONE, TILE, VALUE_TEXT, View, is_safe_to_copy, is_tiled, tiles,
};
use crate::document::{CelData, Content, Model};
use crate::memory::{OutOfMemory, room};
use crate::octo::{Limit, OctoError};
use crate::{BufferError, Document, DocumentError, Image, ImageId, LayerId, PixelFormat};

/// What `iNDX` lists about a chunk besides its type, offset and size.
#[derive(Clone, Copy)]
struct Entry {
    object: u32,
    frame: u32,
    tile: u32,
}

impl Entry {
    const NONE: Self = Self {
        object: 0,
        frame: NONE,
        tile: NONE,
    };

    fn object(object: u32) -> Self {
        Self {
            object,
            ..Self::NONE
        }
    }
}

/// An image cropped to its visible pixels.
struct Cropped<'a> {
    id: ImageId,
    format: PixelFormat,
    width: u32,
    height: u32,
    bytes: Cow<'a, [u8]>,
    /// Where the cropped image starts in the original one.
    dx: i32,
    dy: i32,
}

impl Cropped<'_> {
    /// Returns how many tiles the image is stored as at most, 0 for one stored whole.
    fn tiles(&self) -> usize {
        if is_tiled(self.width, self.height) {
            tiles(self.width) as usize * tiles(self.height) as usize
        } else {
            0
        }
    }
}

/// Writes a document and its info as a version 2 file.
pub(crate) fn write(doc: &Document, info: &Info) -> Result<Vec<u8>, OctoError> {
    write_within(doc, info, &LIMITS)
}

/// Writes a document and its info as a version 2 file that stays within `limits`.
pub(super) fn write_within(
    doc: &Document,
    info: &Info,
    limits: &Limits,
) -> Result<Vec<u8>, OctoError> {
    let model = doc.model();
    if model.durations.len() > limits.frames {
        return Err(OctoError::Limit(Limit::Frames));
    }
    let order = tree_order(model)?;
    if order.len() > limits.layers {
        return Err(OctoError::Limit(Limit::Layers));
    }
    // The document never hands out u32::MAX, so its next id fits.
    let next_id = u32::try_from(doc.next_id()).map_err(|_| DocumentError::IdsExhausted)?;
    for &(tag, _) in &info.unknown_chunks {
        let letters = tag.iter().all(u8::is_ascii_alphabetic);
        if !letters || tag::is_known(tag) || !is_safe_to_copy(tag) {
            return Err(OctoError::InvalidChunkType(tag));
        }
    }
    let texts = check_info(model, info, limits)?;
    small_parts(model, info, texts)?;

    // Cels and images in tree order of their layers, then by frame. Images and cels without
    // visible pixels are left out.
    let (count, image_count) = totals(model);
    let mut cels = list(count)?;
    let mut images: Vec<(usize, Cropped<'_>)> = list(image_count)?;
    let mut pixels = 0u64;
    for &layer in &order {
        let Some(layer_pixels) = model.pixels(layer) else {
            continue;
        };
        let mut done: BTreeMap<ImageId, Option<(i32, i32)>> = BTreeMap::new();
        for (frame, cel) in layer_pixels.cels.iter() {
            let Some(image) = layer_pixels.images.get(&cel.image) else {
                continue;
            };
            let offset = match done.get(&cel.image) {
                Some(&offset) => offset,
                None => {
                    room(&[])?;
                    let cropped = crop(cel.image, image, model.transparent)?;
                    let offset = cropped.as_ref().map(|c| (c.dx, c.dy));
                    if let Some(cropped) = cropped {
                        let count = u64::from(cropped.width) * u64::from(cropped.height);
                        if count > limits.image_pixels {
                            return Err(OctoError::Limit(Limit::ImagePixels));
                        }
                        pixels += count;
                        images.push((frame, cropped));
                    }
                    done.insert(cel.image, offset);
                    offset
                }
            };
            let Some((dx, dy)) = offset else {
                continue;
            };
            // A cel's image ends within i32 coordinates, so this does not overflow.
            let (Some(x), Some(y)) = (cel.x.checked_add(dx), cel.y.checked_add(dy)) else {
                return Err(DocumentError::PositionOutOfRange.into());
            };
            cels.push((layer, frame, CelData { x, y, ..cel }));
        }
    }
    if cels.len() > limits.cels {
        return Err(OctoError::Limit(Limit::Cels));
    }
    if pixels > limits.total_pixels {
        return Err(OctoError::Limit(Limit::TotalPixels));
    }
    // The crops are done, so what is left of memory is for the chunks.
    small_parts(model, info, texts)?;
    let by_frame = by_frame(&images, model.durations.len())?;

    let tiles = images.iter().map(|(_, image)| image.tiles()).sum::<usize>();
    // Two for the palette and the frames, two for the metadata and the editor state.
    let count = order.len() + cels.len() + images.len() + tiles + info.unknown_chunks.len() + 4;
    let mut chunks = list(count)?;
    chunks.push((palette(model, info)?, Entry::object(model.palette_id)));
    chunks.push((frames(model)?, Entry::NONE));
    for &id in &order {
        if let Some(layer) = model.layers.get(&id) {
            chunks.push((layer_chunk(layer)?, Entry::object(id.get())));
        }
    }
    for &(layer, frame, cel) in &cels {
        let mut out = Out::default();
        out.u32(cel.id);
        out.u32(layer.get());
        out.count(frame)?;
        out.u32(cel.image.get());
        out.i32(cel.x);
        out.i32(cel.y);
        out.u8(cel.opacity);
        out.u8(0);
        out.i16(0);
        let entry = Entry {
            object: cel.id,
            frame: u32::try_from(frame).map_err(|_| OctoError::Limit(Limit::Frames))?,
            tile: NONE,
        };
        chunks.push((OutChunk::stored(CELL, out.bytes)?, entry));
    }
    let mut deflater = Deflater::new()?;
    let mut tile = Vec::new();
    for (frame, image) in by_frame.iter().filter_map(|&at| images.get(at)) {
        let frame = u32::try_from(*frame).map_err(|_| OctoError::Limit(Limit::Frames))?;
        let context = Images {
            transparent: model.transparent,
            deflater: &mut deflater,
            tile: &mut tile,
        };
        image_chunks(image, frame, context, &mut chunks)?;
    }
    small_parts(model, info, texts)?;
    if !info.meta.is_empty() {
        chunks.push((meta(info)?, Entry::NONE));
    }
    if let Some(view) = &info.view {
        chunks.push((view_chunk(view, model)?, Entry::NONE));
    }
    for (tag, payload) in &info.unknown_chunks {
        let mut copy = list(payload.len())?;
        copy.extend_from_slice(payload);
        chunks.push((OutChunk::stored(*tag, copy)?, Entry::NONE));
    }
    // HEAD, iNDX and OEND.
    if chunks.len() + 3 > limits.chunks {
        return Err(OctoError::Limit(Limit::Chunks));
    }

    let head = head(model, info, next_id)?;
    let index = index(&chunks, HEADER_LEN + head.size())?;
    let oend = OutChunk::stored(OEND, Vec::new())?;
    let total = HEADER_LEN
        + head.size()
        + index.size()
        + chunks.iter().map(|(c, _)| c.size()).sum::<usize>()
        + oend.size();
    let mut out = list(total)?;
    out.extend_from_slice(&header());
    head.append_to(&mut out)?;
    index.append_to(&mut out)?;
    for (chunk, _) in &chunks {
        chunk.append_to(&mut out)?;
    }
    oend.append_to(&mut out)?;
    Ok(out)
}

/// Checks that memory has room for the small allocations of writing: the layers, frames, cels,
/// metadata and `texts` bytes of strings of the file, without the pixels.
fn small_parts(model: &Model, info: &Info, texts: usize) -> Result<(), OutOfMemory> {
    // Lists double as they fill, and the old one is there while the new one is filled.
    room(&[
        (texts, 4),
        (info.meta.len(), 64),
        (info.view.as_ref().map_or(0, |view| view.recent.len()), 16),
        (model.layers.len(), 256),
        (model.durations.len(), 16),
        (totals(model).0, 128),
    ])
}

/// Returns the positions of `images` by first frame. Those of one frame keep their order. A
/// counting sort takes less code than the one of the standard library, which counts on
/// WebAssembly.
fn by_frame(images: &[(usize, Cropped<'_>)], frames: usize) -> Result<Vec<usize>, OctoError> {
    // First the number of images of each frame, then the place of the next one.
    let mut places = list(frames)?;
    places.resize(frames, 0);
    for &(frame, _) in images {
        if let Some(count) = places.get_mut(frame) {
            *count += 1;
        }
    }
    let mut start = 0;
    for place in &mut places {
        start += std::mem::replace(place, start);
    }
    let mut sorted = list(images.len())?;
    sorted.resize(images.len(), 0);
    for (at, &(frame, _)) in images.iter().enumerate() {
        if let Some(place) = places.get_mut(frame) {
            if let Some(slot) = sorted.get_mut(*place) {
                *slot = at;
            }
            *place += 1;
        }
    }
    Ok(sorted)
}

/// Returns the number of cels and of images in a document.
fn totals(model: &Model) -> (usize, usize) {
    let mut totals = (0, 0);
    for layer in model.layers.values() {
        if let Content::Pixel(pixels) = &layer.content {
            totals.0 += pixels.cels.len();
            totals.1 += pixels.images.len();
        }
    }
    totals
}

/// Returns an empty list with room for `len` items.
fn list<T>(len: usize) -> Result<Vec<T>, OctoError> {
    let mut list = Vec::new();
    list.try_reserve_exact(len)
        .map_err(|_| OctoError::OutOfMemory)?;
    Ok(list)
}

/// Checks what the names, metadata and unknown chunks of a file hold together. Returns the
/// bytes of all names and metadata.
fn check_info(model: &Model, info: &Info, limits: &Limits) -> Result<usize, OctoError> {
    if info.meta.len() > limits.map_entries {
        return Err(OctoError::Limit(Limit::MapEntries));
    }
    let unknown = info.unknown_chunks.iter().map(|(_, payload)| payload.len());
    if total(unknown) > limits.unknown as u64 {
        return Err(OctoError::Limit(Limit::UnknownChunks));
    }
    // Names past the last color are not written.
    let colors = info.color_names.iter().take(model.palette.colors().len());
    let strings = [info.name.len(), info.palette_name.len()]
        .into_iter()
        .chain(colors.flatten().map(String::len))
        .chain(model.layers.values().map(|layer| layer.props.name.len()))
        .chain(info.meta.iter().map(|(key, value)| key.len() + value.len()));
    let strings = total(strings);
    if strings > limits.strings as u64 {
        return Err(OctoError::Limit(Limit::Strings));
    }
    Ok(strings as usize)
}

/// Adds up lengths of data in memory, which fits in 64 bits.
fn total(lengths: impl Iterator<Item = usize>) -> u64 {
    lengths.map(|len| len as u64).sum()
}

/// Returns every layer in tree order: each list bottom to top, a layer before its children.
fn tree_order(model: &Model) -> Result<Vec<LayerId>, OctoError> {
    fn visit(model: &Model, list: &[LayerId], out: &mut Vec<LayerId>) {
        for &id in list {
            out.push(id);
            if let Some(layer) = model.layers.get(&id) {
                visit(model, &layer.children, out);
            }
        }
    }
    let mut out = list(model.layers.len())?;
    visit(model, &model.roots, &mut out);
    Ok(out)
}

/// Crops an image to its visible pixels, with RGBA pixels of alpha 0 as `[0, 0, 0, 0]`.
/// Returns `None` if no pixel is visible.
fn crop(
    id: ImageId,
    image: &Image,
    transparent: Option<u8>,
) -> Result<Option<Cropped<'_>>, OctoError> {
    let Some(area) = image.content(transparent) else {
        return Ok(None);
    };
    let format = image.format();
    let bpp = format.bytes_per_pixel();
    let (width, height) = area.size().map_err(DocumentError::from)?;
    // The area lies inside the image, whose size fits in u32 and its pixels in memory.
    let (Ok(dx), Ok(dy)) = (i32::try_from(area.x), i32::try_from(area.y)) else {
        return Err(DocumentError::PositionOutOfRange.into());
    };
    let rgba = format == PixelFormat::Rgba;
    let whole = area == image.area_at(0, 0);
    let bytes = if whole && !(rgba && has_hidden_colors(image.bytes())) {
        Cow::Borrowed(image.bytes())
    } else {
        let stride = image.width() as usize * bpp;
        let row_len = width as usize * bpp;
        let mut out = Vec::new();
        out.try_reserve_exact(row_len * height as usize)
            .map_err(|_| DocumentError::Buffer(BufferError::TooLarge { width, height }))?;
        // The area lies inside the image, so these offsets are within its bytes.
        let (left, top) = (dx as usize * bpp, dy as usize);
        for row in top..top + height as usize {
            let start = row * stride + left;
            let line = image
                .bytes()
                .get(start..start + row_len)
                .ok_or(DocumentError::PositionOutOfRange)?;
            out.extend_from_slice(line);
        }
        if rgba {
            for pixel in out.as_chunks_mut::<4>().0 {
                if pixel[3] == 0 {
                    *pixel = [0; 4];
                }
            }
        }
        Cow::Owned(out)
    };
    Ok(Some(Cropped {
        id,
        format,
        width,
        height,
        bytes,
        dx,
        dy,
    }))
}

/// Returns whether an RGBA pixel with alpha 0 has a color other than 0.
fn has_hidden_colors(bytes: &[u8]) -> bool {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] == 0 && *pixel != [0; 4])
}

fn head(model: &Model, info: &Info, next_id: u32) -> Result<OutChunk, OctoError> {
    let mut out = Out::default();
    out.u32(model.width);
    out.u32(model.height);
    out.u8(format_code(model.color_mode));
    out.u8(0);
    out.u16(model.transparent.map_or(NO_TRANSPARENT, u16::from));
    out.u32(model.palette_id);
    out.u8(info.pixel_width);
    out.u8(info.pixel_height);
    out.i16(info.grid.x);
    out.i16(info.grid.y);
    out.u16(info.grid.width);
    out.u16(info.grid.height);
    out.u32(next_id);
    out.name(&info.name)?;
    OutChunk::stored(HEAD, out.bytes)
}

fn palette(model: &Model, info: &Info) -> Result<OutChunk, OctoError> {
    let colors = model.palette.colors();
    let mut out = Out::default();
    out.u32(model.palette_id);
    out.name(&info.palette_name)?;
    out.u16(u16::try_from(colors.len()).map_err(|_| OctoError::Limit(Limit::Colors))?);
    for (i, &color) in colors.iter().enumerate() {
        out.rgba(color);
        match info.color_names.get(i).and_then(Option::as_deref) {
            Some(name) => {
                out.u8(COLOR_NAMED);
                out.name(name)?;
            }
            None => out.u8(0),
        }
    }
    // No ramps.
    out.u16(0);
    OutChunk::stored(PALT, out.bytes)
}

fn frames(model: &Model) -> Result<OutChunk, OctoError> {
    let mut out = Out::default();
    out.count(model.durations.len())?;
    for &duration in &model.durations {
        out.u32(duration);
    }
    OutChunk::stored(FRAM, out.bytes)
}

fn layer_chunk(layer: &crate::Layer) -> Result<OutChunk, OctoError> {
    let (kind, format) = match &layer.content {
        Content::Pixel(pixels) => (0, format_code(pixels.format)),
        Content::Group => (1, 0),
    };
    let props = &layer.props;
    let flags = [
        (props.visible, LAYER_VISIBLE),
        (props.locked, LAYER_LOCKED),
        (props.collapsed, LAYER_COLLAPSED),
    ]
    .iter()
    .filter(|(set, _)| *set)
    .fold(0, |flags, (_, bit)| flags | bit);
    let mut out = Out::default();
    out.u32(layer.id.get());
    out.u32(layer.parent.map_or(0, LayerId::get));
    out.u8(kind);
    out.u8(format);
    out.u16(flags);
    out.u8(props.opacity);
    out.u8(props.blend.octo());
    // Reserved.
    out.u16(0);
    // No tileset, no mask: mask image, position, default value and flags.
    out.u32(0);
    out.u32(0);
    out.i32(0);
    out.i32(0);
    out.u8(0);
    out.u8(0);
    out.name(&props.name)?;
    OutChunk::stored(LAYR, out.bytes)
}

/// What writing images shares: the transparent index, the compressor and a buffer for
/// tiles.
struct Images<'a> {
    transparent: Option<u8>,
    deflater: &'a mut Deflater,
    tile: &'a mut Vec<u8>,
}

/// Adds `IMAG` and, for an image larger than 256x256, its `ITIL` chunks without the tiles
/// whose pixels are all empty.
fn image_chunks(
    image: &Cropped<'_>,
    frame: u32,
    context: Images<'_>,
    chunks: &mut Vec<(OutChunk, Entry)>,
) -> Result<(), OctoError> {
    let Images {
        transparent,
        deflater,
        tile,
    } = context;
    let id = image.id.get();
    let tiled = is_tiled(image.width, image.height);
    room(&[])?;
    let mut out = Out::default();
    out.u32(id);
    out.u8(format_code(image.format));
    out.u8(u8::from(tiled));
    out.u16(if tiled { 256 } else { 0 });
    out.u32(image.width);
    out.u32(image.height);
    let entry = Entry {
        object: id,
        frame,
        tile: NONE,
    };
    if !tiled {
        let parts = [out.bytes.as_slice(), &image.bytes];
        chunks.push((OutChunk::deflated(IMAG, &parts, deflater)?, entry));
        return Ok(());
    }
    chunks.push((OutChunk::deflated(IMAG, &[&out.bytes], deflater)?, entry));
    let bpp = image.format.bytes_per_pixel();
    let stride = image.width as usize * bpp;
    let columns = tiles(image.width);
    let full = 12 + TILE as usize * TILE as usize * bpp;
    if tile.capacity() < full {
        tile.try_reserve_exact(full - tile.len())
            .map_err(|_| OctoError::OutOfMemory)?;
    }
    for row in 0..tiles(image.height) {
        for column in 0..columns {
            let (x, y) = (column * TILE, row * TILE);
            let row_len = (image.width - x).min(TILE) as usize * bpp;
            let tile_height = (image.height - y).min(TILE) as usize;
            tile.clear();
            tile.extend_from_slice(&id.to_le_bytes());
            tile.extend_from_slice(&column.to_le_bytes());
            tile.extend_from_slice(&row.to_le_bytes());
            for line in 0..tile_height {
                let start = (y as usize + line) * stride + x as usize * bpp;
                let pixels = image
                    .bytes
                    .get(start..start + row_len)
                    .ok_or(DocumentError::PositionOutOfRange)?;
                tile.extend_from_slice(pixels);
            }
            let pixels = tile.get(12..).unwrap_or_default();
            if is_empty(image.format, pixels, transparent) {
                continue;
            }
            let entry = Entry {
                object: id,
                frame,
                tile: row * columns + column,
            };
            chunks.push((OutChunk::deflated(ITIL, &[tile], deflater)?, entry));
        }
    }
    Ok(())
}

/// Returns whether every pixel is empty: the transparent index, or alpha 0.
fn is_empty(format: PixelFormat, pixels: &[u8], transparent: Option<u8>) -> bool {
    match format {
        PixelFormat::Indexed => transparent.is_some_and(|t| pixels.iter().all(|&p| p == t)),
        _ => pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0),
    }
}

fn meta(info: &Info) -> Result<OutChunk, OctoError> {
    let mut out = Out::default();
    out.count(info.meta.len())?;
    // A `BTreeMap` of strings iterates keys sorted by their bytes.
    for (key, value) in &info.meta {
        out.name(key)?;
        out.u8(VALUE_TEXT);
        out.text(value)?;
    }
    OutChunk::stored(META, out.bytes)
}

/// Builds `vIEW`. A selected layer that the document does not have is written as none.
fn view_chunk(view: &View, model: &Model) -> Result<OutChunk, OctoError> {
    let layer = view
        .active_layer
        .filter(|layer| model.layers.contains_key(layer));
    let mut out = Out::default();
    out.u32(layer.map_or(0, LayerId::get));
    out.count(view.active_frame)?;
    out.u16(view.zoom);
    out.rgba(view.primary);
    out.rgba(view.secondary);
    let recent = u16::try_from(view.recent.len());
    out.u16(recent.map_err(|_| OctoError::Limit(Limit::RecentColors))?);
    for &color in &view.recent {
        out.rgba(color);
    }
    OutChunk::stored(VIEW, out.bytes)
}

/// Builds `iNDX` for chunks that start at `start` plus the size of the index itself.
fn index(chunks: &[(OutChunk, Entry)], start: usize) -> Result<OutChunk, OctoError> {
    // Type, object, frame, tile, offset and size.
    const ENTRY: usize = 28;
    let size = CHUNK_OVERHEAD + 4 + ENTRY * chunks.len();
    let mut offset = (start + size) as u64;
    let mut out = Out {
        bytes: list(4 + ENTRY * chunks.len())?,
    };
    out.count(chunks.len())?;
    for (chunk, entry) in chunks {
        let tag: Tag = chunk.tag;
        out.bytes.extend_from_slice(&tag);
        out.u32(entry.object);
        out.u32(entry.frame);
        out.u32(entry.tile);
        out.u64(offset);
        let size = u32::try_from(chunk.size()).map_err(|_| OctoError::Limit(Limit::Length))?;
        out.u32(size);
        offset += u64::from(size);
    }
    OutChunk::stored(INDX, out.bytes)
}

fn format_code(format: PixelFormat) -> u8 {
    match format {
        PixelFormat::Indexed => 0,
        _ => 1,
    }
}
