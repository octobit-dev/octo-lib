//! Benchmarks for writing and reading `.octo` version 2 files.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::octo::{self, Info, ReadOptions};
use octobit_core::{Document, Palette, PixelFormat, Place, Rect, Rgba8};

const SIZE: u32 = 2048;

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

/// A 2048x2048 document with four full-canvas layers: RGBA noise, an RGBA gradient, an
/// indexed checkerboard of 8x8 cells and sparse indexed noise. 64 tiles each.
fn document() -> Document {
    let mut next = bytes(7);
    let colors = (0..16).map(|i| Rgba8::opaque(i * 16, 255 - i * 16, 128));
    let palette = Palette::new(std::iter::once(Rgba8::TRANSPARENT).chain(colors).collect());
    let mut doc = Document::with_palette(SIZE, SIZE, palette.unwrap(), Some(0)).unwrap();
    let whole = Rect {
        x: 0,
        y: 0,
        width: SIZE,
        height: SIZE,
    };
    let pixels = (SIZE * SIZE) as usize;

    let noise = doc
        .add_layer("noise", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let rgba: Vec<u8> = (0..pixels * 4).map(|_| next()).collect();
    doc.write_rgba(noise, 0, whole, &rgba, None).unwrap();

    let gradient = doc
        .add_layer("gradient", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let rgba: Vec<u8> = (0..pixels)
        .flat_map(|i| {
            let (x, y) = (i as u32 % SIZE, i as u32 / SIZE);
            [(x / 8) as u8, (y / 8) as u8, 64, 255]
        })
        .collect();
    doc.write_rgba(gradient, 0, whole, &rgba, None).unwrap();

    let checker = doc
        .add_layer("checker", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let indexed: Vec<u8> = (0..pixels)
        .map(|i| {
            let (x, y) = (i as u32 % SIZE, i as u32 / SIZE);
            1 + ((x / 8 + y / 8) % 2) as u8
        })
        .collect();
    doc.write_indexed(checker, 0, whole, &indexed, None)
        .unwrap();

    let sparse = doc
        .add_layer("sparse", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let indexed: Vec<u8> = (0..pixels)
        .map(|_| {
            let value = next();
            if value < 16 { 1 + value } else { 0 }
        })
        .collect();
    doc.write_indexed(sparse, 0, whole, &indexed, None).unwrap();
    doc
}

/// A 2048x2048 scene as pixel art is drawn: an RGBA layer of flat bands of sky and 64x64
/// blocks of ground in 320 colors, and an indexed layer of outlined 16x16 sprites on a
/// transparent background, which leaves most of its tiles empty.
fn pixel_art() -> Document {
    let mut next = bytes(11);
    let colors = (1..32u8).map(|i| Rgba8::opaque(i * 8, 200 - i * 4, i * 5));
    let palette = Palette::new(std::iter::once(Rgba8::TRANSPARENT).chain(colors).collect());
    let mut doc = Document::with_palette(SIZE, SIZE, palette.unwrap(), Some(0)).unwrap();
    let whole = Rect {
        x: 0,
        y: 0,
        width: SIZE,
        height: SIZE,
    };
    let pixels = (SIZE * SIZE) as usize;

    let scene = doc
        .add_layer("scene", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let block_colors: Vec<[u8; 4]> = (0..320u32)
        .map(|i| {
            [
                (i * 7 % 256) as u8,
                (i * 13 % 256) as u8,
                (i * 29 % 256) as u8,
                255,
            ]
        })
        .collect();
    let blocks: Vec<usize> = (0..32 * 16)
        .map(|_| usize::from(next()) * 320 / 256)
        .collect();
    let rgba: Vec<u8> = (0..pixels)
        .flat_map(|i| {
            let (x, y) = (i as u32 % SIZE, i as u32 / SIZE);
            if y < SIZE / 2 {
                // 32 bands of sky.
                let band = (y / 32) as u8;
                [40 + band, 80 + band * 2, 200 - band, 255]
            } else {
                let block = ((y - SIZE / 2) / 64 * 32 + x / 64) as usize;
                block_colors[blocks[block % blocks.len()]]
            }
        })
        .collect();
    doc.write_rgba(scene, 0, whole, &rgba, None).unwrap();

    let sprites = doc
        .add_layer("sprites", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let mut indexed = vec![0u8; pixels];
    for _ in 0..400 {
        let x0 = usize::from(next()) * 8;
        let y0 = usize::from(next()) * 8;
        let fill = 2 + next() % 30;
        for y in 0..16 {
            for x in 0..16 {
                let (px, py) = (x0 + x, y0 + y);
                if px < SIZE as usize && py < SIZE as usize {
                    let edge = x == 0 || y == 0 || x == 15 || y == 15;
                    indexed[py * SIZE as usize + px] = if edge { 1 } else { fill };
                }
            }
        }
    }
    doc.write_indexed(sprites, 0, whole, &indexed, None)
        .unwrap();
    doc
}

fn octo_v2(c: &mut Criterion) {
    let doc = document();
    let info = Info::default();
    let file = octo::write(&doc, &info).unwrap();
    println!("2048x2048, 4 layers: {} bytes", file.len());
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    let mut group = c.benchmark_group("octo_v2");
    group.sample_size(10);
    group.bench_function("write 2048x2048 x4", |b| {
        b.iter(|| octo::write(black_box(&doc), &info).unwrap())
    });
    group.bench_function("read 2048x2048 x4", |b| {
        b.iter(|| octo::read(black_box(&file), &options).unwrap())
    });

    let art = pixel_art();
    let art_file = octo::write(&art, &info).unwrap();
    println!("2048x2048 pixel art, 2 layers: {} bytes", art_file.len());
    group.bench_function("write 2048x2048 pixel art", |b| {
        b.iter(|| octo::write(black_box(&art), &info).unwrap())
    });
    group.bench_function("read 2048x2048 pixel art", |b| {
        b.iter(|| octo::read(black_box(&art_file), &options).unwrap())
    });
    group.finish();
}

criterion_group!(benches, octo_v2);
criterion_main!(benches);
