//! Benchmarks for finding connected color regions.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::{Connectivity, IndexedBuffer, Regions};

const SIZE: u32 = 512;

/// A 512x512 image of noise in 4 colors from a fixed seed: many small regions.
fn noise() -> IndexedBuffer {
    let mut state = 0x2545_f491_u32;
    let pixels = (0..SIZE * SIZE)
        .map(|_| {
            // xorshift32
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 30) as u8
        })
        .collect();
    IndexedBuffer::from_pixels(SIZE, SIZE, pixels).unwrap()
}

/// A 512x512 image of large flat areas: 64x64 blocks in 4 colors and a ring of circles.
fn flat() -> IndexedBuffer {
    let pixels = (0..SIZE * SIZE)
        .map(|i| {
            let (x, y) = (i % SIZE, i / SIZE);
            let (cx, cy) = (x % 128, y % 128);
            let (dx, dy) = (cx.abs_diff(64), cy.abs_diff(64));
            if dx * dx + dy * dy < 40 * 40 {
                3
            } else {
                ((x / 64 + y / 64) % 3) as u8
            }
        })
        .collect();
    IndexedBuffer::from_pixels(SIZE, SIZE, pixels).unwrap()
}

fn regions(c: &mut Criterion) {
    for (name, image) in [("noise", noise()), ("flat", flat())] {
        for (conn_name, connectivity) in
            [("four", Connectivity::Four), ("eight", Connectivity::Eight)]
        {
            c.bench_function(&format!("regions 512x512 {name}, {conn_name}"), |b| {
                b.iter(|| Regions::find(black_box(&image), connectivity))
            });
        }
    }
}

criterion_group!(benches, regions);
criterion_main!(benches);
