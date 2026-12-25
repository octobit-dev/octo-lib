//! The `Palette` class.

use numpy::{PyArray1, PyArray2, PyArrayMethods, PyUntypedArray};
use pyo3::prelude::*;

use octobit_core::{Palette, Rgba8, palette_file};

use crate::arrays::{self, IntArray};
use crate::errors::{Code, Int, error, octo_error};

/// An ordered list of 1 to 256 RGBA colors. Canvas pixels refer to colors by index.
#[pyclass(name = "Palette", module = "octobit", frozen, eq)]
#[derive(Clone, PartialEq)]
pub struct PyPalette(pub(crate) Palette);

#[pymethods]
impl PyPalette {
    /// Creates a palette from `(r, g, b)` or `(r, g, b, a)` tuples, or from a NumPy array of
    /// shape `(n, 3)` or `(n, 4)`. Colors without alpha are opaque.
    #[new]
    fn new(colors: &Bound<'_, PyAny>) -> PyResult<Self> {
        if !colors.is_instance_of::<PyUntypedArray>() {
            // A sequence of tuples may mix colors with and without alpha.
            let colors = colors
                .try_iter()?
                .map(|color| rgba(color?.extract()?))
                .collect::<PyResult<Vec<_>>>()?;
            return Palette::new(colors).map(Self).map_err(octo_error);
        }
        let array = IntArray::new(colors, "colors")?;
        if array.is_empty() {
            return Err(error(Code::InvalidPalette, "palette has no colors"));
        }
        let channels = match array.shape[..] {
            [_, channels @ (3 | 4)] => channels,
            _ => {
                return Err(error(
                    Code::InvalidArgument,
                    format!(
                        "colors must have the shape (n, 3) or (n, 4), not {:?}",
                        array.shape
                    ),
                ));
            }
        };
        let bytes = array.to_bytes(256, Code::InvalidArgument, "a color channel")?;
        let colors = bytes
            .chunks_exact(channels)
            .map(|c| Rgba8::new(c[0], c[1], c[2], c.get(3).copied().unwrap_or(255)))
            .collect();
        Palette::new(colors).map(Self).map_err(octo_error)
    }

    /// Returns the number of colors.
    fn __len__(&self) -> usize {
        self.0.colors().len()
    }

    /// Returns the colors as a new NumPy `uint8` array of shape `(n, 4)`.
    fn colors<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyArray2<u8>>> {
        let bytes: Vec<u8> = self
            .0
            .colors()
            .iter()
            .flat_map(|c| [c.r, c.g, c.b, c.a])
            .collect();
        PyArray1::from_vec(py, bytes).reshape([self.0.colors().len(), 4])
    }

    /// Returns the index of the first color equal to `color`, an `(r, g, b)` or
    /// `(r, g, b, a)` tuple, or `None` if the palette does not hold it.
    fn index_of(&self, color: Vec<Int>) -> PyResult<Option<u8>> {
        Ok(self.0.index_of(rgba(color)?))
    }

    /// Reads a palette file from its text and detects the format from the first non-empty
    /// line: `GIMP Palette` reads GPL, `JASC-PAL` reads PAL, anything else reads HEX.
    #[staticmethod]
    fn read(text: &str) -> PyResult<Self> {
        palette_file::read(text).map(Self).map_err(octo_error)
    }

    /// Reads a Lospec `.hex` file: one `RRGGBB` or `RRGGBBAA` color per line, `#` optional.
    #[staticmethod]
    fn read_hex(text: &str) -> PyResult<Self> {
        palette_file::read_hex(text).map(Self).map_err(octo_error)
    }

    /// Reads a GIMP `.gpl` file, with or without an alpha column. Color names are ignored.
    #[staticmethod]
    fn read_gpl(text: &str) -> PyResult<Self> {
        palette_file::read_gpl(text).map(Self).map_err(octo_error)
    }

    /// Reads a JASC `.pal` file, as written by Paint Shop Pro.
    #[staticmethod]
    fn read_pal(text: &str) -> PyResult<Self> {
        palette_file::read_pal(text).map(Self).map_err(octo_error)
    }

    /// Returns the palette as a Lospec `.hex` file: one lowercase `rrggbb` line per color,
    /// `rrggbbaa` for colors that are not fully opaque.
    fn to_hex(&self) -> String {
        palette_file::write_hex(&self.0)
    }

    /// Returns the palette as a GIMP `.gpl` file with `name` in its `Name:` line. A palette
    /// with a color that is not fully opaque gets an alpha column.
    fn to_gpl(&self, name: &str) -> String {
        palette_file::write_gpl(&self.0, name)
    }

    /// Returns the palette as a JASC `.pal` file with `\r\n` line endings. Raises `OctoError`
    /// for a color that is not fully opaque, because the format has no alpha.
    fn to_pal(&self) -> PyResult<String> {
        palette_file::write_pal(&self.0).map_err(octo_error)
    }

    fn __repr__(&self) -> String {
        let colors: Vec<String> = self
            .0
            .colors()
            .iter()
            .map(|c| format!("({}, {}, {}, {})", c.r, c.g, c.b, c.a))
            .collect();
        format!("Palette([{}])", colors.join(", "))
    }
}

/// Picks a palette of at most `colors` colors, 1 to 256, for `image`, a NumPy `uint8` RGBA
/// array of shape `(h, w, 4)`, with k-means in OKLab and no randomness. Colors are opaque and
/// sorted by lightness; if the image has pixels with alpha below 128, transparent black comes
/// first and takes one of the slots. An image with few colors gets exactly those. Counting the
/// colors needs up to 8 bytes of scratch memory per pixel.
#[pyfunction]
pub fn generate_palette(image: &Bound<'_, PyAny>, colors: Int) -> PyResult<PyPalette> {
    let Int(colors) = colors;
    let image = arrays::rgba_image(image, arrays::any_size)?;
    let colors = usize::try_from(colors).map_err(|_| {
        error(
            Code::InvalidArgument,
            format!("colors is {colors}, it must be from 1 to 256"),
        )
    })?;
    octobit_pixel::generate_palette(&image, colors)
        .map(PyPalette)
        .map_err(octo_error)
}

/// Reads a color from 3 or 4 channels. Without alpha the color is opaque.
fn rgba(channels: Vec<Int>) -> PyResult<Rgba8> {
    let channel = |Int(value): Int| {
        u8::try_from(value).map_err(|_| {
            error(
                Code::InvalidArgument,
                format!("a color channel holds {value}, outside the range 0 to 255"),
            )
        })
    };
    match channels[..] {
        [r, g, b] => Ok(Rgba8::opaque(channel(r)?, channel(g)?, channel(b)?)),
        [r, g, b, a] => Ok(Rgba8::new(
            channel(r)?,
            channel(g)?,
            channel(b)?,
            channel(a)?,
        )),
        _ => Err(error(
            Code::InvalidArgument,
            format!("a color has 3 or 4 channels, not {}", channels.len()),
        )),
    }
}
