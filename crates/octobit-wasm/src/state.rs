//! Everything the exported functions do, as safe Rust that tests can call directly.

use octobit_core::{IndexedBuffer, Palette, Rgba8, RgbaBuffer, png};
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
/// length. All three buffers live until the next call that uses them.
pub(crate) struct State {
    canvases: Table<Canvas>,
    input: Vec<u8>,
    words: Vec<u32>,
    output: Vec<u8>,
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

    fn input_prefix(&self, len: u32) -> Result<&[u8], Code> {
        self.input.get(..len as usize).ok_or(Code::InvalidArgument)
    }

    /// Creates a canvas filled with index 0. The palette is the first `colors` RGBA colors of
    /// the byte input.
    pub(crate) fn canvas_new(&mut self, width: u32, height: u32, colors: u32) -> Result<i32, Code> {
        let bytes = self.input_prefix(colors.checked_mul(4).ok_or(Code::InvalidArgument)?)?;
        let (colors, _) = bytes.as_chunks::<4>();
        let palette = Palette::new(
            colors
                .iter()
                .map(|&[r, g, b, a]| Rgba8::new(r, g, b, a))
                .collect(),
        )?;
        let pixels = IndexedBuffer::new(width, height, 0)?;
        self.canvases.insert(Canvas { pixels, palette })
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
        let colors = self.canvases.get(canvas)?.palette.colors();
        self.output.clear();
        self.output
            .extend(colors.iter().flat_map(|c| [c.r, c.g, c.b, c.a]));
        output_len(&self.output)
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
        let mut bytes = std::mem::take(&mut self.input);
        let len = (source_width as usize * source_height as usize)
            .checked_mul(4)
            .ok_or(Code::InvalidArgument)?;
        if bytes.len() < len {
            return Err(Code::InvalidArgument);
        }
        bytes.truncate(len);
        let image = RgbaBuffer::from_bytes(source_width, source_height, bytes)?;
        let small = if (width, height) == (source_width, source_height) {
            image
        } else {
            downscale(&image, width, height)?
        };
        let pixels = map_to_palette(&small, &palette, dither)?;
        self.canvases.insert(Canvas { pixels, palette })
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

fn output_len(output: &[u8]) -> Result<i32, Code> {
    i32::try_from(output.len()).map_err(|_| Code::OutOfMemory)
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
}
