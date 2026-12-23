//! The functions JavaScript calls. Each one borrows the instance state, calls the method of the
//! same name in `state.rs` and turns an error into its negative [`Code`].
//!
//! Addresses are `u32` and 0 means failure, because no buffer starts at address 0. Everything
//! else returns `i32`: a handle, a count or a length when it is 0 or more, a [`Code`] below 0.

// SAFETY: `#[unsafe(no_mangle)]` is unsafe because two exported symbols with one name would
// clash. Every symbol here starts with `octo_`, which nothing else in the program uses. This
// attribute is the only unsafe code in the crate; there are no unsafe blocks.
#![allow(unsafe_code)]

use std::cell::RefCell;

use crate::Code;
use crate::state::{Canvas, State};

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::new());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with_borrow_mut(f)
}

fn code(result: Result<i32, Code>) -> i32 {
    result.unwrap_or_else(|code| code as i32)
}

fn read(canvas: i32, f: impl FnOnce(&Canvas) -> Result<i32, Code>) -> i32 {
    code(with(|state| state.canvas(canvas).and_then(f)))
}

/// Makes the byte input `len` bytes long and returns its address, or 0 without memory.
#[unsafe(no_mangle)]
pub extern "C" fn octo_input(len: u32) -> u32 {
    with(|state| state.input(len)).unwrap_or(0)
}

/// Makes the word input `len` `u32` words long and returns its address, or 0 without memory.
#[unsafe(no_mangle)]
pub extern "C" fn octo_words(len: u32) -> u32 {
    with(|state| state.words(len)).unwrap_or(0)
}

/// Returns the address of the output, which holds the result of the last call that wrote one.
#[unsafe(no_mangle)]
pub extern "C" fn octo_output() -> u32 {
    with(|state| state.output())
}

/// Returns the length of the output.
#[unsafe(no_mangle)]
pub extern "C" fn octo_output_len() -> i32 {
    code(with(|state| state.output_len()))
}

/// Returns the address of the word output, which holds the result of the last call that wrote
/// words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_word_output() -> u32 {
    with(|state| state.word_output())
}

/// Creates a canvas filled with index 0, with the first `colors` RGBA colors of the byte input
/// as its palette. Returns its handle.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_new(width: u32, height: u32, colors: u32) -> i32 {
    code(with(|state| state.canvas_new(width, height, colors)))
}

/// Frees a canvas. Its handle becomes invalid.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_free(canvas: i32) -> i32 {
    code(with(|state| state.free(canvas)))
}

/// Returns the width of a canvas.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_width(canvas: i32) -> i32 {
    read(canvas, |c| Ok(c.width() as i32))
}

/// Returns the height of a canvas.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_height(canvas: i32) -> i32 {
    read(canvas, |c| Ok(c.height() as i32))
}

/// Returns the palette index of one pixel.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_get(canvas: i32, x: u32, y: u32) -> i32 {
    read(canvas, |c| c.get(x, y).map(i32::from))
}

/// Applies `count` changes (x, y, index) from the word input. Returns 1 with the changed
/// rectangle in the output, or 0 for an empty batch.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_apply(canvas: i32, count: u32) -> i32 {
    code(with(|state| state.canvas_apply(canvas, count)))
}

/// Puts the RGBA colors of a rectangle into the output and returns their length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_rgba(canvas: i32, x: u32, y: u32, width: u32, height: u32) -> i32 {
    code(with(|state| {
        state.canvas_rgba(canvas, [x, y, width, height])
    }))
}

/// Returns the address of the canvas indices, or 0 for an invalid handle.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_pixels(canvas: i32) -> u32 {
    with(|state| state.canvas_pixels(canvas)).unwrap_or(0)
}

/// Puts the palette as RGBA bytes into the output and returns their length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_palette(canvas: i32) -> i32 {
    code(with(|state| state.canvas_palette(canvas)))
}

/// Puts the canvas as an indexed PNG into the output and returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_encode_png(canvas: i32) -> i32 {
    code(with(|state| state.canvas_encode_png(canvas)))
}

/// Creates a canvas from an indexed PNG in the first `len` bytes of the byte input.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_decode_png(len: u32) -> i32 {
    code(with(|state| state.canvas_decode_png(len)))
}

/// Turns the RGBA image in the byte input into a new canvas in the palette of `canvas`.
/// `dither` is 0 for none, 1 for Bayer and 2 for Floyd-Steinberg.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_template(
    canvas: i32,
    source_width: u32,
    source_height: u32,
    width: u32,
    height: u32,
    dither: u32,
) -> i32 {
    code(with(|state| {
        state.canvas_template(
            canvas,
            [source_width, source_height],
            [width, height],
            dither,
        )
    }))
}

/// Decodes any PNG in the first `len` bytes of the byte input to RGBA. Puts width, height and
/// the RGBA bytes into the output and returns the length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_decode_png(len: u32) -> i32 {
    code(with(|state| state.decode_png(len)))
}

/// Puts the mask of a canvas shape into the output and returns its length. `shape` is 0 for
/// full, 1 for square, 2 for circle and 3 for triangle.
#[unsafe(no_mangle)]
pub extern "C" fn octo_mask(width: u32, height: u32, shape: u32) -> i32 {
    code(with(|state| state.mask(width, height, shape)))
}

/// Puts the mask of the RGBA image in the byte input, usable where alpha is 128 or more, into
/// the output and returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_mask_from_alpha(width: u32, height: u32) -> i32 {
    code(with(|state| state.mask_from_alpha(width, height)))
}

/// Reads the palette file in the first `len` bytes of the byte input. Puts the colors as RGBA
/// bytes into the output and returns their length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_palette_read(len: u32) -> i32 {
    code(with(|state| state.palette_read(len)))
}

/// Writes the first `colors` RGBA colors of the byte input as a palette file, 0 HEX, 1 GPL or
/// 2 PAL, into the output and returns its length. For GPL the `name_len` bytes after the
/// colors are the name.
#[unsafe(no_mangle)]
pub extern "C" fn octo_palette_write(format: u32, colors: u32, name_len: u32) -> i32 {
    code(with(|state| state.palette_write(format, colors, name_len)))
}

/// Compares a canvas with a template canvas at (`x`, `y`), skipping index `skip` (256 for
/// none). Puts matched, total and the remaining changes into the word output and returns the
/// number of words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_progress(
    canvas: i32,
    template: i32,
    x: u32,
    y: u32,
    skip: u32,
) -> i32 {
    code(with(|state| {
        state.canvas_progress(canvas, template, [x, y], skip)
    }))
}

/// Puts the changes that repair the damage to a template since the snapshot in the byte input
/// into the word output and returns the number of words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_damage(canvas: i32, template: i32, x: u32, y: u32, skip: u32) -> i32 {
    code(with(|state| {
        state.canvas_damage(canvas, template, [x, y], skip)
    }))
}

/// Puts the pixels of a line, both ends included, into the word output as signed x, y pairs
/// and returns the number of words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_line(x0: i32, y0: i32, x1: i32, y1: i32) -> i32 {
    code(with(|state| state.line([x0, y0, x1, y1])))
}

/// Creates a canvas with a 1-pixel outline of `index` around the shapes of a canvas, the
/// pixels whose index is not `transparent`. `side` is 0 for outside and 1 for inside,
/// `connectivity` 0 for four and 1 for eight neighbours.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_outline(
    canvas: i32,
    index: u32,
    transparent: u32,
    side: u32,
    connectivity: u32,
) -> i32 {
    code(with(|state| {
        state.canvas_outline(canvas, [index, transparent], side, connectivity)
    }))
}

/// Replaces the palette of a canvas with the first `colors` RGBA colors of the byte input,
/// mapping every pixel through the `remap_len` bytes after them if `remap_len` is above 0.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_set_palette(canvas: i32, colors: u32, remap_len: u32) -> i32 {
    code(with(|state| {
        state.canvas_set_palette(canvas, colors, remap_len)
    }))
}

/// Puts a palette of at most `colors` colors for the RGBA image in the byte input into the
/// output as RGBA bytes and returns their length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_generate_palette(width: u32, height: u32, colors: u32) -> i32 {
    code(with(|state| state.generate_palette(width, height, colors)))
}

/// Puts the findings of lint rule `rule` (0 orphan pixels, 2 doubles, 3 unused colors) on a
/// canvas into the word output and returns the number of words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_lint(canvas: i32, rule: u32) -> i32 {
    code(with(|state| state.canvas_lint(canvas, rule)))
}

/// Puts the changes that fix `count` findings (x, y) from the word input of lint rule `rule`
/// (0 orphan pixels, 2 doubles) on a canvas into the word output and returns the number of
/// words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_canvas_fix(canvas: i32, rule: u32, count: u32) -> i32 {
    code(with(|state| state.canvas_fix(canvas, rule, count)))
}

/// Puts the findings of lint rule `rule` (1 off-palette, 5 semi-transparent pixels) on the
/// RGBA image in the byte input into the word output and returns the number of words. For
/// off-palette the `colors` RGBA colors after the image are the palette.
#[unsafe(no_mangle)]
pub extern "C" fn octo_rgba_lint(width: u32, height: u32, colors: u32, rule: u32) -> i32 {
    code(with(|state| state.rgba_lint([width, height], colors, rule)))
}

/// Puts the changes (x, y, r, g, b, a) that fix `count` findings from the word input of lint
/// rule `rule` on the RGBA image in the byte input into the word output, as for
/// `octo_rgba_lint`, and returns the number of words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_rgba_fix(
    width: u32,
    height: u32,
    colors: u32,
    rule: u32,
    count: u32,
) -> i32 {
    code(with(|state| {
        state.rgba_fix([width, height], colors, [rule, count])
    }))
}

/// Puts the near-duplicate pairs of the first `colors` RGBA colors of the byte input into the
/// word output and returns the number of words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_near_duplicate_colors(colors: u32, threshold: f64) -> i32 {
    code(with(|state| state.near_duplicate_colors(colors, threshold)))
}

/// Puts the remap table and the new palette that fix `count` findings from the word input of
/// palette rule `rule` (3 unused colors, 4 near duplicates) on the first `colors` RGBA colors
/// of the byte input into the output and returns the length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_palette_fix(colors: u32, rule: u32, count: u32) -> i32 {
    code(with(|state| state.palette_fix(colors, rule, count)))
}
