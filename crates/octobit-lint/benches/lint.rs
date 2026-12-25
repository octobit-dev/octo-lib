//! Benchmarks for the rules and fixes whose fixes sort or rank their candidates, and for
//! fixing a few findings in a large image.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::{IndexedBuffer, Palette, Rgba8, RgbaBuffer};
use octobit_lint::{
    Finding, Rule, double_pixels, fix_double_pixels, fix_off_palette, fix_orphan_pixels,
    fix_semi_transparent_pixels, off_palette, semi_transparent_pixels,
};

/// Bytes of noise from a fixed seed, so every run sees the same pixels.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_u32;
    (0..len)
        .map(|_| {
            // xorshift32
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 24) as u8
        })
        .collect()
}

/// A 512x512 canvas of 1-pixel diagonal lines in 4 colors on index 0, with many doubles.
fn lines() -> IndexedBuffer {
    let pixels = noise(512 * 512)
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            let (x, y) = (i % 512, i / 512);
            if (x + y) % 8 == 0 || (x + y) % 8 == 1 && n < 64 {
                1 + n % 4
            } else {
                0
            }
        })
        .collect();
    IndexedBuffer::from_pixels(512, 512, pixels).unwrap()
}

/// A 512x512 RGBA image of noise: most pixels are off any small palette and semi-transparent.
fn photo() -> RgbaBuffer {
    RgbaBuffer::from_bytes(512, 512, noise(512 * 512 * 4)).unwrap()
}

/// 32 colors spread over the RGB cube.
fn palette() -> Palette {
    let colors = (0..32u8)
        .map(|i| Rgba8::opaque(i * 8, (i % 4) * 85, (i % 8) * 36))
        .collect();
    Palette::new(colors).unwrap()
}

fn lint(c: &mut Criterion) {
    let canvas = lines();
    let doubles = double_pixels(&canvas).unwrap();
    c.bench_function("fix double pixels 512x512", |b| {
        b.iter(|| fix_double_pixels(black_box(&canvas), black_box(&doubles)).unwrap());
    });

    let photo = photo();
    let palette = palette();
    c.bench_function("off-palette 512x512, 32 colors", |b| {
        b.iter(|| off_palette(black_box(&photo), black_box(&palette)).unwrap());
    });
    let off = off_palette(&photo, &palette).unwrap();
    c.bench_function("fix off-palette 512x512, 32 colors", |b| {
        b.iter(|| {
            fix_off_palette(black_box(&photo), black_box(&palette), black_box(&off)).unwrap()
        });
    });
    let semi = semi_transparent_pixels(&photo).unwrap();
    c.bench_function("fix semi-transparent pixels 512x512", |b| {
        b.iter(|| fix_semi_transparent_pixels(black_box(&photo), black_box(&semi)).unwrap());
    });
}

/// `count` findings of `rule` spread over a `size`x`size` image, in row-major order.
fn few(rule: Rule, size: u32, count: u32) -> Vec<Finding> {
    (0..count)
        .map(|i| {
            let y = size / count * i + size / count / 2;
            Finding { rule, x: y, y }
        })
        .collect()
}

/// Fixing a few findings in a large image, as an editor does for the ones the user picks.
fn few_findings(c: &mut Criterion) {
    const SIZE: u32 = 2048;
    let semi = RgbaBuffer::from_bytes(SIZE, SIZE, vec![128; (SIZE * SIZE * 4) as usize]).unwrap();
    let indexed = IndexedBuffer::from_pixels(SIZE, SIZE, noise((SIZE * SIZE) as usize)).unwrap();
    let palette = palette();
    for count in [1, 10] {
        let findings = few(Rule::SemiTransparentPixel, SIZE, count);
        c.bench_function(
            &format!("fix semi-transparent pixels 2048x2048, {count}"),
            |b| {
                b.iter(|| {
                    fix_semi_transparent_pixels(black_box(&semi), black_box(&findings)).unwrap()
                });
            },
        );
        let findings = few(Rule::OffPalette, SIZE, count);
        c.bench_function(&format!("fix off-palette 2048x2048, {count}"), |b| {
            b.iter(|| {
                fix_off_palette(black_box(&semi), black_box(&palette), black_box(&findings))
                    .unwrap()
            });
        });
        let findings = few(Rule::OrphanPixel, SIZE, count);
        c.bench_function(&format!("fix orphan pixels 2048x2048, {count}"), |b| {
            b.iter(|| fix_orphan_pixels(black_box(&indexed), black_box(&findings)).unwrap());
        });
        let findings = few(Rule::DoublePixel, SIZE, count);
        c.bench_function(&format!("fix double pixels 2048x2048, {count}"), |b| {
            b.iter(|| fix_double_pixels(black_box(&indexed), black_box(&findings)).unwrap());
        });
    }
}

criterion_group!(benches, lint, few_findings);
criterion_main!(benches);
