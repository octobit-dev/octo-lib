//! Tests of documents: layer operations, frames, compositing and history.

use octobit_core::{
    BufferError, Change, Document, DocumentError, Flip, LayerId, LayerKind, Place, Rect, Rgba8,
};
use proptest::prelude::*;

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn full(doc: &Document) -> Rect {
    rect(0, 0, doc.width(), doc.height())
}

/// Fills a whole cel with one color.
fn fill(doc: &mut Document, layer: LayerId, frame: usize, color: [u8; 4]) {
    let r = full(doc);
    let bytes = color.repeat((r.width * r.height) as usize);
    doc.write_pixels(layer, frame, r, &bytes).unwrap();
}

fn pixel(doc: &Document, frame: usize, x: u32, y: u32) -> Rgba8 {
    doc.composite(frame, rect(x, y, 1, 1))
        .unwrap()
        .get(0, 0)
        .unwrap()
}

fn names(doc: &Document, list: &[LayerId]) -> Vec<String> {
    list.iter()
        .map(|&id| doc.layer(id).unwrap().name().to_owned())
        .collect()
}

#[test]
fn a_new_document_has_one_frame_and_no_layers() {
    let doc = Document::new(3, 2).unwrap();
    assert_eq!((doc.width(), doc.height()), (3, 2));
    assert_eq!(doc.frame_count(), 1);
    assert_eq!(doc.frame_duration(0), Some(100));
    assert!(doc.roots().is_empty());
    assert_eq!(doc.composite(0, full(&doc)).unwrap().as_bytes(), &[0; 24]);
    assert!(!doc.can_undo());
    assert_eq!(
        Document::new(0, 1),
        Err(DocumentError::Buffer(BufferError::ZeroSize))
    );
}

#[test]
fn places_new_layers_bottom_to_top() {
    let mut doc = Document::new(2, 2).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    let b = doc.add_layer("b", Place::Top).unwrap();
    let c = doc.add_layer("c", Place::Below(a)).unwrap();
    let d = doc.add_layer("d", Place::Above(a)).unwrap();
    assert_eq!(names(&doc, doc.roots()), ["c", "a", "d", "b"]);

    let g = doc.add_group("g", Place::Top).unwrap();
    let e = doc.add_layer("e", Place::Inside(g)).unwrap();
    let f = doc.add_layer("f", Place::Inside(g)).unwrap();
    let group = doc.layer(g).unwrap();
    assert_eq!(group.kind(), LayerKind::Group);
    assert_eq!(group.children(), &[e, f]);
    assert_eq!(doc.layer(e).unwrap().parent(), Some(g));
    assert_eq!(group.cel(0), None);
    assert_eq!(doc.layer(b).unwrap().kind(), LayerKind::Pixel);
    assert_eq!(doc.layer(c).unwrap().cel(0).unwrap().width(), 2);
    assert!(d.get() > a.get());

    assert_eq!(
        doc.add_layer("x", Place::Above(LayerId::new(99))),
        Err(DocumentError::UnknownLayer(LayerId::new(99)))
    );
}

#[test]
fn layer_ids_are_never_reused() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    doc.undo();
    let b = doc.add_layer("b", Place::Top).unwrap();
    assert_ne!(a, b);
    doc.remove_layer(b).unwrap();
    doc.undo();
    assert_eq!(doc.roots(), &[b]);
}

#[test]
fn removing_a_group_removes_its_children_and_undo_restores_them() {
    let mut doc = Document::new(2, 1).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let a = doc.add_layer("a", Place::Inside(g)).unwrap();
    fill(&mut doc, a, 0, RED);
    let before = doc.clone();

    assert_eq!(doc.remove_layer(g), Ok(Change::Layers));
    assert!(doc.roots().is_empty());
    assert!(doc.layer(a).is_none());
    assert_eq!(doc.undo(), Some(vec![Change::Layers]));
    assert_eq!(doc, before);
    assert_eq!(pixel(&doc, 0, 1, 0), Rgba8::opaque(255, 0, 0));
}

#[test]
fn moves_layers_and_rejects_moves_into_their_own_subtree() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    let b = doc.add_layer("b", Place::Top).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let inner = doc.add_group("inner", Place::Inside(g)).unwrap();

    doc.move_layer(a, Place::Above(b)).unwrap();
    assert_eq!(names(&doc, doc.roots()), ["b", "a", "g"]);
    doc.move_layer(a, Place::Below(b)).unwrap();
    assert_eq!(names(&doc, doc.roots()), ["a", "b", "g"]);
    doc.move_layer(a, Place::Inside(inner)).unwrap();
    assert_eq!(doc.layer(inner).unwrap().children(), &[a]);
    doc.move_layer(a, Place::Top).unwrap();
    assert_eq!(names(&doc, doc.roots()), ["b", "g", "a"]);

    assert_eq!(
        doc.move_layer(g, Place::Inside(inner)),
        Err(DocumentError::InvalidMove(g))
    );
    assert_eq!(
        doc.move_layer(g, Place::Above(g)),
        Err(DocumentError::InvalidMove(g))
    );

    // Moving a layer to where it already is records nothing.
    let steps = undo_count(&mut doc.clone());
    doc.move_layer(a, Place::Top).unwrap();
    doc.move_layer(b, Place::Below(g)).unwrap();
    assert_eq!(undo_count(&mut doc.clone()), steps);
}

fn undo_count(doc: &mut Document) -> usize {
    let mut count = 0;
    while doc.undo().is_some() {
        count += 1;
    }
    count
}

#[test]
fn rejects_nesting_deeper_than_32_levels() {
    let mut doc = Document::new(1, 1).unwrap();
    let mut parent = doc.add_group("0", Place::Top).unwrap();
    for level in 1..32 {
        parent = doc
            .add_group(&level.to_string(), Place::Inside(parent))
            .unwrap();
    }
    assert_eq!(
        doc.add_layer("deep", Place::Inside(parent)),
        Err(DocumentError::TooDeep)
    );
    let grandparent = doc.layer(parent).unwrap().parent().unwrap();
    let top = doc.add_group("top", Place::Top).unwrap();
    doc.add_layer("child", Place::Inside(top)).unwrap();
    assert_eq!(
        doc.move_layer(top, Place::Inside(grandparent)),
        Err(DocumentError::TooDeep)
    );
    let sibling = doc.add_layer("sibling", Place::Above(parent)).unwrap();
    assert_eq!(
        doc.group_layers(&[parent, sibling], "g"),
        Err(DocumentError::TooDeep)
    );
}

#[test]
fn layer_properties_change_and_undo() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    doc.clear_history();

    assert_eq!(doc.rename_layer(a, "ink"), Ok(Change::Layer(a)));
    doc.set_visible(a, false).unwrap();
    doc.set_locked(a, true).unwrap();
    doc.set_collapsed(a, true).unwrap();
    doc.set_opacity(a, 128).unwrap();
    let layer = doc.layer(a).unwrap();
    assert_eq!(layer.name(), "ink");
    assert!(!layer.visible() && layer.locked() && layer.collapsed());
    assert_eq!(layer.opacity(), 128);

    // Setting the same value records no step.
    doc.set_opacity(a, 128).unwrap();
    assert_eq!(undo_count(&mut doc.clone()), 5);

    for _ in 0..5 {
        assert_eq!(doc.undo(), Some(vec![Change::Layer(a)]));
    }
    let layer = doc.layer(a).unwrap();
    assert_eq!(layer.name(), "a");
    assert!(layer.visible() && !layer.locked() && !layer.collapsed());
    assert_eq!(layer.opacity(), 255);
    assert_eq!(
        doc.set_visible(LayerId::new(7), true),
        Err(DocumentError::UnknownLayer(LayerId::new(7)))
    );
}

#[test]
fn frames_carry_cels_and_durations() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    fill(&mut doc, a, 0, RED);
    assert_eq!(doc.add_frame(1), Ok(Change::Frames));
    assert_eq!(doc.frame_count(), 2);
    assert_eq!(doc.frame_duration(1), Some(100));
    assert_eq!(pixel(&doc, 1, 0, 0), Rgba8::TRANSPARENT);
    fill(&mut doc, a, 1, BLUE);
    doc.set_frame_duration(1, 250).unwrap();

    doc.move_frame(1, 0).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(0, 0, 255));
    assert_eq!(doc.frame_duration(0), Some(250));

    doc.remove_frame(0).unwrap();
    assert_eq!(doc.frame_count(), 1);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(255, 0, 0));
    assert_eq!(doc.remove_frame(0), Err(DocumentError::LastFrame));
    assert_eq!(
        doc.add_frame(3),
        Err(DocumentError::FrameOutOfRange { frame: 3, count: 1 })
    );

    doc.undo();
    assert_eq!(doc.frame_count(), 2);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(0, 0, 255));

    // A layer added later gets a cel in every frame.
    let b = doc.add_layer("b", Place::Top).unwrap();
    assert!(doc.layer(b).unwrap().cel(1).is_some());
}

#[test]
fn pixel_writes_check_their_target() {
    let mut doc = Document::new(4, 4).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let dot = rect(3, 3, 1, 1);

    assert_eq!(
        doc.write_pixels(a, 0, dot, &RED),
        Ok(Change::Pixels {
            layer: a,
            frame: 0,
            rect: dot
        })
    );
    assert_eq!(
        doc.write_pixels(g, 0, dot, &RED),
        Err(DocumentError::NotPixelLayer(g))
    );
    assert_eq!(
        doc.write_pixels(a, 1, dot, &RED),
        Err(DocumentError::FrameOutOfRange { frame: 1, count: 1 })
    );
    for bad in [rect(3, 3, 2, 1), rect(u32::MAX, 0, 2, 1)] {
        assert_eq!(
            doc.write_pixels(a, 0, bad, &[0; 8]),
            Err(DocumentError::RectOutOfBounds(bad))
        );
    }
    assert_eq!(
        doc.write_pixels(a, 0, dot, &[0; 3]),
        Err(DocumentError::Buffer(BufferError::LengthMismatch {
            expected: 4,
            actual: 3
        }))
    );
    doc.set_locked(a, true).unwrap();
    assert_eq!(
        doc.write_pixels(a, 0, dot, &RED),
        Err(DocumentError::Locked(a))
    );
    assert_eq!(
        doc.flip_layer(a, 0, Flip::Vertical),
        Err(DocumentError::Locked(a))
    );
}

#[test]
fn a_stroke_is_one_undo_step() {
    let mut doc = Document::new(4, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    doc.clear_history();

    doc.begin_step();
    for x in 0..4 {
        doc.write_pixels(a, 0, rect(x, 0, 1, 1), &RED).unwrap();
    }
    doc.end_step();
    let changes = doc.undo().unwrap();
    assert_eq!(changes.len(), 4);
    assert_eq!(
        changes[0],
        Change::Pixels {
            layer: a,
            frame: 0,
            rect: rect(3, 0, 1, 1)
        }
    );
    assert_eq!(doc.composite(0, full(&doc)).unwrap().as_bytes(), &[0; 16]);
    assert!(!doc.can_undo());
    assert_eq!(doc.redo().map(|c| c.len()), Some(4));
    assert_eq!(pixel(&doc, 0, 2, 0), Rgba8::opaque(255, 0, 0));

    // Nested steps count as one; undo ends an open step.
    doc.begin_step();
    doc.begin_step();
    doc.write_pixels(a, 0, rect(0, 0, 1, 1), &BLUE).unwrap();
    doc.end_step();
    doc.write_pixels(a, 0, rect(1, 0, 1, 1), &BLUE).unwrap();
    assert!(doc.can_undo());
    assert_eq!(doc.undo().map(|c| c.len()), Some(2));
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(255, 0, 0));
}

#[test]
fn history_keeps_a_limited_number_of_steps() {
    let mut doc = Document::new(1, 1).unwrap();
    assert_eq!(doc.history_limit(), 50);
    let a = doc.add_layer("a", Place::Top).unwrap();
    for opacity in 0..60 {
        doc.set_opacity(a, opacity).unwrap();
    }
    assert_eq!(undo_count(&mut doc.clone()), 50);
    doc.set_history_limit(2);
    assert_eq!(undo_count(&mut doc.clone()), 2);
    doc.set_history_limit(0);
    doc.set_opacity(a, 200).unwrap();
    assert!(!doc.can_undo());
}

#[test]
fn a_new_change_clears_redo() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    doc.set_opacity(a, 1).unwrap();
    doc.undo();
    assert!(doc.can_redo());
    doc.set_opacity(a, 2).unwrap();
    assert!(!doc.can_redo());
    assert_eq!(doc.redo(), None);
}

#[test]
fn merges_layers_like_studio() {
    let mut doc = Document::new(2, 1).unwrap();
    let bottom = doc.add_layer("bottom", Place::Top).unwrap();
    let hidden = doc.add_layer("hidden", Place::Top).unwrap();
    let top = doc.add_layer("top", Place::Top).unwrap();
    doc.write_pixels(bottom, 0, rect(0, 0, 1, 1), &BLUE)
        .unwrap();
    fill(&mut doc, hidden, 0, [0, 255, 0, 255]);
    doc.set_visible(hidden, false).unwrap();
    doc.write_pixels(top, 0, rect(0, 0, 2, 1), &[RED, RED].concat())
        .unwrap();
    doc.set_opacity(top, 128).unwrap();
    let before = doc.clone();
    let composite = doc.composite(0, full(&doc)).unwrap();

    assert_eq!(doc.merge_layers(&[top, bottom, hidden]), Ok(Change::Layers));
    assert_eq!(doc.roots(), &[bottom]);
    let merged = doc.layer(bottom).unwrap();
    assert_eq!(merged.name(), "bottom");
    assert_eq!(merged.opacity(), 255);
    // The merged layer looks like the visible layers did.
    assert_eq!(merged.cel(0).unwrap(), &composite);
    assert_eq!(
        merged.cel(0).unwrap().as_bytes(),
        &[128, 0, 127, 255, 255, 0, 0, 128]
    );

    assert!(doc.undo().is_some());
    assert_eq!(doc, before);
    assert_eq!(
        doc.merge_layers(&[top, top]),
        Err(DocumentError::InvalidSelection)
    );

    assert_eq!(doc.merge_down(top), Ok(Change::Layers));
    assert_eq!(doc.roots(), &[bottom, hidden]);
    assert_eq!(
        doc.merge_down(bottom),
        Err(DocumentError::NothingBelow(bottom))
    );
}

#[test]
fn merging_needs_pixel_layers_and_an_unlocked_target() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let b = doc.add_layer("b", Place::Inside(g)).unwrap();
    assert_eq!(
        doc.merge_layers(&[a, g]),
        Err(DocumentError::NotPixelLayer(g))
    );
    doc.set_locked(a, true).unwrap();
    assert_eq!(doc.merge_layers(&[a, b]), Err(DocumentError::Locked(a)));
    assert_eq!(
        doc.merge_layers(&[g, b]),
        Err(DocumentError::InvalidSelection)
    );
}

#[test]
fn groups_layers_in_place_of_the_highest_one() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    let b = doc.add_layer("b", Place::Top).unwrap();
    let c = doc.add_layer("c", Place::Top).unwrap();
    let d = doc.add_layer("d", Place::Top).unwrap();
    let before = doc.clone();

    let g = doc.group_layers(&[a, c], "group").unwrap();
    assert_eq!(doc.roots(), &[b, g, d]);
    assert_eq!(doc.layer(g).unwrap().children(), &[a, c]);
    assert_eq!(doc.layer(a).unwrap().parent(), Some(g));
    assert_eq!(doc.undo().map(|c| c.len()), Some(4));
    assert_eq!(doc, before);

    // The topmost layer of a list leaves the group on top.
    let g = doc.group_layers(&[d, b], "group").unwrap();
    assert_eq!(doc.roots(), &[a, c, g]);
    assert_eq!(doc.layer(g).unwrap().children(), &[b, d]);
    assert_eq!(
        doc.group_layers(&[a], "x"),
        Err(DocumentError::InvalidSelection)
    );
}

#[test]
fn resizes_the_canvas_with_an_offset() {
    let mut doc = Document::new(2, 2).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    let bytes: Vec<u8> = (1..=16).collect();
    doc.write_pixels(a, 0, full(&doc), &bytes).unwrap();
    let before = doc.clone();

    assert_eq!(doc.resize_canvas(3, 2, 1, -1), Ok(Change::Canvas));
    assert_eq!((doc.width(), doc.height()), (3, 2));
    let cel = doc.layer(a).unwrap().cel(0).unwrap();
    assert_eq!(
        cel.as_bytes(),
        &[
            0, 0, 0, 0, 9, 10, 11, 12, 13, 14, 15, 16, //
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]
    );
    assert_eq!(doc.undo(), Some(vec![Change::Canvas]));
    assert_eq!(doc, before);
    assert_eq!(
        doc.resize_canvas(0, 2, 0, 0),
        Err(DocumentError::Buffer(BufferError::ZeroSize))
    );
    // Offsets far outside give an empty canvas.
    doc.resize_canvas(2, 2, i32::MIN, i32::MAX).unwrap();
    assert_eq!(doc.layer(a).unwrap().cel(0).unwrap().as_bytes(), &[0; 16]);
}

#[test]
fn flips_a_cel() {
    let mut doc = Document::new(2, 2).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    let bytes: Vec<u8> = (1..=16).collect();
    doc.write_pixels(a, 0, full(&doc), &bytes).unwrap();

    doc.flip_layer(a, 0, Flip::Horizontal).unwrap();
    assert_eq!(
        doc.layer(a).unwrap().cel(0).unwrap().as_bytes(),
        &[5, 6, 7, 8, 1, 2, 3, 4, 13, 14, 15, 16, 9, 10, 11, 12]
    );
    doc.undo();
    doc.flip_layer(a, 0, Flip::Vertical).unwrap();
    assert_eq!(
        doc.layer(a).unwrap().cel(0).unwrap().as_bytes(),
        &[9, 10, 11, 12, 13, 14, 15, 16, 1, 2, 3, 4, 5, 6, 7, 8]
    );
}

#[test]
fn composites_opacity_hidden_layers_and_groups() {
    let mut doc = Document::new(1, 1).unwrap();
    let back = doc.add_layer("back", Place::Top).unwrap();
    fill(&mut doc, back, 0, [0, 0, 0, 255]);
    let white = doc.add_layer("white", Place::Top).unwrap();
    fill(&mut doc, white, 0, [255, 255, 255, 255]);
    doc.set_opacity(white, 128).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(128, 128, 128));

    doc.set_visible(white, false).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(0, 0, 0));
    doc.set_visible(white, true).unwrap();

    // Two half-transparent layers in a group at half opacity: the group is composited on
    // its own first, so the red layer inside covers the white one completely.
    let g = doc.group_layers(&[white], "g");
    assert_eq!(g, Err(DocumentError::InvalidSelection));
    let red = doc.add_layer("red", Place::Above(white)).unwrap();
    fill(&mut doc, red, 0, RED);
    let g = doc.group_layers(&[white, red], "g").unwrap();
    doc.set_opacity(white, 255).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(255, 0, 0));
    doc.set_opacity(g, 128).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(128, 0, 0));
    doc.set_visible(g, false).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(0, 0, 0));
}

#[test]
fn children_of_a_pixel_layer_are_clipped_to_it() {
    let mut doc = Document::new(2, 1).unwrap();
    let base = doc.add_layer("base", Place::Top).unwrap();
    doc.write_pixels(base, 0, rect(0, 0, 1, 1), &BLUE).unwrap();
    let clipped = doc.add_layer("clipped", Place::Inside(base)).unwrap();
    fill(&mut doc, clipped, 0, RED);
    assert_eq!(
        doc.composite(0, full(&doc)).unwrap().as_bytes(),
        &[255, 0, 0, 255, 0, 0, 0, 0]
    );
}

#[test]
fn an_empty_rect_writes_nothing_anywhere() {
    let mut doc = Document::new(4, 4).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();
    doc.clear_history();
    let before = doc.clone();
    for empty in [
        rect(0, 0, 0, 1),
        rect(2, 2, 3, 0),
        rect(9, 9, 0, 0),
        rect(u32::MAX, u32::MAX, 0, 5),
    ] {
        assert_eq!(
            doc.write_pixels(a, 0, empty, &[]),
            Ok(Change::Pixels {
                layer: a,
                frame: 0,
                rect: empty
            })
        );
        assert_eq!(
            doc.write_pixels(a, 0, empty, &RED),
            Err(DocumentError::Buffer(BufferError::LengthMismatch {
                expected: 0,
                actual: 4
            }))
        );
    }
    assert_eq!(doc, before);
    assert!(!doc.can_undo());
    // The target is still checked.
    assert_eq!(
        doc.write_pixels(a, 1, rect(0, 0, 0, 0), &[]),
        Err(DocumentError::FrameOutOfRange { frame: 1, count: 1 })
    );
}

#[test]
fn composite_reports_a_rect_too_large_for_memory() {
    // On 32-bit targets the document itself is too large; on 64-bit targets its cel bytes
    // fit in usize, but not in memory.
    match Document::new(1 << 31, 1 << 30) {
        Ok(mut doc) => {
            let full = full(&doc);
            let too_large = Err(DocumentError::Buffer(BufferError::TooLarge {
                width: 1 << 31,
                height: 1 << 30,
            }));
            assert_eq!(doc.composite(0, full), too_large);
            let g = doc.add_group("g", Place::Top).unwrap();
            doc.set_opacity(g, 128).unwrap();
            assert_eq!(doc.composite(0, full), too_large);
        }
        Err(error) => assert!(matches!(
            error,
            DocumentError::Buffer(BufferError::TooLarge { .. })
        )),
    }
}

#[test]
fn resize_checks_the_byte_count_like_new() {
    let mut doc = Document::new(2, 2).unwrap();
    let max = u32::MAX;
    let too_large = Err(DocumentError::Buffer(BufferError::TooLarge {
        width: max,
        height: max,
    }));
    assert_eq!(Document::new(max, max).map(|_| ()), too_large);
    assert_eq!(doc.resize_canvas(max, max, 0, 0).map(|_| ()), too_large);
    assert_eq!((doc.width(), doc.height()), (2, 2));
}

#[test]
fn can_undo_and_can_redo_match_undo_and_redo() {
    let mut doc = Document::new(2, 1).unwrap();
    let a = doc.add_layer("a", Place::Top).unwrap();

    // Without history, an open step is dropped when it ends.
    doc.set_history_limit(0);
    doc.begin_step();
    doc.write_pixels(a, 0, rect(0, 0, 1, 1), &RED).unwrap();
    assert!(!doc.can_undo());
    assert_eq!(doc.undo(), None);

    // An open step with changes clears redo when it ends.
    doc.set_history_limit(50);
    doc.set_opacity(a, 1).unwrap();
    doc.undo();
    assert!(doc.can_redo());
    doc.begin_step();
    assert!(doc.can_redo());
    doc.set_opacity(a, 2).unwrap();
    assert!(!doc.can_redo());
    assert_eq!(doc.redo(), None);
    assert!(doc.can_undo());
    assert!(doc.undo().is_some());
}

#[test]
fn composite_rejects_bad_frames_and_rectangles() {
    let doc = Document::new(2, 2).unwrap();
    assert_eq!(
        doc.composite(1, rect(0, 0, 1, 1)),
        Err(DocumentError::FrameOutOfRange { frame: 1, count: 1 })
    );
    assert_eq!(
        doc.composite(0, rect(1, 1, 2, 1)),
        Err(DocumentError::RectOutOfBounds(rect(1, 1, 2, 1)))
    );
    // A buffer cannot be empty.
    assert_eq!(
        doc.composite(0, rect(0, 0, 0, 1)),
        Err(DocumentError::RectOutOfBounds(rect(0, 0, 0, 1)))
    );
}

/// A small document with random layers: pixels, opacity, visibility and one group.
fn random_document() -> impl Strategy<Value = Document> {
    let layer = (
        prop::collection::vec(any::<u8>(), 4 * 4 * 4),
        any::<u8>(),
        prop::bool::weighted(0.8),
        any::<bool>(),
    );
    (prop::collection::vec(layer, 0..5), any::<u8>()).prop_map(|(layers, group_opacity)| {
        let mut doc = Document::new(4, 4).unwrap();
        let group = doc.add_group("g", Place::Top).unwrap();
        doc.set_opacity(group, group_opacity).unwrap();
        for (bytes, opacity, visible, in_group) in layers {
            let place = if in_group {
                Place::Inside(group)
            } else {
                Place::Top
            };
            let id = doc.add_layer("l", place).unwrap();
            doc.write_pixels(id, 0, rect(0, 0, 4, 4), &bytes).unwrap();
            doc.set_opacity(id, opacity).unwrap();
            doc.set_visible(id, visible).unwrap();
        }
        doc
    })
}

proptest! {
    #[test]
    fn an_opaque_top_layer_hides_everything_below(
        mut doc in random_document(),
        colors in prop::collection::vec(any::<[u8; 3]>(), 16),
    ) {
        let top = doc.add_layer("top", Place::Top).unwrap();
        let bytes: Vec<u8> = colors.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect();
        doc.write_pixels(top, 0, rect(0, 0, 4, 4), &bytes).unwrap();
        let composite = doc.composite(0, rect(0, 0, 4, 4)).unwrap();
        prop_assert_eq!(composite.as_bytes(), &bytes[..]);
    }

    #[test]
    fn transparent_layers_change_nothing(
        mut doc in random_document(),
        position in 0usize..8,
        opacity in any::<u8>(),
        zero_opacity in any::<bool>(),
    ) {
        let before = doc.composite(0, rect(0, 0, 4, 4)).unwrap();
        let roots = doc.roots().to_vec();
        let place = roots.get(position).map_or(Place::Top, |&id| Place::Below(id));
        let layer = doc.add_layer("clear", place).unwrap();
        if zero_opacity {
            doc.write_pixels(layer, 0, rect(0, 0, 4, 4), &[255; 64]).unwrap();
            doc.set_opacity(layer, 0).unwrap();
        } else {
            doc.set_opacity(layer, opacity).unwrap();
        }
        prop_assert_eq!(doc.composite(0, rect(0, 0, 4, 4)).unwrap(), before);
    }

    #[test]
    fn a_composited_rectangle_equals_the_crop_of_the_whole(
        doc in random_document(),
        x in 0u32..4, y in 0u32..4, w in 1u32..5, h in 1u32..5,
    ) {
        let (w, h) = (w.min(4 - x), h.min(4 - y));
        let whole = doc.composite(0, rect(0, 0, 4, 4)).unwrap();
        let part = doc.composite(0, rect(x, y, w, h)).unwrap();
        for py in 0..h {
            for px in 0..w {
                prop_assert_eq!(part.get(px, py), whole.get(x + px, y + py));
            }
        }
    }

    #[test]
    fn undo_and_redo_walk_back_and_forth_through_random_edits(
        ops in prop::collection::vec(op(), 1..40),
    ) {
        let mut doc = Document::new(4, 3).unwrap();
        doc.set_history_limit(usize::MAX);
        let a = doc.add_layer("a", Place::Top).unwrap();
        doc.write_pixels(a, 0, rect(0, 0, 2, 2), &[7; 16]).unwrap();
        let g = doc.add_group("g", Place::Top).unwrap();
        doc.add_layer("b", Place::Inside(g)).unwrap();
        doc.clear_history();
        let start = doc.clone();

        let mut steps = 0;
        for op in &ops {
            if apply(&mut doc, op) {
                steps += 1;
            }
        }
        let end = doc.clone();

        let mut undone = 0;
        while doc.undo().is_some() {
            undone += 1;
        }
        prop_assert!(undone <= steps);
        prop_assert_eq!(&doc, &start);
        while doc.redo().is_some() {}
        prop_assert_eq!(&doc, &end);
    }
}

/// One random operation. Numbers pick layers and frames modulo what exists.
#[derive(Debug, Clone)]
enum Op {
    AddLayer(usize, u8),
    AddGroup(usize, u8),
    Remove(usize),
    Move(usize, usize, u8),
    Rename(usize),
    Visible(usize, bool),
    Locked(usize, bool),
    Opacity(usize, u8),
    AddFrame(usize),
    RemoveFrame(usize),
    MoveFrame(usize, usize),
    Duration(usize, u32),
    Write(usize, usize, u32, u32, u8),
    Merge(Vec<usize>),
    MergeDown(usize),
    Group(Vec<usize>),
    Resize(u32, u32, i32, i32),
    Flip(usize, usize, bool),
    Stroke(usize, Vec<(u32, u32)>),
}

fn op() -> impl Strategy<Value = Op> {
    let i = || 0usize..16;
    prop_oneof![
        (i(), 0u8..4).prop_map(|(a, p)| Op::AddLayer(a, p)),
        (i(), 0u8..4).prop_map(|(a, p)| Op::AddGroup(a, p)),
        i().prop_map(Op::Remove),
        (i(), i(), 0u8..4).prop_map(|(a, b, p)| Op::Move(a, b, p)),
        i().prop_map(Op::Rename),
        (i(), any::<bool>()).prop_map(|(a, v)| Op::Visible(a, v)),
        (i(), prop::bool::weighted(0.2)).prop_map(|(a, v)| Op::Locked(a, v)),
        (i(), any::<u8>()).prop_map(|(a, v)| Op::Opacity(a, v)),
        i().prop_map(Op::AddFrame),
        i().prop_map(Op::RemoveFrame),
        (i(), i()).prop_map(|(a, b)| Op::MoveFrame(a, b)),
        (i(), 0u32..500).prop_map(|(a, d)| Op::Duration(a, d)),
        (i(), i(), 0u32..4, 0u32..3, any::<u8>())
            .prop_map(|(a, f, x, y, v)| Op::Write(a, f, x, y, v)),
        prop::collection::vec(i(), 0..4).prop_map(Op::Merge),
        i().prop_map(Op::MergeDown),
        prop::collection::vec(i(), 0..4).prop_map(Op::Group),
        (1u32..6, 1u32..6, -3i32..3, -3i32..3).prop_map(|(w, h, x, y)| Op::Resize(w, h, x, y)),
        (i(), i(), any::<bool>()).prop_map(|(a, f, h)| Op::Flip(a, f, h)),
        (i(), prop::collection::vec((0u32..4, 0u32..3), 1..5)).prop_map(|(a, p)| Op::Stroke(a, p)),
    ]
}

fn all_layers(doc: &Document) -> Vec<LayerId> {
    fn visit(doc: &Document, list: &[LayerId], out: &mut Vec<LayerId>) {
        for &id in list {
            out.push(id);
            visit(doc, doc.layer(id).unwrap().children(), out);
        }
    }
    let mut out = Vec::new();
    visit(doc, doc.roots(), &mut out);
    out
}

fn place(layers: &[LayerId], index: usize, kind: u8) -> Place {
    match layers.get(index % layers.len().max(1)) {
        None => Place::Top,
        Some(&id) => match kind {
            0 => Place::Above(id),
            1 => Place::Below(id),
            2 => Place::Inside(id),
            _ => Place::Top,
        },
    }
}

/// Applies an operation and returns whether it succeeded.
fn apply(doc: &mut Document, op: &Op) -> bool {
    let layers = all_layers(doc);
    let pick = |i: usize| layers.get(i % layers.len().max(1)).copied();
    let missing = LayerId::new(u32::MAX);
    let frame = |f: usize| f % (doc.frame_count() + 1);
    match op {
        Op::AddLayer(a, p) => doc.add_layer("n", place(&layers, *a, *p)).is_ok(),
        Op::AddGroup(a, p) => doc.add_group("n", place(&layers, *a, *p)).is_ok(),
        Op::Remove(a) => doc.remove_layer(pick(*a).unwrap_or(missing)).is_ok(),
        Op::Move(a, b, p) => doc
            .move_layer(pick(*a).unwrap_or(missing), place(&layers, *b, *p))
            .is_ok(),
        Op::Rename(a) => doc.rename_layer(pick(*a).unwrap_or(missing), "r").is_ok(),
        Op::Visible(a, v) => doc.set_visible(pick(*a).unwrap_or(missing), *v).is_ok(),
        Op::Locked(a, v) => doc.set_locked(pick(*a).unwrap_or(missing), *v).is_ok(),
        Op::Opacity(a, v) => doc.set_opacity(pick(*a).unwrap_or(missing), *v).is_ok(),
        Op::AddFrame(f) => doc.add_frame(frame(*f)).is_ok(),
        Op::RemoveFrame(f) => doc.remove_frame(frame(*f)).is_ok(),
        Op::MoveFrame(f, t) => doc.move_frame(frame(*f), frame(*t)).is_ok(),
        Op::Duration(f, d) => doc.set_frame_duration(frame(*f), *d).is_ok(),
        Op::Write(a, f, x, y, v) => doc
            .write_pixels(
                pick(*a).unwrap_or(missing),
                frame(*f),
                rect(*x, *y, 1, 1),
                &[*v, 0, 255 - *v, *v],
            )
            .is_ok(),
        Op::Merge(ids) => {
            let ids: Vec<_> = ids.iter().filter_map(|&i| pick(i)).collect();
            doc.merge_layers(&ids).is_ok()
        }
        Op::MergeDown(a) => doc.merge_down(pick(*a).unwrap_or(missing)).is_ok(),
        Op::Group(ids) => {
            let ids: Vec<_> = ids.iter().filter_map(|&i| pick(i)).collect();
            doc.group_layers(&ids, "g").is_ok()
        }
        Op::Resize(w, h, x, y) => doc.resize_canvas(*w, *h, *x, *y).is_ok(),
        Op::Flip(a, f, h) => {
            let flip = if *h { Flip::Horizontal } else { Flip::Vertical };
            doc.flip_layer(pick(*a).unwrap_or(missing), frame(*f), flip)
                .is_ok()
        }
        Op::Stroke(a, points) => {
            let layer = pick(*a).unwrap_or(missing);
            doc.begin_step();
            let mut any = false;
            for &(x, y) in points {
                any |= doc
                    .write_pixels(layer, 0, rect(x, y, 1, 1), &[1, 2, 3, 4])
                    .is_ok();
            }
            doc.end_step();
            any
        }
    }
}
