//! Shape previews: a drag with any number of moves leaves the document as drawing the final
//! shape once would, as one undo step, and cancel and undo give back the start.

use octobit_core::{
    Change, Document, LayerId, Mask, Palette, PixelFormat, Place, Rect, Rgba8, Selection, Span,
    Style, ellipse, rectangle,
};
use octobit_tools::{Color, Context, Modifiers, ShapeKind, ShapeTool, Tool, ToolError};
use proptest::collection::vec;
use proptest::prelude::*;

const RED: Rgba8 = Rgba8::opaque(255, 0, 0);

/// A document with an indexed and an RGBA layer, and a palette with a transparent index if
/// `transparent`.
fn document(width: u32, height: u32, transparent: bool) -> (Document, LayerId, LayerId) {
    let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(0, 0, 0), RED]).unwrap();
    let index = transparent.then_some(0);
    let mut doc = Document::with_palette(width, height, palette, index).unwrap();
    let indexed = doc
        .add_layer("indexed", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let rgba = doc
        .add_layer("rgba", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.clear_history();
    (doc, indexed, rgba)
}

fn canvas(doc: &Document) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: doc.width(),
        height: doc.height(),
    }
}

/// The pixels of `layer` on the canvas.
fn pixels(doc: &Document, layer: LayerId) -> Vec<u8> {
    match doc.layer(layer).and_then(|l| l.format()) {
        Some(PixelFormat::Indexed) => doc
            .read_indexed(layer, 0, canvas(doc))
            .unwrap()
            .pixels()
            .to_vec(),
        _ => doc
            .read_rgba(layer, 0, canvas(doc))
            .unwrap()
            .as_bytes()
            .to_vec(),
    }
}

/// The position and size of the cel of `layer` in frame 0, and all its pixels.
fn cel(doc: &Document, layer: LayerId) -> Option<(i32, i32, u32, u32, Vec<u8>)> {
    let cel = doc.layer(layer)?.cel(0)?;
    let bytes = cel.image().bytes().to_vec();
    Some((cel.x(), cel.y(), cel.width(), cel.height(), bytes))
}

/// The corners of a shape dragged from `from` to `to`, worked out separately from the tool.
fn corners(
    kind: ShapeKind,
    from: (i32, i32),
    to: (i32, i32),
    modifiers: Modifiers,
) -> ((i32, i32), (i32, i32)) {
    let mut to = (i64::from(to.0), i64::from(to.1));
    let from64 = (i64::from(from.0), i64::from(from.1));
    if modifiers.constrain && kind != ShapeKind::Line {
        let side = (to.0 - from64.0).abs().max((to.1 - from64.1).abs());
        let toward = |a: i64, b: i64| if b < a { a - side } else { a + side };
        to = (toward(from64.0, to.0), toward(from64.1, to.1));
    }
    let a = if modifiers.from_center {
        (2 * from64.0 - to.0, 2 * from64.1 - to.1)
    } else {
        from64
    };
    let fit = |v: i64| i32::try_from(v.clamp(i32::MIN.into(), i32::MAX.into())).unwrap();
    ((fit(a.0), fit(a.1)), (fit(to.0), fit(to.1)))
}

/// Draws the shape once on `doc` with one masked write of the whole canvas, in one step.
fn draw_once(
    doc: &mut Document,
    layer: LayerId,
    color: Color,
    shape: (ShapeKind, Style),
    corners: ((i32, i32), (i32, i32)),
    selection: Option<&Selection>,
) {
    let area = canvas(doc);
    let (width, height) = (area.width as i32, area.height as i32);
    let (a, b) = corners;
    let spans: Vec<Span> = match shape.0 {
        ShapeKind::Line => octobit_core::line(a, b)
            .filter(|&(x, y)| (0..width).contains(&x) && (0..height).contains(&y))
            .map(|(x, y)| Span {
                y,
                left: x,
                right: x,
            })
            .collect(),
        ShapeKind::Rectangle => rectangle(a, b, shape.1).clip(area).collect(),
        _ => ellipse(a, b, shape.1).clip(area).collect(),
    };
    let mut mask = Mask::from_spans(area.width, area.height, spans).unwrap();
    if let Some(selection) = selection {
        mask.intersect(&selection.to_mask(area).unwrap()).unwrap();
    }
    let n = (area.width * area.height) as usize;
    doc.begin_step();
    match color {
        Color::Index(i) => doc.write_indexed(layer, 0, area, &vec![i; n], Some(&mask)),
        Color::Rgba(c) => {
            doc.write_rgba(layer, 0, area, &[c.r, c.g, c.b, c.a].repeat(n), Some(&mask))
        }
    }
    .unwrap();
    doc.end_step();
}

/// Runs one event and checks that every changed pixel lies in a reported change.
fn event(
    doc: &mut Document,
    selection: &mut Option<Selection>,
    layer: LayerId,
    color: Color,
    run: impl FnOnce(&mut Context<'_>) -> Result<octobit_tools::Update, ToolError>,
) -> Result<(), ToolError> {
    let before = pixels(doc, layer);
    let update = run(&mut Context::new(doc, layer, 0, color, selection))?;
    let after = pixels(doc, layer);
    let bpp = before.len() / (doc.width() * doc.height()) as usize;
    let width = doc.width() as usize;
    for (i, (old, new)) in before.chunks(bpp).zip(after.chunks(bpp)).enumerate() {
        if old != new {
            let (x, y) = ((i % width) as u32, (i / width) as u32);
            let covered = update.changes.iter().any(|c| {
                matches!(c, Change::Pixels { layer: l, rect, .. } if *l == layer
                    && rect.x <= x && x < rect.x + rect.width
                    && rect.y <= y && y < rect.y + rect.height)
            });
            assert!(covered, "({x}, {y}) changed outside {:?}", update.changes);
        }
    }
    Ok(())
}

/// The setup of one drag.
#[derive(Debug, Clone)]
struct Drag {
    kind: ShapeKind,
    style: Style,
    rgba: bool,
    empty: bool,
    modifiers: Modifiers,
    from: (i32, i32),
    moves: Vec<(i32, i32)>,
}

/// Drags on `doc` and checks the result against drawing the final shape once, then undo,
/// and the same drag cancelled.
fn check(
    mut doc: Document,
    layers: (LayerId, LayerId),
    mut selection: Option<Selection>,
    drag: &Drag,
) {
    let (layer, color) = match (drag.rgba, drag.empty) {
        (true, false) => (layers.1, Color::Rgba(RED)),
        (true, true) => (layers.1, Color::Rgba(Rgba8::TRANSPARENT)),
        (false, false) => (layers.0, Color::Index(2)),
        (false, true) => (layers.0, Color::Index(0)),
    };
    let start = doc.clone();
    let m = drag.modifiers;
    let mut tool = ShapeTool::new(drag.kind, drag.style);
    let mut s = selection.clone();
    event(&mut doc, &mut s, layer, color, |c| {
        tool.pointer_down(c, drag.from, m)
    })
    .unwrap();
    for &p in &drag.moves {
        event(&mut doc, &mut s, layer, color, |c| {
            tool.pointer_move(c, p, m)
        })
        .unwrap();
    }
    let last = drag.moves.last().copied().unwrap_or(drag.from);
    event(&mut doc, &mut s, layer, color, |c| {
        tool.pointer_up(c, last, m)
    })
    .unwrap();
    assert_eq!(doc.step_token(), start.step_token());
    assert!(!tool.is_active());

    let mut once = start.clone();
    let shape = (drag.kind, drag.style);
    let ends = corners(drag.kind, drag.from, last, m);
    draw_once(&mut once, layer, color, shape, ends, selection.as_ref());
    // Cels are cropped when the outermost step ends.
    let mut before = start.clone();
    let shell = doc.is_step_open();
    if shell {
        doc.end_step();
        once.end_step();
        before.end_step();
        before.undo().unwrap();
    }
    assert_eq!(cel(&doc, layer), cel(&once, layer), "{drag:?}");
    assert_eq!(pixels(&doc, layer), pixels(&once, layer));

    // Exactly one undo step, and none if nothing changed. The step of a shell always
    // changed something.
    if shell || cel(&doc, layer) != cel(&before, layer) {
        doc.undo().unwrap();
    }
    assert_eq!(cel(&doc, layer), cel(&before, layer));
    assert_eq!(pixels(&doc, layer), pixels(&before, layer));
    assert_eq!(doc.can_undo(), before.can_undo());

    // The same drag cancelled before pointer up.
    let mut doc = start.clone();
    let mut tool = ShapeTool::new(drag.kind, drag.style);
    event(&mut doc, &mut selection, layer, color, |c| {
        tool.pointer_down(c, drag.from, m)
    })
    .unwrap();
    for &p in &drag.moves {
        event(&mut doc, &mut selection, layer, color, |c| {
            tool.pointer_move(c, p, m)
        })
        .unwrap();
    }
    event(&mut doc, &mut selection, layer, color, |c| tool.cancel(c)).unwrap();
    assert_eq!(doc, start);
    assert_eq!(doc.step_token(), start.step_token());
}

fn point() -> impl Strategy<Value = (i32, i32)> {
    prop_oneof![
        8 => (-4i32..16, -4i32..14),
        1 => (-100i32..100, -100i32..100),
    ]
}

fn drag() -> impl Strategy<Value = Drag> {
    (
        prop::sample::select(vec![
            ShapeKind::Line,
            ShapeKind::Rectangle,
            ShapeKind::Ellipse,
        ]),
        any::<bool>(),
        any::<bool>(),
        prop::bool::weighted(0.15),
        any::<bool>(),
        any::<bool>(),
        point(),
        vec(point(), 0..14),
    )
        .prop_map(
            |(kind, fill, rgba, empty, constrain, center, from, moves)| Drag {
                kind,
                style: if fill { Style::Fill } else { Style::Outline },
                rgba,
                empty,
                modifiers: Modifiers::new()
                    .with_constrain(constrain)
                    .with_from_center(center),
                from,
                moves,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn a_drag_ends_as_drawing_the_shape_once(
        drag in drag(),
        base in vec((0i32..12, 0i32..10, 0i32..4), 0..5),
        selected in any::<bool>(),
        shell_step in prop::bool::weighted(0.2),
    ) {
        let (mut doc, indexed, rgba) = document(12, 10, true);
        // Pixels to draw over, some of them in the drag's color.
        for &(x, y, v) in &base {
            let spans = [Span { y, left: x, right: (x + v).min(11) }];
            let n = spans[0].len() as usize;
            let index = if v == 3 { 2 } else { 1 };
            doc.write_spans(indexed, 0, &spans, &vec![index; n]).unwrap();
            let color = if v == 3 { [255, 0, 0, 255] } else { [0, 0, 0, 255] };
            doc.write_spans(rgba, 0, &spans, &color.repeat(n)).unwrap();
        }
        doc.clear_history();
        let selection = selected
            .then(|| Selection::from_spans(ellipse((1, 1), (9, 8), Style::Fill)).unwrap());
        if shell_step {
            // A shell may run the tool inside a step of its own.
            doc.begin_step();
            doc.write_spans(rgba, 0, &[Span { y: 9, left: 0, right: 0 }], &[1, 2, 3, 255])
                .unwrap();
        }
        check(doc, (indexed, rgba), selection, &drag);
    }

    #[test]
    fn a_drag_without_a_transparent_index_ends_as_drawing_once(
        drag in drag(),
        selected in any::<bool>(),
    ) {
        let (mut doc, indexed, rgba) = document(12, 10, false);
        // The indexed cel covers the canvas, so shapes on it need no empty pixels.
        doc.write_spans(indexed, 0, &[Span { y: 0, left: 0, right: 11 }], &[1; 12])
            .unwrap();
        for y in 1..10 {
            doc.write_spans(indexed, 0, &[Span { y, left: 0, right: 11 }], &[0; 12])
                .unwrap();
        }
        doc.clear_history();
        let drag = Drag { empty: false, ..drag };
        let selection = selected
            .then(|| Selection::from_spans(rectangle((2, 0), (20, 6), Style::Fill)).unwrap());
        check(doc, (indexed, rgba), selection, &drag);
    }
}

/// A drag on a 300x300 canvas whose moves swap between a shape of up to 64 Ki pixels and a
/// small one, so a filled shape soon makes the step hold more than twice the shape and
/// 64 Ki more, and the preview redraws.
fn big_drag() -> impl Strategy<Value = Drag> {
    let far = (180i32..310, 180i32..310);
    let near = (-10i32..60, -10i32..60);
    (
        prop::sample::select(vec![
            ShapeKind::Line,
            ShapeKind::Rectangle,
            ShapeKind::Ellipse,
        ]),
        prop::bool::weighted(0.8),
        any::<bool>(),
        prop::bool::weighted(0.1),
        any::<bool>(),
        (0i32..40, 0i32..40),
        vec((far, near), 1..5),
    )
        .prop_map(|(kind, fill, rgba, empty, constrain, from, pairs)| Drag {
            kind,
            style: if fill { Style::Fill } else { Style::Outline },
            rgba,
            empty,
            modifiers: Modifiers::new().with_constrain(constrain),
            from,
            moves: pairs.into_iter().flat_map(|(a, b)| [a, b]).collect(),
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn a_big_drag_that_redraws_ends_as_drawing_once(
        drag in big_drag(),
        selected in prop::bool::weighted(0.25),
    ) {
        let (doc, indexed, rgba) = document(300, 300, true);
        let selection = selected
            .then(|| Selection::from_spans(ellipse((10, 10), (280, 260), Style::Fill)).unwrap());
        check(doc, (indexed, rgba), selection, &drag);
    }
}

#[test]
fn a_long_drag_on_a_big_canvas_ends_as_drawing_once() {
    // Big jumps on a 300x300 canvas make the step large enough to be redrawn several times.
    for (kind, style) in [
        (ShapeKind::Ellipse, Style::Fill),
        (ShapeKind::Rectangle, Style::Outline),
        (ShapeKind::Line, Style::Outline),
    ] {
        for rgba in [false, true] {
            let (doc, indexed, layer) = document(300, 300, true);
            let moves = (0..40)
                .map(|i| {
                    if i % 2 == 0 {
                        (290 - i, 280)
                    } else {
                        (40 + i * 3, 30 + i)
                    }
                })
                .chain([(150, 150), (151, 151), (152, 150)])
                .collect();
            let drag = Drag {
                kind,
                style,
                rgba,
                empty: false,
                modifiers: Modifiers::new(),
                from: (5, 5),
                moves,
            };
            check(doc, (indexed, layer), None, &drag);
        }
    }
}

#[test]
fn a_failed_preview_keeps_the_last_shape_and_retries() {
    // Without a transparent index the indexed cel cannot grow past the pixels a shape covers.
    let (mut doc, indexed, _) = document(8, 8, false);
    doc.write_spans(
        indexed,
        0,
        &[Span {
            y: 0,
            left: 0,
            right: 3,
        }],
        &[1; 4],
    )
    .unwrap();
    let mut selection = None;
    let mut tool = ShapeTool::new(ShapeKind::Line, Style::Outline);
    let none = Modifiers::new();
    let mut ctx = Context::new(&mut doc, indexed, 0, Color::Index(2), &mut selection);
    tool.pointer_down(&mut ctx, (0, 0), none).unwrap();
    tool.pointer_move(&mut ctx, (2, 0), none).unwrap();
    // A line down from the cel would need empty pixels next to it.
    let failed = tool.pointer_move(&mut ctx, (2, 2), none);
    assert!(matches!(failed, Err(ToolError::Document(_))), "{failed:?}");
    assert!(tool.is_active());
    // A move to the same point tries again instead of keeping a partial preview.
    assert!(tool.pointer_move(&mut ctx, (2, 2), none).is_err());
    tool.pointer_up(&mut ctx, (3, 0), none).unwrap();
    let row = doc
        .read_indexed(
            indexed,
            0,
            Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 1,
            },
        )
        .unwrap();
    assert_eq!(row.pixels(), [2, 2, 2, 2]);
}
