//! Lint rules: orphan pixels and off-palette colors.

use numpy::PyArray2;
use pyo3::prelude::*;

use octobit_lint::Finding;

use crate::arrays;
use crate::canvas::PyCanvas;
use crate::palette::PyPalette;

/// Returns the positions of findings as a NumPy `uint32` array of `(x, y)` rows.
fn positions<'py>(py: Python<'py>, findings: &[Finding]) -> PyResult<Bound<'py, PyArray2<u32>>> {
    arrays::points_table(py, findings.iter().map(|f| (f.x, f.y)), findings.len())
}

/// Finds orphan pixels: pixels with no neighbour of their own palette index among the up to 8
/// pixels that share an edge or a corner with them. Returns a NumPy `uint32` array of `(x, y)`
/// rows in row order. Rule id: `ORPHAN_PIXEL`.
#[pyfunction]
pub fn orphan_pixels<'py>(
    py: Python<'py>,
    canvas: &PyCanvas,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    positions(py, &octobit_lint::orphan_pixels(&canvas.pixels))
}

/// Finds pixels of `image`, a NumPy `uint8` RGBA array of shape `(h, w, 4)`, whose exact
/// color is not in `palette`. A fully transparent pixel is on the palette when the palette
/// has any fully transparent color. Returns a NumPy `uint32` array of `(x, y)` rows in row
/// order. Rule id: `OFF_PALETTE`.
#[pyfunction]
pub fn off_palette<'py>(
    py: Python<'py>,
    image: &Bound<'_, PyAny>,
    palette: &PyPalette,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let image = arrays::rgba_image(image)?;
    positions(py, &octobit_lint::off_palette(&image, &palette.0))
}
