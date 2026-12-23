//! Version 1 of `.octo`, the format of the legacy TypeScript OctoBit Studio. Requires the
//! `octo` feature, which is on by default.
//!
//! This module exists for compatibility: [`read`] opens files the legacy Studio saved, and
//! [`write`](fn@write) writes files it can open. A new `.octo` format, with frames and more,
//! is being designed and will replace version 1.
//!
//! # Layout
//!
//! All numbers are big-endian.
//!
//! ```text
//! magic        4 bytes   "OCTO"
//! version      u16       1
//! meta length  u32       length of the compressed metadata
//! blob count   u32
//! metadata               gzip-compressed UTF-8 JSON
//! blobs, each:
//!   id length  u16
//!   id                   UTF-8
//!   PNG length u32
//!   PNG                  an image of the canvas size
//! ```
//!
//! The metadata holds `id`, `name`, `width`, `height`, `primaryColor`, `secondaryColor`,
//! `colorHistory`, `scale`, `activeLayerIndex`, `documentPalette` and `layers`. `layers` is
//! a tree of `{id, name, visible, locked, collapsed, opacity, type, children}` with `type`
//! `"pixel"` or `"group"` and `opacity` from 0 to 1. Lists run top to bottom, the reverse
//! of [`Document`] order. `activeLayerIndex` counts layers in that order, each layer before
//! its children.
//!
//! A version 1 file holds one frame and no frame duration. Each pixel layer has at most one
//! blob, whose id is the layer id; a layer without a blob is transparent. [`read`] gives the
//! frame the default duration of 100 ms, and [`write`](fn@write) does not store it.
//!
//! # Mapping to documents
//!
//! [`read`] gives an RGBA document: every layer is RGBA, and so is the color mode. A blob
//! becomes a cel cropped to its pixels with alpha above 0; a layer without such pixels has
//! no cel. Pixels with alpha 0 lose their hidden color. The colors of `documentPalette`
//! become the document palette when each is a hex color such as `#ff004d` and there are 1
//! to 256 of them; otherwise the palette is one transparent color. The transparent index is
//! the first color with alpha 0, if there is one. [`OctoInfo`] keeps the full Studio
//! palette. [`write`](fn@write) stores it unchanged when its colors are the document
//! palette, and otherwise stores the document palette, keeping the id of each swatch and
//! its name where its color is the same.
//!
//! [`write`](fn@write) refuses what version 1 cannot hold: more than one frame, indexed
//! layers, cel opacity below 255 and pixels outside the canvas. Linked cels need two frames,
//! so they are refused with them.
//!
//! # Layer ids
//!
//! [`write`](fn@write) uses the number of each [`LayerId`] as the layer's id in the file.
//! [`read`] keeps these numbers when every layer id in a file is such a number and the
//! largest leaves room for the other ids below `u32::MAX`, so layer ids survive a round
//! trip. Otherwise, for example in files from Studio, which uses random strings, it numbers
//! the layers from 1 in file order. The palette takes id 1 if no layer has it, as in a new
//! document, and otherwise the next id. Each cel's image and the cel take the ids after
//! that, in file order of their layers. Version 1 has no image or cel ids, so they do not
//! survive a round trip.
//!
//! # Limits
//!
//! The canvas may have at most 64 Mi pixels, all pixel layers of a file together at most
//! 256 Mi pixels, and the metadata at most 16 MiB once decompressed. Layers nest at most 32
//! levels deep. Studio sets no upper bound on the canvas size, so [`read`] rejects larger
//! canvases that Studio saved.
//!
//! [`write`](fn@write) needs a document with at least one layer, because Studio cannot open
//! a file without one, and with exactly one frame.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};

use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::document::{
    CelData, Content, Layer, MAX_DEPTH, Model, Pixels, Props, check_canvas_size,
};
use crate::image::for_overlap;
use crate::indexed::pixel_count;
use crate::palette_file::parse_hex_color;
use crate::png::{PngError, decode_rgba, encode_rgba};
use crate::{
    Document, DocumentError, Image, ImageId, LayerId, Palette, PixelFormat, Rgba8, RgbaBuffer,
};

const MAGIC: &[u8; 4] = b"OCTO";
/// The only version this module reads and writes.
const VERSION: u16 = 1;
const MAX_CANVAS_PIXELS: usize = 64 * 1024 * 1024;
const MAX_FILE_PIXELS: usize = 256 * 1024 * 1024;
const MAX_METADATA: u64 = 16 * 1024 * 1024;

/// Errors from reading or writing `.octo` files.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum OctoError {
    /// The data does not start with the `OCTO` magic bytes.
    NotOcto,
    /// The file has a version this library does not read.
    UnsupportedVersion(u16),
    /// The file ends before a length in it says it should.
    Truncated,
    /// The metadata is not valid gzip. Holds the decoder's message.
    Gzip(String),
    /// The metadata is larger than 16 MiB once decompressed.
    MetadataTooLarge,
    /// The metadata is not the JSON Studio writes. Holds the parser's message.
    Json(String),
    /// The canvas has more than 64 Mi pixels.
    TooLarge {
        /// Width of the canvas.
        width: u32,
        /// Height of the canvas.
        height: u32,
    },
    /// All pixel layers together have more than 256 Mi pixels.
    TooManyPixels,
    /// Layers are nested deeper than 32 levels.
    TooDeep,
    /// Two layers have the same id.
    DuplicateLayerId(String),
    /// A blob id is not valid UTF-8.
    InvalidBlobId,
    /// Two blobs have the same id.
    DuplicateBlob(String),
    /// A blob belongs to no pixel layer.
    UnknownBlob(String),
    /// A blob's image does not have the canvas size.
    BlobSize {
        /// The blob id.
        id: String,
        /// Width of the image.
        width: u32,
        /// Height of the image.
        height: u32,
    },
    /// A blob is not a valid PNG.
    Png(PngError),
    /// The document could not be built, for example for a zero canvas size.
    Document(DocumentError),
    /// A part of the document is too large for the lengths of the format.
    TooLargeToWrite,
    /// The document has no layers, and Studio cannot open a file without one.
    NoLayers,
    /// The document has more than one frame. Version 1 holds one frame; the new `.octo`
    /// format, being designed, will hold more.
    TooManyFrames {
        /// The number of frames in the document.
        frames: usize,
    },
    /// The layer is indexed. Version 1 holds only RGBA layers.
    IndexedLayer(LayerId),
    /// The cel of the layer has an opacity below 255, which version 1 cannot hold.
    CelOpacity(LayerId),
    /// The cel of the layer has pixels outside the canvas, which version 1 would drop.
    OffCanvas(LayerId),
}

impl fmt::Display for OctoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOcto => write!(f, "not an .octo file"),
            Self::UnsupportedVersion(v) => write!(f, ".octo version {v} is not supported"),
            Self::Truncated => write!(f, "the .octo file is truncated"),
            Self::Gzip(message) => write!(f, "invalid compressed metadata: {message}"),
            Self::MetadataTooLarge => write!(f, "the metadata is larger than {MAX_METADATA} bytes"),
            Self::Json(message) => write!(f, "invalid metadata: {message}"),
            Self::TooLarge { width, height } => write!(
                f,
                "a {width}x{height} canvas has more than {MAX_CANVAS_PIXELS} pixels"
            ),
            Self::TooManyPixels => {
                write!(
                    f,
                    "the pixel layers have more than {MAX_FILE_PIXELS} pixels together"
                )
            }
            Self::TooDeep => write!(f, "layers are nested deeper than {MAX_DEPTH} levels"),
            Self::DuplicateLayerId(id) => write!(f, "two layers have the id {id:?}"),
            Self::InvalidBlobId => write!(f, "a blob id is not valid UTF-8"),
            Self::DuplicateBlob(id) => write!(f, "two blobs have the id {id:?}"),
            Self::UnknownBlob(id) => write!(f, "blob {id:?} belongs to no pixel layer"),
            Self::BlobSize { id, width, height } => {
                write!(f, "blob {id:?} is {width}x{height}, not the canvas size")
            }
            Self::Png(error) => write!(f, "invalid blob: {error}"),
            Self::Document(error) => write!(f, "invalid document: {error}"),
            Self::TooLargeToWrite => write!(f, "the document is too large for an .octo file"),
            Self::NoLayers => write!(f, "an .octo file needs at least one layer"),
            Self::TooManyFrames { frames } => {
                write!(f, "an .octo version 1 file holds one frame, not {frames}")
            }
            Self::IndexedLayer(id) => {
                write!(
                    f,
                    "layer {id} is indexed, and .octo version 1 holds only RGBA"
                )
            }
            Self::CelOpacity(id) => write!(
                f,
                "layer {id} has a cel opacity, which .octo version 1 cannot hold"
            ),
            Self::OffCanvas(id) => write!(
                f,
                "layer {id} has pixels outside the canvas, which .octo version 1 would drop"
            ),
        }
    }
}

impl std::error::Error for OctoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Png(error) => Some(error),
            Self::Document(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PngError> for OctoError {
    fn from(error: PngError) -> Self {
        Self::Png(error)
    }
}

impl From<DocumentError> for OctoError {
    fn from(error: DocumentError) -> Self {
        Self::Document(error)
    }
}

/// What Studio keeps in an `.octo` file next to the document: the project and editor state.
///
/// The engine does not use these values; [`write`](fn@write) stores them so Studio gets them
/// back. Fields of the top-level metadata that this library does not know are kept too and
/// written back unchanged. Unknown fields inside layers and the palette are dropped.
///
/// Set [`id`](Self::id) before writing a new project. Studio keys open projects by it, so
/// two files with the same id, for example the empty id of [`OctoInfo::default`], collide
/// in Studio.
#[derive(Debug, Clone, PartialEq)]
pub struct OctoInfo {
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
    /// Studio's zoom: screen pixels per canvas pixel.
    pub scale: f64,
    /// The layer selected in Studio's layer panel.
    pub active_layer: Option<LayerId>,
    /// The palette of the document.
    pub document_palette: DocumentPalette,
    unknown: Map<String, Value>,
}

impl Default for OctoInfo {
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
    /// Creation time in milliseconds since 1970. [`write`](fn@write) stores a value that is
    /// not finite as 0.
    pub created_at: f64,
    /// Time of the last change in milliseconds since 1970. [`write`](fn@write) stores a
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

/// Reads a version 1 `.octo` file.
///
/// Returns the document, with one frame of 100 ms and empty history, and the Studio state
/// stored next to it.
///
/// # Errors
///
/// Returns an [`OctoError`] for every kind of malformed or oversized file: a wrong magic, a
/// version other than 1, lengths past the end of the data, bad gzip or JSON, blobs that
/// belong to no pixel layer or have the wrong size, and the limits listed in the
/// [module documentation](self).
pub fn read(bytes: &[u8]) -> Result<(Document, OctoInfo), OctoError> {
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
    let meta = gunzip(input.take(meta_len as usize)?)?;
    let meta: Meta = serde_json::from_slice(&meta).map_err(|e| OctoError::Json(e.to_string()))?;

    let mut blobs = BTreeMap::new();
    for _ in 0..blob_count {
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
        return Err(OctoError::TooLarge { width, height });
    }

    let mut scan = Scan::default();
    scan.visit(&meta.layers, 1)?;
    if (width as usize * height as usize)
        .checked_mul(scan.pixel_layers)
        .is_none_or(|pixels| pixels > MAX_FILE_PIXELS)
    {
        return Err(OctoError::TooManyPixels);
    }

    // The palette takes id 1 if no layer has it, as in a new document, and otherwise the
    // first id above the layers. Images and cels follow. Kept ids leave room for all of
    // them below u32::MAX, so the document can still hand out ids.
    let one_taken = scan.ids.contains("1");
    let keep_ids = scan.numeric
        && u64::from(scan.max_id) + u64::from(one_taken) + 2 * (blobs.len() as u64)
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

    let order = builder.model.panel_order();
    let active_layer = order.last().map(|&last| {
        let index = meta.active_layer_index.unwrap_or(0.0);
        // Studio clamps the index to the layer list. The cast saturates, NaN becomes 0.
        order.get(index.max(0.0) as usize).copied().unwrap_or(last)
    });
    let info = OctoInfo {
        id: meta.id,
        name: meta.name,
        primary_color: meta
            .primary_color
            .unwrap_or_else(|| OctoInfo::default().primary_color),
        secondary_color: meta
            .secondary_color
            .unwrap_or_else(|| OctoInfo::default().secondary_color),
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
/// [module documentation](self). The frame's duration is not stored, because version 1 has
/// none. The output is the same for the same document and info.
///
/// # Errors
///
/// Returns [`OctoError::NoLayers`] for a document without layers,
/// [`OctoError::TooManyFrames`] for a document with more than one frame, which also rules
/// out linked cels, [`OctoError::IndexedLayer`] for an indexed layer,
/// [`OctoError::CelOpacity`] for a cel opacity below 255, [`OctoError::OffCanvas`] for a
/// pixel that is not empty outside the canvas, [`OctoError::Png`] if a layer cannot be
/// encoded and [`OctoError::TooLargeToWrite`] if a part does not fit
/// the lengths of the format.
pub fn write(doc: &Document, info: &OctoInfo) -> Result<Vec<u8>, OctoError> {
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
    let mut gz = GzBuilder::new()
        .operating_system(255)
        .write(Vec::new(), Compression::default());
    gz.write_all(&json)
        .map_err(|e| OctoError::Gzip(e.to_string()))?;
    let meta = gz.finish().map_err(|e| OctoError::Gzip(e.to_string()))?;

    let mut blobs = Vec::new();
    for &id in &order {
        if let Some(canvas) = blob(model, id)? {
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
    T::try_from(len).map_err(|_| OctoError::TooLargeToWrite)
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

fn gunzip(bytes: &[u8]) -> Result<Vec<u8>, OctoError> {
    let mut out = Vec::new();
    GzDecoder::new(bytes)
        .take(MAX_METADATA + 1)
        .read_to_end(&mut out)
        .map_err(|e| OctoError::Gzip(e.to_string()))?;
    if out.len() as u64 > MAX_METADATA {
        return Err(OctoError::MetadataTooLarge);
    }
    Ok(out)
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
    pixel_layers: usize,
    ids: BTreeSet<String>,
    /// Whether every id is a number as `write` writes it, from 1 to `u32::MAX`.
    numeric: bool,
    max_id: u32,
}

impl Scan {
    /// Counts pixel layers, checks the depth and that ids are unique.
    fn visit(&mut self, list: &[LayerJson], depth: usize) -> Result<(), OctoError> {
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
            self.pixel_layers += usize::from(layer.kind == KindJson::Pixel);
            self.visit(&layer.children, depth + 1)?;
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
        let mut pixels = Pixels::new(PixelFormat::Rgba, 1);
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
        pixels.cels = vec![Some(CelData::new(cel_id, id, x, y))];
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
    use super::*;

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
