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
//! - `orphan_pixels`, `double_pixels`, `off_palette`, `semi_transparent_pixels`,
//!   `unused_colors` and `near_duplicate_colors` are the lint rules of `octobit_lint`, and
//!   constants such as `ORPHAN_PIXEL` hold their stable rule ids. Pixel rules return `(x, y)`
//!   rows. Each rule has a fix named `fix_` plus the rule name, which takes the findings and
//!   returns `(x, y, index)` rows for `Canvas.apply`, `(x, y, r, g, b, a)` rows for an RGBA
//!   image, or a new palette and a remap table of 256 indices.
//! - `generate_palette` picks a palette for an RGBA image, and `Canvas.outline` draws an
//!   outline (`octobit_pixel`).
//! - `mask` and `mask_from_alpha` return the usable pixels of a canvas shape as an array of
//!   0 and 1 (`octobit_core::Mask`).
//! - `Template` compares canvases with a placed image and returns the remaining and damaged
//!   pixels as `(x, y, index)` rows that `Canvas.apply` accepts (`octobit_core::Template`).
//!   `Canvas.diff_rect` lists the changes inside one rectangle.
//! - `Palette.read` and `Palette.to_hex`, `to_gpl` and `to_pal` read and write palette files
//!   as text (`octobit_core::palette_file`).
//! - `Canvas.upscale` and `Canvas.scale2x` enlarge a canvas (`octobit_pixel`).
//! - `line` returns the pixels of a straight line as `(x, y)` rows (`octobit_core::line`).
//! - `Document` wraps `octobit_core::Document`: layers, frames, a palette, pixel writes and
//!   undo. Edits return `Change` values; `layers`, `layer` and `cel` return `Layer` and
//!   `Cel` values. `read_octo` and `write_octo` read and write `.octo` files
//!   (`octobit_core::octo`), with what a file keeps next to the document in `OctoInfo`.
//!
//! Arrays of rows are `uint32`, except the `int32` points of `line`, which may be negative.
//! They have one row per item, so an empty result has the shape `(0, columns)`.
//!
//! Errors: every invalid value (size, palette, coordinate, index, layer, frame, PNG data,
//! `.octo` file) raises `octobit.OctoError`, a subclass of `ValueError`, whose `code` is the
//! stable code of the npm package, such as `unknown-layer`. An integer argument outside `i64`
//! raises it too, with the code `invalid-argument`. Arguments of the wrong type, such as a
//! float array where integers are needed, raise `TypeError`. A canvas, a mask or a line of more
//! than 64 Mi pixels is `out-of-memory`; `arrays::check_size` checks them all.
//!
//! PyO3 does not build for WebAssembly, so the crate is empty on `wasm32` targets. The tests
//! are in Python, in `tests/`, and run with pytest after `maturin develop`.

#![cfg(not(target_family = "wasm"))]
#![deny(missing_docs)]

mod arrays;
mod canvas;
mod document;
mod errors;
mod lint;
mod palette;
mod replay;
mod shapes;
mod template;

/// Deterministic pixel art engine: palettes, indexed canvases, replay of pixel changes,
/// regions, lint rules and fixes, masks, templates, palette files, layered documents with
/// undo and `.octo` files.
// `Document` counts its readers and waits for them under the GIL, so the module keeps it.
#[pyo3::pymodule(gil_used = true)]
mod octobit {
    #[pymodule_export]
    use super::canvas::{PyCanvas, decode_png};
    #[pymodule_export]
    use super::document::{
        PyCel, PyChange, PyDocument, PyLayer, PyOctoInfo, read_octo, write_octo,
    };
    #[pymodule_export]
    use super::errors::OctoError;
    #[pymodule_export]
    use super::lint::{
        double_pixels, fix_double_pixels, fix_near_duplicate_colors, fix_off_palette,
        fix_orphan_pixels, fix_semi_transparent_pixels, fix_unused_colors, near_duplicate_colors,
        off_palette, orphan_pixels, semi_transparent_pixels, unused_colors,
    };
    #[pymodule_export]
    use super::palette::{PyPalette, generate_palette};
    #[pymodule_export]
    use super::replay::{Replay, replay};
    #[pymodule_export]
    use super::shapes::{line, mask, mask_from_alpha};
    #[pymodule_export]
    use super::template::PyTemplate;

    use octobit_lint::Rule;
    use pyo3::prelude::*;

    /// Adds the stable ids of the lint rules as constants such as `ORPHAN_PIXEL`, the
    /// default threshold of `near_duplicate_colors` as `NEAR_DUPLICATE_DISTANCE`, and
    /// `OctoError.code`, `None` for an `OctoError` raised from Python code.
    #[pymodule_init]
    fn init(module: &Bound<'_, PyModule>) -> PyResult<()> {
        use pyo3::PyTypeInfo;
        super::errors::OctoError::type_object(module.py()).setattr("code", module.py().None())?;
        for (name, rule) in [
            ("ORPHAN_PIXEL", Rule::OrphanPixel),
            ("OFF_PALETTE", Rule::OffPalette),
            ("DOUBLE_PIXEL", Rule::DoublePixel),
            ("UNUSED_COLOR", Rule::UnusedColor),
            ("NEAR_DUPLICATE_COLOR", Rule::NearDuplicateColor),
            ("SEMI_TRANSPARENT_PIXEL", Rule::SemiTransparentPixel),
        ] {
            module.add(name, rule.id())?;
        }
        module.add("NEAR_DUPLICATE_DISTANCE", super::lint::default_threshold())
    }
}
