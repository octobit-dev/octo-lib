//! Benchmarks for compositing documents.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::{Document, Place, Rect};

const SIZE: u32 = 256;

/// Pixels of noise from a fixed seed. Every fourth pixel is transparent and the rest have
/// alpha from 128 to 255, so blending takes the slow path often.
fn noise(seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    let mut next = || {
        // xorshift32
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 24) as u8
    };
    (0..SIZE * SIZE)
        .flat_map(|i| {
            let alpha = if i % 4 == 0 { 0 } else { 128 | next() };
            [next(), next(), next(), alpha]
        })
        .collect()
}

/// A 256x256 document with 8 pixel layers: 4 at the root, one at opacity 200, and 4 in a
/// group at opacity 128.
fn document() -> Document {
    let mut doc = Document::new(SIZE, SIZE).unwrap();
    let whole = rect(0, 0, SIZE, SIZE);
    let group = doc.add_group("group", Place::Top).unwrap();
    for i in 0..8 {
        let place = if i % 2 == 0 {
            Place::Top
        } else {
            Place::Inside(group)
        };
        let layer = doc.add_layer("layer", place).unwrap();
        doc.write_pixels(layer, 0, whole, &noise(i + 1)).unwrap();
    }
    doc.set_opacity(group, 128).unwrap();
    doc.set_opacity(doc.roots()[0], 200).unwrap();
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
    let doc = document();
    c.bench_function("composite 256x256, 8 layers and a group", |b| {
        b.iter(|| doc.composite(0, black_box(rect(0, 0, SIZE, SIZE))))
    });
    c.bench_function("composite 16x16 of the same document", |b| {
        b.iter(|| doc.composite(0, black_box(rect(120, 120, 16, 16))))
    });
}

fn stroke(c: &mut Criterion) {
    let mut doc = document();
    let layer = doc.roots()[1];
    c.bench_function("stroke of 64 pixels, then undo", |b| {
        b.iter(|| {
            doc.begin_step();
            for i in 0..64 {
                doc.write_pixels(layer, 0, rect(i, i, 1, 1), &[255, 0, 0, 255])
                    .unwrap();
            }
            doc.end_step();
            doc.undo()
        })
    });
}

criterion_group!(benches, composite, stroke);
criterion_main!(benches);
