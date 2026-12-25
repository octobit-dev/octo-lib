//! Reading version 2 files into a document.

use std::collections::{BTreeMap, BTreeSet};

use super::container::{Chunk, Chunks, Fields, is_critical};
use super::history::Log;
use super::tag::{
    self, CELL, FRAM, HEAD, HIST, HKEY, HSIG, IMAG, INDX, ITIL, LAYR, META, OEND, PALT, PRVW, TSET,
    VIEW,
};
use super::{
    COLOR_NAMED, Grid, Info, LAYER_COLLAPSED, LAYER_LOCKED, LAYER_VISIBLE, LIMITS, Limits,
    MAX_MAP_ENTRIES, MAX_NESTING, MAX_RAMPS, NO_TRANSPARENT, TILE, VALUE_TEXT, View,
    is_safe_to_copy, is_tiled, tiles,
};
use crate::document::{
    CelData, Content, FrameKeys, Layer, MAX_DEPTH, MAX_DURATION, Model, Pixels, Props,
    check_canvas_size, position,
};
use crate::memory::{owned, push, room};
use crate::octo::{Limit, OctoError, ReadOptions};
use crate::{BlendMode, Document, DocumentError, Image, ImageId, LayerId, Palette, PixelFormat};

/// Reads a version 2 file.
pub(crate) fn read(bytes: &[u8], options: &ReadOptions) -> Result<(Document, Info), OctoError> {
    read_within(bytes, options, &LIMITS)
}

/// Reads a version 2 file that stays within `limits`.
pub(super) fn read_within(
    bytes: &[u8],
    options: &ReadOptions,
    limits: &Limits,
) -> Result<(Document, Info), OctoError> {
    let mut chunks = Chunks::open(bytes, limits.chunks)?;
    if chunks.draft && !options.allow_draft {
        return Err(OctoError::Draft);
    }
    let mut reader = Reader::new(limits, false);
    while !reader.chunk(&chunks.next_chunk()?)? {}
    chunks.finish()?;
    reader.finish()
}

/// Reads the document of a history keyframe: a chunk stream without a file header, in
/// parts of whole chunks. Unlike a file, it must not hold critical data that a [`Document`]
/// drops, since a replay from it could never match, and no history, index or preview.
/// Other ancillary chunks are skipped.
pub(super) struct NestedReader(Reader);

impl NestedReader {
    pub(super) fn new() -> Self {
        Self(Reader::new(&LIMITS, true))
    }

    /// Reads the chunks of a part and returns whether the last one was `OEND`.
    pub(super) fn part(&mut self, bytes: &[u8]) -> Result<bool, OctoError> {
        let left = self.0.limits.chunks.saturating_sub(self.0.count);
        let mut chunks = Chunks::nested(bytes, left);
        loop {
            if self.0.chunk(&chunks.next_chunk()?)? {
                chunks.finish()?;
                return Ok(true);
            }
            if chunks.is_at_end() {
                return Ok(false);
            }
        }
    }

    /// Returns the document after the last part.
    pub(super) fn finish(self) -> Result<(Document, Info), OctoError> {
        self.0.finish()
    }
}

/// Takes the chunks of a file or a keyframe one by one.
struct Reader {
    limits: Limits,
    nested: bool,
    /// Chunks read so far.
    count: usize,
    /// `None` before `HEAD`.
    state: Option<State>,
}

impl Reader {
    fn new(limits: &Limits, nested: bool) -> Self {
        Self {
            limits: *limits,
            nested,
            count: 0,
            state: None,
        }
    }

    /// Reads a chunk and returns whether it was `OEND`, the last one.
    fn chunk(&mut self, chunk: &Chunk<'_>) -> Result<bool, OctoError> {
        // For the state of the inflater, map nodes and small lists.
        room(&[])?;
        self.count += 1;
        let nested = self.nested;
        let Some(state) = &mut self.state else {
            if chunk.tag != HEAD {
                return Err(OctoError::ChunkOrder(HEAD));
            }
            self.state = Some(State::new(chunk, &self.limits)?);
            return Ok(false);
        };
        if chunk.tag != ITIL {
            state.end_tiles()?;
        }
        match chunk.tag {
            OEND if chunk.is_empty() => return Ok(true),
            OEND => {
                return Err(OctoError::Malformed {
                    chunk: OEND,
                    reason: "OEND has a payload",
                });
            }
            INDX | HIST | HKEY | HSIG | PRVW if nested => {
                return Err(OctoError::ChunkOrder(chunk.tag));
            }
            // The index only helps lazy readers; this one reads chunks in order.
            INDX if self.count == 2 => {}
            PALT => state.palette(chunk)?,
            FRAM => state.frames(chunk)?,
            LAYR => state.layer(chunk)?,
            CELL => state.cel(chunk)?,
            IMAG => state.image(chunk)?,
            ITIL => state.tile(chunk)?,
            HEAD | INDX => return Err(OctoError::ChunkOrder(chunk.tag)),
            TSET => return Err(OctoError::Unsupported("tilesets")),
            tag if is_critical(tag) => return Err(OctoError::UnknownCriticalChunk(tag)),
            _ if nested => {}
            META if chunk.has_known_codec() => state.meta(chunk)?,
            VIEW if chunk.has_known_codec() => state.view(chunk)?,
            // Kept as stored and not checked here: a broken log never keeps the document
            // from opening.
            HKEY | HIST | HSIG => {
                state.count_kept()?;
                let log = state.info.history.get_or_insert_with(Log::empty);
                log.push_stored(chunk.to_stored()?)?;
            }
            // Unknown ancillary chunks that are safe to copy are kept for the editor that
            // saves the file. A lowercase third letter is reserved in 2.x; as in PNG, such
            // a chunk is read as unknown, and it is not kept, since 2.x writers must not
            // write it.
            tag if !tag::is_known(tag) && is_safe_to_copy(tag) && chunk.has_known_codec() => {
                state.keep(chunk)?;
            }
            // Other ancillary chunks: those of later milestones, unknown ones that are
            // unsafe to copy, and chunks with a codec this library does not know.
            _ => {}
        }
        Ok(false)
    }

    /// Checks references and builds the document.
    fn finish(self) -> Result<(Document, Info), OctoError> {
        let state = self.state.ok_or(OctoError::ChunkOrder(HEAD))?;
        // A replay without them would not match the checkpoints.
        if self.nested && state.has_ramps {
            return Err(OctoError::Unsupported("palette ramps"));
        }
        state.build()
    }
}

/// A layer as the file describes it, before its cels are attached.
struct LayerRecord {
    id: LayerId,
    parent: Option<LayerId>,
    /// The pixel format, or `None` for a group.
    format: Option<PixelFormat>,
    props: Props,
    depth: usize,
}

/// An image being filled from `ITIL` chunks.
struct Tiling {
    id: u32,
    /// The number of the last tile read, row by row.
    last: Option<u64>,
    written: u64,
}

/// What the reader has learned so far.
struct State {
    width: u32,
    height: u32,
    color_mode: PixelFormat,
    transparent: Option<u8>,
    palette_id: u32,
    next_id: u32,
    info: Info,
    /// Every object id, to find ids used twice. References are checked by kind elsewhere.
    ids: BTreeSet<u32>,
    palette: Option<Palette>,
    durations: Option<Vec<u32>>,
    layers: Vec<LayerRecord>,
    /// Index into `layers` by id.
    layer_index: BTreeMap<LayerId, usize>,
    cels: Vec<(LayerId, usize, CelData)>,
    images: BTreeMap<ImageId, Image>,
    pixels: u64,
    tiling: Option<Tiling>,
    has_meta: bool,
    /// Raw bytes of the unknown chunks kept so far.
    kept: usize,
    /// How many history and unknown chunks were kept so far.
    kept_chunks: usize,
    /// Bytes that the names, keys and texts to come may hold.
    strings: usize,
    limits: Limits,
    /// Whether the palette has ramps, which a document does not hold.
    has_ramps: bool,
}

impl State {
    /// Reads `HEAD`.
    fn new(chunk: &Chunk<'_>, limits: &Limits) -> Result<Self, OctoError> {
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload).with_strings(limits.strings);
        let width = f.u32()?;
        let height = f.u32()?;
        if width == 0 || height == 0 {
            return Err(f.error("the canvas is empty"));
        }
        if check_canvas_size(width, height).is_err() {
            return Err(OctoError::Limit(Limit::Canvas { width, height }));
        }
        let (color_mode, transparent) = read_mode(&mut f)?;
        let palette_id = f.u32()?;
        let (pixel_width, pixel_height, grid) = read_shape(&mut f)?;
        let next_id = f.u32()?;
        let name = f.name()?;
        Ok(Self {
            width,
            height,
            color_mode,
            transparent,
            palette_id,
            next_id,
            info: Info {
                name,
                pixel_width,
                pixel_height,
                grid,
                ..Info::default()
            },
            ids: BTreeSet::new(),
            palette: None,
            durations: None,
            layers: Vec::new(),
            layer_index: BTreeMap::new(),
            cels: Vec::new(),
            images: BTreeMap::new(),
            pixels: 0,
            tiling: None,
            has_meta: false,
            kept: 0,
            kept_chunks: 0,
            strings: f.strings(),
            limits: *limits,
            has_ramps: false,
        })
    }

    /// Registers an object id: not 0, below `next id` and not used before.
    fn add_id(&mut self, id: u32) -> Result<(), OctoError> {
        if id == 0 || id >= self.next_id || !self.ids.insert(id) {
            return Err(OctoError::InvalidId(id));
        }
        Ok(())
    }

    /// Counts a chunk that writing puts back.
    fn count_kept(&mut self) -> Result<(), OctoError> {
        self.kept_chunks += 1;
        match self.kept_chunks > self.limits.kept_chunks {
            true => Err(OctoError::Limit(Limit::Chunks)),
            false => Ok(()),
        }
    }

    /// Keeps an unknown chunk that is safe to copy. Kept chunks hold at most 256 MiB
    /// together, checked before decompressing, since a small file can claim far more.
    fn keep(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        self.count_kept()?;
        self.kept = self
            .kept
            .checked_add(chunk.raw_len())
            .filter(|&kept| kept <= self.limits.unknown)
            .ok_or(OctoError::Limit(Limit::UnknownChunks))?;
        let payload = owned(chunk.payload()?)?;
        push(&mut self.info.unknown_chunks, (chunk.tag, payload))?;
        Ok(())
    }

    /// Reads `PALT`. A file of this version of the library has one palette.
    fn palette(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        if self.palette.is_some() {
            return Err(OctoError::Unsupported("alternate palettes"));
        }
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload).with_strings(self.strings);
        let record = read_palette(&mut f)?;
        self.strings = f.strings();
        self.add_id(record.id)?;
        if record.id != self.palette_id {
            return Err(OctoError::BadReference {
                chunk: HEAD,
                id: self.palette_id,
            });
        }
        self.has_ramps = record.has_ramps;
        self.palette = Some(record.palette);
        self.info.palette_name = record.name;
        self.info.color_names = record.color_names;
        Ok(())
    }

    /// Reads `FRAM`.
    fn frames(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        if self.durations.is_some() {
            return Err(OctoError::ChunkOrder(FRAM));
        }
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload);
        let count = f.count(4, self.limits.frames, Limit::Frames)?;
        if count == 0 {
            return Err(f.error("a document has no frames"));
        }
        room(&[(count, 4)])?;
        let mut durations = Vec::with_capacity(count);
        for _ in 0..count {
            let duration = f.u32()?;
            if duration == 0 || duration > MAX_DURATION {
                return Err(f.error("a frame duration is outside 1 to 65535 ms"));
            }
            durations.push(duration);
        }
        self.durations = Some(durations);
        Ok(())
    }

    /// Reads `LAYR`. Parents come before their children.
    fn layer(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        if self.layers.len() >= self.limits.layers {
            return Err(OctoError::Limit(Limit::Layers));
        }
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload).with_strings(self.strings);
        let record = read_layer(&mut f)?;
        self.strings = f.strings();
        let id = record.id;
        self.add_id(id)?;
        let id = LayerId::new(id);
        let (parent, depth) = match record.parent {
            0 => (None, 1),
            raw => {
                let record = self
                    .layer_index
                    .get(&LayerId::new(raw))
                    .and_then(|&i| self.layers.get(i))
                    .ok_or(OctoError::BadReference {
                        chunk: LAYR,
                        id: raw,
                    })?;
                (Some(record.id), record.depth + 1)
            }
        };
        if depth > MAX_DEPTH {
            return Err(OctoError::TooDeep);
        }
        self.layer_index.insert(id, self.layers.len());
        let record = LayerRecord {
            id,
            parent,
            format: record.format,
            props: record.props,
            depth,
        };
        push(&mut self.layers, record)?;
        Ok(())
    }

    /// Reads `CELL`. References are resolved once every chunk is read.
    fn cel(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        if self.cels.len() >= self.limits.cels {
            return Err(OctoError::Limit(Limit::Cels));
        }
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload);
        let (layer, frame, cel) = read_cel(&mut f)?;
        self.add_id(cel.id)?;
        push(&mut self.cels, (layer, frame, cel))?;
        Ok(())
    }

    /// Reads `IMAG`: the pixels, or for a tiled image an image of empty pixels that the
    /// following `ITIL` chunks fill.
    fn image(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload);
        let id = f.u32()?;
        let format = match f.u8()? {
            2 => return Err(OctoError::Unsupported("tilemap images")),
            3 => return Err(OctoError::Unsupported("mask images")),
            value => self::format(&f, value, "pixel format")?,
        };
        let storage = f.u8()?;
        let tile_size = f.u16()?;
        let width = f.u32()?;
        let height = f.u32()?;
        if width == 0 || height == 0 {
            return Err(f.error("an image is empty"));
        }
        let tiled = match (storage, tile_size) {
            (0, 0) if !is_tiled(width, height) => false,
            (1, 256) if is_tiled(width, height) => true,
            (0 | 1, 0 | 256) => return Err(f.error("the storage does not fit the image size")),
            (0 | 1, size) => {
                return Err(OctoError::UnsupportedValue {
                    chunk: IMAG,
                    field: "tile size",
                    value: u32::from(size),
                });
            }
            (storage, _) => {
                return Err(OctoError::UnsupportedValue {
                    chunk: IMAG,
                    field: "storage",
                    value: u32::from(storage),
                });
            }
        };
        let count = u64::from(width) * u64::from(height);
        if count > self.limits.image_pixels {
            return Err(OctoError::Limit(Limit::ImagePixels));
        }
        self.pixels += count;
        if self.pixels > self.limits.total_pixels {
            return Err(OctoError::Limit(Limit::TotalPixels));
        }
        let len = count as usize * format.bytes_per_pixel();
        if !tiled && f.remaining() < len {
            return Err(f.error("the payload ends before its fields"));
        }
        self.add_id(id)?;
        let empty = self.transparent.unwrap_or(0);
        let mut image = Image::filled(format, width, height, empty).map_err(DocumentError::from)?;
        if tiled {
            self.tiling = Some(Tiling {
                id,
                last: None,
                written: 0,
            });
        } else {
            image.bytes_mut().copy_from_slice(f.take(len)?);
        }
        room(&[])?;
        self.images.insert(ImageId::new(id), image);
        Ok(())
    }

    /// Reads `ITIL`, one tile of the image just read.
    fn tile(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        let Some(tiling) = self.tiling.as_mut() else {
            return Err(OctoError::ChunkOrder(ITIL));
        };
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload);
        let id = f.u32()?;
        let column = f.u32()?;
        let row = f.u32()?;
        let Some(image) = self
            .images
            .get_mut(&ImageId::new(id))
            .filter(|_| id == tiling.id)
        else {
            return Err(OctoError::ChunkOrder(ITIL));
        };
        let (width, height) = (image.width(), image.height());
        let (columns, rows) = (tiles(width), tiles(height));
        if column >= columns || row >= rows {
            return Err(f.error("a tile lies outside its image"));
        }
        let number = u64::from(row) * u64::from(columns) + u64::from(column);
        if tiling.last.is_some_and(|last| number <= last) {
            return Err(f.error("tiles are not in row order or repeat"));
        }
        tiling.last = Some(number);
        tiling.written += 1;
        let bpp = image.format().bytes_per_pixel();
        let (x, y) = (column * TILE, row * TILE);
        let tile_width = (width - x).min(TILE) as usize;
        let tile_height = (height - y).min(TILE) as usize;
        let row_len = tile_width * bpp;
        if f.remaining() != row_len * tile_height {
            return Err(f.error("a tile's length does not fit its size"));
        }
        let stride = width as usize * bpp;
        let bytes = image.bytes_mut();
        for line in 0..tile_height {
            let start = (y as usize + line) * stride + x as usize * bpp;
            let source = f.take(row_len)?;
            let target = bytes
                .get_mut(start..start + row_len)
                .ok_or(OctoError::Malformed {
                    chunk: ITIL,
                    reason: "a tile lies outside its image",
                })?;
            target.copy_from_slice(source);
        }
        Ok(())
    }

    /// Ends the tiles of an image. Without a transparent index, an indexed image has no
    /// empty tile to leave out.
    fn end_tiles(&mut self) -> Result<(), OctoError> {
        let Some(tiling) = self.tiling.take() else {
            return Ok(());
        };
        let Some(image) = self.images.get(&ImageId::new(tiling.id)) else {
            return Ok(());
        };
        let all = u64::from(tiles(image.width())) * u64::from(tiles(image.height()));
        if image.format() == PixelFormat::Indexed
            && self.transparent.is_none()
            && tiling.written != all
        {
            return Err(OctoError::Malformed {
                chunk: ITIL,
                reason: "a tile is missing, and the document has no transparent index",
            });
        }
        Ok(())
    }

    /// Reads `mETa`. Text values are kept, other values checked and dropped.
    fn meta(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        if self.has_meta {
            return Err(OctoError::ChunkOrder(META));
        }
        self.has_meta = true;
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload).with_strings(self.strings);
        let mut budget = self.limits.map_entries;
        let count = f.count(6, budget, Limit::MapEntries)?;
        let mut last: Option<String> = None;
        for _ in 0..count {
            budget = spend(budget)?;
            let key = f.name()?;
            if last
                .as_ref()
                .is_some_and(|last| key.as_bytes() <= last.as_bytes())
            {
                return Err(f.error("map keys are not sorted or repeat"));
            }
            let kind = f.u8()?;
            if kind == VALUE_TEXT {
                let value = f.text()?;
                self.info.meta.insert(key.clone(), value);
            } else {
                skip_value(&mut f, kind, 1, &mut budget)?;
            }
            last = Some(key);
        }
        self.strings = f.strings();
        Ok(())
    }

    /// Reads `vIEW`.
    fn view(&mut self, chunk: &Chunk<'_>) -> Result<(), OctoError> {
        if self.info.view.is_some() {
            return Err(OctoError::ChunkOrder(VIEW));
        }
        let payload = chunk.payload()?;
        let mut f = chunk.fields(&payload);
        let layer = f.u32()?;
        let frame = f.u32()? as usize;
        let zoom = f.u16()?;
        let primary = f.rgba()?;
        let secondary = f.rgba()?;
        let count = usize::from(f.u16()?);
        f.check_count(count, 4, usize::from(u16::MAX), Limit::RecentColors)?;
        room(&[(count, 12)])?;
        let recent = (0..count).map(|_| f.rgba()).collect::<Result<_, _>>()?;
        self.info.view = Some(View {
            active_layer: (layer != 0).then_some(LayerId::new(layer)),
            active_frame: frame,
            zoom,
            primary,
            secondary,
            recent,
        });
        Ok(())
    }

    /// Checks references and builds the document.
    fn build(mut self) -> Result<(Document, Info), OctoError> {
        let palette = self.palette.take().ok_or(OctoError::ChunkOrder(PALT))?;
        let durations = self.durations.take().ok_or(OctoError::ChunkOrder(FRAM))?;
        let frames = durations.len();
        // Map nodes, child lists and frame keys. Pixels, names and lists only move.
        room(&[
            (self.layers.len(), 3 * size_of::<Layer>()),
            (self.cels.len(), 256),
            (frames, 16),
        ])?;
        let mut model = Model::new(
            self.width,
            self.height,
            palette,
            self.palette_id,
            self.transparent,
        );
        model.color_mode = self.color_mode;
        model.durations = durations;
        model.frame_keys = FrameKeys::new(frames);

        for record in std::mem::take(&mut self.layers) {
            let content = match record.format {
                Some(format) => Content::Pixel(Pixels::new(format)),
                None => Content::Group,
            };
            model.layers.insert(
                record.id,
                Layer {
                    id: record.id,
                    props: record.props,
                    content,
                    parent: record.parent,
                    children: Vec::new(),
                },
            );
            match record.parent.and_then(|p| model.layers.get_mut(&p)) {
                Some(parent) => parent.children.push(record.id),
                None => model.roots.push(record.id),
            }
        }

        // Which layer each image belongs to.
        let mut owners: BTreeMap<ImageId, LayerId> = BTreeMap::new();
        for &(layer, frame, cel) in &self.cels {
            let bad_layer = OctoError::BadReference {
                chunk: CELL,
                id: layer.get(),
            };
            let pixels = model.pixels_mut(layer).ok_or(bad_layer)?;
            if frame >= frames {
                return Err(OctoError::Malformed {
                    chunk: CELL,
                    reason: "a cel's frame does not exist",
                });
            }
            if pixels.cels.get(frame).is_some() {
                return Err(OctoError::Malformed {
                    chunk: CELL,
                    reason: "a layer has two cels in one frame",
                });
            }
            pixels.cels.set(frame, Some(cel));
            let owner = *owners.entry(cel.image).or_insert(layer);
            if owner != layer {
                return Err(OctoError::Unsupported(
                    "images shared by cels of different layers",
                ));
            }
            if !pixels.images.contains_key(&cel.image) {
                let image = self
                    .images
                    .remove(&cel.image)
                    .ok_or(OctoError::BadReference {
                        chunk: CELL,
                        id: cel.image.get(),
                    })?;
                if image.format() != pixels.format {
                    return Err(OctoError::Malformed {
                        chunk: CELL,
                        reason: "an image's format differs from its layer's",
                    });
                }
                pixels.images.insert(cel.image, image);
            }
            // Every cel ends within i32 coordinates, as in a document, so a writer can crop
            // it without overflow.
            position(pixels.area(cel))?;
        }
        // Images that no cel shows are dropped.

        let colors = model.palette.colors().len();
        if let Some(index) = model.first_invalid_index(colors, model.transparent) {
            return Err(DocumentError::IndexOutOfPalette { index, colors }.into());
        }
        for layer in model.layers.values_mut() {
            if let Content::Pixel(pixels) = &mut layer.content
                && pixels.format == PixelFormat::Rgba
            {
                for image in pixels.images.values_mut() {
                    clear_hidden_colors(image.bytes_mut());
                }
            }
        }

        if let Some(view) = &self.info.view
            && let Some(layer) = view.active_layer
            && !model.layers.contains_key(&layer)
        {
            return Err(OctoError::BadReference {
                chunk: VIEW,
                id: layer.get(),
            });
        }
        let doc = Document::from_model(model, u64::from(self.next_id));
        Ok((doc, self.info))
    }
}

/// Reads the color mode and the transparent index of `HEAD`.
pub(super) fn read_mode(f: &mut Fields<'_>) -> Result<(PixelFormat, Option<u8>), OctoError> {
    let mode = f.u8()?;
    let color_mode = format(f, mode, "color mode")?;
    let _reserved = f.u8()?;
    let transparent = match f.u16()? {
        NO_TRANSPARENT => None,
        index => Some(u8::try_from(index).map_err(|_| f.error("invalid transparent index"))?),
    };
    Ok((color_mode, transparent))
}

/// Reads the pixel aspect ratio and the grid of `HEAD`.
pub(super) fn read_shape(f: &mut Fields<'_>) -> Result<(u8, u8, Grid), OctoError> {
    let (pixel_width, pixel_height) = (f.u8()?, f.u8()?);
    let grid = Grid {
        x: f.i16()?,
        y: f.i16()?,
        width: f.u16()?,
        height: f.u16()?,
    };
    Ok((pixel_width, pixel_height, grid))
}

/// The fields of a `PALT` record.
pub(super) struct PaletteRecord {
    pub(super) id: u32,
    pub(super) name: String,
    pub(super) palette: Palette,
    pub(super) color_names: Vec<Option<String>>,
    /// Whether it has ramps, which a document does not hold.
    pub(super) has_ramps: bool,
}

/// Reads the fields of a `PALT` record.
pub(super) fn read_palette(f: &mut Fields<'_>) -> Result<PaletteRecord, OctoError> {
    let id = f.u32()?;
    let name = f.name()?;
    let count = usize::from(f.u16()?);
    if count == 0 {
        return Err(f.error("a palette has no colors"));
    }
    f.check_count(count, 5, crate::MAX_COLORS, Limit::Colors)?;
    let mut colors = Vec::with_capacity(count);
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        colors.push(f.rgba()?);
        // Bit 1, locked, is editor behavior that a document does not hold yet, and no state
        // hash covers it.
        let flags = f.u8()?;
        names.push(if flags & COLOR_NAMED != 0 {
            Some(f.name()?)
        } else {
            None
        });
    }
    // Ramps are checked and dropped: a document does not hold them yet.
    let ramps = usize::from(f.u16()?);
    f.check_count(ramps, 6, MAX_RAMPS, Limit::Ramps)?;
    for _ in 0..ramps {
        f.name()?;
        let length = usize::from(f.u16()?);
        if length == 0 || length > crate::MAX_COLORS {
            return Err(f.error("a ramp has no colors or more than 256"));
        }
        if f.take(length)?.iter().any(|&i| usize::from(i) >= count) {
            return Err(f.error("a ramp index is outside the palette"));
        }
    }
    while names.last().is_some_and(Option::is_none) {
        names.pop();
    }
    let palette =
        Palette::new(colors).map_err(|_| f.error("a palette has no colors or more than 256"))?;
    Ok(PaletteRecord {
        id,
        name,
        palette,
        color_names: names,
        has_ramps: ramps > 0,
    })
}

/// The fields of a `LAYR` record of a pixel layer or a group.
pub(super) struct LayerFields {
    pub(super) id: u32,
    /// The parent, 0 at the root.
    pub(super) parent: u32,
    /// The pixel format, or `None` for a group.
    pub(super) format: Option<PixelFormat>,
    pub(super) props: Props,
}

/// Reads the fields of a `LAYR` record. A layer kind this library cannot hold is an error.
pub(super) fn read_layer(f: &mut Fields<'_>) -> Result<LayerFields, OctoError> {
    let id = f.u32()?;
    let parent = f.u32()?;
    let kind = f.u8()?;
    let layer_format = f.u8()?;
    let format = match kind {
        0 if layer_format == 2 => return Err(f.error("a pixel layer has the tilemap format")),
        0 => Some(format(f, layer_format, "layer format")?),
        1 if layer_format == 0 => None,
        1 => return Err(f.error("a group has a pixel format")),
        2 => return Err(OctoError::Unsupported("tilemap layers")),
        3 => return Err(OctoError::Unsupported("adjustment layers")),
        4 => return Err(OctoError::Unsupported("reference layers")),
        kind => {
            return Err(OctoError::UnsupportedValue {
                chunk: f.tag(),
                field: "layer kind",
                value: u32::from(kind),
            });
        }
    };
    let props = read_props(f)?;
    Ok(LayerFields {
        id,
        parent,
        format,
        props,
    })
}

/// Reads the fields of a `LAYR` record from the flags to the name.
pub(super) fn read_props(f: &mut Fields<'_>) -> Result<Props, OctoError> {
    // Flags 3 to 5 are editor behavior that a document does not hold yet, and no state hash
    // covers them, nor the place, default and flags of a mask that is not there.
    let flags = f.u16()?;
    let opacity = f.u8()?;
    let blend = f.u8()?;
    let _reserved = f.u16()?;
    let tileset = f.u32()?;
    let mask = f.u32()?;
    let _mask_x = f.i32()?;
    let _mask_y = f.i32()?;
    let _mask_default = f.u8()?;
    let _mask_flags = f.u8()?;
    let name = f.name()?;
    let blend = BlendMode::from_octo(blend).ok_or(OctoError::UnsupportedValue {
        chunk: f.tag(),
        field: "blend mode",
        value: u32::from(blend),
    })?;
    if tileset != 0 {
        return Err(f.error("a layer that is not a tilemap has a tileset"));
    }
    if mask != 0 {
        return Err(OctoError::Unsupported("layer masks"));
    }
    Ok(Props {
        name,
        visible: flags & LAYER_VISIBLE != 0,
        locked: flags & LAYER_LOCKED != 0,
        collapsed: flags & LAYER_COLLAPSED != 0,
        opacity,
        blend,
    })
}

/// Reads the fields of a `CELL` record: the layer, the frame and the cel.
pub(super) fn read_cel(f: &mut Fields<'_>) -> Result<(LayerId, usize, CelData), OctoError> {
    let id = f.u32()?;
    let layer = LayerId::new(f.u32()?);
    let frame = f.u32()? as usize;
    let image = ImageId::new(f.u32()?);
    let x = f.i32()?;
    let y = f.i32()?;
    let opacity = f.u8()?;
    let _reserved = f.u8()?;
    if f.i16()? != 0 {
        return Err(OctoError::Unsupported("cel z-indices"));
    }
    let cel = CelData {
        id,
        image,
        x,
        y,
        opacity,
    };
    Ok((layer, frame, cel))
}

/// Reads a pixel format: 0 indexed, 1 RGBA.
pub(super) fn format(
    f: &Fields<'_>,
    value: u8,
    field: &'static str,
) -> Result<PixelFormat, OctoError> {
    match value {
        0 => Ok(PixelFormat::Indexed),
        1 => Ok(PixelFormat::Rgba),
        value => Err(OctoError::UnsupportedValue {
            chunk: f.tag(),
            field,
            value: u32::from(value),
        }),
    }
}

/// Sets RGBA pixels with alpha 0 to `[0, 0, 0, 0]`, as documents store them.
fn clear_hidden_colors(bytes: &mut [u8]) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        if pixel[3] == 0 {
            *pixel = [0; 4];
        }
    }
}

/// Counts one map or list entry against the limit for the whole file.
fn spend(budget: usize) -> Result<usize, OctoError> {
    budget
        .checked_sub(1)
        .ok_or(OctoError::Limit(Limit::MapEntries))
}

/// Checks a typed value of a map or list (spec/octo.md, section 4.10) and skips it.
fn skip_value(
    f: &mut Fields<'_>,
    kind: u8,
    depth: usize,
    budget: &mut usize,
) -> Result<(), OctoError> {
    match kind {
        1 => {
            f.bool()?;
        }
        2..=4 | 8 => {
            f.take(8)?;
        }
        5 => {
            f.text()?;
        }
        6 => {
            let len = f.u32()? as usize;
            f.take(len)?;
        }
        7 => {
            f.take(4)?;
        }
        9 | 12 => {
            f.take(16)?;
        }
        10 | 11 => {
            if depth >= MAX_NESTING {
                return Err(OctoError::Limit(Limit::Nesting));
            }
            let min_size = if kind == 10 { 2 } else { 6 };
            let count = f.count(min_size, MAX_MAP_ENTRIES, Limit::MapEntries)?;
            let mut last: Option<String> = None;
            for _ in 0..count {
                *budget = spend(*budget)?;
                if kind == 11 {
                    let key = f.name()?;
                    if last
                        .as_ref()
                        .is_some_and(|last| key.as_bytes() <= last.as_bytes())
                    {
                        return Err(f.error("map keys are not sorted or repeat"));
                    }
                    last = Some(key);
                }
                let inner = f.u8()?;
                skip_value(f, inner, depth + 1, budget)?;
            }
        }
        _ => return Err(f.error("a value has an unknown type")),
    }
    Ok(())
}
