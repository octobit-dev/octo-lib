//! A long pencil stroke on a 2048x2048 canvas, through the editor and straight through the
//! tool, to show what the facade adds, and a magic wand pick of a dither, whose selection
//! history keeps one bit per pixel. The `log` groups show what recording the history log adds
//! to the calls that make a step, and what starting and saving a log take.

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

#[cfg(feature = "octo")]
mod log {
    use octobit_core::Style;
    use octobit_core::octo::Info;
    use octobit_core::octo::history::Session;
    use octobit_tools::{FloodFill, ShapeKind, ShapeTool};

    use super::*;

    const NONE: Modifiers = Modifiers::new();
    const ALL: Rect = Rect {
        x: 0,
        y: 0,
        width: SIZE,
        height: SIZE,
    };

    /// An editor of `doc` with the visible color, which records or not.
    fn editor(doc: &Document, record: bool) -> Editor {
        let mut editor = Editor::new(doc.clone());
        editor.set_color(Color::Index(1)).unwrap();
        if record {
            editor
                .start_recording(&Info::default(), Session::default())
                .unwrap();
        }
        editor
    }

    /// Times `run` on an editor that `setup` prepared, with and without recording.
    fn both(
        c: &mut Criterion,
        name: &str,
        doc: &Document,
        setup: impl Fn(&mut Editor),
        run: impl Fn(&mut Editor),
    ) {
        let mut group = c.benchmark_group(format!("log, {name}"));
        group.sample_size(20);
        for (id, record) in [("off", false), ("on", true)] {
            group.bench_function(id, |b| {
                b.iter_batched(
                    || {
                        let mut editor = editor(doc, record);
                        setup(&mut editor);
                        editor
                    },
                    |mut editor| {
                        run(&mut editor);
                        editor
                    },
                    BatchSize::PerIteration,
                );
            });
        }
        group.finish();
    }

    /// Noise, which does not compress.
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 1u32;
        let next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        std::iter::repeat_with(next).take(len).collect()
    }

    /// The call that ends a stroke of 2000 moves, which records it.
    pub fn strokes(c: &mut Criterion) {
        let points = path();
        let (&first, rest) = points.split_first().unwrap();
        let last = *points.last().unwrap();
        let (empty, layer) = document();
        let mut full = empty.clone();
        let pixels = noise((SIZE * SIZE) as usize);
        let pixels: Vec<u8> = pixels.iter().map(|p| p & 1).collect();
        full.write_indexed(layer, 0, ALL, &pixels, None).unwrap();
        let mut layers = empty.clone();
        for _ in 0..7 {
            layers
                .add_layer("more", Place::Top, PixelFormat::Indexed)
                .unwrap();
        }
        for (name, doc) in [
            ("an empty layer", &empty),
            ("a full cel", &full),
            ("8 layers", &layers),
        ] {
            both(
                c,
                &format!("pointer up after 2000 moves on {name}"),
                doc,
                |editor| {
                    editor.pointer_down(first, NONE).unwrap();
                    for &p in rest {
                        editor.pointer_move(p, NONE).unwrap();
                    }
                },
                |editor| drop(black_box(editor.pointer_up(last, NONE).unwrap())),
            );
        }
    }

    pub fn fill(c: &mut Criterion) {
        let (doc, _) = document();
        let fill = |editor: &mut Editor| {
            editor.pointer_down((5, 5), NONE).unwrap();
            black_box(editor.pointer_up((5, 5), NONE).unwrap());
        };
        let tool = |editor: &mut Editor| drop(editor.set_tool(FloodFill::new()).unwrap());
        both(c, "fill 2048x2048", &doc, tool, fill);
        let filled = |editor: &mut Editor| {
            tool(editor);
            fill(editor);
        };
        both(c, "undo of that fill", &doc, filled, |editor| {
            black_box(editor.undo().unwrap());
        });
    }

    /// The stroke that takes the entries past 256 KiB, so they are compressed.
    pub fn segment(c: &mut Criterion) {
        let palette = Palette::new(vec![Rgba8::opaque(9, 9, 9); 256]).unwrap();
        let mut doc = Document::with_palette(SIZE, SIZE, palette, None).unwrap();
        let layer = doc
            .add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap();
        doc.write_indexed(layer, 0, ALL, &vec![0; (SIZE * SIZE) as usize], None)
            .unwrap();
        let setup = |editor: &mut Editor| {
            let area = Rect { height: 127, ..ALL };
            let bytes = noise((SIZE * 127) as usize);
            editor
                .edit(move |doc| doc.write_indexed(layer, 0, area, &bytes, None))
                .unwrap();
            let bar = ShapeTool::new(ShapeKind::Rectangle, Style::Fill);
            editor.set_tool(bar).unwrap();
            editor.pointer_down((0, 600), NONE).unwrap();
            editor.pointer_move((2000, 601), NONE).unwrap();
        };
        both(c, "pointer up that ends a segment", &doc, setup, |editor| {
            black_box(editor.pointer_up((2000, 601), NONE).unwrap());
        });
    }

    /// Small steps in a document with many layers, frames and cels.
    pub fn many(c: &mut Criterion) {
        let (mut doc, _) = document();
        doc.resize_canvas(64, 64, 0, 0).unwrap();
        let dot = Rect {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        };
        for _ in 1..100 {
            doc.add_frame(0).unwrap();
        }
        for _ in 1..1000 {
            let layer = doc
                .add_layer("more", Place::Top, PixelFormat::Indexed)
                .unwrap();
            doc.write_indexed(layer, 0, dot, &[1], None).unwrap();
            for frame in 1..100 {
                doc.link_cel(layer, 0, frame).unwrap();
            }
        }
        doc.clear_history();
        let none = |_: &mut Editor| {};
        let name = "a dot with 1000 layers and 100 frames";
        both(c, name, &doc, none, |editor| {
            editor.pointer_down((9, 9), NONE).unwrap();
            black_box(editor.pointer_up((9, 9), NONE).unwrap());
        });
        let name = "opacity of 1000 layers and 100 frames";
        both(c, name, &doc, none, |editor| {
            let all = |doc: &mut Document| {
                let mut changes = Vec::new();
                for layer in doc.roots().to_vec() {
                    changes.extend(doc.set_opacity(layer, 90)?);
                }
                Ok(changes)
            };
            black_box(editor.edit(all).unwrap());
        });
    }

    pub fn save(c: &mut Criterion) {
        let mut doc = Document::new(SIZE, SIZE).unwrap();
        let pixels = vec![200; (SIZE * SIZE * 4) as usize];
        for _ in 0..8 {
            let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
            doc.write_rgba(layer, 0, ALL, &pixels, None).unwrap();
        }
        doc.clear_history();
        let mut group = c.benchmark_group("log, 2048x2048 with 8 RGBA layers");
        group.sample_size(10);
        let info = Info::default();
        group.bench_function("start", |b| {
            b.iter_batched(
                || Editor::new(doc.clone()),
                |mut editor| {
                    editor.start_recording(&info, Session::default()).unwrap();
                    editor
                },
                BatchSize::PerIteration,
            );
        });
        let mut editor = Editor::new(doc.clone());
        editor.start_recording(&info, Session::default()).unwrap();
        let mut info = info.clone();
        let mut at = 0;
        group.bench_function("save after a dot", |b| {
            b.iter(|| {
                at = (at + 1) % 2000;
                // The color differs from what it covers, so each dot is a step.
                let color = Rgba8::opaque((at % 250) as u8, 1, 2);
                editor.set_color(Color::Rgba(color)).unwrap();
                editor.pointer_down((at, at), NONE).unwrap();
                editor.pointer_up((at, at), NONE).unwrap();
                editor.save_log(&mut info).unwrap();
            });
        });
        group.bench_function("write the file", |b| {
            b.iter(|| black_box(editor.write_octo(&info).unwrap()));
        });
        group.finish();
    }

    criterion_group!(benches, strokes, fill, segment, many, save);
}

criterion_group!(benches, stroke, dither);
#[cfg(feature = "octo")]
criterion_main!(benches, log::benches);
#[cfg(not(feature = "octo"))]
criterion_main!(benches);
