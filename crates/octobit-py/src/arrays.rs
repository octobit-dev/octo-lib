//! Reading NumPy arrays and nested sequences, and writing NumPy arrays.

use numpy::{PyArray1, PyArray2, PyArrayDyn, PyArrayMethods};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;

use octobit_core::IndexedBuffer;

use crate::OctoError;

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
        let array = numpy.call_method1("asarray", (value,)).map_err(|error| {
            if error.is_instance_of::<PyValueError>(value.py()) {
                OctoError::new_err(format!("{what} is not a regular array: {error}"))
            } else {
                error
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
    /// `limit` at most 256.
    pub(crate) fn to_bytes(&self, limit: u16, what: &str) -> PyResult<Vec<u8>> {
        if self.is_u8()? {
            let array = self.contiguous("uint8")?.cast_into::<PyArrayDyn<u8>>()?;
            let bytes = array.readonly().as_slice()?.to_vec();
            if let Some(&value) = bytes.iter().find(|&&v| u16::from(v) >= limit) {
                return Err(out_of_range(what, i64::from(value), limit));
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
                    .ok_or_else(|| out_of_range(what, value, limit))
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

fn out_of_range(what: &str, value: i64, limit: u16) -> PyErr {
    OctoError::new_err(format!(
        "{what} holds {value}, outside the range 0 to {}",
        limit - 1
    ))
}

/// Reads rows of integer pixel changes `(x, y, index)` as a C-contiguous `int64` array of
/// shape `(n, 3)`.
pub(crate) fn changes<'py>(value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyArray2<i64>>> {
    let array = IntArray::new(value, "changes")?;
    let py = value.py();
    if array.is_empty() {
        return Ok(PyArray2::zeros(py, [0, 3], false));
    }
    if array.shape.len() != 2 || array.shape[1] != 3 {
        return Err(OctoError::new_err(format!(
            "changes must have the shape (n, 3), not {:?}",
            array.shape
        )));
    }
    Ok(array.to_i64()?.cast_into::<PyArray2<i64>>()?)
}

/// Returns a copy of the pixels of `buffer` as a NumPy array of shape `(height, width)`.
pub(crate) fn pixels<'py>(
    py: Python<'py>,
    buffer: &IndexedBuffer,
) -> PyResult<Bound<'py, PyArray2<u8>>> {
    let shape = [buffer.height() as usize, buffer.width() as usize];
    PyArray1::from_slice(py, buffer.pixels()).reshape(shape)
}
