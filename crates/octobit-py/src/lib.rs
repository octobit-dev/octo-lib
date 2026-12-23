//! Python bindings of octo-lib, built with maturin into the PyPI package `octobit`.
//!
//! The module holds the classes `Palette` and `Canvas` and the function `replay`, which
//! applies a stream of pixel changes in chunks and returns a snapshot after each chunk. Pixels
//! cross the boundary as NumPy arrays, so no Python code runs per pixel.
//!
//! The rest of the module wraps the other engine crates the same way:
//!
//! - `Canvas.regions` labels connected areas of one palette index and returns a label image
//!   and a table of the regions (`octobit_core::Regions`).
//! - `orphan_pixels` and `off_palette` are the lint rules of `octobit_lint`; they return
//!   `(x, y)` rows, and `ORPHAN_PIXEL` and `OFF_PALETTE` hold their stable rule ids.
//! - `mask` and `mask_from_alpha` return the usable pixels of a canvas shape as an array of
//!   0 and 1 (`octobit_core::Mask`).
//! - `Template` compares canvases with a placed image and returns the remaining and damaged
//!   pixels as `(x, y, index)` rows that `Canvas.apply` accepts (`octobit_core::Template`).
//!   `Canvas.diff_rect` lists the changes inside one rectangle.
//! - `Palette.read` and `Palette.to_hex`, `to_gpl` and `to_pal` read and write palette files
//!   as text (`octobit_core::palette_file`).
//! - `Canvas.upscale` and `Canvas.scale2x` enlarge a canvas (`octobit_pixel`).
//! - `line` returns the pixels of a straight line as `(x, y)` rows (`octobit_core::line`).
//!
//! Arrays of rows are `uint32` and have one row per item, so an empty result has the shape
//! `(0, columns)`.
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
mod lint;
mod palette;
mod replay;
mod shapes;
mod template;

use pyo3::exceptions::PyValueError;

pyo3::create_exception!(
    octobit,
    OctoError,
    PyValueError,
    "An invalid size, palette, coordinate, palette index, PNG or palette file."
);

/// Turns any error of the engine into an [`OctoError`] with its message.
fn octo_error(error: impl std::fmt::Display) -> pyo3::PyErr {
    OctoError::new_err(error.to_string())
}

/// Deterministic pixel art engine: palettes, indexed canvases, replay of pixel changes,
/// regions, lint rules, masks, templates and palette files.
#[pyo3::pymodule]
mod octobit {
    #[pymodule_export]
    use super::OctoError;
    #[pymodule_export]
    use super::canvas::{PyCanvas, decode_png};
    #[pymodule_export]
    use super::lint::{off_palette, orphan_pixels};
    #[pymodule_export]
    use super::palette::PyPalette;
    #[pymodule_export]
    use super::replay::{Replay, replay};
    #[pymodule_export]
    use super::shapes::{line, mask, mask_from_alpha};
    #[pymodule_export]
    use super::template::PyTemplate;

    use octobit_lint::Rule;
    use pyo3::prelude::*;

    /// Adds the stable ids of the lint rules as the constants `ORPHAN_PIXEL` and
    /// `OFF_PALETTE`.
    #[pymodule_init]
    fn init(module: &Bound<'_, PyModule>) -> PyResult<()> {
        module.add("ORPHAN_PIXEL", Rule::OrphanPixel.id())?;
        module.add("OFF_PALETTE", Rule::OffPalette.id())
    }
}
