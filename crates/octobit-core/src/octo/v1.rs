//! Version 1, the format of the legacy TypeScript Studio.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};

use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use super::v2::{Info, View};
use super::{Limit, OctoError};
use crate::document::{
    CelData, Content, Layer, MAX_DEPTH, Model, Pixels, Props, check_canvas_size,
};
use crate::image::for_overlap;
use crate::indexed::pixel_count;
use crate::memory::room;
use crate::palette_file::parse_hex_color;
use crate::png::{decode_rgba, encode_rgba};
use crate::{
    BlendMode, Document, DocumentError, Image, ImageId, LayerId, Palette, PixelFormat, Rgba8,
    RgbaBuffer,
};

const MAGIC: &[u8; 4] = b"OCTO";
/// The only version this module reads and writes.
const VERSION: u16 = 1;
pub(super) const MAX_CANVAS_PIXELS: usize = 64 * 1024 * 1024;
pub(super) const MAX_FILE_PIXELS: usize = 256 * 1024 * 1024;
pub(super) const MAX_METADATA: u64 = 16 * 1024 * 1024;
/// Most bytes a list or object of the metadata takes on 32 bits while it is parsed, with its
/// first entry and without its text. The worst is an object, whose map has room for 11 entries.
const OPENING: usize = 600;
/// Most bytes each further entry of a list or object takes.
const ENTRY: usize = 240;
/// Most values in the metadata, 1 Mi, as [`Values`] counts them. All of them stay below 1 GiB.
/// A layer as Studio writes it counts 10, so 65535 layers fit.
pub(super) const MAX_VALUES: usize = 1024 * 1024;

/// The limits that reader and writer share, so a file that is written reads back; tests pass
/// lower ones.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Pixels of all blobs together, each of the canvas size.
    pixels: usize,
    /// Bytes of the metadata before compression.
    metadata: u64,
    /// Values of the metadata, as [`Values`] counts them.
    values: usize,
}

const LIMITS: Limits = Limits {
    pixels: MAX_FILE_PIXELS,
    metadata: MAX_METADATA,
    values: MAX_VALUES,
};

/// What Studio keeps in an `.octo` file next to the document: the project and editor state.
///
/// The engine does not use these values; [`write_v1`](super::write_v1) stores them so Studio gets them
/// back. Fields of the top-level metadata that this library does not know are kept too and
/// written back with the same values. Unknown fields inside layers and the palette are
/// dropped.
///
/// Set [`id`](Self::id) before writing a new project. Studio keys open projects by it, so
/// two files with the same id, for example the empty id of [`V1Info::default`], collide
/// in Studio.
#[derive(Debug, Clone, PartialEq)]
pub struct V1Info {
    /// The project id. Studio uses a random UUID and keys open projects by it. The caller
    /// must set it, unique per project: the default is empty, and two projects with the same
    /// id collide in Studio.
    pub id: String,
    /// The project name.
    pub name: String,
    /// The primary color as Studio writes it, for example `#ffffff`.
    pub primary_color: String,
    /// The secondary color as Studio writes it, for example `#000000`.
    pub secondary_color: String,
    /// Recently used colors, newest first, as Studio writes them.
    pub color_history: Vec<String>,
    /// Studio's zoom: screen pixels per canvas pixel. A value that is not finite is written as
    /// `null`, which reads back as 20, Studio's default.
    pub scale: f64,
    /// The layer selected in Studio's layer panel.
    pub active_layer: Option<LayerId>,
    /// The palette of the document.
    pub document_palette: DocumentPalette,
    unknown: Map<String, Value>,
}

impl Default for V1Info {
    /// Studio's values for a new project, with an empty id that the caller must set.
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Untitled".to_owned(),
            primary_color: "#ffffff".to_owned(),
            secondary_color: "#000000".to_owned(),
            color_history: Vec::new(),
            scale: DEFAULT_SCALE,
            active_layer: None,
            document_palette: DocumentPalette::default(),
            unknown: Map::new(),
        }
    }
}

const DEFAULT_SCALE: f64 = 20.0;

/// Studio's palette of a document: colors as hex strings with ids and optional names.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentPalette {
    /// The palette id.
    pub id: String,
    /// The palette name.
    pub name: String,
    /// Studio's palette type: `document`, `application` or `predefined`.
    pub kind: String,
    /// The colors in palette order.
    pub colors: Vec<Swatch>,
    /// Creation time in milliseconds since 1970. [`write_v1`](super::write_v1) stores a value that is
    /// not finite as 0.
    pub created_at: f64,
    /// Time of the last change in milliseconds since 1970. [`write_v1`](super::write_v1) stores a
    /// value that is not finite as 0.
    pub updated_at: f64,
}

impl Default for DocumentPalette {
    /// An empty palette named `Document`, created at time 0.
    fn default() -> Self {
        Self {
            id: "document".to_owned(),
            name: "Document".to_owned(),
            kind: "document".to_owned(),
            colors: Vec::new(),
            created_at: 0.0,
            updated_at: 0.0,
        }
    }
}

/// One color of a [`DocumentPalette`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swatch {
    /// The swatch id.
    pub id: String,
    /// The color as Studio writes it, for example `#ff004d`.
    pub hex: String,
    /// An optional label.
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(deserialize_with = "dimension")]
    width: u32,
    #[serde(deserialize_with = "dimension")]
    height: u32,
    #[serde(default)]
    primary_color: Option<String>,
    #[serde(default)]
    secondary_color: Option<String>,
    #[serde(default)]
    color_history: Option<Vec<String>>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    active_layer_index: Option<f64>,
    #[serde(default)]
    document_palette: Option<PaletteJson>,
    layers: Vec<LayerJson>,
    #[serde(flatten)]
    unknown: Map<String, Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PaletteJson {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    colors: Vec<SwatchJson>,
    #[serde(default, deserialize_with = "time")]
    created_at: f64,
    #[serde(default, deserialize_with = "time")]
    updated_at: f64,
}

#[derive(Serialize, Deserialize)]
struct SwatchJson {
    #[serde(default)]
    id: String,
    #[serde(default)]
    hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct LayerJson {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "yes")]
    visible: bool,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    collapsed: Option<bool>,
    #[serde(default = "full")]
    opacity: f64,
    #[serde(rename = "type")]
    kind: KindJson,
    #[serde(default)]
    children: Vec<LayerJson>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum KindJson {
    Pixel,
    Group,
}

/// Reads a canvas size: an integer, or a float with an integer value such as `4.0`, from 0 to
/// `u32::MAX`.
fn dimension<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let number = serde_json::Number::deserialize(deserializer)?;
    let value = match (number.as_u64(), number.as_f64()) {
        (Some(n), _) => u32::try_from(n).ok(),
        // The range check comes first, so the cast never truncates.
        (None, Some(f)) if f.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&f) => {
            Some(f as u32)
        }
        _ => None,
    };
    value.ok_or_else(|| {
        D::Error::custom(format!(
            "invalid canvas size {number}, expected an integer from 0 to {}",
            u32::MAX
        ))
    })
}

/// Reads a time stamp. `null`, which JSON writers produce for values that are not finite,
/// reads as 0.
fn time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or(0.0))
}

/// Returns `value`, or 0 if it is not finite, which JSON cannot hold.
fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

fn yes() -> bool {
    true
}

fn full() -> f64 {
    1.0
}

/// Maps Studio's opacity, a float from 0 to 1, to 0-255: values are clamped to 0-1,
/// multiplied by 255 and rounded half away from zero, so 0.5 becomes 128.
fn opacity_from_float(opacity: f64) -> u8 {
    if opacity.is_nan() {
        return 255;
    }
    // Clamped to 0-255 first, so the cast never truncates.
    (opacity.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Writes an opacity as the shortest decimal with up to 3 digits that reads back the same,
/// for example 0.5 for 128 and 1 for 255.
fn opacity_to_float(opacity: u8) -> f64 {
    for digits in [100.0, 1000.0] {
        let nearest = (f64::from(opacity) * digits / 255.0).round();
        for candidate in [nearest - 1.0, nearest, nearest + 1.0] {
            let value = candidate / digits;
            if (0.0..=1.0).contains(&value) && opacity_from_float(value) == opacity {
                return value;
            }
        }
    }
    f64::from(opacity) / 255.0
}

/// Reads a version 1 `.octo` file: the document, with one frame of 100 ms and empty
/// history, and the Studio state stored next to it.
pub(super) fn read(bytes: &[u8]) -> Result<(Document, V1Info), OctoError> {
    read_within(bytes, &LIMITS)
}

fn read_within(bytes: &[u8], limits: &Limits) -> Result<(Document, V1Info), OctoError> {
    let mut input = Input { bytes };
    if input.take(MAGIC.len())? != MAGIC {
        return Err(OctoError::NotOcto);
    }
    let version = input.u16()?;
    if version != VERSION {
        return Err(OctoError::UnsupportedVersion(version));
    }
    let meta_len = input.u32()?;
    let blob_count = input.u32()?;
    let meta = gunzip(input.take(meta_len as usize)?, limits.metadata)?;
    let values = check_values(&meta, limits)?;
    let texts = (meta.len(), 4);
    room(&[texts, (values.openings, OPENING), (values.commas, ENTRY)])?;
    let meta: Meta = serde_json::from_slice(&meta).map_err(|e| OctoError::Json(e.to_string()))?;

    let mut blobs = BTreeMap::new();
    for _ in 0..blob_count {
        room(&[])?;
        let id_len = input.u16()?;
        let id = std::str::from_utf8(input.take(usize::from(id_len))?)
            .map_err(|_| OctoError::InvalidBlobId)?;
        let png_len = input.u32()?;
        let png = input.take(png_len as usize)?;
        if blobs.insert(id, png).is_some() {
            return Err(OctoError::DuplicateBlob(id.to_owned()));
        }
    }

    let (width, height) = (meta.width, meta.height);
    if pixel_count(width, height).map_err(DocumentError::from)? > MAX_CANVAS_PIXELS
        || check_canvas_size(width, height).is_err()
    {
        return Err(OctoError::Limit(Limit::Canvas { width, height }));
    }

    // The ids of the layers in a set, and the palette.
    room(&[texts, (values.total(), 64)])?;
    let mut scan = Scan::default();
    scan.visit(&meta.layers, 1, &blobs)?;
    if (width as usize * height as usize)
        .checked_mul(scan.images)
        .is_none_or(|pixels| pixels > limits.pixels)
    {
        return Err(OctoError::Limit(Limit::TotalPixels));
    }

    // The palette takes id 1 if no layer has it, as in a new document, and otherwise the
    // first id above the layers. Images and cels follow. Kept ids leave room for all of
    // them and the document's next id below u32::MAX, so the document can still hand out
    // ids.
    let one_taken = scan.ids.contains("1");
    let keep_ids = scan.numeric
        && u64::from(scan.max_id) + u64::from(one_taken) + 2 * (blobs.len() as u64) + 1
            < u64::from(u32::MAX);
    let last_layer = if keep_ids {
        u64::from(scan.max_id)
    } else {
        scan.layers as u64
    };
    let palette_id = if last_layer == 0 || (keep_ids && !one_taken) {
        1
    } else {
        last_layer + 1
    };
    let palette_id = u32::try_from(palette_id).map_err(|_| DocumentError::IdsExhausted)?;
    let palette = match &meta.document_palette {
        Some(json) => palette_from_hex(json.colors.iter().map(|c| c.hex.as_str())),
        None => Palette::one(Rgba8::TRANSPARENT),
    };
    let transparent = palette
        .colors()
        .iter()
        .position(|color| color.a == 0)
        .and_then(|index| u8::try_from(index).ok());
    let mut model = Model::new(width, height, palette, palette_id, transparent);
    model.color_mode = PixelFormat::Rgba;
    let mut builder = Builder {
        model,
        blobs,
        used: BTreeSet::new(),
        keep_ids,
        next_id: 1,
        next_object: last_layer.max(u64::from(palette_id)) + 1,
    };
    builder.model.roots = builder.build(&meta.layers, None)?;
    if let Some(&unused) = builder.blobs.keys().find(|&&id| !builder.used.contains(id)) {
        return Err(OctoError::UnknownBlob(unused.to_owned()));
    }

    room(&[(scan.layers, size_of::<LayerId>())])?;
    let order = builder.model.panel_order();
    let active_layer = order.last().map(|&last| {
        let index = meta.active_layer_index.unwrap_or(0.0);
        // Studio clamps the index to the layer list. The cast saturates, NaN becomes 0.
        order.get(index.max(0.0) as usize).copied().unwrap_or(last)
    });
    let info = V1Info {
        id: meta.id,
        name: meta.name,
        primary_color: meta
            .primary_color
            .unwrap_or_else(|| V1Info::default().primary_color),
        secondary_color: meta
            .secondary_color
            .unwrap_or_else(|| V1Info::default().secondary_color),
        color_history: meta.color_history.unwrap_or_default(),
        scale: meta.scale.unwrap_or(DEFAULT_SCALE),
        active_layer,
        document_palette: meta
            .document_palette
            .map(DocumentPalette::from)
            .unwrap_or_default(),
        unknown: meta.unknown,
    };
    Ok((
        Document::from_model(builder.model, builder.next_object),
        info,
    ))
}

/// Writes a document with one frame as a version 1 `.octo` file, which the legacy Studio
/// opens.
///
/// Blobs are RGBA PNG. Pixel layers whose pixels are all transparent get no blob. The
/// document palette becomes Studio's palette, as described in the
/// [module documentation](super). The frame's duration is not stored, because version 1 has
/// none. The output is the same for the same document and info.
///
/// # Errors
///
/// Returns [`OctoError::NoLayers`] for a document without layers,
/// [`OctoError::TooManyFrames`] for a document with more than one frame, which also rules
/// out linked cels, [`OctoError::IndexedLayer`] for an indexed layer,
/// [`OctoError::CelOpacity`] for a cel opacity below 255, [`OctoError::BlendMode`] for a
/// blend mode other than normal, [`OctoError::OffCanvas`] for a pixel that is not empty
/// outside the canvas, [`OctoError::Png`] if a layer cannot be encoded and
/// [`OctoError::Limit`] with [`Limit::TotalPixels`] if the layers with pixels, each stored
/// at the canvas size, have more than 256 Mi pixels together, [`Limit::Metadata`] if the
/// names and the rest of the metadata take more than 16 MiB of JSON,
/// [`Limit::MetadataValues`] if that JSON has more than 1 Mi values, or [`Limit::Length`]
/// if a part does not fit the lengths of the format.
pub fn write_v1(doc: &Document, info: &V1Info) -> Result<Vec<u8>, OctoError> {
    write_within(doc, info, &LIMITS)
}

fn write_within(doc: &Document, info: &V1Info, limits: &Limits) -> Result<Vec<u8>, OctoError> {
    let model = doc.model();
    if model.roots.is_empty() {
        return Err(OctoError::NoLayers);
    }
    if model.durations.len() != 1 {
        return Err(OctoError::TooManyFrames {
            frames: model.durations.len(),
        });
    }
    let order = model.panel_order();
    if let Some(&id) = order.iter().find(|id| {
        model
            .layers
            .get(id)
            .is_some_and(|layer| layer.props.blend != BlendMode::Normal)
    }) {
        return Err(OctoError::BlendMode(id));
    }
    let active = info
        .active_layer
        .and_then(|id| order.iter().position(|&l| l == id))
        .unwrap_or(0);

    let meta = Meta {
        id: info.id.clone(),
        name: info.name.clone(),
        width: model.width,
        height: model.height,
        primary_color: Some(info.primary_color.clone()),
        secondary_color: Some(info.secondary_color.clone()),
        color_history: Some(info.color_history.clone()),
        scale: Some(info.scale),
        active_layer_index: Some(active as f64),
        document_palette: Some(palette_json(doc.palette(), &info.document_palette)),
        layers: layers_json(model, &model.roots),
        unknown: info.unknown.clone(),
    };
    let json = serde_json::to_vec(&meta).map_err(|e| OctoError::Json(e.to_string()))?;
    if json.len() as u64 > limits.metadata {
        return Err(OctoError::Limit(Limit::Metadata));
    }
    check_values(&json, limits)?;
    let mut gz = GzBuilder::new()
        .operating_system(255)
        .write(Vec::new(), Compression::default());
    gz.write_all(&json)
        .map_err(|e| OctoError::Gzip(e.to_string()))?;
    let meta = gz.finish().map_err(|e| OctoError::Gzip(e.to_string()))?;

    let mut blobs = Vec::new();
    let mut pixels = 0usize;
    for &id in &order {
        if let Some(canvas) = blob(model, id)? {
            pixels = pixels.saturating_add(canvas.as_bytes().len() / 4);
            if pixels > limits.pixels {
                return Err(OctoError::Limit(Limit::TotalPixels));
            }
            blobs.push((id.to_string(), encode_rgba(&canvas)?));
        }
    }

    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_be_bytes());
    out.extend_from_slice(&length::<u32>(meta.len())?.to_be_bytes());
    out.extend_from_slice(&length::<u32>(blobs.len())?.to_be_bytes());
    out.extend_from_slice(&meta);
    for (key, png) in blobs {
        out.extend_from_slice(&length::<u16>(key.len())?.to_be_bytes());
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(&length::<u32>(png.len())?.to_be_bytes());
        out.extend_from_slice(&png);
    }
    Ok(out)
}

/// Returns what a version 2 file keeps of the Studio state next to a document read from
/// version 1 (spec/octo.md, sections 4.11 and 9.3): the name, the palette name, the swatch
/// names where the swatch has the color of the document palette at its index, and the
/// editor state. Colors that are not hex colors become those of a new Studio project, and
/// unreadable recent colors are left out. The project id and the palette's id and times
/// are dropped, since version 2 has no random ids or times.
pub(super) fn v2_info(doc: &Document, info: V1Info) -> Info {
    let colors = doc.palette().colors();
    let mut color_names: Vec<Option<String>> = colors
        .iter()
        .zip(info.document_palette.colors)
        .map(|(&color, swatch)| {
            swatch
                .name
                .filter(|_| parse_hex_color(&swatch.hex) == Some(color))
        })
        .collect();
    while color_names.last().is_some_and(Option::is_none) {
        color_names.pop();
    }
    let defaults = View::default();
    let view = View {
        active_layer: info.active_layer,
        zoom: zoom(info.scale),
        primary: parse_hex_color(&info.primary_color).unwrap_or(defaults.primary),
        secondary: parse_hex_color(&info.secondary_color).unwrap_or(defaults.secondary),
        recent: info
            .color_history
            .iter()
            .filter_map(|hex| parse_hex_color(hex))
            .take(usize::from(u16::MAX))
            .collect(),
        ..defaults
    };
    Info {
        name: info.name,
        palette_name: info.document_palette.name,
        color_names,
        view: Some(view),
        ..Info::default()
    }
}

/// Turns Studio's scale, screen pixels per canvas pixel, into a zoom in percent from 1 to
/// 65535. A scale that is not finite gives 100%.
fn zoom(scale: f64) -> u16 {
    if scale.is_finite() {
        // Clamped first, so the cast never saturates.
        (scale * 100.0).round().clamp(1.0, f64::from(u16::MAX)) as u16
    } else {
        100
    }
}

/// Returns the pixels of a layer as an image of the canvas size, or `None` for a group and
/// for a layer without visible pixels.
fn blob(model: &Model, id: LayerId) -> Result<Option<RgbaBuffer>, OctoError> {
    let Some(pixels) = model.pixels(id) else {
        return Ok(None);
    };
    if pixels.format != PixelFormat::Rgba {
        return Err(OctoError::IndexedLayer(id));
    }
    let Some((cel, image)) = pixels.cel(0) else {
        return Ok(None);
    };
    if cel.opacity != 255 {
        return Err(OctoError::CelOpacity(id));
    }
    let at = image.area_at(i64::from(cel.x), i64::from(cel.y));
    let Some(content) = image.content(None) else {
        return Ok(None);
    };
    let canvas = model.canvas();
    if !canvas.contains(content.offset(at.x, at.y)) {
        return Err(OctoError::OffCanvas(id));
    }
    let mut out = RgbaBuffer::new(model.width, model.height, Rgba8::TRANSPARENT)
        .map_err(DocumentError::from)?;
    for_overlap(
        out.as_bytes_mut(),
        canvas,
        4,
        image.bytes(),
        at,
        4,
        |d, s| {
            d.copy_from_slice(s);
        },
    );
    Ok(Some(out))
}

/// Returns the colors of Studio's palette, or one transparent color if there are none,
/// more than 256 or one that is not a hex color.
fn palette_from_hex<'a>(mut hex: impl Iterator<Item = &'a str>) -> Palette {
    hex.try_fold(Vec::new(), |mut colors, hex| {
        colors.push(parse_hex_color(hex)?);
        Some(colors)
    })
    .and_then(|colors| Palette::new(colors).ok())
    .unwrap_or_else(|| Palette::one(Rgba8::TRANSPARENT))
}

/// Returns Studio's palette for a document: the one in `info` if its colors are the
/// document palette, otherwise the document palette with the ids of the swatches in `info`
/// and their names where the color is the same.
fn palette_json(palette: &Palette, info: &DocumentPalette) -> PaletteJson {
    let mut json = PaletteJson::from(info);
    if palette_from_hex(info.colors.iter().map(|c| c.hex.as_str())) == *palette {
        return json;
    }
    json.colors = palette
        .colors()
        .iter()
        .enumerate()
        .map(|(i, &color)| {
            let swatch = info.colors.get(i);
            let same = swatch.filter(|s| parse_hex_color(&s.hex) == Some(color));
            SwatchJson {
                id: swatch.map_or_else(|| format!("color-{i}"), |s| s.id.clone()),
                hex: same.map_or_else(|| hex_color(color), |s| s.hex.clone()),
                name: same.and_then(|s| s.name.clone()),
            }
        })
        .collect();
    json
}

/// Writes a color as Studio does, `#rrggbb`, with alpha as `#rrggbbaa` below 255.
fn hex_color(color: Rgba8) -> String {
    let Rgba8 { r, g, b, a } = color;
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

fn length<T: TryFrom<usize>>(len: usize) -> Result<T, OctoError> {
    T::try_from(len).map_err(|_| OctoError::Limit(Limit::Length))
}

fn layers_json(model: &Model, list: &[LayerId]) -> Vec<LayerJson> {
    list.iter()
        .rev()
        .filter_map(|id| model.layers.get(id))
        .map(|layer| LayerJson {
            id: layer.id.to_string(),
            name: layer.props.name.clone(),
            visible: layer.props.visible,
            locked: layer.props.locked,
            collapsed: Some(layer.props.collapsed),
            opacity: opacity_to_float(layer.props.opacity),
            kind: match layer.content {
                Content::Pixel(_) => KindJson::Pixel,
                Content::Group => KindJson::Group,
            },
            children: layers_json(model, &layer.children),
        })
        .collect()
}

fn gunzip(bytes: &[u8], max: u64) -> Result<Vec<u8>, OctoError> {
    let mut out = Vec::new();
    // The buffer of the reader and the state of the decoder take about 75 KiB.
    room(&[(bytes.len(), 1), (1, 64 << 10)])?;
    GzDecoder::new(bytes)
        .take(max + 1)
        .read_to_end(&mut out)
        .map_err(|error| match error.kind() {
            ErrorKind::OutOfMemory => OctoError::OutOfMemory,
            _ => OctoError::Gzip(error.to_string()),
        })?;
    if out.len() as u64 > max {
        return Err(OctoError::Limit(Limit::Metadata));
    }
    Ok(out)
}

/// Checks the number of values in a JSON text before it is parsed, and returns it.
fn check_values(json: &[u8], limits: &Limits) -> Result<Values, OctoError> {
    let values = Values::of(json);
    if values.total() > limits.values {
        return Err(OctoError::Limit(Limit::MetadataValues));
    }
    Ok(values)
}

/// The size of a JSON text, counted without parsing it.
#[derive(Default)]
struct Values {
    /// `[` and `{` outside strings.
    openings: usize,
    /// `,` outside strings.
    commas: usize,
}

impl Values {
    fn of(json: &[u8]) -> Self {
        let mut values = Self::default();
        let mut in_string = false;
        let mut bytes = json.iter();
        while let Some(&byte) = bytes.next() {
            match byte {
                b'"' => in_string = !in_string,
                // The next byte is escaped, so it does not end the string.
                b'\\' if in_string => {
                    bytes.next();
                }
                b'[' | b'{' if !in_string => values.openings += 1,
                b',' if !in_string => values.commas += 1,
                _ => {}
            }
        }
        values
    }

    /// Returns the number of all values, plus 1 for each empty list and object.
    fn total(&self) -> usize {
        1 + self.openings + self.commas
    }
}

/// A cursor over the file that never reads past its end.
struct Input<'a> {
    bytes: &'a [u8],
}

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], OctoError> {
        if len > self.bytes.len() {
            return Err(OctoError::Truncated);
        }
        let (head, rest) = self.bytes.split_at(len);
        self.bytes = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], OctoError> {
        <[u8; N]>::try_from(self.take(N)?).map_err(|_| OctoError::Truncated)
    }

    fn u16(&mut self) -> Result<u16, OctoError> {
        self.array().map(u16::from_be_bytes)
    }

    fn u32(&mut self) -> Result<u32, OctoError> {
        self.array().map(u32::from_be_bytes)
    }
}

/// What [`read`] learns about the layer tree before it allocates anything.
#[derive(Default)]
struct Scan {
    layers: usize,
    /// Pixel layers that have a blob.
    images: usize,
    ids: BTreeSet<String>,
    /// Whether every id is a number as `write` writes it, from 1 to `u32::MAX`.
    numeric: bool,
    max_id: u32,
}

impl Scan {
    /// Counts layers and images, checks the depth and that ids are unique.
    fn visit(
        &mut self,
        list: &[LayerJson],
        depth: usize,
        blobs: &BTreeMap<&str, &[u8]>,
    ) -> Result<(), OctoError> {
        if depth > MAX_DEPTH && !list.is_empty() {
            return Err(OctoError::TooDeep);
        }
        if depth == 1 {
            self.numeric = true;
        }
        for layer in list {
            if !self.ids.insert(layer.id.clone()) {
                return Err(OctoError::DuplicateLayerId(layer.id.clone()));
            }
            match layer.id.parse::<u32>() {
                Ok(n) if n > 0 && n.to_string() == layer.id => self.max_id = self.max_id.max(n),
                _ => self.numeric = false,
            }
            self.layers += 1;
            let has_image = layer.kind == KindJson::Pixel && blobs.contains_key(layer.id.as_str());
            self.images += usize::from(has_image);
            self.visit(&layer.children, depth + 1, blobs)?;
        }
        Ok(())
    }
}

/// Builds the layer tree of a file.
struct Builder<'a> {
    model: Model,
    blobs: BTreeMap<&'a str, &'a [u8]>,
    used: BTreeSet<String>,
    /// Whether layers keep the numbers in their file ids, as in files from `write`.
    keep_ids: bool,
    /// The next id when layers are numbered in file order.
    next_id: u64,
    /// The next id of an image or a cel, above every layer id and the palette; at the end
    /// the document's next id.
    next_object: u64,
}

impl Builder<'_> {
    /// Adds the layers of a top-to-bottom list and returns their ids bottom to top.
    fn build(
        &mut self,
        list: &[LayerJson],
        parent: Option<LayerId>,
    ) -> Result<Vec<LayerId>, OctoError> {
        room(&[(list.len(), size_of::<LayerId>())])?;
        let mut ids = Vec::with_capacity(list.len());
        for json in list {
            let id = match json.id.parse() {
                Ok(n) if self.keep_ids => LayerId::new(n),
                _ => {
                    let raw =
                        u32::try_from(self.next_id).map_err(|_| DocumentError::IdsExhausted)?;
                    self.next_id += 1;
                    LayerId::new(raw)
                }
            };
            let content = match json.kind {
                KindJson::Group => Content::Group,
                KindJson::Pixel => Content::Pixel(self.cel(&json.id)?),
            };
            // For the names, ids and map nodes of the layer.
            room(&[(json.name.len(), 1)])?;
            let mut props = Props::new(&json.name);
            props.visible = json.visible;
            props.locked = json.locked;
            props.collapsed = json.collapsed.unwrap_or(false);
            props.opacity = opacity_from_float(json.opacity);
            let children = self.build(&json.children, Some(id))?;
            self.model.layers.insert(
                id,
                Layer {
                    id,
                    props,
                    content,
                    parent,
                    children,
                },
            );
            ids.push(id);
        }
        ids.reverse();
        Ok(ids)
    }

    /// Returns the cels of a pixel layer: one cropped to the pixels of its blob that are not
    /// transparent, or none.
    fn cel(&mut self, layer: &str) -> Result<Pixels, OctoError> {
        let (width, height) = (self.model.width, self.model.height);
        let mut pixels = Pixels::new(PixelFormat::Rgba);
        let Some(png) = self.blobs.get(layer) else {
            return Ok(pixels);
        };
        check_png_size(layer, png, width, height)?;
        let mut canvas = decode_rgba(png)?;
        if (canvas.width(), canvas.height()) != (width, height) {
            return Err(OctoError::BlobSize {
                id: layer.to_owned(),
                width: canvas.width(),
                height: canvas.height(),
            });
        }
        room(&[(layer.len(), 1)])?;
        self.used.insert(layer.to_owned());
        for pixel in canvas.as_bytes_mut().as_chunks_mut::<4>().0 {
            if pixel[3] == 0 {
                *pixel = [0; 4];
            }
        }
        let image = Image::Rgba(canvas);
        let Some(content) = image.content(None) else {
            return Ok(pixels);
        };
        let image = if content == image.area_at(0, 0) {
            image
        } else {
            image.region(content, 0).map_err(DocumentError::from)?
        };
        let id = ImageId::new(self.object_id()?);
        let cel_id = self.object_id()?;
        // The content lies on the canvas, whose size fits in i32.
        let (Ok(x), Ok(y)) = (i32::try_from(content.x), i32::try_from(content.y)) else {
            return Err(DocumentError::PositionOutOfRange.into());
        };
        room(&[])?;
        pixels.cels.set(0, Some(CelData::new(cel_id, id, x, y)));
        pixels.images.insert(id, image);
        Ok(pixels)
    }

    fn object_id(&mut self) -> Result<u32, OctoError> {
        let raw = u32::try_from(self.next_object).map_err(|_| DocumentError::IdsExhausted)?;
        self.next_object += 1;
        Ok(raw)
    }
}

/// Checks the size in a PNG header before decoding, so a blob of the wrong size is rejected
/// before its pixels are allocated. Data too short for a header is left to the decoder.
fn check_png_size(key: &str, png: &[u8], width: u32, height: u32) -> Result<(), OctoError> {
    let size = |at: usize| {
        png.get(at..at + 4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(u32::from_be_bytes)
    };
    // 8 bytes of signature, then the IHDR chunk: length, type, width, height.
    if png.get(12..16) == Some(b"IHDR")
        && let (Some(w), Some(h)) = (size(16), size(20))
        && (w, h) != (width, height)
    {
        return Err(OctoError::BlobSize {
            id: key.to_owned(),
            width: w,
            height: h,
        });
    }
    Ok(())
}

impl From<PaletteJson> for DocumentPalette {
    fn from(json: PaletteJson) -> Self {
        Self {
            id: json.id,
            name: json.name,
            kind: json.kind,
            colors: json
                .colors
                .into_iter()
                .map(|c| Swatch {
                    id: c.id,
                    hex: c.hex,
                    name: c.name,
                })
                .collect(),
            created_at: json.created_at,
            updated_at: json.updated_at,
        }
    }
}

impl From<&DocumentPalette> for PaletteJson {
    fn from(palette: &DocumentPalette) -> Self {
        Self {
            id: palette.id.clone(),
            name: palette.name.clone(),
            kind: palette.kind.clone(),
            colors: palette
                .colors
                .iter()
                .map(|c| SwatchJson {
                    id: c.id.clone(),
                    hex: c.hex.clone(),
                    name: c.name.clone(),
                })
                .collect(),
            created_at: finite_or_zero(palette.created_at),
            updated_at: finite_or_zero(palette.updated_at),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::{Place, Rect};

    proptest! {
        /// Under the same limits, a file is written exactly when it reads back, with an equal
        /// result, and both sides name the same limit.
        #[test]
        fn a_file_is_written_only_if_it_reads_back(
            layers in vec(("[a-z\"\u{e9}]{0,20}", any::<bool>()), 1..6),
            name in "[a-z]{0,30}",
            pixels in 0..80usize,
            metadata in 300..1400u64,
            values in 20..90usize,
        ) {
            let mut doc = Document::new(4, 4).unwrap();
            doc.set_color_mode(PixelFormat::Rgba);
            for (name, painted) in &layers {
                let layer = doc.add_layer(name, Place::Top, PixelFormat::Rgba).unwrap();
                if *painted {
                    let dot = Rect { x: 1, y: 2, width: 1, height: 1 };
                    doc.write_rgba(layer, 0, dot, &[9, 8, 7, 255], None).unwrap();
                }
            }
            let info = V1Info { name, ..V1Info::default() };
            let full = write_within(&doc, &info, &LIMITS).unwrap();
            let expected = read_within(&full, &LIMITS).unwrap();
            prop_assert_eq!(&expected.1.name, &info.name);
            prop_assert_eq!(write_within(&expected.0, &expected.1, &LIMITS), Ok(full.clone()));

            for limits in [
                Limits { pixels, ..LIMITS },
                Limits { metadata, ..LIMITS },
                Limits { values, ..LIMITS },
            ] {
                match write_within(&doc, &info, &limits) {
                    Ok(bytes) => {
                        prop_assert_eq!(&bytes, &full);
                        prop_assert_eq!(read_within(&bytes, &limits), Ok(expected.clone()));
                    }
                    Err(error) => {
                        prop_assert!(matches!(error, OctoError::Limit(_)), "{:?}", error);
                        prop_assert_eq!(read_within(&full, &limits).err(), Some(error));
                    }
                }
            }
        }
    }

    /// A JSON value with strings that hold brackets, commas, quotes and backslashes.
    fn json() -> impl Strategy<Value = Value> {
        let text = "[a\\[\\]{},:\"\\\\\u{e9}]{0,6}";
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<f64>().prop_map(Value::from),
            text.prop_map(Value::from),
        ];
        leaf.prop_recursive(4, 40, 5, move |inner| {
            prop_oneof![
                vec(inner.clone(), 0..5).prop_map(Value::from),
                vec((text, inner), 0..5)
                    .prop_map(|entries| Value::Object(entries.into_iter().collect())),
            ]
        })
    }

    /// The number of values in `value`, itself included, with 1 more for an empty list or
    /// object.
    fn size(value: &Value) -> usize {
        1 + match value {
            Value::Array(list) => list.iter().map(size).sum::<usize>().max(1),
            Value::Object(map) => map.values().map(size).sum::<usize>().max(1),
            _ => 0,
        }
    }

    proptest! {
        #[test]
        fn counts_every_value(value in json()) {
            for text in [value.to_string(), format!("{value:#}")] {
                prop_assert_eq!(Values::of(text.as_bytes()).total(), size(&value), "{}", text);
            }
        }

        #[test]
        fn counting_takes_any_bytes(bytes in vec(any::<u8>(), 0..200)) {
            prop_assert!(Values::of(&bytes).total() <= bytes.len() + 1);
        }
    }

    #[test]
    fn maps_float_opacity_to_bytes() {
        assert_eq!(opacity_from_float(0.0), 0);
        assert_eq!(opacity_from_float(0.5), 128);
        assert_eq!(opacity_from_float(1.0), 255);
        assert_eq!(opacity_from_float(-3.0), 0);
        assert_eq!(opacity_from_float(7.0), 255);
        assert_eq!(opacity_from_float(f64::NAN), 255);
    }

    #[test]
    fn writes_the_shortest_opacity_that_reads_back() {
        assert_eq!(opacity_to_float(255), 1.0);
        assert_eq!(opacity_to_float(0), 0.0);
        assert_eq!(opacity_to_float(128), 0.5);
        for opacity in 0..=255 {
            assert_eq!(opacity_from_float(opacity_to_float(opacity)), opacity);
        }
        // Studio's opacities with two decimals come back unchanged.
        for hundredths in 0..=100u8 {
            let value = f64::from(hundredths) / 100.0;
            assert_eq!(opacity_to_float(opacity_from_float(value)), value);
        }
    }
}
