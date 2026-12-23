//! Golden-image tests for `octobit-core`. Expected images are in `tests/golden/core/` at the
//! workspace root; the `octobit-golden` crate explains how to update them.

#[cfg(feature = "gif")]
use octobit_core::gif::AnimationEncoder;
use octobit_core::{IndexedBuffer, Palette, Rgba8, line};

#[cfg(feature = "gif")]
const FRAMES: u32 = 6;
#[cfg(feature = "gif")]
const WIDTH: u32 = 16;
#[cfg(feature = "gif")]
const HEIGHT: u32 = 12;

fn palette() -> Palette {
    Palette::new(vec![
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
    ])
    .unwrap()
}

/// Frames of a small canvas: a diagonal line grows, a 3x3 block moves right, and the last
/// frame repeats the one before it.
#[cfg(feature = "gif")]
fn canvas_frames() -> Vec<IndexedBuffer> {
    let mut canvas = IndexedBuffer::new(WIDTH, HEIGHT, 0).unwrap();
    let mut frames = vec![canvas.clone()];
    for step in 1..FRAMES - 1 {
        for i in 0..2 {
            let d = (step - 1) * 2 + i;
            canvas.set(d, d, 1).unwrap();
        }
        for y in 7..10 {
            for x in 0..WIDTH {
                if canvas.get(x, y) == Some(2) {
                    canvas.set(x, y, 0).unwrap();
                }
            }
            for x in step * 2..step * 2 + 3 {
                canvas.set(x, y, 2).unwrap();
            }
        }
        canvas.set(WIDTH - 1 - step, 1, 3).unwrap();
        frames.push(canvas.clone());
    }
    frames.push(canvas);
    frames
}

/// Decodes a GIF and composes its frames the way a viewer shows them, side by side.
#[cfg(feature = "gif")]
fn frames_as_shown(gif: &[u8]) -> IndexedBuffer {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    let mut decoder = options.read_info(gif).unwrap();
    let mut screen = IndexedBuffer::new(WIDTH, HEIGHT, 0).unwrap();
    let mut strip = IndexedBuffer::new(WIDTH * FRAMES, HEIGHT, 0).unwrap();
    let mut shown = 0;
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        let (left, top, width) = (u32::from(frame.left), u32::from(frame.top), frame.width);
        for (i, &index) in frame.buffer.iter().enumerate() {
            let i = i as u32;
            let width = u32::from(width);
            screen
                .set(left + i % width, top + i / width, index)
                .unwrap();
        }
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                strip
                    .set(shown * WIDTH + x, y, screen.get(x, y).unwrap())
                    .unwrap();
            }
        }
        shown += 1;
    }
    assert_eq!(shown, FRAMES);
    strip
}

#[cfg(feature = "gif")]
#[test]
fn timelapse_frames_as_viewers_show_them() {
    let palette = palette();
    let mut encoder = AnimationEncoder::new(Vec::new(), WIDTH, HEIGHT, &palette).unwrap();
    for frame in canvas_frames() {
        encoder.add_frame(&frame, 20).unwrap();
    }
    let gif = encoder.finish().unwrap();

    octobit_golden::check_indexed(
        "core/timelapse-frames.png",
        &frames_as_shown(&gif),
        &palette,
    );
}

/// Lines from the center of a 33x33 canvas to every 4th pixel on its border, in three colors.
#[test]
fn lines_from_the_center_to_the_border() {
    const SIZE: u32 = 33;
    let last = SIZE - 1;
    let mut border = Vec::new();
    border.extend((0..last).map(|x| (x, 0)));
    border.extend((0..last).map(|y| (last, y)));
    border.extend((0..last).map(|x| (last - x, last)));
    border.extend((0..last).map(|y| (0, last - y)));

    let mut canvas = IndexedBuffer::new(SIZE, SIZE, 0).unwrap();
    for (n, &end) in border.iter().step_by(4).enumerate() {
        let index = 1 + (n % 3) as u8;
        for (x, y) in line((16, 16), end) {
            canvas.set(x, y, index).unwrap();
        }
    }

    octobit_golden::check_indexed("core/lines.png", &canvas, &palette());
}
