//! Tests of edits that change nothing, masked writes, reads, scoped steps and the changes
//! one call reports.

use octobit_core::{
    BufferError, Change, Document, DocumentError, Flip, LayerId, Mask, Palette, PixelFormat, Place,
    Rect, Rgba8,
};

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
