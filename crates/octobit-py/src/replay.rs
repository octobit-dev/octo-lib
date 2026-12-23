//! Replay of pixel changes onto a canvas, in chunks.

use numpy::{PyArray2, PyArrayMethods, PyUntypedArrayMethods};
use pyo3::prelude::*;

use octobit_core::{IndexedBuffer, Palette};

use crate::arrays;
use crate::canvas::{PyCanvas, apply_rows};
use crate::errors::{Code, Int, error};

/// An iterator that applies pixel changes to a copy of a canvas, `every` changes at a time,
/// and yields `(applied, pixels)` after each chunk: the number of changes applied so far and
/// a copy of the pixels. Create it with `octobit.replay`.
#[pyclass(module = "octobit")]
pub struct Replay {
    pixels: IndexedBuffer,
    palette: Palette,
    /// `(x, y, index)` rows, C-contiguous.
    changes: Py<PyArray2<i64>>,
    every: usize,
    applied: usize,
}

#[pymethods]
impl Replay {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Applies the next chunk. Raises `OctoError` if a change in it is invalid; the chunk is
    /// then not applied.
    fn __next__<'py>(
        &mut self,
        py: Python<'py>,
    ) -> PyResult<Option<(usize, Bound<'py, PyArray2<u8>>)>> {
        let changes = self.changes.bind(py).readonly();
        let total = changes.shape()[0];
        if self.applied >= total {
            return Ok(None);
        }
        let end = total.min(self.applied.saturating_add(self.every));
        let rows = changes
            .as_slice()?
            .get(self.applied * 3..end * 3)
            .unwrap_or_default();
        apply_rows(&mut self.pixels, &self.palette, rows, self.applied)?;
        self.applied = end;
        Ok(Some((end, arrays::pixels(py, &self.pixels)?)))
    }
}

/// Applies `changes`, `(x, y, index)` rows as a NumPy integer array of shape `(n, 3)`, to a
/// copy of `canvas`, `every` rows at a time. Returns an iterator of `(applied, pixels)`.
/// `canvas` stays unchanged.
#[pyfunction]
pub fn replay(canvas: &PyCanvas, changes: &Bound<'_, PyAny>, every: Int) -> PyResult<Replay> {
    let Int(every) = every;
    let every = usize::try_from(every)
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| {
            error(
                Code::InvalidArgument,
                format!("every must be at least 1, not {every}"),
            )
        })?;
    let changes = arrays::changes(changes)?;
    // A private copy: an int64 array passes through `arrays::changes` unchanged, and the
    // caller could change it between chunks.
    let owned = changes
        .readonly()
        .as_array()
        .as_standard_layout()
        .into_owned();
    let changes = PyArray2::from_owned_array(changes.py(), owned);
    Ok(Replay {
        pixels: canvas.pixels.clone(),
        palette: canvas.palette.clone(),
        changes: changes.unbind(),
        every,
        applied: 0,
    })
}
