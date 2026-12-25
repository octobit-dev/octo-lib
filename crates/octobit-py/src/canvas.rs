//! The `Canvas` class and `decode_png`.

use numpy::{PyArray1, PyArray2, PyArray3, PyArrayMethods};
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use octobit_core::png;
use octobit_core::{Connectivity, IndexedBuffer, Palette, Rect, Regions};
use octobit_pixel::{Dither, OutlineSide, downscale, map_to_palette, outline, scale2x, upscale};

use crate::arrays;
use crate::errors::{Code, Int, error, octo_error};
use crate::palette::PyPalette;

/// A grid of palette indices and the palette they refer to. Every index is inside the
/// palette.
#[pyclass(name = "Canvas", module = "octobit", eq)]
#[derive(PartialEq)]
pub struct PyCanvas {
    pub(crate) pixels: IndexedBuffer,
    pub(crate) palette: Palette,
}

/// The label image and the region table that `Canvas.regions` returns.
type RegionArrays<'py> = (Bound<'py, PyArray2<u32>>, Bound<'py, PyArray2<u32>>);

/// Converts the size of a new canvas or mask, which [`arrays::check_size`] limits.
pub(crate) fn size(width: Int, height: Int) -> PyResult<(u32, u32)> {
    let (width, height) = (coordinate(width, "width")?, coordinate(height, "height")?);
    arrays::check_size(width.into(), height.into())?;
    Ok((width, height))
}

/// Returns a copy of `pixels`, or raises `OctoError` when it does not fit in memory.
pub(crate) fn copy_pixels(pixels: &IndexedBuffer) -> PyResult<IndexedBuffer> {
    let copy = arrays::try_copy(pixels.pixels())?;
    IndexedBuffer::from_pixels(pixels.width(), pixels.height(), copy).map_err(octo_error)
}

/// Converts a size or coordinate from Python, which may be negative or too large.
pub(crate) fn coordinate(Int(value): Int, what: &str) -> PyResult<u32> {
    u32::try_from(value).map_err(|_| {
        error(
            Code::InvalidArgument,
            format!("{what} is {value}, outside the range 0 to 2^32-1"),
        )
    })
}

#[pymethods]
impl PyCanvas {
    /// Creates a canvas of `width` x `height` pixels, at most 64 Mi, all set to the palette
    /// index `fill`.
    #[new]
    #[pyo3(
        signature = (width, height, palette, fill = Int(0)),
        text_signature = "(width, height, palette, fill=0)"
    )]
    fn new(width: Int, height: Int, palette: PyRef<'_, PyPalette>, fill: Int) -> PyResult<Self> {
        let fill = palette_index(&palette.0, fill.0, "fill index")?;
        let (width, height) = size(width, height)?;
        let pixels = IndexedBuffer::new(width, height, fill).map_err(octo_error)?;
        Ok(Self {
            pixels,
            palette: palette.0.clone(),
        })
    }

    /// Creates a canvas of at most 64 Mi pixels from a 2D integer array of palette indices,
    /// shape `(height, width)`.
    #[staticmethod]
    fn from_array(array: &Bound<'_, PyAny>, palette: PyRef<'_, PyPalette>) -> PyResult<Self> {
        let limit = palette.0.colors().len() as u16;
        let pixels = arrays::indexed(array, limit, Code::IndexOutOfPalette, "array")?;
        Ok(Self {
            pixels,
            palette: palette.0.clone(),
        })
    }

    /// Reads an indexed PNG: its pixels and its palette, indices exactly as stored.
    #[staticmethod]
    fn from_png(data: &[u8]) -> PyResult<Self> {
        let (pixels, palette) = png::decode_indexed(data).map_err(octo_error)?;
        Ok(Self { pixels, palette })
    }

    /// Width in pixels.
    #[getter]
    fn width(&self) -> u32 {
        self.pixels.width()
    }

    /// Height in pixels.
    #[getter]
    fn height(&self) -> u32 {
        self.pixels.height()
    }

    /// The palette of the canvas.
    #[getter]
    fn palette(&self) -> PyPalette {
        PyPalette(self.palette.clone())
    }

    /// Returns a copy of the palette indices as a NumPy `uint8` array of shape
    /// `(height, width)`.
    fn pixels<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyArray2<u8>>> {
        arrays::pixels(py, &self.pixels)
    }

    /// Returns the palette index at column `x` and row `y`.
    fn get(&self, x: Int, y: Int) -> PyResult<u8> {
        let (Int(x), Int(y)) = (x, y);
        u32::try_from(x)
            .ok()
            .zip(u32::try_from(y).ok())
            .and_then(|(x, y)| self.pixels.get(x, y))
            .ok_or_else(|| self.outside(x, y))
    }

    /// Sets pixels from `(x, y, index)` rows: a NumPy integer array of shape `(n, 3)` or a
    /// sequence of tuples. Later rows win. Either every change is valid and applied, or none
    /// is. Returns the rectangle `(x, y, width, height)` around the listed pixels, or `None`
    /// for an empty batch.
    fn apply(&mut self, changes: &Bound<'_, PyAny>) -> PyResult<Option<(u32, u32, u32, u32)>> {
        let changes = arrays::changes(changes)?;
        let rows = changes.readonly();
        let rect = apply_rows(&mut self.pixels, &self.palette, rows.as_slice()?, 0)?;
        Ok(rect.map(|r| (r.x, r.y, r.width, r.height)))
    }

    /// Returns the changes that turn this canvas into `other`, a canvas of the same size, as a
    /// NumPy `uint32` array of `(x, y, index)` rows in row order. Palettes are not compared.
    fn diff<'py>(&self, py: Python<'py>, other: &Self) -> PyResult<Bound<'py, PyArray2<u32>>> {
        let changes = self.pixels.diff(&other.pixels).map_err(octo_error)?;
        arrays::changes_table(py, &changes)
    }

    /// Returns the changes inside the rectangle at (`x`, `y`) of `width` x `height` pixels
    /// that turn this canvas into `other`, a canvas of the same size, as a NumPy `uint32`
    /// array of `(x, y, index)` rows in row order. The rectangle must lie inside the canvas;
    /// an empty one gives no changes.
    fn diff_rect<'py>(
        &self,
        py: Python<'py>,
        other: &Self,
        x: Int,
        y: Int,
        width: Int,
        height: Int,
    ) -> PyResult<Bound<'py, PyArray2<u32>>> {
        let rect = Rect {
            x: coordinate(x, "x")?,
            y: coordinate(y, "y")?,
            width: coordinate(width, "width")?,
            height: coordinate(height, "height")?,
        };
        let changes = self
            .pixels
            .diff_rect(&other.pixels, rect)
            .map_err(octo_error)?;
        arrays::changes_table(py, &changes)
    }

    /// Splits the canvas into connected areas of one palette index. `connectivity` is
    /// `"four"` (edge neighbours) or `"eight"` (edge and corner neighbours).
    ///
    /// Returns `(labels, table)`. `labels` is a NumPy `uint32` array of shape
    /// `(height, width)` with the region of every pixel. `table` is a `uint32` array of shape
    /// `(n, 6)`, row `i` for region `i`, with the columns `index, size, x, y, width, height`:
    /// the palette index, the pixel count and the bounding rectangle. Regions are numbered in
    /// the order a row-by-row scan meets their first pixel.
    #[pyo3(signature = (connectivity = "four"))]
    fn regions<'py>(&self, py: Python<'py>, connectivity: &str) -> PyResult<RegionArrays<'py>> {
        let regions =
            Regions::find(&self.pixels, connectivity_from(connectivity)?).map_err(octo_error)?;
        let labels = arrays::try_copy(regions.labels())?;
        let mut rows = arrays::try_vec(regions.regions().len().saturating_mul(6))?;
        rows.extend(regions.regions().iter().flat_map(|r| {
            [
                u32::from(r.index),
                r.size,
                r.rect.x,
                r.rect.y,
                r.rect.width,
                r.rect.height,
            ]
        }));
        let labels = arrays::table(py, labels, self.pixels.width() as usize)?;
        Ok((labels, arrays::table(py, rows, 6)?))
    }

    /// Returns a new canvas `factor` times as wide and high, with the same palette. Every
    /// pixel becomes a `factor` x `factor` block. The new canvas has at most 64 Mi pixels.
    fn upscale(&self, factor: Int) -> PyResult<Self> {
        let factor = coordinate(factor, "factor")?;
        self.check_scaled(factor)?;
        let pixels = upscale(&self.pixels, factor).map_err(octo_error)?;
        Ok(self.with_pixels(pixels))
    }

    /// Returns a new canvas twice as wide and high, with the same palette, scaled with
    /// Scale2x: diagonal steps are rounded off and no new index appears. The new canvas has at
    /// most 64 Mi pixels.
    fn scale2x(&self) -> PyResult<Self> {
        self.check_scaled(2)?;
        let pixels = scale2x(&self.pixels).map_err(octo_error)?;
        Ok(self.with_pixels(pixels))
    }

    /// Returns a new canvas with a 1-pixel outline of palette index `index` around the
    /// shapes: every pixel whose index is not `transparent`. `side` is `"outside"`, where
    /// transparent pixels next to a shape become the outline, or `"inside"`, where the shape's
    /// own edge pixels do. `connectivity` is `"four"` (edge neighbours) or `"eight"` (edge and
    /// corner neighbours). The image border is not an edge. Both indices must be in the
    /// palette.
    #[pyo3(signature = (index, transparent, side = "outside", connectivity = "four"))]
    fn outline(
        &self,
        index: Int,
        transparent: Int,
        side: &str,
        connectivity: &str,
    ) -> PyResult<Self> {
        let side = match side {
            "outside" => OutlineSide::Outside,
            "inside" => OutlineSide::Inside,
            other => {
                return Err(error(
                    Code::InvalidArgument,
                    format!("unknown side {other:?}, expected \"outside\" or \"inside\""),
                ));
            }
        };
        let connectivity = connectivity_from(connectivity)?;
        let index = palette_index(&self.palette, index.0, "index")?;
        let transparent = palette_index(&self.palette, transparent.0, "transparent")?;
        let pixels =
            outline(&self.pixels, index, transparent, side, connectivity).map_err(octo_error)?;
        Ok(self.with_pixels(pixels))
    }

    /// Replaces the palette. With `remap`, a 1D integer array of new indices by old index,
    /// every pixel first takes `remap[index]`, as after `fix_unused_colors` or
    /// `fix_near_duplicate_colors`. `remap` must cover every index the canvas uses. A value
    /// outside 0 to 255 or the new palette is `index-out-of-palette`, and an integer outside
    /// int64 in a list is `invalid-argument`. Either every pixel ends up inside the new palette
    /// and the canvas changes, or the call raises `OctoError` and nothing changes.
    #[pyo3(signature = (palette, remap = None))]
    fn set_palette(
        &mut self,
        palette: PyRef<'_, PyPalette>,
        remap: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let pixels = match remap {
            None => {
                if let Some(&index) = self
                    .pixels
                    .pixels()
                    .iter()
                    .find(|&&i| usize::from(i) >= palette.0.colors().len())
                {
                    palette_index(&palette.0, i64::from(index), "index")?;
                }
                None
            }
            Some(remap) => {
                let values = arrays::values(remap, "remap")?;
                let mut table = arrays::try_vec(values.len())?;
                for value in values {
                    let index = u8::try_from(value).map_err(|_| {
                        error(
                            Code::IndexOutOfPalette,
                            format!("remap holds {value}, outside the range 0 to 255"),
                        )
                    })?;
                    table.push(index);
                }
                let mut pixels = arrays::try_vec(self.pixels.pixels().len())?;
                for &old in self.pixels.pixels() {
                    let Some(&new) = table.get(usize::from(old)) else {
                        return Err(error(
                            Code::InvalidArgument,
                            format!(
                                "remap has {} entries, but the canvas uses index {old}",
                                table.len()
                            ),
                        ));
                    };
                    pixels.push(palette_index(&palette.0, i64::from(new), "remap value")?);
                }
                let (width, height) = (self.pixels.width(), self.pixels.height());
                Some(IndexedBuffer::from_pixels(width, height, pixels).map_err(octo_error)?)
            }
        };
        if let Some(pixels) = pixels {
            self.pixels = pixels;
        }
        self.palette = palette.0.clone();
        Ok(())
    }

    /// Returns an independent copy of the canvas.
    fn copy(&self) -> PyResult<Self> {
        Ok(self.with_pixels(copy_pixels(&self.pixels)?))
    }

    /// Encodes the canvas and its palette as an indexed PNG.
    fn to_png<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = png::encode_indexed(&self.pixels, &self.palette).map_err(octo_error)?;
        arrays::bytes(py, &bytes)
    }

    /// Turns an RGBA image, a NumPy `uint8` array of shape `(h, w, 4)`, into a new canvas of
    /// `width` x `height` pixels, at most 64 Mi, in this canvas's palette. The image is
    /// downscaled first if its size differs; it cannot be upscaled. `dither` is `"none"`,
    /// `"bayer"` or `"floyd-steinberg"`.
    #[pyo3(signature = (image, width, height, dither = "none"))]
    fn template(
        &self,
        image: &Bound<'_, PyAny>,
        width: Int,
        height: Int,
        dither: &str,
    ) -> PyResult<Self> {
        let dither = match dither {
            "none" => Dither::None,
            "bayer" => Dither::Bayer,
            "floyd-steinberg" => Dither::FloydSteinberg,
            other => {
                return Err(error(
                    Code::InvalidArgument,
                    format!(
                        "unknown dither {other:?}, expected \"none\", \"bayer\" or \"floyd-steinberg\""
                    ),
                ));
            }
        };
        let (width, height) = size(width, height)?;
        let image = arrays::rgba_image(image, arrays::any_size)?;
        let small = if (width, height) == (image.width(), image.height()) {
            image
        } else {
            downscale(&image, width, height).map_err(octo_error)?
        };
        let pixels = map_to_palette(&small, &self.palette, dither).map_err(octo_error)?;
        Ok(self.with_pixels(pixels))
    }

    fn __repr__(&self) -> String {
        format!(
            "Canvas(width={}, height={}, colors={})",
            self.pixels.width(),
            self.pixels.height(),
            self.palette.colors().len()
        )
    }
}

impl PyCanvas {
    /// A new canvas with `pixels` and the palette of this one.
    fn with_pixels(&self, pixels: IndexedBuffer) -> Self {
        Self {
            pixels,
            palette: self.palette.clone(),
        }
    }

    /// Checks the size of this canvas scaled by `factor`.
    fn check_scaled(&self, factor: u32) -> PyResult<()> {
        let scaled = |side: u32| u64::from(side) * u64::from(factor);
        arrays::check_size(scaled(self.pixels.width()), scaled(self.pixels.height()))
    }

    fn outside(&self, x: i64, y: i64) -> PyErr {
        error(
            Code::OutOfBounds,
            format!(
                "({x}, {y}) is outside the {}x{} canvas",
                self.pixels.width(),
                self.pixels.height()
            ),
        )
    }
}

/// Reads `"four"` or `"eight"`.
fn connectivity_from(name: &str) -> PyResult<Connectivity> {
    match name {
        "four" => Ok(Connectivity::Four),
        "eight" => Ok(Connectivity::Eight),
        other => Err(error(
            Code::InvalidArgument,
            format!("unknown connectivity {other:?}, expected \"four\" or \"eight\""),
        )),
    }
}

/// Checks that `value` is an index of `palette`.
pub(crate) fn palette_index(palette: &Palette, value: i64, what: &str) -> PyResult<u8> {
    let colors = palette.colors().len();
    u8::try_from(value)
        .ok()
        .filter(|&i| usize::from(i) < colors)
        .ok_or_else(|| {
            error(
                Code::IndexOutOfPalette,
                format!("{what} {value} is outside the palette of {colors} colors"),
            )
        })
}

/// Applies `(x, y, index)` rows to `pixels`, all or nothing. `first` is the number of the
/// first row in the whole stream, for error messages. Returns the rectangle around the rows.
pub(crate) fn apply_rows(
    pixels: &mut IndexedBuffer,
    palette: &Palette,
    rows: &[i64],
    first: usize,
) -> PyResult<Option<Rect>> {
    let (rows, _) = rows.as_chunks::<3>();
    let (width, height) = (pixels.width(), pixels.height());
    let colors = palette.colors().len();
    let mut bounds: Option<[u32; 4]> = None;
    for (n, &[x, y, index]) in rows.iter().enumerate() {
        let position = u32::try_from(x)
            .ok()
            .zip(u32::try_from(y).ok())
            .filter(|&(x, y)| x < width && y < height);
        let Some((x, y)) = position else {
            return Err(error(
                Code::OutOfBounds,
                format!(
                    "change {}: ({x}, {y}) is outside the {width}x{height} canvas",
                    first + n
                ),
            ));
        };
        if !usize::try_from(index).is_ok_and(|i| i < colors) {
            return Err(error(
                Code::IndexOutOfPalette,
                format!(
                    "change {}: index {index} is outside the palette of {colors} colors",
                    first + n
                ),
            ));
        }
        bounds = Some(match bounds {
            None => [x, y, x, y],
            Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
        });
    }
    let Some([x0, y0, x1, y1]) = bounds else {
        return Ok(None);
    };
    for &[x, y, index] in rows {
        // Every row was checked above, so the casts are lossless.
        pixels
            .set(x as u32, y as u32, index as u8)
            .map_err(octo_error)?;
    }
    Ok(Some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0 + 1,
        height: y1 - y0 + 1,
    }))
}

/// Decodes a PNG of any color type into a NumPy `uint8` array of shape `(h, w, 4)`.
#[pyfunction]
pub fn decode_png<'py>(py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyArray3<u8>>> {
    let image = png::decode_rgba(data).map_err(octo_error)?;
    let shape = [image.height() as usize, image.width() as usize, 4];
    PyArray1::from_vec(py, image.into_bytes()).reshape(shape)
}
