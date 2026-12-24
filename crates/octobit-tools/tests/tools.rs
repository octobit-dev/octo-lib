//! Event sequences for every tool: strokes, previews, cancel, undo, errors, selections and
//! the rectangles of the reported changes.

use octobit_core::{
    Change, Connectivity, Document, DocumentError, LayerId, Palette, PixelFormat, Place, Rect,
    Rgba8, Selection, Span, Style, rectangle,
};
use octobit_tools::{
    Color, Context, Eraser, FloodFill, MagicWand, Modifiers, Pencil, SelectShape, SelectTool,
    SelectionMode, ShapeKind, ShapeTool, Tool, ToolError, Update,
};
use proptest::collection::vec;
use proptest::prelude::*;

const W: u32 = 12;
const H: u32 = 10;
const RED: Rgba8 = Rgba8::opaque(255, 0, 0);
const NONE: Modifiers = Modifiers::new();
const SQUARE: Modifiers = Modifiers::new().with_constrain(true);

/// A pointer event.
#[derive(Debug, Clone, Copy)]
enum Event {
    Down(i32, i32),
    Move(i32, i32),
    Up(i32, i32),
    Cancel,
}

use Event::{Cancel, Down, Move, Up};

/// A 12x10 document with the palette transparent, black, red, an indexed layer, an RGBA
/// layer and an empty group, and no history.
struct Fixture {
    doc: Document,
    indexed: LayerId,
    rgba: LayerId,
    group: LayerId,
    selection: Option<Selection>,
}

fn fixture() -> Fixture {
    let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(0, 0, 0), RED]).unwrap();
    let mut doc = Document::with_palette(W, H, palette, Some(0)).unwrap();
    let indexed = doc
        .add_layer("indexed", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let rgba = doc
        .add_layer("rgba", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let group = doc.add_group("group", Place::Top).unwrap();
    doc.clear_history();
    Fixture {
        doc,
        indexed,
        rgba,
        group,
        selection: None,
    }
}

fn canvas() -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: W,
        height: H,
    }
}

impl Fixture {
    /// Runs `events` through `tool` on `layer` with `color`, checks each reported change
    /// against the pixels that changed, and returns the updates.
    fn run(
        &mut self,
        tool: &mut dyn Tool,
        layer: LayerId,
        color: Color,
        modifiers: Modifiers,
        events: &[Event],
    ) -> Result<Vec<Update>, ToolError> {
        let mut updates = Vec::new();
        for &event in events {
            let before = self.doc.clone();
            let mut ctx = Context::new(&mut self.doc, layer, 0, color, &mut self.selection);
            let update = match event {
                Down(x, y) => tool.pointer_down(&mut ctx, (x, y), modifiers),
                Move(x, y) => tool.pointer_move(&mut ctx, (x, y), modifiers),
                Up(x, y) => tool.pointer_up(&mut ctx, (x, y), modifiers),
                Cancel => tool.cancel(&mut ctx),
            }?;
            check_changes(&before, &self.doc, &update.changes);
            updates.push(update);
        }
        Ok(updates)
    }

    fn pixels(&self, layer: LayerId) -> Vec<u8> {
        if self.doc.layer(layer).and_then(|l| l.format()) == Some(PixelFormat::Indexed) {
            self.doc
                .read_indexed(layer, 0, canvas())
                .unwrap()
                .pixels()
                .to_vec()
        } else {
            self.doc
                .read_rgba(layer, 0, canvas())
                .unwrap()
                .as_bytes()
                .to_vec()
        }
    }

    /// Returns the indexed layer as rows of `.` for transparent and digits for indices.
    fn picture(&self) -> Vec<String> {
        self.pixels(self.indexed)
            .chunks(W as usize)
            .map(|row| {
                row.iter()
                    .map(|&i| if i == 0 { '.' } else { char::from(b'0' + i) })
                    .collect()
            })
            .collect()
    }
}

/// Checks that every pixel that differs between `before` and `after` lies inside a reported
/// pixel change of its layer, and that a change is never reported twice.
fn check_changes(before: &Document, after: &Document, changes: &[Change]) {
    for (i, change) in changes.iter().enumerate() {
        assert!(!changes[i + 1..].contains(change), "{change:?} twice");
    }
    for &layer in after.roots() {
        let Some(format) = after.layer(layer).and_then(|l| l.format()) else {
            continue;
        };
        let read = |doc: &Document| match format {
            PixelFormat::Indexed => doc
                .read_indexed(layer, 0, canvas())
                .unwrap()
                .pixels()
                .to_vec(),
            _ => doc
                .read_rgba(layer, 0, canvas())
                .unwrap()
                .as_bytes()
                .to_vec(),
        };
        let bpp = format.bytes_per_pixel();
        let (old, new) = (read(before), read(after));
        let rects: Vec<Rect> = changes
            .iter()
            .filter_map(|c| match *c {
                Change::Pixels { layer: l, rect, .. } if l == layer => Some(rect),
                _ => None,
            })
            .collect();
        for (i, (a, b)) in old.chunks(bpp).zip(new.chunks(bpp)).enumerate() {
            if a == b {
                continue;
            }
            let (x, y) = (i as u32 % W, i as u32 / W);
            assert!(
                rects.iter().any(
                    |r| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
                ),
                "pixel ({x}, {y}) of layer {layer} changed outside {rects:?}"
            );
        }
    }
}

fn index(i: u8) -> Color {
    Color::Index(i)
}

fn rows(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|r| r.to_string()).collect()
}

#[test]
fn pencil_stroke_is_one_undo_step() {
    let mut f = fixture();
    let start = f.doc.clone();
    let mut pencil = Pencil::new();
    let layer = f.indexed;
    let updates = f
        .run(
            &mut pencil,
            layer,
            index(1),
            NONE,
            &[Down(1, 1), Move(4, 1), Move(4, 3), Up(2, 4)],
        )
        .unwrap();
    assert!(!pencil.is_active());
    assert!(!f.doc.is_step_open());
    assert_eq!(
        updates[0].changes,
        [
            Change::Cel { layer, frame: 0 },
            Change::Pixels {
                layer,
                frame: 0,
                rect: Rect {
                    x: 1,
                    y: 1,
                    width: 1,
                    height: 1
                }
            }
        ]
    );
    assert_eq!(
        f.picture()[..5],
        rows(&[
            "............",
            ".1111.......",
            "....1.......",
            "....1.......",
            "..11........",
        ])
    );
    let undone = f.doc.undo().unwrap();
    check_changes(&f.doc.clone(), &f.doc, &undone);
    assert_eq!(f.doc, start);
    assert!(!f.doc.can_undo());
}

#[test]
fn pixel_perfect_drops_corners_across_events() {
    let mut f = fixture();
    let mut pencil = Pencil::new();
    pencil.pixel_perfect = true;
    let layer = f.indexed;
    // A staircase drawn one pixel per move: every corner is dropped as the stroke goes.
    let mut events = vec![Down(0, 0)];
    for i in 0..4 {
        events.push(Move(i + 1, i));
        events.push(Move(i + 1, i + 1));
    }
    events.push(Up(4, 4));
    f.run(&mut pencil, layer, index(2), NONE, &events).unwrap();
    assert_eq!(
        f.picture()[..5],
        rows(&[
            "2...........",
            ".2..........",
            "..2.........",
            "...2........",
            "....2.......",
        ])
    );
    // A dropped corner over an earlier pixel of another color gets that color back.
    let mut f = fixture();
    f.run(
        &mut Pencil::new(),
        layer,
        index(1),
        NONE,
        &[Down(1, 0), Up(1, 0)],
    )
    .unwrap();
    f.run(
        &mut pencil,
        layer,
        index(2),
        NONE,
        &[Down(0, 0), Move(1, 0), Move(1, 1), Up(1, 1)],
    )
    .unwrap();
    assert_eq!(f.picture()[..2], rows(&["21..........", ".2.........."]));
}

/// A document whose one layer has a `width` x `height` cel of index 0 at the top left and no
/// transparent index, so writes that would leave a gap around the cel fail.
fn solid(width: u32, height: u32) -> (Document, LayerId) {
    let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0), RED]).unwrap();
    let mut doc = Document::with_palette(W, H, palette, None).unwrap();
    let layer = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let rect = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let pixels = vec![0; (width * height) as usize];
    doc.write_indexed(layer, 0, rect, &pixels, None).unwrap();
    (doc, layer)
}

/// Returns the pixels of the cel of `layer`.
fn cel(doc: &Document, layer: LayerId) -> Vec<u8> {
    let cel = doc.layer(layer).unwrap().cel(0).unwrap();
    let rect = Rect {
        x: cel.x() as u32,
        y: cel.y() as u32,
        width: cel.width(),
        height: cel.height(),
    };
    let read = doc.read_indexed(layer, 0, rect).unwrap();
    read.pixels().to_vec()
}

fn send(tool: &mut dyn Tool, ctx: &mut Context<'_>, event: Event) -> Result<Update, ToolError> {
    match event {
        Down(x, y) => tool.pointer_down(ctx, (x, y), NONE),
        Move(x, y) => tool.pointer_move(ctx, (x, y), NONE),
        Up(x, y) => tool.pointer_up(ctx, (x, y), NONE),
        Cancel => tool.cancel(ctx),
    }
}

#[test]
fn a_failed_move_keeps_the_corner() {
    let (mut doc, layer) = solid(3, 1);
    let mut selection = None;
    let mut ctx = Context::new(&mut doc, layer, 0, index(1), &mut selection);
    let mut pencil = Pencil::new();
    pencil.pixel_perfect = true;
    send(&mut pencil, &mut ctx, Down(0, 0)).unwrap();
    send(&mut pencil, &mut ctx, Move(1, 0)).unwrap();
    // (1, 0) would be the corner of an L, but the cel cannot grow to (1, 1).
    assert_eq!(
        send(&mut pencil, &mut ctx, Move(1, 1)),
        Err(DocumentError::NoTransparentIndex.into())
    );
    assert_eq!(cel(ctx.document, layer), [1, 1, 0]);
    send(&mut pencil, &mut ctx, Move(2, 0)).unwrap();
    send(&mut pencil, &mut ctx, Up(2, 0)).unwrap();
    assert_eq!(cel(&doc, layer), [1, 1, 1]);
}

#[test]
fn a_failed_move_keeps_the_last_shape() {
    let (mut doc, layer) = solid(3, 1);
    let mut selection = None;
    let mut ctx = Context::new(&mut doc, layer, 0, index(1), &mut selection);
    let mut line = ShapeTool::new(ShapeKind::Line, Style::Outline);
    send(&mut line, &mut ctx, Down(0, 0)).unwrap();
    send(&mut line, &mut ctx, Move(1, 0)).unwrap();
    assert!(send(&mut line, &mut ctx, Move(1, 1)).is_err());
    assert_eq!(cel(ctx.document, layer), [1, 1, 0]);
    // Back at the last shape, it is what pointer up keeps.
    send(&mut line, &mut ctx, Up(1, 0)).unwrap();
    assert_eq!(cel(&doc, layer), [1, 1, 0]);
    doc.undo().unwrap();
    assert_eq!(cel(&doc, layer), [0, 0, 0]);
}

#[test]
fn a_restored_corner_can_be_painted_in_the_same_event() {
    let mut f = fixture();
    let mut pencil = Pencil::new();
    pencil.pixel_perfect = true;
    let layer = f.indexed;
    let right = W as i32 - 1;
    // Off the right edge and back in below the last pixel, which makes it a corner, then up
    // to it again.
    let events = [
        Down(right - 1, 0),
        Move(right, 0),
        Move(right + 1, -1),
        Move(right + 1, 3),
        Move(right, 0),
    ];
    f.run(&mut pencil, layer, index(2), NONE, &events).unwrap();
    assert_eq!(
        f.picture()[..3],
        rows(&["..........22", "...........2", "............"])
    );
    // As a corner again, it gets back the value from before the stroke.
    let events = [Move(right - 1, 0), Up(right - 1, 0)];
    f.run(&mut pencil, layer, index(2), NONE, &events).unwrap();
    assert_eq!(f.picture()[..2], rows(&["..........2.", "...........2"]));
}

#[test]
fn eraser_clears_indexed_and_rgba_pixels() {
    let mut f = fixture();
    let (indexed, rgba) = (f.indexed, f.rgba);
    let fill = Color::Rgba(RED);
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Fill);
    f.run(&mut rect, rgba, fill, NONE, &[Down(0, 0), Up(3, 1)])
        .unwrap();
    f.run(&mut rect, indexed, index(1), NONE, &[Down(0, 0), Up(3, 1)])
        .unwrap();
    let mut eraser = Eraser::new();
    // The color is ignored, so even a color of the other format erases.
    f.run(&mut eraser, rgba, index(9), NONE, &[Down(1, 0), Up(1, 1)])
        .unwrap();
    f.run(&mut eraser, indexed, fill, NONE, &[Down(2, 0), Up(2, 1)])
        .unwrap();
    assert_eq!(f.picture()[..2], rows(&["11.1........", "11.1........"]));
    let pixels = f.pixels(rgba);
    assert_eq!(&pixels[4..8], &[0; 4]);
    assert_eq!(&pixels[..4], &[255, 0, 0, 255]);

    // Without a transparent index there is nothing to erase to.
    let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0)]).unwrap();
    let mut doc = Document::with_palette(4, 4, palette, None).unwrap();
    let layer = doc
        .add_layer("i", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let mut selection = None;
    let mut ctx = Context::new(&mut doc, layer, 0, index(0), &mut selection);
    assert_eq!(
        eraser.pointer_down(&mut ctx, (0, 0), NONE),
        Err(ToolError::Document(DocumentError::NoTransparentIndex))
    );
    assert!(!eraser.is_active());
    assert!(!doc.is_step_open());
}

#[test]
fn cancel_takes_the_stroke_back_and_keeps_redo() {
    let mut f = fixture();
    let layer = f.indexed;
    let mut pencil = Pencil::new();
    f.run(&mut pencil, layer, index(1), NONE, &[Down(0, 0), Up(3, 0)])
        .unwrap();
    f.doc.undo().unwrap();
    let start = f.doc.clone();
    for pixel_perfect in [false, true] {
        pencil.pixel_perfect = pixel_perfect;
        let updates = f
            .run(
                &mut pencil,
                layer,
                index(2),
                NONE,
                &[Down(5, 5), Move(5, 6), Move(6, 6), Move(9, 2), Cancel],
            )
            .unwrap();
        assert!(!updates[4].changes.is_empty());
        assert!(!pencil.is_active());
        assert_eq!(f.doc, start);
        assert!(!f.doc.can_undo());
        assert!(f.doc.can_redo());
    }
    // Cancel, move and up without a stroke do nothing.
    let updates = f
        .run(
            &mut pencil,
            layer,
            index(2),
            NONE,
            &[Cancel, Move(1, 1), Up(1, 1)],
        )
        .unwrap();
    assert!(updates.iter().all(|u| *u == Update::default()));
}

#[test]
fn strokes_outside_the_canvas() {
    let mut f = fixture();
    let layer = f.indexed;
    let mut pencil = Pencil::new();
    let updates = f
        .run(
            &mut pencil,
            layer,
            index(1),
            NONE,
            &[
                Down(-5, 2),
                Move(2, 2),
                Move(2, -100),
                Move(i32::MAX, i32::MAX),
                Up(i32::MIN, 9),
            ],
        )
        .unwrap();
    assert!(updates[0].changes.is_empty());
    assert_eq!(f.picture()[2], "111.........");
    assert_eq!(f.picture()[0][2..3], *"1");
    assert!(f.doc.can_undo());
    // A stroke that stays off the canvas records no step.
    let mut f = fixture();
    f.run(
        &mut pencil,
        layer,
        index(1),
        NONE,
        &[Down(-1, -1), Up(-9, 40)],
    )
    .unwrap();
    assert!(!f.doc.can_undo());
}

#[test]
fn errors_for_layers_frames_and_colors() {
    let mut f = fixture();
    let (indexed, rgba, group) = (f.indexed, f.rgba, f.group);
    let missing = LayerId::new(999);
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(Pencil::new()),
        Box::new(Eraser::new()),
        Box::new(ShapeTool::new(ShapeKind::Line, Style::Outline)),
        Box::new(FloodFill::new()),
    ];
    f.doc.set_locked(rgba, true).unwrap();
    for tool in &mut tools {
        let tool = tool.as_mut();
        let cases = [
            (missing, index(1), DocumentError::UnknownLayer(missing)),
            (group, index(1), DocumentError::NotPixelLayer(group)),
            (rgba, Color::Rgba(RED), DocumentError::Locked(rgba)),
        ];
        for (layer, color, error) in cases {
            assert_eq!(
                f.run(tool, layer, color, NONE, &[Down(1, 1)]),
                Err(ToolError::Document(error))
            );
            assert!(!tool.is_active() && !f.doc.is_step_open());
        }
        let mut selection = None;
        let mut ctx = Context::new(&mut f.doc, indexed, 3, index(1), &mut selection);
        assert_eq!(
            tool.pointer_down(&mut ctx, (0, 0), NONE),
            Err(ToolError::Document(DocumentError::FrameOutOfRange {
                frame: 3,
                count: 1
            }))
        );
    }
    f.doc.set_locked(rgba, false).unwrap();
    // Colors must match the layer; erasers take no color.
    for tool in &mut tools {
        let tool = tool.as_mut();
        for (layer, color) in [(indexed, Color::Rgba(RED)), (rgba, index(1))] {
            let result = f.run(tool, layer, color, NONE, &[Down(1, 1)]);
            if tool.is_active() {
                // The eraser takes no color.
                f.run(tool, layer, color, NONE, &[Cancel]).unwrap();
            } else {
                assert!(
                    matches!(result, Err(ToolError::ColorMismatch { .. })),
                    "{result:?}"
                );
            }
        }
    }
    let mut pencil = Pencil::new();
    assert_eq!(
        f.run(&mut pencil, rgba, index(1), NONE, &[Down(1, 1)]),
        Err(ToolError::ColorMismatch {
            layer: rgba,
            format: PixelFormat::Rgba
        })
    );
    assert_eq!(
        f.run(&mut pencil, indexed, index(3), NONE, &[Down(1, 1)]),
        Err(ToolError::Document(DocumentError::IndexOutOfPalette {
            index: 3,
            colors: 3
        }))
    );
    // A second pointer down during a stroke is refused and the stroke goes on.
    f.run(&mut pencil, indexed, index(1), NONE, &[Down(0, 0)])
        .unwrap();
    assert_eq!(
        f.run(&mut pencil, indexed, index(1), NONE, &[Down(5, 5)]),
        Err(ToolError::InProgress)
    );
    f.run(&mut pencil, indexed, index(1), NONE, &[Up(2, 0)])
        .unwrap();
    assert_eq!(f.picture()[0], "111.........");
    assert!(!f.doc.is_step_open());
}

#[test]
fn a_selection_clips_every_painting_tool() {
    let mut f = fixture();
    let layer = f.indexed;
    f.selection = Some(Selection::from_spans(rectangle((2, 1), (5, 3), Style::Fill)).unwrap());
    f.run(
        &mut Pencil::new(),
        layer,
        index(1),
        NONE,
        &[Down(0, 2), Up(11, 2)],
    )
    .unwrap();
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Outline);
    f.run(
        &mut rect,
        layer,
        index(2),
        NONE,
        &[Down(4, 0), Move(9, 9), Up(9, 3)],
    )
    .unwrap();
    assert_eq!(
        f.picture()[..5],
        rows(&[
            "............",
            "....2.......",
            "..1121......",
            "....22......",
            "............",
        ])
    );
    // The fill reaches only the selected part of the transparent area around (0, 0).
    f.run(
        &mut FloodFill::new(),
        layer,
        index(1),
        NONE,
        &[Down(0, 0), Up(0, 0)],
    )
    .unwrap();
    assert_eq!(
        f.picture()[..5],
        rows(&[
            "............",
            "..1121......",
            "..1121......",
            "..1122......",
            "............",
        ])
    );
    // A selection moved off the canvas lets nothing through.
    f.selection.as_mut().unwrap().translate(-100, 0).unwrap();
    let before = f.doc.clone();
    f.run(
        &mut Pencil::new(),
        layer,
        index(2),
        NONE,
        &[Down(0, 2), Up(11, 2)],
    )
    .unwrap();
    assert_eq!(f.doc, before);
    assert!(!f.doc.can_redo());
}

#[test]
fn shapes_preview_while_dragging() {
    let mut f = fixture();
    let layer = f.indexed;
    let mut ellipse = ShapeTool::new(ShapeKind::Ellipse, Style::Outline);
    let updates = f
        .run(
            &mut ellipse,
            layer,
            index(1),
            NONE,
            &[Down(1, 1), Move(10, 8), Move(10, 8)],
        )
        .unwrap();
    assert!(updates[2].changes.is_empty());
    assert!(ellipse.is_active() && f.doc.is_step_open());
    let big = f.picture();
    assert_eq!(big[1], "....1111....");
    // A smaller ellipse replaces the preview; the update covers the old one.
    let updates = f
        .run(&mut ellipse, layer, index(1), NONE, &[Up(5, 5)])
        .unwrap();
    let covered = updates[0]
        .changes
        .iter()
        .any(|c| matches!(c, Change::Pixels { rect, .. } if rect.width == 10 && rect.height == 8));
    assert!(covered, "{:?}", updates[0].changes);
    assert_eq!(
        f.picture()[..7],
        rows(&[
            "............",
            "..111.......",
            ".1...1......",
            ".1...1......",
            ".1...1......",
            "..111.......",
            "............",
        ])
    );
    f.doc.undo().unwrap();
    assert_eq!(f.pixels(layer), vec![0; (W * H) as usize]);
    assert!(!f.doc.can_undo());

    // Cancel during a drag takes the preview back.
    let start = f.doc.clone();
    let mut line = ShapeTool::new(ShapeKind::Line, Style::Fill);
    f.run(
        &mut line,
        layer,
        index(2),
        NONE,
        &[Down(0, 0), Move(11, 9), Cancel],
    )
    .unwrap();
    assert_eq!(f.doc, start);
    assert!(f.doc.can_redo());
}

#[test]
fn constrained_shapes_and_lines() {
    let mut f = fixture();
    let layer = f.indexed;
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Fill);
    f.run(&mut rect, layer, index(1), SQUARE, &[Down(6, 4), Up(4, 3)])
        .unwrap();
    let mut line = ShapeTool::new(ShapeKind::Line, Style::Outline);
    f.run(&mut line, layer, index(2), SQUARE, &[Down(7, 0), Up(11, 2)])
        .unwrap();
    assert_eq!(
        f.picture()[..6],
        rows(&[
            ".......22...",
            ".........22.",
            "....111....2",
            "....111.....",
            "....111.....",
            "............",
        ])
    );
}

#[test]
fn flood_fill_modes() {
    let mut f = fixture();
    let layer = f.indexed;
    // Two boxes that touch at a corner, and a dot apart from them.
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Fill);
    for (from, to) in [((0, 0), (1, 1)), ((2, 2), (3, 3)), ((6, 0), (6, 0))] {
        f.run(
            &mut rect,
            layer,
            index(1),
            NONE,
            &[Down(from.0, from.1), Up(to.0, to.1)],
        )
        .unwrap();
    }
    let mut fill = FloodFill::new();
    f.run(&mut fill, layer, index(2), NONE, &[Down(0, 0), Up(0, 0)])
        .unwrap();
    assert_eq!(
        f.picture()[..4],
        rows(&[
            "22....1.....",
            "22..........",
            "..11........",
            "..11........"
        ])
    );
    f.doc.undo().unwrap();
    fill.connectivity = Connectivity::Eight;
    f.run(&mut fill, layer, index(2), NONE, &[Down(0, 0), Up(0, 0)])
        .unwrap();
    assert_eq!(
        f.picture()[..4],
        rows(&[
            "22....1.....",
            "22..........",
            "..22........",
            "..22........"
        ])
    );
    f.doc.undo().unwrap();
    fill.contiguous = false;
    f.run(&mut fill, layer, index(2), NONE, &[Down(1, 1), Up(1, 1)])
        .unwrap();
    assert_eq!(
        f.picture()[..4],
        rows(&[
            "22....2.....",
            "22..........",
            "..22........",
            "..22........"
        ])
    );
    // A click outside the canvas or on the fill color changes nothing.
    let before = f.doc.clone();
    f.run(
        &mut fill,
        layer,
        index(2),
        NONE,
        &[Down(-1, 0), Up(-1, 0), Down(0, 0), Up(0, 0)],
    )
    .unwrap();
    assert_eq!(f.doc, before);
    // Cancel takes a fill back.
    f.run(&mut fill, layer, index(1), NONE, &[Down(5, 5), Cancel])
        .unwrap();
    assert_eq!(f.doc, before);

    // RGBA layers fill by exact color.
    let rgba = f.rgba;
    let dark = Rgba8::new(10, 10, 10, 200);
    f.run(
        &mut rect,
        rgba,
        Color::Rgba(dark),
        NONE,
        &[Down(0, 0), Up(2, 0)],
    )
    .unwrap();
    let mut fill = FloodFill::new();
    f.run(
        &mut fill,
        rgba,
        Color::Rgba(RED),
        NONE,
        &[Down(5, 5), Up(5, 5)],
    )
    .unwrap();
    let pixels = f.pixels(rgba);
    assert_eq!(&pixels[..4], &[10, 10, 10, 200]);
    assert_eq!(&pixels[12..16], &[255, 0, 0, 255]);
    assert_eq!(
        pixels.chunks(4).filter(|p| *p == [255, 0, 0, 255]).count(),
        117
    );
}

#[test]
fn selection_tools_and_modes() {
    let mut f = fixture();
    let layer = f.indexed;
    let color = index(1);
    let mut rect = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
    let updates = f
        .run(
            &mut rect,
            layer,
            color,
            NONE,
            &[Down(-2, -2), Move(3, 3), Up(2, 2)],
        )
        .unwrap();
    // Nothing changes before the pointer leaves the pointer down point.
    assert_eq!(updates[0], Update::default());
    assert!(
        updates[1..]
            .iter()
            .all(|u| u.selection && u.changes.is_empty())
    );
    assert_eq!(f.selection.as_ref().unwrap().bounds(), Some((0, 0, 3, 3)));
    assert!(!f.doc.can_undo());

    let mut ellipse = SelectTool::new(SelectShape::Ellipse, SelectionMode::Add);
    f.run(&mut ellipse, layer, color, SQUARE, &[Down(6, 2), Up(10, 3)])
        .unwrap();
    let selection = f.selection.clone().unwrap();
    assert_eq!(selection.bounds(), Some((0, 0, 11, 7)));
    assert_eq!(selection.count(), 9 + 21);

    let mut lasso = SelectTool::new(SelectShape::Lasso, SelectionMode::Subtract);
    f.run(
        &mut lasso,
        layer,
        color,
        NONE,
        &[Down(0, 0), Move(11, 0), Move(11, 1), Up(0, 1)],
    )
    .unwrap();
    let after = f.selection.clone().unwrap();
    assert_eq!(after.bounds(), Some((0, 2, 11, 5)));
    // Cancel puts back the selection from before pointer down.
    f.run(
        &mut lasso,
        layer,
        color,
        NONE,
        &[Down(0, 0), Move(11, 9), Cancel],
    )
    .unwrap();
    assert_eq!(f.selection.as_ref(), Some(&after));

    let mut intersect = SelectTool::new(SelectShape::Rectangle, SelectionMode::Intersect);
    f.run(&mut intersect, layer, color, NONE, &[Down(0, 0), Up(2, 9)])
        .unwrap();
    assert_eq!(f.selection.as_ref().unwrap().count(), 3);
    // Nothing left selected is no selection.
    f.run(
        &mut intersect,
        layer,
        color,
        NONE,
        &[Down(9, 9), Move(10, 9), Up(9, 9)],
    )
    .unwrap();
    assert_eq!(f.selection, None);
}

#[test]
fn a_rectangle_selection_needs_no_layer() {
    let mut doc = Document::new(W, H).unwrap();
    let mut selection = None;
    let none = LayerId::new(0);
    let mut ctx = Context::new(&mut doc, none, 0, index(0), &mut selection);
    let mut select = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
    select.pointer_down(&mut ctx, (1, 1), NONE).unwrap();
    select.pointer_up(&mut ctx, (3, 2), NONE).unwrap();
    assert_eq!(selection.map(|s| s.count()), Some(6));
}

#[test]
fn a_click_without_a_drag_deselects_only_in_replace_mode() {
    let mut f = fixture();
    let layer = f.indexed;
    let color = index(1);
    let mut rect = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
    f.run(&mut rect, layer, color, NONE, &[Down(1, 1), Up(4, 4)])
        .unwrap();
    let selected = f.selection.clone();
    assert!(selected.is_some());
    for shape in [
        SelectShape::Rectangle,
        SelectShape::Ellipse,
        SelectShape::Lasso,
    ] {
        for mode in [
            SelectionMode::Add,
            SelectionMode::Subtract,
            SelectionMode::Intersect,
        ] {
            let mut tool = SelectTool::new(shape, mode);
            let updates = f
                .run(
                    &mut tool,
                    layer,
                    color,
                    NONE,
                    &[Down(2, 2), Move(2, 2), Up(2, 2)],
                )
                .unwrap();
            assert!(updates.iter().all(|u| *u == Update::default()));
            assert_eq!(f.selection, selected, "{shape:?} {mode:?}");
            assert!(!tool.is_active());
        }
    }
    let mut lasso = SelectTool::new(SelectShape::Lasso, SelectionMode::Replace);
    let updates = f
        .run(&mut lasso, layer, color, NONE, &[Down(7, 7), Up(7, 7)])
        .unwrap();
    assert!(updates[1].selection);
    assert_eq!(f.selection, None);
    // A second click has nothing to clear.
    let updates = f
        .run(&mut rect, layer, color, NONE, &[Down(7, 7), Up(7, 7)])
        .unwrap();
    assert!(!updates[1].selection);
    assert_eq!(f.selection, None);
    // Back at the start after a drag is a 1x1 selection, not a click.
    f.run(
        &mut rect,
        layer,
        color,
        NONE,
        &[Down(3, 3), Move(5, 3), Up(3, 3)],
    )
    .unwrap();
    assert_eq!(f.selection.as_ref().map(Selection::count), Some(1));
}

#[test]
fn from_center_mirrors_shapes_and_selections() {
    let mut f = fixture();
    let layer = f.indexed;
    let center = Modifiers::new().with_from_center(true);
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Outline);
    f.run(&mut rect, layer, index(1), center, &[Down(3, 3), Up(5, 4)])
        .unwrap();
    let mut line = ShapeTool::new(ShapeKind::Line, Style::Outline);
    // From (8, 2) through (9, 4) to (10, 6).
    f.run(&mut line, layer, index(2), center, &[Down(9, 4), Up(10, 6)])
        .unwrap();
    // With constrain too, a square around the center with the longer axis.
    let both = center.with_constrain(true);
    let mut ellipse = ShapeTool::new(ShapeKind::Ellipse, Style::Fill);
    f.run(
        &mut ellipse,
        layer,
        index(1),
        both,
        &[Down(9, 8), Up(10, 8)],
    )
    .unwrap();
    assert_eq!(
        f.picture(),
        rows(&[
            "............",
            "............",
            ".11111..2...",
            ".1...1..2...",
            ".11111...2..",
            ".........2..",
            "..........2.",
            ".........1..",
            "........111.",
            ".........1..",
        ])
    );
    let mut select = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
    f.run(&mut select, layer, index(1), both, &[Down(5, 5), Up(6, 4)])
        .unwrap();
    assert_eq!(f.selection.as_ref().unwrap().bounds(), Some((4, 4, 3, 3)));
}

#[test]
fn magic_wand() {
    let mut f = fixture();
    let (indexed, group) = (f.indexed, f.group);
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Outline);
    f.run(&mut rect, indexed, index(1), NONE, &[Down(0, 0), Up(4, 4)])
        .unwrap();
    f.run(&mut rect, indexed, index(1), NONE, &[Down(8, 0), Up(9, 1)])
        .unwrap();
    f.doc.set_locked(indexed, true).unwrap();
    let mut wand = MagicWand::new();
    f.run(&mut wand, indexed, index(1), NONE, &[Down(2, 2), Up(2, 2)])
        .unwrap();
    assert_eq!(f.selection.as_ref().unwrap().bounds(), Some((1, 1, 3, 3)));
    wand.mode = SelectionMode::Add;
    wand.contiguous = false;
    f.run(&mut wand, indexed, index(1), NONE, &[Down(0, 0)])
        .unwrap();
    assert_eq!(f.selection.as_ref().unwrap().count(), 9 + 16 + 4);
    f.run(&mut wand, indexed, index(1), NONE, &[Cancel])
        .unwrap();
    assert_eq!(f.selection.as_ref().unwrap().count(), 9);
    wand.mode = SelectionMode::Replace;
    f.run(
        &mut wand,
        indexed,
        index(1),
        NONE,
        &[Down(-1, 0), Up(-1, 0)],
    )
    .unwrap();
    assert_eq!(f.selection, None);
    assert_eq!(
        f.run(&mut wand, group, index(1), NONE, &[Down(0, 0)]),
        Err(ToolError::Document(DocumentError::NotPixelLayer(group)))
    );
    assert!(!wand.is_active());
}

/// The strokes of the property tests.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Pencil,
    PixelPerfect,
    Eraser,
    Rectangle,
    Ellipse,
    Line,
    Fill,
}

fn kind() -> impl Strategy<Value = Kind> {
    prop::sample::select(vec![
        Kind::Pencil,
        Kind::PixelPerfect,
        Kind::Eraser,
        Kind::Rectangle,
        Kind::Ellipse,
        Kind::Line,
        Kind::Fill,
    ])
}

fn tool(kind: Kind) -> Box<dyn Tool> {
    match kind {
        Kind::Pencil => Box::new(Pencil::new()),
        Kind::PixelPerfect => {
            let mut pencil = Pencil::new();
            pencil.pixel_perfect = true;
            Box::new(pencil)
        }
        Kind::Eraser => Box::new(Eraser::new()),
        Kind::Rectangle => Box::new(ShapeTool::new(ShapeKind::Rectangle, Style::Outline)),
        Kind::Ellipse => Box::new(ShapeTool::new(ShapeKind::Ellipse, Style::Fill)),
        Kind::Line => Box::new(ShapeTool::new(ShapeKind::Line, Style::Outline)),
        Kind::Fill => Box::new(FloodFill::new()),
    }
}

fn point() -> impl Strategy<Value = (i32, i32)> {
    (-4i32..16, -4i32..14)
}

proptest! {
    #[test]
    fn a_stroke_then_undo_gives_back_the_document(
        base in vec(point(), 1..6),
        kind in kind(),
        points in vec(point(), 1..12),
        rgba in any::<bool>(),
        selected in any::<bool>(),
    ) {
        let mut f = fixture();
        let (layer, color) = if rgba {
            (f.rgba, Color::Rgba(RED))
        } else {
            (f.indexed, index(2))
        };
        // Some pixels to draw over.
        let mut pencil = Pencil::new();
        let mut events = vec![Down(base[0].0, base[0].1)];
        events.extend(base.iter().map(|&(x, y)| Move(x, y)));
        events.push(Up(0, 0));
        let base_color = if rgba { Color::Rgba(Rgba8::opaque(0, 0, 0)) } else { index(1) };
        f.run(&mut pencil, layer, base_color, NONE, &events).unwrap();
        if selected {
            f.selection = Some(Selection::from_spans(rectangle((-3, 2), (7, 20), Style::Fill)).unwrap());
        }
        let start = f.doc.clone();
        let could_undo = f.doc.can_undo();

        let mut tool = tool(kind);
        let mut events = vec![Down(points[0].0, points[0].1)];
        events.extend(points.iter().skip(1).map(|&(x, y)| Move(x, y)));
        let last = points[points.len() - 1];
        events.push(Up(last.0, last.1));
        f.run(tool.as_mut(), layer, color, NONE, &events).unwrap();
        prop_assert!(!f.doc.is_step_open());
        if f.doc != start {
            let undone = f.doc.undo().unwrap();
            prop_assert!(!undone.is_empty());
        }
        prop_assert_eq!(&f.doc, &start);
        prop_assert_eq!(f.doc.can_undo(), could_undo);

        // The same stroke cancelled at the end leaves the document as it was.
        let mut tool = self::tool(kind);
        events.pop();
        events.push(Cancel);
        f.run(tool.as_mut(), layer, color, NONE, &events).unwrap();
        prop_assert_eq!(&f.doc, &start);
        prop_assert!(!f.doc.is_step_open());
    }

    #[test]
    fn pixel_perfect_strokes_have_no_l_corners(
        steps in vec((0i32..3, 0i32..3), 1..30),
    ) {
        // A stroke that only goes right and down never crosses itself, so three painted
        // pixels in a 2x2 block would be an L.
        let mut f = fixture();
        let layer = f.indexed;
        let mut pencil = Pencil::new();
        pencil.pixel_perfect = true;
        let mut at = (0, 0);
        let mut events = vec![Down(0, 0)];
        for (dx, dy) in steps {
            at = (at.0 + dx, at.1 + dy);
            events.push(Move(at.0, at.1));
        }
        events.push(Up(at.0, at.1));
        f.run(&mut pencil, layer, index(1), NONE, &events).unwrap();
        let pixels = f.pixels(layer);
        let painted = |x: u32, y: u32| pixels[(y * W + x) as usize] == 1;
        for y in 0..H - 1 {
            for x in 0..W - 1 {
                let block = [painted(x, y), painted(x + 1, y), painted(x, y + 1), painted(x + 1, y + 1)];
                prop_assert!(block.iter().filter(|&&p| p).count() < 3, "L at ({}, {})", x, y);
            }
        }
    }
}

#[test]
fn a_tool_whose_step_was_ended_drops_its_stroke() {
    let painting = || -> Vec<Box<dyn Tool>> {
        vec![
            Box::new(Pencil::new()),
            Box::new(Eraser::new()),
            Box::new(ShapeTool::new(ShapeKind::Ellipse, Style::Fill)),
            Box::new(FloodFill::new()),
        ]
    };
    // Undo, an extra end_step and a step begun inside the stroke all interrupt it, and so
    // does each event after them, until the tool has dropped the stroke. Pointer down drops
    // it quietly, see `pointer_down_after_an_undo_starts_a_new_stroke`.
    let interruptions: [fn(&mut Document); 3] = [
        |doc| {
            doc.undo().unwrap();
        },
        |doc| doc.end_step(),
        |doc| doc.begin_step(),
    ];
    for interrupt in interruptions {
        for (i, mut tool) in painting().into_iter().enumerate() {
            for event in [Move(5, 5), Up(5, 5), Cancel] {
                let mut f = fixture();
                let layer = f.rgba;
                let red = Color::Rgba(RED);
                f.run(tool.as_mut(), layer, red, NONE, &[Down(2, 2), Move(3, 4)])
                    .unwrap();
                interrupt(&mut f.doc);
                let step = f.doc.step_token();
                let result = f.run(tool.as_mut(), layer, red, NONE, &[event]);
                assert_eq!(result, Err(ToolError::Interrupted), "tool {i} {event:?}");
                assert!(!tool.is_active());
                assert_eq!(f.doc.step_token(), step);
                // The next stroke works again.
                f.doc.end_step();
                f.doc.end_step();
                f.run(tool.as_mut(), layer, red, NONE, &[Down(1, 1), Up(1, 1)])
                    .unwrap();
                assert!(!f.doc.is_step_open());
            }
        }
    }
}

/// Every painting tool, with a name for messages.
fn painting_tools() -> Vec<(&'static str, Box<dyn Tool>)> {
    vec![
        ("pencil", Box::new(Pencil::new())),
        ("eraser", Box::new(Eraser::new())),
        (
            "line",
            Box::new(ShapeTool::new(ShapeKind::Line, Style::Outline)),
        ),
        (
            "rectangle",
            Box::new(ShapeTool::new(ShapeKind::Rectangle, Style::Fill)),
        ),
        (
            "ellipse",
            Box::new(ShapeTool::new(ShapeKind::Ellipse, Style::Outline)),
        ),
        ("fill", Box::new(FloodFill::new())),
    ]
}

#[test]
fn a_stroke_notices_a_new_step_at_the_same_depth() {
    let blue = [0, 0, 255, 255];
    let dot = Span {
        y: 0,
        left: 15,
        right: 15,
    };
    let last = [Move(5, 3), Up(5, 3)];
    for (name, mut tool) in painting_tools() {
        for event in last {
            let mut doc = Document::new(20, 5).unwrap();
            let layer = doc.add_layer("l", Place::Top, PixelFormat::Rgba).unwrap();
            doc.clear_history();
            let mut selection = None;
            let red = Color::Rgba(RED);
            let mut ctx = Context::new(&mut doc, layer, 0, red, &mut selection);
            tool.pointer_down(&mut ctx, (2, 2), NONE).unwrap();
            tool.pointer_move(&mut ctx, (8, 4), NONE).unwrap();

            // The shell undoes the stroke and writes in a step of its own at the same depth.
            doc.undo().unwrap();
            let before = doc.clone();
            doc.begin_step();
            doc.write_spans(layer, 0, &[dot], &blue).unwrap();
            let step = doc.step_token();
            let written = doc.clone();

            let mut ctx = Context::new(&mut doc, layer, 0, red, &mut selection);
            let result = match event {
                Move(x, y) => tool.pointer_move(&mut ctx, (x, y), NONE),
                _ => tool.pointer_up(&mut ctx, (5, 3), NONE),
            };
            assert_eq!(result, Err(ToolError::Interrupted), "{name} {event:?}");
            assert!(!tool.is_active());
            assert_eq!(doc.step_token(), step, "{name} {event:?}");
            assert_eq!(doc, written, "{name} {event:?}");

            // The shell's step still holds its pixel, as one undo step.
            doc.end_step();
            assert!(!doc.is_step_open());
            let pixel = Rect {
                x: 15,
                y: 0,
                width: 1,
                height: 1,
            };
            assert_eq!(doc.read_rgba(layer, 0, pixel).unwrap().as_bytes(), blue);
            doc.undo().unwrap();
            assert_eq!(doc, before, "{name} {event:?}");
        }
    }
}

#[test]
fn pointer_down_after_an_undo_starts_a_new_stroke() {
    let red = Color::Rgba(RED);
    let at = Rect {
        x: 5,
        y: 1,
        width: 1,
        height: 1,
    };
    for (name, mut tool) in painting_tools() {
        // The shell undid the stroke, so no step is open.
        let mut f = fixture();
        let layer = f.rgba;
        f.run(tool.as_mut(), layer, red, NONE, &[Down(2, 2), Move(8, 4)])
            .unwrap();
        f.doc.undo().unwrap();
        f.run(tool.as_mut(), layer, red, NONE, &[Down(5, 1)])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(tool.is_active(), "{name}");
        f.run(tool.as_mut(), layer, red, NONE, &[Up(5, 1)]).unwrap();
        assert!(!tool.is_active());
        assert!(!f.doc.is_step_open(), "{name}");
        let pixel = f.doc.read_rgba(layer, 0, at).unwrap();
        let want = if name == "eraser" {
            [0; 4]
        } else {
            [255, 0, 0, 255]
        };
        assert_eq!(pixel.as_bytes(), want, "{name}");
        // The new stroke is one undo step.
        f.doc.undo().unwrap();
        assert!(
            f.doc.layer(layer).and_then(|l| l.cel(0)).is_none(),
            "{name}"
        );
        assert!(!f.doc.can_undo(), "{name}");

        // The shell began a step inside the stroke: the stroke's step is not the innermost
        // one, and pointer down leaves both steps open.
        let mut f = fixture();
        f.run(tool.as_mut(), layer, red, NONE, &[Down(2, 2), Move(8, 4)])
            .unwrap();
        f.doc.begin_step();
        let shell = f.doc.step_token();
        f.run(tool.as_mut(), layer, red, NONE, &[Down(5, 1), Up(5, 1)])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!tool.is_active());
        assert_eq!(f.doc.step_token(), shell, "{name}");
        f.doc.end_step();
        assert!(f.doc.is_step_open(), "{name}");
        f.doc.end_step();
        assert!(!f.doc.is_step_open(), "{name}");
    }
}

/// Whether `b` is the corner of an L from `a` to `c`.
fn corner(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> bool {
    let edge = |p: (i32, i32), q: (i32, i32)| p.0.abs_diff(q.0) + p.1.abs_diff(q.1) == 1;
    a.0.abs_diff(c.0) == 1 && a.1.abs_diff(c.1) == 1 && edge(a, b) && edge(b, c)
}

/// An event of a random session, including edits a shell should not make mid-stroke.
#[derive(Debug, Clone, Copy)]
enum Any {
    Event(Event),
    Undo,
    Lock,
}

fn any_event() -> impl Strategy<Value = Any> {
    prop_oneof![
        2 => point().prop_map(|(x, y)| Any::Event(Down(x, y))),
        6 => point().prop_map(|(x, y)| Any::Event(Move(x, y))),
        2 => point().prop_map(|(x, y)| Any::Event(Up(x, y))),
        1 => Just(Any::Event(Cancel)),
        1 => Just(Any::Undo),
        1 => Just(Any::Lock),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    /// The pixel-perfect pencil against a model of the rule in its docs: drop the middle of
    /// every L formed by the last two kept pixels and the next one.
    #[test]
    fn pixel_perfect_matches_its_model(
        points in vec((-3i32..15, -3i32..13), 1..25),
        selected in any::<bool>(),
        base in vec((0i32..12, 0i32..10), 0..6),
    ) {
        let mut f = fixture();
        let layer = f.indexed;
        for &(x, y) in &base {
            let mut pencil = Pencil::new();
            f.run(&mut pencil, layer, index(1), NONE, &[Down(x, y), Up(x + 2, y + 1)]).unwrap();
        }
        if selected {
            f.selection = Some(Selection::from_spans(octobit_core::ellipse((0, 0), (9, 7), Style::Fill)).unwrap());
        }
        let mut expect = f.pixels(layer);
        let mut kept: Vec<(i32, i32)> = Vec::new();
        for (n, &p) in points.iter().enumerate() {
            let from = if n == 0 { p } else { points[n - 1] };
            let on_canvas = |q: &(i32, i32)| (0..W as i32).contains(&q.0) && (0..H as i32).contains(&q.1);
            for c in octobit_core::line(from, p).filter(on_canvas) {
                if kept.last() == Some(&c) {
                    continue;
                }
                if kept.len() >= 2 && corner(kept[kept.len() - 2], kept[kept.len() - 1], c) {
                    kept.pop();
                }
                kept.push(c);
            }
        }
        for &(x, y) in &kept {
            if f.selection.as_ref().is_none_or(|s| s.contains(x, y)) {
                expect[(y * W as i32 + x) as usize] = 2;
            }
        }
        let mut pencil = Pencil::new();
        pencil.pixel_perfect = true;
        let mut events = vec![Down(points[0].0, points[0].1)];
        events.extend(points[1..].iter().map(|&(x, y)| Move(x, y)));
        let last = points[points.len() - 1];
        events.push(Up(last.0, last.1));
        f.run(&mut pencil, layer, index(2), NONE, &events).unwrap();
        prop_assert_eq!(f.pixels(layer), expect, "kept {:?}", kept);
    }

    /// An event that fails changes no pixel, and the stroke goes on as if it had not come.
    #[test]
    fn failed_events_leave_no_trace(
        kind in 0usize..5,
        size in (1..W, 1..H),
        down in point(),
        moves in vec(point(), 1..16),
    ) {
        let make = || -> Box<dyn Tool> {
            match kind {
                0 => Box::new(Pencil::new()),
                1 => {
                    let mut pencil = Pencil::new();
                    pencil.pixel_perfect = true;
                    Box::new(pencil)
                }
                2 => Box::new(ShapeTool::new(ShapeKind::Line, Style::Outline)),
                3 => Box::new(ShapeTool::new(ShapeKind::Rectangle, Style::Fill)),
                _ => Box::new(ShapeTool::new(ShapeKind::Ellipse, Style::Outline)),
            }
        };
        let (mut doc, layer) = solid(size.0, size.1);
        let mut other = doc.clone();
        let (mut tool, mut twin) = (make(), make());
        let (mut selection, mut none) = (None, None);
        let mut ctx = Context::new(&mut doc, layer, 0, index(1), &mut selection);
        let mut good = Context::new(&mut other, layer, 0, index(1), &mut none);
        if send(tool.as_mut(), &mut ctx, Down(down.0, down.1)).is_err() {
            return Ok(());
        }
        send(twin.as_mut(), &mut good, Down(down.0, down.1)).unwrap();
        let mut last = down;
        // The picture that redrawing only what the updates name gives.
        let picture = |doc: &Document, rect| doc.composite(0, rect).unwrap();
        let mut shown = picture(ctx.document, canvas());
        for (x, y) in moves {
            let before = cel(ctx.document, layer);
            match send(tool.as_mut(), &mut ctx, Move(x, y)) {
                Ok(update) => {
                    last = (x, y);
                    send(twin.as_mut(), &mut good, Move(x, y)).unwrap();
                    for change in update.changes {
                        if let Change::Pixels { rect, .. } = change {
                            let part = picture(ctx.document, rect);
                            for (dx, dy) in (0..rect.height).flat_map(|y| (0..rect.width).map(move |x| (x, y))) {
                                shown.set(rect.x + dx, rect.y + dy, part.get(dx, dy).unwrap()).unwrap();
                            }
                        }
                    }
                    prop_assert_eq!(&shown, &picture(ctx.document, canvas()));
                }
                Err(_) => prop_assert_eq!(cel(ctx.document, layer), before),
            }
        }
        send(tool.as_mut(), &mut ctx, Up(last.0, last.1)).unwrap();
        send(twin.as_mut(), &mut good, Up(last.0, last.1)).unwrap();
        prop_assert_eq!(cel(&doc, layer), cel(&other, layer));
    }

    /// Any sequence of events, with undo and locking in between, never panics, and cancel
    /// or pointer up always ends the stroke.
    #[test]
    fn any_session_ends_cleanly(
        kind in 0usize..8,
        events in vec(any_event(), 1..24),
        rgba in any::<bool>(),
    ) {
        let mut f = fixture();
        let (layer, color) = if rgba { (f.rgba, Color::Rgba(RED)) } else { (f.indexed, index(2)) };
        let mut tool: Box<dyn Tool> = match kind {
            0 => Box::new(Pencil::new()),
            1 => {
                let mut pencil = Pencil::new();
                pencil.pixel_perfect = true;
                Box::new(pencil)
            }
            2 => Box::new(Eraser::new()),
            3 => Box::new(ShapeTool::new(ShapeKind::Ellipse, Style::Outline)),
            4 => Box::new(ShapeTool::new(ShapeKind::Rectangle, Style::Fill)),
            5 => Box::new(FloodFill::new()),
            6 => Box::new(MagicWand::new()),
            _ => Box::new(SelectTool::new(SelectShape::Lasso, SelectionMode::Add)),
        };
        for event in events {
            match event {
                Any::Event(event) => {
                    let _ = f.run(tool.as_mut(), layer, color, NONE, &[event]);
                }
                Any::Undo => {
                    let _ = f.doc.undo();
                }
                Any::Lock => {
                    let locked = f.doc.layer(layer).is_some_and(|l| l.locked());
                    let _ = f.doc.set_locked(layer, !locked);
                }
            }
        }
        let _ = f.run(tool.as_mut(), layer, color, NONE, &[Cancel]);
        let _ = f.run(tool.as_mut(), layer, color, NONE, &[Up(0, 0)]);
        prop_assert!(!tool.is_active());
    }
}

#[test]
fn shapes_and_selections_between_extreme_points() {
    let (lo, hi) = (i32::MIN, i32::MAX);
    let center = Modifiers::new().with_from_center(true).with_constrain(true);
    for kind in [ShapeKind::Line, ShapeKind::Rectangle, ShapeKind::Ellipse] {
        for style in [Style::Fill, Style::Outline] {
            for modifiers in [NONE, center] {
                let mut f = fixture();
                let layer = f.rgba;
                let mut tool = ShapeTool::new(kind, style);
                let events = [Down(lo, lo), Move(hi, hi), Move(hi, lo), Up(lo, hi)];
                f.run(&mut tool, layer, Color::Rgba(RED), modifiers, &events)
                    .unwrap();
                assert!(!f.doc.is_step_open());
            }
        }
    }
    for shape in [
        SelectShape::Rectangle,
        SelectShape::Ellipse,
        SelectShape::Lasso,
    ] {
        let mut f = fixture();
        let layer = f.indexed;
        let mut tool = SelectTool::new(shape, SelectionMode::Add);
        let events = [Down(lo, lo), Move(hi, lo), Move(hi, hi), Up(lo, hi)];
        f.run(&mut tool, layer, index(1), center, &events).unwrap();
        assert!(f.selection.is_some());
    }
}
