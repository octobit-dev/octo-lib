//! Version 2, specified in `spec/octo.md`.

mod container;
pub mod history;
mod read;
#[cfg(test)]
mod tests;
mod write;

use std::collections::BTreeMap;

pub(super) use read::read;
pub(super) use write::write;

use crate::{LayerId, Rgba8};

/// What a version 2 file keeps next to the [`Document`](crate::Document): the document name,
/// pixel shape, grid, palette and color names, metadata, editor state, the unknown
/// chunks that are safe to copy and the history log.
///
/// All names, keys and texts of a file, layer names included, together hold at most
/// 64 MiB, and the metadata at most 1 Mi entries.
///
/// [`read`](super::read) returns it with a version 2 document, and [`write`](fn@super::write)
/// stores it. Build it from [`Info::default`] and set the fields you need:
///
/// ```
/// use octobit_core::octo::Info;
///
/// let mut info = Info::default();
/// info.name = "hero".to_owned();
/// info.meta.insert("license".to_owned(), "CC0-1.0".to_owned());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Info {
    /// The document name, which may be empty. At most 64 KiB.
    pub name: String,
    /// The width part of the pixel aspect ratio, 1 for square pixels.
    pub pixel_width: u8,
    /// The height part of the pixel aspect ratio, 1 for square pixels.
    pub pixel_height: u8,
    /// The grid an editor shows.
    pub grid: Grid,
    /// The palette name, for example `Document`. At most 64 KiB.
    pub palette_name: String,
    /// Names of palette colors by palette index, `None` for a color without a name. An
    /// editor that inserts or removes palette colors updates this list to match. Entries
    /// past the palette's last color are not written, and reading leaves out trailing
    /// colors without a name. Each at most 64 KiB.
    pub color_names: Vec<Option<String>>,
    /// Metadata as text, such as `title`, `author`, `license` (an SPDX expression),
    /// `description` and `software`. Writing adds nothing on its own. Keys are at most
    /// 64 KiB, values at most 1 MiB.
    pub meta: BTreeMap<String, String>,
    /// The editor state, if the file keeps one.
    pub view: Option<View>,
    /// Ancillary chunks of a later version or of another program that this library does
    /// not know and that are safe to copy (lowercase first and fourth letter of the type,
    /// spec/octo.md, section 3.5): the type and the raw payload, in file order, at most
    /// 256 MiB together. Writing puts them back unchanged before `OEND`, stored
    /// without compression. Unknown chunks that are unsafe to copy are dropped on reading,
    /// because this library cannot tell whether an edit broke what they refer to.
    pub unknown_chunks: Vec<([u8; 4], Vec<u8>)>,
    /// The log of how the document was made, if the file has one, kept as stored and not
    /// checked when read. It holds everything that was ever painted, deleted drafts
    /// included; set it to `None` to save a copy without history.
    ///
    /// Writing puts the log back. If it does not end at the document being written, because
    /// something changed the document without recording it, the file gets a marked gap and
    /// the document as it is now after it; see [`history::Log::ends_at`]. A log without room
    /// for that, which takes 4 GiB or 1 Mi chunks, starts over at the document and loses
    /// what it had. [`history::Recorder`] records changes.
    pub history: Option<history::Log>,
}

impl Default for Info {
    /// Empty names, square pixels, no grid, no metadata, no editor state, no unknown
    /// chunks and no history.
    fn default() -> Self {
        Self {
            name: String::new(),
            pixel_width: 1,
            pixel_height: 1,
            grid: Grid::default(),
            palette_name: String::new(),
            color_names: Vec::new(),
            meta: BTreeMap::new(),
            view: None,
            unknown_chunks: Vec::new(),
            history: None,
        }
    }
}

/// The grid of a document: cells of `width` by `height` pixels from the origin at
/// (`x`, `y`). A width or height of 0 means no grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub struct Grid {
    /// Column of the grid origin.
    pub x: i16,
    /// Row of the grid origin.
    pub y: i16,
    /// Width of a cell in pixels, 0 for no grid.
    pub width: u16,
    /// Height of a cell in pixels, 0 for no grid.
    pub height: u16,
}

/// Editor state that a file keeps: the selected layer and frame, the zoom and colors.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct View {
    /// The selected layer, or `None`. Writing stores `None` for a layer the document does
    /// not have.
    pub active_layer: Option<LayerId>,
    /// The selected frame.
    pub active_frame: usize,
    /// The zoom in percent.
    pub zoom: u16,
    /// The primary drawing color.
    pub primary: Rgba8,
    /// The secondary drawing color.
    pub secondary: Rgba8,
    /// Recently used colors, at most 65535.
    pub recent: Vec<Rgba8>,
}

impl Default for View {
    /// No selected layer, frame 0, 100% zoom, white primary and black secondary color, as in
    /// a new Studio project, and no recent colors.
    fn default() -> Self {
        Self {
            active_layer: None,
            active_frame: 0,
            zoom: 100,
            primary: Rgba8::opaque(255, 255, 255),
            secondary: Rgba8::opaque(0, 0, 0),
            recent: Vec::new(),
        }
    }
}

/// Chunk types of version 2.0 (spec/octo.md, section 3.5).
mod tag {
    pub(super) const HEAD: [u8; 4] = *b"HEAD";
    pub(super) const INDX: [u8; 4] = *b"iNDX";
    pub(super) const PALT: [u8; 4] = *b"PALT";
    pub(super) const FRAM: [u8; 4] = *b"FRAM";
    pub(super) const LAYR: [u8; 4] = *b"LAYR";
    pub(super) const TSET: [u8; 4] = *b"TSET";
    pub(super) const CELL: [u8; 4] = *b"CELL";
    pub(super) const IMAG: [u8; 4] = *b"IMAG";
    pub(super) const ITIL: [u8; 4] = *b"ITIL";
    pub(super) const META: [u8; 4] = *b"mETa";
    pub(super) const VIEW: [u8; 4] = *b"vIEW";
    pub(super) const PRVW: [u8; 4] = *b"pRVW";
    pub(super) const HKEY: [u8; 4] = *b"hKEY";
    pub(super) const HIST: [u8; 4] = *b"hIST";
    pub(super) const HSIG: [u8; 4] = *b"hSIG";
    pub(super) const OEND: [u8; 4] = *b"OEND";

    /// Returns whether a chunk type is one of version 2.0, read or not.
    pub(super) fn is_known(tag: [u8; 4]) -> bool {
        matches!(
            &tag,
            b"HEAD"
                | b"iNDX"
                | b"PALT"
                | b"FRAM"
                | b"LAYR"
                | b"TSET"
                | b"CELL"
                | b"IMAG"
                | b"ITIL"
                | b"tAGS"
                | b"sLCE"
                | b"uSER"
                | b"mETa"
                | b"cPRF"
                | b"vIEW"
                | b"pRVW"
                | b"hKEY"
                | b"hIST"
                | b"hSIG"
                | b"OEND"
        )
    }
}

/// Side of a tile in pixels.
const TILE: u32 = 256;
/// Most pixels of one image, 64 Mi.
const MAX_IMAGE_PIXELS: u64 = 1 << 26;
/// Most pixels of all images of a file together, 256 Mi.
const MAX_TOTAL_PIXELS: u64 = 1 << 28;
/// Most layers of a file.
const MAX_LAYERS: usize = 65535;
/// Most frames of a file.
const MAX_FRAMES: usize = 65535;
/// Most cels of a file, 16 Mi.
const MAX_CELS: usize = 1 << 24;
/// Longest name in bytes, 64 KiB.
const MAX_NAME: usize = 64 << 10;
/// Longest `mETa` value in bytes, 1 MiB.
const MAX_TEXT: usize = 1 << 20;
/// Most bytes of all names, keys and texts of a file together, 64 MiB.
const MAX_STRINGS: usize = 64 << 20;
/// Most bytes of all kept unknown chunks of a file together, 256 MiB.
const MAX_UNKNOWN: usize = 256 << 20;
/// Most entries in all user data and metadata maps of a file, 1 Mi.
const MAX_MAP_ENTRIES: usize = 1 << 20;
/// Deepest nesting of lists and maps in user data and metadata.
const MAX_NESTING: usize = 16;
/// Most ramps of a palette.
const MAX_RAMPS: usize = 256;
/// Most history chunks and kept unknown chunks of a file, 1 Mi. The rest of the 4 Mi chunks of
/// a file stays free for the document, so a file that was read can be written again after an
/// edit.
const MAX_LOG_CHUNKS: usize = 1 << 20;

/// The limits on a whole file. Reader and writer take the same ones, so a file that is
/// written reads back; tests pass lower ones.
#[derive(Debug, Clone, Copy)]
struct Limits {
    chunks: usize,
    image_pixels: u64,
    total_pixels: u64,
    layers: usize,
    frames: usize,
    cels: usize,
    strings: usize,
    map_entries: usize,
    unknown: usize,
    kept_chunks: usize,
}

const LIMITS: Limits = Limits {
    chunks: container::MAX_CHUNKS,
    image_pixels: MAX_IMAGE_PIXELS,
    total_pixels: MAX_TOTAL_PIXELS,
    layers: MAX_LAYERS,
    frames: MAX_FRAMES,
    cels: MAX_CELS,
    strings: MAX_STRINGS,
    map_entries: MAX_MAP_ENTRIES,
    unknown: MAX_UNKNOWN,
    kept_chunks: MAX_LOG_CHUNKS,
};

/// `HEAD.transparent index` without a transparent index.
const NO_TRANSPARENT: u16 = 0xFFFF;
/// `iNDX` value for no frame and no tile.
const NONE: u32 = 0xFFFF_FFFF;
/// Type of a text value in a map (section 4.10).
const VALUE_TEXT: u8 = 5;

/// Layer flags (section 4.4).
const LAYER_VISIBLE: u16 = 1;
const LAYER_LOCKED: u16 = 1 << 1;
const LAYER_COLLAPSED: u16 = 1 << 2;

/// Palette entry flag: the color has a name.
const COLOR_NAMED: u8 = 1;

/// Returns whether an ancillary chunk type is safe to copy: lowercase fourth letter, and an
/// uppercase third letter as 2.x requires.
fn is_safe_to_copy(tag: [u8; 4]) -> bool {
    tag[0].is_ascii_lowercase() && tag[2].is_ascii_uppercase() && tag[3].is_ascii_lowercase()
}

/// Returns how many tiles of [`TILE`] pixels cover `size` pixels.
fn tiles(size: u32) -> u32 {
    size.div_ceil(TILE)
}

/// Returns whether an image of this size is stored as tiles.
fn is_tiled(width: u32, height: u32) -> bool {
    width > TILE || height > TILE
}
