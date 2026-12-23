//! Benchmarks for photo to template: downscaling, palette generation and palette mapping.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::{Palette, Rgba8, RgbaBuffer};
use octobit_pixel::{Dither, downscale, generate_palette, map_to_palette};

/// A 1024x768 image of noise from a fixed seed, so every run sees the same pixels.
fn photo() -> RgbaBuffer {
    let mut state = 0x2545_f491_u32;
    let bytes = (0..1024 * 768 * 4)
        .map(|i| {
            if i % 4 == 3 {
                return 255;
            }
            // xorshift32
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 24) as u8
        })
        .collect();
    RgbaBuffer::from_bytes(1024, 768, bytes).unwrap()
}

/// A 1024x768 image closer to a photo: smooth gradients plus a little noise from a fixed
/// seed, so most colors repeat a few times instead of once.
fn smooth_photo() -> RgbaBuffer {
    let mut state = 0x2545_f491_u32;
    let mut bytes = Vec::with_capacity(1024 * 768 * 4);
    for y in 0..768u32 {
        for x in 0..1024u32 {
            let base = [x / 4, y / 3, (x + y) / 7];
            for channel in base {
                // xorshift32
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let noise = state >> 29;
                bytes.push((channel + noise).min(255) as u8);
            }
            bytes.push(255);
        }
    }
    RgbaBuffer::from_bytes(1024, 768, bytes).unwrap()
}

/// 32 colors spread over the RGB cube.
fn palette() -> Palette {
    let colors = (0..32u8)
        .map(|i| Rgba8::opaque(i * 8, (i % 4) * 85, (i % 8) * 36))
        .collect();
    Palette::new(colors).unwrap()
}

fn template(c: &mut Criterion) {
    let photo = photo();
    let palette = palette();
    c.bench_function("downscale 1024x768 to 128x96", |b| {
        b.iter(|| downscale(black_box(&photo), 128, 96))
    });
    let smooth = smooth_photo();
    c.bench_function("generate 16 colors for 1024x768", |b| {
        b.iter(|| generate_palette(black_box(&smooth), 16))
    });
    let smooth_small = downscale(&smooth, 128, 96).unwrap();
    c.bench_function("generate 16 colors for 128x96", |b| {
        b.iter(|| generate_palette(black_box(&smooth_small), 16))
    });
    let small = downscale(&photo, 128, 96).unwrap();
    for (name, dither) in [
        ("none", Dither::None),
        ("bayer", Dither::Bayer),
        ("floyd-steinberg", Dither::FloydSteinberg),
    ] {
        c.bench_function(&format!("map 128x96 to 32 colors, {name}"), |b| {
            b.iter(|| map_to_palette(black_box(&small), &palette, dither))
        });
    }
}

criterion_group!(benches, template);
criterion_main!(benches);
