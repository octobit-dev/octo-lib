//! Benchmarks for compositing and editing documents.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::{BlendMode, Document, Palette, PixelFormat, Place, Rect, Rgba8};

/// A random byte stream from a fixed seed (xorshift32).
fn bytes(seed: u32) -> impl FnMut() -> u8 {
    let mut state = seed | 1;
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 24) as u8
    }
}

/// RGBA noise. Every fourth pixel is transparent and the rest have alpha from 128 to 255, so
/// blending takes the slow path often.
fn rgba_noise(size: u32, seed: u32) -> Vec<u8> {
    let mut next = bytes(seed);
    (0..size * size)
        .flat_map(|i| {
            let alpha = if i % 4 == 0 { 0 } else { 128 | next() };
            [next(), next(), next(), alpha]
        })
        .collect()
}

/// Index noise for a 16-color palette. Every fourth pixel is the transparent index 0.
fn indexed_noise(size: u32, seed: u32) -> Vec<u8> {
    let mut next = bytes(seed);
    (0..size * size)
        .map(|i| if i % 4 == 0 { 0 } else { 1 + next() % 15 })
        .collect()
}

/// 16 colors: transparent first, then colors with alpha from 128 to 255.
fn palette() -> Palette {
    let mut next = bytes(99);
    let mut colors = vec![Rgba8::TRANSPARENT];
    colors.extend((1..16).map(|_| Rgba8::new(next(), next(), next(), 128 | next())));
    Palette::new(colors).unwrap()
}

/// A square document with 8 pixel layers covering the canvas: 4 at the root, one at opacity
/// 200, and 4 in a group at opacity 128.
fn document(size: u32, format: PixelFormat) -> Document {
    let mut doc = Document::with_palette(size, size, palette(), Some(0)).unwrap();
    let whole = rect(0, 0, size, size);
    let group = doc.add_group("group", Place::Top).unwrap();
    for i in 0..8 {
        let place = if i % 2 == 0 {
            Place::Top
        } else {
            Place::Inside(group)
        };
        let layer = doc.add_layer("layer", place, format).unwrap();
        match format {
            PixelFormat::Indexed => {
                doc.write_indexed(layer, 0, whole, &indexed_noise(size, i + 1), None)
            }
            _ => doc.write_rgba(layer, 0, whole, &rgba_noise(size, i + 1), None),
        }
        .unwrap();
    }
    doc.set_opacity(group, 128).unwrap();
    doc.set_opacity(doc.roots()[0], 200).unwrap();
    doc
}

/// A square RGBA document with one layer and 3 layers clipped to it, in normal, multiply
/// and screen mode, all covering the canvas.
fn clipped(size: u32) -> Document {
    let mut doc = Document::with_palette(size, size, palette(), Some(0)).unwrap();
    let whole = rect(0, 0, size, size);
    let base = doc
        .add_layer("base", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(base, 0, whole, &rgba_noise(size, 1), None)
        .unwrap();
    for (i, mode) in [BlendMode::Normal, BlendMode::Multiply, BlendMode::Screen]
        .into_iter()
        .enumerate()
    {
        let layer = doc
            .add_layer("child", Place::Inside(base), PixelFormat::Rgba)
            .unwrap();
        doc.write_rgba(layer, 0, whole, &rgba_noise(size, i as u32 + 2), None)
            .unwrap();
        doc.set_blend_mode(layer, mode).unwrap();
    }
    doc
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn composite(c: &mut Criterion) {
    for size in [256, 512] {
        let doc = document(size, PixelFormat::Rgba);
        c.bench_function(
            &format!("composite {size}x{size}, 8 layers and a group"),
            |b| b.iter(|| doc.composite(0, black_box(rect(0, 0, size, size)))),
        );
    }
    let doc = document(256, PixelFormat::Rgba);
    c.bench_function("composite 16x16 of the same document", |b| {
        b.iter(|| doc.composite(0, black_box(rect(120, 120, 16, 16))))
    });
    let doc = document(512, PixelFormat::Indexed);
    c.bench_function("composite 512x512, 8 indexed layers and a group", |b| {
        b.iter(|| doc.composite(0, black_box(rect(0, 0, 512, 512))))
    });
    for format in [PixelFormat::Rgba, PixelFormat::Indexed] {
        let mut doc = document(512, format);
        let layers: Vec<_> = doc.roots().to_vec();
        for id in layers {
            doc.set_blend_mode(id, BlendMode::Multiply).unwrap();
        }
        c.bench_function(
            &format!("composite 512x512, {format:?} layers and a group in multiply mode"),
            |b| b.iter(|| doc.composite(0, black_box(rect(0, 0, 512, 512)))),
        );
    }
    let mut doc = document(512, PixelFormat::Rgba);
    let group = doc.roots()[0];
    doc.set_opacity(group, 255).unwrap();
    c.bench_function(
        "composite 512x512, 8 layers and a group at opacity 255",
        |b| b.iter(|| doc.composite(0, black_box(rect(0, 0, 512, 512)))),
    );
    let doc = clipped(512);
    c.bench_function("composite 512x512, a layer with 3 clipped layers", |b| {
        b.iter(|| doc.composite(0, black_box(rect(0, 0, 512, 512))))
    });
}

fn stroke(c: &mut Criterion) {
    let mut doc = document(256, PixelFormat::Rgba);
    let layer = doc.roots()[1];
    c.bench_function("stroke of 64 pixels, then undo", |b| {
        b.iter(|| {
            doc.begin_step();
            for i in 0..64 {
                doc.write_rgba(layer, 0, rect(i + 1, i, 1, 1), &[255, 0, 0, 255], None)
                    .unwrap();
            }
            doc.end_step();
            doc.undo()
        })
    });

    // A stroke that leaves the cel grows it by a margin, a few times per stroke.
    let mut doc = Document::new(512, 512).unwrap();
    let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    c.bench_function("stroke of 64 pixels on an empty layer, then undo", |b| {
        b.iter(|| {
            doc.begin_step();
            for i in 0..64 {
                doc.write_rgba(layer, 0, rect(i, i, 1, 1), &[255, 0, 0, 255], None)
                    .unwrap();
            }
            doc.end_step();
            doc.undo()
        })
    });

    // A long diagonal stroke across a large empty canvas, drawn and undone.
    let mut doc = Document::new(2048, 2048).unwrap();
    let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    c.bench_function(
        "diagonal stroke of 2000 pixels on an empty layer, then undo",
        |b| {
            b.iter(|| {
                doc.begin_step();
                for i in 0..2000 {
                    doc.write_rgba(layer, 0, rect(i, i, 1, 1), &[255, 0, 0, 255], None)
                        .unwrap();
                }
                doc.end_step();
                doc.undo()
            })
        },
    );
}

criterion_group!(benches, composite, stroke);
criterion_main!(benches);
