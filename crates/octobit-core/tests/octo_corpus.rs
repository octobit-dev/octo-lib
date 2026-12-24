//! The `.octo` version 2 test corpus in `tests/octo/` at the workspace root, for this reader
//! and for other implementations (spec/octo.md, sections 5.5 and 11).
//!
//! Each `<name>.octo` has `<name>-<frame>.png` next to it, the expected composite of each
//! frame, compared by decoded pixels. Most files come from the canonical writer. The others
//! hold what the canonical writer never writes, such as stored images, unknown chunks,
//! fields of a later minor version, palette ramps and metadata that is not text; a small
//! generator below builds them from a canonical file, without an `iNDX`, which is optional.
//! `bad/<name>.octo` are invalid files, and [`bad_files`] names the error of each.
//! `v1/studio.octo` is a version 1 file for the bindings, see [`version_1`]. Every
//! file is compared byte by byte, so a writer change that changes one fails here;
//! `OCTOBIT_BLESS=1` rewrites the files.

#![cfg(feature = "octo")]

mod octo_support;

use octo_support::{RawChunk, find, join, split};
use octobit_core::octo::{self, Info, Limit, OctoError, OctoFile, ReadOptions, V1Info, View};
use octobit_core::{BlendMode, Document, Palette, PixelFormat, Place, Rect, Rgba8};

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// The PICO-8 colors with transparent first: index 0 is the transparent index.
fn palette() -> Palette {
    Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(126, 37, 83),
        Rgba8::opaque(0, 135, 81),
        Rgba8::opaque(171, 82, 54),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(255, 236, 39),
    ])
    .unwrap()
}

fn names() -> Vec<Option<String>> {
    vec![None, Some("ink".to_owned()), None, Some("leaf".to_owned())]
}

fn drafts() -> ReadOptions {
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    options
}

/// Writes the case, compares the file's bytes and every frame of the file as read.
fn check(name: &str, doc: &Document, info: &Info) {
    let bytes = octo::write(doc, info).unwrap();
    check_file(name, &bytes, doc, info);
}

/// Compares a file's bytes, and that it reads as `doc` and `info` with the expected frames.
fn check_file(name: &str, bytes: &[u8], doc: &Document, info: &Info) {
    let path = format!("../octo/{name}.octo");
    octobit_golden::check_bytes(&path, bytes);
    let stored = octobit_golden::read_bytes(&path);
    let Ok(OctoFile::V2(read, read_info)) = octo::read(&stored, &drafts()) else {
        panic!("{name}.octo does not read");
    };
    assert_eq!(&read, doc, "{name}");
    assert_eq!(&read_info, info, "{name}");
    let canvas = rect(0, 0, read.width(), read.height());
    for frame in 0..read.frame_count() {
        let composite = read.composite(frame, canvas).unwrap();
        octobit_golden::check_rgba(&format!("../octo/{name}-{frame}.png"), &composite);
    }
}

/// Indexed and RGBA layers, a group below full opacity, a layer with a clipped child, a
/// cel with a negative position, cel opacity and the transparent index.
#[test]
fn layers() {
    let mut doc = Document::with_palette(16, 12, palette(), Some(0)).unwrap();
    let ground = doc
        .add_layer("ground", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let ground_pixels: Vec<u8> = (0..16 * 4).map(|i| 1 + (i % 16 / 4) as u8 % 2).collect();
    doc.write_indexed(ground, 0, rect(0, 8, 16, 4), &ground_pixels, None)
        .unwrap();

    let body = doc
        .add_layer("body", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let body_pixels: Vec<u8> = (0..36)
        .map(|i| if i % 6 == 0 || i % 6 == 5 { 0 } else { 4 })
        .collect();
    doc.write_indexed(body, 0, rect(0, 0, 6, 6), &body_pixels, None)
        .unwrap();
    // Two columns and one row lie off the canvas.
    doc.set_cel_position(body, 0, -2, -1).unwrap();
    let stripes = doc
        .add_layer("stripes", Place::Inside(body), PixelFormat::Rgba)
        .unwrap();
    let stripe: Vec<u8> = (0..8 * 2)
        .flat_map(|i| {
            if i % 2 == 0 {
                [255, 241, 232, 255]
            } else {
                [0, 0, 0, 0]
            }
        })
        .collect();
    doc.write_rgba(stripes, 0, rect(0, 1, 8, 2), &stripe, None)
        .unwrap();

    let effects = doc.add_group("effects", Place::Top).unwrap();
    let glow = doc
        .add_layer("glow", Place::Inside(effects), PixelFormat::Rgba)
        .unwrap();
    let glow_pixels: Vec<u8> = (0..5 * 5)
        .flat_map(|i| [255, 236, 39, (i * 10) as u8])
        .collect();
    doc.write_rgba(glow, 0, rect(9, 2, 5, 5), &glow_pixels, None)
        .unwrap();
    let shade = doc
        .add_layer("shade", Place::Inside(effects), PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(shade, 0, rect(10, 4, 4, 4), &[2; 16], None)
        .unwrap();
    doc.set_cel_opacity(shade, 0, 128).unwrap();
    doc.set_opacity(effects, 200).unwrap();
    let hidden = doc
        .add_layer("hidden", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(hidden, 0, rect(0, 0, 16, 1), &[255; 64], None)
        .unwrap();
    doc.set_visible(hidden, false).unwrap();

    let mut info = Info::default();
    info.name = "layers".to_owned();
    info.palette_name = "PICO-8".to_owned();
    info.color_names = names();
    let mut view = View::default();
    view.active_layer = Some(body);
    view.zoom = 800;
    info.view = Some(view);
    info.meta.insert("license".to_owned(), "CC0-1.0".to_owned());
    check("layers", &doc, &info);
}

/// Three frames with their own durations and linked cels at other positions and opacities.
#[test]
fn animation() {
    let mut doc = Document::with_palette(12, 8, palette(), Some(0)).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    let ball = doc
        .add_layer("ball", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let pixels = [0, 6, 6, 0, 6, 7, 6, 6, 6, 6, 6, 6, 0, 6, 6, 0];
    doc.write_indexed(ball, 0, rect(0, 2, 4, 4), &pixels, None)
        .unwrap();
    doc.add_frame(1).unwrap();
    doc.add_frame(2).unwrap();
    doc.set_frame_duration(0, 100).unwrap();
    doc.set_frame_duration(1, 200).unwrap();
    doc.set_frame_duration(2, 300).unwrap();
    doc.link_cel(ball, 0, 1).unwrap();
    doc.link_cel(ball, 0, 2).unwrap();
    doc.set_cel_position(ball, 1, 4, 1).unwrap();
    doc.set_cel_position(ball, 2, 8, 2).unwrap();
    doc.set_cel_opacity(ball, 2, 96).unwrap();

    let trail = doc
        .add_layer("trail", Place::Below(ball), PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        trail,
        1,
        rect(1, 3, 3, 2),
        &[255, 0, 77, 128].repeat(6),
        None,
    )
    .unwrap();
    doc.write_rgba(
        trail,
        2,
        rect(3, 3, 5, 2),
        &[255, 0, 77, 64].repeat(10),
        None,
    )
    .unwrap();
    let mut info = Info::default();
    info.name = "animation".to_owned();
    check("animation", &doc, &info);
}

/// Cels larger than one tile: an RGBA gradient of 300x30, 2x1 tiles, and an indexed image
/// 600 wide whose middle tile is empty and is not written.
#[test]
fn tiles() {
    let mut doc = Document::with_palette(600, 40, palette(), Some(0)).unwrap();
    let gradient = doc
        .add_layer("gradient", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let pixels: Vec<u8> = (0..30u32)
        .flat_map(|y| (0..300u32).map(move |x| (x, y)))
        .flat_map(|(x, y)| [(x * 255 / 299) as u8, (y * 8) as u8, 120, 255])
        .collect();
    doc.write_rgba(gradient, 0, rect(10, 5, 300, 30), &pixels, None)
        .unwrap();
    let marks = doc
        .add_layer("marks", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(marks, 0, rect(0, 0, 2, 2), &[7; 4], None)
        .unwrap();
    doc.write_indexed(marks, 0, rect(598, 38, 2, 2), &[3; 4], None)
        .unwrap();
    let mut info = Info::default();
    info.name = "tiles".to_owned();
    check("tiles", &doc, &info);
}

/// No transparent index: index 0 is a color like any other.
#[test]
fn opaque() {
    let palette =
        Palette::new(vec![Rgba8::opaque(20, 20, 40), Rgba8::opaque(240, 200, 80)]).unwrap();
    let mut doc = Document::with_palette(6, 6, palette, None).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let checker: Vec<u8> = (0..36).map(|i| ((i % 6 + i / 6) % 2) as u8).collect();
    doc.write_indexed(back, 0, rect(0, 0, 6, 6), &checker, None)
        .unwrap();
    let dot = doc.add_layer("dot", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(
        dot,
        0,
        rect(2, 2, 2, 2),
        &[200, 30, 30, 160].repeat(4),
        None,
    )
    .unwrap();
    check("opaque", &doc, &Info::default());
}

/// Every blend mode of 2.0 over a gradient whose lower rows are partly transparent: one
/// column of 3 pixels per mode, in mode order, with alpha 255 in the top half and 160 in the
/// bottom half. Below them, an indexed layer at opacity 200 in difference mode, and a group
/// in multiply mode at full opacity, which is composited on its own first, holding a layer
/// in screen mode. On top, a normal group at opacity 128 holds a layer with a layer clipped
/// to it in multiply mode that reaches past it.
#[test]
fn blend() {
    let mut doc = Document::with_palette(33, 12, palette(), Some(0)).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let gradient: Vec<u8> = (0..33 * 12u32)
        .flat_map(|i| {
            let (x, y) = ((i % 33) as u8, (i / 33) as u8);
            [x * 7 + 10, 230 - y * 18, 120, 255 - y * 20]
        })
        .collect();
    doc.write_rgba(back, 0, rect(0, 0, 33, 12), &gradient, None)
        .unwrap();
    for (i, &mode) in BlendMode::ALL.iter().enumerate() {
        let layer = doc
            .add_layer(&format!("{mode:?}"), Place::Top, PixelFormat::Rgba)
            .unwrap();
        let column: Vec<u8> = (0..3 * 8u32)
            .flat_map(|j| {
                let (x, y) = ((j % 3) as u8, (j / 3) as u8);
                let alpha = if y < 4 { 255 } else { 160 };
                [250 - y * 30, x * 100 + 20, y * 30, alpha]
            })
            .collect();
        doc.write_rgba(layer, 0, rect(i as u32 * 3, 0, 3, 8), &column, None)
            .unwrap();
        doc.set_blend_mode(layer, mode).unwrap();
    }
    let dots = doc
        .add_layer("dots", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let pattern: Vec<u8> = (0..16 * 4).map(|i| (i % 7) as u8).collect();
    doc.write_indexed(dots, 0, rect(0, 8, 16, 4), &pattern, None)
        .unwrap();
    doc.set_opacity(dots, 200).unwrap();
    doc.set_blend_mode(dots, BlendMode::Difference).unwrap();
    let group = doc.add_group("group", Place::Top).unwrap();
    doc.set_blend_mode(group, BlendMode::Multiply).unwrap();
    let base = doc
        .add_layer("base", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        base,
        0,
        rect(16, 8, 17, 4),
        &[200, 120, 40, 255].repeat(68),
        None,
    )
    .unwrap();
    let light = doc
        .add_layer("light", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        light,
        0,
        rect(24, 8, 9, 4),
        &[40, 90, 200, 140].repeat(36),
        None,
    )
    .unwrap();
    doc.set_blend_mode(light, BlendMode::Screen).unwrap();
    let fade = doc.add_group("fade", Place::Top).unwrap();
    doc.set_opacity(fade, 128).unwrap();
    let patch = doc
        .add_layer("patch", Place::Inside(fade), PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        patch,
        0,
        rect(2, 2, 10, 5),
        &[240, 220, 90, 255].repeat(50),
        None,
    )
    .unwrap();
    let shadow = doc
        .add_layer("shadow", Place::Inside(patch), PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        shadow,
        0,
        rect(6, 0, 10, 9),
        &[70, 50, 160, 255].repeat(90),
        None,
    )
    .unwrap();
    doc.set_blend_mode(shadow, BlendMode::Multiply).unwrap();
    check("blend", &doc, &Info::default());
}

/// An RGBA image of 300x300, a 2x2 grid of tiles whose right and bottom tiles are clipped to
/// 44 pixels. The top right tile is empty and is not written.
#[test]
fn tiles_2d() {
    let mut doc = Document::with_palette(320, 320, palette(), Some(0)).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    let paint = doc
        .add_layer("paint", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let pixels: Vec<u8> = (0..300u32)
        .flat_map(|y| (0..300u32).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            if x >= 256 && y < 256 && (x, y) != (299, 0) {
                [0, 0, 0, 0]
            } else {
                [(x / 20 * 17) as u8, (y / 20 * 17) as u8, 160, 255]
            }
        })
        .collect();
    doc.write_rgba(paint, 0, rect(10, 10, 300, 300), &pixels, None)
        .unwrap();
    // Only (299, 0) is visible in the top right tile, so the whole image keeps its size.
    let mut info = Info::default();
    info.name = "tiles-2d".to_owned();
    check("tiles-2d", &doc, &info);
}

/// The small document the generated files start from: an indexed and an RGBA layer, two
/// frames, metadata and the editor state.
fn base() -> (Document, Info) {
    let mut doc = Document::with_palette(8, 6, palette(), Some(0)).unwrap();
    let ground = doc
        .add_layer("ground", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let ground_pixels: Vec<u8> = (0..16).map(|i| 1 + (i % 3) as u8).collect();
    doc.write_indexed(ground, 0, rect(0, 4, 8, 2), &ground_pixels, None)
        .unwrap();
    let spark = doc
        .add_layer("spark", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.add_frame(1).unwrap();
    doc.write_rgba(
        spark,
        1,
        rect(3, 1, 2, 2),
        &[255, 236, 39, 200].repeat(4),
        None,
    )
    .unwrap();
    let mut info = Info::default();
    info.name = "base".to_owned();
    info.palette_name = "PICO-8".to_owned();
    info.color_names = names();
    info.meta.insert("title".to_owned(), "Spark".to_owned());
    let mut view = View::default();
    view.active_layer = Some(spark);
    info.view = Some(view);
    (doc, info)
}

/// Writes the base document and returns its header and chunks without `iNDX`, whose offsets
/// and sizes the edits would break.
fn base_chunks() -> ([u8; 16], Vec<RawChunk>) {
    let (doc, info) = base();
    let (header, mut chunks) = split(&octo::write(&doc, &info).unwrap());
    chunks.retain(|chunk| &chunk.tag != b"iNDX");
    (header, chunks)
}

/// Inserts a chunk right before `OEND`.
fn before_end(chunks: &mut Vec<RawChunk>, chunk: RawChunk) {
    let end = chunks.len() - 1;
    chunks.insert(end, chunk);
}

fn str_bytes(value: &str) -> Vec<u8> {
    let mut out = (value.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(value.as_bytes());
    out
}

/// Images stored without compression, codec 0.
#[test]
fn stored_images() {
    let (doc, info) = base();
    let (header, mut chunks) = base_chunks();
    for chunk in chunks.iter_mut().filter(|c| &c.tag == b"IMAG") {
        let payload = chunk.payload();
        chunk.codec = 0;
        chunk.set_payload(&payload);
    }
    check_file("stored-images", &join(&header, &chunks), &doc, &info);
}

/// An unknown private chunk that is safe to copy, `teSt`, which a reader keeps and an
/// editor writes back, and one that is unsafe to copy, `teST`, which an editor drops.
#[test]
fn unknown_chunks() {
    let (doc, mut info) = base();
    let (header, mut chunks) = base_chunks();
    before_end(&mut chunks, RawChunk::new(b"teST", b"dropped"));
    before_end(&mut chunks, RawChunk::new(b"teSt", b"kept"));
    info.unknown_chunks = vec![(*b"teSt", b"kept".to_vec())];
    let bytes = join(&header, &chunks);
    check_file("unknown-chunks", &bytes, &doc, &info);

    let again = octo::write(&doc, &info).unwrap();
    let (_, rewritten) = split(&again);
    assert!(
        rewritten
            .iter()
            .any(|c| &c.tag == b"teSt" && c.payload() == b"kept")
    );
    assert!(!rewritten.iter().any(|c| &c.tag == b"teST"));
}

/// Minor version 3, with fields after the known ones in every chunk that may grow.
#[test]
fn minor_version() {
    let (doc, info) = base();
    let (mut header, mut chunks) = base_chunks();
    header[10..12].copy_from_slice(&3u16.to_le_bytes());
    for chunk in &mut chunks {
        if &chunk.tag != b"OEND" && &chunk.tag != b"ITIL" {
            chunk.edit(|p| p.extend_from_slice(&[0xA5, 0x5A, 0, 7]));
        }
    }
    check_file("minor-version", &join(&header, &chunks), &doc, &info);
}

/// A palette with two ramps and locked colors, which this version of the library drops.
#[test]
fn ramps() {
    let (doc, info) = base();
    let (header, mut chunks) = base_chunks();
    let colors = palette();
    let mut p = 1u32.to_le_bytes().to_vec();
    p.extend_from_slice(&str_bytes("PICO-8"));
    p.extend_from_slice(&(colors.colors().len() as u16).to_le_bytes());
    for (i, color) in colors.colors().iter().enumerate() {
        p.extend_from_slice(&[color.r, color.g, color.b, color.a]);
        // Bit 0: named; bit 1: locked.
        let locked = if i % 2 == 0 { 2 } else { 0 };
        match names().get(i).cloned().flatten() {
            Some(name) => {
                p.push(1 | locked);
                p.extend_from_slice(&str_bytes(&name));
            }
            None => p.push(locked),
        }
    }
    p.extend_from_slice(&2u16.to_le_bytes());
    for (name, indices) in [("ground", &[1u8, 2, 3][..]), ("fire", &[6, 7][..])] {
        p.extend_from_slice(&str_bytes(name));
        p.extend_from_slice(&(indices.len() as u16).to_le_bytes());
        p.extend_from_slice(indices);
    }
    find(&mut chunks, b"PALT").set_payload(&p);
    check_file("ramps", &join(&header, &chunks), &doc, &info);
}

/// `mETa` with values that are not text: a bool, an integer, a list and a map. Only the
/// text values are kept.
#[test]
fn meta_values() {
    let (doc, info) = base();
    let (header, mut chunks) = base_chunks();
    let mut p = 5u32.to_le_bytes().to_vec();
    let entry = |p: &mut Vec<u8>, key: &str, kind: u8, value: &[u8]| {
        p.extend_from_slice(&str_bytes(key));
        p.push(kind);
        p.extend_from_slice(value);
    };
    entry(&mut p, "count", 2, &42i64.to_le_bytes());
    let mut list = 2u32.to_le_bytes().to_vec();
    list.extend_from_slice(&[1, 1, 7, 255, 0, 77, 255]);
    entry(&mut p, "list", 10, &list);
    let mut map = 1u32.to_le_bytes().to_vec();
    map.extend_from_slice(&str_bytes("x"));
    map.push(5);
    map.extend_from_slice(&str_bytes("nested text is dropped"));
    entry(&mut p, "map", 11, &map);
    entry(&mut p, "public", 1, &[1]);
    entry(&mut p, "title", 5, &str_bytes("Spark"));
    find(&mut chunks, b"mETa").set_payload(&p);
    check_file("meta-values", &join(&header, &chunks), &doc, &info);
}

/// Invalid files, each with the error this reader gives, and whether it is read with
/// [`ReadOptions::allow_draft`].
#[test]
fn bad_files() {
    let (header, chunks) = base_chunks();
    let file = |chunks: &[RawChunk]| join(&header, chunks);

    let mut crc = file(&chunks);
    // The last byte of the CRC of `OEND`.
    let at = crc.len() - 1;
    crc[at] ^= 1;
    let truncated = file(&chunks[..chunks.len() - 1]);
    let mut after_end = chunks.clone();
    after_end.push(RawChunk::new(b"teSt", b""));
    let mut critical = chunks.clone();
    before_end(&mut critical, RawChunk::new(b"ZZZZ", b""));
    let mut frames = chunks.clone();
    find(&mut frames, b"FRAM").edit(|p| p[..4].copy_from_slice(&u32::MAX.to_le_bytes()));
    let mut reference = chunks.clone();
    find(&mut reference, b"CELL").edit(|p| p[4..8].copy_from_slice(&999u32.to_le_bytes()));

    let mut tiles_doc = Document::with_palette(600, 40, palette(), Some(0)).unwrap();
    let marks = tiles_doc
        .add_layer("marks", Place::Top, PixelFormat::Indexed)
        .unwrap();
    for x in [0, 300, 598] {
        tiles_doc
            .write_indexed(marks, 0, rect(x, 0, 2, 2), &[7; 4], None)
            .unwrap();
    }
    let (tiles_header, mut tiles) = split(&octo::write(&tiles_doc, &Info::default()).unwrap());
    tiles.retain(|chunk| &chunk.tag != b"iNDX");
    let first = tiles.iter().position(|c| &c.tag == b"ITIL").unwrap();
    tiles.swap(first, first + 1);

    let table: [(&str, Vec<u8>, bool, OctoError); 8] = [
        ("crc", crc, true, OctoError::Crc(*b"OEND")),
        ("truncated", truncated, true, OctoError::Truncated),
        (
            "after-end",
            file(&after_end),
            true,
            OctoError::Malformed {
                chunk: *b"OEND",
                reason: "data follows the end of the file",
            },
        ),
        (
            "unknown-critical",
            file(&critical),
            true,
            OctoError::UnknownCriticalChunk(*b"ZZZZ"),
        ),
        (
            "tile-order",
            join(&tiles_header, &tiles),
            true,
            OctoError::Malformed {
                chunk: *b"ITIL",
                reason: "tiles are not in row order or repeat",
            },
        ),
        (
            "limit",
            file(&frames),
            true,
            OctoError::Limit(Limit::Frames),
        ),
        ("draft", file(&chunks), false, OctoError::Draft),
        (
            "reference",
            file(&reference),
            true,
            OctoError::BadReference {
                chunk: *b"CELL",
                id: 999,
            },
        ),
    ];
    for (name, bytes, allow_draft, error) in table {
        let path = format!("../octo/bad/{name}.octo");
        octobit_golden::check_bytes(&path, &bytes);
        let stored = octobit_golden::read_bytes(&path);
        let mut options = ReadOptions::default();
        options.allow_draft = allow_draft;
        assert_eq!(octo::read(&stored, &options).err(), Some(error), "{name}");
    }
}

/// A version 1 file, as the legacy Studio saves it, for the tests of the bindings: RGBA
/// layers, one inside a group below full opacity, a hidden one, and a palette whose first
/// color is transparent, which becomes the transparent index. Version 1 holds one frame.
#[test]
fn version_1() {
    let palette = Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(41, 173, 255),
    ])
    .unwrap();
    let mut doc = Document::with_palette(8, 6, palette, Some(0)).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    let sky = doc.add_layer("sky", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(
        sky,
        0,
        rect(0, 0, 8, 3),
        &[41, 173, 255, 255].repeat(24),
        None,
    )
    .unwrap();
    let fx = doc.add_group("fx", Place::Top).unwrap();
    let dot = doc
        .add_layer("dot", Place::Inside(fx), PixelFormat::Rgba)
        .unwrap();
    let dot_pixels: Vec<u8> = (0..9)
        .flat_map(|i| {
            if i % 2 == 0 {
                [255, 0, 77, 255]
            } else {
                [0; 4]
            }
        })
        .collect();
    doc.write_rgba(dot, 0, rect(2, 2, 3, 3), &dot_pixels, None)
        .unwrap();
    doc.set_opacity(fx, 160).unwrap();
    let hidden = doc
        .add_layer("hidden", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(hidden, 0, rect(0, 5, 8, 1), &[255; 32], None)
        .unwrap();
    doc.set_visible(hidden, false).unwrap();
    let mut info = V1Info::default();
    info.id = "studio".to_owned();
    info.name = "studio".to_owned();

    let path = "../octo/v1/studio.octo";
    octobit_golden::check_bytes(path, &octo::write_v1(&doc, &info).unwrap());
    let stored = octobit_golden::read_bytes(path);
    let Ok(OctoFile::V1(read, read_info)) = octo::read(&stored, &ReadOptions::default()) else {
        panic!("studio.octo does not read as version 1");
    };
    assert_eq!(read_info.name, "studio");
    assert_eq!(read.transparent_index(), Some(0));
    assert_eq!(read.color_mode(), PixelFormat::Rgba);
    assert_eq!(read.frame_count(), 1);
    let composite = read.composite(0, rect(0, 0, 8, 6)).unwrap();
    octobit_golden::check_rgba("../octo/v1/studio-0.png", &composite);
    assert_eq!(composite, doc.composite(0, rect(0, 0, 8, 6)).unwrap());
}
