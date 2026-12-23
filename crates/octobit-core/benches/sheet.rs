//! Benchmarks for building sprite sheets.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::sheet::{self, Frame, Layout, Options};
use octobit_core::{IndexedBuffer, Palette, Rgba8, RgbaBuffer};

const FRAMES: u32 = 500;
const SIZE: u32 = 32;

/// 500 frames of 32x32 from a fixed seed: each holds an opaque block of its own size and
/// position on a transparent background, and every tenth frame repeats the one before it.
fn frames() -> Vec<RgbaBuffer> {
    let mut state = 0x2545_f491_u32;
    let mut next = move || {
        // xorshift32
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let mut frames: Vec<RgbaBuffer> = Vec::new();
    for i in 0..FRAMES {
        if i % 10 == 9
            && let Some(last) = frames.last()
        {
            frames.push(last.clone());
            continue;
        }
        let (w, h) = (1 + next() % SIZE, 1 + next() % SIZE);
        let (left, top) = (next() % (SIZE - w + 1), next() % (SIZE - h + 1));
        let color = Rgba8::opaque(next() as u8, next() as u8, next() as u8);
        let mut frame = RgbaBuffer::new(SIZE, SIZE, Rgba8::TRANSPARENT).unwrap();
        for y in top..top + h {
            for x in left..left + w {
                frame.set(x, y, color).unwrap();
            }
        }
        frames.push(frame);
    }
    frames
}

fn sheet(c: &mut Criterion) {
    let images = frames();
    let frames: Vec<Frame<'_, RgbaBuffer>> = images
        .iter()
        .map(|image| Frame {
            image,
            duration: 100,
        })
        .collect();
    let packed = Options {
        layout: Layout::Packed { max_width: None },
        spacing: 1,
        ..Options::default()
    };
    let trimmed = Options {
        trim: true,
        merge_duplicates: true,
        ..packed
    };
    let horizontal = Options {
        layout: Layout::Horizontal,
        ..packed
    };
    for (name, options) in [
        ("packed", packed),
        ("packed, trimmed and merged", trimmed),
        ("horizontal", horizontal),
    ] {
        c.bench_function(&format!("sheet 500 frames 32x32 {name}"), |b| {
            b.iter(|| sheet::pack_rgba(black_box(&frames), &[], &options))
        });
    }
}

/// 5,000 indexed frames 1 pixel wide and 5,000 to 1 pixels high: a skyline with one segment
/// per frame, the slowest case of the packer.
fn staircase(c: &mut Criterion) {
    let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(255, 0, 0)]).unwrap();
    let images: Vec<IndexedBuffer> = (1..=5000)
        .rev()
        .map(|height| IndexedBuffer::new(1, height, 1).unwrap())
        .collect();
    let frames: Vec<Frame<'_, IndexedBuffer>> = images
        .iter()
        .map(|image| Frame {
            image,
            duration: 100,
        })
        .collect();
    let options = Options {
        layout: Layout::Packed { max_width: None },
        ..Options::default()
    };
    c.bench_function("sheet 5000 frames staircase packed", |b| {
        b.iter(|| sheet::pack_indexed(black_box(&frames), &palette, Some(0), &[], &options))
    });
}

criterion_group!(benches, sheet, staircase);
criterion_main!(benches);
