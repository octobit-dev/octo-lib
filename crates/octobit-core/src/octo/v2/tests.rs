//! Reader and writer agree on every limit. The limits here are small, so random documents
//! reach them.

use proptest::collection::{btree_map, vec};
use proptest::prelude::*;

use super::container::{Chunks, MAX_CHUNKS, OutChunk, header};
use super::read::read_within;
use super::write::write_within;
use super::{Info, LIMITS, Limits, View};
use crate::octo::{Limit, OctoError, ReadOptions};
use crate::{Document, Palette, PixelFormat, Place, Rect, Rgba8};

const DRAFTS: ReadOptions = ReadOptions { allow_draft: true };

/// One layer: its name and the images of its frames as (frame, x, y, width, height).
type LayerPlan = (bool, String, Vec<(usize, u32, u32, u32, u32)>);

fn document() -> impl Strategy<Value = Document> {
    let image = (0..4usize, 0..8u32, 0..8u32, 1..=8u32, 1..=8u32);
    let layer = (any::<bool>(), "[a-z\u{e9}]{0,6}", vec(image, 0..3));
    (1..5usize, vec(layer, 0..5)).prop_map(|(frames, layers)| build(frames, &layers))
}

fn build(frames: usize, layers: &[LayerPlan]) -> Document {
    let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(1, 2, 3)]).unwrap();
    let mut doc = Document::with_palette(16, 16, palette, Some(0)).unwrap();
    for _ in 1..frames {
        doc.add_frame(0).unwrap();
    }
    for (rgba, name, images) in layers {
        let format = if *rgba {
            PixelFormat::Rgba
        } else {
            PixelFormat::Indexed
        };
        let layer = doc.add_layer(name, Place::Top, format).unwrap();
        for &(frame, x, y, width, height) in images {
            let area = Rect {
                x,
                y,
                width,
                height,
            };
            let frame = frame % frames;
            let len = (width * height) as usize;
            if *rgba {
                doc.write_rgba(layer, frame, area, &vec![255; len * 4], None)
                    .unwrap();
            } else {
                doc.write_indexed(layer, frame, area, &vec![1; len], None)
                    .unwrap();
            }
        }
    }
    doc
}

fn info() -> impl Strategy<Value = Info> {
    let color = proptest::option::of("[a-z]{0,6}");
    (
        ("[a-z]{0,6}", "[a-z]{0,6}", vec(color, 0..3)),
        btree_map("[a-z]{0,4}", "[a-z]{0,6}", 0..5),
        any::<bool>(),
        vec(vec(any::<u8>(), 0..20), 0..4),
    )
        .prop_map(
            |((name, palette_name, mut color_names), meta, view, unknown)| {
                // Reading leaves out trailing colors without a name.
                while color_names.last().is_some_and(Option::is_none) {
                    color_names.pop();
                }
                Info {
                    name,
                    palette_name,
                    color_names,
                    meta,
                    view: view.then(View::default),
                    unknown_chunks: unknown.into_iter().map(|p| (*b"zZZz", p)).collect(),
                    ..Info::default()
                }
            },
        )
}

/// One limit lowered to about what the documents above need.
fn limits() -> impl Strategy<Value = Limits> {
    prop_oneof![
        (5..40usize).prop_map(|chunks| Limits { chunks, ..LIMITS }),
        (1..150u64).prop_map(|image_pixels| Limits {
            image_pixels,
            ..LIMITS
        }),
        (0..400u64).prop_map(|total_pixels| Limits {
            total_pixels,
            ..LIMITS
        }),
        (0..5usize).prop_map(|layers| Limits { layers, ..LIMITS }),
        (1..5usize).prop_map(|frames| Limits { frames, ..LIMITS }),
        (0..8usize).prop_map(|cels| Limits { cels, ..LIMITS }),
        (0..80usize).prop_map(|strings| Limits { strings, ..LIMITS }),
        (0..5usize).prop_map(|map_entries| Limits {
            map_entries,
            ..LIMITS
        }),
        (0..50usize).prop_map(|unknown| Limits { unknown, ..LIMITS }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    /// Under the same limits, a file is written exactly when it reads back, with an equal
    /// result, and both sides name the same limit.
    #[test]
    fn a_file_is_written_only_if_it_reads_back(
        doc in document(),
        info in info(),
        limits in limits(),
    ) {
        let full = write_within(&doc, &info, &LIMITS, false).unwrap();
        let (read_doc, read_info) = read_within(&full, &DRAFTS, &LIMITS).unwrap();
        prop_assert_eq!(&read_info, &info);
        prop_assert_eq!(&write_within(&read_doc, &read_info, &LIMITS, false).unwrap(), &full);

        match write_within(&doc, &info, &limits, false) {
            Ok(bytes) => {
                prop_assert_eq!(&bytes, &full);
                let again = read_within(&bytes, &DRAFTS, &limits);
                prop_assert_eq!(again, Ok((read_doc, read_info)));
            }
            Err(error) => {
                prop_assert!(matches!(error, OctoError::Limit(_)), "{:?}", error);
                prop_assert_eq!(read_within(&full, &DRAFTS, &limits).err(), Some(error));
            }
        }
    }
}

#[test]
fn every_string_the_writer_writes_counts() {
    let mut doc = build(1, &[(true, "ab".to_owned(), Vec::new())]);
    doc.add_group("c", Place::Top).unwrap();
    let info = Info {
        name: "de".to_owned(),
        palette_name: "f".to_owned(),
        // The palette has two colors, so the last name is not written.
        color_names: ["g", "h", "not written"].map(|n| Some(n.to_owned())).into(),
        meta: [("ij".to_owned(), "klm".to_owned())].into(),
        ..Info::default()
    };
    let bytes = write_within(&doc, &info, &LIMITS, false).unwrap();
    for strings in 0..=14 {
        let limits = Limits { strings, ..LIMITS };
        let expected = (strings < 13).then_some(OctoError::Limit(Limit::Strings));
        assert_eq!(write_within(&doc, &info, &limits, false).err(), expected);
        assert_eq!(read_within(&bytes, &DRAFTS, &limits).err(), expected);
    }
}

/// Names of ramps and keys and texts inside `mETa` values, which the reader drops and the
/// writer never writes, count too.
#[test]
fn strings_that_are_dropped_count() {
    let name = |out: &mut Vec<u8>, text: &str| {
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out.extend_from_slice(text.as_bytes());
    };
    let doc = build(1, &[]);
    let bytes = write_within(&doc, &Info::default(), &LIMITS, false).unwrap();
    let palette_id = doc.model().palette_id;

    // A palette without a name, with one color and the ramp "ab" of that color.
    let mut palt = palette_id.to_le_bytes().to_vec();
    name(&mut palt, "");
    palt.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0]);
    palt.extend_from_slice(&[1, 0]);
    name(&mut palt, "ab");
    palt.extend_from_slice(&[1, 0, 0]);

    // The key "cde" with the map {"f": ["ghijk"]}.
    let mut meta = 1u32.to_le_bytes().to_vec();
    name(&mut meta, "cde");
    meta.push(11);
    meta.extend_from_slice(&1u32.to_le_bytes());
    name(&mut meta, "f");
    meta.push(10);
    meta.extend_from_slice(&1u32.to_le_bytes());
    meta.push(5);
    name(&mut meta, "ghijk");

    let mut file = header().to_vec();
    let mut chunks = Chunks::open(&bytes, MAX_CHUNKS).unwrap();
    while let Ok(chunk) = chunks.next_chunk() {
        let payload = match &chunk.tag {
            b"iNDX" => continue,
            b"PALT" => palt.clone(),
            _ => chunk.payload().unwrap().into_owned(),
        };
        if chunk.tag == *b"OEND" {
            let meta = OutChunk::stored(*b"mETa", meta.clone()).unwrap();
            meta.append_to(&mut file).unwrap();
        }
        let chunk = OutChunk::stored(chunk.tag, payload).unwrap();
        chunk.append_to(&mut file).unwrap();
    }

    for strings in 0..=12 {
        let limits = Limits { strings, ..LIMITS };
        let expected = (strings < 11).then_some(OctoError::Limit(Limit::Strings));
        assert_eq!(read_within(&file, &DRAFTS, &limits).err(), expected);
    }
}
