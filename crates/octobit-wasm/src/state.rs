//! Everything the exported functions do, as safe Rust that tests can call directly.

#[cfg(feature = "canvas")]
mod canvas;
#[cfg(feature = "document")]
mod document;
#[cfg(feature = "editor")]
mod editor;

#[cfg(feature = "canvas")]
pub(crate) use canvas::Canvas;

use octobit_core::{MAX_COLORS, Palette, Rgba8};

use crate::Code;
use crate::table::Table;

/// The state of one WebAssembly instance.
///
/// JavaScript writes input into `input` or `words` after asking for their address, then calls a
/// function that reads them. Functions that return bytes put them into `output` and return the
/// length; functions that return `u32` words put them into `word_output` and return the number
/// of words. All four buffers live until the next call that uses them.
pub(crate) struct State {
    #[cfg(feature = "canvas")]
    canvases: Table<Canvas>,
    #[cfg(feature = "document")]
    objects: Table<document::Object>,
    #[cfg(feature = "document")]
    infos: Table<document::OctoInfo>,
    /// The last composite, which JavaScript reads through a view, and the handle of the
    /// document or editor that made it.
    #[cfg(feature = "document")]
    picture: Option<(i32, octobit_core::RgbaBuffer)>,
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
            #[cfg(feature = "canvas")]
            canvases: Table::new(),
            #[cfg(feature = "document")]
            objects: Table::new(),
            #[cfg(feature = "document")]
            infos: Table::new(),
            #[cfg(feature = "document")]
            picture: None,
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

    /// Reads a palette from the first `colors` RGBA colors of the byte input.
    fn input_palette(&self, colors: u32) -> Result<Palette, Code> {
        self.input_palette_at(0, colors)
    }

    /// Reads a palette from `colors` RGBA colors of the byte input, starting at byte `start`.
    fn input_palette_at(&self, start: usize, colors: u32) -> Result<Palette, Code> {
        let end = start
            .checked_add(palette_len(colors)?)
            .ok_or(Code::InvalidArgument)?;
        let bytes = self.input.get(start..end).ok_or(Code::InvalidArgument)?;
        let (colors, _) = bytes.as_chunks::<4>();
        // Checked first, because a long list may not fit in memory twice.
        if colors.len() > MAX_COLORS {
            return Err(Code::InvalidPalette);
        }
        Ok(Palette::new(
            colors
                .iter()
                .map(|&[r, g, b, a]| Rgba8::new(r, g, b, a))
                .collect(),
        )?)
    }
}

/// The length in bytes of `colors` RGBA colors.
fn palette_len(colors: u32) -> Result<usize, Code> {
    (colors as usize)
        .checked_mul(4)
        .ok_or(Code::InvalidArgument)
}

/// Room for the small lists, strings and errors of one call, whose allocations nobody checks.
pub(crate) const SMALL: usize = 64 << 10;

/// Checks that `bytes` can be allocated now, so that small allocations of that size together
/// succeed after it.
#[inline(never)]
pub(crate) fn room(bytes: usize) -> Result<(), Code> {
    let mut block: Vec<u8> = Vec::new();
    reserve(&mut block, bytes)?;
    // Without this the compiler removes the allocation.
    std::hint::black_box(&mut block);
    Ok(())
}

/// Makes room for `len` more items.
fn reserve<T>(list: &mut Vec<T>, len: usize) -> Result<(), Code> {
    list.try_reserve(len).map_err(|_| Code::OutOfMemory)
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

/// Replaces `output` with the colors of `palette`, 4 bytes (RGBA) each, and returns the length.
fn put_palette(output: &mut Vec<u8>, palette: &Palette) -> Result<i32, Code> {
    output.clear();
    for c in palette.colors() {
        output.extend_from_slice(&[c.r, c.g, c.b, c.a]);
    }
    output_len(output)
}

/// Replaces `output` with the `len` words of `words` and returns the number of words.
fn put_words(
    output: &mut Vec<u32>,
    words: impl IntoIterator<Item = u32>,
    len: usize,
) -> Result<i32, Code> {
    output.clear();
    output
        .try_reserve_exact(len)
        .map_err(|_| Code::OutOfMemory)?;
    output.extend(words);
    output_len(output)
}
