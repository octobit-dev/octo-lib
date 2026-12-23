//! Benchmarks on a 2048x2048 canvas: a long pencil stroke, flood fill, shape previews and
//! a lasso.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use octobit_core::{Document, LayerId, Palette, PixelFormat, Place, Rgba8, Style};
use octobit_tools::{
    Color, Context, FloodFill, Modifiers, Pencil, SelectShape, SelectTool, SelectionMode,
    ShapeKind, ShapeTool, Tool,
};

const SIZE: u32 = 2048;
const MOVES: i32 = 2000;

fn palette() -> Palette {
    Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(0, 0, 0),
        Rgba8::opaque(255, 0, 77),
    ])
    .unwrap()
}

/// An empty indexed 2048x2048 document with one layer.
fn document() -> (Document, LayerId) {
    let mut doc = Document::with_palette(SIZE, SIZE, palette(), Some(0)).unwrap();
    let layer = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    (doc, layer)
}

/// Runs one stroke of the tool through `points`.
fn stroke(tool: &mut dyn Tool, doc: &mut Document, layer: LayerId, points: &[(i32, i32)]) {
    let mut selection = None;
    let mut ctx = Context::new(doc, layer, 0, Color::Index(1), &mut selection);
    let none = Modifiers::default();
    let (first, rest) = points.split_first().unwrap();
    tool.pointer_down(&mut ctx, *first, none).unwrap();
    for &p in rest {
        black_box(tool.pointer_move(&mut ctx, p, none).unwrap());
    }
    tool.pointer_up(&mut ctx, *points.last().unwrap(), none)
        .unwrap();
}

/// 2001 points across the canvas in a zigzag, 1 to 4 pixels apart, with a jump of 252
/// pixels every 64 moves.
fn path() -> Vec<(i32, i32)> {
    (0..=MOVES)
        .map(|i| (24 + i, 1024 + (i % 64) * 4 - 128))
        .collect()
}

fn pencil(c: &mut Criterion) {
    let (doc, layer) = document();
    let points = path();
    for (name, pixel_perfect) in [
        ("pencil, 2000 moves on 2048x2048", false),
        ("pencil pixel-perfect, 2000 moves on 2048x2048", true),
    ] {
        c.bench_function(name, |b| {
            b.iter_batched(
                || doc.clone(),
                |mut doc| {
                    let mut pencil = Pencil::new();
                    pencil.pixel_perfect = pixel_perfect;
                    stroke(&mut pencil, &mut doc, layer, &points);
                    doc
                },
                BatchSize::LargeInput,
            );
        });
    }
}

fn fill(c: &mut Criterion) {
    // A grid of circle outlines: the background is one area around 256 holes.
    let (mut doc, layer) = document();
    let mut circles = ShapeTool::new(ShapeKind::Ellipse, Style::Outline);
    for row in 0..16 {
        for column in 0..16 {
            let (x, y) = (column * 128 + 8, row * 128 + 8);
            stroke(&mut circles, &mut doc, layer, &[(x, y), (x + 111, y + 111)]);
        }
    }
    for (name, contiguous) in [
        ("flood fill contiguous, 2048x2048", true),
        ("flood fill global, 2048x2048", false),
    ] {
        c.bench_function(name, |b| {
            b.iter_batched(
                || doc.clone(),
                |mut doc| {
                    let mut fill = FloodFill::new();
                    fill.contiguous = contiguous;
                    stroke(&mut fill, &mut doc, layer, &[(0, 0)]);
                    doc
                },
                BatchSize::LargeInput,
            );
        });
    }
}

/// Moves per measured drag in the preview benchmarks.
const PREVIEW_MOVES: i32 = 64;

fn shapes(c: &mut Criterion) {
    let mut group = c.benchmark_group("shape preview");
    group.sample_size(10);
    // A near-canvas ellipse dragged from (10, 10): each iteration starts with the shape at
    // (2000, 2000) on screen and runs 64 moves, so the time per move is the time / 64.
    // Small steps shrink it by one pixel per move; big jumps switch between two large shapes.
    // Growing starts with the shape at (10, 10) and grows it by 31 pixels per move, so the
    // cel grows with it.
    let small: Vec<(i32, i32)> = (1..=PREVIEW_MOVES).map(|i| (2000 - i, 2000 - i)).collect();
    let big: Vec<(i32, i32)> = (1..=PREVIEW_MOVES)
        .map(|i| {
            if i % 2 == 0 {
                (2000, 2000)
            } else {
                (1200, 1700)
            }
        })
        .collect();
    let growing: Vec<(i32, i32)> = (1..=PREVIEW_MOVES)
        .map(|i| (10 + i * 31, 10 + i * 31))
        .collect();
    for format in [PixelFormat::Indexed, PixelFormat::Rgba] {
        let mut doc = Document::with_palette(SIZE, SIZE, palette(), Some(0)).unwrap();
        let layer = doc.add_layer("ink", Place::Top, format).unwrap();
        let color = match format {
            PixelFormat::Indexed => Color::Index(1),
            _ => Color::Rgba(Rgba8::opaque(255, 0, 77)),
        };
        for style in [Style::Fill, Style::Outline] {
            let none = Modifiers::new();
            let mut tool = ShapeTool::new(ShapeKind::Ellipse, style);
            let mut started = doc.clone();
            let mut selection = None;
            let mut ctx = Context::new(&mut started, layer, 0, color, &mut selection);
            tool.pointer_down(&mut ctx, (10, 10), none).unwrap();
            let start = (started.clone(), tool.clone());
            let mut ctx = Context::new(&mut started, layer, 0, color, &mut selection);
            tool.pointer_move(&mut ctx, (2000, 2000), none).unwrap();
            let dragging = (started, tool);
            for (motion, from, moves) in [
                ("small steps", &dragging, &small),
                ("big jumps", &dragging, &big),
                ("growing", &start, &growing),
            ] {
                let name = format!("{format:?} {style:?} ellipse on 2048x2048, 64 moves, {motion}");
                group.bench_function(name, |b| {
                    b.iter_batched(
                        || from.clone(),
                        |(mut doc, mut tool)| {
                            let mut selection = None;
                            let mut ctx = Context::new(&mut doc, layer, 0, color, &mut selection);
                            for &p in moves.iter() {
                                black_box(tool.pointer_move(&mut ctx, p, none).unwrap());
                            }
                            (doc, tool)
                        },
                        BatchSize::LargeInput,
                    );
                });
            }
        }
    }
    group.finish();
}

fn lasso(c: &mut Criterion) {
    // The lasso builds its polygon again on every move, so this grows with the square of
    // the moves.
    let (doc, layer) = document();
    let points: Vec<(i32, i32)> = (0..=MOVES)
        .map(|i| (1024 + (i % 400) * 2, 24 + i / 2))
        .collect();
    let mut group = c.benchmark_group("lasso");
    group.sample_size(10);
    group.bench_function("lasso, 2000 moves on 2048x2048", |b| {
        b.iter_batched(
            || doc.clone(),
            |mut doc| {
                let mut tool = SelectTool::new(SelectShape::Lasso, SelectionMode::Replace);
                stroke(&mut tool, &mut doc, layer, &points);
                doc
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

criterion_group!(benches, pencil, fill, shapes, lasso);
criterion_main!(benches);
