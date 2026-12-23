//! The `Palette` class.

use numpy::{PyArray1, PyArray2, PyArrayMethods, PyUntypedArray};
use pyo3::prelude::*;

use octobit_core::{Palette, Rgba8};

use crate::arrays::IntArray;
use crate::{OctoError, octo_error};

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
            return Err(OctoError::new_err("palette has no colors"));
        }
        let channels = match array.shape[..] {
            [_, channels @ (3 | 4)] => channels,
            _ => {
                return Err(OctoError::new_err(format!(
                    "colors must have the shape (n, 3) or (n, 4), not {:?}",
                    array.shape
                )));
            }
        };
        let bytes = array.to_bytes(256, "a color channel")?;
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
    fn index_of(&self, color: Vec<i64>) -> PyResult<Option<u8>> {
        Ok(self.0.index_of(rgba(color)?))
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

/// Reads a color from 3 or 4 channels. Without alpha the color is opaque.
fn rgba(channels: Vec<i64>) -> PyResult<Rgba8> {
    let channel = |value: i64| {
        u8::try_from(value).map_err(|_| {
            OctoError::new_err(format!(
                "a color channel holds {value}, outside the range 0 to 255"
            ))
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
        _ => Err(OctoError::new_err(format!(
            "a color has 3 or 4 channels, not {}",
            channels.len()
        ))),
    }
}
