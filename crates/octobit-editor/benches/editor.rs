//! A long pencil stroke on a 2048x2048 canvas, through the editor and straight through the
//! tool, to show what the facade adds, and a magic wand pick of a dither, whose selection
//! history keeps one bit per pixel.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use octobit_core::{Document, LayerId, Palette, PixelFormat, Place, Rect, Rgba8};
use octobit_editor::Editor;
use octobit_tools::{Color, Context, MagicWand, Modifiers, Pencil, Tool};

const SIZE: u32 = 2048;
const MOVES: i32 = 2000;

/// An empty indexed 2048x2048 document with one layer.
fn document() -> (Document, LayerId) {
    let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(0, 0, 0)]).unwrap();
    let mut doc = Document::with_palette(SIZE, SIZE, palette, Some(0)).unwrap();
    let layer = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.clear_history();
    (doc, layer)
}

/// 2001 points across the canvas in a zigzag, as in the `octobit-tools` benchmark.
fn path() -> Vec<(i32, i32)> {
    (0..=MOVES)
        .map(|i| (24 + i, 1024 + (i % 64) * 4 - 128))
        .collect()
}

fn stroke(c: &mut Criterion) {
    let (doc, layer) = document();
    let points = path();
    let none = Modifiers::new();
    let (&first, rest) = points.split_first().unwrap();
    let last = *points.last().unwrap();
    let mut group = c.benchmark_group("pencil, 2000 moves on 2048x2048");

    group.bench_function("tool", |b| {
        b.iter_batched(
            || doc.clone(),
            |mut doc| {
                let mut selection = None;
                let mut ctx = Context::new(&mut doc, layer, 0, Color::Index(1), &mut selection);
                let mut pencil = Pencil::new();
                pencil.pointer_down(&mut ctx, first, none).unwrap();
                for &p in rest {
                    black_box(pencil.pointer_move(&mut ctx, p, none).unwrap());
                }
                pencil.pointer_up(&mut ctx, last, none).unwrap();
                doc
            },
            BatchSize::LargeInput,
        );
    });

    group.bench_function("editor", |b| {
        b.iter_batched(
            || {
                let mut editor = Editor::new(doc.clone());
                editor.set_color(Color::Index(1)).unwrap();
                editor
            },
            |mut editor| {
                editor.pointer_down(first, none).unwrap();
                for &p in rest {
                    black_box(editor.pointer_move(p, none).unwrap());
                }
                editor.pointer_up(last, none).unwrap();
                editor
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn dither(c: &mut Criterion) {
    let (mut doc, layer) = document();
    let size = SIZE as usize;
    let pixels: Vec<u8> = (0..size * size)
        .map(|i| u8::from((i / size + i % size).is_multiple_of(2)))
        .collect();
    let all = Rect {
        x: 0,
        y: 0,
        width: SIZE,
        height: SIZE,
    };
    doc.write_indexed(layer, 0, all, &pixels, None).unwrap();
    let mut editor = Editor::new(doc);
    let mut wand = MagicWand::new();
    wand.contiguous = false;
    editor.set_tool(wand).unwrap();
    let none = Modifiers::new();
    let mut group = c.benchmark_group("magic wand on a 2048x2048 dither");
    // Each pick swaps between the two colors, so every pick is a step.
    let mut at = 0;
    group.bench_function("pick", |b| {
        b.iter(|| {
            at = 1 - at;
            editor.pointer_down((at, 0), none).unwrap();
            black_box(editor.pointer_up((at, 0), none).unwrap());
        });
    });
    group.bench_function("undo and redo", |b| {
        b.iter(|| {
            black_box(editor.undo().unwrap());
            black_box(editor.redo().unwrap());
        });
    });
    group.finish();
}

criterion_group!(benches, stroke, dither);
criterion_main!(benches);
