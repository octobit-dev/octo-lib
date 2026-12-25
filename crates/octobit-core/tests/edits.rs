//! Tests of edits that change nothing, masked writes, reads, scoped steps and the changes
//! one call reports.

use octobit_core::{
    BufferError, Change, Document, DocumentError, Flip, LayerId, Mask, Palette, PixelFormat, Place,
    Rect, Rgba8, Span,
};
use proptest::collection::vec;
use proptest::prelude::*;

const RED: [u8; 4] = [255, 0, 0, 255];

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// A 4x2 document with the palette transparent, red, green, blue, an indexed layer and an
/// RGBA layer, each with a cel in frame 0, two frames and no history.
fn document() -> (Document, LayerId, LayerId) {
    let palette = Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 0, 0),
        Rgba8::opaque(0, 255, 0),
        Rgba8::opaque(0, 0, 255),
    ])
    .unwrap();
    let mut doc = Document::with_palette(4, 2, palette, Some(0)).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let paint = doc
        .add_layer("paint", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 2, 1), &[1, 2], None)
        .unwrap();
    doc.write_rgba(paint, 0, rect(1, 1, 1, 1), &RED, None)
        .unwrap();
    doc.add_frame(1).unwrap();
    doc.clear_history();
    (doc, ink, paint)
}

#[test]
fn edits_that_change_nothing_record_no_step() {
    let (mut doc, ink, paint) = document();
    let before = doc.clone();
    let none: Vec<Change> = Vec::new();
    let empty = doc.palette().clone();
    let color = doc.palette().colors()[1];
    let results = [
        doc.write_indexed(ink, 0, rect(0, 0, 2, 1), &[1, 2], None),
        doc.write_indexed(ink, 0, rect(2, 1, 2, 1), &[0, 0], None),
        doc.write_indexed(ink, 1, rect(0, 0, 1, 1), &[0], None),
        doc.write_rgba(paint, 0, rect(1, 1, 1, 1), &RED, None),
        doc.write_rgba(paint, 0, rect(0, 0, 1, 1), &[9, 9, 9, 0], None),
        doc.write_rgba(
            paint,
            0,
            rect(0, 0, 1, 1),
            &RED,
            Some(&Mask::from_bytes(1, 1, vec![0]).unwrap()),
        ),
        doc.set_cel_position(ink, 0, 0, 0),
        doc.set_cel_opacity(ink, 0, 255),
        doc.remove_cel(ink, 1),
        doc.crop_cel(ink, 0),
        doc.unlink_cel(ink, 0),
        doc.flip_layer(ink, 1, Flip::Horizontal),
        doc.move_frame(0, 0),
        doc.set_frame_duration(0, 100),
        doc.resize_canvas(4, 2, 0, 0),
        doc.move_layer(paint, Place::Top),
        doc.rename_layer(ink, "ink"),
        doc.set_visible(ink, true),
        doc.set_locked(ink, false),
        doc.set_collapsed(ink, false),
        doc.set_opacity(ink, 255),
        doc.set_palette(empty),
        doc.set_palette_color(1, color),
        doc.set_transparent_index(Some(0)),
        Ok(doc.set_color_mode(PixelFormat::Indexed)),
    ];
    for (i, result) in results.into_iter().enumerate() {
        assert_eq!(result, Ok(none.clone()), "edit {i}");
    }
    assert!(!doc.can_undo());
    assert_eq!(doc, before);

    // A one-color cel in the middle flips onto itself, and two frames alike swap into the
    // same order.
    doc.write_indexed(ink, 1, rect(1, 0, 2, 1), &[3, 3], None)
        .unwrap();
    doc.add_frame(2).unwrap();
    doc.add_frame(3).unwrap();
    doc.clear_history();
    assert_eq!(doc.flip_layer(ink, 1, Flip::Horizontal), Ok(vec![]));
    assert_eq!(doc.move_frame(2, 3), Ok(vec![]));
    assert!(!doc.can_undo());
}

#[test]
fn a_flip_reports_pixels_off_the_canvas_as_a_cel_change() {
    let (mut doc, _, paint) = document();
    doc.set_cel_position(paint, 0, 10, 0).unwrap();
    doc.write_rgba(paint, 0, rect(0, 0, 1, 1), &RED, None)
        .unwrap();
    doc.set_cel_position(paint, 0, -1, 1).unwrap();
    doc.clear_history();
    // The cel now spans x -1 to 10, with red at both ends: one end shows, one does not.
    let changes = doc.flip_layer(paint, 0, Flip::Vertical).unwrap();
    assert!(changes.contains(&Change::Cel {
        layer: paint,
        frame: 0
    }));
    assert!(doc.can_undo());
}

#[test]
fn a_mask_limits_what_a_write_changes() {
    let (mut doc, ink, paint) = document();
    let mask = Mask::from_bytes(2, 1, vec![0, 1]).unwrap();
    let changes = doc
        .write_indexed(ink, 0, rect(0, 0, 2, 1), &[3, 3], Some(&mask))
        .unwrap();
    assert_eq!(
        changes,
        vec![Change::Pixels {
            layer: ink,
            frame: 0,
            rect: rect(1, 0, 1, 1)
        }]
    );
    assert_eq!(
        doc.read_indexed(ink, 0, rect(0, 0, 2, 1)).unwrap().pixels(),
        &[1, 3]
    );

    // Indices outside the mask are not checked, and a mask of another size is an error.
    let mask = Mask::from_bytes(2, 1, vec![1, 0]).unwrap();
    assert!(
        doc.write_indexed(ink, 0, rect(2, 0, 2, 1), &[2, 200], Some(&mask))
            .is_ok()
    );
    assert_eq!(
        doc.write_rgba(paint, 0, rect(0, 0, 1, 1), &RED, Some(&mask)),
        Err(DocumentError::Buffer(BufferError::SizeMismatch))
    );
}

#[test]
fn reads_return_canvas_pixels_of_a_cel() {
    let (doc, ink, paint) = document();
    // Outside the cel and in a frame without one, pixels are empty.
    let indices = doc.read_indexed(ink, 0, rect(1, 0, 3, 2)).unwrap();
    assert_eq!(indices.pixels(), &[2, 0, 0, 0, 0, 0]);
    assert_eq!(
        doc.read_indexed(ink, 1, rect(0, 0, 1, 1)).unwrap().pixels(),
        &[0]
    );
    let colors = doc.read_rgba(paint, 0, rect(1, 1, 2, 1)).unwrap();
    assert_eq!(colors.as_bytes(), &[255, 0, 0, 255, 0, 0, 0, 0]);
    assert_eq!(
        doc.read_rgba(ink, 0, rect(0, 0, 1, 1)).map(|_| ()),
        Err(DocumentError::FormatMismatch {
            layer: ink,
            format: PixelFormat::Indexed
        })
    );
    assert_eq!(
        doc.read_rgba(paint, 0, rect(4, 0, 1, 1)).map(|_| ()),
        Err(DocumentError::RectOutOfBounds(rect(4, 0, 1, 1)))
    );
}

#[test]
fn a_failed_step_takes_back_its_edits() {
    let (mut doc, ink, paint) = document();
    doc.set_opacity(paint, 9).unwrap();
    let before = doc.clone();
    let result: Result<(), DocumentError> = doc.step(|d| {
        assert!(d.is_step_open());
        d.write_indexed(ink, 0, rect(3, 1, 1, 1), &[2], None)?;
        d.set_opacity(paint, 1)?;
        d.write_indexed(ink, 0, rect(0, 0, 1, 1), &[9], None)?;
        Ok(())
    });
    assert_eq!(
        result,
        Err(DocumentError::IndexOutOfPalette {
            index: 9,
            colors: 4
        })
    );
    assert!(!doc.is_step_open());
    assert_eq!(doc, before);
    // The step before is still the last one to undo.
    assert_eq!(doc.undo(), Ok(vec![Change::Layer(paint)]));

    // A step that succeeds is one undo step.
    let start = doc.clone();
    let changed = doc.step(|d| {
        d.write_indexed(ink, 0, rect(3, 1, 1, 1), &[2], None)?;
        d.write_indexed(ink, 0, rect(2, 1, 1, 1), &[2], None)
    });
    assert!(changed.is_ok());
    doc.undo().unwrap();
    assert_eq!(doc, start);
}

#[test]
fn a_failed_step_that_clears_history_keeps_every_pixel() {
    let mut doc = Document::new(32, 4).unwrap();
    let paint = doc.add_layer("p", Place::Top, PixelFormat::Rgba).unwrap();
    doc.begin_step();
    doc.write_rgba(paint, 0, rect(10, 0, 1, 1), &RED, None)
        .unwrap();
    let result: Result<(), DocumentError> = doc.step(|d| {
        d.clear_history();
        d.begin_step();
        d.write_rgba(paint, 0, rect(5, 0, 1, 1), &RED, None)?;
        Err(DocumentError::NothingBelow(paint))
    });
    assert!(result.is_err());
    doc.end_step();
    assert!(!doc.is_step_open());
    // The step was cleared, so the write at x = 5 stays, and the crop keeps both pixels.
    for x in [5, 10] {
        assert_eq!(
            doc.read_rgba(paint, 0, rect(x, 0, 1, 1))
                .unwrap()
                .as_bytes(),
            &RED
        );
    }
    let cel = doc.layer(paint).unwrap().cel(0).unwrap();
    assert_eq!((cel.x(), cel.width()), (5, 6));
    // Only the write after the clear can be undone.
    doc.undo().unwrap();
    assert!(!doc.can_undo());
    assert_eq!(
        doc.read_rgba(paint, 0, rect(5, 0, 6, 1))
            .unwrap()
            .as_bytes(),
        [[0; 4], [0; 4], [0; 4], [0; 4], [0; 4], RED].as_flattened()
    );
}

/// An extra `end_step` ends the step, so nothing is taken back, in a nested step as in an
/// outer one, and the crop at the end keeps every pixel.
#[test]
fn a_failed_step_that_ends_itself_keeps_its_edits() {
    for nested in [false, true] {
        let mut doc = Document::new(32, 4).unwrap();
        let paint = doc.add_layer("p", Place::Top, PixelFormat::Rgba).unwrap();
        if nested {
            doc.begin_step();
        }
        doc.write_rgba(paint, 0, rect(10, 0, 1, 1), &RED, None)
            .unwrap();
        let result: Result<(), DocumentError> = doc.step(|d| {
            d.write_rgba(paint, 0, rect(5, 0, 1, 1), &RED, None)?;
            d.end_step();
            d.begin_step();
            Err(DocumentError::NothingBelow(paint))
        });
        assert!(result.is_err());
        assert_eq!(doc.is_step_open(), nested);
        doc.end_step();
        let cel = doc.layer(paint).unwrap().cel(0).unwrap();
        assert_eq!((cel.x(), cel.width()), (5, 6));
    }
}

#[test]
fn frame_durations_stay_in_the_file_range() {
    let (mut doc, _, _) = document();
    assert_eq!(
        doc.set_frame_duration(0, 0),
        Err(DocumentError::InvalidDuration(0))
    );
    assert_eq!(
        doc.set_frame_duration(0, 65_536),
        Err(DocumentError::InvalidDuration(65_536))
    );
    assert_eq!(doc.set_frame_duration(1, 65_535), Ok(vec![Change::Frames]));
    assert_eq!(doc.frame_duration(1), Some(65_535));
}

#[test]
fn a_long_stroke_reports_one_rectangle() {
    let mut doc = Document::new(1024, 1024).unwrap();
    let paint = doc.add_layer("p", Place::Top, PixelFormat::Rgba).unwrap();
    doc.begin_step();
    for i in 0..1024 {
        doc.write_rgba(paint, 0, rect(i, i, 1, 1), &RED, None)
            .unwrap();
    }
    doc.end_step();
    let cel = doc.layer(paint).unwrap().cel(0).unwrap();
    assert_eq!((cel.width(), cel.height()), (1024, 1024));
    let diagonal = vec![
        Change::Cel {
            layer: paint,
            frame: 0,
        },
        Change::Pixels {
            layer: paint,
            frame: 0,
            rect: rect(0, 0, 1024, 1024),
        },
    ];
    let mut undone = doc.undo().unwrap();
    undone.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(undone, diagonal);
    let mut redone = doc.redo().unwrap();
    redone.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(redone, diagonal);
}

#[test]
fn a_stroke_leaves_a_tight_cel() {
    let mut doc = Document::new(64, 64).unwrap();
    let paint = doc.add_layer("p", Place::Top, PixelFormat::Rgba).unwrap();
    doc.begin_step();
    for i in 10..20 {
        doc.write_rgba(paint, 0, rect(i, 30, 1, 1), &RED, None)
            .unwrap();
        // An eraser pass does not shrink the cel before the step ends.
        doc.write_rgba(paint, 0, rect(i, 30, 1, 1), &[0; 4], None)
            .unwrap();
        doc.write_rgba(paint, 0, rect(i, 31, 1, 1), &RED, None)
            .unwrap();
    }
    doc.end_step();
    let cel = doc.layer(paint).unwrap().cel(0).unwrap();
    assert_eq!(
        (cel.x(), cel.y(), cel.width(), cel.height()),
        (10, 30, 10, 2)
    );
    doc.undo().unwrap();
    doc.redo().unwrap();
    let cel = doc.layer(paint).unwrap().cel(0).unwrap();
    assert_eq!(
        (cel.x(), cel.y(), cel.width(), cel.height()),
        (10, 30, 10, 2)
    );
}

#[test]
fn cancel_step_takes_back_the_innermost_step() {
    let (mut doc, ink, _) = document();
    doc.write_indexed(ink, 0, rect(3, 0, 1, 1), &[3], None)
        .unwrap();
    doc.undo().unwrap();
    assert!(doc.can_redo());
    let start = doc.clone();

    // Without a step nothing happens.
    assert_eq!(doc.cancel_step(), Ok(Vec::new()));

    doc.begin_step();
    doc.write_indexed(ink, 0, rect(0, 1, 1, 1), &[2], None)
        .unwrap();
    doc.begin_step();
    // A write that grows the cel, then cancelled: the cel shrinks back.
    doc.write_indexed(ink, 0, rect(3, 1, 1, 1), &[1], None)
        .unwrap();
    let changes = doc.cancel_step().unwrap();
    assert!(changes.contains(&Change::Pixels {
        layer: ink,
        frame: 0,
        rect: rect(3, 1, 1, 1)
    }));
    assert!(doc.is_step_open());
    assert_eq!(
        doc.read_indexed(ink, 0, rect(0, 1, 4, 1)).unwrap().pixels(),
        [2, 0, 0, 0]
    );
    // The outer step keeps its write and still ends as one undo step.
    doc.end_step();
    assert!(!doc.is_step_open());
    assert!(!doc.can_redo());
    doc.undo().unwrap();
    assert_eq!(doc, start);
    assert!(!doc.can_undo());

    // Cancelling the outermost step records nothing and keeps redo.
    doc.redo().unwrap();
    doc.undo().unwrap();
    doc.begin_step();
    doc.write_indexed(ink, 0, rect(2, 0, 2, 2), &[1, 1, 1, 1], None)
        .unwrap();
    doc.cancel_step().unwrap();
    assert!(!doc.is_step_open());
    assert_eq!(doc, start);
    assert!(doc.can_redo());
    assert!(!doc.can_undo());
}

/// The position and size of the cel of `layer` in frame 0.
fn cel_area(doc: &Document, layer: LayerId) -> Option<(i32, i32, u32, u32)> {
    let cel = doc.layer(layer)?.cel(0)?;
    Some((cel.x(), cel.y(), cel.width(), cel.height()))
}

#[test]
fn a_cancelled_inner_step_that_grew_a_cel_leaves_the_outer_crop_intact() {
    let mut doc = Document::new(400, 4).unwrap();
    let paint = doc.add_layer("p", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(paint, 0, rect(10, 0, 20, 1), &RED.repeat(20), None)
        .unwrap();
    let start = doc.clone();
    let mut once = doc.clone();
    once.write_rgba(paint, 0, rect(300, 0, 1, 1), &RED, None)
        .unwrap();

    doc.begin_step();
    doc.write_rgba(paint, 0, rect(300, 0, 1, 1), &RED, None)
        .unwrap();
    // The inner write grows the cel to the left, which moves its image coordinates.
    doc.begin_step();
    doc.write_rgba(paint, 0, rect(9, 0, 1, 1), &RED, None)
        .unwrap();
    doc.cancel_step().unwrap();
    doc.end_step();

    assert_eq!(cel_area(&doc, paint), Some((10, 0, 291, 1)));
    assert_eq!(doc, once);
    doc.undo().unwrap();
    assert_eq!(doc, start);
}

#[test]
fn a_cancelled_inner_write_does_not_widen_the_outer_crop() {
    let mut doc = Document::new(400, 4).unwrap();
    let paint = doc.add_layer("p", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(paint, 0, rect(200, 0, 1, 1), &RED, None)
        .unwrap();
    doc.begin_step();
    doc.write_rgba(paint, 0, rect(220, 0, 1, 1), &RED, None)
        .unwrap();
    // Inside the margin the outer write grew the image by.
    doc.begin_step();
    doc.write_rgba(paint, 0, rect(280, 0, 1, 1), &RED, None)
        .unwrap();
    doc.cancel_step().unwrap();
    doc.end_step();
    assert_eq!(cel_area(&doc, paint), Some((200, 0, 21, 1)));
}

fn span(y: i32, left: i32, right: i32) -> Span {
    Span { y, left, right }
}

#[test]
fn write_spans_checks_its_spans_and_bytes() {
    let (mut doc, ink, paint) = document();
    let before = doc.clone();
    for bad in [
        vec![span(0, -1, 0)],
        vec![span(0, 2, 4)],
        vec![span(2, 0, 0)],
        vec![span(-1, 0, 0)],
        vec![span(0, 1, 0)],
        vec![span(1, 0, 0), span(0, 3, 3)],
        vec![span(0, 0, 1), span(0, 1, 2)],
        vec![span(0, 2, 2), span(0, 0, 0)],
    ] {
        let last = *bad.last().unwrap();
        let first_bad = bad
            .iter()
            .copied()
            .find(|s| s.left < 0 || s.right > 3 || s.y < 0 || s.y > 1 || s.left > s.right)
            .unwrap_or(last);
        let n = bad.iter().map(|s| s.len() as usize).sum::<usize>();
        assert_eq!(
            doc.write_spans(ink, 0, &bad, &vec![1; n]),
            Err(DocumentError::InvalidSpan(first_bad)),
            "{bad:?}"
        );
    }
    let one = [span(0, 3, 3)];
    assert_eq!(
        doc.write_spans(ink, 0, &one, &[1, 1]),
        Err(DocumentError::Buffer(BufferError::LengthMismatch {
            expected: 1,
            actual: 2
        }))
    );
    assert_eq!(
        doc.write_spans(paint, 0, &one, &[1]),
        Err(DocumentError::Buffer(BufferError::LengthMismatch {
            expected: 4,
            actual: 1
        }))
    );
    assert_eq!(
        doc.write_spans(ink, 0, &one, &[9]),
        Err(DocumentError::IndexOutOfPalette {
            index: 9,
            colors: 4
        })
    );
    assert_eq!(
        doc.write_spans(ink, 5, &one, &[1]),
        Err(DocumentError::FrameOutOfRange { frame: 5, count: 2 })
    );
    doc.set_locked(ink, true).unwrap();
    assert_eq!(
        doc.write_spans(ink, 0, &one, &[1]),
        Err(DocumentError::Locked(ink))
    );
    doc.set_locked(ink, false).unwrap();
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_eq!(doc, before);
    assert!(!doc.can_undo());
    // No spans, and pixels that are already there, change nothing and record nothing.
    assert_eq!(doc.write_spans(ink, 0, &[], &[]), Ok(Vec::new()));
    assert_eq!(
        doc.write_spans(ink, 0, &[span(0, 0, 1)], &[1, 2]),
        Ok(Vec::new())
    );
    assert_eq!(
        doc.write_spans(paint, 1, &[span(1, 0, 3)], &[0; 16]),
        Ok(Vec::new())
    );
    assert!(!doc.can_undo());
}

#[test]
fn write_spans_reports_and_records_only_changed_pixels() {
    let (mut doc, ink, _) = document();
    let start = doc.clone();
    // The first pixel of the span is already 1, so only (1, 0) to (2, 0) change.
    let changes = doc
        .write_spans(ink, 0, &[span(0, 0, 2), span(1, 3, 3)], &[1, 3, 3, 2])
        .unwrap();
    assert!(changes.contains(&Change::Pixels {
        layer: ink,
        frame: 0,
        rect: rect(1, 0, 3, 2)
    }));
    assert_eq!(
        doc.read_indexed(ink, 0, rect(0, 0, 4, 2)).unwrap().pixels(),
        [1, 3, 3, 0, 0, 0, 0, 2]
    );
    let cel = doc.layer(ink).unwrap().cel(0).unwrap();
    assert_eq!((cel.x(), cel.y(), cel.width(), cel.height()), (0, 0, 4, 2));
    doc.undo().unwrap();
    assert_eq!(doc, start);
}

#[test]
fn write_spans_without_a_transparent_index_needs_covered_cels() {
    let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::opaque(9, 9, 9)]).unwrap();
    let mut doc = Document::with_palette(4, 2, palette, None).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    // A gap in the bounding rectangle would need an empty pixel.
    assert_eq!(
        doc.write_spans(ink, 0, &[span(0, 0, 0), span(0, 2, 2)], &[1, 1]),
        Err(DocumentError::NoTransparentIndex)
    );
    doc.write_spans(ink, 0, &[span(0, 0, 1)], &[1, 0]).unwrap();
    // Growing by a full row is covered, growing by part of one is not.
    assert_eq!(
        doc.write_spans(ink, 0, &[span(1, 0, 0)], &[1]),
        Err(DocumentError::NoTransparentIndex)
    );
    doc.write_spans(ink, 0, &[span(1, 0, 1)], &[0, 1]).unwrap();
    assert_eq!(
        doc.read_indexed(ink, 0, rect(0, 0, 2, 2)).unwrap().pixels(),
        [1, 0, 0, 1]
    );
}

/// Turns the random runs of a row into sorted spans that do not overlap.
fn spans_from(rows: &[(u8, Vec<(u8, u8)>)], width: i32, height: i32) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut by_row: Vec<(i32, i32, i32)> = rows
        .iter()
        .flat_map(|(y, runs)| {
            runs.iter().map(move |&(x, len)| {
                let left = i32::from(x) % width;
                (
                    i32::from(*y) % height,
                    left,
                    (left + i32::from(len)).min(width - 1),
                )
            })
        })
        .collect();
    by_row.sort_unstable();
    for (y, left, right) in by_row {
        match spans.last_mut() {
            Some(last) if last.y == y && left <= last.right + 1 => {
                last.right = last.right.max(right);
            }
            _ => spans.push(span(y, left, right)),
        }
    }
    spans
}

proptest! {
    /// A span write gives the same cel, pixels and history as a masked write of the same
    /// pixels, inside a step or not, and reports every changed pixel.
    #[test]
    fn write_spans_matches_a_masked_write(
        rgba in any::<bool>(),
        stepped in any::<bool>(),
        existing in vec((0u32..12, 0u32..8), 0..4),
        rows in vec((0u8..255, vec((0u8..255, 0u8..6), 1..4)), 1..6),
        values in vec(0u8..4, 300),
    ) {
        let palette = Palette::new(vec![
            Rgba8::TRANSPARENT,
            Rgba8::opaque(255, 0, 0),
            Rgba8::opaque(0, 255, 0),
            Rgba8::opaque(0, 0, 255),
        ])
        .unwrap();
        let mut doc = Document::with_palette(12, 8, palette, Some(0)).unwrap();
        let format = if rgba { PixelFormat::Rgba } else { PixelFormat::Indexed };
        let layer = doc.add_layer("l", Place::Top, format).unwrap();
        let bpp = if rgba { 4 } else { 1 };
        for &(x, y) in &existing {
            let pixel = if rgba { RED.to_vec() } else { vec![2] };
            doc.write_spans(layer, 0, &[span(y as i32, x as i32, x as i32)], &pixel).unwrap();
        }
        doc.clear_history();
        let start = doc.clone();
        let spans = spans_from(&rows, 12, 8);
        let mut bytes = Vec::new();
        let mut i = 0;
        for s in &spans {
            for _ in s.left..=s.right {
                let v = values[i % values.len()];
                i += 1;
                if rgba {
                    bytes.extend_from_slice(&[v * 60, 1, 2, if v == 0 { 0 } else { 255 }]);
                } else {
                    bytes.push(v);
                }
            }
        }

        // The same pixels as one masked write of the whole canvas.
        let mut masked = doc.clone();
        let mut grid = vec![0u8; 12 * 8 * bpp];
        let mut mask = vec![0u8; 12 * 8];
        let mut at = 0;
        for s in &spans {
            for x in s.left..=s.right {
                let p = (s.y * 12 + x) as usize;
                mask[p] = 1;
                grid[p * bpp..(p + 1) * bpp].copy_from_slice(&bytes[at..at + bpp]);
                at += bpp;
            }
        }
        let mask = Mask::from_bytes(12, 8, mask).unwrap();
        let canvas = rect(0, 0, 12, 8);
        let before = doc.composite(0, canvas).unwrap();
        if stepped {
            doc.begin_step();
            masked.begin_step();
        }
        let changes = doc.write_spans(layer, 0, &spans, &bytes).unwrap();
        if rgba {
            masked.write_rgba(layer, 0, canvas, &grid, Some(&mask)).unwrap();
        } else {
            masked.write_indexed(layer, 0, canvas, &grid, Some(&mask)).unwrap();
        }
        doc.end_step();
        masked.end_step();
        prop_assert_eq!(&doc, &masked);

        // Every changed pixel lies in a reported rectangle.
        let after = doc.composite(0, canvas).unwrap();
        for y in 0..8u32 {
            for x in 0..12u32 {
                let p = ((y * 12 + x) * 4) as usize;
                if before.as_bytes()[p..p + 4] != after.as_bytes()[p..p + 4] {
                    let covered = changes.iter().any(|c| matches!(c,
                        Change::Pixels { rect, .. } if rect.x <= x && x < rect.x + rect.width
                            && rect.y <= y && y < rect.y + rect.height));
                    prop_assert!(covered, "({}, {}) changed without a change", x, y);
                }
            }
        }
        prop_assert_eq!(doc.can_undo(), doc != start);
        doc.undo().unwrap();
        prop_assert_eq!(&doc, &start);
    }
}

#[test]
fn recorded_steps_count_new_steps_only() {
    let mut doc = Document::new(8, 8).unwrap();
    doc.set_history_limit(1);
    let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    let dot = rect(1, 1, 1, 1);
    assert_eq!(doc.recorded_steps(), 1);
    // A step at the limit drops the oldest and still counts.
    doc.write_rgba(ink, 0, dot, &[1, 2, 3, 255], None).unwrap();
    assert_eq!(doc.recorded_steps(), 2);
    // Undo, redo, a cancelled step and an empty step do not count.
    doc.undo().unwrap();
    doc.redo().unwrap();
    doc.begin_step();
    doc.write_rgba(ink, 0, dot, &[0, 0, 0, 0], None).unwrap();
    assert_eq!(doc.recorded_steps(), 2);
    doc.cancel_step().unwrap();
    doc.begin_step();
    doc.end_step();
    assert_eq!(doc.recorded_steps(), 2);
    // A clone counts on from the same number.
    let mut copy = doc.clone();
    copy.set_opacity(ink, 7).unwrap();
    assert_eq!((doc.recorded_steps(), copy.recorded_steps()), (2, 3));
}

#[test]
fn frame_keys_follow_frames() {
    let mut doc = Document::new(8, 8).unwrap();
    doc.add_frame(1).unwrap();
    doc.add_frame(2).unwrap();
    let keys = |doc: &Document| -> Vec<Option<u64>> {
        (0..=doc.frame_count()).map(|f| doc.frame_key(f)).collect()
    };
    let [a, b, c] = [doc.frame_key(0), doc.frame_key(1), doc.frame_key(2)];
    assert_eq!(keys(&doc), [a, b, c, None]);
    assert!(a != b && b != c && a != c);

    // A new duration makes frame 0 differ, so moving it changes something.
    doc.set_frame_duration(0, 50).unwrap();
    doc.move_frame(0, 2).unwrap();
    assert_eq!(keys(&doc), [b, c, a, None]);
    doc.remove_frame(1).unwrap();
    assert_eq!(keys(&doc), [b, a, None]);

    // Undo brings the frame back with its key; redo removes it again.
    doc.undo().unwrap();
    assert_eq!(keys(&doc), [b, c, a, None]);
    doc.redo().unwrap();
    assert_eq!(keys(&doc), [b, a, None]);

    // An added frame keeps its new key through undo and redo.
    doc.add_frame(0).unwrap();
    let d = doc.frame_key(0);
    assert!(d.is_some() && ![a, b, c].contains(&d));
    doc.undo().unwrap();
    assert_eq!(keys(&doc), [b, a, None]);
    doc.redo().unwrap();
    assert_eq!(keys(&doc), [d, b, a, None]);

    // A failed step puts a removed frame back with its key.
    let failed: Result<(), DocumentError> = doc.step(|doc| {
        doc.remove_frame(1)?;
        doc.remove_frame(0)?;
        Err(DocumentError::LastFrame)
    });
    assert!(failed.is_err());
    assert_eq!(keys(&doc), [d, b, a, None]);
    // It records no step, so undo takes back the added frame.
    doc.undo().unwrap();
    assert_eq!(keys(&doc), [b, a, None]);

    // Keys are not compared, and a clone keeps them.
    let copy = doc.clone();
    assert_eq!(keys(&copy), keys(&doc));
    let mut fresh = Document::new(8, 8).unwrap();
    fresh.add_frame(1).unwrap();
    fresh.set_frame_duration(1, 50).unwrap();
    assert_ne!(keys(&fresh), keys(&doc));
    assert!(fresh == doc);
}

#[cfg(feature = "octo")]
#[test]
fn a_read_document_numbers_its_frame_keys() {
    use octobit_core::octo::{self, Info, OctoFile, ReadOptions};

    let mut doc = Document::new(4, 4).unwrap();
    for at in [0, 0, 1] {
        doc.add_frame(at).unwrap();
    }
    let bytes = octo::write(&doc, &Info::default()).unwrap();
    // Version 2 is still a draft.
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    let Ok(OctoFile::V2(read, _)) = octo::read(&bytes, &options) else {
        panic!("the file does not read");
    };
    let keys: Vec<_> = (0..4).map(|f| read.frame_key(f)).collect();
    assert_eq!(keys, [Some(0), Some(1), Some(2), Some(3)]);
    assert_eq!(read, doc);
}
