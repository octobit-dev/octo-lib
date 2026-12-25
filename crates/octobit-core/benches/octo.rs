//! Benchmarks for writing and reading `.octo` version 2 files.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use octobit_core::octo::history::{Recorder, Source};
use octobit_core::octo::{self, Info, ReadOptions};
use octobit_core::{
    Document, LayerId, Palette, PixelFormat, Place, Rect, Rgba8, Span, Style, ellipse,
};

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

/// Edits that draw a stroke of 2x2 dots along a random walk, about 10x10 pixels.
fn stroke(doc: &mut Document, layer: LayerId, next: &mut impl FnMut() -> u8) {
    let (mut x, mut y) = (u32::from(next()) % 63, u32::from(next()) % 63);
    // Steps to one side and down or up, as a hand does.
    let (right, down) = (next() < 128, next() < 128);
    let color = 1 + next() % 15;
    doc.begin_step();
    for _ in 0..14 {
        let dot = Rect {
            x,
            y,
            width: 2,
            height: 2,
        };
        doc.write_indexed(layer, 0, dot, &[color; 4], None).unwrap();
        let direction = next();
        if direction < 171 {
            x = if right {
                (x + 1).min(62)
            } else {
                x.saturating_sub(1)
            };
        }
        if direction >= 85 {
            y = if down {
                (y + 1).min(62)
            } else {
                y.saturating_sub(1)
            };
        }
    }
    doc.end_step();
}

/// Draws 3000 strokes on a 64x64 indexed canvas, with an undo after every tenth, and saves
/// after every 300. Records them if `record` is set.
fn drawing(record: bool) -> (Document, Info) {
    let mut next = bytes(3);
    let colors = (1..16u8).map(|i| Rgba8::opaque(i * 16, 255 - i * 16, 128));
    let palette = Palette::new(std::iter::once(Rgba8::TRANSPARENT).chain(colors).collect());
    let mut doc = Document::with_palette(64, 64, palette.unwrap(), Some(0)).unwrap();
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    let layer = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    for i in 1..=3000 {
        stroke(&mut doc, layer, &mut next);
        if record {
            recorder
                .record(&mut doc, &info, Source::Tool, "pencil")
                .unwrap();
        }
        if i % 10 == 0 {
            doc.undo().unwrap();
            if record {
                recorder.record(&mut doc, &info, Source::Tool, "").unwrap();
            }
        }
        if record && i % 300 == 0 {
            recorder.save(&mut doc, &mut info).unwrap();
        }
    }
    (doc, info)
}

fn history(c: &mut Criterion) {
    let (mut doc, info) = drawing(true);
    let log = info.history.clone().unwrap();
    log.verify(&doc, &info).unwrap();
    let file = octo::write(&doc, &info).unwrap();
    let mut bare = info.clone();
    bare.history = None;
    println!(
        "64x64, 3000 strokes: file {} bytes, {} without history",
        file.len(),
        octo::write(&doc, &bare).unwrap().len()
    );

    let mut options = ReadOptions::default();
    options.allow_draft = true;
    let mut group = c.benchmark_group("history");
    group.sample_size(20);
    group.bench_function("draw 3000 strokes", |b| b.iter(|| drawing(false)));
    group.bench_function("draw and record 3000 strokes", |b| b.iter(|| drawing(true)));
    group.bench_function("verify 3000 strokes", |b| {
        b.iter(|| log.verify(black_box(&doc), &info).unwrap())
    });
    group.bench_function("write a file with 3000 strokes", |b| {
        b.iter(|| octo::write(black_box(&doc), &info).unwrap())
    });
    group.bench_function("read a file with 3000 strokes", |b| {
        b.iter(|| octo::read(black_box(&file), &options).unwrap())
    });
    let layer = doc.roots()[0];
    let recorder = Recorder::new(&doc, &bare).unwrap();
    stroke(&mut doc, layer, &mut bytes(5));
    group.bench_function("record one stroke", |b| {
        b.iter_batched(
            || recorder.clone(),
            |mut r| {
                r.record(black_box(&mut doc), &bare, Source::Tool, "pencil")
                    .unwrap();
                r
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

/// A filled RGBA ellipse of 4096x4096 pixels, one step of 4096 rows: drawing it and recording
/// it.
fn large_fill(c: &mut Criterion) {
    const SIDE: u32 = 4096;
    let mut doc = Document::new(SIDE, SIDE).unwrap();
    let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    let end = SIDE.cast_signed() - 1;
    let spans: Vec<Span> = ellipse((0, 0), (end, end), Style::Fill).collect();
    let count: usize = spans.iter().map(|s| (s.right - s.left + 1) as usize).sum();
    // The cel is there before, so that recording compares pixels and not only copies them.
    doc.write_spans(ink, 0, &spans, &[1, 2, 3, 255].repeat(count))
        .unwrap();
    let pixels = [200, 10, 90, 255].repeat(count);
    let mut group = c.benchmark_group("large fill");
    group.sample_size(10);
    group.bench_function("draw", |b| {
        b.iter(|| {
            doc.write_spans(ink, 0, &spans, &pixels).unwrap();
            doc.undo().unwrap();
        })
    });
    let info = Info::default();
    let recorder = Recorder::new(&doc, &info).unwrap();
    doc.write_spans(ink, 0, &spans, &pixels).unwrap();
    // This includes compressing the segment, which a step of this size fills at once.
    group.bench_function("record", |b| {
        b.iter_batched(
            || recorder.clone(),
            |mut r| {
                r.record(black_box(&mut doc), &info, Source::Tool, "fill")
                    .unwrap();
                r
            },
            BatchSize::PerIteration,
        )
    });
    group.finish();
}

criterion_group!(benches, octo_v2, history, large_fill);
criterion_main!(benches);
