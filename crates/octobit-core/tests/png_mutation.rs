//! PNGs with damaged chunks whose CRCs are correct. The decoders must return an image or an
//! error and never panic, and both read an indexed file the same way.

// The `octo` feature brings the CRC and deflate crates.
#![cfg(feature = "octo")]

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use octobit_core::png::{PngError, decode_indexed, decode_rgba};
use octobit_core::{PaletteError, Rgba8, RgbaBuffer};
use proptest::collection::vec;
use proptest::prelude::*;

/// A chunk as (type, payload).
type Chunk = ([u8; 4], Vec<u8>);

/// Joins chunks into a file, with correct CRCs.
fn file(chunks: &[Chunk]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (tag, payload) in chunks {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        let crc = crc32fast::hash(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out
}

fn ihdr(width: u32, height: u32, depth: u8, color: u8, interlaced: bool) -> Chunk {
    let mut payload = Vec::new();
    payload.extend_from_slice(&width.to_be_bytes());
    payload.extend_from_slice(&height.to_be_bytes());
    payload.extend_from_slice(&[depth, color, 0, 0, u8::from(interlaced)]);
    (*b"IHDR", payload)
}

fn idat(raw: &[u8]) -> Chunk {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(1));
    encoder.write_all(raw).unwrap();
    (*b"IDAT", encoder.finish().unwrap())
}

/// A 4x1 indexed file of index 0 with these `PLTE` and `tRNS` payloads.
fn indexed(plte: Vec<u8>, trns: Option<Vec<u8>>) -> Vec<u8> {
    let mut chunks = vec![ihdr(4, 1, 8, 3, false), (*b"PLTE", plte)];
    chunks.extend(trns.map(|trns| (*b"tRNS", trns)));
    chunks.extend([idat(&[0; 5]), (*b"IEND", Vec::new())]);
    file(&chunks)
}

/// Decodes with both functions and checks that they agree on an indexed file.
fn decode(png: &[u8]) -> Result<RgbaBuffer, PngError> {
    let rgba = decode_rgba(png);
    match decode_indexed(png) {
        Ok((pixels, palette)) => {
            let bytes: Vec<u8> = pixels
                .pixels()
                .iter()
                .map(|&i| palette.colors()[usize::from(i)])
                .flat_map(|c| [c.r, c.g, c.b, c.a])
                .collect();
            let expected = RgbaBuffer::from_bytes(pixels.width(), pixels.height(), bytes).unwrap();
            assert_eq!(rgba, Ok(expected));
        }
        Err(PngError::NotIndexed) => {}
        Err(error) => assert_eq!(rgba, Err(error)),
    }
    rgba
}

#[test]
fn a_palette_of_7_bytes_is_an_error() {
    let png = include_bytes!("../../../tests/png/plte-7-bytes.png");
    let error = decode(png).unwrap_err();
    assert_eq!(
        error,
        PngError::Codec("the palette has 7 bytes, not a multiple of 3".to_owned())
    );
}

#[test]
fn palettes_need_whole_colors() {
    for len in (0..=10).chain(766..=769) {
        let result = decode(&indexed(vec![9; len], None));
        if len % 3 == 0 && (3..=768).contains(&len) {
            assert_eq!(
                result.unwrap().get(3, 0),
                Some(Rgba8::opaque(9, 9, 9)),
                "{len}"
            );
        } else {
            assert!(
                matches!(result, Err(PngError::Codec(_))),
                "{len}: {result:?}"
            );
        }
    }
    // Without the chunk there is no palette at all.
    let missing = file(&[
        ihdr(4, 1, 8, 3, false),
        idat(&[0; 5]),
        (*b"IEND", Vec::new()),
    ]);
    assert_eq!(
        decode(&missing),
        Err(PngError::Palette(PaletteError::Empty))
    );
}

#[test]
fn a_transparency_chunk_of_any_length_is_read_or_ignored() {
    for len in 0..=300 {
        let result = decode(&indexed(vec![9; 6], Some(vec![7; len])));
        let alpha = if (1..=2).contains(&len) { 7 } else { 255 };
        assert_eq!(
            result.unwrap().get(0, 0),
            Some(Rgba8::new(9, 9, 9, alpha)),
            "{len}"
        );
    }
}

/// A valid color type and bit depth.
fn format() -> impl Strategy<Value = (u8, u8)> {
    proptest::sample::select(vec![
        (0, 1),
        (0, 2),
        (0, 4),
        (0, 8),
        (0, 16),
        (2, 8),
        (2, 16),
        (3, 1),
        (3, 2),
        (3, 4),
        (3, 8),
        (4, 8),
        (4, 16),
        (6, 8),
        (6, 16),
    ])
}

/// No chunk, or a payload with a length in one of two ranges.
fn damaged(
    short: std::ops::Range<usize>,
    long: std::ops::Range<usize>,
) -> impl Strategy<Value = Option<Vec<u8>>> {
    proptest::option::of(prop_oneof![vec(any::<u8>(), short), vec(any::<u8>(), long)])
}

/// A chunk before the pixels: a known type with any payload, some of the right length.
fn ancillary() -> impl Strategy<Value = Chunk> {
    let tag = proptest::sample::select(vec![
        *b"PLTE", *b"tRNS", *b"tRNS", *b"bKGD", *b"sBIT", *b"gAMA", *b"cHRM", *b"sRGB", *b"cICP",
        *b"mDCV", *b"cLLI", *b"pHYs", *b"iCCP", *b"tEXt", *b"zTXt", *b"iTXt", *b"eXIf", *b"acTL",
        *b"fcTL", *b"fdAT", *b"teST",
    ]);
    let payload = prop_oneof![
        vec(any::<u8>(), 0..12),
        vec(prop_oneof![Just(0u8), Just(1), Just(255)], 0..40),
        vec(any::<u8>(), 250..260),
    ];
    (tag, payload)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// Damaged `PLTE` and `tRNS` chunks, with every color type, bit depth and interlacing.
    #[test]
    fn damaged_palettes_and_transparency_never_panic(
        (color, depth) in format(),
        interlaced in any::<bool>(),
        (width, height) in (1..20u32, 1..20u32),
        plte in damaged(0..12usize, 760..772usize),
        trns in damaged(0..12usize, 250..260usize),
        swap in any::<bool>(),
        fill in 0..4u8,
        missing in 0..3usize,
    ) {
        // Filter byte 0 and `fill` alike, so files with small palettes decode too.
        let samples = [1, 0, 3, 1, 2, 0, 4][usize::from(color)];
        let len = (width as usize * samples * usize::from(depth)).div_ceil(8) + 1;
        let mut raw = vec![fill; len * height as usize * 2];
        if !interlaced {
            raw.chunks_mut(len).for_each(|line| line[0] = 0);
        } else {
            raw.fill(0);
        }
        let size = len * height as usize;
        // Interlaced images have more lines, and so more filter bytes.
        raw.truncate(if interlaced { size * 2 } else { size } - missing.min(size));

        let mut chunks = vec![ihdr(width, height, depth, color, interlaced)];
        let mut extra: Vec<Chunk> = plte.map(|p| (*b"PLTE", p)).into_iter().collect();
        extra.extend(trns.map(|t| (*b"tRNS", t)));
        if swap {
            extra.reverse();
        }
        chunks.extend(extra);
        chunks.extend([idat(&raw), (*b"IEND", Vec::new())]);
        if let Ok(image) = decode(&file(&chunks)) {
            prop_assert_eq!((image.width(), image.height()), (width, height));
        }
    }

    /// Any other chunk before the pixels, animation chunks included, and any pixel data.
    #[test]
    fn damaged_chunks_never_panic(
        (color, depth) in format(),
        interlaced in any::<bool>(),
        (width, height) in (1..20u32, 1..20u32),
        extra in vec(ancillary(), 0..4),
        after in vec(ancillary(), 0..2),
        raw in vec(prop_oneof![4 => Just(0u8), 1 => any::<u8>()], 0..900),
    ) {
        let mut chunks = vec![ihdr(width, height, depth, color, interlaced)];
        chunks.extend(extra);
        chunks.push(idat(&raw));
        chunks.extend(after);
        chunks.push((*b"IEND", Vec::new()));
        let _ = decode(&file(&chunks));
    }
}
