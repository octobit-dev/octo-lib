//! Images that cels show, and the signed areas that cels cover on the canvas.

use std::fmt;

use crate::{BufferError, IndexedBuffer, Rect, Rgba8, RgbaBuffer};

/// The pixel format of a layer and of its images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PixelFormat {
    /// One byte per pixel: a position in the document palette, or the transparent index.
    Indexed,
    /// Four bytes per pixel: red, green, blue and alpha, straight-alpha sRGB.
    Rgba,
}

impl PixelFormat {
    /// Returns how many bytes one pixel takes: 1 for indexed, 4 for RGBA.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Indexed => 1,
            Self::Rgba => 4,
        }
    }
}

/// Identifies an image of a [`Document`](crate::Document).
///
/// Like a [`LayerId`](crate::LayerId), an image id is unique in its document and never
/// reused, also across undo and redo. Two cels with the same image id are linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImageId(u32);

impl ImageId {
    /// Creates an id from its number, for example one that crossed a language boundary.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the number of the id.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for ImageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The pixels a cel shows, in the format of its layer.
///
/// Several cels of one layer can show the same image: they are linked, and a change to the
/// pixels of one shows in all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Image {
    /// Palette indices, one byte per pixel.
    Indexed(IndexedBuffer),
    /// RGBA bytes. In a document, a pixel with alpha 0 is stored as `[0, 0, 0, 0]`.
    Rgba(RgbaBuffer),
}

impl Image {
    /// Returns the width in pixels.
    pub fn width(&self) -> u32 {
        match self {
            Self::Indexed(buffer) => buffer.width(),
            Self::Rgba(buffer) => buffer.width(),
        }
    }

    /// Returns the height in pixels.
    pub fn height(&self) -> u32 {
        match self {
            Self::Indexed(buffer) => buffer.height(),
            Self::Rgba(buffer) => buffer.height(),
        }
    }

    /// Returns the pixel format.
    pub fn format(&self) -> PixelFormat {
        match self {
            Self::Indexed(_) => PixelFormat::Indexed,
            Self::Rgba(_) => PixelFormat::Rgba,
        }
    }

    /// Returns the pixels row by row from the top: one byte per pixel for indexed images,
    /// four for RGBA.
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Indexed(buffer) => buffer.pixels(),
            Self::Rgba(buffer) => buffer.as_bytes(),
        }
    }

    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        match self {
            Self::Indexed(buffer) => buffer.pixels_mut(),
            Self::Rgba(buffer) => buffer.as_bytes_mut(),
        }
    }

    /// Creates an image from pixels row by row.
    #[cfg(test)]
    pub(crate) fn from_bytes(
        format: PixelFormat,
        width: u32,
        height: u32,
        bytes: Vec<u8>,
    ) -> Result<Self, BufferError> {
        Ok(match format {
            PixelFormat::Indexed => {
                Self::Indexed(IndexedBuffer::from_pixels(width, height, bytes)?)
            }
            PixelFormat::Rgba => Self::Rgba(RgbaBuffer::from_bytes(width, height, bytes)?),
        })
    }

    /// Creates an image of empty pixels: `empty` for indexed images, `[0, 0, 0, 0]` for RGBA.
    pub(crate) fn filled(
        format: PixelFormat,
        width: u32,
        height: u32,
        empty: u8,
    ) -> Result<Self, BufferError> {
        Ok(match format {
            PixelFormat::Indexed => Self::Indexed(IndexedBuffer::new(width, height, empty)?),
            PixelFormat::Rgba => Self::Rgba(RgbaBuffer::new(width, height, Rgba8::TRANSPARENT)?),
        })
    }

    /// Returns the area the image covers when its top left pixel is at (`x`, `y`).
    pub(crate) fn area_at(&self, x: i64, y: i64) -> Area {
        Area::new(x, y, i64::from(self.width()), i64::from(self.height()))
    }

    /// Returns the bounds of the pixels that are not empty, relative to the image, or `None`
    /// if every pixel is empty. Empty pixels are the transparent index and RGBA alpha 0.
    pub(crate) fn content(&self, transparent: Option<u8>) -> Option<Area> {
        content(self.bytes(), self.width(), self.format(), transparent, None)
    }

    /// Returns a copy of `area`, in the image's own coordinates. Parts of `area` outside the
    /// image are empty: `empty` for indexed images, `[0, 0, 0, 0]` for RGBA.
    pub(crate) fn region(&self, area: Area, empty: u8) -> Result<Self, BufferError> {
        let (width, height) = area.size()?;
        let mut out = Self::filled(self.format(), width, height, empty)?;
        out.paste(self, area);
        Ok(out)
    }

    /// Copies the pixels of `src` into this image, which covers `area` of `src`. Pixels
    /// outside `src` stay as they are.
    pub(crate) fn paste(&mut self, src: &Image, area: Area) {
        let bpp = self.format().bytes_per_pixel();
        let own = src.area_at(0, 0);
        for_overlap(
            self.bytes_mut(),
            area,
            bpp,
            src.bytes(),
            own,
            bpp,
            |d, s| {
                d.copy_from_slice(s);
            },
        );
    }

    /// Sets every pixel to empty: `empty` for indexed images, `[0, 0, 0, 0]` for RGBA.
    pub(crate) fn clear(&mut self, empty: u8) {
        match self {
            Self::Indexed(buffer) => buffer.pixels_mut().fill(empty),
            Self::Rgba(buffer) => buffer.as_bytes_mut().fill(0),
        }
    }

    /// Shrinks the image to `area`, in its own coordinates, without a new allocation.
    /// Returns `false` and changes nothing if `area` is empty or reaches outside the image.
    pub(crate) fn crop(&mut self, area: Area) -> bool {
        let Some(rect) = area.to_rect() else {
            return false;
        };
        match self {
            Self::Indexed(buffer) => buffer.crop(rect),
            Self::Rgba(buffer) => buffer.crop(rect),
        }
    }
}

/// Returns whether a pixel of `format` is empty.
pub(crate) fn is_empty_pixel(format: PixelFormat, pixel: &[u8], transparent: Option<u8>) -> bool {
    match format {
        PixelFormat::Indexed => pixel.first().copied() == transparent,
        PixelFormat::Rgba => pixel.get(3) == Some(&0),
    }
}

/// Returns the bounds of the pixels that are not empty in a grid `width` pixels wide, or
/// `None` if every pixel is empty. With a `mask`, one byte per pixel, pixels whose mask byte
/// is 0 count as empty.
pub(crate) fn content(
    bytes: &[u8],
    width: u32,
    format: PixelFormat,
    transparent: Option<u8>,
    mask: Option<&[u8]>,
) -> Option<Area> {
    let bpp = format.bytes_per_pixel();
    let stride = width as usize * bpp;
    if stride == 0 {
        return None;
    }
    let mut rows: Option<(usize, usize)> = None;
    let (mut left, mut right) = (usize::MAX, 0);
    for (y, row) in bytes.chunks_exact(stride).enumerate() {
        let mask_row = mask.and_then(|m| m.get(y * width as usize..(y + 1) * width as usize));
        let set = |(x, p): &(usize, &[u8])| {
            !is_empty_pixel(format, p, transparent)
                && mask_row.is_none_or(|m| m.get(*x).is_some_and(|&b| b != 0))
        };
        let Some((first, _)) = row.chunks_exact(bpp).enumerate().find(set) else {
            continue;
        };
        let last = row
            .chunks_exact(bpp)
            .enumerate()
            .rfind(set)
            .map_or(first, |(x, _)| x);
        rows = Some(rows.map_or((y, y), |(top, _)| (top, y)));
        left = left.min(first);
        right = right.max(last);
    }
    let (top, bottom) = rows?;
    // Every value is below the grid size, which fits in memory, so the casts are lossless.
    Some(Area::new(
        left as i64,
        top as i64,
        (right - left + 1) as i64,
        (bottom - top + 1) as i64,
    ))
}

/// Returns the bounds of the pixels that differ between two grids `width` pixels wide with
/// `bpp` bytes per pixel, or `None` if they are equal.
pub(crate) fn diff_bounds(a: &[u8], b: &[u8], width: u32, bpp: usize) -> Option<Area> {
    let stride = width as usize * bpp;
    if stride == 0 {
        return None;
    }
    let mut out = Area::EMPTY;
    for (y, (a, b)) in a
        .chunks_exact(stride)
        .zip(b.chunks_exact(stride))
        .enumerate()
    {
        if a == b {
            continue;
        }
        let pixels = || a.chunks_exact(bpp).zip(b.chunks_exact(bpp));
        let Some(first) = pixels().position(|(p, q)| p != q) else {
            continue;
        };
        let last = pixels().rposition(|(p, q)| p != q).unwrap_or(first);
        // Every value is below the grid size, which fits in memory, so the casts are lossless.
        out = out.union(Area::new(
            first as i64,
            y as i64,
            (last - first + 1) as i64,
            1,
        ));
    }
    (!out.is_empty()).then_some(out)
}

/// Calls `f` for each row of the overlap of two grids, with the overlapping pixels of the
/// row in `dst` and in `src`. Each grid is given by its bytes, the area it covers and its
/// bytes per pixel. Rows that do not fit their buffer are skipped.
pub(crate) fn for_overlap(
    dst: &mut [u8],
    dst_area: Area,
    dst_bpp: usize,
    src: &[u8],
    src_area: Area,
    src_bpp: usize,
    mut f: impl FnMut(&mut [u8], &[u8]),
) {
    for_overlap_at(dst, dst_area, dst_bpp, src, src_area, src_bpp, |_, d, s| {
        f(d, s)
    });
}

/// [`for_overlap`] that also passes `f` the index in `dst` of the first pixel of the row.
pub(crate) fn for_overlap_at(
    dst: &mut [u8],
    dst_area: Area,
    dst_bpp: usize,
    src: &[u8],
    src_area: Area,
    src_bpp: usize,
    mut f: impl FnMut(usize, &mut [u8], &[u8]),
) {
    let overlap = dst_area.intersect(src_area);
    let to_usize = |v: i64| usize::try_from(v).ok();
    let (Some(width), Some(height)) = (to_usize(overlap.width), to_usize(overlap.height)) else {
        return;
    };
    let (Some(dst_stride), Some(src_stride)) = (to_usize(dst_area.width), to_usize(src_area.width))
    else {
        return;
    };
    let (Some(dx), Some(dy), Some(sx), Some(sy)) = (
        to_usize(overlap.x - dst_area.x),
        to_usize(overlap.y - dst_area.y),
        to_usize(overlap.x - src_area.x),
        to_usize(overlap.y - src_area.y),
    ) else {
        return;
    };
    let (Some(dst_len), Some(src_len)) = (width.checked_mul(dst_bpp), width.checked_mul(src_bpp))
    else {
        return;
    };
    let start = |row: usize, column: usize, stride: usize, bpp: usize| {
        row.checked_mul(stride)?
            .checked_add(column)?
            .checked_mul(bpp)
    };
    for row in 0..height {
        let (Some(d), Some(s)) = (
            dy.checked_add(row)
                .and_then(|y| start(y, dx, dst_stride, dst_bpp)),
            sy.checked_add(row)
                .and_then(|y| start(y, sx, src_stride, src_bpp)),
        ) else {
            return;
        };
        let pixel = d / dst_bpp.max(1);
        let (Some(d), Some(s)) = (
            d.checked_add(dst_len).and_then(|end| dst.get_mut(d..end)),
            s.checked_add(src_len).and_then(|end| src.get(s..end)),
        ) else {
            continue;
        };
        f(pixel, d, s);
    }
}

/// A rectangle with signed coordinates, for cels that may lie partly or fully off the
/// canvas. Coordinates stay far inside `i64`: positions are `i32` and sizes `u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) width: i64,
    pub(crate) height: i64,
}

impl Area {
    const EMPTY: Self = Self::new(0, 0, 0, 0);

    pub(crate) const fn new(x: i64, y: i64, width: i64, height: i64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub(crate) fn from_rect(rect: Rect) -> Self {
        Self::new(
            i64::from(rect.x),
            i64::from(rect.y),
            i64::from(rect.width),
            i64::from(rect.height),
        )
    }

    pub(crate) fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub(crate) fn right(self) -> i64 {
        self.x + self.width
    }

    pub(crate) fn bottom(self) -> i64 {
        self.y + self.height
    }

    /// Returns the overlap, or an empty area if there is none.
    pub(crate) fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            return Self::EMPTY;
        }
        Self::new(x, y, right - x, bottom - y)
    }

    /// Returns the smallest area around both. An empty area adds nothing.
    pub(crate) fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(x, y, right - x, bottom - y)
    }

    /// Returns whether `other` lies inside. An empty area lies inside every area.
    pub(crate) fn contains(self, other: Self) -> bool {
        other.is_empty()
            || (other.x >= self.x
                && other.y >= self.y
                && other.right() <= self.right()
                && other.bottom() <= self.bottom())
    }

    /// Returns whether `rect` is not empty and lies inside.
    pub(crate) fn contains_rect(self, rect: Rect) -> bool {
        let rect = Self::from_rect(rect);
        !rect.is_empty() && self.contains(rect)
    }

    /// Returns the area mirrored inside a span from 0 to `width` across, or `height` down.
    pub(crate) fn mirror(self, width: i64, height: i64, horizontal: bool) -> Self {
        if horizontal {
            Self::new(width - self.x - self.width, self.y, self.width, self.height)
        } else {
            Self::new(
                self.x,
                height - self.y - self.height,
                self.width,
                self.height,
            )
        }
    }

    /// Returns the number of pixels.
    pub(crate) fn pixels(self) -> i128 {
        if self.is_empty() {
            return 0;
        }
        i128::from(self.width) * i128::from(self.height)
    }

    pub(crate) fn offset(self, dx: i64, dy: i64) -> Self {
        Self::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    /// Returns the area as a [`Rect`], or `None` if it is empty or reaches outside `u32`.
    pub(crate) fn to_rect(self) -> Option<Rect> {
        if self.is_empty() {
            return None;
        }
        Some(Rect {
            x: u32::try_from(self.x).ok()?,
            y: u32::try_from(self.y).ok()?,
            width: u32::try_from(self.width).ok()?,
            height: u32::try_from(self.height).ok()?,
        })
    }

    /// Returns the width and height for a buffer of this area.
    pub(crate) fn size(self) -> Result<(u32, u32), BufferError> {
        let side = |v: i64| u32::try_from(v.max(0)).unwrap_or(u32::MAX);
        match (u32::try_from(self.width), u32::try_from(self.height)) {
            (Ok(0), _) | (_, Ok(0)) => Err(BufferError::ZeroSize),
            (Ok(width), Ok(height)) => Ok((width, height)),
            _ => Err(BufferError::TooLarge {
                width: side(self.width),
                height: side(self.height),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_intersect_and_unite() {
        let a = Area::new(-2, -2, 4, 4);
        let b = Area::new(1, 1, 3, 3);
        assert_eq!(a.intersect(b), Area::new(1, 1, 1, 1));
        assert_eq!(a.union(b), Area::new(-2, -2, 6, 6));
        assert!(a.intersect(Area::new(2, 2, 1, 1)).is_empty());
        assert_eq!(a.union(Area::EMPTY), a);
        assert_eq!(Area::EMPTY.union(b), b);
        assert!(a.contains(Area::new(-2, 1, 4, 1)));
        assert!(!a.contains(b));
        assert!(a.contains(Area::EMPTY));
        assert_eq!(Area::new(-1, 0, 2, 2).to_rect(), None);
        assert_eq!(
            Area::new(i64::from(i32::MIN), 0, i64::from(u32::MAX), 1).size(),
            Ok((u32::MAX, 1))
        );
        assert_eq!(
            Area::new(0, 0, 1 << 33, 1).size(),
            Err(BufferError::TooLarge {
                width: u32::MAX,
                height: 1
            })
        );
        assert_eq!(Area::new(0, 0, 3, 0).size(), Err(BufferError::ZeroSize));
    }

    #[test]
    fn content_finds_the_non_empty_pixels() {
        let bytes = [0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 7];
        assert_eq!(
            content(&bytes, 4, PixelFormat::Indexed, Some(0), None),
            Some(Area::new(1, 1, 3, 2))
        );
        assert_eq!(
            content(&[0; 12], 4, PixelFormat::Indexed, Some(0), None),
            None
        );
        assert_eq!(
            content(&[0; 12], 4, PixelFormat::Indexed, None, None),
            Some(Area::new(0, 0, 4, 3))
        );
        let rgba = [9, 9, 9, 0, 1, 2, 3, 4];
        assert_eq!(
            content(&rgba, 2, PixelFormat::Rgba, Some(0), None),
            Some(Area::new(1, 0, 1, 1))
        );
        assert_eq!(content(&[], 0, PixelFormat::Rgba, None, None), None);
        // Pixels outside a mask count as empty.
        let mask = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            content(&bytes, 4, PixelFormat::Indexed, Some(0), Some(&mask)),
            Some(Area::new(1, 1, 1, 1))
        );
        assert_eq!(
            content(&[3; 12], 4, PixelFormat::Indexed, None, Some(&[0; 12])),
            None
        );
    }

    #[test]
    fn diff_bounds_finds_changed_pixels() {
        let a = [1, 2, 3, 4, 5, 6];
        assert_eq!(diff_bounds(&a, &a, 3, 1), None);
        assert_eq!(
            diff_bounds(&a, &[1, 9, 3, 4, 5, 9], 3, 1),
            Some(Area::new(1, 0, 2, 2))
        );
        assert_eq!(
            diff_bounds(&[0; 8], &[0, 0, 0, 0, 0, 0, 0, 1], 2, 4),
            Some(Area::new(1, 0, 1, 1))
        );
        assert_eq!(diff_bounds(&[], &[], 0, 4), None);
    }

    #[test]
    fn crop_keeps_the_pixels_of_an_area() {
        let mut image = Image::from_bytes(PixelFormat::Indexed, 3, 3, (1..=9).collect()).unwrap();
        assert!(!image.crop(Area::new(2, 2, 2, 1)));
        assert!(!image.crop(Area::new(0, 0, 0, 1)));
        assert!(image.crop(Area::new(1, 1, 2, 2)));
        assert_eq!((image.width(), image.height()), (2, 2));
        assert_eq!(image.bytes(), &[5, 6, 8, 9]);
        let mut rgba = Image::from_bytes(PixelFormat::Rgba, 2, 1, (1..=8).collect()).unwrap();
        assert!(rgba.crop(Area::new(1, 0, 1, 1)));
        assert_eq!(rgba.bytes(), &[5, 6, 7, 8]);
    }

    #[test]
    fn region_copies_and_pads_with_empty_pixels() {
        let image = Image::from_bytes(PixelFormat::Indexed, 2, 2, vec![1, 2, 3, 4]).unwrap();
        let grown = image.region(Area::new(-1, 0, 3, 3), 9).unwrap();
        assert_eq!(grown.bytes(), &[9, 1, 2, 9, 3, 4, 9, 9, 9]);
        let cropped = grown.region(Area::new(1, 0, 2, 2), 9).unwrap();
        assert_eq!(cropped, image);
        assert_eq!(
            image.region(Area::new(0, 0, 0, 1), 0),
            Err(BufferError::ZeroSize)
        );
    }
}
