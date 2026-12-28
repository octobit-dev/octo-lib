//! Lint rules and their fixes.

use numpy::{PyArray1, PyArray2, PyArrayMethods};
use pyo3::prelude::*;

use octobit_core::Palette;
use octobit_lint::{Finding, PaletteFinding, PaletteFix, RgbaChange, Rule};

use crate::arrays;
use crate::canvas::{PyCanvas, palette_index};
use crate::errors::{Code, error, octo_error};
use crate::palette::PyPalette;

/// The new palette and the remap table that a palette fix returns.
type PaletteFixArrays<'py> = (PyPalette, Bound<'py, PyArray1<u8>>);

/// Returns the positions of findings as a NumPy `uint32` array of `(x, y)` rows.
fn positions<'py>(py: Python<'py>, findings: &[Finding]) -> PyResult<Bound<'py, PyArray2<u32>>> {
    arrays::points_table(py, findings.iter().map(|f| (f.x, f.y)), findings.len())
}

/// Reads `(x, y)` rows as findings of `rule`. Every row must lie inside an image of
/// `width` x `height`.
fn pixel_findings(
    value: &Bound<'_, PyAny>,
    rule: Rule,
    width: u32,
    height: u32,
) -> PyResult<Vec<Finding>> {
    let rows = arrays::rows(value, 2, "findings")?;
    let rows = rows.readonly();
    let (pairs, _) = rows.as_slice()?.as_chunks::<2>();
    let mut findings = arrays::try_vec(pairs.len())?;
    for (n, &[x, y]) in pairs.iter().enumerate() {
        let position = u32::try_from(x)
            .ok()
            .zip(u32::try_from(y).ok())
            .filter(|&(x, y)| x < width && y < height);
        let Some((x, y)) = position else {
            return Err(error(
                Code::OutOfBounds,
                format!("finding {n}: ({x}, {y}) is outside the {width}x{height} image"),
            ));
        };
        findings.push(Finding { rule, x, y });
    }
    Ok(findings)
}

/// Returns RGBA changes as a NumPy `uint32` array of `(x, y, r, g, b, a)` rows.
fn rgba_changes<'py>(
    py: Python<'py>,
    changes: &[RgbaChange],
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let mut words = arrays::try_vec(changes.len().saturating_mul(6))?;
    words.extend(changes.iter().flat_map(|c| {
        let color = c.color;
        [c.x, c.y]
            .into_iter()
            .chain([color.r, color.g, color.b, color.a].map(u32::from))
    }));
    arrays::table(py, words, 6)
}

/// Returns a palette fix as the new palette and its remap table, a NumPy `uint8` array of
/// 256 entries.
fn palette_fix(py: Python<'_>, fix: PaletteFix) -> PaletteFixArrays<'_> {
    (PyPalette(fix.palette), PyArray1::from_slice(py, &fix.remap))
}

/// The default threshold of `near_duplicate_colors`, as the shortest decimal that reads back
/// as the same `f32`: 0.02 rather than 0.019999999552965164.
pub(crate) fn default_threshold() -> f64 {
    let threshold = octobit_lint::NEAR_DUPLICATE_DISTANCE;
    threshold
        .to_string()
        .parse()
        .unwrap_or(f64::from(threshold))
}

/// Finds orphan pixels: pixels with no neighbour of their own palette index among the up to 8
/// pixels that share an edge or a corner with them. A 1x1 canvas has none. Returns a NumPy
/// `uint32` array of `(x, y)` rows in row order. Rule id: `ORPHAN_PIXEL`.
#[pyfunction]
pub fn orphan_pixels<'py>(
    py: Python<'py>,
    canvas: &PyCanvas,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let findings = octobit_lint::orphan_pixels(&canvas.pixels).map_err(octo_error)?;
    positions(py, &findings)
}

/// Finds doubles: the corner pixel of an L in a 1-pixel line, which makes the line look 2
/// pixels thick. Returns a NumPy `uint32` array of `(x, y)` rows in row order. Rule id:
/// `DOUBLE_PIXEL`.
#[pyfunction]
pub fn double_pixels<'py>(
    py: Python<'py>,
    canvas: &PyCanvas,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let findings = octobit_lint::double_pixels(&canvas.pixels).map_err(octo_error)?;
    positions(py, &findings)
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
    let image = arrays::rgba_image(image, arrays::any_size)?;
    let findings = octobit_lint::off_palette(&image, &palette.0).map_err(octo_error)?;
    positions(py, &findings)
}

/// Finds pixels of `image`, a NumPy `uint8` RGBA array of shape `(h, w, 4)`, with alpha
/// between 1 and 254. Returns a NumPy `uint32` array of `(x, y)` rows in row order. Rule id:
/// `SEMI_TRANSPARENT_PIXEL`.
#[pyfunction]
pub fn semi_transparent_pixels<'py>(
    py: Python<'py>,
    image: &Bound<'_, PyAny>,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let image = arrays::rgba_image(image, arrays::any_size)?;
    let findings = octobit_lint::semi_transparent_pixels(&image).map_err(octo_error)?;
    positions(py, &findings)
}

/// Finds the palette indices that no pixel of `canvas` uses. Returns a NumPy `uint32` array
/// of indices in order. Rule id: `UNUSED_COLOR`.
#[pyfunction]
pub fn unused_colors<'py>(py: Python<'py>, canvas: &PyCanvas) -> Bound<'py, PyArray1<u32>> {
    let findings = octobit_lint::unused_colors(&canvas.pixels, &canvas.palette);
    let indices: Vec<u32> = findings.iter().map(|f| u32::from(f.index)).collect();
    PyArray1::from_vec(py, indices)
}

/// Finds pairs of palette colors with the same alpha and an OKLab distance below
/// `threshold`. Two fully transparent colors and exact duplicates are always pairs when
/// `threshold` is above 0. Returns a NumPy `uint32` array of `(index, other)` rows, the lower
/// index first, sorted. Rule id: `NEAR_DUPLICATE_COLOR`.
#[pyfunction]
#[pyo3(
    signature = (palette, threshold = default_threshold()),
    text_signature = "(palette, threshold=NEAR_DUPLICATE_DISTANCE)"
)]
pub fn near_duplicate_colors<'py>(
    py: Python<'py>,
    palette: &PyPalette,
    threshold: f64,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    if threshold.is_nan() || threshold < 0.0 {
        return Err(error(
            Code::InvalidArgument,
            format!("threshold is {threshold}, it must be 0 or more"),
        ));
    }
    // The rule works in `f32`; large values become infinity, which still finds every pair, and
    // a positive value too small for `f32` becomes the smallest one, which still finds exact
    // duplicates.
    let narrow = threshold as f32;
    let narrow = if threshold > 0.0 && narrow == 0.0 {
        f32::from_bits(1)
    } else {
        narrow
    };
    let findings = octobit_lint::near_duplicate_colors(&palette.0, narrow).map_err(octo_error)?;
    let pairs = findings
        .iter()
        .map(|f| (u32::from(f.index), u32::from(f.other.unwrap_or(f.index))));
    arrays::points_table(py, pairs, findings.len())
}

/// Returns the changes that fix orphan findings of `canvas`, `(x, y)` rows as
/// `orphan_pixels` returns them. Orphans are fixed in row order, and each takes the most
/// common index among its neighbours that are not orphans or are already fixed, or among all
/// of them if there are none. Rows must lie inside the canvas; pixels that are not orphans are
/// skipped. Returns a NumPy `uint32` array of `(x, y, index)` rows in row order, for
/// `Canvas.apply`.
#[pyfunction]
pub fn fix_orphan_pixels<'py>(
    py: Python<'py>,
    canvas: &PyCanvas,
    findings: &Bound<'_, PyAny>,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let (width, height) = (canvas.pixels.width(), canvas.pixels.height());
    let findings = pixel_findings(findings, Rule::OrphanPixel, width, height)?;
    let changes = octobit_lint::fix_orphan_pixels(&canvas.pixels, &findings).map_err(octo_error)?;
    arrays::changes_table(py, &changes)
}

/// Returns the changes that fix double findings of `canvas`, `(x, y)` rows as
/// `double_pixels` returns them: each double takes the most common other index among its
/// neighbours, so the line stays connected. Rows must lie inside the canvas; pixels that are
/// not doubles are skipped. Returns a NumPy `uint32` array of `(x, y, index)` rows in row
/// order, for `Canvas.apply`.
#[pyfunction]
pub fn fix_double_pixels<'py>(
    py: Python<'py>,
    canvas: &PyCanvas,
    findings: &Bound<'_, PyAny>,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let (width, height) = (canvas.pixels.width(), canvas.pixels.height());
    let findings = pixel_findings(findings, Rule::DoublePixel, width, height)?;
    let changes = octobit_lint::fix_double_pixels(&canvas.pixels, &findings).map_err(octo_error)?;
    arrays::changes_table(py, &changes)
}

/// Returns the changes that fix off-palette findings of `image`, `(x, y)` rows as
/// `off_palette` returns them: each pixel takes the nearest palette color in OKLab, as
/// `Canvas.template` maps colors without dithering. Rows must lie inside the image; pixels
/// that are on the palette are skipped. Returns a NumPy `uint32` array of
/// `(x, y, r, g, b, a)` rows in row order.
#[pyfunction]
pub fn fix_off_palette<'py>(
    py: Python<'py>,
    image: &Bound<'_, PyAny>,
    palette: &PyPalette,
    findings: &Bound<'_, PyAny>,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let image = arrays::rgba_image(image, arrays::any_size)?;
    let findings = pixel_findings(findings, Rule::OffPalette, image.width(), image.height())?;
    let changes =
        octobit_lint::fix_off_palette(&image, &palette.0, &findings).map_err(octo_error)?;
    rgba_changes(py, &changes)
}

/// Returns the changes that fix semi-transparent findings of `image`, `(x, y)` rows as
/// `semi_transparent_pixels` returns them: alpha 128 and above becomes 255, below 128
/// becomes 0. Rows must lie inside the image; other pixels are skipped. Returns a NumPy
/// `uint32` array of `(x, y, r, g, b, a)` rows in row order.
#[pyfunction]
pub fn fix_semi_transparent_pixels<'py>(
    py: Python<'py>,
    image: &Bound<'_, PyAny>,
    findings: &Bound<'_, PyAny>,
) -> PyResult<Bound<'py, PyArray2<u32>>> {
    let image = arrays::rgba_image(image, arrays::any_size)?;
    let rule = Rule::SemiTransparentPixel;
    let findings = pixel_findings(findings, rule, image.width(), image.height())?;
    let changes =
        octobit_lint::fix_semi_transparent_pixels(&image, &findings).map_err(octo_error)?;
    rgba_changes(py, &changes)
}

/// Returns `palette` without the unused colors in `findings`, palette indices as
/// `unused_colors` returns them. Later colors move down to fill the gaps; if every color is
/// listed, color 0 stays. Returns `(palette, remap)`: the new palette and a NumPy `uint8`
/// array of 256 new indices, one for every old index, so `remap[canvas.pixels()]` gives the
/// new pixels. A removed color maps to the nearest remaining one.
#[pyfunction]
pub fn fix_unused_colors<'py>(
    py: Python<'py>,
    palette: &PyPalette,
    findings: &Bound<'_, PyAny>,
) -> PyResult<PaletteFixArrays<'py>> {
    let indices = arrays::values(findings, "findings")?;
    let mut findings = arrays::try_vec(indices.len())?;
    for index in indices {
        findings.push(PaletteFinding {
            rule: Rule::UnusedColor,
            index: palette_index(&palette.0, index, "index")?,
            other: None,
        });
    }
    Ok(palette_fix(
        py,
        octobit_lint::fix_unused_colors(&palette.0, &findings),
    ))
}

/// Merges the pairs in `findings`, `(index, other)` rows as `near_duplicate_colors` returns
/// them, in either order: each pair merges into its lower index and the higher color leaves
/// the palette. Pairs that share a color merge into the lowest index among them. Returns
/// `(palette, remap)` as `fix_unused_colors` does.
#[pyfunction]
pub fn fix_near_duplicate_colors<'py>(
    py: Python<'py>,
    palette: &PyPalette,
    findings: &Bound<'_, PyAny>,
) -> PyResult<PaletteFixArrays<'py>> {
    let findings = pair_findings(&palette.0, findings)?;
    Ok(palette_fix(
        py,
        octobit_lint::fix_near_duplicate_colors(&palette.0, &findings),
    ))
}

/// Reads `(index, other)` rows as near-duplicate findings, the lower index first.
fn pair_findings(palette: &Palette, value: &Bound<'_, PyAny>) -> PyResult<Vec<PaletteFinding>> {
    let rows = arrays::rows(value, 2, "findings")?;
    let rows = rows.readonly();
    let (pairs, _) = rows.as_slice()?.as_chunks::<2>();
    let mut findings = arrays::try_vec(pairs.len())?;
    for &[a, b] in pairs {
        let (a, b) = (
            palette_index(palette, a, "index")?,
            palette_index(palette, b, "index")?,
        );
        findings.push(PaletteFinding {
            rule: Rule::NearDuplicateColor,
            index: a.min(b),
            other: Some(a.max(b)),
        });
    }
    Ok(findings)
}
