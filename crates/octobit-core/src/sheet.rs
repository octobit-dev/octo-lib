//! Sprite sheets: many frames in one image, with the rectangle of every frame.
//!
//! [`pack_rgba`] and [`pack_indexed`] place a list of [`Frame`]s in one image and return it
//! with a [`Meta`] that says where each frame went. [`Options`] choose the [`Layout`]
//! (horizontal or vertical strip, rows, columns or a packed sheet) and the spacing, border and
//! padding, and can trim each frame to its visible pixels, merge identical frames into one
//! rectangle and round the sheet up to powers of two. Frames may have different sizes, so the
//! same functions build a texture atlas of unrelated sprites. Animation tags are
//! [`Tag`]s and are kept in the [`Meta`].
//!
//! With the `json` feature, on by default, `Meta::to_json` writes the JSON data that Aseprite
//! writes with `--sheet --data`, in its hash or array variant, which game engines and their
//! importers read.
//!
//! ```
//! use octobit_core::sheet::{self, Frame, Layout, Options};
//! use octobit_core::{Rgba8, RgbaBuffer};
//!
//! let red = RgbaBuffer::new(8, 8, Rgba8::opaque(255, 0, 0))?;
//! let blue = RgbaBuffer::new(8, 8, Rgba8::opaque(0, 0, 255))?;
//! let frames = [
//!     Frame { image: &red, duration: 100 },
//!     Frame { image: &blue, duration: 150 },
//! ];
//! let options = Options { layout: Layout::Horizontal, spacing: 1, ..Options::default() };
//!
//! let sheet = sheet::pack_rgba(&frames, &[], &options)?;
//!
//! assert_eq!((sheet.image.width(), sheet.image.height()), (17, 8));
//! assert_eq!(sheet.meta.frames[1].rect.x, 9);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::num::NonZeroU32;

use crate::animation::Tag;
use crate::{IndexedBuffer, Palette, Rect, RgbaBuffer};

/// Largest sheet, in pixels: 64 Mi, for example 8192x8192. It is the limit of the PNG
/// decoders in this crate, so every sheet reads back.
pub const MAX_PIXELS: usize = 64 * 1024 * 1024;

#[cfg(feature = "png")]
const _: () = assert!(MAX_PIXELS == crate::png::MAX_DECODED_PIXELS);

/// How frames are arranged in a sheet.
///
/// Each layout places cells. A cell holds one frame with its padding, or with
/// [`Options::merge_duplicates`] one frame and all its copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Layout {
    /// One row, left to right.
    #[default]
    Horizontal,
    /// One column, top to bottom.
    Vertical,
    /// Rows of at most `columns` cells, filled left to right and top to bottom. A row is as
    /// tall as its tallest cell.
    Rows {
        /// Cells per row.
        columns: NonZeroU32,
    },
    /// Columns of at most `rows` cells, filled top to bottom and left to right. A column is
    /// as wide as its widest cell.
    Columns {
        /// Cells per column.
        rows: NonZeroU32,
    },
    /// Cells sorted by height, then width, and packed bottom-left onto a skyline.
    ///
    /// Sheet widths from half to twice the square root of the cells' area are tried, in
    /// steps of an eighth, or with [`Options::power_of_two`] every power of two from the
    /// widest cell to twice the square root. The smallest sheet wins, unless a sheet at most
    /// 1/32 larger has a shorter longer side, because GPUs limit the longer side. Then the
    /// sheet with the shortest longer side among those wins. The result depends only on the frame sizes,
    /// their order and the options.
    Packed {
        /// Widest sheet allowed, border included, for example 4096 for a GPU texture limit.
        /// With [`Options::power_of_two`] the limit is the largest power of two up to it.
        /// `None` means no limit.
        max_width: Option<NonZeroU32>,
    },
}

/// Options for [`pack_rgba`] and [`pack_indexed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    /// How frames are arranged.
    pub layout: Layout,
    /// Transparent pixels between two frames. Aseprite calls this shape padding.
    pub spacing: u32,
    /// Transparent pixels around the whole sheet. Aseprite calls this border padding.
    pub border: u32,
    /// Transparent pixels around each frame, inside its share of the sheet. Aseprite calls
    /// this inner padding. A frame's [`Placement::rect`] does not include it.
    pub padding: u32,
    /// Cut each frame down to the smallest rectangle around its visible pixels. A frame with no
    /// visible pixels keeps its top left pixel, as in Aseprite, so every frame still has a
    /// rectangle and a duration.
    pub trim: bool,
    /// Store frames with identical pixels (after trimming) once. Every such frame gets the
    /// rectangle of the first one.
    pub merge_duplicates: bool,
    /// Round the sheet's width and height up to powers of two, as some engines and older GPUs
    /// need. The added pixels are transparent and lie right of and below the frames.
    pub power_of_two: bool,
}

/// One frame to put in a sheet: an image and how long it shows.
#[derive(Debug)]
pub struct Frame<'a, B> {
    /// The pixels of the frame.
    pub image: &'a B,
    /// How long the frame shows, in milliseconds.
    pub duration: u32,
}

// Derived `Clone` and `Copy` would require `B: Copy`; the frame only holds a reference.
impl<B> Clone for Frame<'_, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<B> Copy for Frame<'_, B> {}

/// The pixel format of a sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Format {
    /// RGBA bytes, from [`pack_rgba`].
    Rgba,
    /// Palette indices, from [`pack_indexed`].
    Indexed,
}

/// Where one frame went in a sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Placement {
    /// The frame's pixels in the sheet, without padding. Merged duplicates share it.
    pub rect: Rect,
    /// The same pixels in the frame: the whole frame, or the trimmed part of it.
    pub source: Rect,
    /// Width of the frame before trimming.
    pub source_width: u32,
    /// Height of the frame before trimming.
    pub source_height: u32,
    /// How long the frame shows, in milliseconds.
    pub duration: u32,
}

impl Placement {
    /// Returns `true` if trimming removed any pixels of the frame.
    pub fn is_trimmed(&self) -> bool {
        self.source
            != (Rect {
                x: 0,
                y: 0,
                width: self.source_width,
                height: self.source_height,
            })
    }
}

/// Everything about a sheet except its pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Meta {
    /// Width of the sheet in pixels.
    pub width: u32,
    /// Height of the sheet in pixels.
    pub height: u32,
    /// The pixel format of the sheet.
    pub format: Format,
    /// One entry per input frame, in input order.
    pub frames: Vec<Placement>,
    /// The tags, as passed in.
    pub tags: Vec<Tag>,
}

/// A sheet image and its [`Meta`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sheet<B> {
    /// The sheet.
    pub image: B,
    /// Where each frame is, plus durations and tags.
    pub meta: Meta,
}

/// Errors from building a sheet or writing its JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SheetError {
    /// The list of frames is empty.
    NoFrames,
    /// A tag ends before it starts or names a frame that does not exist.
    InvalidTag {
        /// Position of the tag in the list.
        index: usize,
    },
    /// The transparent index given to [`pack_indexed`] is not in the palette.
    TransparentOutsidePalette {
        /// The transparent index.
        index: u8,
    },
    /// A frame, trimmed if [`Options::trim`] is set and with its padding and the border, is
    /// wider than the `max_width` of [`Layout::Packed`].
    FrameTooWide {
        /// Position of the frame in the list.
        index: usize,
        /// Width of the sheet the frame needs.
        width: u64,
        /// The widest sheet allowed: `max_width`, or with [`Options::power_of_two`] the
        /// largest power of two at or below it.
        limit: u64,
    },
    /// The sheet would have more than [`MAX_PIXELS`] pixels or does not fit in memory.
    ///
    /// A packed sheet whose cells alone cover more than [`MAX_PIXELS`] is rejected before
    /// packing. Its size is then a lower bound: a sheet with just the cells' area, about as
    /// wide as high where the widest cell and `max_width` allow.
    TooLarge {
        /// Width the layout needs.
        width: u64,
        /// Height the layout needs.
        height: u64,
    },
    /// The JSON writer failed. Holds its message.
    #[cfg(feature = "json")]
    Json(String),
}

impl fmt::Display for SheetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFrames => write!(f, "a sprite sheet needs at least one frame"),
            Self::InvalidTag { index } => write!(f, "tag {index} has an invalid frame range"),
            Self::TransparentOutsidePalette { index } => {
                write!(f, "transparent index {index} is outside the palette")
            }
            Self::FrameTooWide {
                index,
                width,
                limit,
            } => write!(
                f,
                "frame {index} needs a sprite sheet {width} pixels wide, but at most {limit} is allowed"
            ),
            Self::TooLarge { width, height } => {
                write!(f, "a {width}x{height} sprite sheet is too large")
            }
            #[cfg(feature = "json")]
            Self::Json(message) => write!(f, "sprite sheet JSON error: {message}"),
        }
    }
}

impl std::error::Error for SheetError {}

/// Builds an RGBA sheet. Pixels with alpha 0 count as transparent for trimming; the space
/// between frames is transparent black.
///
/// # Errors
///
/// Returns [`SheetError::NoFrames`] for an empty list, [`SheetError::InvalidTag`] for a tag
/// whose range is empty or reaches past the last frame, [`SheetError::FrameTooWide`] for a
/// frame wider than a packed layout's `max_width`, and [`SheetError::TooLarge`] if the sheet
/// would have more than [`MAX_PIXELS`] pixels.
pub fn pack_rgba(
    frames: &[Frame<'_, RgbaBuffer>],
    tags: &[Tag],
    options: &Options,
) -> Result<Sheet<RgbaBuffer>, SheetError> {
    let sources = frames
        .iter()
        .map(|f| Source {
            width: f.image.width(),
            height: f.image.height(),
            bytes: f.image.as_bytes(),
            duration: f.duration,
        })
        .collect::<Vec<_>>();
    let visible = |&[_, _, _, alpha]: &[u8; 4]| alpha != 0;
    let (bytes, meta) = build(&sources, tags, options, Format::Rgba, visible, [0; 4])?;
    let image = RgbaBuffer::from_bytes(meta.width, meta.height, bytes)
        .map_err(|_| too_large(meta.width.into(), meta.height.into()))?;
    Ok(Sheet { image, meta })
}

/// Builds an indexed sheet from frames that share `palette`.
///
/// `transparent` is the index that means "no pixel", like the transparent index of an
/// Aseprite or `.octo` document. Trimming cuts it away, and the space between frames gets it.
/// With `None` every index is a color: trimming keeps whole frames and the space between
/// frames gets index 0. Indices outside the palette in a frame are copied as they are.
///
/// ```
/// use octobit_core::sheet::{self, Frame, Options};
/// use octobit_core::{IndexedBuffer, Palette, Rgba8};
///
/// let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(255, 0, 0)])?;
/// let mut image = IndexedBuffer::new(4, 4, 0)?;
/// image.set(2, 1, 1)?;
/// let frames = [Frame { image: &image, duration: 100 }];
/// let options = Options { trim: true, ..Options::default() };
///
/// let sheet = sheet::pack_indexed(&frames, &palette, Some(0), &[], &options)?;
///
/// assert_eq!(sheet.image.pixels(), [1]);
/// assert_eq!(sheet.meta.frames[0].source.x, 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns [`SheetError::TransparentOutsidePalette`] if `transparent` is not in `palette`,
/// and otherwise the errors of [`pack_rgba`].
pub fn pack_indexed(
    frames: &[Frame<'_, IndexedBuffer>],
    palette: &Palette,
    transparent: Option<u8>,
    tags: &[Tag],
    options: &Options,
) -> Result<Sheet<IndexedBuffer>, SheetError> {
    if let Some(index) = transparent
        && palette.get(index).is_none()
    {
        return Err(SheetError::TransparentOutsidePalette { index });
    }
    let sources = frames
        .iter()
        .map(|f| Source {
            width: f.image.width(),
            height: f.image.height(),
            bytes: f.image.pixels(),
            duration: f.duration,
        })
        .collect::<Vec<_>>();
    let visible = |&[index]: &[u8; 1]| Some(index) != transparent;
    let fill = [transparent.unwrap_or(0)];
    let (bytes, meta) = build(&sources, tags, options, Format::Indexed, visible, fill)?;
    let image = IndexedBuffer::from_pixels(meta.width, meta.height, bytes)
        .map_err(|_| too_large(meta.width.into(), meta.height.into()))?;
    Ok(Sheet { image, meta })
}

/// A frame as rows of `N`-byte pixels.
struct Source<'a> {
    width: u32,
    height: u32,
    bytes: &'a [u8],
    duration: u32,
}

impl Source<'_> {
    /// Returns the bytes of row `y` from column `x`, `width` pixels long.
    fn span<const N: usize>(&self, x: u32, y: u32, width: u32) -> Option<&[u8]> {
        let row = (y as usize).checked_mul(self.width as usize)?;
        let start = row.checked_add(x as usize)?.checked_mul(N)?;
        let end = start.checked_add((width as usize).checked_mul(N)?)?;
        self.bytes.get(start..end)
    }

    /// Returns the smallest rectangle around the visible pixels, or `None` if there are none.
    fn visible_bounds<const N: usize>(&self, visible: &impl Fn(&[u8; N]) -> bool) -> Option<Rect> {
        // Left, top, right and bottom edge, inclusive.
        let mut bounds: Option<(u32, u32, u32, u32)> = None;
        for y in 0..self.height {
            let Some(row) = self.span::<N>(0, y, self.width) else {
                continue;
            };
            let (pixels, _) = row.as_chunks::<N>();
            let Some(first) = pixels.iter().position(visible) else {
                continue;
            };
            let last = pixels.iter().rposition(visible).unwrap_or(first);
            // Both are below `self.width`, a `u32`.
            let (first, last) = (first as u32, last as u32);
            bounds = Some(match bounds {
                None => (first, y, last, y),
                Some((left, top, right, _)) => (left.min(first), top, right.max(last), y),
            });
        }
        bounds.map(|(left, top, right, bottom)| Rect {
            x: left,
            y: top,
            width: right - left + 1,
            height: bottom - top + 1,
        })
    }

    /// Returns the rows of `rect`, each as bytes.
    fn rows<const N: usize>(&self, rect: Rect) -> impl Iterator<Item = &[u8]> {
        (rect.y..rect.y.saturating_add(rect.height))
            .filter_map(move |y| self.span::<N>(rect.x, y, rect.width))
    }
}

/// A rectangle of the sheet that holds one distinct frame, padding included.
#[derive(Clone, Copy)]
struct Cell {
    width: u64,
    height: u64,
}

fn too_large(width: u64, height: u64) -> SheetError {
    SheetError::TooLarge { width, height }
}

/// Lays out the frames and copies their pixels, `N` bytes per pixel. Returns the sheet's
/// bytes and its [`Meta`].
fn build<const N: usize>(
    frames: &[Source<'_>],
    tags: &[Tag],
    options: &Options,
    format: Format,
    visible: impl Fn(&[u8; N]) -> bool,
    fill: [u8; N],
) -> Result<(Vec<u8>, Meta), SheetError> {
    if frames.is_empty() {
        return Err(SheetError::NoFrames);
    }
    let count = u64::try_from(frames.len()).unwrap_or(u64::MAX);
    if let Some(index) = tags
        .iter()
        .position(|t| t.from > t.to || u64::from(t.to) >= count)
    {
        return Err(SheetError::InvalidTag { index });
    }

    // The part of each frame that goes into the sheet.
    let sources: Vec<Rect> = frames
        .iter()
        .map(|frame| {
            let full = Rect {
                x: 0,
                y: 0,
                width: frame.width,
                height: frame.height,
            };
            if !options.trim {
                return full;
            }
            frame.visible_bounds(&visible).unwrap_or(Rect {
                width: 1,
                height: 1,
                ..full
            })
        })
        .collect();

    // `cell_of[i]` is the cell of frame `i`; `owners[c]` is the first frame in cell `c`.
    let (cell_of, owners) = assign_cells::<N>(frames, &sources, options.merge_duplicates);

    let padding = 2 * u64::from(options.padding);
    let cells: Vec<Cell> = owners
        .iter()
        .filter_map(|&frame| sources.get(frame))
        .map(|rect| Cell {
            width: u64::from(rect.width) + padding,
            height: u64::from(rect.height) + padding,
        })
        .collect();

    let spacing = u64::from(options.spacing);
    let positions = match options.layout {
        Layout::Horizontal => bands(&cells, usize::MAX, true, spacing),
        Layout::Vertical => bands(&cells, usize::MAX, false, spacing),
        Layout::Rows { columns } => bands(&cells, band_len(columns), true, spacing),
        Layout::Columns { rows } => bands(&cells, band_len(rows), false, spacing),
        Layout::Packed { max_width } => packed(&cells, &owners, max_width, options)?,
    };

    let (width, height) = sheet_size(extent(&cells, &positions), options);
    let fits = width
        .checked_mul(height)
        .is_some_and(|pixels| pixels <= MAX_PIXELS as u64);
    let (Ok(sheet_w), Ok(sheet_h), true) = (u32::try_from(width), u32::try_from(height), fits)
    else {
        return Err(too_large(width, height));
    };

    // Below `MAX_PIXELS`, so neither the length nor any offset overflows.
    let len = (sheet_w as usize) * (sheet_h as usize) * N;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| too_large(width, height))?;
    bytes.extend(std::iter::repeat_n(fill, len / N).flatten());

    // Top left corner of each cell's pixels in the sheet, inside border and padding.
    let inner = u64::from(options.border) + u64::from(options.padding);
    let mut corners = Vec::with_capacity(positions.len());
    for &(x, y) in &positions {
        let x = u32::try_from(x.saturating_add(inner)).map_err(|_| too_large(width, height))?;
        let y = u32::try_from(y.saturating_add(inner)).map_err(|_| too_large(width, height))?;
        corners.push((x, y));
    }

    for (&owner, &(x, y)) in owners.iter().zip(&corners) {
        let (Some(frame), Some(&rect)) = (frames.get(owner), sources.get(owner)) else {
            continue;
        };
        for (row, dy) in frame.rows::<N>(rect).zip(0u32..) {
            let start = ((y + dy) as usize * sheet_w as usize + x as usize) * N;
            if let Some(target) = bytes.get_mut(start..start + row.len()) {
                target.copy_from_slice(row);
            }
        }
    }

    let placements = frames
        .iter()
        .zip(&sources)
        .zip(&cell_of)
        .map(|((frame, &source), &cell)| {
            let (x, y) = corners.get(cell).copied().unwrap_or_default();
            Placement {
                rect: Rect {
                    x,
                    y,
                    width: source.width,
                    height: source.height,
                },
                source,
                source_width: frame.width,
                source_height: frame.height,
                duration: frame.duration,
            }
        })
        .collect();

    let meta = Meta {
        width: sheet_w,
        height: sheet_h,
        format,
        frames: placements,
        tags: tags.to_vec(),
    };
    Ok((bytes, meta))
}

fn band_len(n: NonZeroU32) -> usize {
    usize::try_from(n.get()).unwrap_or(usize::MAX)
}

/// Gives every frame a cell. Without merging each frame has its own; with merging, frames
/// whose source rectangles hold the same pixels share the cell of the first one.
fn assign_cells<const N: usize>(
    frames: &[Source<'_>],
    sources: &[Rect],
    merge: bool,
) -> (Vec<usize>, Vec<usize>) {
    let mut cell_of = Vec::with_capacity(frames.len());
    let mut owners: Vec<usize> = Vec::new();
    // Candidate cells by size and pixel hash. Only used for lookups, so the result does not
    // depend on the map's order.
    let mut seen: HashMap<(u32, u32, u64), Vec<usize>> = HashMap::new();
    for (i, (frame, &rect)) in frames.iter().zip(sources).enumerate() {
        if !merge {
            cell_of.push(owners.len());
            owners.push(i);
            continue;
        }
        let key = (rect.width, rect.height, hash(frame.rows::<N>(rect)));
        let candidates = seen.entry(key).or_default();
        let same = candidates.iter().copied().find(|&cell| {
            owners
                .get(cell)
                .and_then(|&owner| Some((frames.get(owner)?, *sources.get(owner)?)))
                .is_some_and(|(other, other_rect)| {
                    frame.rows::<N>(rect).eq(other.rows::<N>(other_rect))
                })
        });
        match same {
            Some(cell) => cell_of.push(cell),
            None => {
                candidates.push(owners.len());
                cell_of.push(owners.len());
                owners.push(i);
            }
        }
    }
    (cell_of, owners)
}

/// 64-bit FNV-1a over the bytes of all rows.
fn hash<'a>(rows: impl Iterator<Item = &'a [u8]>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in rows.flatten() {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Returns the width and height that the cells cover, from (0, 0).
fn extent(cells: &[Cell], positions: &[(u64, u64)]) -> (u64, u64) {
    cells
        .iter()
        .zip(positions)
        .fold((0, 0), |(w, h), (cell, &(x, y))| {
            (
                w.max(x.saturating_add(cell.width)),
                h.max(y.saturating_add(cell.height)),
            )
        })
}

/// Places cells in bands of at most `per_band` cells: rows if `across` is `true`, columns
/// otherwise. Each band is as thick as its thickest cell.
fn bands(cells: &[Cell], per_band: usize, across: bool, spacing: u64) -> Vec<(u64, u64)> {
    let (mut along, mut band, mut thickness, mut in_band) = (0u64, 0u64, 0u64, 0usize);
    let mut positions = Vec::with_capacity(cells.len());
    for cell in cells {
        let (length, thick) = if across {
            (cell.width, cell.height)
        } else {
            (cell.height, cell.width)
        };
        if in_band == per_band {
            band = band.saturating_add(thickness).saturating_add(spacing);
            (along, thickness, in_band) = (0, 0, 0);
        }
        positions.push(if across { (along, band) } else { (band, along) });
        along = along.saturating_add(length).saturating_add(spacing);
        thickness = thickness.max(thick);
        in_band += 1;
    }
    positions
}

/// Returns the size of a sheet whose cells cover `extent`: the border added on every side
/// and, with [`Options::power_of_two`], rounded up.
fn sheet_size((width, height): (u64, u64), options: &Options) -> (u64, u64) {
    let border = 2 * u64::from(options.border);
    let side = |length: u64| {
        let length = length.saturating_add(border);
        if options.power_of_two {
            length.checked_next_power_of_two().unwrap_or(u64::MAX)
        } else {
            length
        }
    };
    (side(width), side(height))
}

/// Packs cells onto a skyline at several sheet widths and returns the positions of the best
/// sheet, as [`Layout::Packed`] describes. `owners` holds the first frame of each cell.
fn packed(
    cells: &[Cell],
    owners: &[usize],
    max_width: Option<NonZeroU32>,
    options: &Options,
) -> Result<Vec<(u64, u64)>, SheetError> {
    let spacing = u64::from(options.spacing);
    let border = 2 * u64::from(options.border);
    // The widest sheet allowed, and how far right the cells may reach inside the border.
    let allowed = max_width.map_or(u64::MAX, |max| {
        let max = u64::from(max.get());
        if options.power_of_two {
            1 << max.ilog2()
        } else {
            max
        }
    });
    let limit = allowed.saturating_sub(border);
    if let Some((cell, c)) = cells.iter().enumerate().find(|(_, c)| c.width > limit) {
        return Err(SheetError::FrameTooWide {
            index: owners.get(cell).copied().unwrap_or(cell),
            width: c.width.saturating_add(border),
            limit: allowed,
        });
    }

    // No sheet is smaller than its cells, so a sheet that cannot fit is rejected here
    // instead of after packing many cells several times.
    let widest = cells.iter().map(|c| c.width).max().unwrap_or(0);
    let area = cells.iter().fold(0u64, |sum, c| {
        sum.saturating_add(c.width.saturating_mul(c.height))
    });
    if area > MAX_PIXELS as u64 {
        let width = area.isqrt().max(widest).min(limit).max(1);
        let (width, height) = sheet_size((width, area.div_ceil(width)), options);
        return Err(too_large(width, height));
    }

    // Tall cells first, then wide ones, then input order.
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by_key(|&i| {
        cells
            .get(i)
            .map(|c| (std::cmp::Reverse(c.height), std::cmp::Reverse(c.width)))
    });
    // Each cell reserves the spacing to its right and below, so the skyline is wider than the
    // cells may reach by the spacing.
    let sized: Vec<(u64, u64)> = order
        .iter()
        .filter_map(|&i| cells.get(i))
        .map(|c| {
            (
                c.width.saturating_add(spacing),
                c.height.saturating_add(spacing),
            )
        })
        .collect();
    let side = sized
        .iter()
        .fold(0u64, |sum, &(w, h)| sum.saturating_add(w.saturating_mul(h)))
        .isqrt();

    // Widths from half to twice the side of a square with the cells' area. Rounded sheets
    // take every power of two up to twice the side instead, less the border, because any
    // narrower width rounds up to the same sheet.
    let widths: Vec<u64> = if options.power_of_two {
        let pow2 = |n: u64| n.checked_next_power_of_two().unwrap_or(u64::MAX);
        let first = pow2(widest.saturating_add(border));
        let last = pow2(side.saturating_mul(2).saturating_add(border)).max(first);
        std::iter::successors(Some(first), |&w| w.checked_mul(2))
            .take_while(|&w| w <= last)
            .map(|w| w.saturating_sub(border))
            .collect()
    } else {
        (4..=16u64)
            .map(|eighths| side.saturating_mul(eighths) / 8)
            .collect()
    };

    /// The sheet that one width gives.
    struct Candidate {
        size: (u64, u64),
        positions: Vec<(u64, u64)>,
    }
    let mut candidates = Vec::new();
    let mut tried = Vec::new();
    for width in widths {
        let width = width.max(widest).min(limit);
        if tried.contains(&width) {
            continue;
        }
        tried.push(width);
        let sorted = skyline(&sized, width.saturating_add(spacing));
        let mut positions = vec![(0, 0); cells.len()];
        for (&i, &position) in order.iter().zip(&sorted) {
            if let Some(slot) = positions.get_mut(i) {
                *slot = position;
            }
        }
        candidates.push(Candidate {
            size: sheet_size(extent(cells, &positions), options),
            positions,
        });
    }

    // The smallest sheet, or a sheet up to 1/32 larger with a shorter longer side. Then the
    // smaller and then the narrower sheet, then the first one tried.
    let area_of = |(w, h): (u64, u64)| w.saturating_mul(h);
    let smallest = candidates
        .iter()
        .map(|c| area_of(c.size))
        .min()
        .unwrap_or(0);
    let best = candidates
        .into_iter()
        .filter(|c| area_of(c.size).saturating_mul(32) <= smallest.saturating_mul(33))
        .min_by_key(|c| (c.size.0.max(c.size.1), area_of(c.size), c.size.0))
        .map(|c| c.positions)
        .unwrap_or_default();
    Ok(best)
}

/// Places rectangles in order on a skyline `width` wide, each at the lowest spot, then the
/// leftmost. Every rectangle must be at most `width` wide.
///
/// The skyline is a row of segments, kept both by left edge and by height. Spots are tried
/// from the lowest segment up, so the search mostly ends at the first segments instead of
/// walking the whole skyline, which made long rows of frames of different heights slow.
fn skyline(sizes: &[(u64, u64)], width: u64) -> Vec<(u64, u64)> {
    // Segments by left edge, with their height and length.
    let mut by_x: BTreeMap<u64, (u64, u64)> = BTreeMap::from([(0, (0, width))]);
    // The same segments by height, then left edge.
    let mut by_y: BTreeSet<(u64, u64)> = BTreeSet::from([(0, 0)]);
    let mut covered: Vec<(u64, u64, u64)> = Vec::new();
    let mut positions = Vec::with_capacity(sizes.len());
    for &(w, h) in sizes {
        // The lowest, then leftmost spot so far, as (y, x).
        let mut best: Option<(u64, u64)> = None;
        for &(low, x) in &by_y {
            // A rectangle on this segment lies at least as high as the segment.
            if best.is_some_and(|(y, _)| low > y) {
                break;
            }
            let right = x.saturating_add(w);
            if right > width {
                continue;
            }
            let mut y = low;
            let mut beaten = false;
            for &(height, _) in by_x.range(x..right).map(|(_, segment)| segment) {
                y = y.max(height);
                if best.is_some_and(|spot| (y, x) >= spot) {
                    beaten = true;
                    break;
                }
            }
            if !beaten {
                best = Some((y, x));
            }
        }
        // A rectangle wider than the skyline goes above everything; this does not happen.
        let (y, x) = best.unwrap_or_else(|| (by_y.last().map_or(0, |&(y, _)| y), 0));
        positions.push((x, y));

        // Remove the segments under the rectangle, but keep the part of the last one that
        // reaches past it.
        let (right, top) = (x.saturating_add(w), y.saturating_add(h));
        covered.clear();
        covered.extend(by_x.range(x..right).map(|(&sx, &(sy, len))| (sx, sy, len)));
        for &(sx, sy, _) in &covered {
            by_x.remove(&sx);
            by_y.remove(&(sy, sx));
        }
        if let Some(&(sx, sy, len)) = covered.last() {
            let end = sx.saturating_add(len);
            if end > right {
                by_x.insert(right, (sy, end - right));
                by_y.insert((sy, right));
            }
        }
        // Add the rectangle's top, merged with neighbours of the same height.
        let (mut start, mut len) = (x, w);
        if let Some((&left, &(height, left_len))) = by_x.range(..x).next_back()
            && height == top
        {
            by_x.remove(&left);
            by_y.remove(&(height, left));
            (start, len) = (left, len.saturating_add(left_len));
        }
        if let Some(&(height, right_len)) = by_x.get(&right)
            && height == top
        {
            by_x.remove(&right);
            by_y.remove(&(height, right));
            len = len.saturating_add(right_len);
        }
        by_x.insert(start, (top, len));
        by_y.insert((top, start));
    }
    positions
}

#[cfg(feature = "json")]
mod json {
    use serde::Serialize;
    use serde::ser::{SerializeMap, Serializer};

    use super::{Format, Meta, SheetError};
    use crate::animation::Direction;

    /// The two shapes of Aseprite's JSON data.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[non_exhaustive]
    pub enum JsonStyle {
        /// `frames` is an object keyed by frame name, in frame order. Aseprite's default,
        /// `--format json-hash`.
        #[default]
        Hash,
        /// `frames` is an array, and each frame has a `filename` field.
        /// `--format json-array`.
        Array,
    }

    /// Options for [`Meta::to_json`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct JsonOptions<'a> {
        /// The start of the frame names. With an empty title, frame `i` is named `"<i>"`,
        /// counted from 0, which is what Phaser looks up. Otherwise frame `i` is named
        /// `"<title> <i>"`, and the only frame of a one-frame sheet just `"<title>"`, as with
        /// Aseprite's default names without the file extension.
        pub title: &'a str,
        /// File name of the sheet image for `meta.image`, for example `hero.png`. Left out
        /// when `None`, as Aseprite does without an image file.
        pub image: Option<&'a str>,
        /// Hash or array.
        pub style: JsonStyle,
    }

    #[derive(Serialize)]
    struct Document<'a> {
        frames: Frames<'a>,
        meta: JsonMeta<'a>,
    }

    struct Frames<'a> {
        names: &'a [String],
        frames: Vec<JsonFrame<'a>>,
        style: JsonStyle,
    }

    impl Serialize for Frames<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            match self.style {
                JsonStyle::Hash => {
                    let mut map = serializer.serialize_map(Some(self.frames.len()))?;
                    for (name, frame) in self.names.iter().zip(&self.frames) {
                        map.serialize_entry(name, frame)?;
                    }
                    map.end()
                }
                JsonStyle::Array => serializer.collect_seq(&self.frames),
            }
        }
    }

    #[derive(Serialize)]
    struct JsonFrame<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        filename: Option<&'a str>,
        frame: Area,
        rotated: bool,
        trimmed: bool,
        #[serde(rename = "spriteSourceSize")]
        sprite_source_size: Area,
        #[serde(rename = "sourceSize")]
        source_size: Size,
        duration: u32,
    }

    #[derive(Serialize)]
    struct Area {
        x: u32,
        y: u32,
        w: u32,
        h: u32,
    }

    impl From<crate::Rect> for Area {
        fn from(r: crate::Rect) -> Self {
            Self {
                x: r.x,
                y: r.y,
                w: r.width,
                h: r.height,
            }
        }
    }

    #[derive(Serialize)]
    struct Size {
        w: u32,
        h: u32,
    }

    #[derive(Serialize)]
    struct JsonMeta<'a> {
        app: &'static str,
        version: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        image: Option<&'a str>,
        format: &'static str,
        size: Size,
        scale: &'static str,
        #[serde(rename = "frameTags")]
        frame_tags: Vec<JsonTag<'a>>,
        slices: [(); 0],
    }

    #[derive(Serialize)]
    struct JsonTag<'a> {
        name: &'a str,
        from: u32,
        to: u32,
        direction: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        repeat: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    }

    /// Returns the name of frame `index` in a sheet of `count` frames.
    fn frame_name(title: &str, index: usize, count: usize) -> String {
        match (title, count) {
            ("", _) => index.to_string(),
            (title, 1) => title.to_string(),
            (title, _) => format!("{title} {index}"),
        }
    }

    impl Meta {
        /// Writes the sheet's JSON data in the format Aseprite writes with `--sheet --data`.
        /// Requires the `json` feature, which is on by default.
        ///
        /// Every frame has `frame`, `rotated` (always `false`), `trimmed`,
        /// `spriteSourceSize`, `sourceSize` and `duration`. [`JsonOptions::title`] says how
        /// frames are named. `meta` has `app`, `version`, `image` if given, `format`
        /// (`RGBA8888` or `I8`), `size`, `scale` (`"1"`), `frameTags` and `slices`, which is
        /// always empty. Each tag has `name`, `from`, `to` and `direction` (`forward`,
        /// `reverse`, `pingpong` or `pingpong_reverse`), then `repeat` as a string if it is
        /// not 0 and `color` as `"#rrggbbaa"` if its alpha is not 0, as Aseprite writes them.
        /// Keys keep this order and frames keep their order, so one sheet always gives the
        /// same text. `app` is octo-lib's repository and `version` the crate version. The
        /// text is indented by two spaces and ends with a line break.
        ///
        /// Unlike Aseprite, `frame` never includes [`Options::padding`](super::Options), so it
        /// points at exactly the frame's pixels.
        ///
        /// ```
        /// use octobit_core::sheet::{self, Frame, JsonOptions, JsonStyle, Options};
        /// use octobit_core::{Rgba8, RgbaBuffer};
        ///
        /// let image = RgbaBuffer::new(4, 4, Rgba8::opaque(255, 0, 0))?;
        /// let frames = [Frame { image: &image, duration: 100 }];
        /// let sheet = sheet::pack_rgba(&frames, &[], &Options::default())?;
        /// let options = JsonOptions {
        ///     title: "hero",
        ///     image: Some("hero.png"),
        ///     style: JsonStyle::Hash,
        /// };
        ///
        /// let json = sheet.meta.to_json(&options)?;
        ///
        /// // One frame, so its name is the title alone.
        /// assert!(json.contains("\"hero\": {"));
        /// assert!(json.contains("\"slices\": []"));
        /// # Ok::<(), Box<dyn std::error::Error>>(())
        /// ```
        ///
        /// # Errors
        ///
        /// Returns [`SheetError::Json`] if `serde_json` fails, which it does not for the
        /// types written here.
        pub fn to_json(&self, options: &JsonOptions<'_>) -> Result<String, SheetError> {
            let count = self.frames.len();
            let names: Vec<String> = (0..count)
                .map(|i| frame_name(options.title, i, count))
                .collect();
            let frames = self
                .frames
                .iter()
                .zip(&names)
                .map(|(placement, name)| JsonFrame {
                    filename: (options.style == JsonStyle::Array).then_some(name.as_str()),
                    frame: placement.rect.into(),
                    rotated: false,
                    trimmed: placement.is_trimmed(),
                    sprite_source_size: placement.source.into(),
                    source_size: Size {
                        w: placement.source_width,
                        h: placement.source_height,
                    },
                    duration: placement.duration,
                })
                .collect();
            let document = Document {
                frames: Frames {
                    names: &names,
                    frames,
                    style: options.style,
                },
                meta: JsonMeta {
                    app: "https://github.com/octobit-dev/octo-lib",
                    version: env!("CARGO_PKG_VERSION"),
                    image: options.image,
                    format: match self.format {
                        Format::Rgba => "RGBA8888",
                        Format::Indexed => "I8",
                    },
                    size: Size {
                        w: self.width,
                        h: self.height,
                    },
                    scale: "1",
                    frame_tags: self
                        .tags
                        .iter()
                        .map(|tag| JsonTag {
                            name: &tag.name,
                            from: tag.from,
                            to: tag.to,
                            direction: match tag.direction {
                                Direction::Forward => "forward",
                                Direction::Reverse => "reverse",
                                Direction::PingPong => "pingpong",
                                Direction::PingPongReverse => "pingpong_reverse",
                            },
                            repeat: (tag.repeat > 0).then(|| tag.repeat.to_string()),
                            color: (tag.color.a > 0).then(|| {
                                let c = tag.color;
                                format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)
                            }),
                        })
                        .collect(),
                    slices: [],
                },
            };
            let mut json = serde_json::to_string_pretty(&document)
                .map_err(|e| SheetError::Json(e.to_string()))?;
            json.push('\n');
            Ok(json)
        }
    }
}

#[cfg(feature = "json")]
pub use json::{JsonOptions, JsonStyle};

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::Rgba8;
    use crate::animation::Direction;

    const RED: Rgba8 = Rgba8::opaque(255, 0, 0);
    const BLUE: Rgba8 = Rgba8::opaque(0, 0, 255);
    const PACKED: Layout = Layout::Packed { max_width: None };

    fn solid(width: u32, height: u32, color: Rgba8) -> RgbaBuffer {
        RgbaBuffer::new(width, height, color).unwrap()
    }

    fn frames(images: &[RgbaBuffer]) -> Vec<Frame<'_, RgbaBuffer>> {
        images
            .iter()
            .zip(1..)
            .map(|(image, i)| Frame {
                image,
                duration: i * 10,
            })
            .collect()
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn rects(sheet: &Sheet<RgbaBuffer>) -> Vec<Rect> {
        sheet.meta.frames.iter().map(|p| p.rect).collect()
    }

    fn columns(n: u32) -> Layout {
        Layout::Rows {
            columns: NonZeroU32::new(n).unwrap(),
        }
    }

    fn rows(n: u32) -> Layout {
        Layout::Columns {
            rows: NonZeroU32::new(n).unwrap(),
        }
    }

    /// Three frames of odd, different sizes.
    fn odd() -> Vec<RgbaBuffer> {
        vec![solid(3, 5, RED), solid(1, 1, BLUE), solid(5, 3, RED)]
    }

    #[test]
    fn horizontal_strip_adds_spacing_border_and_padding() {
        let images = odd();
        let options = Options {
            spacing: 2,
            border: 1,
            padding: 1,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        // Cells are 5x7, 3x3 and 7x5, 2 apart, inside a 1-pixel border.
        assert_eq!(
            (sheet.meta.width, sheet.meta.height),
            (1 + 5 + 2 + 3 + 2 + 7 + 1, 9)
        );
        assert_eq!(
            rects(&sheet),
            [rect(2, 2, 3, 5), rect(9, 2, 1, 1), rect(14, 2, 5, 3)]
        );
        assert_eq!(sheet.image.get(0, 0), Some(Rgba8::TRANSPARENT));
        assert_eq!(sheet.image.get(2, 2), Some(RED));
        assert_eq!(sheet.image.get(9, 2), Some(BLUE));
    }

    #[test]
    fn vertical_strip_stacks_frames() {
        let images = odd();
        let options = Options {
            layout: Layout::Vertical,
            spacing: 1,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        assert_eq!((sheet.meta.width, sheet.meta.height), (5, 11));
        assert_eq!(
            rects(&sheet),
            [rect(0, 0, 3, 5), rect(0, 6, 1, 1), rect(0, 8, 5, 3)]
        );
    }

    #[test]
    fn rows_are_as_tall_as_their_tallest_frame() {
        let mut images = odd();
        images.extend(odd());
        let options = Options {
            layout: columns(2),
            spacing: 1,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        assert_eq!(
            rects(&sheet),
            [
                rect(0, 0, 3, 5),
                rect(4, 0, 1, 1),
                rect(0, 6, 5, 3),
                rect(6, 6, 3, 5),
                rect(0, 12, 1, 1),
                rect(2, 12, 5, 3),
            ]
        );
        assert_eq!((sheet.meta.width, sheet.meta.height), (9, 15));
    }

    #[test]
    fn columns_are_as_wide_as_their_widest_frame() {
        let images = odd();
        let options = Options {
            layout: rows(2),
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        assert_eq!(
            rects(&sheet),
            [rect(0, 0, 3, 5), rect(0, 5, 1, 1), rect(3, 0, 5, 3)]
        );
        assert_eq!((sheet.meta.width, sheet.meta.height), (8, 6));
    }

    #[test]
    fn a_grid_wider_than_the_frame_count_is_a_strip() {
        let images = odd();
        let grid = Options {
            layout: columns(u32::MAX),
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &grid).unwrap();
        let strip = pack_rgba(&frames(&images), &[], &Options::default()).unwrap();

        assert_eq!(sheet, strip);
    }

    #[test]
    fn packs_equal_frames_into_a_near_square() {
        let images = vec![solid(3, 3, RED); 9];
        let options = Options {
            layout: PACKED,
            spacing: 1,
            border: 2,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        assert_eq!((sheet.meta.width, sheet.meta.height), (15, 15));
        assert_eq!(sheet.meta.frames[0].rect, rect(2, 2, 3, 3));
        assert_eq!(sheet.meta.frames[8].rect, rect(10, 10, 3, 3));
    }

    #[test]
    fn packing_puts_tall_frames_first() {
        let images = vec![solid(4, 1, RED), solid(1, 4, BLUE), solid(2, 2, RED)];
        let options = Options {
            layout: PACKED,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        // 5x4 has the same area and longer side; the narrower sheet wins.
        assert_eq!(
            rects(&sheet),
            [rect(0, 4, 4, 1), rect(0, 0, 1, 4), rect(1, 0, 2, 2)]
        );
        assert_eq!((sheet.meta.width, sheet.meta.height), (4, 5));
    }

    fn packed_at_most(max: u32) -> Layout {
        Layout::Packed {
            max_width: NonZeroU32::new(max),
        }
    }

    #[test]
    fn packed_sheets_stay_within_max_width() {
        let images = vec![solid(3, 3, RED); 10];
        let options = Options {
            layout: packed_at_most(10),
            spacing: 1,
            border: 1,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        // Two 3x3 frames and a 1-pixel gap fit in the 8 pixels inside the border.
        assert_eq!((sheet.meta.width, sheet.meta.height), (9, 21));
        assert_eq!(sheet.meta.frames[9].rect, rect(5, 17, 3, 3));
    }

    #[test]
    fn rejects_a_frame_wider_than_max_width() {
        let images = [solid(2, 2, RED), solid(2, 2, RED), solid(9, 1, BLUE)];
        let options = Options {
            layout: packed_at_most(10),
            border: 1,
            merge_duplicates: true,
            ..Options::default()
        };

        // The index is the frame's position in the input, not its cell's.
        assert_eq!(
            pack_rgba(&frames(&images), &[], &options),
            Err(SheetError::FrameTooWide {
                index: 2,
                width: 11,
                limit: 10
            })
        );
        let narrower = Options {
            border: 0,
            ..options
        };
        assert!(pack_rgba(&frames(&images), &[], &narrower).is_ok());
        let tiny = Options {
            layout: packed_at_most(2),
            ..options
        };
        assert_eq!(
            pack_rgba(&frames(&images), &[], &tiny),
            Err(SheetError::FrameTooWide {
                index: 0,
                width: 4,
                limit: 2
            })
        );
        // With power-of-two sizes a limit of 5 allows 4.
        let rounded = Options {
            layout: packed_at_most(5),
            border: 0,
            power_of_two: true,
            ..options
        };
        assert_eq!(
            pack_rgba(&frames(&[solid(5, 1, RED)]), &[], &rounded),
            Err(SheetError::FrameTooWide {
                index: 0,
                width: 5,
                limit: 4
            })
        );
    }

    #[test]
    fn power_of_two_rounds_every_layout_up() {
        let images = odd();
        for layout in [Layout::Horizontal, Layout::Vertical, columns(2), rows(2)] {
            let plain = Options {
                layout,
                spacing: 1,
                border: 1,
                ..Options::default()
            };
            let rounded = Options {
                power_of_two: true,
                ..plain
            };

            let small = pack_rgba(&frames(&images), &[], &plain).unwrap();
            let sheet = pack_rgba(&frames(&images), &[], &rounded).unwrap();

            let size = (sheet.meta.width, sheet.meta.height);
            assert_eq!(
                size,
                (
                    small.meta.width.next_power_of_two(),
                    small.meta.height.next_power_of_two()
                ),
                "{layout:?}"
            );
            assert_eq!(rects(&sheet), rects(&small), "{layout:?}");
            for y in 0..size.1 {
                for x in 0..size.0 {
                    let inside = x < small.meta.width && y < small.meta.height;
                    let expected = if inside {
                        small.image.get(x, y)
                    } else {
                        Some(Rgba8::TRANSPARENT)
                    };
                    assert_eq!(sheet.image.get(x, y), expected, "{layout:?} ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn power_of_two_limits_packing_to_a_power_of_two_below_max_width() {
        let images = vec![solid(5, 5, RED); 10];
        let options = Options {
            layout: packed_at_most(30),
            spacing: 1,
            power_of_two: true,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        // At most 16 wide: two frames per row, five rows of 6 pixels less the last gap.
        assert_eq!((sheet.meta.width, sheet.meta.height), (16, 32));
        assert_eq!(sheet.meta.frames[9].rect, rect(6, 24, 5, 5));
        assert_eq!(
            pack_rgba(&frames(&[solid(17, 1, RED)]), &[], &options),
            Err(SheetError::FrameTooWide {
                index: 0,
                width: 17,
                limit: 16
            })
        );
    }

    #[test]
    fn packing_rejects_cells_larger_than_the_limit_before_packing() {
        let images = vec![solid(1, 1, RED); 100];
        let options = Options {
            layout: PACKED,
            padding: 500,
            ..Options::default()
        };

        // 100 cells of 1001x1001 cover 10010x10010 at least.
        assert_eq!(
            pack_rgba(&frames(&images), &[], &options),
            Err(SheetError::TooLarge {
                width: 10010,
                height: 10010
            })
        );
        let rounded = Options {
            power_of_two: true,
            layout: packed_at_most(4096),
            ..options
        };
        assert_eq!(
            pack_rgba(&frames(&images), &[], &rounded),
            Err(SheetError::TooLarge {
                width: 4096,
                height: 32768
            })
        );
    }

    /// Cells from a fixed xorshift sequence, `1..=max` pixels a side.
    fn random_cells(count: usize, max: u32) -> Vec<Cell> {
        let mut state = 0x2545_f491_u32;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            u64::from(1 + state % max)
        };
        (0..count)
            .map(|_| Cell {
                width: next(),
                height: next(),
            })
            .collect()
    }

    fn packed_size(cells: &[Cell], options: &Options) -> (u64, u64) {
        let owners: Vec<usize> = (0..cells.len()).collect();
        let Layout::Packed { max_width } = options.layout else {
            panic!("a packed layout expected");
        };
        let positions = packed(cells, &owners, max_width, options).unwrap();
        sheet_size(extent(cells, &positions), options)
    }

    #[test]
    fn many_packed_frames_make_a_near_square() {
        let options = Options {
            layout: PACKED,
            ..Options::default()
        };
        // 5,000 random frames cover 5,341,994 pixels, a 2312x2312 square.
        assert_eq!(packed_size(&random_cells(5000, 64), &options), (2311, 2326));
        // 1,000 frames of 4x4: 124x132 is 2.3% larger than 100x160, but squarer.
        let small = vec![
            Cell {
                width: 4,
                height: 4
            };
            1000
        ];
        assert_eq!(packed_size(&small, &options), (124, 132));
        let rounded = Options {
            power_of_two: true,
            ..options
        };
        assert_eq!(packed_size(&small, &rounded), (128, 128));
        // A staircase of frames 1 pixel wide used to take half a second.
        let stairs: Vec<Cell> = (1..=5000)
            .rev()
            .map(|height| Cell { width: 1, height })
            .collect();
        assert_eq!(packed_size(&stairs, &options), (2651, 5000));
    }

    #[test]
    fn a_single_pixel_makes_a_single_pixel_sheet() {
        let images = [solid(1, 1, RED)];
        for layout in [
            Layout::Horizontal,
            Layout::Vertical,
            columns(1),
            rows(1),
            PACKED,
        ] {
            let options = Options {
                layout,
                spacing: 7,
                trim: true,
                merge_duplicates: true,
                ..Options::default()
            };
            let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();
            assert_eq!(sheet.image, images[0], "{layout:?}");
        }
    }

    #[test]
    fn trimming_keeps_the_source_offset() {
        let mut image = solid(6, 5, Rgba8::TRANSPARENT);
        image.set(1, 2, RED).unwrap();
        image.set(3, 3, BLUE).unwrap();
        let images = [image, solid(2, 2, RED)];
        let options = Options {
            trim: true,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        let [first, second] = sheet.meta.frames[..] else {
            panic!("two frames expected");
        };
        assert_eq!(first.source, rect(1, 2, 3, 2));
        assert_eq!((first.source_width, first.source_height), (6, 5));
        assert_eq!(first.rect, rect(0, 0, 3, 2));
        assert!(first.is_trimmed());
        assert_eq!(second.source, rect(0, 0, 2, 2));
        assert!(!second.is_trimmed());
        assert_eq!(sheet.image.get(0, 0), Some(RED));
        assert_eq!(sheet.image.get(2, 1), Some(BLUE));
    }

    #[test]
    fn a_fully_transparent_frame_trims_to_its_top_left_pixel() {
        let images = [solid(4, 3, Rgba8::TRANSPARENT), solid(2, 2, RED)];
        let options = Options {
            trim: true,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        let empty = sheet.meta.frames[0];
        assert_eq!(empty.source, rect(0, 0, 1, 1));
        assert_eq!(empty.rect, rect(0, 0, 1, 1));
        assert!(empty.is_trimmed());
        assert_eq!(empty.duration, 10);
        assert_eq!((sheet.meta.width, sheet.meta.height), (3, 2));
    }

    #[test]
    fn merging_stores_identical_trimmed_frames_once() {
        let mut left = solid(5, 5, Rgba8::TRANSPARENT);
        left.set(0, 1, RED).unwrap();
        let mut right = solid(5, 5, Rgba8::TRANSPARENT);
        right.set(4, 3, RED).unwrap();
        let images = [left, solid(1, 1, BLUE), right];
        let options = Options {
            trim: true,
            merge_duplicates: true,
            spacing: 1,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        let frames = &sheet.meta.frames;
        assert_eq!(frames[0].rect, frames[2].rect);
        assert_ne!(frames[0].source, frames[2].source);
        assert_eq!(frames[2].source, rect(4, 3, 1, 1));
        assert_eq!(frames[2].duration, 30);
        assert_eq!((sheet.meta.width, sheet.meta.height), (3, 1));
    }

    #[test]
    fn merging_compares_pixels_not_only_sizes() {
        let images = [solid(2, 2, RED), solid(2, 2, BLUE), solid(2, 2, RED)];
        let options = Options {
            merge_duplicates: true,
            ..Options::default()
        };

        let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();

        assert_eq!(
            rects(&sheet),
            [rect(0, 0, 2, 2), rect(2, 0, 2, 2), rect(0, 0, 2, 2)]
        );
    }

    #[test]
    fn without_merging_duplicates_get_their_own_rectangles() {
        let images = [solid(2, 2, RED), solid(2, 2, RED)];

        let sheet = pack_rgba(&frames(&images), &[], &Options::default()).unwrap();

        assert_eq!(rects(&sheet), [rect(0, 0, 2, 2), rect(2, 0, 2, 2)]);
    }

    #[test]
    fn keeps_tags_and_durations() {
        let images = odd();
        let tags = [Tag {
            name: "walk".to_string(),
            from: 1,
            to: 2,
            direction: Direction::PingPong,
            repeat: 3,
            color: RED,
        }];

        let sheet = pack_rgba(&frames(&images), &tags, &Options::default()).unwrap();

        assert_eq!(sheet.meta.tags, tags);
        assert_eq!(sheet.meta.format, Format::Rgba);
        let durations: Vec<u32> = sheet.meta.frames.iter().map(|f| f.duration).collect();
        assert_eq!(durations, [10, 20, 30]);
    }

    #[test]
    fn rejects_an_empty_frame_list() {
        assert_eq!(
            pack_rgba(&[], &[], &Options::default()),
            Err(SheetError::NoFrames)
        );
    }

    #[test]
    fn rejects_tags_outside_the_frames() {
        let images = odd();
        let tag = |from, to| Tag::new("", from, to);
        for (tags, index) in [
            (vec![tag(0, 2), tag(2, 1)], 1),
            (vec![tag(0, 3)], 0),
            (vec![tag(u32::MAX, u32::MAX)], 0),
        ] {
            assert_eq!(
                pack_rgba(&frames(&images), &tags, &Options::default()),
                Err(SheetError::InvalidTag { index })
            );
        }
    }

    #[test]
    fn rejects_sheets_above_the_pixel_limit() {
        let images = [solid(1, 1, RED), solid(1, 1, RED)];
        for (options, size) in [
            (
                Options {
                    border: u32::MAX,
                    ..Options::default()
                },
                (2 + 2 * u64::from(u32::MAX), 1 + 2 * u64::from(u32::MAX)),
            ),
            (
                Options {
                    spacing: u32::MAX,
                    ..Options::default()
                },
                (2 + u64::from(u32::MAX), 1),
            ),
            (
                Options {
                    padding: u32::MAX,
                    layout: PACKED,
                    ..Options::default()
                },
                // Rejected before packing. The cells' area saturates at `u64::MAX`.
                (
                    1 + 2 * u64::from(u32::MAX),
                    u64::MAX.div_ceil(1 + 2 * u64::from(u32::MAX)),
                ),
            ),
            (
                Options {
                    border: 4096,
                    ..Options::default()
                },
                (8194, 8193),
            ),
        ] {
            assert_eq!(
                pack_rgba(&frames(&images), &[], &options),
                Err(SheetError::TooLarge {
                    width: size.0,
                    height: size.1
                }),
                "{options:?}"
            );
        }
    }

    #[test]
    fn accepts_a_sheet_of_exactly_the_pixel_limit() {
        let image = IndexedBuffer::new(2, 2, 1).unwrap();
        let palette = Palette::new(vec![Rgba8::TRANSPARENT, RED]).unwrap();
        let frames = [Frame {
            image: &image,
            duration: 0,
        }];
        let at_limit = Options {
            border: 4095,
            ..Options::default()
        };
        let above = Options {
            spacing: 1,
            ..at_limit
        };

        let sheet = pack_indexed(&frames, &palette, Some(0), &[], &at_limit).unwrap();
        assert_eq!(
            sheet.image.pixels().len(),
            MAX_PIXELS,
            "an 8192x8192 sheet is allowed"
        );
        // Spacing only goes between frames, so one frame ignores it.
        assert!(pack_indexed(&frames, &palette, Some(0), &[], &above).is_ok());
        let wider = IndexedBuffer::new(3, 2, 1).unwrap();
        let frames = [Frame {
            image: &wider,
            duration: 0,
        }];
        assert_eq!(
            pack_indexed(&frames, &palette, Some(0), &[], &at_limit),
            Err(SheetError::TooLarge {
                width: 8193,
                height: 8192
            })
        );
    }

    fn indexed_frames(image: &IndexedBuffer) -> [Frame<'_, IndexedBuffer>; 2] {
        [Frame { image, duration: 0 }, Frame { image, duration: 0 }]
    }

    #[test]
    fn indexed_sheets_trim_and_fill_with_the_transparent_index() {
        // Index 0 has alpha 0 but is a color here; index 1 is the transparent one.
        let palette = Palette::new(vec![Rgba8::TRANSPARENT, RED, BLUE]).unwrap();
        let mut image = IndexedBuffer::new(3, 3, 1).unwrap();
        image.set(1, 1, 2).unwrap();
        image.set(2, 1, 0).unwrap();
        let options = Options {
            spacing: 1,
            trim: true,
            ..Options::default()
        };

        let sheet =
            pack_indexed(&indexed_frames(&image), &palette, Some(1), &[], &options).unwrap();

        assert_eq!(sheet.image.pixels(), [2, 0, 1, 2, 0]);
        assert_eq!(sheet.meta.frames[1].source, rect(1, 1, 2, 1));
        assert_eq!(sheet.meta.format, Format::Indexed);
    }

    #[test]
    fn indexed_sheets_without_a_transparent_index_trim_nothing_and_fill_with_0() {
        let palette = Palette::new(vec![Rgba8::TRANSPARENT, BLUE]).unwrap();
        let mut image = IndexedBuffer::new(2, 1, 0).unwrap();
        image.set(1, 0, 1).unwrap();
        let options = Options {
            trim: true,
            spacing: 1,
            border: 1,
            ..Options::default()
        };

        let sheet = pack_indexed(&indexed_frames(&image), &palette, None, &[], &options).unwrap();

        assert_eq!(sheet.meta.frames[0].source, rect(0, 0, 2, 1));
        assert!(!sheet.meta.frames[1].is_trimmed());
        assert_eq!(
            sheet.image.pixels(),
            [
                0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn rejects_a_transparent_index_outside_the_palette() {
        let palette = Palette::new(vec![RED, BLUE]).unwrap();
        let image = IndexedBuffer::new(2, 1, 1).unwrap();

        let result = pack_indexed(
            &indexed_frames(&image),
            &palette,
            Some(2),
            &[],
            &Options::default(),
        );

        assert_eq!(
            result,
            Err(SheetError::TransparentOutsidePalette { index: 2 })
        );
        assert!(
            pack_indexed(
                &indexed_frames(&image),
                &palette,
                Some(1),
                &[],
                &Options::default()
            )
            .is_ok()
        );
    }

    #[test]
    fn indices_outside_the_palette_are_copied_and_count_as_visible() {
        let palette = Palette::new(vec![Rgba8::TRANSPARENT]).unwrap();
        let mut image = IndexedBuffer::new(3, 1, 0).unwrap();
        image.set(2, 0, 9).unwrap();
        let frames = [Frame {
            image: &image,
            duration: 0,
        }];
        let options = Options {
            trim: true,
            ..Options::default()
        };

        let sheet = pack_indexed(&frames, &palette, Some(0), &[], &options).unwrap();

        assert_eq!(sheet.image.pixels(), [9]);
    }

    /// RGBA frames of 1 to 7 pixels a side, about half of their pixels transparent and with
    /// only three colors, so trimming and merging both happen.
    fn frame_strategy() -> impl Strategy<Value = RgbaBuffer> {
        (1u32..8, 1u32..8).prop_flat_map(|(w, h)| {
            vec(0u8..6, (w * h) as usize).prop_map(move |pixels| {
                let bytes = pixels
                    .iter()
                    .flat_map(|&p| match p {
                        0..3 => [0, 0, 0, 0],
                        3 => [255, 0, 0, 255],
                        4 => [0, 255, 0, 128],
                        _ => [0, 0, 255, 255],
                    })
                    .collect();
                RgbaBuffer::from_bytes(w, h, bytes).unwrap()
            })
        })
    }

    /// Options for frames from `frame_strategy`. A packed sheet's `max_width` is at least 16,
    /// enough for a 7-pixel frame with padding and border of 2.
    fn options_strategy() -> impl Strategy<Value = Options> {
        let layout = prop_oneof![
            Just(Layout::Horizontal),
            Just(Layout::Vertical),
            (1u32..5).prop_map(columns),
            (1u32..5).prop_map(rows),
            Just(PACKED),
            (16u32..40).prop_map(|max| Layout::Packed {
                max_width: NonZeroU32::new(max)
            }),
        ];
        (
            layout,
            0u32..3,
            0u32..3,
            0u32..3,
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(layout, spacing, border, padding, trim, merge_duplicates, power_of_two)| {
                    Options {
                        layout,
                        spacing,
                        border,
                        padding,
                        trim,
                        merge_duplicates,
                        power_of_two,
                    }
                },
            )
    }

    fn pixels_of(image: &RgbaBuffer, r: Rect) -> Vec<Option<Rgba8>> {
        (r.y..r.y + r.height)
            .flat_map(|y| (r.x..r.x + r.width).map(move |x| image.get(x, y)))
            .collect()
    }

    /// The bottom-left search written plainly: try every column, rest the rectangle on the
    /// highest column under it, and take the lowest spot, then the leftmost. Slow, but
    /// obviously right.
    fn plain_skyline(sizes: &[(u64, u64)], width: u64) -> Vec<(u64, u64)> {
        // Height of every column.
        let mut heights = vec![0u64; usize::try_from(width).unwrap()];
        let mut positions = Vec::new();
        for &(w, h) in sizes {
            let w = usize::try_from(w).unwrap();
            let (x, y) = (0..=heights.len() - w)
                .map(|x| (x, *heights[x..x + w].iter().max().unwrap()))
                .min_by_key(|&(x, y)| (y, x))
                .unwrap();
            heights[x..x + w].fill(y + h);
            positions.push((x as u64, y));
        }
        positions
    }

    proptest! {
        #[test]
        fn skyline_matches_the_plain_search(
            sizes in vec((1u64..12, 1u64..12), 1..60),
            extra in 0u64..20,
        ) {
            let width = sizes.iter().map(|&(w, _)| w).max().unwrap() + extra;
            prop_assert_eq!(skyline(&sizes, width), plain_skyline(&sizes, width));
        }

        #[test]
        fn every_frame_appears_at_its_rectangle(
            images in vec(frame_strategy(), 1..12),
            options in options_strategy(),
        ) {
            let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();
            let meta = &sheet.meta;
            prop_assert_eq!(meta.frames.len(), images.len());
            for (image, placement) in images.iter().zip(&meta.frames) {
                prop_assert_eq!(
                    pixels_of(&sheet.image, placement.rect),
                    pixels_of(image, placement.source)
                );
                prop_assert_eq!(
                    (placement.source_width, placement.source_height),
                    (image.width(), image.height())
                );
                // Trimming drops only transparent pixels.
                for y in 0..image.height() {
                    for x in 0..image.width() {
                        let s = placement.source;
                        let inside = (s.x..s.x + s.width).contains(&x)
                            && (s.y..s.y + s.height).contains(&y);
                        prop_assert!(inside || image.get(x, y).unwrap().a == 0);
                    }
                }
                if !options.trim {
                    prop_assert!(!placement.is_trimmed());
                }
            }
        }

        #[test]
        fn rectangles_never_overlap_and_keep_their_distance(
            images in vec(frame_strategy(), 1..12),
            options in options_strategy(),
        ) {
            let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();
            let meta = &sheet.meta;
            if options.power_of_two {
                prop_assert!(meta.width.is_power_of_two() && meta.height.is_power_of_two());
            }
            if let Layout::Packed { max_width: Some(max) } = options.layout {
                prop_assert!(meta.width <= max.get());
            }
            let (pad, gap, border) = (options.padding, options.spacing, options.border);
            // Each distinct rectangle with its padding, then the spacing to its right and below.
            let mut cells: Vec<Rect> = meta.frames.iter().map(|f| f.rect).collect();
            cells.sort_by_key(|r| (r.y, r.x));
            cells.dedup();
            if !options.merge_duplicates {
                prop_assert_eq!(cells.len(), images.len());
            }
            let reserved: Vec<(u32, u32, u32, u32)> = cells
                .iter()
                .map(|r| (r.x - pad, r.y - pad, r.x + r.width + pad + gap, r.y + r.height + pad + gap))
                .collect();
            for (i, a) in reserved.iter().enumerate() {
                prop_assert!(a.0 >= border && a.1 >= border);
                prop_assert!(a.2 - gap + border <= meta.width && a.3 - gap + border <= meta.height);
                for b in &reserved[i + 1..] {
                    let apart = a.2 <= b.0 || b.2 <= a.0 || a.3 <= b.1 || b.3 <= a.1;
                    prop_assert!(apart, "{:?} and {:?} overlap", a, b);
                }
            }
            // Everything outside the frames is transparent.
            for y in 0..meta.height {
                for x in 0..meta.width {
                    let covered = cells.iter().any(|r| {
                        (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
                    });
                    prop_assert!(covered || sheet.image.get(x, y) == Some(Rgba8::TRANSPARENT));
                }
            }
        }

        #[test]
        fn merged_frames_hold_the_same_pixels(images in vec(frame_strategy(), 1..12), trim: bool) {
            let options = Options { trim, merge_duplicates: true, ..Options::default() };
            let sheet = pack_rgba(&frames(&images), &[], &options).unwrap();
            let frames = &sheet.meta.frames;
            for (i, a) in frames.iter().enumerate() {
                for (j, b) in frames.iter().enumerate().skip(i + 1) {
                    let same = pixels_of(&images[i], a.source) == pixels_of(&images[j], b.source)
                        && (a.source.width, a.source.height) == (b.source.width, b.source.height);
                    prop_assert_eq!(a.rect == b.rect, same);
                }
            }
        }

        #[test]
        fn the_same_frames_give_the_same_sheet(
            images in vec(frame_strategy(), 1..12),
            options in options_strategy(),
        ) {
            let first = pack_rgba(&frames(&images), &[], &options).unwrap();
            let second = pack_rgba(&frames(&images), &[], &options).unwrap();
            prop_assert_eq!(first, second);
        }
    }
}
