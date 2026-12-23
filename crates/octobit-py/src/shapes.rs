//! Canvas masks and lines.

use numpy::PyArray2;
use pyo3::prelude::*;

use octobit_core::{Mask, Shape};

use crate::arrays;
use crate::canvas::coordinate;
use crate::errors::{Code, Int, error, octo_error};

/// Returns the bytes of `mask` as a NumPy `uint8` array of shape `(height, width)`.
fn mask_array<'py>(py: Python<'py>, mask: &Mask) -> PyResult<Bound<'py, PyArray2<u8>>> {
    let mut bytes = arrays::try_vec(mask.as_bytes().len())?;
    bytes.extend_from_slice(mask.as_bytes());
    arrays::table(py, bytes, mask.width() as usize)
}

/// Returns the usable pixels of a `width` x `height` canvas of `shape` as a NumPy `uint8`
/// array of shape `(height, width)`: 1 for usable, 0 for not. `shape` is `"full"`,
/// `"square"` (the largest centered square), `"circle"` (the circle inside that square) or
/// `"triangle"` (base along the bottom edge, apex at the middle of the top edge).
#[pyfunction]
pub fn mask<'py>(
    py: Python<'py>,
    width: Int,
    height: Int,
    shape: &str,
) -> PyResult<Bound<'py, PyArray2<u8>>> {
    let shape = match shape {
        "full" => Shape::Full,
        "square" => Shape::Square,
        "circle" => Shape::Circle,
        "triangle" => Shape::Triangle,
        other => {
            return Err(error(
                Code::InvalidArgument,
                format!(
                    "unknown shape {other:?}, expected \"full\", \"square\", \"circle\" or \"triangle\""
                ),
            ));
        }
    };
    let mask = Mask::new(
        coordinate(width, "width")?,
        coordinate(height, "height")?,
        shape,
    )
    .map_err(octo_error)?;
    mask_array(py, &mask)
}

/// Returns the usable pixels of `image`, a NumPy `uint8` RGBA array of shape `(h, w, 4)`, as
/// a `uint8` array of shape `(h, w)`: 1 where alpha is 128 or more, 0 elsewhere.
#[pyfunction]
pub fn mask_from_alpha<'py>(
    py: Python<'py>,
    image: &Bound<'_, PyAny>,
) -> PyResult<Bound<'py, PyArray2<u8>>> {
    let image = arrays::rgba_image(image)?;
    let mask = Mask::from_alpha(&image).map_err(octo_error)?;
    mask_array(py, &mask)
}

/// Returns the pixels of a straight line from (`x0`, `y0`) to (`x1`, `y1`), both included,
/// as a NumPy `int32` array of `(x, y)` rows in drawing order. The line is Bresenham's:
/// `max(|dx|, |dy|) + 1` pixels, each touching the next at an edge or a corner. Points may be
/// negative, for a line that starts or ends off the canvas.
#[pyfunction]
pub fn line<'py>(
    py: Python<'py>,
    x0: Int,
    y0: Int,
    x1: Int,
    y1: Int,
) -> PyResult<Bound<'py, PyArray2<i32>>> {
    let from = (signed(x0, "x0")?, signed(y0, "y0")?);
    let to = (signed(x1, "x1")?, signed(y1, "y1")?);
    let pixels = octobit_core::line(from, to);
    let count = pixels.size_hint().0;
    if count > MAX_LINE {
        return Err(error(
            Code::OutOfMemory,
            format!("a line of {count} pixels is longer than the limit of {MAX_LINE}"),
        ));
    }
    let mut words = arrays::try_vec(count.saturating_mul(2))?;
    words.extend(pixels.flat_map(|(x, y)| [x, y]));
    arrays::table(py, words, 2)
}

/// Converts a point coordinate of `line` to `i32`.
fn signed(Int(value): Int, what: &str) -> PyResult<i32> {
    i32::try_from(value).map_err(|_| {
        error(
            Code::InvalidArgument,
            format!("{what} is {value}, outside the range -2^31 to 2^31-1"),
        )
    })
}

/// The longest line `line` returns: 64 Mi pixels, the largest image the engine reads from
/// PNG. Without a limit, a line between far apart coordinates would ask for up to 32 GB.
const MAX_LINE: usize = 1 << 26;
