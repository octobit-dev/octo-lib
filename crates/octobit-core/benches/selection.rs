//! Benchmarks for shapes and selections on a 1024x1024 canvas.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use octobit_core::{Connectivity, IndexedBuffer, Mask, Rect, Style, ellipse, polygon, rectangle};

const SIZE: u32 = 1024;

const CANVAS: Rect = Rect {
    x: 0,
    y: 0,
    width: SIZE,
    height: SIZE,
};

/// 4 colors of noise from a fixed seed: many small areas.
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

/// A background with a ring of 64 filled circles cut out of it: one large area with holes.
fn flat() -> IndexedBuffer {
    let pixels = (0..SIZE * SIZE)
        .map(|i| {
            let (x, y) = (i % SIZE, i / SIZE);
            let (dx, dy) = ((x % 128).abs_diff(64), (y % 128).abs_diff(64));
            u8::from(dx * dx + dy * dy < 40 * 40)
        })
        .collect();
    IndexedBuffer::from_pixels(SIZE, SIZE, pixels).unwrap()
}

/// The corners of a 1024x1024 ellipse that fills the canvas.
const FROM: (i32, i32) = (0, 0);
const TO: (i32, i32) = (SIZE as i32 - 1, SIZE as i32 - 1);

fn shapes(c: &mut Criterion) {
    c.bench_function("ellipse 1024x1024 fill, spans", |b| {
        b.iter(|| {
            ellipse(black_box(FROM), black_box(TO), Style::Fill)
                .map(|s| s.len())
                .sum::<u64>()
        })
    });
    c.bench_function("ellipse 1024x1024 outline, spans", |b| {
        b.iter(|| ellipse(black_box(FROM), black_box(TO), Style::Outline).count())
    });
    c.bench_function("ellipse 1024x1024 fill, mask", |b| {
        b.iter(|| {
            let spans = ellipse(black_box(FROM), black_box(TO), Style::Fill).clip(CANVAS);
            Mask::from_spans(SIZE, SIZE, spans)
        })
    });
    // An ellipse 2^32 pixels tall through the canvas: only its rows on the canvas count.
    c.bench_function("ellipse 2^32 rows clipped to 1024x1024, mask", |b| {
        b.iter(|| {
            let spans = ellipse((-100, i32::MIN), (1100, i32::MAX), Style::Fill).clip(CANVAS);
            Mask::from_spans(SIZE, SIZE, black_box(spans))
        })
    });
    let mut canvas = IndexedBuffer::new(SIZE, SIZE, 0).unwrap();
    let selection = Mask::from_spans(SIZE, SIZE, ellipse(FROM, TO, Style::Fill)).unwrap();
    let mut index = 0;
    c.bench_function(
        "rectangle 1024x1024 fill, fill_spans through a selection",
        |b| {
            b.iter(|| {
                index ^= 1;
                let spans = rectangle(black_box(FROM), black_box(TO), Style::Fill).clip(CANVAS);
                canvas.fill_spans(spans, index, Some(&selection))
            })
        },
    );
    // A hand-drawn lasso: 1000 points along an octagon, each moved up to 3 pixels.
    let corners = [
        (300, 20),
        (720, 20),
        (1000, 300),
        (1000, 720),
        (720, 1000),
        (300, 1000),
        (20, 720),
        (20, 300),
    ];
    let mut state = 0x2545_f491_u32;
    let lasso: Vec<(i32, i32)> = (0..1000u32)
        .map(|i| {
            let ((x0, y0), (x1, y1)) = (
                corners[(i / 125) as usize],
                corners[((i / 125 + 1) % 8) as usize],
            );
            let at = i % 125;
            // xorshift32
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let (jx, jy) = (state % 7, (state >> 8) % 7);
            (
                ((x0 * (125 - at) + x1 * at) / 125 + jx) as i32 - 3,
                ((y0 * (125 - at) + y1 * at) / 125 + jy) as i32 - 3,
            )
        })
        .collect();
    c.bench_function("lasso 1000 points fill, mask", |b| {
        b.iter(|| {
            let spans = polygon(black_box(&lasso), Style::Fill)
                .unwrap()
                .clip(CANVAS);
            Mask::from_spans(SIZE, SIZE, spans)
        })
    });
}

fn wand(c: &mut Criterion) {
    for (name, image) in [("flat", flat()), ("noise", noise())] {
        for (conn_name, connectivity) in
            [("four", Connectivity::Four), ("eight", Connectivity::Eight)]
        {
            c.bench_function(&format!("magic wand 1024x1024 {name}, {conn_name}"), |b| {
                b.iter(|| Mask::from_flood(black_box(&image), 0, 0, connectivity))
            });
        }
        c.bench_function(&format!("magic wand 1024x1024 {name}, global"), |b| {
            b.iter(|| Mask::from_index(black_box(&image), 0))
        });
    }
}

criterion_group!(benches, shapes, wand);
criterion_main!(benches);
