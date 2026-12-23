//! The `Canvas` class and `decode_png`.

use numpy::{PyArray1, PyArray2, PyArray3, PyArrayMethods};
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use octobit_core::{IndexedBuffer, Palette, Rect, RgbaBuffer, png};
use octobit_pixel::{Dither, downscale, map_to_palette};

use crate::arrays::{self, IntArray};
use crate::palette::PyPalette;
use crate::{OctoError, octo_error};

/// A grid of palette indices and the palette they refer to. Every index is inside the
/// palette.
#[pyclass(name = "Canvas", module = "octobit", eq)]
#[derive(Clone, PartialEq)]
pub struct PyCanvas {
    pub(crate) pixels: IndexedBuffer,
    pub(crate) palette: Palette,
}

/// Converts a size or coordinate from Python, which may be negative or too large.
fn coordinate(value: i64, what: &str) -> PyResult<u32> {
    u32::try_from(value).map_err(|_| {
        OctoError::new_err(format!("{what} is {value}, outside the range 0 to 2^32-1"))
    })
}

#[pymethods]
impl PyCanvas {
    /// Creates a canvas of `width` x `height` pixels, all set to the palette index `fill`.
    #[new]
    #[pyo3(signature = (width, height, palette, fill = 0))]
    fn new(width: i64, height: i64, palette: PyRef<'_, PyPalette>, fill: i64) -> PyResult<Self> {
        let colors = palette.0.colors().len();
        let fill = u8::try_from(fill)
            .ok()
            .filter(|&f| usize::from(f) < colors)
            .ok_or_else(|| {
                OctoError::new_err(format!(
                    "fill index {fill} is outside the palette of {colors} colors"
                ))
            })?;
        let pixels = IndexedBuffer::new(
            coordinate(width, "width")?,
            coordinate(height, "height")?,
            fill,
        )
        .map_err(octo_error)?;
        Ok(Self {
            pixels,
            palette: palette.0.clone(),
        })
    }

    /// Creates a canvas from a 2D integer array of palette indices, shape `(height, width)`.
    #[staticmethod]
    fn from_array(array: &Bound<'_, PyAny>, palette: PyRef<'_, PyPalette>) -> PyResult<Self> {
        let array = IntArray::new(array, "array")?;
        let [height, width] = array.shape[..] else {
            return Err(OctoError::new_err(format!(
                "array must have 2 dimensions, not {}",
                array.shape.len()
            )));
        };
        let limit = palette.0.colors().len() as u16;
        let bytes = if array.is_empty() {
            Vec::new()
        } else {
            array.to_bytes(limit, "array")?
        };
        let size = |n: usize| {
            u32::try_from(n).map_err(|_| OctoError::new_err(format!("size {n} is too large")))
        };
        let pixels =
            IndexedBuffer::from_pixels(size(width)?, size(height)?, bytes).map_err(octo_error)?;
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
    fn get(&self, x: i64, y: i64) -> PyResult<u8> {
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
        let words: Vec<u32> = changes
            .iter()
            .flat_map(|c| [c.x, c.y, u32::from(c.index)])
            .collect();
        PyArray1::from_vec(py, words).reshape([changes.len(), 3])
    }

    /// Returns an independent copy of the canvas.
    fn copy(&self) -> Self {
        self.clone()
    }

    /// Encodes the canvas and its palette as an indexed PNG.
    fn to_png<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = png::encode_indexed(&self.pixels, &self.palette).map_err(octo_error)?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// Turns an RGBA image, a NumPy `uint8` array of shape `(h, w, 4)`, into a new canvas of
    /// `width` x `height` pixels in this canvas's palette. The image is downscaled first if
    /// its size differs; it cannot be upscaled. `dither` is `"none"`, `"bayer"` or
    /// `"floyd-steinberg"`.
    #[pyo3(signature = (image, width, height, dither = "none"))]
    fn template(
        &self,
        image: &Bound<'_, PyAny>,
        width: i64,
        height: i64,
        dither: &str,
    ) -> PyResult<Self> {
        let dither = match dither {
            "none" => Dither::None,
            "bayer" => Dither::Bayer,
            "floyd-steinberg" => Dither::FloydSteinberg,
            other => {
                return Err(OctoError::new_err(format!(
                    "unknown dither {other:?}, expected \"none\", \"bayer\" or \"floyd-steinberg\""
                )));
            }
        };
        let (width, height) = (coordinate(width, "width")?, coordinate(height, "height")?);
        let image = rgba_image(image)?;
        let small = if (width, height) == (image.width(), image.height()) {
            image
        } else {
            downscale(&image, width, height).map_err(octo_error)?
        };
        let pixels = map_to_palette(&small, &self.palette, dither).map_err(octo_error)?;
        Ok(Self {
            pixels,
            palette: self.palette.clone(),
        })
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
    fn outside(&self, x: i64, y: i64) -> PyErr {
        OctoError::new_err(format!(
            "({x}, {y}) is outside the {}x{} canvas",
            self.pixels.width(),
            self.pixels.height()
        ))
    }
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
            return Err(OctoError::new_err(format!(
                "change {}: ({x}, {y}) is outside the {width}x{height} canvas",
                first + n
            )));
        };
        if !usize::try_from(index).is_ok_and(|i| i < colors) {
            return Err(OctoError::new_err(format!(
                "change {}: index {index} is outside the palette of {colors} colors",
                first + n
            )));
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

/// Reads an RGBA image from a NumPy `uint8` array of shape `(h, w, 4)`.
fn rgba_image(image: &Bound<'_, PyAny>) -> PyResult<RgbaBuffer> {
    let array = IntArray::new(image, "image")?;
    let [height, width, 4] = array.shape[..] else {
        return Err(OctoError::new_err(format!(
            "image must have the shape (h, w, 4), not {:?}",
            array.shape
        )));
    };
    let bytes = if array.is_empty() {
        Vec::new()
    } else {
        array.to_u8_exact("image")?.readonly().as_slice()?.to_vec()
    };
    let size = |n: usize| {
        u32::try_from(n).map_err(|_| OctoError::new_err(format!("size {n} is too large")))
    };
    RgbaBuffer::from_bytes(size(width)?, size(height)?, bytes).map_err(octo_error)
}

/// Decodes a PNG of any color type into a NumPy `uint8` array of shape `(h, w, 4)`.
#[pyfunction]
pub fn decode_png<'py>(py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyArray3<u8>>> {
    let image = png::decode_rgba(data).map_err(octo_error)?;
    let shape = [image.height() as usize, image.width() as usize, 4];
    PyArray1::from_slice(py, image.as_bytes()).reshape(shape)
}
