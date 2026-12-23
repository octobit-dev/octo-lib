//! Tests of the document palette, indexed layers, cels with their own position and size,
//! cel opacity and linked cels.

use octobit_core::{
    BufferError, Change, Document, DocumentError, Flip, LayerId, Palette, PixelFormat, Place, Rect,
    Rgba8,
};
use proptest::prelude::*;

const RED: Rgba8 = Rgba8::opaque(255, 0, 0);
const GREEN: Rgba8 = Rgba8::opaque(0, 255, 0);
const BLUE: Rgba8 = Rgba8::opaque(0, 0, 255);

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

fn pixel(doc: &Document, frame: usize, x: u32, y: u32) -> Rgba8 {
    doc.composite(frame, rect(x, y, 1, 1))
        .unwrap()
        .get(0, 0)
        .unwrap()
}

/// Transparent, red, green and blue.
fn palette() -> Palette {
    Palette::new(vec![Rgba8::TRANSPARENT, RED, GREEN, BLUE]).unwrap()
}

/// A document with the 4-color palette and one indexed layer.
fn indexed(width: u32, height: u32) -> (Document, LayerId) {
    let mut doc = Document::with_palette(width, height, palette(), Some(0)).unwrap();
    let layer = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.clear_history();
    (doc, layer)
}

/// Returns the position and size of a cel.
fn bounds(doc: &Document, layer: LayerId, frame: usize) -> Option<(i32, i32, u32, u32)> {
    let cel = doc.layer(layer)?.cel(frame)?;
    Some((cel.x(), cel.y(), cel.width(), cel.height()))
}

fn undo_all(doc: &mut Document) {
    while doc.can_undo() {
        doc.undo().unwrap();
    }
}

#[test]
fn new_documents_are_indexed_with_a_transparent_index() {
    let doc = Document::new(2, 2).unwrap();
    assert_eq!(doc.color_mode(), PixelFormat::Indexed);
    assert_eq!(doc.palette().colors(), &[Rgba8::TRANSPARENT]);
    assert_eq!(doc.transparent_index(), Some(0));

    // The transparent index is given, and must be a color of the palette.
    let palette = Palette::new(vec![RED, Rgba8::new(9, 9, 9, 0), Rgba8::TRANSPARENT]).unwrap();
    let doc = Document::with_palette(2, 2, palette.clone(), Some(2)).unwrap();
    assert_eq!(doc.transparent_index(), Some(2));
    let opaque = Palette::new(vec![RED]).unwrap();
    let doc = Document::with_palette(2, 2, opaque.clone(), None).unwrap();
    assert_eq!(doc.transparent_index(), None);
    assert_eq!(
        Document::with_palette(2, 2, palette, Some(3)),
        Err(DocumentError::IndexOutOfPalette {
            index: 3,
            colors: 3
        })
    );

    // A palette without a transparent color, as most Lospec palettes are, can still have a
    // transparent index, so a second dot grows the cel.
    let mut doc = Document::with_palette(4, 1, opaque, Some(0)).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[0], None)
        .unwrap();
    doc.write_indexed(ink, 0, rect(3, 0, 1, 1), &[0], None)
        .unwrap();
    assert_eq!(bounds(&doc, ink, 0), None);
}

#[test]
fn canvas_limits_follow_the_octo_format() {
    for (width, height) in [
        (0, 1),
        (1, 0),
        (65536, 1),
        (1, 65536),
        (8193, 8192),
        (u32::MAX, 1),
    ] {
        assert_eq!(
            Document::new(width, height),
            Err(DocumentError::CanvasSize { width, height })
        );
    }
    assert!(Document::new(65535, 1).is_ok());
    assert!(Document::new(1, 65535).is_ok());
    assert!(Document::new(8192, 8192).is_ok());
    let mut doc = Document::new(4, 4).unwrap();
    assert_eq!(
        doc.resize_canvas(65536, 1, 0, 0),
        Err(DocumentError::CanvasSize {
            width: 65536,
            height: 1
        })
    );
    assert_eq!(
        doc.resize_canvas(0, 4, 0, 0),
        Err(DocumentError::CanvasSize {
            width: 0,
            height: 4
        })
    );
    assert_eq!(doc.width(), 4);
}

#[test]
fn indexed_pixels_show_palette_colors_and_follow_palette_changes() {
    let (mut doc, ink) = indexed(3, 1);
    doc.write_indexed(ink, 0, rect(0, 0, 3, 1), &[1, 2, 0], None)
        .unwrap();
    assert_eq!(
        doc.composite(0, full(&doc)).unwrap().as_bytes(),
        &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0]
    );
    // The transparent index lies at the edge, so the cel covers two pixels.
    assert_eq!(bounds(&doc, ink, 0), Some((0, 0, 2, 1)));

    let purple = Rgba8::new(128, 0, 128, 200);
    assert_eq!(doc.set_palette_color(2, purple), Ok(vec![Change::Palette]));
    assert_eq!(pixel(&doc, 0, 1, 0), purple);
    assert_eq!(doc.palette().get(2), Some(purple));
    assert_eq!(doc.set_palette_color(2, purple), Ok(vec![]));
    assert_eq!(
        doc.set_palette_color(4, purple),
        Err(DocumentError::IndexOutOfPalette {
            index: 4,
            colors: 4
        })
    );
    assert_eq!(doc.undo(), Ok(vec![Change::Palette]));
    assert_eq!(pixel(&doc, 0, 1, 0), GREEN);

    // The color at the transparent index never shows.
    doc.set_palette_color(0, BLUE).unwrap();
    assert_eq!(pixel(&doc, 0, 2, 0), Rgba8::TRANSPARENT);
}

#[test]
fn indexed_writes_check_indices_and_format() {
    let (mut doc, ink) = indexed(4, 1);
    assert_eq!(
        doc.write_indexed(ink, 0, rect(0, 0, 4, 1), &[1, 9, 4, 200], None),
        Err(DocumentError::IndexOutOfPalette {
            index: 4,
            colors: 4
        })
    );
    assert_eq!(
        doc.write_rgba(ink, 0, rect(0, 0, 1, 1), &[1, 2, 3, 4], None),
        Err(DocumentError::FormatMismatch {
            layer: ink,
            format: PixelFormat::Indexed
        })
    );
    assert_eq!(
        doc.write_indexed(ink, 0, rect(0, 0, 2, 1), &[1], None),
        Err(DocumentError::Buffer(BufferError::LengthMismatch {
            expected: 2,
            actual: 1
        }))
    );
    assert!(!doc.can_undo());

    // A transparent index past the end of the palette is still valid in pixels.
    doc.set_transparent_index(Some(200)).unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 3, 1), &[0, 3, 200], None)
        .unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((0, 0, 2, 1)));
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::TRANSPARENT);
}

#[test]
fn replacing_the_palette_keeps_indices_and_refuses_missing_ones() {
    let (mut doc, ink) = indexed(3, 1);
    doc.write_indexed(ink, 0, rect(0, 0, 3, 1), &[3, 1, 0], None)
        .unwrap();
    let short = Palette::new(vec![Rgba8::TRANSPARENT, BLUE]).unwrap();
    assert_eq!(
        doc.set_palette(short),
        Err(DocumentError::IndexOutOfPalette {
            index: 3,
            colors: 2
        })
    );
    assert_eq!(doc.palette(), &palette());

    // Index 2 is unused, so a palette of 4 colors without green fits.
    let swapped = Palette::new(vec![Rgba8::TRANSPARENT, GREEN, RED, RED]).unwrap();
    assert_eq!(doc.set_palette(swapped.clone()), Ok(vec![Change::Palette]));
    assert_eq!(pixel(&doc, 0, 0, 0), RED);
    assert_eq!(pixel(&doc, 0, 1, 0), GREEN);
    assert_eq!(doc.set_palette(swapped), Ok(vec![]));

    // Unused indices may go.
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    let two = Palette::new(vec![Rgba8::TRANSPARENT, BLUE]).unwrap();
    assert!(doc.set_palette(two).is_ok());
    assert_eq!(pixel(&doc, 0, 0, 0), BLUE);
    undo_all(&mut doc);
    assert_eq!(doc.palette(), &palette());
}

#[test]
fn the_transparent_index_can_move_or_go() {
    let (mut doc, ink) = indexed(3, 1);
    doc.write_indexed(ink, 0, rect(0, 0, 3, 1), &[1, 0, 2], None)
        .unwrap();
    assert_eq!(pixel(&doc, 0, 1, 0), Rgba8::TRANSPARENT);

    // Index 1 becomes transparent and index 0 shows its palette color.
    doc.set_palette_color(0, BLUE).unwrap();
    assert_eq!(
        doc.set_transparent_index(Some(1)),
        Ok(vec![Change::Palette])
    );
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::TRANSPARENT);
    assert_eq!(pixel(&doc, 0, 1, 0), BLUE);
    assert_eq!(doc.set_transparent_index(None), Ok(vec![Change::Palette]));
    assert_eq!(pixel(&doc, 0, 0, 0), RED);
    assert_eq!(doc.set_transparent_index(None), Ok(vec![]));

    // Pixels with a transparent index outside the palette need it to stay.
    doc.set_transparent_index(Some(9)).unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[9], None)
        .unwrap();
    assert_eq!(
        doc.set_transparent_index(Some(2)),
        Err(DocumentError::IndexOutOfPalette {
            index: 9,
            colors: 4
        })
    );
    assert_eq!(doc.transparent_index(), Some(9));
    undo_all(&mut doc);
    assert_eq!(doc.transparent_index(), Some(0));
}

#[test]
fn the_color_mode_only_sets_a_default() {
    let (mut doc, ink) = indexed(1, 1);
    assert_eq!(
        doc.set_color_mode(PixelFormat::Rgba),
        vec![Change::ColorMode]
    );
    assert_eq!(doc.color_mode(), PixelFormat::Rgba);
    assert_eq!(doc.set_color_mode(PixelFormat::Rgba), vec![]);
    assert_eq!(doc.layer(ink).unwrap().format(), Some(PixelFormat::Indexed));
    doc.undo().unwrap();
    assert_eq!(doc.color_mode(), PixelFormat::Indexed);
}

#[test]
fn a_write_creates_a_cel_around_its_visible_pixels() {
    let (mut doc, ink) = indexed(8, 8);
    // Only transparent pixels: no cel and no step.
    assert_eq!(
        doc.write_indexed(ink, 0, rect(0, 0, 3, 3), &[0; 9], None),
        Ok(vec![])
    );
    assert!(doc.layer(ink).unwrap().cel(0).is_none());
    assert!(!doc.can_undo());

    let changes = doc
        .write_indexed(ink, 0, rect(2, 3, 3, 3), &[0, 0, 0, 0, 2, 0, 0, 0, 0], None)
        .unwrap();
    assert_eq!(
        changes,
        vec![
            Change::Cel {
                layer: ink,
                frame: 0
            },
            Change::Pixels {
                layer: ink,
                frame: 0,
                rect: rect(3, 4, 1, 1)
            }
        ]
    );
    let cel = doc.layer(ink).unwrap().cel(0).unwrap();
    assert_eq!((cel.x(), cel.y(), cel.width(), cel.height()), (3, 4, 1, 1));
    assert_eq!(cel.image().bytes(), &[2]);
    assert_eq!(cel.image().format(), PixelFormat::Indexed);
    assert_eq!(cel.opacity(), 255);
    doc.undo().unwrap();
    assert!(doc.layer(ink).unwrap().cel(0).is_none());
}

#[test]
fn writing_outside_a_cel_grows_it() {
    let mut doc = Document::new(6, 6).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(a, 0, rect(3, 3, 1, 1), &[1, 2, 3, 255], None)
        .unwrap();
    let before = doc.clone();

    // Up and to the left: the cel moves and keeps its pixels.
    let changes = doc
        .write_rgba(a, 0, rect(1, 2, 1, 1), &[4, 5, 6, 255], None)
        .unwrap();
    assert_eq!(
        changes,
        vec![
            Change::Cel { layer: a, frame: 0 },
            Change::Pixels {
                layer: a,
                frame: 0,
                rect: rect(1, 2, 1, 1)
            }
        ]
    );
    assert_eq!(bounds(&doc, a, 0), Some((1, 2, 3, 2)));
    assert_eq!(
        doc.layer(a).unwrap().cel(0).unwrap().image().bytes(),
        &[
            4, 5, 6, 255, 0, 0, 0, 0, 0, 0, 0, 0, //
            0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 255
        ]
    );
    assert_eq!(pixel(&doc, 0, 3, 3), Rgba8::new(1, 2, 3, 255));

    // Erasing outside the cel changes nothing.
    assert_eq!(
        doc.write_rgba(a, 0, rect(5, 5, 1, 1), &[9, 9, 9, 0], None),
        Ok(vec![])
    );
    // A partly visible write grows the cel only as far as its visible pixels.
    doc.write_rgba(a, 0, rect(3, 3, 2, 1), &[7, 7, 7, 255, 0, 0, 0, 0], None)
        .unwrap();
    assert_eq!(bounds(&doc, a, 0), Some((1, 2, 3, 2)));
    // Pixels with alpha 0 are stored as zeros.
    doc.write_rgba(a, 0, rect(1, 2, 1, 1), &[9, 9, 9, 0], None)
        .unwrap();
    assert_eq!(
        &doc.layer(a).unwrap().cel(0).unwrap().image().bytes()[..4],
        &[0, 0, 0, 0]
    );

    doc.undo().unwrap();
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_eq!(doc, before);
}

#[test]
fn growing_an_indexed_cel_without_a_transparent_index() {
    let opaque = Palette::new(vec![RED, GREEN]).unwrap();
    let mut doc = Document::with_palette(4, 4, opaque, None).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    // Every index is a color, so the cel covers the whole write.
    doc.write_indexed(ink, 0, rect(0, 0, 2, 1), &[0, 1], None)
        .unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((0, 0, 2, 1)));
    // A row below covers the grown cel exactly.
    doc.write_indexed(ink, 0, rect(0, 1, 2, 1), &[1, 1], None)
        .unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((0, 0, 2, 2)));
    // A pixel to the lower right would leave pixels without a color.
    let before = doc.clone();
    assert_eq!(
        doc.write_indexed(ink, 0, rect(3, 3, 1, 1), &[0], None),
        Err(DocumentError::NoTransparentIndex)
    );
    assert_eq!(doc, before);
    // Cropping finds no empty pixels.
    assert_eq!(doc.crop_cel(ink, 0), Ok(vec![]));
}

#[test]
fn crop_cel_drops_empty_borders() {
    let (mut doc, ink) = indexed(6, 6);
    doc.write_indexed(ink, 0, rect(1, 1, 4, 4), &[1; 16], None)
        .unwrap();
    doc.write_indexed(ink, 0, rect(1, 1, 4, 1), &[0; 4], None)
        .unwrap();
    doc.write_indexed(ink, 0, rect(1, 1, 1, 4), &[0; 4], None)
        .unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((1, 1, 4, 4)));
    let composite = doc.composite(0, full(&doc)).unwrap();

    assert_eq!(
        doc.crop_cel(ink, 0),
        Ok(vec![Change::Cel {
            layer: ink,
            frame: 0
        }])
    );
    assert_eq!(bounds(&doc, ink, 0), Some((2, 2, 3, 3)));
    assert_eq!(doc.composite(0, full(&doc)).unwrap(), composite);
    assert_eq!(doc.crop_cel(ink, 0), Ok(vec![]));
    doc.undo().unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((1, 1, 4, 4)));

    // An image with no visible pixels goes, with every cel that shows it.
    doc.add_frame(1).unwrap();
    doc.link_cel(ink, 0, 1).unwrap();
    doc.write_indexed(ink, 0, rect(1, 1, 4, 4), &[0; 16], None)
        .unwrap();
    let changes = doc.crop_cel(ink, 1).unwrap();
    assert!(changes.contains(&Change::Cel {
        layer: ink,
        frame: 0
    }));
    assert!(doc.layer(ink).unwrap().cel(0).is_none());
    assert!(doc.layer(ink).unwrap().cel(1).is_none());
    assert_eq!(doc.crop_cel(ink, 1), Ok(vec![]));
}

#[test]
fn cels_move_off_the_canvas_and_keep_their_pixels() {
    let (mut doc, ink) = indexed(4, 4);
    doc.write_indexed(ink, 0, rect(1, 1, 2, 2), &[1, 2, 3, 1], None)
        .unwrap();
    let composite = doc.composite(0, full(&doc)).unwrap();

    let changes = doc.set_cel_position(ink, 0, -1, 2).unwrap();
    assert_eq!(
        changes,
        vec![
            Change::Cel {
                layer: ink,
                frame: 0
            },
            // The old and the new place, clipped to the canvas.
            Change::Pixels {
                layer: ink,
                frame: 0,
                rect: rect(0, 1, 3, 3)
            }
        ]
    );
    assert_eq!(pixel(&doc, 0, 0, 2), GREEN);
    assert_eq!(pixel(&doc, 0, 0, 3), RED);

    // Fully off the canvas nothing shows and nothing needs a redraw. The image must end
    // within i32 coordinates.
    let (_, _, width, height) = bounds(&doc, ink, 0).unwrap();
    let (far_x, far_y) = (i32::MAX - width as i32 + 1, i32::MAX - height as i32 + 1);
    doc.set_cel_position(ink, 0, i32::MIN, far_y).unwrap();
    assert_eq!(
        doc.set_cel_position(ink, 0, i32::MIN, far_y + 1),
        Err(DocumentError::PositionOutOfRange)
    );
    assert_eq!(
        doc.set_cel_position(ink, 0, far_x, i32::MIN),
        Ok(vec![Change::Cel {
            layer: ink,
            frame: 0
        }])
    );
    assert_eq!(doc.composite(0, full(&doc)).unwrap().as_bytes(), &[0; 64]);
    assert_eq!(doc.set_cel_position(ink, 0, far_x, i32::MIN), Ok(vec![]));

    doc.set_cel_position(ink, 0, 1, 1).unwrap();
    assert_eq!(doc.composite(0, full(&doc)).unwrap(), composite);
    // A write next to an off-canvas cel grows it across the canvas edge.
    doc.set_cel_position(ink, 0, -2, 0).unwrap();
    doc.write_indexed(ink, 0, rect(3, 0, 1, 1), &[3], None)
        .unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((-2, 0, 6, 2)));
}

#[test]
fn cel_opacity_multiplies_layer_opacity() {
    let (mut doc, ink) = indexed(1, 1);
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    assert_eq!(
        doc.set_cel_opacity(ink, 0, 128),
        Ok(vec![
            Change::Cel {
                layer: ink,
                frame: 0
            },
            Change::Pixels {
                layer: ink,
                frame: 0,
                rect: rect(0, 0, 1, 1)
            }
        ])
    );
    assert_eq!(doc.layer(ink).unwrap().cel(0).unwrap().opacity(), 128);
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::new(255, 0, 0, 128));
    doc.set_opacity(ink, 128).unwrap();
    // 128 * 128 / 255 = 64.25
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::new(255, 0, 0, 64));
    doc.set_cel_opacity(ink, 0, 0).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), Rgba8::TRANSPARENT);
    assert_eq!(doc.set_cel_opacity(ink, 0, 0), Ok(vec![]));
}

#[test]
fn linked_cels_share_one_image() {
    let (mut doc, ink) = indexed(4, 2);
    doc.add_frame(1).unwrap();
    doc.add_frame(2).unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 2, 1), &[1, 2], None)
        .unwrap();
    let before = doc.clone();

    assert_eq!(
        doc.link_cel(ink, 0, 2),
        Ok(vec![
            Change::Cel {
                layer: ink,
                frame: 2
            },
            Change::Pixels {
                layer: ink,
                frame: 2,
                rect: rect(0, 0, 2, 1)
            }
        ])
    );
    let layer = doc.layer(ink).unwrap();
    assert_eq!(
        layer.cel(0).unwrap().image_id(),
        layer.cel(2).unwrap().image_id()
    );
    assert!(layer.cel(1).is_none());

    // Linked cels may sit at different positions. A write through one shows in both.
    doc.set_cel_position(ink, 2, 2, 1).unwrap();
    let changes = doc
        .write_indexed(ink, 2, rect(3, 1, 1, 1), &[3], None)
        .unwrap();
    assert_eq!(
        changes,
        vec![
            Change::Pixels {
                layer: ink,
                frame: 0,
                rect: rect(1, 0, 1, 1)
            },
            Change::Pixels {
                layer: ink,
                frame: 2,
                rect: rect(3, 1, 1, 1)
            }
        ]
    );
    assert_eq!(pixel(&doc, 0, 1, 0), BLUE);

    // Growing a linked image moves every cel that shows it.
    let changes = doc
        .write_indexed(ink, 0, rect(0, 1, 1, 1), &[1], None)
        .unwrap();
    assert!(changes.contains(&Change::Cel {
        layer: ink,
        frame: 2
    }));
    assert_eq!(bounds(&doc, ink, 0), Some((0, 0, 2, 2)));
    assert_eq!(bounds(&doc, ink, 2), Some((2, 1, 2, 2)));
    assert_eq!(pixel(&doc, 2, 2, 1), RED);

    // Unlinking copies the image.
    doc.unlink_cel(ink, 2).unwrap();
    doc.write_indexed(ink, 2, rect(2, 1, 1, 1), &[3], None)
        .unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), RED);
    assert_eq!(pixel(&doc, 2, 2, 1), BLUE);
    assert_eq!(doc.unlink_cel(ink, 2), Ok(vec![]));
    let layer = doc.layer(ink).unwrap();
    assert_ne!(
        layer.cel(0).unwrap().image_id(),
        layer.cel(2).unwrap().image_id()
    );

    undo_all(&mut doc);
    while doc.can_redo() {
        doc.redo().unwrap();
    }
    let end = doc.clone();
    undo_all(&mut doc);
    assert_eq!(doc.frame_count(), 1);
    while doc.can_redo() {
        doc.redo().unwrap();
    }
    assert_eq!(doc, end);
    for _ in 0..6 {
        doc.undo().unwrap();
    }
    assert_eq!(doc, before);
}

#[test]
fn linking_replaces_the_target_cel_and_keeps_shared_images() {
    let (mut doc, ink) = indexed(2, 1);
    doc.add_frame(1).unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    doc.write_indexed(ink, 1, rect(1, 0, 1, 1), &[2], None)
        .unwrap();
    doc.link_cel(ink, 0, 1).unwrap();
    assert_eq!(pixel(&doc, 1, 0, 0), RED);
    assert_eq!(pixel(&doc, 1, 1, 0), Rgba8::TRANSPARENT);
    assert_eq!(doc.link_cel(ink, 0, 1), Ok(vec![]));
    assert_eq!(doc.link_cel(ink, 1, 1), Ok(vec![]));

    // Removing a frame keeps the image the other frame shows.
    doc.remove_frame(0).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), RED);
    doc.undo().unwrap();
    // Removing a cel keeps the image too.
    doc.remove_cel(ink, 1).unwrap();
    assert_eq!(pixel(&doc, 0, 0, 0), RED);
    assert_eq!(doc.remove_cel(ink, 1), Ok(vec![]));
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_eq!(pixel(&doc, 1, 1, 0), GREEN);
}

#[test]
fn cel_operations_check_their_target() {
    let (mut doc, ink) = indexed(2, 2);
    let group = doc.add_group("g", Place::Top).unwrap();
    let missing = LayerId::new(99);
    let no_cel = Err(DocumentError::NoCel {
        layer: ink,
        frame: 0,
    });
    assert_eq!(doc.set_cel_position(ink, 0, 1, 1), no_cel);
    assert_eq!(doc.set_cel_opacity(ink, 0, 1), no_cel);
    assert_eq!(doc.link_cel(ink, 0, 0), no_cel);
    assert_eq!(doc.unlink_cel(ink, 0), no_cel);
    assert_eq!(doc.crop_cel(ink, 0), Ok(vec![]));
    assert_eq!(doc.remove_cel(ink, 0), Ok(vec![]));
    assert_eq!(
        doc.link_cel(ink, 0, 1),
        Err(DocumentError::FrameOutOfRange { frame: 1, count: 1 })
    );
    assert_eq!(
        doc.crop_cel(group, 0),
        Err(DocumentError::NotPixelLayer(group))
    );
    assert_eq!(
        doc.remove_cel(missing, 0),
        Err(DocumentError::UnknownLayer(missing))
    );

    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    doc.set_locked(ink, true).unwrap();
    let locked = Err(DocumentError::Locked(ink));
    assert_eq!(doc.set_cel_position(ink, 0, 1, 1), locked);
    assert_eq!(doc.set_cel_opacity(ink, 0, 1), locked);
    assert_eq!(doc.remove_cel(ink, 0), locked);
    assert_eq!(doc.crop_cel(ink, 0), locked);
    assert_eq!(doc.unlink_cel(ink, 0), locked);
    assert_eq!(doc.flip_layer(ink, 0, Flip::Horizontal), locked);
    assert_eq!(
        doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None),
        locked
    );
}

#[test]
fn flips_move_positions_that_must_fit_in_i32() {
    let (mut doc, ink) = indexed(4, 1);
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    doc.set_cel_position(ink, 0, i32::MIN, 0).unwrap();
    // The mirrored position is 4 - (i32::MIN + 1), beyond i32::MAX.
    assert_eq!(
        doc.flip_layer(ink, 0, Flip::Horizontal),
        Err(DocumentError::PositionOutOfRange)
    );
    doc.set_cel_position(ink, 0, i32::MAX - 1, 0).unwrap();
    doc.flip_layer(ink, 0, Flip::Horizontal).unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((4 - i32::MAX, 0, 1, 1)));
}

#[test]
fn a_cel_too_large_for_memory_is_an_error() {
    let (mut doc, ink) = indexed(2, 2);
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    doc.set_cel_position(ink, 0, i32::MIN, i32::MIN).unwrap();
    let before = doc.clone();
    // Taking in (1, 1) needs (2^31 + 2)^2 pixels, more than any memory holds.
    assert!(matches!(
        doc.write_indexed(ink, 0, rect(1, 1, 1, 1), &[2], None),
        Err(DocumentError::Buffer(BufferError::TooLarge { .. }))
    ));
    assert_eq!(doc, before);
    assert_eq!(doc.undo().map(|c| c.len()), Ok(2));
}

#[test]
fn pixel_layers_clip_their_children_to_their_cel() {
    let (mut doc, base) = indexed(3, 1);
    doc.write_indexed(base, 0, rect(1, 0, 1, 1), &[3], None)
        .unwrap();
    let child = doc
        .add_layer("child", Place::Inside(base), PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(
        child,
        0,
        rect(0, 0, 3, 1),
        &[255, 0, 0, 255].repeat(3),
        None,
    )
    .unwrap();
    assert_eq!(
        doc.composite(0, full(&doc)).unwrap().as_bytes(),
        &[0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0]
    );
    // Without a cel the base clips its children away.
    doc.remove_cel(base, 0).unwrap();
    assert_eq!(doc.composite(0, full(&doc)).unwrap().as_bytes(), &[0; 12]);
}

#[test]
fn merging_into_an_indexed_layer_copies_indices() {
    let (mut doc, bottom) = indexed(3, 1);
    let top = doc
        .add_layer("top", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(bottom, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    doc.write_indexed(top, 0, rect(1, 0, 2, 1), &[0, 2], None)
        .unwrap();
    let composite = doc.composite(0, full(&doc)).unwrap();
    let before = doc.clone();

    doc.merge_down(top).unwrap();
    assert_eq!(doc.roots(), &[bottom]);
    let cel = doc.layer(bottom).unwrap().cel(0).unwrap();
    assert_eq!((cel.x(), cel.width()), (0, 3));
    assert_eq!(cel.image().bytes(), &[1, 0, 2]);
    assert_eq!(doc.composite(0, full(&doc)).unwrap(), composite);
    doc.undo().unwrap();
    assert_eq!(doc, before);

    // Partial opacity and RGBA layers would need blended colors.
    doc.set_opacity(top, 200).unwrap();
    assert_eq!(doc.merge_down(top), Err(DocumentError::IndexedBlend(top)));
    doc.set_opacity(top, 255).unwrap();
    doc.set_cel_opacity(bottom, 0, 200).unwrap();
    assert_eq!(
        doc.merge_down(top),
        Err(DocumentError::IndexedBlend(bottom))
    );
    doc.set_cel_opacity(bottom, 0, 255).unwrap();
    let rgba = doc
        .add_layer("rgba", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(rgba, 0, rect(0, 0, 1, 1), &[1, 2, 3, 4], None)
        .unwrap();
    assert_eq!(
        doc.merge_layers(&[rgba, bottom]),
        Err(DocumentError::IndexedBlend(rgba))
    );
    // Hidden layers are skipped, so they need no check.
    doc.set_visible(rgba, false).unwrap();
    assert!(doc.merge_layers(&[rgba, bottom]).is_ok());
}

#[test]
fn merging_without_a_transparent_index_needs_full_coverage() {
    let opaque = Palette::new(vec![RED, GREEN]).unwrap();
    let mut doc = Document::with_palette(3, 3, opaque, None).unwrap();
    let bottom = doc
        .add_layer("bottom", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let top = doc
        .add_layer("top", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(bottom, 0, rect(0, 0, 1, 1), &[0], None)
        .unwrap();
    doc.write_indexed(top, 0, rect(2, 2, 1, 1), &[1], None)
        .unwrap();
    assert_eq!(doc.merge_down(top), Err(DocumentError::NoTransparentIndex));
    doc.set_cel_position(top, 0, 1, 0).unwrap();
    doc.merge_down(top).unwrap();
    assert_eq!(bounds(&doc, bottom, 0), Some((0, 0, 2, 1)));
}

#[test]
fn merging_into_an_rgba_layer_blends_indexed_layers_through_the_palette() {
    let mut doc = Document::with_palette(2, 1, palette(), Some(0)).unwrap();
    let bottom = doc
        .add_layer("bottom", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let top = doc
        .add_layer("top", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_rgba(bottom, 0, rect(0, 0, 1, 1), &[0, 0, 255, 255], None)
        .unwrap();
    doc.set_cel_opacity(bottom, 0, 128).unwrap();
    doc.write_indexed(top, 0, rect(0, 0, 2, 1), &[1, 2], None)
        .unwrap();
    doc.set_cel_opacity(top, 0, 128).unwrap();
    let composite = doc.composite(0, full(&doc)).unwrap();

    doc.merge_down(top).unwrap();
    let cel = doc.layer(bottom).unwrap().cel(0).unwrap();
    // The receiving cel's opacity is baked into its pixels.
    assert_eq!(cel.opacity(), 255);
    assert_eq!(cel.image().bytes(), composite.as_bytes());
}

#[test]
fn the_palette_layers_cels_and_images_share_ids_that_never_come_back() {
    // The palette has id 1, so the first layer gets 2.
    let (mut doc, ink) = indexed(2, 1);
    assert_eq!(ink, LayerId::new(2));
    // A new cel takes an id for its image and one for itself.
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    let first = doc.layer(ink).unwrap().cel(0).unwrap().image_id();
    assert_eq!(first.get(), 3);
    doc.undo().unwrap();
    doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)
        .unwrap();
    let second = doc.layer(ink).unwrap().cel(0).unwrap().image_id();
    assert_eq!(second.get(), 5);
    assert_eq!(
        doc.add_layer("next", Place::Top, PixelFormat::Indexed),
        Ok(LayerId::new(7))
    );
}

/// Converts every indexed layer of a document into an RGBA layer with the same pixels.
fn as_rgba(doc: &Document) -> Document {
    let mut out =
        Document::with_palette(doc.width(), doc.height(), doc.palette().clone(), None).unwrap();
    for &id in doc.roots() {
        let layer = doc.layer(id).unwrap();
        let copy = out.add_layer("l", Place::Top, PixelFormat::Rgba).unwrap();
        out.set_opacity(copy, layer.opacity()).unwrap();
        let Some(cel) = layer.cel(0) else {
            continue;
        };
        let bytes: Vec<u8> = cel
            .image()
            .bytes()
            .iter()
            .flat_map(|&i| match Some(i) == doc.transparent_index() {
                true => [0; 4],
                false => {
                    let c = doc.palette().get(i).unwrap();
                    [c.r, c.g, c.b, c.a]
                }
            })
            .collect();
        // Written at the origin, the RGBA cel lands at its first visible pixel.
        let at = rect(0, 0, cel.width(), cel.height());
        out.write_rgba(copy, 0, at, &bytes, None).unwrap();
        let Some(written) = out.layer(copy).unwrap().cel(0) else {
            continue;
        };
        let (x, y) = (cel.x() + written.x(), cel.y() + written.y());
        out.set_cel_position(copy, 0, x, y).unwrap();
        out.set_cel_opacity(copy, 0, cel.opacity()).unwrap();
    }
    out
}

/// A layer of up to 4x4 indices at a position near a 6x6 canvas, with opacities.
fn indexed_layer() -> impl Strategy<Value = (u32, u32, Vec<u8>, i32, i32, u8, u8)> {
    (1u32..5, 1u32..5).prop_flat_map(|(w, h)| {
        (
            Just(w),
            Just(h),
            prop::collection::vec(0u8..5, (w * h) as usize),
            -3i32..6,
            -3i32..6,
            any::<u8>(),
            any::<u8>(),
        )
    })
}

proptest! {
    #[test]
    fn indexed_layers_composite_like_rgba_layers_of_their_colors(
        layers in prop::collection::vec(indexed_layer(), 1..5),
        transparent in prop::option::of(0u8..6),
        alpha in any::<u8>(),
    ) {
        let colors = vec![Rgba8::new(10, 20, 30, alpha), RED, GREEN, BLUE, Rgba8::new(1, 2, 3, 0)];
        let mut doc = Document::with_palette(6, 6, Palette::new(colors).unwrap(), Some(4)).unwrap();
        doc.set_transparent_index(transparent).unwrap();
        for (w, h, indices, x, y, opacity, cel_opacity) in layers {
            let id = doc.add_layer("l", Place::Top, PixelFormat::Indexed).unwrap();
            doc.set_opacity(id, opacity).unwrap();
            // Write at the origin of a canvas-sized area, then move the cel.
            let changes = doc.write_indexed(id, 0, rect(0, 0, w, h), &indices, None).unwrap();
            if changes.is_empty() {
                continue;
            }
            doc.set_cel_position(id, 0, x, y).unwrap();
            doc.set_cel_opacity(id, 0, cel_opacity).unwrap();
        }
        let rgba = as_rgba(&doc);
        prop_assert_eq!(
            doc.composite(0, full(&doc)).unwrap(),
            rgba.composite(0, full(&rgba)).unwrap()
        );
    }

    #[test]
    fn cropping_never_changes_the_composite(
        layer in indexed_layer(),
        erase in prop::collection::vec((0u32..6, 0u32..6), 0..12),
    ) {
        let (w, h, indices, x, y, _, _) = layer;
        let (mut doc, ink) = indexed(6, 6);
        doc.write_indexed(ink, 0, rect(0, 0, w, h), &indices.iter().map(|i| i % 4).collect::<Vec<_>>(), None).unwrap();
        for (ex, ey) in erase {
            doc.write_indexed(ink, 0, rect(ex, ey, 1, 1), &[0], None).unwrap();
        }
        if doc.layer(ink).unwrap().cel(0).is_some() {
            doc.set_cel_position(ink, 0, x, y).unwrap();
        }
        let before = doc.composite(0, full(&doc)).unwrap();
        doc.crop_cel(ink, 0).unwrap();
        prop_assert_eq!(doc.composite(0, full(&doc)).unwrap(), before);
        if let Some(cel) = doc.layer(ink).unwrap().cel(0) {
            let image = cel.image();
            let w = image.width() as usize;
            let rows: Vec<&[u8]> = image.bytes().chunks(w).collect();
            // Every edge of the cropped image holds a visible pixel.
            prop_assert!(rows[0].iter().any(|&i| i != 0));
            prop_assert!(rows[rows.len() - 1].iter().any(|&i| i != 0));
            prop_assert!(rows.iter().any(|r| r[0] != 0));
            prop_assert!(rows.iter().any(|r| r[w - 1] != 0));
        }
    }
}

#[test]
fn a_write_far_from_its_cel_hits_the_image_limit() {
    let mut doc = Document::new(4, 1).unwrap();
    let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(ink, 0, rect(0, 0, 1, 1), &[1, 2, 3, 255], None)
        .unwrap();
    doc.set_cel_position(ink, 0, -2_000_000_000, 0).unwrap();
    let before = doc.clone();
    // 2,000,000,001 x 1 pixels, far above 16 Mi.
    assert!(matches!(
        doc.write_rgba(ink, 0, rect(0, 0, 1, 1), &[1, 2, 3, 255], None),
        Err(DocumentError::Buffer(BufferError::TooLarge {
            width: 2_000_000_001,
            height: 1
        }))
    ));
    assert_eq!(doc, before);
    // Up to 16 Mi pixels is fine on a small canvas.
    doc.set_cel_position(ink, 0, -(1 << 24) + 1, 0).unwrap();
    doc.write_rgba(ink, 0, rect(0, 0, 1, 1), &[1, 2, 3, 255], None)
        .unwrap();
    assert_eq!(bounds(&doc, ink, 0), Some((-(1 << 24) + 1, 0, 1 << 24, 1)));
}
