//! Tests of documents: layer operations, frames, compositing and history.

use octobit_core::{
    BlendMode, BufferError, Change, Document, DocumentError, Flip, LayerId, LayerKind, Palette,
    PixelFormat, Place, Rect, Rgba8,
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
    doc.write_rgba(layer, frame, r, &bytes, None).unwrap();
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
        Err(DocumentError::CanvasSize {
            width: 0,
            height: 1
        })
    );
}

#[test]
fn places_new_layers_bottom_to_top() {
    let mut doc = Document::new(2, 2).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
    let c = doc
        .add_layer("c", Place::Below(a), PixelFormat::Rgba)
        .unwrap();
    let d = doc
        .add_layer("d", Place::Above(a), PixelFormat::Rgba)
        .unwrap();
    assert_eq!(names(&doc, doc.roots()), ["c", "a", "d", "b"]);

    let g = doc.add_group("g", Place::Top).unwrap();
    let e = doc
        .add_layer("e", Place::Inside(g), PixelFormat::Rgba)
        .unwrap();
    let f = doc
        .add_layer("f", Place::Inside(g), PixelFormat::Rgba)
        .unwrap();
    let group = doc.layer(g).unwrap();
    assert_eq!(group.kind(), LayerKind::Group);
    assert_eq!(group.children(), &[e, f]);
    assert_eq!(doc.layer(e).unwrap().parent(), Some(g));
    assert_eq!(group.cel(0), None);
    assert_eq!(doc.layer(b).unwrap().kind(), LayerKind::Pixel);
    assert_eq!(doc.layer(c).unwrap().format(), Some(PixelFormat::Rgba));
    assert_eq!(group.format(), None);
    // A new layer has no cels.
    assert_eq!(doc.layer(c).unwrap().cel(0), None);
    assert!(d.get() > a.get());

    assert_eq!(
        doc.add_layer("x", Place::Above(LayerId::new(99)), PixelFormat::Rgba),
        Err(DocumentError::UnknownLayer(LayerId::new(99)))
    );
}

#[test]
fn layer_ids_are_never_reused() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.undo().unwrap();
    let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
    assert_ne!(a, b);
    doc.remove_layer(b).unwrap();
    doc.undo().unwrap();
    assert_eq!(doc.roots(), &[b]);
}

#[test]
fn removing_a_group_removes_its_children_and_undo_restores_them() {
    let mut doc = Document::new(2, 1).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let a = doc
        .add_layer("a", Place::Inside(g), PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, a, 0, RED);
    let before = doc.clone();

    assert_eq!(doc.remove_layer(g), Ok(vec![Change::Layers]));
    assert!(doc.roots().is_empty());
    assert!(doc.layer(a).is_none());
    assert_eq!(doc.undo(), Ok(vec![Change::Layers]));
    assert_eq!(doc, before);
    assert_eq!(pixel(&doc, 0, 1, 0), Rgba8::opaque(255, 0, 0));
}

#[test]
fn moves_layers_and_rejects_moves_into_their_own_subtree() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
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
    while !doc.undo().unwrap().is_empty() {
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
        doc.add_layer("deep", Place::Inside(parent), PixelFormat::Rgba),
        Err(DocumentError::TooDeep)
    );
    let grandparent = doc.layer(parent).unwrap().parent().unwrap();
    let top = doc.add_group("top", Place::Top).unwrap();
    doc.add_layer("child", Place::Inside(top), PixelFormat::Rgba)
        .unwrap();
    assert_eq!(
        doc.move_layer(top, Place::Inside(grandparent)),
        Err(DocumentError::TooDeep)
    );
    let sibling = doc
        .add_layer("sibling", Place::Above(parent), PixelFormat::Rgba)
        .unwrap();
    assert_eq!(
        doc.group_layers(&[parent, sibling], "g"),
        Err(DocumentError::TooDeep)
    );
}

#[test]
fn layer_properties_change_and_undo() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.clear_history();

    assert_eq!(doc.rename_layer(a, "ink"), Ok(vec![Change::Layer(a)]));
    doc.set_visible(a, false).unwrap();
    doc.set_locked(a, true).unwrap();
    doc.set_collapsed(a, true).unwrap();
    doc.set_opacity(a, 128).unwrap();
    assert_eq!(
        doc.set_blend_mode(a, BlendMode::Screen),
        Ok(vec![Change::Layer(a)])
    );
    let layer = doc.layer(a).unwrap();
    assert_eq!(layer.name(), "ink");
    assert!(!layer.visible() && layer.locked() && layer.collapsed());
    assert_eq!(layer.opacity(), 128);
    assert_eq!(layer.blend_mode(), BlendMode::Screen);

    // Setting the same value records no step.
    doc.set_opacity(a, 128).unwrap();
    assert_eq!(doc.set_blend_mode(a, BlendMode::Screen), Ok(vec![]));
    assert_eq!(undo_count(&mut doc.clone()), 6);

    for _ in 0..6 {
        assert_eq!(doc.undo(), Ok(vec![Change::Layer(a)]));
    }
    let layer = doc.layer(a).unwrap();
    assert_eq!(layer.name(), "a");
    assert!(layer.visible() && !layer.locked() && !layer.collapsed());
    assert_eq!(layer.opacity(), 255);
    assert_eq!(layer.blend_mode(), BlendMode::Normal);
    assert_eq!(
        doc.set_visible(LayerId::new(7), true),
        Err(DocumentError::UnknownLayer(LayerId::new(7)))
    );
    assert_eq!(
        doc.set_blend_mode(LayerId::new(7), BlendMode::Darken),
        Err(DocumentError::UnknownLayer(LayerId::new(7)))
    );
}

#[test]
fn blend_modes_apply_to_layers_groups_and_clipped_layers() {
    let gray = [128, 128, 128, 255];
    let mut doc = Document::new(1, 1).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, back, 0, [200, 100, 0, 255]);
    let top = doc.add_layer("top", Place::Top, PixelFormat::Rgba).unwrap();
    fill(&mut doc, top, 0, gray);
    doc.set_blend_mode(top, BlendMode::Multiply).unwrap();
    // mul255(200, 128) = 100, mul255(100, 128) = 50.
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(100, 50, 0));

    // A group with a blend mode composites its children on their own: white over gray
    // inside it, then multiplied, keeps the backdrop. Without isolation, white would cover it.
    let group = doc.add_group("group", Place::Top).unwrap();
    doc.move_layer(top, Place::Inside(group)).unwrap();
    doc.set_blend_mode(top, BlendMode::Normal).unwrap();
    let white = doc
        .add_layer("white", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, white, 0, [255; 4]);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(255, 255, 255));
    doc.set_blend_mode(group, BlendMode::Multiply).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(200, 100, 0));

    // Clipped layers draw onto the pixels of their parent with their own modes (spec/octo.md
    // 5.4, step 4): darken of red over gray is (128, 0, 0). Then the parent blends with its
    // own mode: addition over the back gives (255, 100, 0).
    let mut doc = Document::new(1, 1).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, back, 0, [200, 100, 0, 255]);
    let base = doc
        .add_layer("base", Place::Top, PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, base, 0, gray);
    let child = doc
        .add_layer("child", Place::Inside(base), PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, child, 0, [255, 0, 0, 255]);
    doc.set_blend_mode(child, BlendMode::Darken).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(128, 0, 0));
    doc.set_blend_mode(base, BlendMode::Addition).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(255, 100, 0));
}

#[test]
fn clipped_layers_blend_with_their_parent_and_stay_inside_it() {
    // Two pixels: the base covers only the left one, half transparent there in row 1.
    let mut doc = Document::new(2, 2).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, back, 0, [200, 100, 0, 255]);
    let base = doc
        .add_layer("base", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let pixels = [[128, 128, 128, 255], [128, 128, 128, 128]].concat();
    doc.write_rgba(base, 0, rect(0, 0, 1, 2), &pixels, None)
        .unwrap();
    let shadow = doc
        .add_layer("shadow", Place::Inside(base), PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, shadow, 0, [100, 100, 100, 255]);
    doc.set_blend_mode(shadow, BlendMode::Multiply).unwrap();
    // mul255(128, 100) = 50: the shadow darkens the base and not the back.
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(50, 50, 50));
    assert_eq!(pixel(&doc, 0, 1, 0), Rgba8::opaque(200, 100, 0));
    // Over the half transparent base the shadow gets alpha 128. Multiply mixes by the base
    // alpha, (127 * 100 + 128 * 50) / 255 = 74.9, and source-over of 75 at alpha 128 over
    // the base gives (75 * 32640 + 128 * 16256) / 48896 = 92.6 at alpha 192.
    let mut alone = doc.clone();
    alone.set_visible(back, false).unwrap();
    assert_eq!(
        alone.composite(0, rect(0, 1, 1, 1)).unwrap().get(0, 0),
        Some(Rgba8::new(93, 93, 93, 192))
    );
    assert_eq!(pixel(&doc, 0, 0, 1), Rgba8::opaque(119, 95, 70));

    // A normal clipped layer at full alpha replaces the base color, as before.
    doc.set_blend_mode(shadow, BlendMode::Normal).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(100, 100, 100));
    assert_eq!(pixel(&doc, 0, 1, 0), Rgba8::opaque(200, 100, 0));
}

#[test]
fn normal_groups_pass_through_at_every_opacity() {
    let mut doc = Document::new(1, 1).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, back, 0, [200, 100, 0, 255]);
    let group = doc.add_group("group", Place::Top).unwrap();
    let gray = doc
        .add_layer("gray", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, gray, 0, [128, 128, 128, 255]);
    doc.set_blend_mode(gray, BlendMode::Multiply).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(100, 50, 0));
    // The multiply result mixes with the back: (127 * 200 + 128 * 100) / 255 = 149.8.
    doc.set_opacity(group, 128).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(150, 75, 0));
    doc.set_opacity(group, 254).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(100, 50, 0));
    // A group with another mode is isolated: the multiply child sees a transparent buffer.
    doc.set_blend_mode(group, BlendMode::Lighten).unwrap();
    doc.set_opacity(group, 255).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(200, 128, 128));

    // Over transparent pixels a group below full opacity keeps its colors.
    let mut doc = Document::new(1, 1).unwrap();
    let group = doc.add_group("group", Place::Top).unwrap();
    let red = doc
        .add_layer("red", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, red, 0, [255, 0, 0, 255]);
    doc.set_opacity(group, 128).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::new(255, 0, 0, 128));

    // A mix whose alpha rounds to 0 leaves no color behind.
    fill(&mut doc, red, 0, [200, 10, 30, 1]);
    doc.set_opacity(group, 100).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::new(0, 0, 0, 0));
}

#[test]
fn merging_draws_layers_with_their_blend_modes() {
    let mut doc = Document::new(1, 1).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, back, 0, [200, 100, 0, 255]);
    let top = doc.add_layer("top", Place::Top, PixelFormat::Rgba).unwrap();
    fill(&mut doc, top, 0, [10, 20, 30, 255]);
    doc.set_blend_mode(top, BlendMode::Difference).unwrap();
    doc.set_blend_mode(back, BlendMode::Screen).unwrap();
    doc.merge_down(top).unwrap();
    assert_eq!(doc.roots(), [back]);
    let layer = doc.layer(back).unwrap();
    assert_eq!(layer.blend_mode(), BlendMode::Screen);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(190, 80, 30));

    let palette = Palette::new(vec![Rgba8::opaque(1, 2, 3), Rgba8::opaque(4, 5, 6)]).unwrap();
    let mut doc = Document::with_palette(1, 1, palette, None).unwrap();
    doc.add_layer("low", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let high = doc
        .add_layer("high", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(high, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    doc.set_blend_mode(high, BlendMode::Lighten).unwrap();
    assert_eq!(doc.merge_down(high), Err(DocumentError::IndexedBlend(high)));
}

#[test]
fn merging_keeps_the_picture_only_over_an_opaque_normal_layer() {
    let layers = |colors: &[([u8; 4], BlendMode)]| {
        let mut doc = Document::new(1, 1).unwrap();
        let ids: Vec<_> = colors
            .iter()
            .map(|&(color, mode)| {
                let id = doc.add_layer("l", Place::Top, PixelFormat::Rgba).unwrap();
                if color[3] > 0 {
                    fill(&mut doc, id, 0, color);
                }
                doc.set_blend_mode(id, mode).unwrap();
                id
            })
            .collect();
        (doc, ids)
    };
    let back = ([200, 100, 0, 255], BlendMode::Normal);
    let gray = ([128, 128, 128, 255], BlendMode::Multiply);

    // An opaque normal layer receives a multiply layer: the picture stays.
    let (mut doc, ids) = layers(&[back, ([90, 90, 250, 255], BlendMode::Normal), gray]);
    let before = pixel(&doc, 0, 0, 0);
    doc.merge_down(ids[2]).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), before);

    // An empty layer receives it: the gray no longer multiplies the back.
    let (mut doc, ids) = layers(&[back, ([0; 4], BlendMode::Normal), gray]);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(100, 50, 0));
    doc.merge_down(ids[2]).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(128, 128, 128));

    // A multiply layer receives a normal one: the merged blue is multiplied by the back.
    let white = ([255; 4], BlendMode::Multiply);
    let (mut doc, ids) = layers(&[back, white, ([0, 0, 255, 255], BlendMode::Normal)]);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(0, 0, 255));
    doc.merge_down(ids[2]).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(0, 0, 0));
}

#[test]
fn frames_carry_cels_and_durations() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    fill(&mut doc, a, 0, RED);
    assert_eq!(doc.add_frame(1), Ok(vec![Change::Frames]));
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

    doc.undo().unwrap();
    assert_eq!(doc.frame_count(), 2);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(0, 0, 255));

    // A new frame has no cels.
    doc.add_frame(2).unwrap();
    assert!(doc.layer(a).unwrap().cel(2).is_none());
    assert_eq!(pixel(&doc, 2, 0, 0), Rgba8::TRANSPARENT);
}

#[test]
fn pixel_writes_check_their_target() {
    let mut doc = Document::new(4, 4).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let dot = rect(3, 3, 1, 1);

    // The first write creates a cel, the second writes into it.
    assert_eq!(
        doc.write_rgba(a, 0, dot, &RED, None),
        Ok(vec![
            Change::Cel { layer: a, frame: 0 },
            Change::Pixels {
                layer: a,
                frame: 0,
                rect: dot
            }
        ])
    );
    assert_eq!(
        doc.write_rgba(a, 0, dot, &BLUE, None),
        Ok(vec![Change::Pixels {
            layer: a,
            frame: 0,
            rect: dot
        }])
    );
    assert_eq!(
        doc.write_indexed(a, 0, dot, &[0], None),
        Err(DocumentError::FormatMismatch {
            layer: a,
            format: PixelFormat::Rgba
        })
    );
    assert_eq!(
        doc.write_rgba(g, 0, dot, &RED, None),
        Err(DocumentError::NotPixelLayer(g))
    );
    assert_eq!(
        doc.write_rgba(a, 1, dot, &RED, None),
        Err(DocumentError::FrameOutOfRange { frame: 1, count: 1 })
    );
    for bad in [rect(3, 3, 2, 1), rect(u32::MAX, 0, 2, 1)] {
        assert_eq!(
            doc.write_rgba(a, 0, bad, &[0; 8], None),
            Err(DocumentError::RectOutOfBounds(bad))
        );
    }
    assert_eq!(
        doc.write_rgba(a, 0, dot, &[0; 3], None),
        Err(DocumentError::Buffer(BufferError::LengthMismatch {
            expected: 4,
            actual: 3
        }))
    );
    doc.set_locked(a, true).unwrap();
    assert_eq!(
        doc.write_rgba(a, 0, dot, &RED, None),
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
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.clear_history();

    doc.begin_step();
    for x in 0..4 {
        doc.write_rgba(a, 0, rect(x, 0, 1, 1), &RED, None).unwrap();
    }
    doc.end_step();
    // Undo reports the stroke as one rectangle and the cel that grew.
    let stroke = vec![
        Change::Cel { layer: a, frame: 0 },
        Change::Pixels {
            layer: a,
            frame: 0,
            rect: rect(0, 0, 4, 1),
        },
    ];
    let mut changes = doc.undo().unwrap();
    changes.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(changes, stroke);
    assert_eq!(doc.composite(0, full(&doc)).unwrap().as_bytes(), &[0; 16]);
    assert!(doc.layer(a).unwrap().cel(0).is_none());
    assert!(!doc.can_undo());
    let mut changes = doc.redo().unwrap();
    changes.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(changes, stroke);
    assert_eq!(pixel(&doc, 0, 2, 0), Rgba8::opaque(255, 0, 0));

    // Nested steps count as one; undo ends an open step.
    doc.begin_step();
    doc.begin_step();
    doc.write_rgba(a, 0, rect(0, 0, 1, 1), &BLUE, None).unwrap();
    doc.end_step();
    doc.write_rgba(a, 0, rect(1, 0, 1, 1), &BLUE, None).unwrap();
    assert!(doc.can_undo());
    assert_eq!(
        doc.undo(),
        Ok(vec![Change::Pixels {
            layer: a,
            frame: 0,
            rect: rect(0, 0, 2, 1)
        }])
    );
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::opaque(255, 0, 0));
}

#[test]
fn history_keeps_a_limited_number_of_steps() {
    let mut doc = Document::new(1, 1).unwrap();
    assert_eq!(doc.history_limit(), 50);
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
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
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.set_opacity(a, 1).unwrap();
    doc.undo().unwrap();
    assert!(doc.can_redo());
    doc.set_opacity(a, 2).unwrap();
    assert!(!doc.can_redo());
    assert_eq!(doc.redo(), Ok(vec![]));
}

#[test]
fn merges_layers_like_studio() {
    let mut doc = Document::new(2, 1).unwrap();
    let bottom = doc
        .add_layer("bottom", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let hidden = doc
        .add_layer("hidden", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let top = doc.add_layer("top", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(bottom, 0, rect(0, 0, 1, 1), &BLUE, None)
        .unwrap();
    fill(&mut doc, hidden, 0, [0, 255, 0, 255]);
    doc.set_visible(hidden, false).unwrap();
    doc.write_rgba(top, 0, rect(0, 0, 2, 1), &[RED, RED].concat(), None)
        .unwrap();
    doc.set_opacity(top, 128).unwrap();
    let before = doc.clone();
    let composite = doc.composite(0, full(&doc)).unwrap();

    let changes = doc.merge_layers(&[top, bottom, hidden]).unwrap();
    assert!(changes.contains(&Change::Cel {
        layer: bottom,
        frame: 0
    }));
    assert_eq!(changes.last(), Some(&Change::Layers));
    assert_eq!(doc.roots(), &[bottom]);
    let merged = doc.layer(bottom).unwrap();
    assert_eq!(merged.name(), "bottom");
    assert_eq!(merged.opacity(), 255);
    // The merged layer looks like the visible layers did.
    let cel = merged.cel(0).unwrap();
    assert_eq!((cel.x(), cel.y(), cel.width(), cel.height()), (0, 0, 2, 1));
    assert_eq!(cel.image().bytes(), composite.as_bytes());
    assert_eq!(cel.image().bytes(), &[128, 0, 127, 255, 255, 0, 0, 128]);

    assert!(!doc.undo().unwrap().is_empty());
    assert_eq!(doc, before);
    assert_eq!(
        doc.merge_layers(&[top, top]),
        Err(DocumentError::InvalidSelection)
    );

    assert!(doc.merge_down(top).is_ok());
    assert_eq!(doc.roots(), &[bottom, hidden]);
    assert_eq!(
        doc.merge_down(bottom),
        Err(DocumentError::NothingBelow(bottom))
    );
}

#[test]
fn merging_needs_pixel_layers_and_an_unlocked_target() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let b = doc
        .add_layer("b", Place::Inside(g), PixelFormat::Rgba)
        .unwrap();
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
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
    let c = doc.add_layer("c", Place::Top, PixelFormat::Rgba).unwrap();
    let d = doc.add_layer("d", Place::Top, PixelFormat::Rgba).unwrap();
    let before = doc.clone();

    let g = doc.group_layers(&[a, c], "group").unwrap();
    assert_eq!(doc.roots(), &[b, g, d]);
    assert_eq!(doc.layer(g).unwrap().children(), &[a, c]);
    assert_eq!(doc.layer(a).unwrap().parent(), Some(g));
    assert_eq!(doc.undo(), Ok(vec![Change::Layers]));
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
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let bytes: Vec<u8> = (1..=16).collect();
    doc.write_rgba(a, 0, full(&doc), &bytes, None).unwrap();
    let before = doc.clone();

    assert_eq!(doc.resize_canvas(3, 2, 1, -1), Ok(vec![Change::Canvas]));
    assert_eq!((doc.width(), doc.height()), (3, 2));
    assert_eq!(
        doc.composite(0, full(&doc)).unwrap().as_bytes(),
        &[
            0, 0, 0, 0, 9, 10, 11, 12, 13, 14, 15, 16, //
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]
    );
    // The cel moved and kept the pixels that left the canvas.
    let cel = doc.layer(a).unwrap().cel(0).unwrap();
    assert_eq!((cel.x(), cel.y()), (1, -1));
    assert_eq!(cel.image().bytes(), &bytes[..]);
    assert_eq!(doc.undo(), Ok(vec![Change::Canvas]));
    assert_eq!(doc, before);
    assert_eq!(
        doc.resize_canvas(0, 2, 0, 0),
        Err(DocumentError::CanvasSize {
            width: 0,
            height: 2
        })
    );
    assert_eq!(doc.resize_canvas(2, 2, 0, 0), Ok(vec![]));

    // Offsets far outside give an empty canvas, and moving back restores it. The 2x2 cel
    // must end within i32 coordinates.
    doc.resize_canvas(2, 2, i32::MIN, i32::MAX - 1).unwrap();
    assert_eq!(doc.composite(0, full(&doc)).unwrap().as_bytes(), &[0; 16]);
    assert_eq!(
        doc.resize_canvas(2, 2, -1, 0),
        Err(DocumentError::PositionOutOfRange)
    );
    assert_eq!(
        doc.resize_canvas(2, 2, 0, 1),
        Err(DocumentError::PositionOutOfRange)
    );
    doc.resize_canvas(2, 2, i32::MAX, i32::MIN + 1).unwrap();
    doc.resize_canvas(2, 2, 1, 1).unwrap();
    assert_eq!(doc, before);
}

#[test]
fn flips_a_cel() {
    let mut doc = Document::new(2, 2).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    let bytes: Vec<u8> = (1..=16).collect();
    doc.write_rgba(a, 0, full(&doc), &bytes, None).unwrap();

    doc.flip_layer(a, 0, Flip::Horizontal).unwrap();
    assert_eq!(
        doc.layer(a).unwrap().cel(0).unwrap().image().bytes(),
        &[5, 6, 7, 8, 1, 2, 3, 4, 13, 14, 15, 16, 9, 10, 11, 12]
    );
    doc.undo().unwrap();
    doc.flip_layer(a, 0, Flip::Vertical).unwrap();
    assert_eq!(
        doc.layer(a).unwrap().cel(0).unwrap().image().bytes(),
        &[9, 10, 11, 12, 13, 14, 15, 16, 1, 2, 3, 4, 5, 6, 7, 8]
    );
}

#[test]
fn flipping_mirrors_the_cel_position_on_the_canvas() {
    let mut doc = Document::new(5, 3).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(a, 0, rect(0, 0, 2, 1), &[RED, BLUE].concat(), None)
        .unwrap();
    let before = doc.composite(0, full(&doc)).unwrap();
    doc.flip_layer(a, 0, Flip::Horizontal).unwrap();
    let cel = doc.layer(a).unwrap().cel(0).unwrap();
    assert_eq!((cel.x(), cel.y()), (3, 0));
    assert_eq!(pixel(&doc, 0, 3, 0), Rgba8::opaque(0, 0, 255));
    assert_eq!(pixel(&doc, 0, 4, 0), Rgba8::opaque(255, 0, 0));
    doc.flip_layer(a, 0, Flip::Vertical).unwrap();
    assert_eq!(doc.layer(a).unwrap().cel(0).unwrap().y(), 2);
    doc.flip_layer(a, 0, Flip::Vertical).unwrap();
    doc.flip_layer(a, 0, Flip::Horizontal).unwrap();
    assert_eq!(doc.composite(0, full(&doc)).unwrap(), before);

    // Without a cel there is nothing to flip.
    let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
    assert_eq!(doc.flip_layer(b, 0, Flip::Vertical), Ok(vec![]));
}

#[test]
fn composites_opacity_hidden_layers_and_groups() {
    let mut doc = Document::new(1, 1).unwrap();
    let back = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, back, 0, [0, 0, 0, 255]);
    let white = doc
        .add_layer("white", Place::Top, PixelFormat::Rgba)
        .unwrap();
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
    let red = doc
        .add_layer("red", Place::Above(white), PixelFormat::Rgba)
        .unwrap();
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
    let base = doc
        .add_layer("base", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(base, 0, rect(0, 0, 1, 1), &BLUE, None)
        .unwrap();
    let clipped = doc
        .add_layer("clipped", Place::Inside(base), PixelFormat::Rgba)
        .unwrap();
    fill(&mut doc, clipped, 0, RED);
    assert_eq!(
        doc.composite(0, full(&doc)).unwrap().as_bytes(),
        &[255, 0, 0, 255, 0, 0, 0, 0]
    );
}

#[test]
fn an_empty_rect_writes_nothing_anywhere() {
    let mut doc = Document::new(4, 4).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.clear_history();
    let before = doc.clone();
    for empty in [
        rect(0, 0, 0, 1),
        rect(2, 2, 3, 0),
        rect(9, 9, 0, 0),
        rect(u32::MAX, u32::MAX, 0, 5),
    ] {
        assert_eq!(doc.write_rgba(a, 0, empty, &[], None), Ok(vec![]));
        assert_eq!(
            doc.write_rgba(a, 0, empty, &RED, None),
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
        doc.write_rgba(a, 1, rect(0, 0, 0, 0), &[], None),
        Err(DocumentError::FrameOutOfRange { frame: 1, count: 1 })
    );
}

#[test]
fn resize_checks_the_size_like_new() {
    let mut doc = Document::new(2, 2).unwrap();
    let max = u32::MAX;
    let too_large = Err(DocumentError::CanvasSize {
        width: max,
        height: max,
    });
    assert_eq!(Document::new(max, max).map(|_| ()), too_large);
    assert_eq!(doc.resize_canvas(max, max, 0, 0).map(|_| ()), too_large);
    assert_eq!((doc.width(), doc.height()), (2, 2));
}

#[test]
fn can_undo_and_can_redo_match_undo_and_redo() {
    let mut doc = Document::new(2, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();

    // Without history, an open step is dropped when it ends.
    doc.set_history_limit(0);
    doc.begin_step();
    doc.write_rgba(a, 0, rect(0, 0, 1, 1), &RED, None).unwrap();
    assert!(!doc.can_undo());
    assert_eq!(doc.undo(), Ok(vec![]));

    // An open step with changes clears redo when it ends.
    doc.set_history_limit(50);
    doc.set_opacity(a, 1).unwrap();
    doc.undo().unwrap();
    assert!(doc.can_redo());
    doc.begin_step();
    assert!(doc.can_redo());
    doc.set_opacity(a, 2).unwrap();
    assert!(!doc.can_redo());
    assert_eq!(doc.redo(), Ok(vec![]));
    assert!(doc.can_undo());
    assert!(!doc.undo().unwrap().is_empty());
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
            let id = doc.add_layer("l", place, PixelFormat::Rgba).unwrap();
            doc.write_rgba(id, 0, rect(0, 0, 4, 4), &bytes, None)
                .unwrap();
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
        let top = doc.add_layer("top", Place::Top, PixelFormat::Rgba).unwrap();
        let bytes: Vec<u8> = colors.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect();
        doc.write_rgba(top, 0, rect(0, 0, 4, 4), &bytes, None).unwrap();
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
        let layer = doc.add_layer("clear", place, PixelFormat::Rgba).unwrap();
        if zero_opacity {
            doc.write_rgba(layer, 0, rect(0, 0, 4, 4), &[255; 64], None).unwrap();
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
        let mut doc = start_document();
        doc.set_history_limit(usize::MAX);
        let start = doc.clone();

        let mut steps = 0;
        for op in &ops {
            if apply(&mut doc, op) {
                steps += 1;
            }
        }
        let end = doc.clone();

        let mut undone = 0;
        while !doc.undo().unwrap().is_empty() {
            undone += 1;
        }
        prop_assert!(undone <= steps);
        prop_assert_eq!(&doc, &start);
        while doc.can_redo() {
        doc.redo().unwrap();
    }
        prop_assert_eq!(&doc, &end);
    }

    #[test]
    fn changes_cover_every_pixel_that_looks_different(
        setup in prop::collection::vec(op(), 0..12),
        op in op(),
    ) {
        let mut doc = start_document();
        for op in &setup {
            apply(&mut doc, op);
        }
        let before = doc.clone();
        let mut changes = Vec::new();
        apply_with(&mut doc, &op, &mut changes);
        let broad = changes.iter().any(|c| {
            !matches!(c, Change::Pixels { .. } | Change::Cel { .. } | Change::ColorMode)
        });
        if broad {
            // Layer, frame, canvas and palette changes ask for a full redraw.
            return Ok(());
        }
        for frame in 0..doc.frame_count() {
            let old = before.composite(frame, full(&before)).unwrap();
            let new = doc.composite(frame, full(&doc)).unwrap();
            for y in 0..doc.height() {
                for x in 0..doc.width() {
                    if old.get(x, y) == new.get(x, y) {
                        continue;
                    }
                    let covered = changes.iter().any(|c| match *c {
                        Change::Pixels { frame: f, rect: r, .. } => {
                            f == frame && x >= r.x && y >= r.y && x - r.x < r.width && y - r.y < r.height
                        }
                        _ => false,
                    });
                    prop_assert!(covered, "pixel ({}, {}) of frame {} changed unreported", x, y, frame);
                }
            }
        }
        // Undo reports what the operation reported, apart from order, once per layer and
        // frame.
        if !changes.is_empty() {
            let undone = doc.undo().unwrap();
            prop_assert_eq!(merged(&undone), undone.len());
            prop_assert_eq!(sorted(undone), sorted(changes));
            prop_assert_eq!(&doc, &before);
        }
    }
}

/// Returns how many changes a list holds once rectangles of the same layer and frame are
/// joined and repeated changes dropped.
fn merged(changes: &[Change]) -> usize {
    let mut keys: Vec<String> = changes
        .iter()
        .map(|c| match *c {
            Change::Pixels { layer, frame, .. } => format!("pixels {layer} {frame}"),
            other => format!("{other:?}"),
        })
        .collect();
    keys.sort();
    keys.dedup();
    keys.len()
}

/// Sorts changes, with the rectangles of one layer and frame joined.
fn sorted(changes: Vec<Change>) -> Vec<String> {
    let mut rects: std::collections::BTreeMap<(LayerId, usize), Rect> = Default::default();
    let mut out: Vec<String> = Vec::new();
    for change in changes {
        match change {
            Change::Pixels {
                layer,
                frame,
                rect: r,
            } => {
                let joined = rects.entry((layer, frame)).or_insert(r);
                let right = (joined.x + joined.width).max(r.x + r.width);
                let bottom = (joined.y + joined.height).max(r.y + r.height);
                joined.x = joined.x.min(r.x);
                joined.y = joined.y.min(r.y);
                joined.width = right - joined.x;
                joined.height = bottom - joined.y;
            }
            other => out.push(format!("{other:?}")),
        }
    }
    out.extend(rects.iter().map(|(key, r)| format!("{key:?} {r:?}")));
    out.sort();
    out.dedup();
    out
}

/// A 4x3 indexed document with a 4-color palette, an RGBA layer with pixels and a group
/// with an indexed layer, and no history.
fn start_document() -> Document {
    let palette = Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 0, 0),
        Rgba8::new(0, 255, 0, 128),
        Rgba8::opaque(0, 0, 255),
    ])
    .unwrap();
    let mut doc = Document::with_palette(4, 3, palette, Some(0)).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(a, 0, rect(0, 0, 2, 2), &[7; 16], None)
        .unwrap();
    let g = doc.add_group("g", Place::Top).unwrap();
    let b = doc
        .add_layer("b", Place::Inside(g), PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(b, 0, rect(1, 1, 2, 1), &[1, 2], None)
        .unwrap();
    doc.clear_history();
    doc
}

/// One random operation. Numbers pick layers and frames modulo what exists.
#[derive(Debug, Clone)]
enum Op {
    AddLayer(usize, u8, bool),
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
    Write(usize, usize, Rect, u8),
    Merge(Vec<usize>),
    MergeDown(usize),
    Group(Vec<usize>),
    Resize(u32, u32, i32, i32),
    Flip(usize, usize, bool),
    Stroke(usize, Vec<(u32, u32)>),
    Link(usize, usize, usize),
    Unlink(usize, usize),
    Crop(usize, usize),
    RemoveCel(usize, usize),
    MoveCel(usize, usize, i32, i32),
    CelOpacity(usize, usize, u8),
    Blend(usize, usize),
    PaletteColor(u8, u8),
    Palette(usize),
    Transparent(Option<u8>),
    ColorMode(bool),
}

fn op() -> impl Strategy<Value = Op> {
    let i = || 0usize..16;
    let area = (0u32..5, 0u32..4, 0u32..4, 0u32..3).prop_map(|(x, y, w, h)| rect(x, y, w, h));
    prop_oneof![
        (i(), 0u8..4, any::<bool>()).prop_map(|(a, p, f)| Op::AddLayer(a, p, f)),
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
        (i(), i(), area.clone(), any::<u8>()).prop_map(|(a, f, r, v)| Op::Write(a, f, r, v)),
        prop::collection::vec(i(), 0..4).prop_map(Op::Merge),
        i().prop_map(Op::MergeDown),
        prop::collection::vec(i(), 0..4).prop_map(Op::Group),
        (1u32..6, 1u32..6, -3i32..3, -3i32..3).prop_map(|(w, h, x, y)| Op::Resize(w, h, x, y)),
        (i(), i(), any::<bool>()).prop_map(|(a, f, h)| Op::Flip(a, f, h)),
        (i(), prop::collection::vec((0u32..4, 0u32..3), 1..5)).prop_map(|(a, p)| Op::Stroke(a, p)),
        (i(), i(), area, any::<u8>()).prop_map(|(a, f, r, v)| Op::Write(a, f, r, v)),
        (i(), i(), i()).prop_map(|(a, f, t)| Op::Link(a, f, t)),
        (i(), i()).prop_map(|(a, f)| Op::Unlink(a, f)),
        (i(), i()).prop_map(|(a, f)| Op::Crop(a, f)),
        (i(), i()).prop_map(|(a, f)| Op::RemoveCel(a, f)),
        (i(), i(), -5i32..5, -4i32..4).prop_map(|(a, f, x, y)| Op::MoveCel(a, f, x, y)),
        (i(), i(), any::<u8>()).prop_map(|(a, f, o)| Op::CelOpacity(a, f, o)),
        (i(), 0..BlendMode::ALL.len()).prop_map(|(a, m)| Op::Blend(a, m)),
        (0u8..5, any::<u8>()).prop_map(|(i, v)| Op::PaletteColor(i, v)),
        (1usize..6).prop_map(Op::Palette),
        prop::option::of(0u8..6).prop_map(Op::Transparent),
        any::<bool>().prop_map(Op::ColorMode),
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
    apply_with(doc, op, &mut Vec::new())
}

/// Pixels of one value for a layer, in its format.
fn pixels_for(doc: &Document, layer: LayerId, pixels: u32, value: u8) -> Vec<u8> {
    match doc.layer(layer).and_then(|l| l.format()) {
        Some(PixelFormat::Indexed) => vec![value % 5; pixels as usize],
        _ => [value, 0, 255 - value, value].repeat(pixels as usize),
    }
}

/// Applies an operation, collects what changed and returns whether it succeeded.
fn apply_with(doc: &mut Document, op: &Op, changes: &mut Vec<Change>) -> bool {
    let layers = all_layers(doc);
    let pick = |i: usize| layers.get(i % layers.len().max(1)).copied();
    let missing = LayerId::new(u32::MAX);
    let frame = |f: usize| f % (doc.frame_count() + 1);
    let mut keep = |result: Result<Vec<Change>, DocumentError>| match result {
        Ok(list) => {
            changes.extend(list);
            true
        }
        Err(_) => false,
    };
    let write = |doc: &mut Document, layer: LayerId, frame: usize, r: Rect, value: u8| {
        let bytes = pixels_for(doc, layer, r.width * r.height, value);
        match doc.layer(layer).and_then(|l| l.format()) {
            Some(PixelFormat::Indexed) => doc.write_indexed(layer, frame, r, &bytes, None),
            _ => doc.write_rgba(layer, frame, r, &bytes, None),
        }
    };
    match op {
        Op::AddLayer(a, p, indexed) => {
            let format = if *indexed {
                PixelFormat::Indexed
            } else {
                PixelFormat::Rgba
            };
            let added = doc.add_layer("n", place(&layers, *a, *p), format).is_ok();
            if added {
                changes.push(Change::Layers);
            }
            added
        }
        Op::AddGroup(a, p) => {
            let added = doc.add_group("n", place(&layers, *a, *p)).is_ok();
            if added {
                changes.push(Change::Layers);
            }
            added
        }
        Op::Remove(a) => keep(doc.remove_layer(pick(*a).unwrap_or(missing))),
        Op::Move(a, b, p) => {
            keep(doc.move_layer(pick(*a).unwrap_or(missing), place(&layers, *b, *p)))
        }
        Op::Rename(a) => keep(doc.rename_layer(pick(*a).unwrap_or(missing), "r")),
        Op::Visible(a, v) => keep(doc.set_visible(pick(*a).unwrap_or(missing), *v)),
        Op::Locked(a, v) => keep(doc.set_locked(pick(*a).unwrap_or(missing), *v)),
        Op::Opacity(a, v) => keep(doc.set_opacity(pick(*a).unwrap_or(missing), *v)),
        Op::AddFrame(f) => keep(doc.add_frame(frame(*f))),
        Op::RemoveFrame(f) => keep(doc.remove_frame(frame(*f))),
        Op::MoveFrame(f, t) => keep(doc.move_frame(frame(*f), frame(*t))),
        Op::Duration(f, d) => keep(doc.set_frame_duration(frame(*f), *d)),
        Op::Write(a, f, r, v) => {
            let f = frame(*f);
            keep(write(doc, pick(*a).unwrap_or(missing), f, *r, *v))
        }
        Op::Merge(ids) => {
            let ids: Vec<_> = ids.iter().filter_map(|&i| pick(i)).collect();
            keep(doc.merge_layers(&ids))
        }
        Op::MergeDown(a) => keep(doc.merge_down(pick(*a).unwrap_or(missing))),
        Op::Group(ids) => {
            let ids: Vec<_> = ids.iter().filter_map(|&i| pick(i)).collect();
            let grouped = doc.group_layers(&ids, "g").is_ok();
            if grouped {
                changes.push(Change::Layers);
            }
            grouped
        }
        Op::Resize(w, h, x, y) => keep(doc.resize_canvas(*w, *h, *x, *y)),
        Op::Flip(a, f, h) => {
            let flip = if *h { Flip::Horizontal } else { Flip::Vertical };
            let f = frame(*f);
            keep(doc.flip_layer(pick(*a).unwrap_or(missing), f, flip))
        }
        Op::Stroke(a, points) => {
            let layer = pick(*a).unwrap_or(missing);
            doc.begin_step();
            let mut any = false;
            for &(x, y) in points {
                any |= keep(write(doc, layer, 0, rect(x, y, 1, 1), 3));
            }
            doc.end_step();
            any
        }
        Op::Link(a, f, t) => {
            let (f, t) = (frame(*f), frame(*t));
            keep(doc.link_cel(pick(*a).unwrap_or(missing), f, t))
        }
        Op::Unlink(a, f) => {
            let f = frame(*f);
            keep(doc.unlink_cel(pick(*a).unwrap_or(missing), f))
        }
        Op::Crop(a, f) => {
            let f = frame(*f);
            keep(doc.crop_cel(pick(*a).unwrap_or(missing), f))
        }
        Op::RemoveCel(a, f) => {
            let f = frame(*f);
            keep(doc.remove_cel(pick(*a).unwrap_or(missing), f))
        }
        Op::MoveCel(a, f, x, y) => {
            let f = frame(*f);
            keep(doc.set_cel_position(pick(*a).unwrap_or(missing), f, *x, *y))
        }
        Op::CelOpacity(a, f, o) => {
            let f = frame(*f);
            keep(doc.set_cel_opacity(pick(*a).unwrap_or(missing), f, *o))
        }
        Op::Blend(a, m) => {
            keep(doc.set_blend_mode(pick(*a).unwrap_or(missing), BlendMode::ALL[*m]))
        }
        Op::PaletteColor(i, v) => keep(doc.set_palette_color(*i, Rgba8::new(*v, 9, 255 - *v, *v))),
        Op::Palette(len) => {
            let colors = (0..*len)
                .map(|i| Rgba8::opaque(i as u8 * 40, 0, 0))
                .collect();
            keep(doc.set_palette(Palette::new(colors).unwrap()))
        }
        Op::Transparent(index) => keep(doc.set_transparent_index(*index)),
        Op::ColorMode(indexed) => {
            let format = if *indexed {
                PixelFormat::Indexed
            } else {
                PixelFormat::Rgba
            };
            keep(Ok(doc.set_color_mode(format)))
        }
    }
}
