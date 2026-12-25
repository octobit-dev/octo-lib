//! Mutation test of the `.octo` version 2 reader: valid files are cut, flipped,
//! overwritten, and their chunks duplicated, removed, reordered or given other lengths and
//! payloads. The reader must return a document or an error and never panic, and a file it
//! accepts must write and read back with the same frames.

#![cfg(feature = "octo")]

mod octo_support;

use std::sync::OnceLock;

use octo_support::{RawChunk, join, split};
use octobit_core::octo::history::{Recorder, Source};
use octobit_core::octo::{self, Info, OctoFile, ReadOptions, View};
use octobit_core::{Document, Palette, PixelFormat, Place, Rect, Rgba8};
use proptest::prelude::*;

static SEEDS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();

fn drafts() -> ReadOptions {
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    options
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Small valid files: layers of both formats, a group, frames, linked cels, cel opacity,
/// metadata and view, and tiled images with and without a transparent index.
fn seeds() -> Vec<Vec<u8>> {
    let palette = Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(200, 10, 10),
        Rgba8::opaque(10, 200, 10),
    ])
    .unwrap();
    let mut doc = Document::with_palette(10, 8, palette.clone(), Some(0)).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let group = doc.add_group("group", Place::Top).unwrap();
    let paint = doc
        .add_layer("paint", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    doc.add_frame(1).unwrap();
    doc.write_indexed(ink, 0, rect(1, 1, 3, 2), &[1, 2, 0, 2, 1, 1], None)
        .unwrap();
    doc.link_cel(ink, 0, 1).unwrap();
    doc.set_cel_position(ink, 1, -2, 3).unwrap();
    doc.set_cel_opacity(ink, 1, 90).unwrap();
    doc.write_rgba(
        paint,
        1,
        rect(4, 4, 2, 1),
        &[9, 8, 7, 255, 1, 2, 3, 100],
        None,
    )
    .unwrap();
    let mut info = Info::default();
    info.name = "seed".to_owned();
    info.color_names = vec![None, Some("red".to_owned())];
    let mut view = View::default();
    view.active_layer = Some(paint);
    view.recent = vec![Rgba8::opaque(1, 1, 1)];
    info.view = Some(view);
    info.unknown_chunks = vec![(*b"zZZz", b"kept".to_vec())];
    info.meta.insert("title".to_owned(), "Seed".to_owned());
    let first = octo::write(&doc, &info).unwrap();

    let mut tiled = Document::with_palette(300, 6, palette.clone(), Some(0)).unwrap();
    let rgba = tiled
        .add_layer("rgba", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let indexed = tiled
        .add_layer("indexed", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let wide: Vec<u8> = (0..300 * 2 * 4).map(|i| (i % 251) as u8 | 1).collect();
    tiled
        .write_rgba(rgba, 0, rect(0, 0, 300, 2), &wide, None)
        .unwrap();
    tiled
        .write_indexed(indexed, 0, rect(0, 3, 1, 1), &[1], None)
        .unwrap();
    tiled
        .write_indexed(indexed, 0, rect(299, 5, 1, 1), &[2], None)
        .unwrap();
    let second = octo::write(&tiled, &Info::default()).unwrap();

    let mut opaque = Document::with_palette(260, 2, palette, None).unwrap();
    let layer = opaque
        .add_layer("opaque", Place::Top, PixelFormat::Indexed)
        .unwrap();
    opaque
        .write_indexed(layer, 0, rect(0, 0, 260, 2), &[1; 520], None)
        .unwrap();
    let third = octo::write(&opaque, &Info::default()).unwrap();
    vec![first, second, third, with_history()]
}

/// A file with a log of three recorders, a keyframe, a reopened entry, undo entries and a gap
/// at the end. The history chunks are stored, so that changed bytes reach the entries.
fn with_history() -> Vec<u8> {
    let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(9, 90, 200)]).unwrap();
    let mut doc = Document::with_palette(8, 6, palette, Some(0)).unwrap();
    let mut info = Info::default();
    let mut r = Recorder::new(&doc, &info).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    for session in 0..3 {
        for i in 0..3 {
            doc.write_indexed(ink, 0, rect(i, i + session, 2, 1), &[1, 1], None)
                .unwrap();
        }
        doc.add_frame(1).unwrap();
        r.record(&mut doc, &info, Source::Tool, "pencil").unwrap();
        doc.undo().unwrap();
        r.record(&mut doc, &info, Source::Tool, "").unwrap();
        doc.redo().unwrap();
        if session == 1 {
            // The empty margin makes the next recorder start with a keyframe.
            doc.write_indexed(ink, 0, rect(0, 0, 2, 1), &[0, 0], None)
                .unwrap();
        }
        r.save(&mut doc, &mut info).unwrap();
        r = Recorder::new(&doc, &info).unwrap();
    }
    let log = info.history.as_ref().unwrap();
    log.verify(&doc, &info).unwrap();
    // `octo::write` adds the gap.
    doc.add_group("unrecorded", Place::Top).unwrap();
    let (header, mut chunks) = split(&octo::write(&doc, &info).unwrap());
    for chunk in chunks.iter_mut().filter(|chunk| chunk.tag[0] == b'h') {
        let payload = chunk.payload();
        chunk.codec = 0;
        chunk.set_payload(&payload);
    }
    join(&header, &chunks)
}

/// One change to a file.
#[derive(Debug, Clone)]
enum Mutation {
    Truncate(usize),
    FlipBit(usize, u8),
    Overwrite(usize, u8),
    DuplicateChunk(usize, usize),
    RemoveChunk(usize),
    SwapChunks(usize, usize),
    /// Sets the stored length of a chunk, which breaks the rest of the file.
    StoredLength(usize, u32),
    /// Sets the raw length of a chunk and fixes its CRC.
    RawLength(usize, u32),
    /// Changes a byte of a chunk's raw payload and fixes its CRC.
    PayloadByte(usize, usize, u8),
    /// Cuts a chunk's raw payload and fixes its CRC.
    PayloadTruncate(usize, usize),
    /// Appends bytes to a chunk's raw payload and fixes its CRC.
    PayloadExtend(usize, Vec<u8>),
    /// Sets a 32-bit field of a chunk's raw payload and fixes its CRC: counts, sizes and ids.
    PayloadWord(usize, usize, u32),
    Codec(usize, u8),
    HeaderFlags(u8),
}

fn mutation() -> impl Strategy<Value = Mutation> {
    let at = any::<usize>();
    let word = prop_oneof![
        any::<u32>(),
        0..300u32,
        Just(0xFFFF_FFFF),
        Just(65535),
        Just(65536),
        Just(1 << 26),
    ];
    prop_oneof![
        at.prop_map(Mutation::Truncate),
        (at, 0..8u8).prop_map(|(at, bit)| Mutation::FlipBit(at, bit)),
        (at, any::<u8>()).prop_map(|(at, value)| Mutation::Overwrite(at, value)),
        (at, at).prop_map(|(a, b)| Mutation::DuplicateChunk(a, b)),
        at.prop_map(Mutation::RemoveChunk),
        (at, at).prop_map(|(a, b)| Mutation::SwapChunks(a, b)),
        (at, word.clone()).prop_map(|(a, v)| Mutation::StoredLength(a, v)),
        (at, word.clone()).prop_map(|(a, v)| Mutation::RawLength(a, v)),
        (at, at, any::<u8>()).prop_map(|(a, b, v)| Mutation::PayloadByte(a, b, v)),
        (at, at).prop_map(|(a, b)| Mutation::PayloadTruncate(a, b)),
        (at, proptest::collection::vec(any::<u8>(), 1..8))
            .prop_map(|(a, v)| Mutation::PayloadExtend(a, v)),
        (at, at, word).prop_map(|(a, b, v)| Mutation::PayloadWord(a, b, v)),
        (at, 0..4u8).prop_map(|(a, v)| Mutation::Codec(a, v)),
        any::<u8>().prop_map(Mutation::HeaderFlags),
    ]
}

fn apply(bytes: Vec<u8>, mutation: &Mutation) -> Vec<u8> {
    let mut bytes = bytes;
    if bytes.is_empty() {
        return bytes;
    }
    let len = bytes.len();
    match *mutation {
        Mutation::Truncate(at) => {
            bytes.truncate(at % len);
            return bytes;
        }
        Mutation::FlipBit(at, bit) => {
            bytes[at % len] ^= 1 << bit;
            return bytes;
        }
        Mutation::Overwrite(at, value) => {
            bytes[at % len] = value;
            return bytes;
        }
        Mutation::HeaderFlags(flags) => {
            if len > 12 {
                bytes[12] = flags;
            }
            return bytes;
        }
        _ => {}
    }
    // The other mutations work on chunks; a file that no longer splits stays as it is.
    let Some((header, mut chunks)) = try_split(&bytes) else {
        return bytes;
    };
    if chunks.is_empty() {
        return bytes;
    }
    let n = chunks.len();
    match mutation {
        Mutation::DuplicateChunk(a, b) => {
            let chunk = chunks[a % n].clone();
            chunks.insert(b % (n + 1), chunk);
        }
        Mutation::RemoveChunk(a) => {
            chunks.remove(a % n);
        }
        Mutation::SwapChunks(a, b) => chunks.swap(a % n, b % n),
        Mutation::StoredLength(a, value) => {
            let mut out = join(&header, &chunks);
            let offset = 16
                + chunks[..a % n]
                    .iter()
                    .map(|c| c.stored.len() + 20)
                    .sum::<usize>();
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            return out;
        }
        Mutation::RawLength(a, value) => chunks[a % n].raw_len = *value,
        Mutation::PayloadByte(a, b, value) => chunks[a % n].edit(|p| {
            if !p.is_empty() {
                let at = b % p.len();
                p[at] = *value;
            }
        }),
        Mutation::PayloadTruncate(a, b) => chunks[a % n].edit(|p| {
            let at = b % (p.len() + 1);
            p.truncate(at);
        }),
        Mutation::PayloadExtend(a, extra) => chunks[a % n].edit(|p| p.extend_from_slice(extra)),
        Mutation::PayloadWord(a, b, value) => chunks[a % n].edit(|p| {
            if p.len() >= 4 {
                let at = b % (p.len() - 3);
                p[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }),
        Mutation::Codec(a, value) => chunks[a % n].codec = *value,
        _ => {}
    }
    join(&header, &chunks)
}

/// Splits a file into chunks if every length in it fits.
fn try_split(bytes: &[u8]) -> Option<([u8; 16], Vec<RawChunk>)> {
    let mut at = 16;
    while at < bytes.len() {
        let length = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        at = at.checked_add(20)?.checked_add(length)?;
    }
    (at == bytes.len() && bytes.len() >= 16).then(|| split(bytes))
}

/// Reads a file and checks that an accepted file writes and reads back with the same frames.
/// Its log may be broken, which its methods report.
fn check(bytes: &[u8]) -> Result<(), TestCaseError> {
    let result = octo::read(bytes, &drafts());
    if let Ok(OctoFile::V2(doc, info)) = result {
        if let Some(log) = &info.history {
            let _ = log.verify(&doc, &info);
            for segment in log.segments().flatten() {
                segment.entries().for_each(drop);
            }
            if let Ok(mut replay) = log.replay() {
                let _ = replay.seek(u64::MAX);
                let _ = replay.seek(3);
            }
            // What a recorder adds keeps a sound log sound.
            if let Ok(mut recorder) = Recorder::new(&doc, &info) {
                let sound = log.verify(&doc, &info).is_ok();
                let (mut doc, mut info) = (doc.clone(), info.clone());
                let _ = doc.add_group("more", Place::Top);
                if recorder.save(&mut doc, &mut info).is_ok() && sound {
                    let log = info.history.as_ref().unwrap();
                    prop_assert_eq!(log.verify(&doc, &info), Ok(()));
                }
            }
        }
        let again = octo::write(&doc, &info);
        prop_assert!(again.is_ok(), "{:?}", again);
        let (read, _) = match octo::read(&again.unwrap(), &drafts()) {
            Ok(OctoFile::V2(doc, info)) => (doc, info),
            other => return Err(TestCaseError::fail(format!("{other:?}"))),
        };
        // Large canvases from changed sizes would only make the test slow.
        if u64::from(doc.width()) * u64::from(doc.height()) > 1 << 16 {
            return Ok(());
        }
        let canvas = rect(0, 0, doc.width(), doc.height());
        for frame in 0..doc.frame_count() {
            prop_assert_eq!(
                read.composite(frame, canvas).unwrap(),
                doc.composite(frame, canvas).unwrap()
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        // `PROPTEST_CASES` sets another number.
        cases: ProptestConfig::default().cases.max(1024),
        ..ProptestConfig::default()
    })]

    #[test]
    fn mutated_files_never_panic(
        seed in 0..4usize,
        mutations in proptest::collection::vec(mutation(), 1..4),
    ) {
        let mut bytes = SEEDS.get_or_init(seeds)[seed].clone();
        for mutation in &mutations {
            bytes = apply(bytes, mutation);
        }
        check(&bytes)?;
    }
}
