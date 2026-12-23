//! Golden-image tests for octo-lib crates. Not published.
//!
//! Expected images live as PNG files in `tests/golden/` at the workspace root. A check decodes
//! the expected file and compares pixels and palette exactly, so a different PNG encoder
//! setting never fails a test, but a single changed pixel does.
//!
//! [`check_text`] compares text, such as JSON, line by line, and [`check_bytes`] compares
//! files byte by byte, such as `.octo` files from a canonical writer.
//!
//! When a check fails, the actual image or text is written to `target/golden-actual/` with the
//! same name, so the pull request can show before and after. To accept an intended change,
//! run the tests with `OCTOBIT_BLESS=1`, which rewrites the expected files:
//!
//! ```text
//! OCTOBIT_BLESS=1 cargo test -p octobit-core
//! ```
//!
//! The checks panic on a mismatch, as test assertions do. Use them only in tests.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::fs;
use std::path::{Path, PathBuf};

use octobit_core::{IndexedBuffer, Palette, RgbaBuffer, png};

/// Environment variable that turns checks into writes of the expected files.
pub const BLESS: &str = "OCTOBIT_BLESS";

fn workspace() -> PathBuf {
    // This crate lives in `crates/octobit-golden`, two levels below the workspace root.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .unwrap_or(manifest)
        .to_path_buf()
}

fn expected_path(name: &str) -> PathBuf {
    workspace().join("tests/golden").join(name)
}

fn actual_path(name: &str) -> PathBuf {
    workspace().join("target/golden-actual").join(name)
}

fn blessing() -> bool {
    std::env::var_os(BLESS).is_some_and(|v| v == "1")
}

fn write(path: &Path, bytes: &[u8]) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
    }
    fs::write(path, bytes).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
}

fn read(name: &str) -> Vec<u8> {
    let path = expected_path(name);
    fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "cannot read golden file {}: {e}. Run the tests with {BLESS}=1 to create it.",
            path.display()
        )
    })
}

/// Reads an input or expected image from `tests/golden/` as an indexed buffer and its palette.
pub fn read_indexed(name: &str) -> (IndexedBuffer, Palette) {
    png::decode_indexed(&read(name)).unwrap_or_else(|e| panic!("golden file {name}: {e}"))
}

/// Reads an input or expected image from `tests/golden/` as RGBA.
pub fn read_rgba(name: &str) -> RgbaBuffer {
    png::decode_rgba(&read(name)).unwrap_or_else(|e| panic!("golden file {name}: {e}"))
}

/// Checks an indexed image against the expected file `tests/golden/<name>`: the same size,
/// the same palette and the same index in every pixel.
pub fn check_indexed(name: &str, actual: &IndexedBuffer, palette: &Palette) {
    let encoded = png::encode_indexed(actual, palette)
        .unwrap_or_else(|e| panic!("cannot encode the actual image for {name}: {e}"));
    if blessing() {
        write(&expected_path(name), &encoded);
        return;
    }
    let (expected, expected_palette) = read_indexed(name);
    if let Some(problem) = indexed_problem(&expected, &expected_palette, actual, palette) {
        fail(name, &problem, &encoded);
    }
}

/// Describes how an indexed image differs from the expected one, or returns `None`.
fn indexed_problem(
    expected: &IndexedBuffer,
    expected_palette: &Palette,
    actual: &IndexedBuffer,
    palette: &Palette,
) -> Option<String> {
    if (expected.width(), expected.height()) != (actual.width(), actual.height()) {
        return Some(format!(
            "size {}x{}, expected {}x{}",
            actual.width(),
            actual.height(),
            expected.width(),
            expected.height()
        ));
    }
    if expected_palette != palette {
        return Some("the palette differs".to_string());
    }
    first_difference(expected.pixels(), actual.pixels(), actual.width())
}

/// Checks an RGBA image against the expected file `tests/golden/<name>`: the same size and the
/// same four bytes in every pixel.
pub fn check_rgba(name: &str, actual: &RgbaBuffer) {
    let encoded = png::encode_rgba(actual)
        .unwrap_or_else(|e| panic!("cannot encode the actual image for {name}: {e}"));
    if blessing() {
        write(&expected_path(name), &encoded);
        return;
    }
    let expected = read_rgba(name);
    if let Some(problem) = rgba_problem(&expected, actual) {
        fail(name, &problem, &encoded);
    }
}

/// Describes how an RGBA image differs from the expected one, or returns `None`.
fn rgba_problem(expected: &RgbaBuffer, actual: &RgbaBuffer) -> Option<String> {
    if (expected.width(), expected.height()) != (actual.width(), actual.height()) {
        return Some(format!(
            "size {}x{}, expected {}x{}",
            actual.width(),
            actual.height(),
            expected.width(),
            expected.height()
        ));
    }
    let (expected_pixels, _) = expected.as_bytes().as_chunks::<4>();
    let (actual_pixels, _) = actual.as_bytes().as_chunks::<4>();
    first_difference(expected_pixels, actual_pixels, actual.width())
}

/// Checks text, for example JSON, against the expected file `tests/golden/<name>`. Line endings
/// in the expected file are read as `\n`, so a checkout with `\r\n` endings still passes.
pub fn check_text(name: &str, actual: &str) {
    if blessing() {
        write(&expected_path(name), actual.as_bytes());
        return;
    }
    let expected = String::from_utf8_lossy(&read(name)).replace("\r\n", "\n");
    if let Some(problem) = text_problem(&expected, actual) {
        fail(name, &problem, actual.as_bytes());
    }
}

/// Reads a file from `tests/golden/` as bytes.
pub fn read_bytes(name: &str) -> Vec<u8> {
    read(name)
}

/// Checks bytes, for example a file written by a canonical writer, against the expected file
/// `tests/golden/<name>`: the same length and the same byte everywhere.
pub fn check_bytes(name: &str, actual: &[u8]) {
    if blessing() {
        write(&expected_path(name), actual);
        return;
    }
    let expected = read(name);
    if expected != actual {
        let problem = match expected.iter().zip(actual).position(|(e, a)| e != a) {
            Some(at) => format!("byte {at} differs"),
            None => format!("{} bytes, expected {}", actual.len(), expected.len()),
        };
        fail(name, &problem, actual);
    }
}

/// Describes the first line where two texts differ, or returns `None`.
fn text_problem(expected: &str, actual: &str) -> Option<String> {
    if expected == actual {
        return None;
    }
    let mut expected_lines = expected.lines();
    let mut actual_lines = actual.lines();
    for line in 1.. {
        match (expected_lines.next(), actual_lines.next()) {
            (Some(e), Some(a)) if e == a => continue,
            (None, None) => break,
            (e, a) => {
                return Some(format!(
                    "line {line} differs: expected {:?}, got {:?}",
                    e.unwrap_or("end of text"),
                    a.unwrap_or("end of text")
                ));
            }
        }
    }
    Some("the texts differ at the end of a line".to_string())
}

/// Describes how many pixels differ and where the first one is, or returns `None`.
fn first_difference<T: PartialEq + std::fmt::Debug>(
    expected: &[T],
    actual: &[T],
    width: u32,
) -> Option<String> {
    let differing: Vec<usize> = (0..expected.len())
        .filter(|&i| expected[i] != actual[i])
        .collect();
    let &first = differing.first()?;
    let width = width as usize;
    Some(format!(
        "{} of {} pixels differ, the first at ({}, {}): expected {:?}, got {:?}",
        differing.len(),
        expected.len(),
        first % width,
        first / width,
        expected[first],
        actual[first]
    ))
}

fn fail(name: &str, problem: &str, encoded: &[u8]) -> ! {
    let path = actual_path(name);
    write(&path, encoded);
    panic!(
        "golden file {name}: {problem}.\nThe actual output is in {}.\nIf the change is intended, \
         run the tests with {BLESS}=1 and show before and after in the pull request.",
        path.display()
    );
}

#[cfg(test)]
mod tests {
    use octobit_core::Rgba8;

    use super::*;

    #[test]
    fn reports_the_count_and_the_first_differing_pixel() {
        let expected = [0u8, 1, 2, 3, 4, 5];
        let actual = [0u8, 1, 2, 9, 4, 7];

        assert_eq!(
            first_difference(&expected, &actual, 3),
            Some("2 of 6 pixels differ, the first at (0, 1): expected 3, got 9".to_string())
        );
        assert_eq!(first_difference(&expected, &expected, 3), None);
    }

    #[test]
    fn reports_size_and_palette_changes_first() {
        let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::opaque(9, 9, 9)]).unwrap();
        let other = Palette::new(vec![Rgba8::opaque(0, 0, 0)]).unwrap();
        let image = IndexedBuffer::new(2, 2, 0).unwrap();
        let wide = IndexedBuffer::new(3, 2, 0).unwrap();

        assert_eq!(
            indexed_problem(&image, &palette, &wide, &palette),
            Some("size 3x2, expected 2x2".to_string())
        );
        assert_eq!(
            indexed_problem(&image, &palette, &image, &other),
            Some("the palette differs".to_string())
        );
        assert_eq!(indexed_problem(&image, &palette, &image, &palette), None);
    }

    #[test]
    fn reports_the_first_differing_line() {
        assert_eq!(
            text_problem("a\nb\nc", "a\nx\nc"),
            Some("line 2 differs: expected \"b\", got \"x\"".to_string())
        );
        assert_eq!(
            text_problem("a\nb", "a"),
            Some("line 2 differs: expected \"b\", got \"end of text\"".to_string())
        );
        assert_eq!(
            text_problem("a\n", "a"),
            Some("the texts differ at the end of a line".to_string())
        );
        assert_eq!(text_problem("a\n", "a\n"), None);
    }

    #[test]
    fn compares_rgba_pixels_as_a_whole() {
        let expected = RgbaBuffer::new(2, 1, Rgba8::opaque(1, 2, 3)).unwrap();
        let mut actual = expected.clone();
        actual.set(1, 0, Rgba8::new(1, 2, 3, 4)).unwrap();

        assert_eq!(
            rgba_problem(&expected, &actual),
            Some(
                "1 of 2 pixels differ, the first at (1, 0): expected [1, 2, 3, 255], got [1, 2, 3, 4]"
                    .to_string()
            )
        );
    }
}
