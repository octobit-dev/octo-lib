//! Writing documents as version 2 files, canonically (spec/octo.md, section 7).

use std::borrow::Cow;
use std::collections::BTreeMap;

use super::container::{
    CHUNK_OVERHEAD, Deflater, HEADER_LEN, Out, OutChunk, Tag, header, parts_len,
};
use super::tag::{self, CELL, FRAM, HEAD, IMAG, INDX, ITIL, LAYR, META, OEND, PALT, VIEW};
use super::{
    COLOR_NAMED, Grid, Info, LAYER_COLLAPSED, LAYER_LOCKED, LAYER_VISIBLE, LIMITS, Limits,
    NO_TRANSPARENT, NONE, TILE, VALUE_TEXT, View, is_safe_to_copy, is_tiled, tiles,
};
use crate::document::{CelData, Content, Model, Props};
use crate::memory::{self, OutOfMemory, list, push, room};
use crate::octo::{Limit, OctoError};
use crate::{BufferError, Document, DocumentError, Image, ImageId, LayerId, Palette, PixelFormat};

/// What `iNDX` lists about a chunk besides its type, offset and size.
#[derive(Clone, Copy)]
pub(super) struct Entry {
    object: u32,
    frame: u32,
    tile: u32,
}

impl Entry {
    pub(super) const NONE: Self = Self {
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

/// An image as it is written, usually cropped to its visible pixels.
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

/// Takes the critical chunks of a document in canonical order, `HEAD` first and without
/// `iNDX` and `OEND`: a file compresses them, a state hash feeds them to SHA-256 and a
/// keyframe stores them.
pub(super) trait Sink {
    /// Takes a chunk whose raw payload is `parts` one after the other.
    fn chunk(&mut self, tag: Tag, entry: Entry, parts: &[&[u8]]) -> Result<(), OctoError>;
}

/// What [`critical_chunks`] does with the empty pixels around the content of an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Margins {
    /// Leaves them out, and cels without a visible pixel too, as a file does.
    Cropped,
    /// Keeps images and cels as they are, so later history edits fit them.
    Kept,
}

/// The chunks of a file.
struct FileChunks {
    chunks: Vec<(OutChunk, Entry)>,
    deflater: Deflater,
}

impl Sink for FileChunks {
    fn chunk(&mut self, tag: Tag, entry: Entry, parts: &[&[u8]]) -> Result<(), OctoError> {
        let chunk = match tag {
            IMAG | ITIL => OutChunk::deflated(tag, parts, &mut self.deflater)?,
            _ => {
                let mut payload = list(parts_len(parts)?)?;
                for part in parts {
                    payload.extend_from_slice(part);
                }
                OutChunk::stored(tag, payload)?
            }
        };
        push(&mut self.chunks, (chunk, entry))?;
        Ok(())
    }
}

/// Writes a document and its info as a version 2 file.
pub(crate) fn write(doc: &Document, info: &Info) -> Result<Vec<u8>, OctoError> {
    write_within(doc, info, &LIMITS, false)
}

/// Writes a document and its info as a version 2 file that stays within `limits`. `log_ends` is
/// whether the caller knows that the log in `info` ends at the document.
pub(super) fn write_within(
    doc: &Document,
    info: &Info,
    limits: &Limits,
    log_ends: bool,
) -> Result<Vec<u8>, OctoError> {
    // The document never hands out u32::MAX, so its next id fits.
    let next_id = u32::try_from(doc.next_id()).map_err(|_| DocumentError::IdsExhausted)?;
    for &(tag, _) in &info.unknown_chunks {
        let letters = tag.iter().all(u8::is_ascii_alphabetic);
        if !letters || tag::is_known(tag) || !is_safe_to_copy(tag) {
            return Err(OctoError::InvalidChunkType(tag));
        }
    }
    let model = doc.model();
    let texts = check_info(model, info, limits)?;
    let mut sink = FileChunks {
        chunks: Vec::new(),
        deflater: Deflater::new()?,
    };
    critical_chunks(model, info, next_id, Margins::Cropped, limits, &mut sink)?;
    let mut chunks = sink.chunks;
    small_parts(model, info, texts)?;
    if !info.meta.is_empty() {
        push(&mut chunks, (meta(info)?, Entry::NONE))?;
    }
    if let Some(view) = &info.view {
        push(&mut chunks, (view_chunk(view, model)?, Entry::NONE))?;
    }
    // A log that does not end at this document gets a gap (spec/octo.md, section 6.2).
    let (log, gap) = match &info.history {
        Some(log) => log.for_file(doc, info, log_ends)?,
        None => (&[][..], Vec::new()),
    };
    let mut unknown = list(info.unknown_chunks.len())?;
    for (tag, payload) in &info.unknown_chunks {
        unknown.push(OutChunk::stored(*tag, memory::copy(payload)?)?);
    }

    // `HEAD` comes before the index, which lists everything after itself.
    let ((head, _), chunks) = chunks.split_first().ok_or(OctoError::ChunkOrder(HEAD))?;
    let after = || {
        let log = log.iter().chain(&gap).map(AsRef::as_ref);
        let extra = log.chain(&unknown).map(|chunk| (chunk, Entry::NONE));
        chunks
            .iter()
            .map(|(chunk, entry)| (chunk, *entry))
            .chain(extra)
    };
    if after().count() + 3 > limits.chunks {
        return Err(OctoError::Limit(Limit::Chunks));
    }
    let index = index(after(), HEADER_LEN + head.size())?;
    let oend = OutChunk::stored(OEND, Vec::new())?;
    let total = HEADER_LEN
        + head.size()
        + index.size()
        + after().map(|(c, _)| c.size()).sum::<usize>()
        + oend.size();
    let mut out = list(total)?;
    out.extend_from_slice(&header());
    head.append_to(&mut out)?;
    index.append_to(&mut out)?;
    for (chunk, _) in after() {
        chunk.append_to(&mut out)?;
    }
    oend.append_to(&mut out)?;
    Ok(out)
}

/// Gives `sink` the critical chunks of a document in canonical order, with `next_id` in
/// `HEAD`. The names must fit the string limit.
pub(super) fn critical_chunks(
    model: &Model,
    info: &Info,
    next_id: u32,
    margins: Margins,
    limits: &Limits,
    sink: &mut dyn Sink,
) -> Result<(), OctoError> {
    if model.durations.len() > limits.frames {
        return Err(OctoError::Limit(Limit::Frames));
    }
    let order = tree_order(model)?;
    if order.len() > limits.layers {
        return Err(OctoError::Limit(Limit::Layers));
    }

    let names = names_len(model, info);
    if names > limits.strings as u64 {
        return Err(OctoError::Limit(Limit::Strings));
    }
    // The names are in memory, so their length fits.
    let names = names as usize;
    small_parts(model, info, names)?;

    // Cels and images in tree order of their layers, then by frame.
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
                    let cropped = crop(cel.image, image, model.transparent, margins)?;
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
    small_parts(model, info, names)?;
    let by_frame = by_frame(&images, model.durations.len())?;

    sink.chunk(HEAD, Entry::NONE, &[&head(model, info, next_id)?])?;
    let palette = palette(model, info)?;
    sink.chunk(PALT, Entry::object(model.palette_id), &[&palette])?;
    sink.chunk(FRAM, Entry::NONE, &[&frames(model)?])?;
    for &id in &order {
        if let Some(layer) = model.layers.get(&id) {
            sink.chunk(LAYR, Entry::object(id.get()), &[&layer_payload(layer)?])?;
        }
    }
    for &(layer, frame, cel) in &cels {
        let mut out = Out::default();
        write_cel(&mut out, layer, frame, cel)?;
        let entry = Entry {
            object: cel.id,
            frame: u32::try_from(frame).map_err(|_| OctoError::Limit(Limit::Frames))?,
            tile: NONE,
        };
        sink.chunk(CELL, entry, &[&out.bytes])?;
    }
    let mut tile = Vec::new();
    for (frame, image) in by_frame.iter().filter_map(|&at| images.get(at)) {
        let frame = u32::try_from(*frame).map_err(|_| OctoError::Limit(Limit::Frames))?;
        image_chunks(image, frame, model.transparent, &mut tile, sink)?;
    }
    Ok(())
}

/// Writes the fields of a `CELL` record.
pub(super) fn write_cel(
    out: &mut Out,
    layer: LayerId,
    frame: usize,
    cel: CelData,
) -> Result<(), OctoError> {
    out.u32(cel.id);
    out.u32(layer.get());
    out.count(frame)?;
    out.u32(cel.image.get());
    out.i32(cel.x);
    out.i32(cel.y);
    out.u8(cel.opacity);
    out.u8(0);
    out.i16(0);
    Ok(())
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

/// Checks what the names, metadata and unknown chunks of a file hold together. Returns the
/// bytes of all names and metadata.
fn check_info(model: &Model, info: &Info, limits: &Limits) -> Result<usize, OctoError> {
    if info.meta.len() > limits.map_entries {
        return Err(OctoError::Limit(Limit::MapEntries));
    }
    let unknown = info.unknown_chunks.iter().map(|(_, payload)| payload.len());
    if info.unknown_chunks.len() > limits.kept_chunks {
        return Err(OctoError::Limit(Limit::Chunks));
    }
    if total(unknown) > limits.unknown as u64 {
        return Err(OctoError::Limit(Limit::UnknownChunks));
    }
    let meta = info.meta.iter().map(|(key, value)| key.len() + value.len());
    let strings = names_len(model, info) + total(meta);
    if strings > limits.strings as u64 {
        return Err(OctoError::Limit(Limit::Strings));
    }
    Ok(strings as usize)
}

/// Returns how many bytes the names in the critical chunks hold.
pub(super) fn names_len(model: &Model, info: &Info) -> u64 {
    // Names past the last color are not written.
    let colors = info.color_names.iter().take(model.palette.colors().len());
    let names = [info.name.len(), info.palette_name.len()]
        .into_iter()
        .chain(colors.flatten().map(String::len))
        .chain(model.layers.values().map(|layer| layer.props.name.len()));
    total(names)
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

/// Crops an image to its visible pixels, or keeps its size, with RGBA pixels of alpha 0 as
/// `[0, 0, 0, 0]`. Returns `None` if nothing is left.
fn crop(
    id: ImageId,
    image: &Image,
    transparent: Option<u8>,
    margins: Margins,
) -> Result<Option<Cropped<'_>>, OctoError> {
    let own = image.area_at(0, 0);
    let area = match margins {
        Margins::Kept => own,
        Margins::Cropped => match image.content(transparent) {
            Some(area) => area,
            None => return Ok(None),
        },
    };
    let format = image.format();
    let bpp = format.bytes_per_pixel();
    let (width, height) = area.size().map_err(DocumentError::from)?;
    // The area lies inside the image, whose size fits in u32 and its pixels in memory.
    let (Ok(dx), Ok(dy)) = (i32::try_from(area.x), i32::try_from(area.y)) else {
        return Err(DocumentError::PositionOutOfRange.into());
    };
    let rgba = format == PixelFormat::Rgba;
    let whole = area == own;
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

fn head(model: &Model, info: &Info, next_id: u32) -> Result<Vec<u8>, OctoError> {
    let mut out = Out::default();
    out.u32(model.width);
    out.u32(model.height);
    write_mode(&mut out, model.color_mode, model.transparent);
    out.u32(model.palette_id);
    write_shape(&mut out, info.pixel_width, info.pixel_height, info.grid);
    out.u32(next_id);
    out.name(&info.name)?;
    Ok(out.bytes)
}

/// Writes the color mode and the transparent index of `HEAD`.
pub(super) fn write_mode(out: &mut Out, color_mode: PixelFormat, transparent: Option<u8>) {
    out.u8(format_code(color_mode));
    out.u8(0);
    out.u16(transparent.map_or(NO_TRANSPARENT, u16::from));
}

/// Writes the pixel aspect ratio and the grid of `HEAD`.
pub(super) fn write_shape(out: &mut Out, pixel_width: u8, pixel_height: u8, grid: Grid) {
    out.u8(pixel_width);
    out.u8(pixel_height);
    out.i16(grid.x);
    out.i16(grid.y);
    out.u16(grid.width);
    out.u16(grid.height);
}

fn palette(model: &Model, info: &Info) -> Result<Vec<u8>, OctoError> {
    let mut out = Out::default();
    let names = &info.color_names;
    write_palette(
        &mut out,
        model.palette_id,
        &info.palette_name,
        &model.palette,
        names,
    )?;
    Ok(out.bytes)
}

/// Writes the fields of a `PALT` record without ramps.
pub(super) fn write_palette(
    out: &mut Out,
    id: u32,
    name: &str,
    palette: &Palette,
    color_names: &[Option<String>],
) -> Result<(), OctoError> {
    let colors = palette.colors();
    out.u32(id);
    out.name(name)?;
    out.u16(u16::try_from(colors.len()).map_err(|_| OctoError::Limit(Limit::Colors))?);
    for (i, &color) in colors.iter().enumerate() {
        out.reserve(0)?;
        out.rgba(color);
        match color_names.get(i).and_then(Option::as_deref) {
            Some(name) => {
                out.u8(COLOR_NAMED);
                out.name(name)?;
            }
            None => out.u8(0),
        }
    }
    // No ramps.
    out.u16(0);
    Ok(())
}

fn frames(model: &Model) -> Result<Vec<u8>, OctoError> {
    let mut out = Out::default();
    out.count(model.durations.len())?;
    for &duration in &model.durations {
        out.u32(duration);
    }
    Ok(out.bytes)
}

fn layer_payload(layer: &crate::Layer) -> Result<Vec<u8>, OctoError> {
    let mut out = Out::default();
    write_layer(
        &mut out,
        layer.id,
        layer.parent,
        layer.format(),
        &layer.props,
    )?;
    Ok(out.bytes)
}

/// Writes the fields of a `LAYR` record of a pixel layer, or of a group for `None`.
pub(super) fn write_layer(
    out: &mut Out,
    id: LayerId,
    parent: Option<LayerId>,
    format: Option<PixelFormat>,
    props: &Props,
) -> Result<(), OctoError> {
    out.u32(id.get());
    out.u32(parent.map_or(0, LayerId::get));
    out.u8(u8::from(format.is_none()));
    out.u8(format.map_or(0, format_code));
    write_props(out, props)
}

/// Writes the fields of a `LAYR` record from the flags to the name.
pub(super) fn write_props(out: &mut Out, props: &Props) -> Result<(), OctoError> {
    let flags = [
        (props.visible, LAYER_VISIBLE),
        (props.locked, LAYER_LOCKED),
        (props.collapsed, LAYER_COLLAPSED),
    ]
    .iter()
    .filter(|(set, _)| *set)
    .fold(0, |flags, (_, bit)| flags | bit);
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
    out.name(&props.name)
}

/// Adds `IMAG` and, for an image larger than 256x256, its `ITIL` chunks without the tiles
/// whose pixels are all empty. `tile` is a buffer to reuse.
fn image_chunks(
    image: &Cropped<'_>,
    frame: u32,
    transparent: Option<u8>,
    tile: &mut Vec<u8>,
    sink: &mut dyn Sink,
) -> Result<(), OctoError> {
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
        return sink.chunk(IMAG, entry, &[&out.bytes, &image.bytes]);
    }
    sink.chunk(IMAG, entry, &[&out.bytes])?;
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
            sink.chunk(ITIL, entry, &[tile])?;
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
fn index<'a>(
    chunks: impl Iterator<Item = (&'a OutChunk, Entry)> + Clone,
    start: usize,
) -> Result<OutChunk, OctoError> {
    // Type, object, frame, tile, offset and size.
    const ENTRY: usize = 28;
    let count = chunks.clone().count();
    let size = CHUNK_OVERHEAD + 4 + ENTRY * count;
    let mut offset = (start + size) as u64;
    let mut out = Out {
        bytes: list(4 + ENTRY * count)?,
    };
    out.count(count)?;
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

pub(super) fn format_code(format: PixelFormat) -> u8 {
    match format {
        PixelFormat::Indexed => 0,
        _ => 1,
    }
}
