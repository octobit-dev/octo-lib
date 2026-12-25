//! The `Template` class.

use numpy::PyArray2;
use pyo3::prelude::*;

use octobit_core::{IndexedBuffer, Template};

use crate::arrays;
use crate::canvas::{PyCanvas, coordinate, copy_pixels};
use crate::errors::{Code, Int, error, octo_error};

/// An image of palette indices placed on a canvas at (`x`, `y`), to compare canvases with.
/// The image uses the canvas palette. Pixels with the `skip` index do not count; parts past
/// the right or bottom edge of the canvas are clipped.
#[pyclass(name = "Template", module = "octobit", frozen)]
pub struct PyTemplate {
    image: IndexedBuffer,
    x: u32,
    y: u32,
    skip: Option<u8>,
}

#[pymethods]
impl PyTemplate {
    /// Places `image` with its top left corner at (`x`, `y`). `image` is a `Canvas` or a 2D
    /// integer array of at most 64 Mi palette indices of shape `(height, width)`, each from 0 to
    /// 255.
    #[new]
    #[pyo3(signature = (image, x, y, skip = None))]
    fn new(image: &Bound<'_, PyAny>, x: Int, y: Int, skip: Option<Int>) -> PyResult<Self> {
        let image = match image.cast::<PyCanvas>() {
            Ok(canvas) => copy_pixels(&canvas.try_borrow()?.pixels)?,
            Err(_) => arrays::indexed(image, 256, Code::InvalidArgument, "image")?,
        };
        let skip = skip
            .map(|Int(index)| {
                u8::try_from(index).map_err(|_| {
                    error(
                        Code::InvalidArgument,
                        format!("skip is {index}, outside the range 0 to 255"),
                    )
                })
            })
            .transpose()?;
        Ok(Self {
            image,
            x: coordinate(x, "x")?,
            y: coordinate(y, "y")?,
            skip,
        })
    }

    /// Column of the top left corner on the canvas.
    #[getter]
    fn x(&self) -> u32 {
        self.x
    }

    /// Row of the top left corner on the canvas.
    #[getter]
    fn y(&self) -> u32 {
        self.y
    }

    /// The palette index that does not count, or `None`.
    #[getter]
    fn skip(&self) -> Option<u8> {
        self.skip
    }

    /// Compares the template with `canvas`. Returns `(matched, total, remaining)`: the
    /// template pixels the canvas already matches, the template pixels that count (not
    /// skipped, inside the canvas), and a NumPy `uint32` array of `(x, y, index)` rows in row
    /// order for the pixels that still differ. `canvas.apply(remaining)` completes the
    /// template.
    fn progress<'py>(
        &self,
        py: Python<'py>,
        canvas: &PyCanvas,
    ) -> PyResult<(usize, usize, Bound<'py, PyArray2<u32>>)> {
        let progress = self
            .template()
            .progress(&canvas.pixels)
            .map_err(octo_error)?;
        let remaining = arrays::changes_table(py, &progress.remaining)?;
        Ok((progress.matched, progress.total, remaining))
    }

    /// Returns the template pixels that matched in `before` and differ in `after`, two
    /// canvases of the same size, as a NumPy `uint32` array of `(x, y, index)` rows in row
    /// order. `after.apply(damage)` repairs them.
    fn damage<'py>(
        &self,
        py: Python<'py>,
        before: &PyCanvas,
        after: &PyCanvas,
    ) -> PyResult<Bound<'py, PyArray2<u32>>> {
        let changes = self
            .template()
            .damage(&before.pixels, &after.pixels)
            .map_err(octo_error)?;
        arrays::changes_table(py, &changes)
    }

    fn __repr__(&self) -> String {
        let skip = self.skip.map_or("None".to_owned(), |s| s.to_string());
        format!(
            "Template(width={}, height={}, x={}, y={}, skip={skip})",
            self.image.width(),
            self.image.height(),
            self.x,
            self.y
        )
    }
}

impl PyTemplate {
    fn template(&self) -> Template<'_> {
        let template = Template::new(&self.image, self.x, self.y);
        match self.skip {
            Some(index) => template.skip(index),
            None => template,
        }
    }
}
