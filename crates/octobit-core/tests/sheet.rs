//! Golden tests for sprite sheets: the sheet images in `tests/golden/core/sheet-*.png` and, with
//! the `json` feature, the JSON data in `tests/golden/core/sheet-*.json`.

use std::num::NonZeroU32;

use octobit_core::animation::{Direction, Tag};
use octobit_core::sheet::{self, Frame, Layout, Options};
use octobit_core::{IndexedBuffer, Palette, Rgba8, RgbaBuffer};

const WIDTH: u32 = 9;
const HEIGHT: u32 = 7;

fn palette() -> Palette {
    Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
    ])
    .unwrap()
}

/// A 3x3 ball with its top left corner at (`x`, `y`), and a green shadow on the bottom row.
fn ball(x: u32, y: u32, shadow: bool) -> IndexedBuffer {
    let mut frame = IndexedBuffer::new(WIDTH, HEIGHT, 0).unwrap();
    for (dx, dy, index) in [(1, 0, 3), (0, 1, 3), (1, 1, 2), (2, 1, 3), (1, 2, 1)] {
        frame.set(x + dx, y + dy, index).unwrap();
    }
    if shadow {
        for dx in 0..3 {
            frame.set(x + dx, HEIGHT - 1, 4).unwrap();
        }
    }
    frame
}

/// Eight 9x7 frames: a ball rolls and falls, one frame is empty, frame 5 repeats frame 0 and
/// frame 6 is frame 3's ball without its shadow at another spot.
fn frames() -> Vec<IndexedBuffer> {
    vec![
        ball(0, 0, true),
        ball(2, 1, true),
        ball(4, 2, true),
        ball(6, 3, true),
        IndexedBuffer::new(WIDTH, HEIGHT, 0).unwrap(),
        ball(0, 0, true),
        ball(3, 0, false),
        ball(6, 4, false),
    ]
}

fn with_durations(images: &[IndexedBuffer]) -> Vec<Frame<'_, IndexedBuffer>> {
    images
        .iter()
        .zip(0..)
        .map(|(image, i)| Frame {
            image,
            duration: 100 + 20 * i,
        })
        .collect()
}

fn to_rgba(image: &IndexedBuffer, palette: &Palette) -> RgbaBuffer {
    let bytes = image
        .pixels()
        .iter()
        .flat_map(|&i| {
            let c = palette.get(i).unwrap();
            [c.r, c.g, c.b, c.a]
        })
        .collect();
    RgbaBuffer::from_bytes(image.width(), image.height(), bytes).unwrap()
}

fn tags() -> Vec<Tag> {
    let mut bounce = Tag::new("bounce \"fast\"", 5, 7);
    bounce.direction = Direction::PingPong;
    bounce.repeat = 2;
    bounce.color = Rgba8::new(255, 0, 77, 128);
    vec![Tag::new("roll", 0, 3), bounce]
}

/// Options of the packed RGBA sheet, which also gives the JSON files.
fn packed() -> Options {
    Options {
        layout: Layout::Packed { max_width: None },
        spacing: 1,
        border: 1,
        trim: true,
        merge_duplicates: true,
        ..Options::default()
    }
}

fn packed_sheet() -> sheet::Sheet<RgbaBuffer> {
    let palette = palette();
    let images: Vec<RgbaBuffer> = frames().iter().map(|f| to_rgba(f, &palette)).collect();
    let frames: Vec<Frame<'_, RgbaBuffer>> = images
        .iter()
        .zip(0..)
        .map(|(image, i)| Frame {
            image,
            duration: 100 + 20 * i,
        })
        .collect();
    sheet::pack_rgba(&frames, &tags(), &packed()).unwrap()
}

fn count(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

#[test]
fn indexed_sheets_in_every_simple_layout() {
    let palette = palette();
    let images = frames();
    let frames = with_durations(&images);
    let cases = [
        (
            "core/sheet-horizontal.png",
            Options {
                spacing: 1,
                border: 1,
                ..Options::default()
            },
        ),
        (
            "core/sheet-vertical.png",
            Options {
                layout: Layout::Vertical,
                padding: 1,
                ..Options::default()
            },
        ),
        (
            "core/sheet-rows.png",
            Options {
                layout: Layout::Rows { columns: count(3) },
                spacing: 1,
                border: 2,
                padding: 1,
                ..Options::default()
            },
        ),
        (
            "core/sheet-columns.png",
            Options {
                layout: Layout::Columns { rows: count(3) },
                spacing: 2,
                trim: true,
                ..Options::default()
            },
        ),
    ];
    for (name, options) in cases {
        let sheet = sheet::pack_indexed(&frames, &palette, Some(0), &[], &options).unwrap();
        octobit_golden::check_indexed(name, &sheet.image, &palette);
    }
}

#[test]
fn packed_indexed_sheets_within_a_width_and_in_powers_of_two() {
    let palette = palette();
    let images = frames();
    let frames = with_durations(&images);
    let cases = [
        (
            "core/sheet-packed-narrow.png",
            Options {
                layout: Layout::Packed {
                    max_width: Some(count(16)),
                },
                spacing: 1,
                border: 1,
                trim: true,
                ..Options::default()
            },
        ),
        (
            "core/sheet-power-of-two.png",
            Options {
                layout: Layout::Packed {
                    max_width: Some(count(40)),
                },
                spacing: 1,
                padding: 1,
                power_of_two: true,
                ..Options::default()
            },
        ),
    ];
    for (name, options) in cases {
        let sheet = sheet::pack_indexed(&frames, &palette, Some(0), &[], &options).unwrap();
        let Layout::Packed {
            max_width: Some(max),
        } = options.layout
        else {
            unreachable!();
        };
        assert!(sheet.meta.width <= max.get(), "{name}");
        octobit_golden::check_indexed(name, &sheet.image, &palette);
    }
}

#[test]
fn packed_rgba_sheet_trims_and_merges() {
    let sheet = packed_sheet();
    let frames = &sheet.meta.frames;

    // Frame 5 repeats frame 0, and frames 6 and 7 hold the same ball once trimmed. Frame 3
    // has the same ball with a shadow below it.
    assert_eq!(frames[0].rect, frames[5].rect);
    assert_eq!(frames[6].rect, frames[7].rect);
    assert_ne!(frames[3].rect, frames[6].rect);
    assert_eq!((frames[4].rect.width, frames[4].rect.height), (1, 1));

    octobit_golden::check_rgba("core/sheet-packed.png", &sheet.image);
}

#[cfg(feature = "json")]
mod json {
    use octobit_core::sheet::{JsonOptions, JsonStyle};
    use serde_json::Value;

    use super::*;

    /// The JSON of the packed sheet, with the crate version replaced by `VERSION` so a
    /// release does not change the expected files.
    fn json(style: JsonStyle) -> String {
        let options = JsonOptions {
            title: "ball",
            image: Some("ball.png"),
            style,
        };
        let version = format!("\"version\": \"{}\"", env!("CARGO_PKG_VERSION"));
        packed_sheet()
            .meta
            .to_json(&options)
            .unwrap()
            .replace(&version, "\"version\": \"VERSION\"")
    }

    #[test]
    fn hash_json_matches_the_expected_file() {
        octobit_golden::check_text("core/sheet-hash.json", &json(JsonStyle::Hash));
    }

    #[test]
    fn array_json_matches_the_expected_file() {
        octobit_golden::check_text("core/sheet-array.json", &json(JsonStyle::Array));
    }

    fn rect(value: &Value) -> (u64, u64, u64, u64) {
        let field = |name: &str| value[name].as_u64().unwrap();
        (field("x"), field("y"), field("w"), field("h"))
    }

    /// Reads the JSON back the way an importer does and compares it to the sheet.
    #[test]
    fn json_reads_back_into_the_same_sheet() {
        let sheet = packed_sheet();
        for style in [JsonStyle::Hash, JsonStyle::Array] {
            let options = JsonOptions {
                title: "ball",
                image: None,
                style,
            };
            let text = sheet.meta.to_json(&options).unwrap();
            let value: Value = serde_json::from_str(&text).unwrap();

            let entries: Vec<(String, &Value)> = match style {
                JsonStyle::Hash => {
                    // The map in `Value` is sorted, so take the order from the text.
                    let map = value["frames"].as_object().unwrap();
                    let mut names: Vec<&String> = map.keys().collect();
                    names.sort_by_key(|name| text.find(&format!("\"{name}\": {{")).unwrap());
                    names.into_iter().map(|n| (n.clone(), &map[n])).collect()
                }
                _ => value["frames"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| (f["filename"].as_str().unwrap().to_string(), f))
                    .collect(),
            };
            assert_eq!(entries.len(), sheet.meta.frames.len());
            for (i, ((name, frame), placement)) in
                entries.iter().zip(&sheet.meta.frames).enumerate()
            {
                assert_eq!(name, &format!("ball {i}"));
                let r = placement.rect;
                let s = placement.source;
                assert_eq!(
                    rect(&frame["frame"]),
                    (r.x.into(), r.y.into(), r.width.into(), r.height.into())
                );
                assert_eq!(
                    rect(&frame["spriteSourceSize"]),
                    (s.x.into(), s.y.into(), s.width.into(), s.height.into())
                );
                assert_eq!(frame["sourceSize"]["w"], placement.source_width);
                assert_eq!(frame["sourceSize"]["h"], placement.source_height);
                assert_eq!(frame["trimmed"], placement.is_trimmed());
                assert_eq!(frame["rotated"], false);
                assert_eq!(frame["duration"], placement.duration);
            }

            let meta = &value["meta"];
            assert_eq!(meta["app"], "https://github.com/octobit-dev/octo-lib");
            assert_eq!(meta["version"], env!("CARGO_PKG_VERSION"));
            assert!(meta.get("image").is_none());
            assert_eq!(meta["format"], "RGBA8888");
            assert_eq!(meta["size"]["w"], sheet.meta.width);
            assert_eq!(meta["size"]["h"], sheet.meta.height);
            assert_eq!(meta["scale"], "1");
            let tags = meta["frameTags"].as_array().unwrap();
            assert_eq!(tags.len(), 2);
            assert_eq!(tags[1]["name"], "bounce \"fast\"");
            assert_eq!(tags[1]["from"], 5);
            assert_eq!(tags[1]["to"], 7);
            assert_eq!(tags[1]["direction"], "pingpong");
            assert_eq!(tags[1]["repeat"], "2");
            assert_eq!(tags[1]["color"], "#ff004d80");
            assert!(tags[0].get("repeat").is_none() && tags[0].get("color").is_none());
            assert_eq!(meta["slices"], Value::Array(Vec::new()));
        }
    }

    fn names(meta: &sheet::Meta, title: &str) -> Vec<String> {
        let options = JsonOptions {
            title,
            image: None,
            style: JsonStyle::Array,
        };
        let value: Value = serde_json::from_str(&meta.to_json(&options).unwrap()).unwrap();
        value["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["filename"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn frames_are_named_as_aseprite_and_phaser_expect() {
        let palette = palette();
        let images = frames();
        let frames = with_durations(&images);
        let two =
            sheet::pack_indexed(&frames[..2], &palette, Some(0), &[], &Options::default()).unwrap();
        let one =
            sheet::pack_indexed(&frames[..1], &palette, Some(0), &[], &Options::default()).unwrap();

        assert_eq!(names(&two.meta, ""), ["0", "1"]);
        assert_eq!(names(&two.meta, "ball"), ["ball 0", "ball 1"]);
        assert_eq!(names(&one.meta, ""), ["0"]);
        assert_eq!(names(&one.meta, "ball"), ["ball"]);
    }

    #[test]
    fn indexed_sheets_say_i8() {
        let palette = palette();
        let images = frames();
        let sheet = sheet::pack_indexed(
            &with_durations(&images),
            &palette,
            Some(0),
            &[],
            &Options::default(),
        )
        .unwrap();
        let options = JsonOptions::default();

        let value: Value = serde_json::from_str(&sheet.meta.to_json(&options).unwrap()).unwrap();

        assert_eq!(value["meta"]["format"], "I8");
        assert_eq!(value["meta"]["frameTags"], Value::Array(Vec::new()));
        assert!(value["frames"].get("0").is_some());
    }
}
