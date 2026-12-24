//! Tests of `.octo` version 2 files: round trips, canonical bytes and every kind of
//! malformed or unsupported file.

#![cfg(feature = "octo")]

mod octo_support;

use octo_support::{RawChunk, deflate, find, join, split};
use octobit_core::octo::{
    self, Info, Limit, OctoError, OctoFile, ReadOptions, Swatch, V1Info, View,
};
use octobit_core::{
    BlendMode, Document, DocumentError, LayerId, Palette, PixelFormat, Place, Rect, Rgba8,
    RgbaBuffer,
};
use proptest::prelude::*;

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

fn palette() -> Palette {
    Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(255, 0, 77),
        Rgba8::new(0, 228, 54, 128),
    ])
    .unwrap()
}

fn read(bytes: &[u8]) -> Result<(Document, Info), OctoError> {
    match octo::read(bytes, &drafts())? {
        OctoFile::V2(doc, info) => Ok((doc, info)),
        other => panic!("not a version 2 file: {other:?}"),
    }
}

/// A document with what version 2 holds in this version of the library: indexed and RGBA
/// layers, a group, a clipped child, three frames, linked cels at different positions and
/// opacities, a cel with a negative position and the transparent index 0.
fn sample() -> (Document, LayerId, LayerId) {
    let mut doc = Document::with_palette(12, 10, palette(), Some(0)).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let group = doc.add_group("shading", Place::Top).unwrap();
    let light = doc
        .add_layer("light", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    let clipped = doc
        .add_layer("clipped", Place::Inside(ink), PixelFormat::Rgba)
        .unwrap();
    doc.add_frame(1).unwrap();
    doc.add_frame(2).unwrap();
    doc.set_frame_duration(1, 250).unwrap();
    doc.set_frame_duration(2, 65535).unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 3, 2), &[1, 2, 0, 0, 3, 1], None)
        .unwrap();
    doc.set_cel_position(ink, 0, -1, -1).unwrap();
    doc.link_cel(ink, 0, 2).unwrap();
    doc.set_cel_position(ink, 2, 4, 5).unwrap();
    doc.set_cel_opacity(ink, 2, 99).unwrap();
    let red = [255, 0, 0, 255];
    let half = [0, 0, 255, 128];
    doc.write_rgba(
        light,
        1,
        rect(5, 5, 2, 2),
        &[red, half, half, red].concat(),
        None,
    )
    .unwrap();
    doc.write_rgba(clipped, 0, rect(0, 0, 2, 1), &[red, red].concat(), None)
        .unwrap();
    doc.set_opacity(group, 200).unwrap();
    doc.set_visible(light, false).unwrap();
    doc.set_locked(clipped, true).unwrap();
    doc.set_collapsed(group, true).unwrap();
    (doc, ink, light)
}

fn sample_info(active: LayerId) -> Info {
    let mut info = Info::default();
    info.name = "hero".to_owned();
    info.pixel_width = 2;
    info.pixel_height = 1;
    (info.grid.x, info.grid.y) = (-3, 4);
    (info.grid.width, info.grid.height) = (16, 8);
    info.palette_name = "Document".to_owned();
    info.color_names = vec![None, Some("night".to_owned()), Some(String::new())];
    let mut view = View::default();
    view.active_layer = Some(active);
    view.active_frame = 2;
    view.zoom = 800;
    view.primary = Rgba8::opaque(1, 2, 3);
    view.secondary = Rgba8::new(4, 5, 6, 7);
    view.recent = vec![Rgba8::opaque(9, 9, 9), Rgba8::TRANSPARENT];
    info.view = Some(view);
    info.meta.insert("title".to_owned(), "Hero".to_owned());
    info.meta.insert("license".to_owned(), "CC0-1.0".to_owned());
    info
}

/// Every frame composited, side by side.
fn frames(doc: &Document) -> Vec<RgbaBuffer> {
    let canvas = rect(0, 0, doc.width(), doc.height());
    (0..doc.frame_count())
        .map(|frame| doc.composite(frame, canvas).unwrap())
        .collect()
}

/// Applies `f` to the chunks of a written file and reads the result.
fn read_edited(
    bytes: &[u8],
    f: impl FnOnce(&mut Vec<RawChunk>),
) -> Result<(Document, Info), OctoError> {
    let (header, mut chunks) = split(bytes);
    f(&mut chunks);
    read(&join(&header, &chunks))
}

fn written() -> Vec<u8> {
    let (doc, ink, _) = sample();
    octo::write(&doc, &sample_info(ink)).unwrap()
}

#[test]
fn round_trips_a_document_and_its_info() {
    let (doc, ink, light) = sample();
    let info = sample_info(ink);
    let bytes = octo::write(&doc, &info).unwrap();
    let (read_doc, read_info) = read(&bytes).unwrap();

    assert_eq!(read_doc, doc);
    assert_eq!(read_info, info);
    assert_eq!(frames(&read_doc), frames(&doc));
    assert_eq!(read_doc.frame_duration(2), Some(65535));
    assert_eq!(read_doc.transparent_index(), Some(0));
    let cel = read_doc.layer(ink).unwrap().cel(2).unwrap();
    assert_eq!((cel.x(), cel.y(), cel.opacity()), (4, 5, 99));
    assert_eq!(
        cel.image_id(),
        read_doc.layer(ink).unwrap().cel(0).unwrap().image_id()
    );
    assert!(!read_doc.layer(light).unwrap().visible());
    assert_eq!(octo::write(&read_doc, &read_info).unwrap(), bytes);
}

#[test]
fn round_trips_an_empty_rgba_document_without_transparent_index() {
    let mut doc = Document::with_palette(1, 1, palette(), None).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    doc.add_group("empty", Place::Top).unwrap();
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    let (read_doc, info) = read(&bytes).unwrap();
    assert_eq!(read_doc, doc);
    assert_eq!(read_doc.color_mode(), PixelFormat::Rgba);
    assert_eq!(read_doc.transparent_index(), None);
    assert_eq!(info, Info::default());
}

#[test]
fn writes_the_same_bytes_every_time() {
    assert_eq!(written(), written());
}

/// Pins the bytes of a written file, so a dependency update that changes them fails here
/// and goes into the changelog as a deliberate change (spec/octo.md, section 7).
#[test]
fn canonical_bytes_are_pinned() {
    let mut doc = Document::with_palette(300, 280, palette(), Some(0)).unwrap();
    let layer = doc
        .add_layer("noise", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let mut state = 7u32;
    let bytes: Vec<u8> = (0..300 * 280 * 4)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if i % 4 == 3 { 255 } else { (state >> 28) as u8 }
        })
        .collect();
    doc.write_rgba(layer, 0, rect(0, 0, 300, 280), &bytes, None)
        .unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(ink, 0, rect(10, 10, 4, 1), &[1, 2, 3, 1], None)
        .unwrap();
    let file = octo::write(&doc, &sample_info(ink)).unwrap();
    assert_eq!((file.len(), crc32fast::hash(&file)), (170_697, 0x285E_3E77));
}

#[test]
fn crops_images_and_moves_cels() {
    let mut doc = Document::with_palette(8, 8, palette(), Some(0)).unwrap();
    let layer = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(
        layer,
        0,
        rect(1, 1, 3, 3),
        &[1, 0, 0, 0, 0, 0, 0, 0, 2],
        None,
    )
    .unwrap();
    // Erasing the bottom right pixel leaves an image larger than its pixels.
    doc.write_indexed(layer, 0, rect(3, 3, 1, 1), &[0], None)
        .unwrap();
    let before = doc.layer(layer).unwrap().cel(0).unwrap();
    assert_eq!((before.width(), before.height()), (3, 3));

    let (read_doc, _) = read(&octo::write(&doc, &Info::default()).unwrap()).unwrap();
    let after = read_doc.layer(layer).unwrap().cel(0).unwrap();
    assert_eq!(
        (after.x(), after.y(), after.width(), after.height()),
        (1, 1, 1, 1)
    );
    assert_eq!(frames(&read_doc), frames(&doc));
}

#[test]
fn leaves_out_cels_without_visible_pixels() {
    let mut doc = Document::with_palette(8, 8, palette(), Some(0)).unwrap();
    let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(layer, 0, rect(1, 1, 1, 1), &[1, 2, 3, 4], None)
        .unwrap();
    doc.write_rgba(layer, 0, rect(1, 1, 1, 1), &[0, 0, 0, 0], None)
        .unwrap();
    let (read_doc, _) = read(&octo::write(&doc, &Info::default()).unwrap()).unwrap();
    assert!(read_doc.layer(layer).unwrap().cel(0).is_none());
}

#[test]
fn stores_large_images_as_tiles_without_empty_ones() {
    let mut doc = Document::with_palette(600, 300, palette(), Some(0)).unwrap();
    let layer = doc.add_layer("big", Place::Top, PixelFormat::Rgba).unwrap();
    // Two pixels far apart: a 600x300 image, 3x2 tiles, of which the corners hold pixels.
    doc.write_rgba(layer, 0, rect(0, 0, 1, 1), &[9, 9, 9, 255], None)
        .unwrap();
    doc.write_rgba(layer, 0, rect(599, 299, 1, 1), &[7, 7, 7, 255], None)
        .unwrap();
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    let (_, chunks) = split(&bytes);
    let tiles: Vec<_> = chunks.iter().filter(|c| &c.tag == b"ITIL").collect();
    assert_eq!(tiles.len(), 2);
    let tile = tiles[1].payload();
    // Column 2 and row 1: 88 x 44 pixels.
    assert_eq!(&tile[4..12], &[2, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(tile.len(), 12 + 88 * 44 * 4);
    let (read_doc, _) = read(&bytes).unwrap();
    assert_eq!(read_doc, doc);
}

#[test]
fn writes_every_tile_without_transparent_index() {
    let mut doc = Document::with_palette(300, 2, palette(), None).unwrap();
    let layer = doc
        .add_layer("opaque", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(layer, 0, rect(0, 0, 300, 2), &[0; 600], None)
        .unwrap();
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    let (_, chunks) = split(&bytes);
    assert_eq!(chunks.iter().filter(|c| &c.tag == b"ITIL").count(), 2);
    assert_eq!(read(&bytes).unwrap().0, doc);

    // Without a transparent index, a missing tile has no pixels to stand for.
    let error = read_edited(&bytes, |chunks| chunks.retain(|c| &c.tag != b"ITIL"));
    assert!(matches!(error, Err(OctoError::Malformed { chunk, .. }) if &chunk == b"ITIL"));
}

#[test]
fn the_index_lists_every_chunk_after_it() {
    let bytes = written();
    let (_, chunks) = split(&bytes);
    assert_eq!(&chunks[0].tag, b"HEAD");
    assert_eq!(&chunks[1].tag, b"iNDX");
    assert_eq!(&chunks.last().unwrap().tag, b"OEND");
    let index = chunks[1].payload();
    let count = u32::from_le_bytes(index[..4].try_into().unwrap()) as usize;
    assert_eq!(count, chunks.len() - 3);
    for (i, entry) in index[4..].as_chunks::<28>().0.iter().enumerate() {
        let offset = u64::from_le_bytes(entry[16..24].try_into().unwrap()) as usize;
        let size = u32::from_le_bytes(entry[24..28].try_into().unwrap()) as usize;
        assert_eq!(&bytes[offset + 4..offset + 8], &entry[..4]);
        assert_eq!(&entry[..4], &chunks[i + 2].tag);
        assert_eq!(size, chunks[i + 2].stored.len() + 20);
    }
    // A reader that reads in order does not need it.
    assert!(
        read_edited(&bytes, |chunks| {
            chunks.remove(1);
        })
        .is_ok()
    );
}

#[test]
fn canonical_chunk_order_and_codecs() {
    let (_, chunks) = split(&written());
    let tags: Vec<&[u8]> = chunks.iter().map(|c| &c.tag[..]).collect();
    let mut expected: Vec<&[u8]> = vec![b"HEAD", b"iNDX", b"PALT", b"FRAM"];
    expected.extend([&b"LAYR"[..]; 4]);
    expected.extend([&b"CELL"[..]; 4]);
    expected.extend([&b"IMAG"[..]; 3]);
    expected.extend([&b"mETa"[..], b"vIEW", b"OEND"]);
    assert_eq!(tags, expected);
    for chunk in &chunks {
        let deflated = &chunk.tag == b"IMAG" || &chunk.tag == b"ITIL";
        assert_eq!(chunk.codec, u8::from(deflated));
    }
}

#[test]
fn drafts_need_the_callers_consent() {
    let bytes = written();
    assert_eq!(bytes[12], 1);
    assert_eq!(
        octo::read(&bytes, &ReadOptions::default()).err(),
        Some(OctoError::Draft)
    );
    let mut stable = bytes.clone();
    stable[12] = 0;
    assert!(octo::read(&stable, &ReadOptions::default()).is_ok());
}

#[test]
fn read_reads_version_1_too() {
    let mut v1 = Document::new(4, 4).unwrap();
    v1.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let bytes = octo::write_v1(&v1, &V1Info::default()).unwrap();
    let file = octo::read(&bytes, &ReadOptions::default()).unwrap();
    assert!(matches!(file, OctoFile::V1(..)));
    assert_eq!(file.into_document().width(), 4);
}

#[test]
fn a_version_1_file_saved_as_version_2_keeps_its_studio_state() {
    let colors = vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
    ];
    let mut doc = Document::with_palette(4, 4, Palette::new(colors).unwrap(), Some(0)).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let front = doc
        .add_layer("front", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(front, 0, rect(1, 1, 1, 1), &[255, 0, 77, 255], None)
        .unwrap();
    let swatch = |id: &str, hex: &str, name: Option<&str>| Swatch {
        id: id.to_owned(),
        hex: hex.to_owned(),
        name: name.map(str::to_owned),
    };
    let mut studio = V1Info::default();
    studio.id = "project".to_owned();
    studio.name = "hero".to_owned();
    studio.primary_color = "#ff004d".to_owned();
    studio.secondary_color = "not a color".to_owned();
    studio.color_history = vec!["#00e436".to_owned(), "bad".to_owned(), "#1d2b53".to_owned()];
    studio.scale = 7.5;
    studio.active_layer = Some(back);
    studio.document_palette.colors = vec![
        swatch("a", "#00000000", None),
        swatch("b", "#ff004d", Some("red")),
        swatch("c", "#00e436", Some("green")),
    ];
    let v1 = octo::write_v1(&doc, &studio).unwrap();

    let (read_doc, info) = octo::read(&v1, &ReadOptions::default())
        .unwrap()
        .into_parts();
    assert_eq!(info.name, "hero");
    assert_eq!(info.palette_name, "Document");
    assert_eq!(
        info.color_names,
        [None, Some("red".to_owned()), Some("green".to_owned())]
    );
    let view = info.view.clone().unwrap();
    assert_eq!(view.active_layer, Some(back));
    assert_eq!(view.zoom, 750);
    assert_eq!(view.primary, Rgba8::opaque(255, 0, 77));
    assert_eq!(view.secondary, View::default().secondary);
    assert_eq!(
        view.recent,
        [Rgba8::opaque(0, 228, 54), Rgba8::opaque(29, 43, 83)]
    );

    let v2 = octo::write(&read_doc, &info).unwrap();
    let (again, again_info) = read(&v2).unwrap();
    assert_eq!(again, read_doc);
    assert_eq!(again_info, info);
}

#[test]
fn rejects_other_data() {
    let options = ReadOptions::default();
    assert_eq!(octo::read(b"", &options).err(), Some(OctoError::Truncated));
    assert_eq!(octo::read(b"PNG", &options).err(), Some(OctoError::NotOcto));
    assert_eq!(
        octo::read(b"\x89PNG\r\n\x1a\n", &options).err(),
        Some(OctoError::NotOcto)
    );
    let mut bytes = written();
    bytes[9] = 3;
    assert_eq!(
        octo::read(&bytes, &drafts()).err(),
        Some(OctoError::UnsupportedVersion(3))
    );
}

#[test]
fn every_truncation_is_an_error() {
    let bytes = written();
    for len in 0..bytes.len() {
        let result = octo::read(&bytes[..len], &drafts());
        assert!(result.is_err(), "a file cut at {len} bytes was read");
    }
    let (header, chunks) = split(&bytes);
    let without_end = join(&header, &chunks[..chunks.len() - 1]);
    assert_eq!(read(&without_end).err(), Some(OctoError::Truncated));
}

#[test]
fn rejects_data_after_the_end() {
    let mut bytes = written();
    bytes.push(0);
    assert!(matches!(
        read(&bytes),
        Err(OctoError::Malformed { chunk, .. }) if &chunk == b"OEND"
    ));
}

#[test]
fn checks_the_crc_of_every_chunk() {
    let bytes = written();
    let (_, chunks) = split(&bytes);
    let mut at = 16;
    for chunk in &chunks {
        let mut broken = bytes.clone();
        broken[at + 16 + chunk.stored.len()] ^= 1;
        assert_eq!(read(&broken).err(), Some(OctoError::Crc(chunk.tag)));
        at += 20 + chunk.stored.len();
    }
}

#[test]
fn drops_ancillary_chunks_that_are_unsafe_to_copy() {
    let bytes = written();
    let expected = read(&bytes).unwrap();
    // Unsafe to copy, of a later milestone, or with a lowercase third letter, which 2.x
    // reserves.
    for tag in [b"zZZZ", b"tAGS", b"hIST", b"pRVW", b"aBcd"] {
        let result = read_edited(&bytes, |chunks| {
            chunks.insert(5, RawChunk::new(tag, b"anything"));
            let mut unknown_codec = RawChunk::new(tag, b"");
            unknown_codec.codec = 9;
            chunks.insert(3, unknown_codec);
        });
        assert_eq!(result.unwrap(), expected);
    }
}

#[test]
fn keeps_ancillary_chunks_that_are_safe_to_copy() {
    let bytes = written();
    let (doc, mut expected) = read(&bytes).unwrap();
    let (header, mut chunks) = split(&bytes);
    chunks.insert(5, RawChunk::new(b"zZZz", b"first"));
    let mut deflated = RawChunk::new(b"sTUf", b"");
    deflated.codec = 1;
    deflated.set_payload(b"second");
    chunks.insert(3, deflated);
    let mut unknown_codec = RawChunk::new(b"zZZy", b"");
    unknown_codec.codec = 9;
    chunks.insert(4, unknown_codec);
    let (read_doc, info) = read(&join(&header, &chunks)).unwrap();
    assert_eq!(read_doc, doc);
    // In file order; one with an unknown codec cannot be kept unchanged.
    expected.unknown_chunks = vec![
        (*b"sTUf", b"second".to_vec()),
        (*b"zZZz", b"first".to_vec()),
    ];
    assert_eq!(info, expected);

    // Written back before OEND, and read again unchanged.
    let again = octo::write(&doc, &info).unwrap();
    let (_, written_chunks) = split(&again);
    let tags: Vec<_> = written_chunks.iter().rev().take(3).map(|c| c.tag).collect();
    assert_eq!(tags, [*b"OEND", *b"zZZz", *b"sTUf"]);
    assert_eq!(read(&again).unwrap().1, info);
}

#[test]
fn kept_chunks_hold_at_most_256_mib() {
    let bytes = written();
    let result = read_edited(&bytes, |chunks| {
        chunks.insert(5, RawChunk::new(b"zZZz", b"x"));
        // Claims 256 MiB, checked before it is inflated.
        let mut big = RawChunk::new(b"zZZy", &deflate(b"tiny"));
        big.codec = 1;
        big.raw_len = 256 << 20;
        chunks.insert(6, big);
    });
    assert_eq!(result.err(), Some(OctoError::Limit(Limit::UnknownChunks)));
}

#[test]
fn writes_only_unknown_chunks_that_are_safe_to_copy() {
    let (doc, ink, _) = sample();
    for tag in [*b"zZZZ", *b"ZZZz", *b"zzzz", *b"mETa", *b"zZ1z"] {
        let mut info = sample_info(ink);
        info.unknown_chunks.push((tag, Vec::new()));
        assert_eq!(
            octo::write(&doc, &info).err(),
            Some(OctoError::InvalidChunkType(tag))
        );
    }
}

#[test]
fn oend_has_an_empty_payload() {
    let bytes = written();
    for edit in [
        |c: &mut RawChunk| c.set_payload(b"x"),
        |c: &mut RawChunk| c.codec = 1,
        |c: &mut RawChunk| c.raw_len = 1,
    ] {
        let result = read_edited(&bytes, |chunks| edit(chunks.last_mut().unwrap()));
        assert!(
            matches!(result.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"OEND")
        );
    }
}

#[test]
fn rejects_unknown_critical_chunks() {
    for tag in [b"ZZZZ", b"ZZzZ", b"Zzzz"] {
        let result = read_edited(&written(), |chunks| {
            chunks.insert(5, RawChunk::new(tag, b""));
        });
        assert_eq!(result.err(), Some(OctoError::UnknownCriticalChunk(*tag)));
    }
    let result = read_edited(&written(), |chunks| {
        chunks.insert(5, RawChunk::new(b"TSET", b""));
    });
    assert_eq!(result.err(), Some(OctoError::Unsupported("tilesets")));
}

#[test]
fn rejects_chunk_types_that_are_not_letters() {
    let result = read_edited(&written(), |chunks| {
        chunks.insert(5, RawChunk::new(b"AB1D", b""));
    });
    assert_eq!(result.err(), Some(OctoError::InvalidChunkType(*b"AB1D")));
}

#[test]
fn checks_the_order_of_chunks() {
    let bytes = written();
    let order = |f: fn(&mut Vec<RawChunk>)| read_edited(&bytes, f).err();
    assert_eq!(
        order(|c| c.swap(0, 2)),
        Some(OctoError::ChunkOrder(*b"HEAD"))
    );
    assert_eq!(
        order(|c| c.swap(1, 2)),
        Some(OctoError::ChunkOrder(*b"iNDX"))
    );
    assert_eq!(
        order(|c| c.retain(|c| &c.tag != b"FRAM")),
        Some(OctoError::ChunkOrder(*b"FRAM"))
    );
    assert_eq!(
        order(|c| {
            let fram = c[3].clone();
            c.insert(4, fram);
        }),
        Some(OctoError::ChunkOrder(*b"FRAM"))
    );
    assert_eq!(
        order(|c| c.retain(|c| &c.tag != b"PALT")),
        Some(OctoError::ChunkOrder(*b"PALT"))
    );
    assert_eq!(
        order(|c| {
            let head = c[0].clone();
            c.insert(3, head);
        }),
        Some(OctoError::ChunkOrder(*b"HEAD"))
    );
}

#[test]
fn opens_newer_minor_versions_with_trailing_fields() {
    let bytes = written();
    let expected = read(&bytes).unwrap();
    let (mut header, mut chunks) = split(&bytes);
    header[10] = 5;
    for chunk in &mut chunks {
        if [b"HEAD", b"PALT", b"FRAM", b"LAYR", b"CELL", b"vIEW"].contains(&&chunk.tag) {
            chunk.edit(|payload| payload.extend_from_slice(&[1, 2, 3]));
        }
    }
    assert_eq!(read(&join(&header, &chunks)).unwrap(), expected);
}

#[test]
fn round_trips_every_blend_mode() {
    let mut doc = Document::new(4, 4).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        back,
        0,
        rect(0, 0, 4, 4),
        &[90, 160, 30, 200].repeat(16),
        None,
    )
    .unwrap();
    let mut layers = Vec::new();
    for (i, &mode) in BlendMode::ALL.iter().enumerate() {
        let id = if i % 2 == 0 {
            doc.add_layer("layer", Place::Top, PixelFormat::Rgba)
                .unwrap()
        } else {
            doc.add_group("group", Place::Top).unwrap()
        };
        if i % 2 == 0 {
            let color = [i as u8 * 20, 255 - i as u8 * 20, 128, 180];
            doc.write_rgba(id, 0, rect(i as u32 % 4, 0, 1, 4), &color.repeat(4), None)
                .unwrap();
        }
        doc.set_blend_mode(id, mode).unwrap();
        layers.push((id, mode));
    }
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    let (read_doc, _) = read(&bytes).unwrap();
    assert_eq!(read_doc, doc);
    for (id, mode) in layers {
        assert_eq!(read_doc.layer(id).unwrap().blend_mode(), mode);
    }
    assert_eq!(frames(&read_doc), frames(&doc));
    assert_eq!(octo::write(&read_doc, &Info::default()).unwrap(), bytes);
    // The header stays at version 2.0: every mode here is a 2.0 mode.
    assert_eq!(&bytes[9..12], &[2, 0, 0]);
}

#[test]
fn rejects_unknown_values_in_critical_fields() {
    let bytes = written();
    // LAYR: blend mode at offset 13, kind at 8.
    let layer = |offset: usize, value: u8| {
        read_edited(&bytes, |chunks| {
            find(chunks, b"LAYR").edit(|p| p[offset] = value);
        })
        .err()
    };
    // Reserved modes of spec/octo.md 5.3 and values no version defines.
    for value in [6, 7, 9, 12, 13, 14, 15, 18, 64, 255] {
        assert_eq!(
            layer(13, value),
            Some(OctoError::UnsupportedValue {
                chunk: *b"LAYR",
                field: "blend mode",
                value: u32::from(value)
            })
        );
    }
    assert_eq!(layer(8, 2), Some(OctoError::Unsupported("tilemap layers")));
    assert_eq!(
        layer(8, 3),
        Some(OctoError::Unsupported("adjustment layers"))
    );
    assert_eq!(
        layer(8, 4),
        Some(OctoError::Unsupported("reference layers"))
    );
    assert!(matches!(
        layer(8, 5),
        Some(OctoError::UnsupportedValue {
            field: "layer kind",
            value: 5,
            ..
        })
    ));
    assert!(matches!(
        layer(9, 7),
        Some(OctoError::UnsupportedValue {
            field: "layer format",
            value: 7,
            ..
        })
    ));
    // A mask image id at offset 20.
    assert_eq!(layer(20, 1), Some(OctoError::Unsupported("layer masks")));

    let codec = read_edited(&bytes, |chunks| find(chunks, b"IMAG").codec = 2).err();
    assert_eq!(
        codec,
        Some(OctoError::UnsupportedValue {
            chunk: *b"IMAG",
            field: "codec",
            value: 2
        })
    );
    let format = read_edited(&bytes, |chunks| {
        find(chunks, b"IMAG").edit(|p| p[4] = 9);
    });
    assert!(matches!(
        format.err(),
        Some(OctoError::UnsupportedValue {
            field: "pixel format",
            value: 9,
            ..
        })
    ));
    let mode = read_edited(&bytes, |chunks| find(chunks, b"HEAD").edit(|p| p[8] = 2));
    assert!(matches!(
        mode.err(),
        Some(OctoError::UnsupportedValue {
            field: "color mode",
            value: 2,
            ..
        })
    ));
    let z = read_edited(&bytes, |chunks| find(chunks, b"CELL").edit(|p| p[26] = 1));
    assert_eq!(z.err(), Some(OctoError::Unsupported("cel z-indices")));
}

/// A `LAYR` payload of an indexed pixel layer at the root.
fn layer_payload(id: u32) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.extend_from_slice(&[0, 0, 1, 0, 255, 0, 0, 0]);
    p.extend_from_slice(&[0; 18]);
    p.extend_from_slice(&0u32.to_le_bytes());
    p
}

#[test]
fn many_layers_and_frames_take_memory_only_for_their_cels() {
    // 65535 frames and 65535 layers without cels: about 4 MB of file. One slot per layer
    // and frame would need over 100 GB.
    const COUNT: u32 = 65535;
    let bytes = octo::write(&Document::new(1, 1).unwrap(), &Info::default()).unwrap();
    let (header, chunks) = split(&bytes);
    let mut out: Vec<RawChunk> = chunks
        .into_iter()
        .filter(|c| &c.tag != b"iNDX" && &c.tag != b"OEND")
        .collect();
    find(&mut out, b"HEAD").edit(|p| {
        p[26..30].copy_from_slice(&(COUNT + 2).to_le_bytes());
    });
    let mut frames = COUNT.to_le_bytes().to_vec();
    frames.extend(std::iter::repeat_n(100u32.to_le_bytes(), COUNT as usize).flatten());
    let fram = find(&mut out, b"FRAM");
    fram.codec = 1;
    fram.set_payload(&frames);
    out.extend((2..COUNT + 2).map(|id| RawChunk::new(b"LAYR", &layer_payload(id))));
    out.push(RawChunk::new(b"OEND", b""));
    let (doc, _) = read(&join(&header, &out)).unwrap();
    assert_eq!(doc.frame_count(), COUNT as usize);
    assert_eq!(doc.roots().len(), COUNT as usize);
    let last = LayerId::new(COUNT + 1);
    assert!(doc.layer(last).unwrap().cel(COUNT as usize - 1).is_none());
}

#[test]
fn a_cel_must_end_within_i32() {
    let (doc, ..) = sample();
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    // The first cel, of `ink`, is 3 pixels wide; its x is at offset 16.
    let at = |x: i32| {
        read_edited(&bytes, |chunks| {
            find(chunks, b"CELL").edit(|p| p[16..20].copy_from_slice(&x.to_le_bytes()));
        })
    };
    assert!(at(i32::MAX - 2).is_ok());
    assert_eq!(
        at(i32::MAX - 1).err(),
        Some(OctoError::Document(DocumentError::PositionOutOfRange))
    );
}

#[test]
fn a_next_id_of_u32_max_leaves_no_id_to_hand_out() {
    let bytes = written();
    let edited = read_edited(&bytes, |chunks| {
        find(chunks, b"HEAD").edit(|p| p[26..30].copy_from_slice(&u32::MAX.to_le_bytes()));
    });
    let (mut doc, info) = edited.unwrap();
    assert_eq!(
        doc.add_layer("new", Place::Top, PixelFormat::Rgba),
        Err(DocumentError::IdsExhausted)
    );
    let again = octo::write(&doc, &info).unwrap();
    assert_eq!(read(&again).unwrap().0, doc);
}

#[test]
fn rejects_a_second_palette() {
    let result = read_edited(&written(), |chunks| {
        let palette = chunks[2].clone();
        chunks.insert(3, palette);
    });
    assert_eq!(
        result.err(),
        Some(OctoError::Unsupported("alternate palettes"))
    );
}

#[test]
fn checks_ids_and_references() {
    let bytes = written();
    let (doc, ..) = sample();
    // Two layers with the id of the palette.
    let duplicate = read_edited(&bytes, |chunks| {
        find(chunks, b"LAYR").edit(|p| p[..4].copy_from_slice(&1u32.to_le_bytes()));
    });
    assert_eq!(duplicate.err(), Some(OctoError::InvalidId(1)));
    let zero = read_edited(&bytes, |chunks| {
        find(chunks, b"CELL").edit(|p| p[..4].copy_from_slice(&0u32.to_le_bytes()));
    });
    assert_eq!(zero.err(), Some(OctoError::InvalidId(0)));
    // `next id` in HEAD at offset 26.
    let next = read_edited(&bytes, |chunks| {
        find(chunks, b"HEAD").edit(|p| p[26..30].copy_from_slice(&5u32.to_le_bytes()));
    });
    assert!(matches!(next.err(), Some(OctoError::InvalidId(_))));
    let image = read_edited(&bytes, |chunks| {
        find(chunks, b"CELL").edit(|p| p[12..16].copy_from_slice(&1u32.to_le_bytes()));
    });
    assert_eq!(
        image.err(),
        Some(OctoError::BadReference {
            chunk: *b"CELL",
            id: 1
        })
    );
    let parent = read_edited(&bytes, |chunks| {
        find(chunks, b"LAYR").edit(|p| p[4..8].copy_from_slice(&77u32.to_le_bytes()));
    });
    assert_eq!(
        parent.err(),
        Some(OctoError::BadReference {
            chunk: *b"LAYR",
            id: 77
        })
    );
    let palette = read_edited(&bytes, |chunks| {
        find(chunks, b"HEAD").edit(|p| p[12..16].copy_from_slice(&2u32.to_le_bytes()));
    });
    assert!(matches!(
        palette.err(),
        Some(OctoError::BadReference { chunk, .. }) if &chunk == b"HEAD"
    ));
    let view = read_edited(&bytes, |chunks| {
        find(chunks, b"vIEW").edit(|p| p[..4].copy_from_slice(&9999u32.to_le_bytes()));
    });
    assert!(matches!(
        view.err(),
        Some(OctoError::BadReference { chunk, .. }) if &chunk == b"vIEW"
    ));
    assert_eq!(doc.frame_count(), 3);
}

#[test]
fn checks_cels_against_layers_and_frames() {
    let bytes = written();
    // The first cel's frame at offset 8.
    let frame = read_edited(&bytes, |chunks| {
        find(chunks, b"CELL").edit(|p| p[8] = 3);
    });
    assert!(matches!(frame.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"CELL"));
    let twice = read_edited(&bytes, |chunks| {
        let cel = chunks.iter().position(|c| &c.tag == b"CELL").unwrap();
        let mut copy = chunks[cel].clone();
        copy.edit(|p| p[..4].copy_from_slice(&1000u32.to_le_bytes()));
        chunks.insert(cel + 1, copy);
        find(chunks, b"HEAD").edit(|p| p[26..30].copy_from_slice(&2000u32.to_le_bytes()));
    });
    assert!(matches!(twice.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"CELL"));
}

#[test]
fn rejects_indexed_pixels_outside_the_palette() {
    let result = read_edited(&written(), |chunks| {
        find(chunks, b"IMAG").edit(|p| p[16] = 200);
    });
    assert_eq!(
        result.err(),
        Some(OctoError::Document(DocumentError::IndexOutOfPalette {
            index: 200,
            colors: 4
        }))
    );
}

#[test]
fn clears_hidden_colors_of_rgba_pixels() {
    let mut doc = Document::with_palette(4, 4, palette(), Some(0)).unwrap();
    let layer = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let pixels = [1, 2, 3, 255, 0, 0, 0, 0, 4, 5, 6, 255];
    doc.write_rgba(layer, 0, rect(0, 0, 3, 1), &pixels, None)
        .unwrap();
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    // The second pixel has alpha 0; give it a color in the file.
    let (read_doc, _) = read_edited(&bytes, |chunks| {
        find(chunks, b"IMAG").edit(|p| p[20..23].copy_from_slice(&[5, 6, 7]));
    })
    .unwrap();
    assert_eq!(read_doc, doc);
}

fn first_tile(chunks: &[RawChunk]) -> usize {
    chunks.iter().position(|c| &c.tag == b"ITIL").unwrap()
}

#[test]
fn checks_tiles() {
    let mut doc = Document::with_palette(600, 300, palette(), Some(0)).unwrap();
    let layer = doc
        .add_layer("big", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(layer, 0, rect(0, 0, 600, 300), &[1; 180_000], None)
        .unwrap();
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    let tile_order = |f: fn(&mut Vec<RawChunk>)| read_edited(&bytes, f).err();

    assert!(matches!(
        tile_order(|c| {
            let i = first_tile(c);
            c.swap(i, i + 1);
        }),
        Some(OctoError::Malformed { chunk, .. }) if &chunk == b"ITIL"
    ));
    assert!(matches!(
        tile_order(|c| {
            let i = first_tile(c);
            let tile = c[i].clone();
            c.insert(i, tile);
        }),
        Some(OctoError::Malformed { chunk, .. }) if &chunk == b"ITIL"
    ));
    assert_eq!(
        tile_order(|c| {
            let i = first_tile(c);
            c.insert(i, RawChunk::new(b"zZZz", b""));
        }),
        Some(OctoError::ChunkOrder(*b"ITIL"))
    );
    assert!(matches!(
        tile_order(|c| {
            let i = first_tile(c);
            c[i].edit(|p| p[4] = 3);
        }),
        Some(OctoError::Malformed { chunk, .. }) if &chunk == b"ITIL"
    ));
    assert!(matches!(
        tile_order(|c| {
            let i = first_tile(c);
            c[i].edit(|p| {
                p.pop();
            });
        }),
        Some(OctoError::Malformed { chunk, .. }) if &chunk == b"ITIL"
    ));
    // A tile size other than 256.
    assert!(matches!(
        tile_order(|c| find(c, b"IMAG").edit(|p| p[6] = 128)),
        Some(OctoError::UnsupportedValue {
            field: "tile size",
            ..
        })
    ));
    // Storage 0 for a large image.
    assert!(matches!(
        tile_order(|c| find(c, b"IMAG").edit(|p| {
            p[5] = 0;
            p[6..8].copy_from_slice(&[0, 0]);
        })),
        Some(OctoError::Malformed { chunk, .. }) if &chunk == b"IMAG"
    ));
}

#[test]
fn stops_decompression_at_the_raw_length() {
    let bytes = written();
    let short = read_edited(&bytes, |chunks| find(chunks, b"IMAG").raw_len -= 1);
    assert_eq!(short.err(), Some(OctoError::Zlib(*b"IMAG")));
    let long = read_edited(&bytes, |chunks| find(chunks, b"IMAG").raw_len += 1);
    assert_eq!(long.err(), Some(OctoError::Zlib(*b"IMAG")));
    // A small chunk that claims a huge payload.
    let bomb = read_edited(&bytes, |chunks| {
        let image = find(chunks, b"IMAG");
        image.stored = deflate(&vec![0; 1 << 20]);
        image.raw_len = 64;
    });
    assert_eq!(bomb.err(), Some(OctoError::Zlib(*b"IMAG")));
    let huge = read_edited(&bytes, |chunks| find(chunks, b"IMAG").raw_len = u32::MAX);
    assert_eq!(huge.err(), Some(OctoError::Limit(Limit::ChunkLength)));
    let stored = read_edited(&bytes, |chunks| find(chunks, b"PALT").raw_len += 1);
    assert!(matches!(stored.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"PALT"));
}

#[test]
fn checks_limits_before_allocating() {
    let bytes = written();
    // A canvas of 65536 x 1.
    let wide = read_edited(&bytes, |chunks| {
        find(chunks, b"HEAD").edit(|p| p[..4].copy_from_slice(&65536u32.to_le_bytes()));
    });
    assert_eq!(
        wide.err(),
        Some(OctoError::Limit(Limit::Canvas {
            width: 65536,
            height: 10
        }))
    );
    let frames = read_edited(&bytes, |chunks| {
        find(chunks, b"FRAM").edit(|p| p[..4].copy_from_slice(&u32::MAX.to_le_bytes()));
    });
    assert_eq!(frames.err(), Some(OctoError::Limit(Limit::Frames)));
    let count = read_edited(&bytes, |chunks| {
        find(chunks, b"FRAM").edit(|p| p[..4].copy_from_slice(&60000u32.to_le_bytes()));
    });
    assert!(matches!(count.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"FRAM"));
    // An image of 65536 x 1025 pixels.
    let image = read_edited(&bytes, |chunks| {
        find(chunks, b"IMAG").edit(|p| {
            p[5] = 1;
            p[6..8].copy_from_slice(&256u16.to_le_bytes());
            p[8..12].copy_from_slice(&65536u32.to_le_bytes());
            p[12..16].copy_from_slice(&1025u32.to_le_bytes());
        });
    });
    assert_eq!(image.err(), Some(OctoError::Limit(Limit::ImagePixels)));
    let name = read_edited(&bytes, |chunks| {
        find(chunks, b"LAYR").edit(|p| p[34..38].copy_from_slice(&(65537u32).to_le_bytes()));
    });
    assert_eq!(name.err(), Some(OctoError::Limit(Limit::Name)));
    let deep = {
        let mut doc = Document::new(1, 1).unwrap();
        let mut parent = doc.add_group("0", Place::Top).unwrap();
        for i in 1..32 {
            parent = doc
                .add_group(&i.to_string(), Place::Inside(parent))
                .unwrap();
        }
        let bytes = octo::write(&doc, &Info::default()).unwrap();
        assert!(read(&bytes).is_ok());
        read_edited(&bytes, |chunks| {
            let last = chunks.iter().rposition(|c| &c.tag == b"LAYR").unwrap();
            let mut extra = chunks[last].clone();
            let parent = extra.payload()[..4].to_vec();
            extra.edit(|p| {
                p[..4].copy_from_slice(&100u32.to_le_bytes());
                p[4..8].copy_from_slice(&parent);
            });
            chunks.insert(last + 1, extra);
            find(chunks, b"HEAD").edit(|p| p[26..30].copy_from_slice(&200u32.to_le_bytes()));
        })
    };
    assert_eq!(deep.err(), Some(OctoError::TooDeep));
}

/// Builds an `mETa` payload from entries of key, type and value bytes.
fn meta_payload(entries: &[(&str, u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = (entries.len() as u32).to_le_bytes().to_vec();
    for (key, kind, value) in entries {
        out.extend_from_slice(&(key.len() as u32).to_le_bytes());
        out.extend_from_slice(key.as_bytes());
        out.push(*kind);
        out.extend_from_slice(value);
    }
    out
}

fn text(value: &str) -> Vec<u8> {
    let mut out = (value.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(value.as_bytes());
    out
}

#[test]
fn keeps_text_metadata_and_skips_other_values() {
    let bytes = written();
    // A list holding a bool, a nested map with an integer, and a UUID.
    let mut list = 3u32.to_le_bytes().to_vec();
    list.extend_from_slice(&[1, 1]);
    list.push(11);
    list.extend_from_slice(&1u32.to_le_bytes());
    list.extend_from_slice(&text("n"));
    list.push(2);
    list.extend_from_slice(&(-5i64).to_le_bytes());
    list.push(12);
    list.extend_from_slice(&[0xAB; 16]);
    let payload = meta_payload(&[
        ("author", 5, text("Ada")),
        ("extra", 10, list),
        ("size", 9, vec![0; 16]),
        ("title", 5, text("Hero")),
    ]);
    let (_, info) =
        read_edited(&bytes, |chunks| find(chunks, b"mETa").set_payload(&payload)).unwrap();
    let keys: Vec<_> = info.meta.iter().collect();
    assert_eq!(
        keys,
        [
            (&"author".to_owned(), &"Ada".to_owned()),
            (&"title".to_owned(), &"Hero".to_owned())
        ]
    );

    let unsorted = meta_payload(&[("b", 5, text("")), ("a", 5, text(""))]);
    let result = read_edited(&bytes, |chunks| {
        find(chunks, b"mETa").set_payload(&unsorted)
    });
    assert!(matches!(result.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"mETa"));

    let mut nested = Vec::new();
    for _ in 0..17 {
        nested.extend_from_slice(&1u32.to_le_bytes());
        nested.push(10);
    }
    let deep = meta_payload(&[("deep", 10, nested)]);
    let result = read_edited(&bytes, |chunks| find(chunks, b"mETa").set_payload(&deep));
    assert_eq!(result.err(), Some(OctoError::Limit(Limit::Nesting)));

    let unknown = meta_payload(&[("x", 13, Vec::new())]);
    let result = read_edited(&bytes, |chunks| find(chunks, b"mETa").set_payload(&unknown));
    assert!(matches!(result.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"mETa"));
}

#[test]
fn drops_ramps_and_locked_colors() {
    let bytes = written();
    let expected = read(&bytes).unwrap();
    let result = read_edited(&bytes, |chunks| {
        find(chunks, b"PALT").edit(|p| {
            // The last u16 is the ramp count, 0. Add one ramp of indices 1 and 2.
            p.truncate(p.len() - 2);
            p.extend_from_slice(&1u16.to_le_bytes());
            p.extend_from_slice(&text("skin"));
            p.extend_from_slice(&2u16.to_le_bytes());
            p.extend_from_slice(&[1, 2]);
        });
    });
    assert_eq!(result.unwrap(), expected);
    let outside = read_edited(&bytes, |chunks| {
        find(chunks, b"PALT").edit(|p| {
            p.truncate(p.len() - 2);
            p.extend_from_slice(&1u16.to_le_bytes());
            p.extend_from_slice(&text(""));
            p.extend_from_slice(&1u16.to_le_bytes());
            p.push(4);
        });
    });
    assert!(matches!(outside.err(), Some(OctoError::Malformed { chunk, .. }) if &chunk == b"PALT"));
}

#[test]
fn writing_checks_names_and_drops_a_missing_active_layer() {
    let (doc, ink, _) = sample();
    let mut info = sample_info(ink);
    info.view.as_mut().unwrap().active_layer = Some(LayerId::new(999));
    let (_, read_info) = read(&octo::write(&doc, &info).unwrap()).unwrap();
    assert_eq!(read_info.view.unwrap().active_layer, None);

    let mut info = Info::default();
    info.name = "x".repeat(65537);
    assert_eq!(
        octo::write(&doc, &info).err(),
        Some(OctoError::Limit(Limit::Name))
    );
    let mut info = Info::default();
    info.meta.insert("k".to_owned(), "v".repeat((1 << 20) + 1));
    assert_eq!(
        octo::write(&doc, &info).err(),
        Some(OctoError::Limit(Limit::Text))
    );
}

/// A file whose layers have names of 64 KiB, each in its own compressed chunk, so the file
/// is small and every single limit is kept.
fn long_names(layers: u32) -> Vec<u8> {
    let (header, mut chunks) =
        split(&octo::write(&Document::new(4, 4).unwrap(), &Info::default()).unwrap());
    let next_id = layers + 2;
    chunks[0].edit(|head| head[26..30].copy_from_slice(&next_id.to_le_bytes()));
    chunks.retain(|c| &c.tag != b"iNDX");
    let end = chunks.pop().unwrap();
    for id in 2..next_id {
        let mut payload = layer_payload(id);
        payload.truncate(payload.len() - 4);
        payload.extend_from_slice(&(64u32 << 10).to_le_bytes());
        payload.resize(payload.len() + (64 << 10), b'a');
        let mut chunk = RawChunk::new(b"LAYR", &[]);
        chunk.codec = 1;
        chunk.set_payload(&payload);
        chunks.push(chunk);
    }
    chunks.push(end);
    join(&header, &chunks)
}

#[test]
fn names_hold_at_most_64_mib_together() {
    let (doc, _) = read(&long_names(1024)).unwrap();
    assert_eq!(doc.roots().len(), 1024);

    let bytes = long_names(1025);
    assert!(bytes.len() < 200_000, "{}", bytes.len());
    assert_eq!(read(&bytes).err(), Some(OctoError::Limit(Limit::Strings)));

    // The writer has the same limit, whatever kind of string crosses it.
    assert!(octo::write(&doc, &Info::default()).is_ok());
    let mut info = Info::default();
    info.name = "a".to_owned();
    assert_eq!(
        octo::write(&doc, &info),
        Err(OctoError::Limit(Limit::Strings))
    );
}

#[test]
fn writing_checks_the_limits_of_the_info() {
    let doc = Document::new(4, 4).unwrap();
    let mut info = Info::default();
    info.meta = (0..1_048_577u32)
        .map(|i| (i.to_string(), String::new()))
        .collect();
    assert_eq!(
        octo::write(&doc, &info),
        Err(OctoError::Limit(Limit::MapEntries))
    );

    let mut info = Info::default();
    info.unknown_chunks = vec![(*b"zZZz", vec![0; 100 << 20]); 3];
    assert_eq!(
        octo::write(&doc, &info),
        Err(OctoError::Limit(Limit::UnknownChunks))
    );
}

#[test]
fn errors_have_messages() {
    let errors = [
        OctoError::Draft,
        OctoError::Crc(*b"IMAG"),
        OctoError::InvalidChunkType([0, 1, 2, 3]),
        OctoError::Unsupported("tilesets"),
        OctoError::Malformed {
            chunk: *b"HEAD",
            reason: "the canvas is empty",
        },
        OctoError::Limit(Limit::Canvas {
            width: 70000,
            height: 1,
        }),
        OctoError::Limit(Limit::Cels),
    ];
    for error in errors {
        assert!(!error.to_string().is_empty());
    }
    assert_eq!(
        OctoError::Crc(*b"IMAG").to_string(),
        "chunk IMAG has a wrong CRC"
    );
}

/// One random edit of a document.
#[derive(Debug, Clone)]
enum Op {
    Layer(bool),
    Group,
    Frame,
    Write {
        layer: usize,
        frame: usize,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        seed: u8,
    },
    Move {
        layer: usize,
        frame: usize,
        x: i32,
        y: i32,
    },
    Opacity {
        layer: usize,
        frame: usize,
        opacity: u8,
    },
    Link {
        layer: usize,
        source: usize,
        target: usize,
    },
    LayerOpacity {
        layer: usize,
        opacity: u8,
    },
}

fn op() -> impl Strategy<Value = Op> {
    let index = 0..6usize;
    prop_oneof![
        any::<bool>().prop_map(Op::Layer),
        Just(Op::Group),
        Just(Op::Frame),
        (
            index.clone(),
            0..3usize,
            0..20u32,
            0..20u32,
            1..8u32,
            1..8u32,
            any::<u8>()
        )
            .prop_map(|(layer, frame, x, y, width, height, seed)| Op::Write {
                layer,
                frame,
                x,
                y,
                width,
                height,
                seed
            }),
        (index.clone(), 0..3usize, -30..30i32, -30..30i32)
            .prop_map(|(layer, frame, x, y)| Op::Move { layer, frame, x, y }),
        (index.clone(), 0..3usize, any::<u8>()).prop_map(|(layer, frame, opacity)| Op::Opacity {
            layer,
            frame,
            opacity
        }),
        (index.clone(), 0..3usize, 0..3usize).prop_map(|(layer, source, target)| Op::Link {
            layer,
            source,
            target
        }),
        (index, any::<u8>()).prop_map(|(layer, opacity)| Op::LayerOpacity { layer, opacity }),
    ]
}

fn build(transparent: Option<u8>, ops: &[Op]) -> Document {
    let mut doc = Document::with_palette(20, 20, palette(), transparent).unwrap();
    let mut layers: Vec<LayerId> = Vec::new();
    let mut groups: Vec<LayerId> = Vec::new();
    for op in ops {
        let pick = |i: usize| layers.get(i % layers.len().max(1)).copied();
        match *op {
            Op::Layer(rgba) => {
                let format = if rgba {
                    PixelFormat::Rgba
                } else {
                    PixelFormat::Indexed
                };
                let place = groups.last().map_or(Place::Top, |&g| Place::Inside(g));
                layers.push(doc.add_layer("l", place, format).unwrap());
            }
            Op::Group => groups.push(doc.add_group("g", Place::Top).unwrap()),
            Op::Frame => {
                let _ = doc.add_frame(doc.frame_count());
            }
            Op::Write {
                layer,
                frame,
                x,
                y,
                width,
                height,
                seed,
            } => {
                let Some(layer) = pick(layer) else { continue };
                let width = width.min(20 - x);
                let height = height.min(20 - y);
                let area = rect(x, y, width, height);
                let n = (width * height) as usize;
                let format = doc.layer(layer).unwrap().format().unwrap();
                let _ = match format {
                    PixelFormat::Indexed => {
                        let pixels: Vec<u8> =
                            (0..n).map(|i| (seed as usize + i) as u8 % 4).collect();
                        doc.write_indexed(layer, frame, area, &pixels, None)
                    }
                    _ => {
                        let pixels: Vec<u8> = (0..n * 4)
                            .map(|i| seed.wrapping_mul(i as u8).wrapping_add(i as u8 / 3))
                            .collect();
                        doc.write_rgba(layer, frame, area, &pixels, None)
                    }
                };
            }
            Op::Move { layer, frame, x, y } => {
                if let Some(layer) = pick(layer) {
                    let _ = doc.set_cel_position(layer, frame, x, y);
                }
            }
            Op::Opacity {
                layer,
                frame,
                opacity,
            } => {
                if let Some(layer) = pick(layer) {
                    let _ = doc.set_cel_opacity(layer, frame, opacity);
                }
            }
            Op::Link {
                layer,
                source,
                target,
            } => {
                if let Some(layer) = pick(layer) {
                    let _ = doc.link_cel(layer, source, target);
                }
            }
            Op::LayerOpacity { layer, opacity } => {
                if let Some(layer) = pick(layer) {
                    doc.set_opacity(layer, opacity).unwrap();
                }
            }
        }
    }
    doc
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Any document reads back with the same frames, and writing it again gives the same
    /// bytes.
    #[test]
    fn documents_round_trip(
        transparent in prop_oneof![Just(None), (0..4u8).prop_map(Some)],
        ops in proptest::collection::vec(op(), 0..24),
    ) {
        let doc = build(transparent, &ops);
        let bytes = octo::write(&doc, &Info::default()).unwrap();
        let (read_doc, info) = read(&bytes).unwrap();
        prop_assert_eq!(frames(&read_doc), frames(&doc));
        prop_assert_eq!(read_doc.frame_count(), doc.frame_count());
        prop_assert_eq!(info, Info::default());
        prop_assert_eq!(octo::write(&read_doc, &Info::default()).unwrap(), bytes);
        for &id in read_doc.roots() {
            prop_assert_eq!(read_doc.layer(id).map(|l| l.kind()), doc.layer(id).map(|l| l.kind()));
        }
    }
}
