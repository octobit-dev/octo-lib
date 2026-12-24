//! Tests of `.octo` version 1 files. Files are built the way Studio's `exportToOcto` builds them.

#![cfg(feature = "octo")]

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;
use octobit_core::octo::{self, Limit, OctoError, OctoFile, ReadOptions, V1Info};
use octobit_core::png::{PngError, encode_rgba};
use octobit_core::{
    BlendMode, Document, DocumentError, LayerId, LayerKind, Palette, PixelFormat, Place, Rect,
    Rgba8, RgbaBuffer,
};
use proptest::prelude::*;
use serde_json::{Value, json};

/// Reads a version 1 file.
fn read(bytes: &[u8]) -> Result<(Document, V1Info), OctoError> {
    match octo::read(bytes, &ReadOptions::default())? {
        OctoFile::V1(doc, info) => Ok((doc, info)),
        _ => panic!("not a version 1 file"),
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// Builds a file like `exportToOcto`: header, gzip JSON, then id and PNG per blob.
fn file(version: u16, meta: &Value, blobs: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let meta = gzip(serde_json::to_string(meta).unwrap().as_bytes());
    let mut out = b"OCTO".to_vec();
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&(meta.len() as u32).to_be_bytes());
    out.extend_from_slice(&(blobs.len() as u32).to_be_bytes());
    out.extend_from_slice(&meta);
    for (id, png) in blobs {
        out.extend_from_slice(&(id.len() as u16).to_be_bytes());
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(&(png.len() as u32).to_be_bytes());
        out.extend_from_slice(png);
    }
    out
}

fn layer(id: &str, name: &str, kind: &str, children: Value) -> Value {
    json!({
        "id": id, "name": name, "visible": true, "locked": false, "collapsed": false,
        "opacity": 1, "type": kind, "children": children,
    })
}

/// An image of the canvas size with one colored pixel.
fn png(width: u32, height: u32, x: u32, y: u32, color: Rgba8) -> Vec<u8> {
    let mut image = RgbaBuffer::new(width, height, Rgba8::TRANSPARENT).unwrap();
    image.set(x, y, color).unwrap();
    encode_rgba(&image).unwrap()
}

/// Metadata of a 4x3 project as Studio writes it. Top to bottom: a hidden, locked layer
/// "sketch" at opacity 0.5; a group "body" at opacity 0.8, folded, holding "line" over
/// "fill" and an empty group "nested"; and "background", which has no blob.
fn studio_meta() -> Value {
    let mut sketch = layer("k3j2h1g0f", "sketch", "pixel", json!([]));
    sketch["visible"] = json!(false);
    sketch["locked"] = json!(true);
    sketch["opacity"] = json!(0.5);
    let mut body = layer(
        "b0dy00000",
        "body",
        "group",
        json!([
            layer("l1ne00000", "line", "pixel", json!([])),
            layer("f1ll00000", "fill", "pixel", json!([])),
            layer("n3st00000", "nested", "group", json!([])),
        ]),
    );
    body["opacity"] = json!(0.8);
    body["collapsed"] = json!(true);
    json!({
        "id": "6f1c2a40-0000-4000-8000-000000000000",
        "name": "Hero",
        "width": 4,
        "height": 3,
        "primaryColor": "#ff004d",
        "secondaryColor": "#000000",
        "colorHistory": ["#ff004d", "#29adff"],
        "scale": 12.5,
        "activeLayerIndex": 2,
        "documentPalette": {
            "id": "document-1766000000000",
            "name": "Document",
            "type": "document",
            "colors": [
                {"id": "c1", "hex": "#ff004d"},
                {"id": "c2", "hex": "#29adff", "name": "sky"},
            ],
            "createdAt": 1766000000000u64,
            "updatedAt": 1766000000001u64,
        },
        "layers": [
            sketch,
            body,
            layer("bg0000000", "background", "pixel", json!([])),
        ],
    })
}

fn studio_file() -> Vec<u8> {
    file(
        1,
        &studio_meta(),
        &[
            ("k3j2h1g0f", png(4, 3, 0, 0, Rgba8::new(1, 2, 3, 4))),
            ("l1ne00000", png(4, 3, 1, 1, Rgba8::opaque(0, 0, 0))),
            ("f1ll00000", png(4, 3, 3, 2, Rgba8::opaque(255, 0, 77))),
        ],
    )
}

fn names(doc: &Document, list: &[LayerId]) -> Vec<String> {
    list.iter()
        .map(|&id| doc.layer(id).unwrap().name().to_owned())
        .collect()
}

#[test]
fn reads_a_studio_file() {
    let (doc, info) = read(&studio_file()).unwrap();
    assert_eq!((doc.width(), doc.height(), doc.frame_count()), (4, 3, 1));
    assert_eq!(doc.frame_duration(0), Some(100));

    // Studio lists layers top to bottom, documents bottom to top.
    assert_eq!(names(&doc, doc.roots()), ["background", "body", "sketch"]);
    let [background, body, sketch] = doc.roots().try_into().unwrap();
    let body_layer = doc.layer(body).unwrap();
    assert_eq!(body_layer.kind(), LayerKind::Group);
    assert_eq!(
        names(&doc, body_layer.children()),
        ["nested", "fill", "line"]
    );
    assert_eq!(body_layer.opacity(), 204);
    assert!(body_layer.collapsed());

    let sketch_layer = doc.layer(sketch).unwrap();
    assert!(!sketch_layer.visible());
    assert!(sketch_layer.locked());
    assert_eq!(sketch_layer.opacity(), 128);
    // Each blob becomes an RGBA cel cropped to its visible pixels.
    let cel = sketch_layer.cel(0).unwrap();
    assert_eq!(sketch_layer.format(), Some(PixelFormat::Rgba));
    assert_eq!((cel.x(), cel.y(), cel.width(), cel.height()), (0, 0, 1, 1));
    assert_eq!(cel.image().bytes(), &[1, 2, 3, 4]);
    let fill = doc.layer(body_layer.children()[1]).unwrap().cel(0).unwrap();
    assert_eq!(
        (fill.x(), fill.y(), fill.width(), fill.height()),
        (3, 2, 1, 1)
    );

    // A pixel layer without a blob has no cel.
    let background_layer = doc.layer(background).unwrap();
    assert_eq!(background_layer.kind(), LayerKind::Pixel);
    assert!(background_layer.cel(0).is_none());

    // The document is RGBA, with Studio's colors as its palette.
    assert_eq!(doc.color_mode(), PixelFormat::Rgba);
    assert_eq!(
        doc.palette(),
        &Palette::new(vec![Rgba8::opaque(255, 0, 77), Rgba8::opaque(41, 173, 255)]).unwrap()
    );

    let line = body_layer.children()[2];
    let composite = doc
        .composite(
            0,
            Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 3,
            },
        )
        .unwrap();
    assert_eq!(composite.get(1, 1), Some(Rgba8::new(0, 0, 0, 204)));
    assert_eq!(composite.get(3, 2), Some(Rgba8::new(255, 0, 77, 204)));
    assert_eq!(composite.get(0, 0), Some(Rgba8::TRANSPARENT));

    assert_eq!(info.id, "6f1c2a40-0000-4000-8000-000000000000");
    assert_eq!(info.name, "Hero");
    assert_eq!(info.primary_color, "#ff004d");
    assert_eq!(info.secondary_color, "#000000");
    assert_eq!(info.color_history, ["#ff004d", "#29adff"]);
    assert_eq!(info.scale, 12.5);
    // Panel order: sketch, body, line, fill, nested, background.
    assert_eq!(info.active_layer, Some(line));
    let palette = &info.document_palette;
    assert_eq!(palette.id, "document-1766000000000");
    assert_eq!(palette.kind, "document");
    assert_eq!(palette.colors.len(), 2);
    assert_eq!(palette.colors[1].name.as_deref(), Some("sky"));
    assert_eq!(palette.colors[0].name, None);
    assert_eq!(palette.created_at, 1766000000000.0);

    // A file just loaded has nothing to undo.
    assert!(!doc.can_undo());
}

#[test]
fn reads_the_defaults_studio_uses_for_missing_fields() {
    let meta = json!({
        "id": "p", "name": "old", "width": 2, "height": 2,
        "primaryColor": "#ffffff", "secondaryColor": "#000000",
        "layers": [{"id": "a", "name": "a", "visible": true, "locked": false, "opacity": 1,
                    "type": "pixel", "children": []}],
        "activeLayerIndex": 9,
    });
    let (doc, info) = read(&file(1, &meta, &[])).unwrap();
    assert_eq!(info.scale, 20.0);
    assert!(info.color_history.is_empty());
    assert_eq!(info.document_palette, Default::default());
    assert!(!doc.layer(doc.roots()[0]).unwrap().collapsed());
    // Studio clamps the active layer index to the list.
    assert_eq!(info.active_layer, Some(doc.roots()[0]));
}

#[test]
fn round_trips_version_1() {
    let original = studio_file();
    let (doc, info) = read(&original).unwrap();
    let written = octo::write_v1(&doc, &info).unwrap();
    assert_eq!(&written[..6], b"OCTO\x00\x01");
    let (again, again_info) = read(&written).unwrap();
    assert_eq!(again, doc);
    assert_eq!(again_info, info);
    // Writing is deterministic.
    assert_eq!(octo::write_v1(&again, &again_info).unwrap(), written);
}

#[test]
fn version_1_blob_ids_are_the_layer_ids_studio_reads() {
    let mut doc = Document::new(2, 2).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.add_layer("empty", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        a,
        0,
        Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        },
        &[9, 9, 9, 255],
        None,
    )
    .unwrap();
    let bytes = octo::write_v1(&doc, &V1Info::default()).unwrap();
    // One blob: the transparent layer has none.
    assert_eq!(&bytes[10..14], &1u32.to_be_bytes());
    let meta_len = u32::from_be_bytes(bytes[6..10].try_into().unwrap()) as usize;
    let blob = &bytes[14 + meta_len..];
    let id_len = u16::from_be_bytes([blob[0], blob[1]]) as usize;
    assert_eq!(&blob[2..2 + id_len], a.to_string().as_bytes());

    let mut json = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::GzDecoder::new(&bytes[14..14 + meta_len]),
        &mut json,
    )
    .unwrap();
    let meta: Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(meta["layers"][1]["id"], json!(a.to_string()));
    assert_eq!(meta["layers"][0]["name"], json!("empty"));
    assert_eq!(meta["layers"][1]["opacity"], json!(1.0));
    assert_eq!(meta["scale"], json!(20.0));
}

#[test]
fn round_trips_edits_and_an_unset_active_layer() {
    let (mut doc, mut info) = read(&studio_file()).unwrap();
    let line = doc.layer(doc.roots()[1]).unwrap().children()[2];
    doc.write_rgba(
        line,
        0,
        Rect {
            x: 2,
            y: 0,
            width: 2,
            height: 1,
        },
        &[1, 2, 3, 255, 4, 5, 6, 128],
        None,
    )
    .unwrap();
    doc.set_opacity(line, 77).unwrap();
    info.active_layer = None;

    let written = octo::write_v1(&doc, &info).unwrap();
    assert_eq!(&written[..6], b"OCTO\x00\x01");
    let (again, again_info) = read(&written).unwrap();
    assert_eq!(again, doc);
    // An unset active layer is written as the first one.
    assert_eq!(
        again_info.active_layer,
        Some(*again.roots().last().unwrap())
    );
}

#[test]
fn writing_needs_exactly_one_frame() {
    let (mut doc, info) = read(&studio_file()).unwrap();
    doc.add_frame(1).unwrap();
    doc.add_frame(2).unwrap();
    assert_eq!(
        octo::write_v1(&doc, &info),
        Err(OctoError::TooManyFrames { frames: 3 })
    );
}

fn written_meta(bytes: &[u8]) -> Value {
    serde_json::from_slice(&written_json(bytes)).unwrap()
}

fn written_json(bytes: &[u8]) -> Vec<u8> {
    let meta_len = u32::from_be_bytes(bytes[6..10].try_into().unwrap()) as usize;
    let mut json = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::GzDecoder::new(&bytes[14..14 + meta_len]),
        &mut json,
    )
    .unwrap();
    json
}

#[test]
fn drops_the_frame_duration_and_keeps_unknown_fields() {
    let mut meta = studio_meta();
    meta["futureField"] = json!({"kept": [1, 2]});
    let (mut doc, info) = read(&file(1, &meta, &[])).unwrap();
    doc.set_frame_duration(0, 250).unwrap();
    let written = octo::write_v1(&doc, &info).unwrap();
    assert_eq!(&written[..6], b"OCTO\x00\x01");
    let (again, again_info) = read(&written).unwrap();
    // Version 1 has no durations, so the frame reads back with the default.
    assert_eq!(again.frame_duration(0), Some(100));
    assert_eq!(again_info, info);

    let written = written_meta(&written);
    assert_eq!(written["futureField"], json!({"kept": [1, 2]}));
    assert_eq!(written.get("frames"), None);

    // `frames` is not part of version 1: it is not read, only kept like any unknown field.
    let mut meta = studio_meta();
    meta["frames"] = json!([{"duration": 40}, {"duration": 60}]);
    let (doc, info) = read(&file(1, &meta, &[])).unwrap();
    assert_eq!(doc.frame_count(), 1);
    assert_eq!(doc.frame_duration(0), Some(100));
    let written = written_meta(&octo::write_v1(&doc, &info).unwrap());
    assert_eq!(written["frames"], meta["frames"]);
}

#[test]
fn every_opacity_survives_a_round_trip() {
    let mut doc = Document::new(1, 1).unwrap();
    // Files from version 1 are RGBA documents.
    doc.set_color_mode(PixelFormat::Rgba);
    for opacity in 0..=255 {
        let id = doc.add_layer("l", Place::Top, PixelFormat::Rgba).unwrap();
        doc.set_opacity(id, opacity).unwrap();
    }
    let (again, _) = read(&octo::write_v1(&doc, &V1Info::default()).unwrap()).unwrap();
    assert_eq!(again, doc);
}

fn read_err(bytes: &[u8]) -> OctoError {
    read(bytes).unwrap_err()
}

#[test]
fn rejects_malformed_headers() {
    let good = studio_file();
    assert_eq!(read_err(b""), OctoError::Truncated);
    assert_eq!(read_err(b"OCT"), OctoError::Truncated);
    assert_eq!(read_err(b"PNG\x00\x00\x01"), OctoError::NotOcto);
    assert_eq!(read_err(&good[..13]), OctoError::Truncated);

    for version in [0u16, 2, 3, 0xffff] {
        let mut bad = good.clone();
        bad[4..6].copy_from_slice(&version.to_be_bytes());
        assert_eq!(read_err(&bad), OctoError::UnsupportedVersion(version));
    }

    let mut bad = good.clone();
    bad[6..10].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(read_err(&bad), OctoError::Truncated);

    let mut bad = good.clone();
    bad[10..14].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(read_err(&bad), OctoError::Truncated);

    assert_eq!(read_err(&good[..good.len() - 1]), OctoError::Truncated);
}

#[test]
fn rejects_bad_metadata() {
    let mut out = b"OCTO\x00\x01".to_vec();
    out.extend_from_slice(&5u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(b"hello");
    assert!(matches!(read_err(&out), OctoError::Gzip(_)));

    let json = gzip(b"{\"width\": 2,");
    let mut out = b"OCTO\x00\x01".to_vec();
    out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&json);
    assert!(matches!(read_err(&out), OctoError::Json(_)));

    let mut meta = studio_meta();
    meta["layers"][0]["type"] = json!("vector");
    assert!(matches!(read_err(&file(1, &meta, &[])), OctoError::Json(_)));

    let mut meta = studio_meta();
    meta["width"] = json!(0);
    assert!(matches!(
        read_err(&file(1, &meta, &[])),
        OctoError::Document(_)
    ));

    let mut meta = studio_meta();
    meta["width"] = json!(10000);
    meta["height"] = json!(10000);
    assert_eq!(
        read_err(&file(1, &meta, &[])),
        OctoError::Limit(Limit::Canvas {
            width: 10000,
            height: 10000
        })
    );

    let mut meta = studio_meta();
    meta["layers"][2]["id"] = json!("k3j2h1g0f");
    assert_eq!(
        read_err(&file(1, &meta, &[])),
        OctoError::DuplicateLayerId("k3j2h1g0f".into())
    );
}

#[test]
fn rejects_metadata_that_expands_beyond_16_mib() {
    let mut meta = studio_meta();
    meta["padding"] = json!(" ".repeat(17 * 1024 * 1024));
    assert_eq!(
        read_err(&file(1, &meta, &[])),
        OctoError::Limit(Limit::Metadata)
    );
}

#[test]
fn rejects_deep_nesting_and_too_many_pixels() {
    let mut tree = json!([]);
    for level in 0..33 {
        tree = json!([layer(&format!("g{level}"), "g", "group", tree)]);
    }
    let mut meta = studio_meta();
    meta["layers"] = tree;
    assert_eq!(read_err(&file(1, &meta, &[])), OctoError::TooDeep);

    // 4096x4096 is allowed, but 17 blobs of that size are more than 256 Mi pixels. They are
    // counted before any is decoded.
    let mut meta = studio_meta();
    meta["width"] = json!(4096);
    meta["height"] = json!(4096);
    let ids: Vec<String> = (0..17).map(|i| i.to_string()).collect();
    meta["layers"] = ids
        .iter()
        .map(|id| layer(id, "a", "pixel", json!([])))
        .collect();
    let blobs: Vec<_> = ids.iter().map(|id| (id.as_str(), Vec::new())).collect();
    assert_eq!(
        read_err(&file(1, &meta, &blobs)),
        OctoError::Limit(Limit::TotalPixels)
    );
}

#[test]
fn rejects_bad_blobs() {
    let meta = studio_meta();
    let good = png(4, 3, 0, 0, Rgba8::opaque(1, 1, 1));

    assert_eq!(
        read_err(&file(1, &meta, &[("nobody", good.clone())])),
        OctoError::UnknownBlob("nobody".into())
    );
    assert_eq!(
        read_err(&file(1, &meta, &[("b0dy00000", good.clone())])),
        OctoError::UnknownBlob("b0dy00000".into())
    );
    assert_eq!(
        read_err(&file(
            1,
            &meta,
            &[("l1ne00000", good.clone()), ("l1ne00000", good.clone())]
        )),
        OctoError::DuplicateBlob("l1ne00000".into())
    );
    assert_eq!(
        read_err(&file(
            1,
            &meta,
            &[("l1ne00000", png(5, 3, 0, 0, Rgba8::TRANSPARENT))]
        )),
        OctoError::BlobSize {
            id: "l1ne00000".into(),
            width: 5,
            height: 3
        }
    );
    assert!(matches!(
        read_err(&file(1, &meta, &[("l1ne00000", b"not a png".to_vec())])),
        OctoError::Png(_)
    ));

    // An indexed blob whose palette has 7 bytes.
    let mut palette_meta = studio_meta();
    palette_meta["width"] = json!(4);
    palette_meta["height"] = json!(1);
    let blob = include_bytes!("../../../tests/png/plte-7-bytes.png").to_vec();
    assert!(matches!(
        read_err(&file(1, &palette_meta, &[("l1ne00000", blob)])),
        OctoError::Png(PngError::Codec(_))
    ));

    let mut bad_id = file(1, &meta, &[("l1ne00000", good)]);
    let meta_len = u32::from_be_bytes(bad_id[6..10].try_into().unwrap()) as usize;
    bad_id[14 + meta_len + 2] = 0xff;
    assert_eq!(read_err(&bad_id), OctoError::InvalidBlobId);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn reading_arbitrary_bytes_never_panics(
        bytes in prop::collection::vec(any::<u8>(), 0..256),
        header in any::<bool>(),
    ) {
        let mut data = if header { b"OCTO\x00\x01".to_vec() } else { Vec::new() };
        data.extend_from_slice(&bytes);
        let _ = read(&data);
    }

    #[test]
    fn reading_corrupted_files_never_panics(
        edits in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..8),
        cut in any::<prop::sample::Index>(),
        truncate in any::<bool>(),
    ) {
        let mut data = studio_file();
        for (at, value) in edits {
            let i = at.index(data.len());
            data[i] = value;
        }
        if truncate {
            data.truncate(cut.index(data.len()));
        }
        let _ = read(&data);
    }

    #[test]
    fn reading_files_with_corrupted_metadata_never_panics(
        edits in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..8),
    ) {
        let mut json = serde_json::to_vec(&studio_meta()).unwrap();
        for (at, value) in edits {
            let i = at.index(json.len());
            json[i] = value;
        }
        let meta = gzip(&json);
        let mut data = b"OCTO\x00\x01".to_vec();
        data.extend_from_slice(&(meta.len() as u32).to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&meta);
        let _ = read(&data);
    }
}

#[test]
fn layer_ids_survive_a_round_trip_and_new_ids_stay_unique() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    doc.remove_layer(a).unwrap();
    let b = doc
        .add_layer("b", Place::Inside(g), PixelFormat::Rgba)
        .unwrap();
    let (mut again, _) = read(&octo::write_v1(&doc, &V1Info::default()).unwrap()).unwrap();
    assert_eq!(again.roots(), &[g]);
    assert_eq!(again.layer(g).unwrap().children(), &[b]);
    let c = again.add_layer("c", Place::Top, PixelFormat::Rgba).unwrap();
    assert!(c > b);

    // Studio's ids are strings, so layers are numbered in file order.
    let (mut studio, _) = read(&studio_file()).unwrap();
    assert_eq!(studio.roots().last(), Some(&LayerId::new(1)));
    // Six layers, the palette, then three images and three cels.
    assert_eq!(
        studio.add_layer("new", Place::Top, PixelFormat::Rgba),
        Ok(LayerId::new(14))
    );

    // One id that is not a number renumbers all layers.
    let meta = json!({
        "width": 1, "height": 1,
        "layers": [layer("9", "a", "pixel", json!([])), layer("x", "b", "pixel", json!([]))],
    });
    let (mixed, _) = read(&file(1, &meta, &[])).unwrap();
    assert_eq!(mixed.roots(), &[LayerId::new(2), LayerId::new(1)]);
}

#[test]
fn a_kept_id_near_the_limit_never_comes_back() {
    let meta = json!({
        "width": 1, "height": 1,
        "layers": [layer("4294967293", "a", "pixel", json!([]))],
    });
    let (mut doc, _) = read(&file(1, &meta, &[])).unwrap();
    assert_eq!(doc.roots(), &[LayerId::new(u32::MAX - 2)]);
    assert_eq!(
        doc.add_layer("b", Place::Top, PixelFormat::Rgba),
        Ok(LayerId::new(u32::MAX - 1))
    );
    assert_eq!(
        doc.add_layer("c", Place::Top, PixelFormat::Rgba),
        Err(DocumentError::IdsExhausted)
    );
    assert_eq!(
        doc.roots(),
        &[LayerId::new(u32::MAX - 2), LayerId::new(u32::MAX - 1)]
    );

    // A larger id leaves the document no id to hand out, so the layers are numbered from
    // 1, and the palette takes 2.
    let meta = json!({
        "width": 1, "height": 1,
        "layers": [layer("4294967294", "a", "pixel", json!([]))],
    });
    let (mut doc, _) = read(&file(1, &meta, &[])).unwrap();
    assert_eq!(doc.roots(), &[LayerId::new(1)]);
    assert_eq!(
        doc.add_layer("b", Place::Top, PixelFormat::Rgba),
        Ok(LayerId::new(3))
    );
}

#[test]
fn canvas_sizes_may_be_integer_floats() {
    let mut meta = studio_meta();
    meta["width"] = json!(4.0);
    meta["height"] = json!(3.0);
    let (doc, _) = read(&file(1, &meta, &[])).unwrap();
    assert_eq!((doc.width(), doc.height()), (4, 3));

    for bad in [
        json!(4.5),
        json!(-4.0),
        json!(-4),
        json!(1e10),
        json!(4294967296u64),
    ] {
        let mut meta = studio_meta();
        meta["width"] = bad;
        assert!(matches!(read_err(&file(1, &meta, &[])), OctoError::Json(_)));
    }
}

#[test]
fn times_that_are_not_finite_are_written_as_0() {
    let (doc, mut info) = read(&studio_file()).unwrap();
    info.document_palette.created_at = f64::NAN;
    info.document_palette.updated_at = f64::INFINITY;
    let (_, again) = read(&octo::write_v1(&doc, &info).unwrap()).unwrap();
    assert_eq!(again.document_palette.created_at, 0.0);
    assert_eq!(again.document_palette.updated_at, 0.0);

    let mut meta = studio_meta();
    meta["documentPalette"]["createdAt"] = Value::Null;
    meta["documentPalette"]["updatedAt"] = Value::Null;
    let (_, info) = read(&file(1, &meta, &[])).unwrap();
    assert_eq!(info.document_palette.created_at, 0.0);
    assert_eq!(info.document_palette.updated_at, 0.0);
}

#[test]
fn writing_needs_a_layer() {
    let doc = Document::new(2, 2).unwrap();
    assert_eq!(
        octo::write_v1(&doc, &V1Info::default()),
        Err(OctoError::NoLayers)
    );
}

#[test]
fn writing_refuses_what_version_1_cannot_store() {
    let (doc, info) = read(&studio_file()).unwrap();

    let mut indexed = doc.clone();
    let id = indexed
        .add_layer("indexed", Place::Top, PixelFormat::Indexed)
        .unwrap();
    assert_eq!(
        octo::write_v1(&indexed, &info),
        Err(OctoError::IndexedLayer(id))
    );

    let all = rect(0, 0, 4, 3);
    let sketch = *doc
        .roots()
        .iter()
        .find(|&&id| doc.layer(id).unwrap().name() == "sketch")
        .unwrap();
    let mut doc = doc;
    doc.set_locked(sketch, false).unwrap();
    assert!(doc.layer(sketch).unwrap().cel(0).is_some());
    let mut faded = doc.clone();
    faded.set_cel_opacity(sketch, 0, 200).unwrap();
    assert_eq!(
        octo::write_v1(&faded, &info),
        Err(OctoError::CelOpacity(sketch))
    );

    let mut blended = doc.clone();
    blended.set_blend_mode(sketch, BlendMode::Multiply).unwrap();
    assert_eq!(
        octo::write_v1(&blended, &info),
        Err(OctoError::BlendMode(sketch))
    );

    // A cel that sticks out of the canvas would lose pixels.
    let mut moved = doc.clone();
    moved.set_cel_position(sketch, 0, -1, 0).unwrap();
    assert_eq!(
        octo::write_v1(&moved, &info),
        Err(OctoError::OffCanvas(sketch))
    );

    // Empty pixels off the canvas do not count: only (3, 2) is left, at (2, 1) after the move.
    let mut moved = doc.clone();
    moved
        .write_rgba(sketch, 0, rect(3, 2, 1, 1), &[9, 9, 9, 255], None)
        .unwrap();
    moved
        .write_rgba(sketch, 0, rect(0, 0, 1, 1), &[0; 4], None)
        .unwrap();
    moved.set_cel_position(sketch, 0, -1, -1).unwrap();
    let (back, _) = read(&octo::write_v1(&moved, &info).unwrap()).unwrap();
    assert_eq!(back.composite(0, all), moved.composite(0, all));
    let cel = back.layer(sketch).unwrap().cel(0).unwrap();
    assert_eq!((cel.x(), cel.y(), cel.width(), cel.height()), (2, 1, 1, 1));
}

#[test]
fn a_blob_with_only_transparent_pixels_reads_as_no_cel() {
    let meta = json!({
        "width": 3,
        "height": 2,
        "layers": [layer("1", "empty", "pixel", json!([]))],
    });
    let blob = png(3, 2, 0, 0, Rgba8::new(10, 20, 30, 0));
    let (doc, _) = read(&file(1, &meta, &[("1", blob)])).unwrap();
    let id = doc.roots()[0];
    assert!(doc.layer(id).unwrap().cel(0).is_none());
    assert_eq!(doc.layer(id).unwrap().format(), Some(PixelFormat::Rgba));
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn writes_the_document_palette_and_keeps_swatch_names_that_still_match() {
    let (mut doc, info) = read(&studio_file()).unwrap();
    let written = written_meta(&octo::write_v1(&doc, &info).unwrap());
    assert_eq!(
        written["documentPalette"]["colors"],
        studio_meta()["documentPalette"]["colors"]
    );

    let palette = Palette::new(vec![
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(1, 2, 3),
        Rgba8::new(4, 5, 6, 7),
    ])
    .unwrap();
    doc.set_palette(palette).unwrap();
    let written = written_meta(&octo::write_v1(&doc, &info).unwrap());
    let palette = &written["documentPalette"];
    assert_eq!(palette["id"], "document-1766000000000");
    assert_eq!(
        palette["colors"],
        json!([
            {"id": "c1", "hex": "#ff004d"},
            {"id": "c2", "hex": "#010203"},
            {"id": "color-2", "hex": "#04050607"},
        ])
    );
    let (again, _) = read(&octo::write_v1(&doc, &info).unwrap()).unwrap();
    assert_eq!(again.palette(), doc.palette());
}

#[test]
fn layers_without_pixels_do_not_count_towards_the_pixel_limit() {
    for (side, layers) in [(8192, 5), (1024, 257), (512, 1025)] {
        let mut doc = Document::new(side, side).unwrap();
        doc.set_color_mode(PixelFormat::Rgba);
        for _ in 0..layers {
            doc.add_layer("empty", Place::Top, PixelFormat::Rgba)
                .unwrap();
        }
        let bytes = octo::write_v1(&doc, &V1Info::default()).unwrap();
        assert_eq!(read(&bytes).unwrap().0, doc, "{layers} layers of {side}");
    }
}

#[test]
fn writing_checks_the_metadata_limit() {
    let mut doc = Document::new(1, 1).unwrap();
    doc.add_layer(&"a".repeat(17 << 20), Place::Top, PixelFormat::Rgba)
        .unwrap();
    assert_eq!(
        octo::write_v1(&doc, &V1Info::default()),
        Err(OctoError::Limit(Limit::Metadata))
    );
}

/// Metadata of a 1x1 canvas with one unknown field of this JSON text.
fn with_unknown(text: &str) -> Vec<u8> {
    let json = format!(r#"{{"width":1,"height":1,"layers":[],"x":{text}}}"#);
    let meta = gzip(json.as_bytes());
    let mut out = b"OCTO\x00\x01".to_vec();
    out.extend_from_slice(&(meta.len() as u32).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&meta);
    out
}

#[test]
fn rejects_metadata_with_too_many_values() {
    // Around `x` there are the object, three commas and the empty list of layers.
    let zeros = |count: usize| format!("[{}0]", "0,".repeat(count - 1));
    let most = 1024 * 1024 - 6;
    let (_, info) = read(&with_unknown(&zeros(most))).unwrap();
    assert_ne!(info, V1Info::default());
    let error = OctoError::Limit(Limit::MetadataValues);
    assert_eq!(read_err(&with_unknown(&zeros(most + 1))), error);

    // Small values that would take gigabytes.
    let nested = format!("{}0{}", r#"{"":"#.repeat(100), "}".repeat(100));
    for value in [r#"{"":0}"#, "[0]", "{}", &nested] {
        let count = (15 << 20) / (value.len() + 1);
        let text = format!("[{}0]", format!("{value},").repeat(count));
        assert_eq!(read_err(&with_unknown(&text)), error, "{count} values");
    }
    // Commas and brackets in a string are one value.
    let text = r#"[{,\""#.repeat(1 << 20);
    read(&with_unknown(&format!("\"{text}\""))).unwrap();
}

#[test]
fn writing_checks_the_number_of_values() {
    let mut doc = Document::new(1, 1).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let mut info = V1Info::default();
    info.color_history = vec![String::new(); 1024 * 1024];
    assert_eq!(
        octo::write_v1(&doc, &info),
        Err(OctoError::Limit(Limit::MetadataValues))
    );
}

#[test]
fn a_file_with_65535_layers_reads_back() {
    let mut doc = Document::new(1, 1).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    for i in 0..65535 {
        doc.add_layer(&format!("Layer {i}"), Place::Top, PixelFormat::Rgba)
            .unwrap();
    }
    let bytes = octo::write_v1(&doc, &V1Info::default()).unwrap();
    assert_eq!(read(&bytes).unwrap().0, doc);
}

#[test]
fn a_scale_that_is_not_finite_reads_back_as_20() {
    let (doc, mut info) = read(&studio_file()).unwrap();
    for scale in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        info.scale = scale;
        let bytes = octo::write_v1(&doc, &info).unwrap();
        assert_eq!(written_meta(&bytes)["scale"], Value::Null);
        assert_eq!(read(&bytes).unwrap().1.scale, 20.0);
    }
}

/// A file with one layer and the unknown field `x`.
fn with_layer_and_unknown(x: f64) -> Vec<u8> {
    let mut meta = studio_meta();
    meta["x"] = json!(x);
    file(1, &meta, &[])
}

proptest! {
    /// Floats come back with the same bits, in known and unknown fields.
    #[test]
    fn floats_survive_a_round_trip(
        scale in proptest::num::f64::NORMAL | proptest::num::f64::SUBNORMAL | proptest::num::f64::ZERO,
        time in 0.0..1e13f64,
    ) {
        let (doc, mut info) = read(&with_layer_and_unknown(scale)).unwrap();
        info.scale = scale;
        info.document_palette.created_at = time;
        let bytes = octo::write_v1(&doc, &info).unwrap();
        let (_, again) = read(&bytes).unwrap();
        prop_assert_eq!(again.scale.to_bits(), scale.to_bits());
        prop_assert_eq!(again.document_palette.created_at.to_bits(), time.to_bits());
        prop_assert_eq!(&again, &info);
        let text = String::from_utf8(written_json(&bytes)).unwrap();
        prop_assert!(text.contains(&format!("\"x\":{}", json!(scale))), "{}", text);
    }
}

#[test]
fn a_scale_that_used_to_change_survives() {
    let (doc, mut info) = read(&studio_file()).unwrap();
    info.scale = 1.7908399015830119;
    let (_, again) = read(&octo::write_v1(&doc, &info).unwrap()).unwrap();
    assert_eq!(again.scale, 1.7908399015830119);
}
