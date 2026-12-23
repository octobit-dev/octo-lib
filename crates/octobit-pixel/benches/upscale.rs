//! Benchmarks for upscaling a canvas for print.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::IndexedBuffer;
use octobit_pixel::{scale2x, upscale};

/// A 512x512 canvas of 16 indices from a fixed seed, in runs of 1 to 8 pixels so that
/// Scale2x finds both flat areas and edges.
fn canvas() -> IndexedBuffer {
    let mut state = 0x2545_f491_u32;
    let mut pixels = Vec::with_capacity(512 * 512);
    while pixels.len() < 512 * 512 {
        // xorshift32
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let run = (state >> 28) as usize % 8 + 1;
        let index = (state >> 24) as u8 % 16;
        pixels.extend(std::iter::repeat_n(index, run));
    }
    pixels.truncate(512 * 512);
    IndexedBuffer::from_pixels(512, 512, pixels).unwrap()
}

fn print(c: &mut Criterion) {
    let canvas = canvas();
    c.bench_function("upscale 512x512 by 4", |b| {
        b.iter(|| upscale(black_box(&canvas), 4))
    });
    c.bench_function("scale2x 512x512", |b| {
        b.iter(|| scale2x(black_box(&canvas)))
    });
}

criterion_group!(benches, print);
criterion_main!(benches);
