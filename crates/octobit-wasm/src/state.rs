//! Everything the exported functions do, as safe Rust that tests can call directly.

use octobit_core::palette_file::{self, PaletteFileError};
use octobit_core::{
    IndexedBuffer, Mask, Palette, PixelChange, Rgba8, RgbaBuffer, Shape, Template, line, png,
};
use octobit_pixel::{Dither, downscale, map_to_palette};

use crate::Code;
use crate::table::Table;

/// A canvas: palette indices and the palette they refer to. Every index is inside the palette.
pub(crate) struct Canvas {
    pixels: IndexedBuffer,
    palette: Palette,
}

/// The state of one WebAssembly instance.
///
/// JavaScript writes input into `input` or `words` after asking for their address, then calls a
/// function that reads them. Functions that return bytes put them into `output` and return the
/// length; functions that return `u32` words put them into `word_output` and return the number
/// of words. All four buffers live until the next call that uses them.
pub(crate) struct State {
    canvases: Table<Canvas>,
    input: Vec<u8>,
    words: Vec<u32>,
    output: Vec<u8>,
    word_output: Vec<u32>,
}

/// The address of a slice in WebAssembly memory. Addresses fit in `u32` on `wasm32`.
fn address<T>(slice: &[T]) -> u32 {
    slice.as_ptr() as usize as u32
}

impl State {
    pub(crate) fn new() -> Self {
        Self {
            canvases: Table::new(),
            input: Vec::new(),
            words: Vec::new(),
            output: Vec::new(),
            word_output: Vec::new(),
        }
    }

    /// Makes the byte input `len` bytes long, filled with zeros, and returns its address.
    pub(crate) fn input(&mut self, len: u32) -> Result<u32, Code> {
        resize(&mut self.input, len as usize)?;
        Ok(address(&self.input))
    }

    /// Makes the word input `len` words long, filled with zeros, and returns its address.
    pub(crate) fn words(&mut self, len: u32) -> Result<u32, Code> {
        resize(&mut self.words, len as usize)?;
        Ok(address(&self.words))
    }

    pub(crate) fn output(&self) -> u32 {
        address(&self.output)
    }

    pub(crate) fn output_len(&self) -> Result<i32, Code> {
        output_len(&self.output)
    }

    pub(crate) fn word_output(&self) -> u32 {
        address(&self.word_output)
    }

    fn input_prefix(&self, len: u32) -> Result<&[u8], Code> {
        self.input.get(..len as usize).ok_or(Code::InvalidArgument)
    }

    /// Creates a canvas filled with index 0. The palette is the first `colors` RGBA colors of
    /// the byte input.
    pub(crate) fn canvas_new(&mut self, width: u32, height: u32, colors: u32) -> Result<i32, Code> {
        let palette = self.input_palette(colors)?;
        let pixels = IndexedBuffer::new(width, height, 0)?;
        self.canvases.insert(Canvas { pixels, palette })
    }

    /// Reads a palette from the first `colors` RGBA colors of the byte input.
    fn input_palette(&self, colors: u32) -> Result<Palette, Code> {
        let bytes = self.input_prefix(colors.checked_mul(4).ok_or(Code::InvalidArgument)?)?;
        let (colors, _) = bytes.as_chunks::<4>();
        Ok(Palette::new(
            colors
                .iter()
                .map(|&[r, g, b, a]| Rgba8::new(r, g, b, a))
                .collect(),
        )?)
    }

    pub(crate) fn free(&mut self, canvas: i32) -> Result<i32, Code> {
        self.canvases.remove(canvas).map(|_| 0)
    }

    pub(crate) fn canvas(&self, canvas: i32) -> Result<&Canvas, Code> {
        self.canvases.get(canvas)
    }

    /// Applies `count` changes from the word input, three words each: x, y and palette index.
    /// Either every change is valid and applied, or none is. Returns 1 and puts the rectangle
    /// around the changed positions into the output as four little-endian `u32` (x, y, width,
    /// height), or returns 0 for an empty batch.
    pub(crate) fn canvas_apply(&mut self, canvas: i32, count: u32) -> Result<i32, Code> {
        let len = (count as usize)
            .checked_mul(3)
            .ok_or(Code::InvalidArgument)?;
        let (changes, _) = self
            .words
            .get(..len)
            .ok_or(Code::InvalidArgument)?
            .as_chunks::<3>();
        let target = self.canvases.get_mut(canvas)?;
        let (width, height) = (target.pixels.width(), target.pixels.height());
        let colors = target.palette.colors().len() as u32;

        let mut bounds: Option<[u32; 4]> = None;
        for &[x, y, index] in changes {
            if x >= width || y >= height {
                return Err(Code::OutOfBounds);
            }
            if index >= colors {
                return Err(Code::IndexOutOfPalette);
            }
            bounds = Some(match bounds {
                None => [x, y, x, y],
                Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
            });
        }
        let Some([x0, y0, x1, y1]) = bounds else {
            return Ok(0);
        };
        for &[x, y, index] in changes {
            target.pixels.set(x, y, index as u8)?;
        }
        self.output.clear();
        for word in [x0, y0, x1 - x0 + 1, y1 - y0 + 1] {
            self.output.extend(word.to_le_bytes());
        }
        Ok(1)
    }

    /// Puts the RGBA colors of a rectangle of the canvas into the output, row by row, and
    /// returns their length in bytes.
    pub(crate) fn canvas_rgba(
        &mut self,
        canvas: i32,
        [x, y, width, height]: [u32; 4],
    ) -> Result<i32, Code> {
        let source = self.canvases.get(canvas)?;
        let right = x.checked_add(width).ok_or(Code::OutOfBounds)?;
        let bottom = y.checked_add(height).ok_or(Code::OutOfBounds)?;
        if width == 0 || height == 0 {
            return Err(Code::InvalidArgument);
        }
        if right > source.pixels.width() || bottom > source.pixels.height() {
            return Err(Code::OutOfBounds);
        }
        let len = (width as usize * height as usize)
            .checked_mul(4)
            .ok_or(Code::OutOfMemory)?;
        self.output.clear();
        self.output
            .try_reserve_exact(len)
            .map_err(|_| Code::OutOfMemory)?;
        let colors = source.palette.colors();
        let row_len = source.pixels.width() as usize;
        let rows = source.pixels.pixels().chunks_exact(row_len);
        for row in rows.skip(y as usize).take(height as usize) {
            let cells = row.get(x as usize..right as usize).unwrap_or_default();
            for &index in cells {
                let color = colors
                    .get(usize::from(index))
                    .copied()
                    .unwrap_or(Rgba8::TRANSPARENT);
                self.output.extend([color.r, color.g, color.b, color.a]);
            }
        }
        output_len(&self.output)
    }

    /// Returns the address of the canvas indices, `width * height` bytes, row by row.
    pub(crate) fn canvas_pixels(&self, canvas: i32) -> Result<u32, Code> {
        Ok(address(self.canvases.get(canvas)?.pixels.pixels()))
    }

    /// Puts the palette as RGBA bytes into the output and returns their length.
    pub(crate) fn canvas_palette(&mut self, canvas: i32) -> Result<i32, Code> {
        let palette = &self.canvases.get(canvas)?.palette;
        put_palette(&mut self.output, palette)
    }

    /// Puts the canvas as an indexed PNG into the output and returns its length.
    pub(crate) fn canvas_encode_png(&mut self, canvas: i32) -> Result<i32, Code> {
        let source = self.canvases.get(canvas)?;
        self.output =
            png::encode_indexed(&source.pixels, &source.palette).map_err(|_| Code::InvalidPng)?;
        output_len(&self.output)
    }

    /// Creates a canvas from an indexed PNG, the first `len` bytes of the byte input.
    pub(crate) fn canvas_decode_png(&mut self, len: u32) -> Result<i32, Code> {
        let (pixels, palette) =
            png::decode_indexed(self.input_prefix(len)?).map_err(|_| Code::InvalidPng)?;
        self.canvases.insert(Canvas { pixels, palette })
    }

    /// Turns an RGBA image from the byte input into a new canvas in the palette of `canvas`:
    /// downscaled to `width` x `height` if it is larger, then mapped to the palette. The input
    /// is used up.
    pub(crate) fn canvas_template(
        &mut self,
        canvas: i32,
        [source_width, source_height]: [u32; 2],
        [width, height]: [u32; 2],
        dither: u32,
    ) -> Result<i32, Code> {
        let dither = match dither {
            0 => Dither::None,
            1 => Dither::Bayer,
            2 => Dither::FloydSteinberg,
            _ => return Err(Code::InvalidArgument),
        };
        let palette = self.canvases.get(canvas)?.palette.clone();
        let image = self.take_rgba(source_width, source_height)?;
        let small = if (width, height) == (source_width, source_height) {
            image
        } else {
            downscale(&image, width, height)?
        };
        let pixels = map_to_palette(&small, &palette, dither)?;
        self.canvases.insert(Canvas { pixels, palette })
    }

    /// Takes an RGBA image of `width` x `height` from the start of the byte input. The input
    /// is used up.
    fn take_rgba(&mut self, width: u32, height: u32) -> Result<RgbaBuffer, Code> {
        let mut bytes = std::mem::take(&mut self.input);
        let len = (width as usize * height as usize)
            .checked_mul(4)
            .ok_or(Code::InvalidArgument)?;
        if bytes.len() < len {
            return Err(Code::InvalidArgument);
        }
        bytes.truncate(len);
        Ok(RgbaBuffer::from_bytes(width, height, bytes)?)
    }

    /// Puts the mask of a canvas shape into the output, one byte per pixel (1 usable, 0 not),
    /// row by row, and returns the length. `shape` is 0 for full, 1 for square, 2 for circle
    /// and 3 for triangle.
    pub(crate) fn mask(&mut self, width: u32, height: u32, shape: u32) -> Result<i32, Code> {
        let shape = match shape {
            0 => Shape::Full,
            1 => Shape::Square,
            2 => Shape::Circle,
            3 => Shape::Triangle,
            _ => return Err(Code::InvalidArgument),
        };
        let mask = Mask::new(width, height, shape)?;
        put_bytes(&mut self.output, mask.as_bytes())
    }

    /// Puts the mask of the RGBA image in the byte input into the output, like [`Self::mask`]:
    /// a pixel is usable when its alpha is 128 or more. The input is used up.
    pub(crate) fn mask_from_alpha(&mut self, width: u32, height: u32) -> Result<i32, Code> {
        let mask = Mask::from_alpha(&self.take_rgba(width, height)?)?;
        put_bytes(&mut self.output, mask.as_bytes())
    }

    /// Reads a palette file from the first `len` bytes of the byte input, UTF-8 text in any
    /// format that `palette_file::read` detects. Puts the colors as RGBA bytes into the output
    /// and returns their length. A file error puts its message into the output instead.
    pub(crate) fn palette_read(&mut self, len: u32) -> Result<i32, Code> {
        let text =
            std::str::from_utf8(self.input_prefix(len)?).map_err(|_| Code::InvalidArgument)?;
        match palette_file::read(text) {
            Ok(palette) => put_palette(&mut self.output, &palette),
            Err(error) => Err(self.palette_file_error(&error)),
        }
    }

    /// Writes the first `colors` RGBA colors of the byte input as a palette file and puts its
    /// UTF-8 text into the output. `format` is 0 for HEX, 1 for GPL and 2 for PAL. For GPL the
    /// `name_len` bytes after the colors are the palette name, UTF-8; other formats ignore it.
    pub(crate) fn palette_write(
        &mut self,
        format: u32,
        colors: u32,
        name_len: u32,
    ) -> Result<i32, Code> {
        let palette = self.input_palette(colors)?;
        let text = match format {
            0 => palette_file::write_hex(&palette),
            1 => {
                let start = colors as usize * 4;
                let end = start
                    .checked_add(name_len as usize)
                    .ok_or(Code::InvalidArgument)?;
                let name = self.input.get(start..end).ok_or(Code::InvalidArgument)?;
                let name = std::str::from_utf8(name).map_err(|_| Code::InvalidArgument)?;
                palette_file::write_gpl(&palette, name)
            }
            2 => palette_file::write_pal(&palette)
                .map_err(|error| self.palette_file_error(&error))?,
            _ => return Err(Code::InvalidArgument),
        };
        self.output = text.into_bytes();
        output_len(&self.output)
    }

    /// Puts the message of a palette file error into the output and returns its code.
    fn palette_file_error(&mut self, error: &PaletteFileError) -> Code {
        self.output = error.to_string().into_bytes();
        Code::InvalidPaletteFile
    }

    /// Compares `canvas` with the canvas `template` placed at (`x`, `y`). `skip` is a palette
    /// index of the template that does not count, or 256 for none. Puts the matched and total
    /// counts, then x, y and index of every remaining pixel into the word output, and returns
    /// the number of words.
    pub(crate) fn canvas_progress(
        &mut self,
        canvas: i32,
        template: i32,
        [x, y]: [u32; 2],
        skip: u32,
    ) -> Result<i32, Code> {
        let target = &self.canvases.get(canvas)?.pixels;
        let image = &self.canvases.get(template)?.pixels;
        let progress = placed(image, [x, y], skip)?.progress(target);
        let counts = [progress.matched, progress.total].map(u32::try_from);
        let [Ok(matched), Ok(total)] = counts else {
            return Err(Code::OutOfMemory);
        };
        put_changes(
            &mut self.word_output,
            &[matched, total],
            &progress.remaining,
        )
    }

    /// Finds the pixels of `canvas` that matched the canvas `template` at (`x`, `y`) in an
    /// earlier snapshot and differ now. The snapshot is the byte input, exactly
    /// `width * height` palette indices row by row; it is used up. Puts x, y and template
    /// index of every damaged pixel into the word output and returns the number of words.
    pub(crate) fn canvas_damage(
        &mut self,
        canvas: i32,
        template: i32,
        [x, y]: [u32; 2],
        skip: u32,
    ) -> Result<i32, Code> {
        let after = &self.canvases.get(canvas)?.pixels;
        let image = &self.canvases.get(template)?.pixels;
        let template = placed(image, [x, y], skip)?;
        let (width, height) = (after.width(), after.height());
        let before = IndexedBuffer::from_pixels(width, height, std::mem::take(&mut self.input))
            .map_err(|_| Code::InvalidArgument)?;
        let changes = template.damage(&before, after)?;
        put_changes(&mut self.word_output, &[], &changes)
    }

    /// Puts the pixels of the line from (`x0`, `y0`) to (`x1`, `y1`), both included, into the
    /// word output as x, y pairs in drawing order, and returns the number of words.
    pub(crate) fn line(&mut self, [x0, y0, x1, y1]: [u32; 4]) -> Result<i32, Code> {
        let pixels = line((x0, y0), (x1, y1));
        let len = pixels
            .size_hint()
            .1
            .and_then(|len| len.checked_mul(2))
            .ok_or(Code::OutOfMemory)?;
        self.word_output.clear();
        self.word_output
            .try_reserve_exact(len)
            .map_err(|_| Code::OutOfMemory)?;
        for (x, y) in pixels {
            self.word_output.extend_from_slice(&[x, y]);
        }
        output_len(&self.word_output)
    }

    /// Decodes any PNG from the first `len` bytes of the byte input. Puts its width and height
    /// as little-endian `u32`, then its RGBA bytes, into the output and returns the length.
    pub(crate) fn decode_png(&mut self, len: u32) -> Result<i32, Code> {
        let image = png::decode_rgba(self.input_prefix(len)?).map_err(|_| Code::InvalidPng)?;
        let bytes = image.as_bytes();
        self.output.clear();
        self.output
            .try_reserve_exact(8 + bytes.len())
            .map_err(|_| Code::OutOfMemory)?;
        self.output.extend(image.width().to_le_bytes());
        self.output.extend(image.height().to_le_bytes());
        self.output.extend(bytes);
        output_len(&self.output)
    }
}

impl Canvas {
    pub(crate) fn width(&self) -> u32 {
        self.pixels.width()
    }

    pub(crate) fn height(&self) -> u32 {
        self.pixels.height()
    }

    pub(crate) fn get(&self, x: u32, y: u32) -> Result<u8, Code> {
        self.pixels.get(x, y).ok_or(Code::OutOfBounds)
    }
}

fn resize<T: Copy + Default>(buffer: &mut Vec<T>, len: usize) -> Result<(), Code> {
    buffer.clear();
    buffer
        .try_reserve_exact(len)
        .map_err(|_| Code::OutOfMemory)?;
    buffer.resize(len, T::default());
    Ok(())
}

/// Returns the length of an output as an `i32`, the type exported functions return.
fn output_len<T>(output: &[T]) -> Result<i32, Code> {
    i32::try_from(output.len()).map_err(|_| Code::OutOfMemory)
}

/// Replaces `output` with a copy of `bytes` and returns the length.
fn put_bytes(output: &mut Vec<u8>, bytes: &[u8]) -> Result<i32, Code> {
    output.clear();
    output
        .try_reserve_exact(bytes.len())
        .map_err(|_| Code::OutOfMemory)?;
    output.extend_from_slice(bytes);
    output_len(output)
}

/// Replaces `output` with the colors of `palette`, 4 bytes (RGBA) each, and returns the length.
fn put_palette(output: &mut Vec<u8>, palette: &Palette) -> Result<i32, Code> {
    output.clear();
    for c in palette.colors() {
        output.extend_from_slice(&[c.r, c.g, c.b, c.a]);
    }
    output_len(output)
}

/// Replaces `output` with `head`, then x, y and index of every change, and returns the number
/// of words.
fn put_changes(output: &mut Vec<u32>, head: &[u32], changes: &[PixelChange]) -> Result<i32, Code> {
    let len = changes
        .len()
        .checked_mul(3)
        .and_then(|len| len.checked_add(head.len()))
        .ok_or(Code::OutOfMemory)?;
    output.clear();
    output
        .try_reserve_exact(len)
        .map_err(|_| Code::OutOfMemory)?;
    output.extend_from_slice(head);
    for change in changes {
        output.extend_from_slice(&[change.x, change.y, u32::from(change.index)]);
    }
    output_len(output)
}

/// A template placed at (`x`, `y`). `skip` is a palette index that does not count, or 256 for
/// none.
fn placed(image: &IndexedBuffer, [x, y]: [u32; 2], skip: u32) -> Result<Template<'_>, Code> {
    let template = Template::new(image, x, y);
    match skip {
        256 => Ok(template),
        _ => Ok(template.skip(u8::try_from(skip).map_err(|_| Code::InvalidArgument)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    fn state_with_canvas(width: u32, height: u32) -> (State, i32) {
        let mut state = State::new();
        state.input(8).unwrap();
        state.input[..8].copy_from_slice(&[BLACK, WHITE].concat());
        let canvas = state.canvas_new(width, height, 2).unwrap();
        (state, canvas)
    }

    fn apply(state: &mut State, canvas: i32, changes: &[u32]) -> Result<i32, Code> {
        state.words(changes.len() as u32).unwrap();
        state.words.copy_from_slice(changes);
        state.canvas_apply(canvas, changes.len() as u32 / 3)
    }

    fn output_words(state: &State) -> Vec<u32> {
        let (words, _) = state.output.as_chunks::<4>();
        words.iter().map(|&w| u32::from_le_bytes(w)).collect()
    }

    #[test]
    fn apply_returns_the_rectangle_of_the_batch() {
        let (mut state, canvas) = state_with_canvas(8, 6);

        assert_eq!(
            apply(&mut state, canvas, &[2, 1, 1, 5, 3, 1, 4, 4, 0]),
            Ok(1)
        );

        assert_eq!(output_words(&state), [2, 1, 4, 4]);
        let target = state.canvas(canvas).unwrap();
        assert_eq!((target.get(2, 1), target.get(5, 3)), (Ok(1), Ok(1)));
        assert_eq!(apply(&mut state, canvas, &[]), Ok(0));
    }

    #[test]
    fn an_invalid_change_rejects_the_whole_batch() {
        let (mut state, canvas) = state_with_canvas(4, 4);

        assert_eq!(
            apply(&mut state, canvas, &[0, 0, 1, 4, 0, 1]),
            Err(Code::OutOfBounds)
        );
        assert_eq!(
            apply(&mut state, canvas, &[0, 0, 1, 1, 1, 2]),
            Err(Code::IndexOutOfPalette)
        );
        assert_eq!(state.canvas(canvas).unwrap().get(0, 0), Ok(0));
        assert_eq!(state.canvas_apply(canvas, 100), Err(Code::InvalidArgument));
    }

    #[test]
    fn rgba_covers_the_rectangle_row_by_row() {
        let (mut state, canvas) = state_with_canvas(3, 2);
        apply(&mut state, canvas, &[1, 0, 1, 2, 1, 1]).unwrap();

        assert_eq!(state.canvas_rgba(canvas, [1, 0, 2, 2]), Ok(16));
        assert_eq!(state.output, [WHITE, BLACK, BLACK, WHITE].concat());
        assert_eq!(
            state.canvas_rgba(canvas, [2, 0, 2, 1]),
            Err(Code::OutOfBounds)
        );
        assert_eq!(
            state.canvas_rgba(canvas, [0, 0, 0, 1]),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_rgba(canvas, [u32::MAX, 0, 2, 1]),
            Err(Code::OutOfBounds)
        );
    }

    #[test]
    fn png_round_trip() {
        let (mut state, canvas) = state_with_canvas(5, 3);
        apply(&mut state, canvas, &[4, 2, 1]).unwrap();
        let len = state.canvas_encode_png(canvas).unwrap();
        let png = state.output.clone();

        state.input(len as u32).unwrap();
        state.input.copy_from_slice(&png);
        let copy = state.canvas_decode_png(len as u32).unwrap();

        assert_eq!(
            state.canvas(copy).unwrap().pixels,
            state.canvas(canvas).unwrap().pixels
        );
        assert_eq!(state.canvas_palette(copy), Ok(8));
        assert_eq!(state.output, [BLACK, WHITE].concat());

        state.input(4).unwrap();
        assert_eq!(state.canvas_decode_png(4), Err(Code::InvalidPng));
        assert_eq!(state.decode_png(4), Err(Code::InvalidPng));
        assert_eq!(state.canvas_decode_png(5), Err(Code::InvalidArgument));
    }

    #[test]
    fn template_maps_an_image_to_the_canvas_palette() {
        let (mut state, canvas) = state_with_canvas(1, 1);
        // A 4x2 image: dark on the left half, light on the right half.
        let dark = [30, 30, 30, 255];
        let light = [220, 220, 220, 255];
        let image = [dark, dark, light, light, dark, dark, light, light].concat();
        state.input(32).unwrap();
        state.input.copy_from_slice(&image);

        let template = state.canvas_template(canvas, [4, 2], [2, 1], 0).unwrap();

        let target = state.canvas(template).unwrap();
        assert_eq!((target.width(), target.height()), (2, 1));
        assert_eq!((target.get(0, 0), target.get(1, 0)), (Ok(0), Ok(1)));
        // The input is used up.
        assert_eq!(
            state.canvas_template(canvas, [4, 2], [2, 1], 0),
            Err(Code::InvalidArgument)
        );
        state.input(32).unwrap();
        assert_eq!(
            state.canvas_template(canvas, [4, 2], [2, 1], 3),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_template(canvas, [4, 2], [8, 1], 0),
            Err(Code::InvalidArgument)
        );
    }

    #[test]
    fn freed_canvases_are_gone() {
        let (mut state, canvas) = state_with_canvas(2, 2);
        assert_eq!(state.free(canvas), Ok(0));
        assert_eq!(state.free(canvas), Err(Code::InvalidHandle));
        assert_eq!(
            state.canvas_rgba(canvas, [0, 0, 1, 1]),
            Err(Code::InvalidHandle)
        );
        assert!(state.canvas_pixels(canvas).is_err());
    }

    #[test]
    fn bad_palettes_and_sizes_are_errors() {
        let mut state = State::new();
        state.input(4).unwrap();
        assert_eq!(state.canvas_new(2, 2, 0), Err(Code::InvalidPalette));
        assert_eq!(state.canvas_new(2, 2, 2), Err(Code::InvalidArgument));
        assert_eq!(state.canvas_new(0, 2, 1), Err(Code::InvalidArgument));
        assert_eq!(state.canvas_new(2, 2, u32::MAX), Err(Code::InvalidArgument));
    }

    fn set_input(state: &mut State, bytes: &[u8]) {
        state.input(bytes.len() as u32).unwrap();
        state.input.copy_from_slice(bytes);
    }

    #[test]
    fn masks_match_the_engine() {
        let mut state = State::new();
        for (code, shape) in [Shape::Full, Shape::Square, Shape::Circle, Shape::Triangle]
            .into_iter()
            .enumerate()
        {
            assert_eq!(state.mask(7, 5, code as u32), Ok(35));
            assert_eq!(state.output, Mask::new(7, 5, shape).unwrap().as_bytes());
        }
        assert_eq!(state.mask(7, 5, 4), Err(Code::InvalidArgument));
        assert_eq!(state.mask(0, 5, 0), Err(Code::InvalidArgument));
        assert_eq!(state.mask(u32::MAX, u32::MAX, 0), Err(Code::OutOfMemory));
    }

    #[test]
    fn mask_from_alpha_uses_up_the_input() {
        let mut state = State::new();
        set_input(
            &mut state,
            &[[0, 0, 0, 127], [9, 9, 9, 128], WHITE].concat(),
        );

        assert_eq!(state.mask_from_alpha(3, 1), Ok(3));
        assert_eq!(state.output, [0, 1, 1]);
        assert_eq!(state.mask_from_alpha(3, 1), Err(Code::InvalidArgument));
    }

    #[test]
    fn palette_files_round_trip() {
        let mut state = State::new();
        set_input(&mut state, b"GIMP Palette\n#\n0 0 0\n255 255 255 white\n");
        assert_eq!(state.palette_read(state.input.len() as u32), Ok(8));
        assert_eq!(state.output, [BLACK, WHITE].concat());

        let colors = [BLACK, WHITE].concat();
        set_input(&mut state, &colors);
        let len = state.palette_write(0, 2, 0).unwrap();
        assert_eq!(&state.output[..len as usize], b"000000\nffffff\n");
        assert_eq!(state.palette_write(2, 2, 0), Ok(39));
        assert!(state.output.starts_with(b"JASC-PAL\r\n"));

        set_input(
            &mut state,
            &[colors.as_slice(), "Zw\u{f6}lf".as_bytes()].concat(),
        );
        let len = state.palette_write(1, 2, 6).unwrap() as usize;
        let text = std::str::from_utf8(&state.output[..len]).unwrap();
        assert!(
            text.starts_with("GIMP Palette\nName: Zw\u{f6}lf\n"),
            "{text}"
        );
        assert_eq!(state.palette_write(1, 2, 7), Err(Code::InvalidArgument));
        assert_eq!(state.palette_write(3, 2, 0), Err(Code::InvalidArgument));
        assert_eq!(state.palette_write(0, 0, 0), Err(Code::InvalidPalette));
    }

    #[test]
    fn palette_file_errors_carry_a_message() {
        let mut state = State::new();
        set_input(&mut state, b"000000\nnot a color\n");
        assert_eq!(state.palette_read(18), Err(Code::InvalidPaletteFile));
        let message = String::from_utf8(state.output.clone()).unwrap();
        assert!(message.starts_with("HEX line 2 is not valid"), "{message}");

        set_input(&mut state, &[0, 0, 0, 128]);
        assert_eq!(state.palette_write(2, 1, 0), Err(Code::InvalidPaletteFile));
        assert!(state.output.starts_with(b"palette color 0 is not opaque"));

        set_input(&mut state, &[0xff, 0xfe]);
        assert_eq!(state.palette_read(2), Err(Code::InvalidArgument));
        assert_eq!(state.palette_read(3), Err(Code::InvalidArgument));
    }

    #[test]
    fn progress_lists_the_remaining_changes() {
        let (mut state, canvas) = state_with_canvas(4, 3);
        set_input(&mut state, &[BLACK, WHITE].concat());
        let template = state.canvas_new(2, 2, 2).unwrap();
        // The template is all 1 except its top left pixel, which is skipped.
        apply(&mut state, template, &[1, 0, 1, 0, 1, 1, 1, 1, 1]).unwrap();
        apply(&mut state, canvas, &[3, 1, 1]).unwrap();

        assert_eq!(
            state.canvas_progress(canvas, template, [2, 1], 0),
            Ok(2 + 6)
        );
        assert_eq!(state.word_output, [1, 3, 2, 2, 1, 3, 2, 1]);
        // Without the skip, the top left pixel counts and matches index 0.
        assert_eq!(
            state.canvas_progress(canvas, template, [2, 1], 256),
            Ok(2 + 6)
        );
        assert_eq!(state.word_output[..2], [2, 4]);
        // Outside the canvas nothing counts.
        assert_eq!(state.canvas_progress(canvas, template, [9, 9], 256), Ok(2));
        assert_eq!(state.word_output, [0, 0]);
        assert_eq!(
            state.canvas_progress(canvas, template, [0, 0], 257),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_progress(canvas, -1, [0, 0], 256),
            Err(Code::InvalidHandle)
        );
    }

    #[test]
    fn damage_compares_with_a_snapshot() {
        let (mut state, canvas) = state_with_canvas(3, 1);
        set_input(&mut state, &[BLACK, WHITE].concat());
        let template = state.canvas_new(2, 1, 2).unwrap();
        apply(&mut state, template, &[0, 0, 1, 1, 0, 1]).unwrap();
        apply(&mut state, canvas, &[1, 0, 1, 2, 0, 1]).unwrap();
        let before = state.canvas(canvas).unwrap().pixels.pixels().to_vec();
        apply(&mut state, canvas, &[2, 0, 0]).unwrap();

        set_input(&mut state, &before);
        assert_eq!(state.canvas_damage(canvas, template, [1, 0], 256), Ok(3));
        assert_eq!(state.word_output, [2, 0, 1]);
        for wrong in [&before[..2], &[0; 4][..]] {
            set_input(&mut state, wrong);
            assert_eq!(
                state.canvas_damage(canvas, template, [1, 0], 256),
                Err(Code::InvalidArgument)
            );
        }
    }

    #[test]
    fn lines_are_x_y_pairs() {
        let mut state = State::new();
        assert_eq!(state.line([4, 2, 0, 0]), Ok(10));
        assert_eq!(state.word_output, [4, 2, 3, 1, 2, 1, 1, 0, 0, 0]);
        assert_eq!(state.line([5, 5, 5, 5]), Ok(2));
        assert_eq!(state.line([0, 0, u32::MAX, 0]), Err(Code::OutOfMemory));
    }
}
