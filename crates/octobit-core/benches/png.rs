//! Benchmarks of PNG reading and writing, for each bit depth of indexed images.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::png::{decode_indexed, decode_rgba, encode_indexed};
use octobit_core::{IndexedBuffer, Palette, Rgba8};

const SIZE: u32 = 1024;

/// Flat areas of 8x8 pixels, each in one of `colors` colors.
fn image(colors: u32) -> (IndexedBuffer, Palette) {
    let pixels = (0..SIZE * SIZE)
        .map(|i| {
            let (x, y) = (i % SIZE / 8, i / SIZE / 8);
            ((x.wrapping_mul(31) ^ y.wrapping_mul(17)).wrapping_mul(2_654_435_761) >> 16) % colors
        })
        .map(|index| index as u8)
        .collect();
    let palette = (0..colors).map(|i| Rgba8::opaque(i as u8, 0, 0)).collect();
    (
        IndexedBuffer::from_pixels(SIZE, SIZE, pixels).unwrap(),
        Palette::new(palette).unwrap(),
    )
}

fn png(c: &mut Criterion) {
    let mut group = c.benchmark_group("png 1024x1024");
    for colors in [2, 4, 16, 200] {
        let (buffer, palette) = image(colors);
        let file = encode_indexed(&buffer, &palette).unwrap();
        group.bench_function(format!("decode_indexed {colors} colors"), |b| {
            b.iter(|| decode_indexed(black_box(&file)).unwrap())
        });
        group.bench_function(format!("decode_rgba {colors} colors"), |b| {
            b.iter(|| decode_rgba(black_box(&file)).unwrap())
        });
        group.bench_function(format!("encode_indexed {colors} colors"), |b| {
            b.iter(|| encode_indexed(black_box(&buffer), &palette).unwrap())
        });
    }
    group.finish();
}

criterion_group!(benches, png);
criterion_main!(benches);
