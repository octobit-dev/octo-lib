//! Reading NumPy arrays and nested sequences, and writing NumPy arrays.

use numpy::{PyArray1, PyArray2, PyArrayDyn, PyArrayMethods};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyMemoryView};

use octobit_core::{IndexedBuffer, PixelChange, RgbaBuffer};

use crate::errors::{Code, error, octo_error};

/// An integer array: the input as given if it already is a NumPy array, or converted.
pub(crate) struct IntArray<'py> {
    array: Bound<'py, PyAny>,
    /// The size of every dimension.
    pub(crate) shape: Vec<usize>,
}

impl<'py> IntArray<'py> {
    /// Reads `value` as a NumPy array of any integer type. An empty input is accepted with any
    /// dtype, because `numpy.asarray([])` is a float array.
    pub(crate) fn new(value: &Bound<'py, PyAny>, what: &str) -> PyResult<Self> {
        let numpy = value.py().import("numpy")?;
        let array = numpy.call_method1("asarray", (value,)).map_err(|cause| {
            if cause.is_instance_of::<PyValueError>(value.py()) {
                error(
                    Code::InvalidArgument,
                    format!("{what} is not a regular array: {cause}"),
                )
            } else {
                cause
            }
        })?;
        let shape: Vec<usize> = array.getattr("shape")?.extract()?;
        let kind: String = array.getattr("dtype")?.getattr("kind")?.extract()?;
        if shape.iter().product::<usize>() != 0 && kind != "i" && kind != "u" {
            let dtype = array.getattr("dtype")?.str()?;
            return Err(PyTypeError::new_err(format!(
                "{what} must hold integers, not {dtype}"
            )));
        }
        Ok(Self { array, shape })
    }

    /// Returns `true` if the array has no elements.
    pub(crate) fn is_empty(&self) -> bool {
        self.shape.iter().product::<usize>() == 0
    }

    /// Returns `true` if the array holds `uint8` values.
    fn is_u8(&self) -> PyResult<bool> {
        let dtype = self.array.getattr("dtype")?;
        let kind: String = dtype.getattr("kind")?.extract()?;
        let size: usize = dtype.getattr("itemsize")?.extract()?;
        Ok(kind == "u" && size == 1)
    }

    /// Converts the array to a C-contiguous `int64` array. Copies only if needed.
    pub(crate) fn to_i64(&self) -> PyResult<Bound<'py, PyArrayDyn<i64>>> {
        self.contiguous("int64")?
            .cast_into::<PyArrayDyn<i64>>()
            .map_err(PyErr::from)
    }

    /// Returns the values as bytes, row by row. Every value must be in `0..limit`, with
    /// `limit` at most 256; a value outside raises `OctoError` with `code`.
    pub(crate) fn to_bytes(&self, limit: u16, code: Code, what: &str) -> PyResult<Vec<u8>> {
        if self.is_u8()? {
            let array = self.contiguous("uint8")?.cast_into::<PyArrayDyn<u8>>()?;
            let bytes = array.readonly().as_slice()?.to_vec();
            if let Some(&value) = bytes.iter().find(|&&v| u16::from(v) >= limit) {
                return Err(out_of_range(code, what, i64::from(value), limit));
            }
            return Ok(bytes);
        }
        let array = self.to_i64()?;
        let values = array.readonly();
        values
            .as_slice()?
            .iter()
            .map(|&value| {
                u8::try_from(value)
                    .ok()
                    .filter(|&v| u16::from(v) < limit)
                    .ok_or_else(|| out_of_range(code, what, value, limit))
            })
            .collect()
    }

    /// Returns the array as a C-contiguous `uint8` array.
    ///
    /// # Errors
    ///
    /// Raises `TypeError` if the array does not hold `uint8` values.
    pub(crate) fn to_u8_exact(&self, what: &str) -> PyResult<Bound<'py, PyArrayDyn<u8>>> {
        if !self.is_u8()? {
            let dtype = self.array.getattr("dtype")?.str()?;
            return Err(PyTypeError::new_err(format!(
                "{what} must be a uint8 array, not {dtype}"
            )));
        }
        Ok(self.contiguous("uint8")?.cast_into::<PyArrayDyn<u8>>()?)
    }

    fn contiguous(&self, dtype: &str) -> PyResult<Bound<'py, PyAny>> {
        let py = self.array.py();
        let kwargs = PyDict::new(py);
        kwargs.set_item("dtype", dtype)?;
        py.import("numpy")?
            .call_method("ascontiguousarray", (&self.array,), Some(&kwargs))
    }
}

fn out_of_range(code: Code, what: &str, value: i64, limit: u16) -> PyErr {
    error(
        code,
        format!("{what} holds {value}, outside the range 0 to {}", limit - 1),
    )
}

/// Reads rows of integer pixel changes `(x, y, index)` as a C-contiguous `int64` array of
/// shape `(n, 3)`.
pub(crate) fn changes<'py>(value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyArray2<i64>>> {
    rows(value, 3, "changes")
}

/// Reads rows of `columns` integers as a C-contiguous `int64` array of shape `(n, columns)`.
/// An empty input of any shape gives no rows.
pub(crate) fn rows<'py>(
    value: &Bound<'py, PyAny>,
    columns: usize,
    what: &str,
) -> PyResult<Bound<'py, PyArray2<i64>>> {
    let array = IntArray::new(value, what)?;
    let py = value.py();
    if array.is_empty() {
        return Ok(PyArray2::zeros(py, [0, columns], false));
    }
    if array.shape.len() != 2 || array.shape[1] != columns {
        return Err(error(
            Code::InvalidArgument,
            format!(
                "{what} must have the shape (n, {columns}), not {:?}",
                array.shape
            ),
        ));
    }
    Ok(array.to_i64()?.cast_into::<PyArray2<i64>>()?)
}

/// Reads a 1D array of integers. An empty input of any shape gives no values.
pub(crate) fn values(value: &Bound<'_, PyAny>, what: &str) -> PyResult<Vec<i64>> {
    let array = IntArray::new(value, what)?;
    if array.is_empty() {
        return Ok(Vec::new());
    }
    if array.shape.len() != 1 {
        return Err(error(
            Code::InvalidArgument,
            format!("{what} must have the shape (n,), not {:?}", array.shape),
        ));
    }
    Ok(array.to_i64()?.readonly().as_slice()?.to_vec())
}

/// Returns a copy of the pixels of `buffer` as a NumPy array of shape `(height, width)`.
pub(crate) fn pixels<'py>(
    py: Python<'py>,
    buffer: &IndexedBuffer,
) -> PyResult<Bound<'py, PyArray2<u8>>> {
    let shape = [buffer.height() as usize, buffer.width() as usize];
    PyArray1::from_slice(py, buffer.pixels()).reshape(shape)
}

/// Converts a size from a NumPy shape to `u32`.
fn size(n: usize) -> PyResult<u32> {
    u32::try_from(n).map_err(|_| error(Code::InvalidArgument, format!("size {n} is too large")))
}

/// Reads a 2D integer array of shape `(height, width)` as an indexed buffer. Every value
/// must be in `0..limit`, or `OctoError` with `code` is raised.
pub(crate) fn indexed(
    value: &Bound<'_, PyAny>,
    limit: u16,
    code: Code,
    what: &str,
) -> PyResult<IndexedBuffer> {
    let (width, height, bytes) = indices(value, limit, code, what)?;
    IndexedBuffer::from_pixels(width, height, bytes).map_err(octo_error)
}

/// Reads a 2D integer array of shape `(height, width)` as `(width, height, bytes)`, row by
/// row. Every value must be in `0..limit`, or `OctoError` with `code` is raised. Either size
/// may be 0.
pub(crate) fn indices(
    value: &Bound<'_, PyAny>,
    limit: u16,
    code: Code,
    what: &str,
) -> PyResult<(u32, u32, Vec<u8>)> {
    let array = IntArray::new(value, what)?;
    let [height, width] = array.shape[..] else {
        return Err(error(
            Code::InvalidArgument,
            format!("{what} must have 2 dimensions, not {}", array.shape.len()),
        ));
    };
    let bytes = if array.is_empty() {
        Vec::new()
    } else {
        array.to_bytes(limit, code, what)?
    };
    Ok((size(width)?, size(height)?, bytes))
}

/// Views a C-contiguous buffer of bytes, such as `bytes`, `bytearray` or `memoryview`, as a
/// NumPy `uint8` array without copying it. The array keeps the buffer exported, so a
/// `bytearray` cannot be resized while it lives.
///
/// # Errors
///
/// Raises `TypeError` if `value` is not a buffer, is not C-contiguous or has items of more
/// than one byte.
pub(crate) fn byte_buffer<'py>(
    value: &Bound<'py, PyAny>,
    what: &str,
) -> PyResult<Bound<'py, PyArray1<u8>>> {
    let view = PyMemoryView::from(value)?;
    let contiguous: bool = view.getattr("c_contiguous")?.extract()?;
    let item: usize = view.getattr("itemsize")?.extract()?;
    if !contiguous || item != 1 {
        return Err(PyTypeError::new_err(format!(
            "{what} must be a C-contiguous buffer of bytes"
        )));
    }
    let kwargs = PyDict::new(value.py());
    kwargs.set_item("dtype", "uint8")?;
    Ok(value
        .py()
        .import("numpy")?
        .call_method("frombuffer", (view,), Some(&kwargs))?
        .cast_into::<PyArray1<u8>>()?)
}

/// Reads an RGBA image from a NumPy `uint8` array of shape `(h, w, 4)`.
pub(crate) fn rgba_image(image: &Bound<'_, PyAny>) -> PyResult<RgbaBuffer> {
    let (width, height, array) = rgba(image)?;
    let bytes = match array {
        Some(array) => array.readonly().as_slice()?.to_vec(),
        None => Vec::new(),
    };
    RgbaBuffer::from_bytes(width, height, bytes).map_err(octo_error)
}

/// The width, the height and, unless it is empty, the C-contiguous `uint8` array of an RGBA
/// image.
pub(crate) type Rgba<'py> = (u32, u32, Option<Bound<'py, PyArrayDyn<u8>>>);

/// Reads a NumPy `uint8` array of shape `(h, w, 4)` without copying it if it is already
/// C-contiguous. Either size may be 0.
pub(crate) fn rgba<'py>(image: &Bound<'py, PyAny>) -> PyResult<Rgba<'py>> {
    let array = IntArray::new(image, "image")?;
    let [height, width, 4] = array.shape[..] else {
        return Err(error(
            Code::InvalidArgument,
            format!("image must have the shape (h, w, 4), not {:?}", array.shape),
        ));
    };
    let bytes = if array.is_empty() {
        None
    } else {
        Some(array.to_u8_exact("image")?)
    };
    Ok((size(width)?, size(height)?, bytes))
}

/// Creates an empty vector with room for `capacity` values. Raises `OctoError` instead of
/// aborting when they do not fit in memory.
pub(crate) fn try_vec<T>(capacity: usize) -> PyResult<Vec<T>> {
    let mut values = Vec::new();
    values.try_reserve_exact(capacity).map_err(|_| {
        error(
            Code::OutOfMemory,
            format!("{capacity} values do not fit in memory"),
        )
    })?;
    Ok(values)
}

/// Turns `values` into a NumPy array of shape `(values.len() / columns, columns)` without
/// copying them.
pub(crate) fn table<'py, T: numpy::Element>(
    py: Python<'py>,
    values: Vec<T>,
    columns: usize,
) -> PyResult<Bound<'py, PyArray2<T>>> {
    let rows = values.len() / columns;
    PyArray1::from_vec(py, values).reshape([rows, columns])
}

/// Returns pixel changes as a NumPy `uint32` array of `(x, y, index)` rows.
pub(crate) fn changes_table<'py>(
    py: Python<'py>,
    changes: &[PixelChange],
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let mut words = try_vec(changes.len().saturating_mul(3))?;
    words.extend(changes.iter().flat_map(|c| [c.x, c.y, u32::from(c.index)]));
    table(py, words, 3)
}

/// Returns `count` points as a NumPy `uint32` array of `(x, y)` rows.
pub(crate) fn points_table<'py>(
    py: Python<'py>,
    points: impl Iterator<Item = (u32, u32)>,
    count: usize,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let mut words = try_vec(count.saturating_mul(2))?;
    words.extend(points.flat_map(|(x, y)| [x, y]));
    table(py, words, 2)
}
