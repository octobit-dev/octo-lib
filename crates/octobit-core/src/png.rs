//! PNG files. Requires the `png` feature, which is on by default.
//!
//! Indexed PNG keeps palette indices as they are, so a buffer and its palette survive a
//! round trip unchanged. It is also the smallest form of a canvas snapshot. RGBA PNG holds
//! any image, and [`decode_rgba`] reads every kind of PNG.

use std::borrow::Cow;
use std::fmt;
use std::io::{self, Cursor, Write};

use ::png::{BitDepth, ColorType, Decoder, Encoder, Limits, Reader, Transformations};

use crate::memory;
use crate::{BufferError, IndexedBuffer, Palette, PaletteError, Rgba8, RgbaBuffer};

/// Largest image this module reads or writes, in pixels: 64 Mi, for example 8192x8192.
/// Larger images are rejected before their pixels are allocated.
pub(crate) const MAX_DECODED_PIXELS: usize = 64 * 1024 * 1024;

/// Most bytes the decoder keeps besides the pixels, 64 MiB, the default of the `png` crate.
/// Of the chunks before the pixels only `eXIf` can be that long.
const MAX_METADATA: usize = 64 << 20;

/// Longest line of a file that is decoded, in bytes: 256 MiB, 64 Mi pixels of 8-bit RGBA.
/// The `png` crate keeps a few whole lines, and its limit does not count them: 16-bit RGBA
/// images of 2 to 4 long lines still take almost 2 GiB, and all others at most 1.25 GiB.
const MAX_LINE: u64 = 256 << 20;

/// Bytes of compressed pixels that the encoder collects for one chunk of the file.
const CHUNK: usize = 64 << 10;

/// What the encoder allocates besides a few lines: the state of the compressor, about
/// 320 KiB, two chunks and small lists.
const ENCODER: usize = 512 << 10;

/// What the decoder allocates besides lines, metadata and pixels.
const DECODER: usize = 256 << 10;

/// Errors from reading or writing PNG files.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PngError {
    /// A pixel holds an index that the palette does not have.
    IndexOutOfPalette {
        /// Column of the pixel.
        x: u32,
        /// Row of the pixel.
        y: u32,
        /// The index stored in the pixel.
        index: u8,
    },
    /// The PNG does not use indexed color.
    NotIndexed,
    /// The image has more than 64 Mi pixels, the most that is read or written.
    TooLarge {
        /// Width of the image.
        width: u32,
        /// Height of the image.
        height: u32,
    },
    /// The PNG is indexed and has no palette.
    Palette(PaletteError),
    /// The pixels, or what reading or writing them takes, do not fit in memory.
    Buffer(BufferError),
    /// The PNG codec failed, for example on malformed data such as a palette whose length is
    /// not a multiple of 3, or on a line that takes more than 256 MiB. Holds a message.
    Codec(String),
}

impl fmt::Display for PngError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IndexOutOfPalette { x, y, index } => {
                write!(f, "pixel ({x}, {y}) has index {index}, outside the palette")
            }
            Self::NotIndexed => write!(f, "the PNG does not use indexed color"),
            Self::TooLarge { width, height } => write!(
                f,
                "a {width}x{height} image has more than {MAX_DECODED_PIXELS} pixels"
            ),
            Self::Palette(error) => write!(f, "invalid PNG palette: {error}"),
            // The file can be fine, so the message does not blame it.
            Self::Buffer(error @ BufferError::TooLarge { .. }) => write!(f, "{error}"),
            Self::Buffer(error) => write!(f, "invalid PNG pixels: {error}"),
            Self::Codec(message) => write!(f, "PNG codec error: {message}"),
        }
    }
}

impl std::error::Error for PngError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Palette(error) => Some(error),
            Self::Buffer(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PaletteError> for PngError {
    fn from(error: PaletteError) -> Self {
        Self::Palette(error)
    }
}

impl From<BufferError> for PngError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}

fn codec(error: impl fmt::Display) -> PngError {
    PngError::Codec(error.to_string())
}

/// Encodes a buffer and its palette as an indexed PNG.
///
/// The PNG uses the smallest bit depth that fits the palette: 1 bit for up to 2 colors,
/// 2 bits for up to 4, 4 bits for up to 16 and 8 bits above that. Transparent palette
/// colors are stored in a `tRNS` chunk.
///
/// # Errors
///
/// Returns [`PngError::TooLarge`] for a buffer with more than 64 Mi pixels, which the
/// decoders refuse, [`PngError::IndexOutOfPalette`] for the first pixel whose index the
/// palette does not have, [`PngError::Buffer`] if memory runs out
/// and [`PngError::Codec`] if the PNG encoder fails.
pub fn encode_indexed(buffer: &IndexedBuffer, palette: &Palette) -> Result<Vec<u8>, PngError> {
    pixel_count(buffer.width(), buffer.height())?;
    let colors = palette.colors();
    if let Some(error) = first_index_outside(buffer, colors.len()) {
        return Err(error);
    }

    let depth = bit_depth(colors.len());
    let rgb: Vec<u8> = colors.iter().flat_map(|c| [c.r, c.g, c.b]).collect();
    let mut alpha: Vec<u8> = colors.iter().map(|c| c.a).collect();
    while alpha.last() == Some(&255) {
        alpha.pop();
    }

    let packed = pack(buffer, depth)?;
    encode(buffer.width(), buffer.height(), &packed, |encoder| {
        encoder.set_color(ColorType::Indexed);
        encoder.set_depth(depth);
        encoder.set_palette(rgb);
        if !alpha.is_empty() {
            encoder.set_trns(alpha);
        }
    })
}

/// Encodes `pixels`, whose format `setup` sets. The pixels go in line by line, because the
/// `png` crate compresses a whole image into a buffer that aborts when memory runs out.
fn encode(
    width: u32,
    height: u32,
    pixels: &[u8],
    setup: impl FnOnce(&mut Encoder<'_, &mut Output>),
) -> Result<Vec<u8>, PngError> {
    let line = pixels.len() / height as usize;
    let mut png = Output::default();
    let result = (|| {
        room(&[(1, ENCODER), (line, 4)], width, height)?;
        let mut encoder = Encoder::new(&mut png, width, height);
        setup(&mut encoder);
        let mut writer = encoder.write_header().map_err(codec)?;
        let mut stream = writer.stream_writer_with_size(CHUNK).map_err(codec)?;
        stream.write_all(pixels).map_err(codec)?;
        stream.finish().map_err(codec)?;
        writer.finish().map_err(codec)
    })();
    if png.full {
        return Err(BufferError::TooLarge { width, height }.into());
    }
    result.map(|()| png.bytes)
}

/// Checks that `parts`, as [`memory::room`] takes them, fit in memory while a `width` x
/// `height` image is read or written.
fn room(parts: &[(usize, usize)], width: u32, height: u32) -> Result<(), BufferError> {
    memory::room(parts).map_err(|_| BufferError::TooLarge { width, height })
}

/// The file being written. Writing fails when memory runs out, and from then on always,
/// because the encoder writes again when it is dropped.
#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    full: bool,
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // Doubling the buffer can fail where the exact size still fits.
        self.full = self.full
            || (self.bytes.try_reserve(bytes.len()).is_err()
                && self.bytes.try_reserve_exact(bytes.len()).is_err());
        if self.full {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Decodes an indexed PNG into a buffer and its palette, with indices exactly as stored.
///
/// Accepts indexed PNG of every bit depth: 1, 2, 4 and 8 bits per pixel. A `tRNS` chunk
/// with more entries than the palette is invalid and ignored, as libpng does, so every
/// color is opaque.
///
/// # Errors
///
/// Returns [`PngError::NotIndexed`] for other color types, [`PngError::TooLarge`] for
/// images with more than 64 Mi pixels, [`PngError::Palette`] if the palette is missing,
/// [`PngError::IndexOutOfPalette`] for a pixel outside the palette, [`PngError::Buffer`] if
/// memory runs out and [`PngError::Codec`] for malformed data, such as a palette whose length
/// is not a multiple of 3.
pub fn decode_indexed(png: &[u8]) -> Result<(IndexedBuffer, Palette), PngError> {
    let file = File::open(png)?;
    if file.color_type != ColorType::Indexed {
        return Err(PngError::NotIndexed);
    }
    file.read_indexed()
}

type PngReader<'a> = Reader<Cursor<&'a [u8]>>;

/// A PNG whose header is read.
struct File<'a> {
    decoder: Decoder<Cursor<&'a [u8]>>,
    width: u32,
    height: u32,
    color_type: ColorType,
    /// Bytes of one line of the file, without its filter byte.
    line: u64,
}

impl<'a> File<'a> {
    fn open(png: &'a [u8]) -> Result<Self, PngError> {
        // The size is not known yet, so the error reports that of the file.
        let len = u32::try_from(png.len()).unwrap_or(u32::MAX);
        room(&[(1, DECODER), (metadata_len(png), 4)], len, 1)?;
        let mut decoder = Decoder::new(Cursor::new(png));
        // Texts and color profiles are not used.
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let info = decoder.read_header_info().map_err(codec)?;
        let (width, height, color_type) = (info.width, info.height, info.color_type);
        // At most 64 bits per pixel, so this fits.
        let line = (u64::from(width) * info.bits_per_pixel() as u64).div_ceil(8);
        Ok(Self {
            decoder,
            width,
            height,
            color_type,
            line,
        })
    }

    /// Checks the size and reads up to the pixels, to be decoded with `transformations`.
    fn start(mut self, transformations: Transformations) -> Result<PngReader<'a>, PngError> {
        pixel_count(self.width, self.height)?;
        if self.line > MAX_LINE {
            return Err(codec(format_args!(
                "a line takes {} bytes, more than {MAX_LINE}",
                self.line
            )));
        }
        // The decoder counts one output line and the metadata it keeps against its limit.
        // The line has at most 64 Mi pixels of 4 bytes, so this fits in 32 bits.
        self.decoder.set_limits(Limits {
            bytes: self.width as usize * 4 + MAX_METADATA,
        });
        self.decoder.set_transformations(transformations);
        self.decoder.read_info().map_err(codec)
    }

    /// Decodes an indexed image and checks its pixels against its palette.
    fn read_indexed(self) -> Result<(IndexedBuffer, Palette), PngError> {
        let (width, height) = (self.width, self.height);
        let reader = self.start(Transformations::IDENTITY)?;
        let info = reader.info();
        let palette = palette_from_chunks(info.palette.as_deref(), info.trns.as_deref())?;
        let depth = info.bit_depth;
        let pixels = unpack(read_pixels(reader)?, width, height, depth)?;
        let buffer = IndexedBuffer::from_pixels(width, height, pixels)?;
        if let Some(error) = first_index_outside(&buffer, palette.colors().len()) {
            return Err(error);
        }
        Ok((buffer, palette))
    }
}

/// Decodes the pixels, all lines one after the other.
fn read_pixels(mut reader: PngReader<'_>) -> Result<Vec<u8>, PngError> {
    let (width, height) = (reader.info().width, reader.info().height);
    let len = reader
        .output_buffer_size()
        .ok_or(PngError::TooLarge { width, height })?;
    let mut raw = reserve(len, width, height)?;
    room(&line_buffers(reader.info()), width, height)?;
    raw.resize(len, 0);
    reader.next_frame(&mut raw).map_err(codec)?;
    Ok(raw)
}

/// Returns the length of the chunks before the pixels that the decoder keeps, as the file
/// tells it. A file that tells it wrong is not longer than its bytes.
fn metadata_len(png: &[u8]) -> usize {
    let mut rest = png.get(8..).unwrap_or_default();
    let mut total = 0;
    while let Some((head, tail)) = rest.split_first_chunk::<8>() {
        let &[a, b, c, d, ref kind @ ..] = head;
        if kind == b"IDAT" {
            break;
        }
        let len = (u32::from_be_bytes([a, b, c, d]) as usize).min(tail.len());
        // The decoder is told to skip these.
        if !matches!(kind, b"tEXt" | b"zTXt" | b"iTXt" | b"iCCP") {
            total += len;
        }
        // The CRC follows the data.
        rest = tail.get(len.saturating_add(4)..).unwrap_or_default();
    }
    total
}

/// Returns an upper bound for what the decoder allocates while it reads pixels, as
/// [`memory::room`] takes it. It keeps some inflated lines, at least 128 KiB, and doubles that
/// buffer as it fills, but never keeps more than the image.
fn line_buffers(info: &::png::Info<'_>) -> [(usize, usize); 3] {
    // [`File::start`] refuses lines above 256 MiB, so this fits.
    let line = (u64::from(info.width) * info.bits_per_pixel() as u64).div_ceil(8) as usize;
    // An interlaced image has 7 passes, each with a partial line and filter bytes.
    let rows = info.height as usize + 7;
    let window = (128 << 10) / (line + 4) + 7;
    [
        (line + 4, 1),
        (3 * (line + 4), rows.min(window)),
        (3, 48 << 10),
    ]
}

/// Returns an empty buffer with room for `len` bytes of a `width` x `height` image.
fn reserve(len: usize, width: u32, height: u32) -> Result<Vec<u8>, BufferError> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| BufferError::TooLarge { width, height })?;
    Ok(bytes)
}

/// Encodes a buffer as an 8-bit RGBA PNG.
///
/// # Errors
///
/// Returns [`PngError::TooLarge`] for a buffer with more than 64 Mi pixels, which
/// [`decode_rgba`] refuses, [`PngError::Buffer`] if memory runs out and [`PngError::Codec`]
/// if the PNG encoder fails.
pub fn encode_rgba(buffer: &RgbaBuffer) -> Result<Vec<u8>, PngError> {
    pixel_count(buffer.width(), buffer.height())?;
    encode(
        buffer.width(),
        buffer.height(),
        buffer.as_bytes(),
        |encoder| {
            encoder.set_color(ColorType::Rgba);
            encoder.set_depth(BitDepth::Eight);
        },
    )
}

/// Decodes a PNG of any color type and bit depth into an RGBA buffer.
///
/// Indexed and grayscale images are expanded, 16-bit samples keep their high byte and images
/// without alpha become opaque. Colors are taken as stored: gamma and color profile chunks
/// are ignored. An indexed image is read as [`decode_indexed`] reads it.
///
/// # Errors
///
/// Returns [`PngError::TooLarge`] for images with more than 64 Mi pixels,
/// [`PngError::Palette`] for an indexed image without a palette,
/// [`PngError::IndexOutOfPalette`] for a pixel outside the palette, [`PngError::Buffer`] if
/// memory runs out and [`PngError::Codec`] for malformed data, such as a palette whose length
/// is not a multiple of 3, and for a line that takes more than 256 MiB, which only 16-bit
/// images wider than 32 Mi pixels have.
pub fn decode_rgba(png: &[u8]) -> Result<RgbaBuffer, PngError> {
    let file = File::open(png)?;
    let (width, height) = (file.width, file.height);
    if file.color_type == ColorType::Indexed {
        let (buffer, palette) = file.read_indexed()?;
        return colors_of(&buffer, &palette);
    }
    // ALPHA expands grayscale and RGB images and adds an alpha channel, so the output is
    // 8-bit RGBA or 8-bit grayscale with alpha.
    let reader = file.start(Transformations::ALPHA | Transformations::STRIP_16)?;
    let format = reader.output_color_type();
    let raw = read_pixels(reader)?;
    let bytes = match format {
        (ColorType::Rgba, BitDepth::Eight) => raw,
        (ColorType::GrayscaleAlpha, BitDepth::Eight) => {
            // Two bytes per pixel become four.
            let mut bytes = reserve(raw.len() * 2, width, height)?;
            for &[gray, alpha] in raw.as_chunks::<2>().0 {
                bytes.extend_from_slice(&[gray, gray, gray, alpha]);
            }
            bytes
        }
        other => return Err(codec(format!("unexpected decoder output {other:?}"))),
    };
    Ok(RgbaBuffer::from_bytes(width, height, bytes)?)
}

/// Returns the colors of a buffer whose indices are all in the palette.
fn colors_of(buffer: &IndexedBuffer, palette: &Palette) -> Result<RgbaBuffer, PngError> {
    let mut table = [[0; 4]; 256];
    for (entry, c) in table.iter_mut().zip(palette.colors()) {
        *entry = [c.r, c.g, c.b, c.a];
    }
    let mut out = RgbaBuffer::new(buffer.width(), buffer.height(), Rgba8::TRANSPARENT)?;
    let pixels = out.as_bytes_mut().as_chunks_mut::<4>().0;
    for (pixel, &index) in pixels.iter_mut().zip(buffer.pixels()) {
        *pixel = table[usize::from(index)];
    }
    Ok(out)
}

/// Returns the number of pixels, at most [`MAX_DECODED_PIXELS`].
fn pixel_count(width: u32, height: u32) -> Result<usize, PngError> {
    (width as usize)
        .checked_mul(height as usize)
        .filter(|&count| count <= MAX_DECODED_PIXELS)
        .ok_or(PngError::TooLarge { width, height })
}

fn palette_from_chunks(rgb: Option<&[u8]>, alpha: Option<&[u8]>) -> Result<Palette, PngError> {
    let (rgb, rest) = rgb.unwrap_or_default().as_chunks::<3>();
    if !rest.is_empty() {
        let len = rgb.len() * 3 + rest.len();
        return Err(codec(format_args!(
            "the palette has {len} bytes, not a multiple of 3"
        )));
    }
    // The specification forbids more alpha values than colors. Like libpng, ignore such a
    // chunk as a whole.
    let alpha = alpha
        .filter(|alpha| alpha.len() <= rgb.len())
        .unwrap_or_default();
    let colors = rgb
        .iter()
        .enumerate()
        .map(|(i, &[r, g, b])| Rgba8::new(r, g, b, alpha.get(i).copied().unwrap_or(255)))
        .collect();
    Ok(Palette::new(colors)?)
}

fn first_index_outside(buffer: &IndexedBuffer, palette_len: usize) -> Option<PngError> {
    // The maximum is much faster than a search, and valid images need nothing else.
    let max = buffer
        .pixels()
        .iter()
        .fold(0, |max: u8, &index| max.max(index));
    if usize::from(max) < palette_len {
        return None;
    }
    let width = buffer.width() as usize;
    let (position, &index) = buffer
        .pixels()
        .iter()
        .enumerate()
        .find(|&(_, &index)| usize::from(index) >= palette_len)?;
    Some(PngError::IndexOutOfPalette {
        x: (position % width) as u32,
        y: (position / width) as u32,
        index,
    })
}

fn bit_depth(palette_len: usize) -> BitDepth {
    match palette_len {
        0..=2 => BitDepth::One,
        3..=4 => BitDepth::Two,
        5..=16 => BitDepth::Four,
        _ => BitDepth::Eight,
    }
}

/// Packs indices into PNG rows: several pixels per byte below 8 bits, the leftmost pixel in
/// the highest bits, each row padded to a whole byte.
fn pack(buffer: &IndexedBuffer, depth: BitDepth) -> Result<Cow<'_, [u8]>, PngError> {
    let bits = depth as usize;
    if bits == 8 {
        return Ok(Cow::Borrowed(buffer.pixels()));
    }
    let per_byte = 8 / bits;
    let width = buffer.width() as usize;
    let row_len = width.div_ceil(per_byte);
    let len = row_len * buffer.height() as usize;
    let mut packed = reserve(len, buffer.width(), buffer.height())?;
    packed.resize(len, 0);
    for (row, out) in buffer
        .pixels()
        .chunks_exact(width)
        .zip(packed.chunks_exact_mut(row_len))
    {
        for (x, &index) in row.iter().enumerate() {
            let shift = 8 - bits * (x % per_byte + 1);
            out[x / per_byte] |= index << shift;
        }
    }
    Ok(Cow::Owned(packed))
}

/// Reverses [`pack`]: one index per byte from packed PNG rows.
fn unpack(raw: Vec<u8>, width: u32, height: u32, depth: BitDepth) -> Result<Vec<u8>, PngError> {
    let spread = match depth {
        BitDepth::One => spread::<8>,
        BitDepth::Two => spread::<4>,
        BitDepth::Four => spread::<2>,
        BitDepth::Eight | BitDepth::Sixteen => return Ok(raw),
    };
    let mut pixels = reserve(pixel_count(width, height)?, width, height)?;
    spread(&raw, width as usize, &mut pixels);
    Ok(pixels)
}

/// Appends the pixels of packed rows, `N` to a byte, with a table of the pixels of each byte.
fn spread<const N: usize>(raw: &[u8], width: usize, pixels: &mut Vec<u8>) {
    let bits = 8 / N;
    let mask = (1 << bits) - 1;
    let table: [[u8; N]; 256] = std::array::from_fn(|byte| {
        std::array::from_fn(|i| ((byte >> (8 - bits * (i + 1))) & mask) as u8)
    });
    for row in raw.chunks_exact(width.div_ceil(N)) {
        let (whole, last) = row.split_at(width / N);
        for &byte in whole {
            pixels.extend_from_slice(&table[usize::from(byte)]);
        }
        if let Some(&byte) = last.first() {
            pixels.extend_from_slice(&table[usize::from(byte)][..width % N]);
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    fn raw_png(
        size: (u32, u32),
        color: ColorType,
        depth: BitDepth,
        chunks: (&[u8], &[u8]),
        data: &[u8],
    ) -> Vec<u8> {
        let (palette, trns) = chunks;
        let mut png = Vec::new();
        let mut encoder = Encoder::new(&mut png, size.0, size.1);
        encoder.set_color(color);
        encoder.set_depth(depth);
        if !palette.is_empty() {
            encoder.set_palette(palette.to_vec());
        }
        if !trns.is_empty() {
            encoder.set_trns(trns.to_vec());
        }
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        writer.finish().unwrap();
        png
    }

    fn png_info(png: &[u8]) -> (BitDepth, bool) {
        let reader = Decoder::new(Cursor::new(png)).read_info().unwrap();
        (reader.info().bit_depth, reader.info().trns.is_some())
    }

    fn palette_of(len: usize) -> Palette {
        Palette::new((0..len).map(|i| Rgba8::opaque(i as u8, 0, 0)).collect()).unwrap()
    }

    #[test]
    fn uses_the_smallest_bit_depth_for_the_palette() {
        let buffer = IndexedBuffer::new(5, 3, 0).unwrap();

        for (len, depth) in [
            (2, BitDepth::One),
            (4, BitDepth::Two),
            (16, BitDepth::Four),
            (17, BitDepth::Eight),
            (256, BitDepth::Eight),
        ] {
            let png = encode_indexed(&buffer, &palette_of(len)).unwrap();
            assert_eq!(png_info(&png).0, depth, "palette of {len} colors");
        }
    }

    #[test]
    fn writes_transparency_only_when_needed() {
        let buffer = IndexedBuffer::new(2, 2, 0).unwrap();
        let opaque = palette_of(3);
        let transparent = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(1, 2, 3)]).unwrap();

        assert!(!png_info(&encode_indexed(&buffer, &opaque).unwrap()).1);
        assert!(png_info(&encode_indexed(&buffer, &transparent).unwrap()).1);
    }

    #[test]
    fn encode_rejects_indices_outside_the_palette() {
        let mut buffer = IndexedBuffer::new(3, 2, 0).unwrap();
        buffer.set(1, 1, 2).unwrap();

        assert_eq!(
            encode_indexed(&buffer, &palette_of(2)),
            Err(PngError::IndexOutOfPalette {
                x: 1,
                y: 1,
                index: 2
            })
        );
    }

    #[test]
    fn decode_rejects_indices_outside_the_palette() {
        let palette = [0, 0, 0, 255, 255, 255];
        let png = raw_png(
            (2, 1),
            ColorType::Indexed,
            BitDepth::Eight,
            (&palette, &[]),
            &[1, 5],
        );

        assert_eq!(
            decode_indexed(&png),
            Err(PngError::IndexOutOfPalette {
                x: 1,
                y: 0,
                index: 5
            })
        );
    }

    #[test]
    fn decode_rejects_other_color_types() {
        let png = raw_png(
            (1, 1),
            ColorType::Rgb,
            BitDepth::Eight,
            (&[], &[]),
            &[1, 2, 3],
        );

        assert_eq!(decode_indexed(&png), Err(PngError::NotIndexed));
    }

    #[test]
    fn decode_rejects_malformed_data() {
        assert!(matches!(
            decode_indexed(b"not a png"),
            Err(PngError::Codec(_))
        ));
    }

    #[test]
    fn decode_rejects_images_above_the_pixel_limit() {
        assert_eq!(pixel_count(8192, 8192), Ok(8192 * 8192));
        assert_eq!(
            pixel_count(8192, 8193),
            Err(PngError::TooLarge {
                width: 8192,
                height: 8193
            })
        );
    }

    /// A one-line PNG of zeros, encoded fast.
    fn long_line(width: usize, color: ColorType, depth: BitDepth) -> Vec<u8> {
        let mut png = Vec::new();
        let mut encoder = Encoder::new(&mut png, width as u32, 1);
        encoder.set_color(color);
        encoder.set_depth(depth);
        encoder.set_compression(::png::Compression::Fastest);
        encoder.set_filter(::png::Filter::NoFilter);
        if color == ColorType::Indexed {
            encoder.set_palette(vec![1, 2, 3]);
        }
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&vec![0; width * color.samples() * depth as usize / 8])
            .unwrap();
        writer.finish().unwrap();
        png
    }

    /// Lines longer than 64 MiB of output decode.
    #[test]
    fn long_lines_decode() {
        let width = (16 << 20) + 1;
        let rgba = decode_rgba(&long_line(width, ColorType::Rgba, BitDepth::Eight)).unwrap();
        assert_eq!((rgba.width() as usize, rgba.height()), (width, 1));

        let png = long_line(MAX_DECODED_PIXELS, ColorType::Indexed, BitDepth::Eight);
        let (indexed, palette) = decode_indexed(&png).unwrap();
        assert_eq!(indexed.width() as usize, MAX_DECODED_PIXELS);
        assert_eq!(palette.colors(), [Rgba8::opaque(1, 2, 3)]);
    }

    /// The `png` crate has no limit for these.
    #[test]
    fn lines_above_256_mib_are_an_error() {
        // The header is enough: nothing is decoded.
        for (color, bytes) in [(ColorType::Rgba, 8), (ColorType::Rgb, 6)] {
            let width = MAX_LINE / bytes + 1;
            let header = |width: u64| {
                let mut png = Vec::new();
                let mut encoder = Encoder::new(&mut png, width as u32, 1);
                encoder.set_color(color);
                encoder.set_depth(BitDepth::Sixteen);
                drop(encoder.write_header().unwrap());
                png
            };
            assert_eq!(
                decode_rgba(&header(width)),
                Err(PngError::Codec(format!(
                    "a line takes {} bytes, more than 268435456",
                    width * bytes
                )))
            );
            let error = decode_rgba(&header(width - 1)).unwrap_err();
            assert!(!error.to_string().contains("a line takes"), "{error}");
        }
    }

    #[test]
    fn metadata_does_not_count_as_a_line() {
        let png = raw_png(
            (4, 1),
            ColorType::Rgba,
            BitDepth::Eight,
            (&[], &[]),
            &[7; 16],
        );
        // An eXIf chunk of 5 MiB after the signature and IHDR.
        let mut chunk = b"eXIf".to_vec();
        chunk.resize(4 + (5 << 20), 0);
        let mut crc = !0u32;
        for &byte in &chunk {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 * (crc & 1));
            }
        }
        let mut with_exif = png[..33].to_vec();
        with_exif.extend_from_slice(&(chunk.len() as u32 - 4).to_be_bytes());
        with_exif.extend_from_slice(&chunk);
        with_exif.extend_from_slice(&(!crc).to_be_bytes());
        with_exif.extend_from_slice(&png[33..]);
        assert_eq!(decode_rgba(&with_exif), decode_rgba(&png));
        assert!(decode_rgba(&png).is_ok());
    }

    #[test]
    fn running_out_of_memory_does_not_blame_the_file() {
        let error = PngError::from(reserve(usize::MAX, 7, 9).unwrap_err());
        assert_eq!(error.to_string(), "a 7x9 buffer does not fit in memory");
    }

    #[test]
    fn both_decoders_reject_indices_outside_the_palette() {
        let png = raw_png(
            (2, 1),
            ColorType::Indexed,
            BitDepth::Eight,
            (&[9; 30], &[]),
            &[1, 200],
        );
        let error = PngError::IndexOutOfPalette {
            x: 1,
            y: 0,
            index: 200,
        };
        assert_eq!(decode_indexed(&png), Err(error.clone()));
        assert_eq!(decode_rgba(&png), Err(error));
    }

    #[test]
    fn both_decoders_ignore_a_trns_longer_than_the_palette() {
        let png = raw_png(
            (1, 1),
            ColorType::Indexed,
            BitDepth::Eight,
            (&[1, 2, 3], &[0, 0]),
            &[0],
        );
        let (_, palette) = decode_indexed(&png).unwrap();
        assert_eq!(palette.colors(), [Rgba8::opaque(1, 2, 3)]);
        assert_eq!(decode_rgba(&png).unwrap().as_bytes(), [1, 2, 3, 255]);
    }

    #[test]
    fn encode_rejects_images_that_the_decoders_refuse() {
        let error = PngError::TooLarge {
            width: 8193,
            height: 8192,
        };
        let count = 8193 * 8192;
        let indexed = IndexedBuffer::from_pixels(8193, 8192, vec![0; count]).unwrap();
        assert_eq!(encode_indexed(&indexed, &palette_of(1)), Err(error.clone()));
        let rgba = RgbaBuffer::from_bytes(8193, 8192, vec![0; count * 4]).unwrap();
        assert_eq!(encode_rgba(&rgba), Err(error));
    }

    #[test]
    fn memory_that_cannot_be_had_is_an_error() {
        assert_eq!(
            reserve(usize::MAX, 7, 9),
            Err(BufferError::TooLarge {
                width: 7,
                height: 9
            })
        );
    }

    #[test]
    fn encodes_rgba_as_8_bit_rgba() {
        let buffer = RgbaBuffer::new(3, 2, Rgba8::new(1, 2, 3, 4)).unwrap();
        let png = encode_rgba(&buffer).unwrap();
        let reader = Decoder::new(Cursor::new(&png[..])).read_info().unwrap();

        assert_eq!(
            (reader.info().color_type, reader.info().bit_depth),
            (ColorType::Rgba, BitDepth::Eight)
        );
    }

    #[test]
    fn decodes_every_color_type_to_rgba() {
        let none: (&[u8], &[u8]) = (&[], &[]);
        // Color type, bit depth, palette and tRNS, image data, expected RGBA of 2x1 pixels.
        type Case<'a> = (ColorType, BitDepth, (&'a [u8], &'a [u8]), &'a [u8], [u8; 8]);
        let cases: [Case; 6] = [
            (
                ColorType::Grayscale,
                BitDepth::One,
                none,
                &[0b1000_0000],
                [255, 255, 255, 255, 0, 0, 0, 255],
            ),
            (
                ColorType::Grayscale,
                BitDepth::Eight,
                none,
                &[10, 20],
                [10, 10, 10, 255, 20, 20, 20, 255],
            ),
            (
                ColorType::GrayscaleAlpha,
                BitDepth::Eight,
                none,
                &[10, 0, 20, 128],
                [10, 10, 10, 0, 20, 20, 20, 128],
            ),
            (
                ColorType::Rgb,
                BitDepth::Sixteen,
                none,
                &[1, 99, 2, 99, 3, 99, 4, 99, 5, 99, 6, 99],
                [1, 2, 3, 255, 4, 5, 6, 255],
            ),
            (
                ColorType::Rgba,
                BitDepth::Eight,
                none,
                &[1, 2, 3, 4, 5, 6, 7, 8],
                [1, 2, 3, 4, 5, 6, 7, 8],
            ),
            (
                ColorType::Indexed,
                BitDepth::Two,
                (&[1, 2, 3, 4, 5, 6], &[0]),
                &[0b0001_0000],
                [1, 2, 3, 0, 4, 5, 6, 255],
            ),
        ];

        for (color, depth, chunks, data, expected) in cases {
            let png = raw_png((2, 1), color, depth, chunks, data);
            let buffer = decode_rgba(&png).unwrap();
            assert_eq!(buffer.as_bytes(), &expected, "{color:?} at {depth:?}");
        }
    }

    fn rgba_buffer() -> impl Strategy<Value = RgbaBuffer> {
        (1u32..20, 1u32..20).prop_flat_map(|(width, height)| {
            vec(any::<u8>(), (width * height * 4) as usize)
                .prop_map(move |bytes| RgbaBuffer::from_bytes(width, height, bytes).unwrap())
        })
    }

    fn buffer_and_palette() -> impl Strategy<Value = (IndexedBuffer, Palette)> {
        let colors = vec(any::<[u8; 4]>(), 1..=256);
        (1u32..20, 1u32..20, colors).prop_flat_map(|(width, height, colors)| {
            let len = (width * height) as usize;
            let max_index = (colors.len() - 1) as u8;
            vec(0..=max_index, len).prop_map(move |pixels| {
                let colors = colors.iter().map(|&[r, g, b, a]| Rgba8::new(r, g, b, a));
                (
                    IndexedBuffer::from_pixels(width, height, pixels).unwrap(),
                    Palette::new(colors.collect()).unwrap(),
                )
            })
        })
    }

    proptest! {
        #[test]
        fn round_trip_keeps_buffer_and_palette((buffer, palette) in buffer_and_palette()) {
            let png = encode_indexed(&buffer, &palette).unwrap();
            prop_assert_eq!(decode_indexed(&png), Ok((buffer, palette)));
        }

        /// Both decoders give the same colors or the same error for indexed files, whatever
        /// the lengths of `PLTE` and `tRNS` and the indices.
        #[test]
        fn both_decoders_agree_on_indexed_files(
            colors in vec(any::<[u8; 3]>(), 1..20),
            alpha in vec(any::<u8>(), 0..24),
            depth in prop_oneof![
                Just(BitDepth::One),
                Just(BitDepth::Two),
                Just(BitDepth::Four),
                Just(BitDepth::Eight),
            ],
            data in vec(0..24u8, 6),
        ) {
            // One row of 3 bytes and two rows, at any depth.
            let width = 24 / depth as u32;
            let png = raw_png(
                (width, 2),
                ColorType::Indexed,
                depth,
                (&colors.concat(), &alpha),
                &data,
            );
            let expected = decode_indexed(&png).map(|(buffer, palette)| {
                let color = |&i: &u8| palette.colors()[usize::from(i)];
                let bytes: Vec<u8> = buffer
                    .pixels()
                    .iter()
                    .map(color)
                    .flat_map(|c| [c.r, c.g, c.b, c.a])
                    .collect();
                RgbaBuffer::from_bytes(width, 2, bytes).unwrap()
            });
            prop_assert_eq!(decode_rgba(&png), expected);
        }

        #[test]
        fn unpack_reverses_pack(
            (width, height) in (1u32..40, 1u32..6),
            depth in prop_oneof![
                Just(BitDepth::One),
                Just(BitDepth::Two),
                Just(BitDepth::Four),
                Just(BitDepth::Eight),
            ],
            seed in vec(any::<u8>(), 200),
        ) {
            let mask = ((1u16 << depth as u16) - 1) as u8;
            let pixels: Vec<u8> =
                seed[..(width * height) as usize].iter().map(|p| p & mask).collect();
            let buffer = IndexedBuffer::from_pixels(width, height, pixels.clone()).unwrap();
            prop_assert_eq!(unpack(pack(&buffer, depth).unwrap().into_owned(), width, height, depth), Ok(pixels));
        }

        #[test]
        fn rgba_round_trip_keeps_every_byte(buffer in rgba_buffer()) {
            let png = encode_rgba(&buffer).unwrap();
            prop_assert_eq!(decode_rgba(&png), Ok(buffer));
        }
    }
}
