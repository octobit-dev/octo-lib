//! Python bindings of octo-lib, built with maturin into the PyPI package `octobit`.
//!
//! The module holds the classes `Palette` and `Canvas` and the function `replay`, which
//! applies a stream of pixel changes in chunks and returns a snapshot after each chunk. Pixels
//! cross the boundary as NumPy arrays, so no Python code runs per pixel.
//!
//! Errors: every invalid value (size, palette, coordinate, index, PNG data) raises
//! `octobit.OctoError`, a subclass of `ValueError`. Arguments of the wrong type, such as a
//! float array where integers are needed, raise `TypeError`.
//!
//! PyO3 does not build for WebAssembly, so the crate is empty on `wasm32` targets. The tests
//! are in Python, in `tests/`, and run with pytest after `maturin develop`.

#![cfg(not(target_family = "wasm"))]
#![deny(missing_docs)]

mod arrays;
mod canvas;
mod palette;
mod replay;

use pyo3::exceptions::PyValueError;

pyo3::create_exception!(
    octobit,
    OctoError,
    PyValueError,
    "An invalid size, palette, coordinate, palette index or PNG file."
);

/// Turns any error of the engine into an [`OctoError`] with its message.
fn octo_error(error: impl std::fmt::Display) -> pyo3::PyErr {
    OctoError::new_err(error.to_string())
}

/// Deterministic pixel art engine: palettes, indexed canvases and replay of pixel changes.
#[pyo3::pymodule]
mod octobit {
    #[pymodule_export]
    use super::OctoError;
    #[pymodule_export]
    use super::canvas::{PyCanvas, decode_png};
    #[pymodule_export]
    use super::palette::PyPalette;
    #[pymodule_export]
    use super::replay::{Replay, replay};
}
