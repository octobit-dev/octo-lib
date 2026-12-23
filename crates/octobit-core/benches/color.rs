//! Benchmarks for color conversions.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::{Oklch, Rgba8};

/// 4096 opaque colors from a fixed seed.
fn colors() -> Vec<Rgba8> {
    let mut state = 0x2545_f491_u32;
    (0..4096)
        .map(|_| {
            // xorshift32
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let [r, g, b, _] = state.to_le_bytes();
            Rgba8::opaque(r, g, b)
        })
        .collect()
}

fn color(c: &mut Criterion) {
    let colors = colors();
    let lch: Vec<Oklch> = colors.iter().map(|c| c.to_oklch()).collect();
    // The same colors with chroma raised by 0.15, most of them outside sRGB.
    let vivid: Vec<Oklch> = lch
        .iter()
        .map(|c| Oklch {
            c: c.c + 0.15,
            ..*c
        })
        .collect();

    c.bench_function("4096 colors to oklab", |b| {
        b.iter(|| {
            black_box(&colors)
                .iter()
                .map(|c| c.to_oklab())
                .collect::<Vec<_>>()
        })
    });
    c.bench_function("4096 colors to oklch", |b| {
        b.iter(|| {
            black_box(&colors)
                .iter()
                .map(|c| c.to_oklch())
                .collect::<Vec<_>>()
        })
    });
    c.bench_function("4096 colors from oklch", |b| {
        b.iter(|| {
            black_box(&lch)
                .iter()
                .map(|&c| Rgba8::from_oklch(c, 255))
                .collect::<Vec<_>>()
        })
    });
    c.bench_function("4096 colors already inside the srgb gamut", |b| {
        b.iter(|| {
            black_box(&lch)
                .iter()
                .map(|c| c.map_to_srgb_gamut())
                .collect::<Vec<_>>()
        })
    });
    c.bench_function("4096 vivid colors into the srgb gamut", |b| {
        b.iter(|| {
            black_box(&vivid)
                .iter()
                .map(|c| c.map_to_srgb_gamut())
                .collect::<Vec<_>>()
        })
    });
}

criterion_group!(benches, color);
criterion_main!(benches);
