//! Golden-image tests for `octobit-core`. Expected images are in `tests/golden/core/` at the
//! workspace root; the `octobit-golden` crate explains how to update them.

#[cfg(feature = "gif")]
use octobit_core::gif::AnimationEncoder;
use octobit_core::{
    Connectivity, Document, IndexedBuffer, LayerId, Mask, Palette, Place, Rect, Regions, Rgba8,
    Shape, Template, line,
};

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

/// Fills `rect` of `buffer` with `index`.
fn fill(buffer: &mut IndexedBuffer, rect: Rect, index: u8) {
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            buffer.set(x, y, index).unwrap();
        }
    }
}

#[test]
fn template_progress_marks_remaining_pixels() {
    const CLEAR: u8 = 4;
    const HIGHLIGHT: u8 = 5;
    let palette = Palette::new(vec![
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
        Rgba8::new(0, 0, 0, 0),
        Rgba8::opaque(255, 236, 39),
    ])
    .unwrap();

    // A 16x12 template: a white frame, a red fill and a green block, with clear corners.
    let mut image = IndexedBuffer::new(16, 12, 1).unwrap();
    let r = |x, y, width, height| Rect {
        x,
        y,
        width,
        height,
    };
    fill(&mut image, r(1, 1, 14, 10), 2);
    fill(&mut image, r(4, 4, 8, 4), 3);
    for (x, y) in [(0, 0), (15, 0), (0, 11), (15, 11)] {
        image.set(x, y, CLEAR).unwrap();
    }

    // The canvas has the top half of the template and some unrelated pixels.
    let mut canvas = IndexedBuffer::new(32, 24, 0).unwrap();
    fill(&mut canvas, r(10, 8, 16, 6), 1);
    fill(&mut canvas, r(11, 9, 14, 5), 2);
    fill(&mut canvas, r(14, 12, 8, 2), 3);
    fill(&mut canvas, r(2, 2, 4, 3), 3);
    canvas.set(12, 10, 0).unwrap();

    let template = Template::new(&image, 10, 8).skip(CLEAR);
    let progress = template.progress(&canvas);
    assert_eq!(progress.total, 16 * 12 - 4);
    assert_eq!(progress.matched + progress.remaining.len(), progress.total);

    let mut shown = canvas.clone();
    for change in &progress.remaining {
        shown.set(change.x, change.y, HIGHLIGHT).unwrap();
    }
    octobit_golden::check_indexed("core/template-progress.png", &shown, &palette);
}

/// Square, circle and triangle masks for a 32x32 and a 48x27 canvas, side by side with a
/// 1-pixel separator. Usable pixels are light, the rest dark.
#[test]
fn canvas_shape_masks() {
    let palette = Palette::new(vec![
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
    ])
    .unwrap();
    let shapes = [Shape::Square, Shape::Circle, Shape::Triangle];
    let sizes = [(32, 32), (48, 27)];
    let width = sizes.iter().map(|&(w, _)| (w + 1) * 3).sum::<u32>() - 1;
    let mut strip = IndexedBuffer::new(width, 32, 2).unwrap();
    let mut left = 0;
    for (w, h) in sizes {
        for shape in shapes {
            let mask = Mask::new(w, h, shape).unwrap();
            for y in 0..h {
                for x in 0..w {
                    strip
                        .set(left + x, y, u8::from(mask.contains(x, y)))
                        .unwrap();
                }
            }
            left += w + 1;
        }
    }
    octobit_golden::check_indexed("core/masks.png", &strip, &palette);
}

/// Four colors for the region input: background, light, red and green.
fn region_palette() -> Palette {
    Palette::new(vec![
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
    ])
    .unwrap()
}

/// Twelve distinct colors for a label image, one per `label % 12`.
fn label_palette() -> Palette {
    Palette::new(vec![
        Rgba8::opaque(0, 0, 0),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
        Rgba8::opaque(41, 173, 255),
        Rgba8::opaque(255, 236, 39),
        Rgba8::opaque(126, 37, 83),
        Rgba8::opaque(0, 135, 81),
        Rgba8::opaque(255, 163, 0),
        Rgba8::opaque(131, 118, 156),
        Rgba8::opaque(255, 119, 168),
        Rgba8::opaque(171, 82, 54),
    ])
    .unwrap()
}

/// A 48x32 canvas with a filled block, a hollow square, a checkerboard patch, an L shape and
/// two diagonal lines. The line from the bottom edge to the right edge cuts the background in
/// two with `Four` only.
fn region_input() -> IndexedBuffer {
    let mut canvas = IndexedBuffer::new(48, 32, 0).unwrap();
    let mut fill = |x0: u32, y0: u32, x1: u32, y1: u32, index: u8| {
        for y in y0..y1 {
            for x in x0..x1 {
                canvas.set(x, y, index).unwrap();
            }
        }
    };
    // Filled block.
    fill(2, 2, 12, 8, 2);
    // Hollow square with the background inside.
    fill(14, 2, 24, 12, 3);
    fill(16, 4, 22, 10, 0);
    // L shape.
    fill(2, 26, 12, 29, 2);
    fill(2, 16, 5, 26, 2);
    // Checkerboard patch of light and red.
    for y in 2..10 {
        for x in 28..36 {
            canvas
                .set(x, y, if (x + y) % 2 == 0 { 1 } else { 2 })
                .unwrap();
        }
    }
    // A short diagonal line inside the background.
    for i in 0..10 {
        canvas.set(8 + i, 14 + i, 1).unwrap();
    }
    // A diagonal line from the bottom edge to the right edge.
    for i in 0..20 {
        canvas.set(28 + i, 31 - i, 3).unwrap();
    }
    canvas
}

/// Colors every pixel by the label of its region, modulo 12.
fn label_image(regions: &Regions) -> IndexedBuffer {
    let pixels = regions.labels().iter().map(|&l| (l % 12) as u8).collect();
    IndexedBuffer::from_pixels(regions.width(), regions.height(), pixels).unwrap()
}

#[test]
fn regions_with_four_and_eight_neighbours() {
    let input = region_input();
    octobit_golden::check_indexed("core/regions-input.png", &input, &region_palette());

    let four = Regions::find(&input, Connectivity::Four).unwrap();
    let eight = Regions::find(&input, Connectivity::Eight).unwrap();
    octobit_golden::check_indexed(
        "core/regions-four.png",
        &label_image(&four),
        &label_palette(),
    );
    octobit_golden::check_indexed(
        "core/regions-eight.png",
        &label_image(&eight),
        &label_palette(),
    );
}

/// Fills a rectangle of a layer with one color.
fn paint(doc: &mut Document, layer: LayerId, rect: Rect, color: [u8; 4]) {
    let bytes = color.repeat((rect.width * rect.height) as usize);
    doc.write_pixels(layer, 0, rect, &bytes).unwrap();
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// A 24x16 scene: an opaque background, a layer of half-transparent pixels, a layer at
/// opacity 96, a hidden layer, a group at opacity 128 whose overlapping layers are composited
/// on their own first, and stripes clipped to the pixels of their parent layer.
#[test]
fn composite_of_layers_with_opacity_groups_and_clipping() {
    let mut doc = Document::new(24, 16).unwrap();
    let back = doc.add_layer("background", Place::Top).unwrap();
    paint(&mut doc, back, rect(0, 0, 24, 16), [29, 43, 83, 255]);
    paint(&mut doc, back, rect(0, 12, 24, 4), [0, 135, 81, 255]);

    let glass = doc.add_layer("glass", Place::Top).unwrap();
    paint(&mut doc, glass, rect(1, 1, 8, 8), [255, 241, 232, 128]);
    paint(&mut doc, glass, rect(3, 3, 4, 4), [255, 236, 39, 200]);

    let shadow = doc.add_layer("shadow", Place::Top).unwrap();
    paint(&mut doc, shadow, rect(5, 10, 14, 4), [0, 0, 0, 255]);
    doc.set_opacity(shadow, 96).unwrap();

    let hidden = doc.add_layer("hidden", Place::Top).unwrap();
    paint(&mut doc, hidden, rect(0, 0, 24, 16), [255, 0, 255, 255]);
    doc.set_visible(hidden, false).unwrap();

    let ghost = doc.add_group("ghost", Place::Top).unwrap();
    let red = doc.add_layer("red", Place::Inside(ghost)).unwrap();
    paint(&mut doc, red, rect(10, 2, 6, 6), [255, 0, 77, 255]);
    let green = doc.add_layer("green", Place::Inside(ghost)).unwrap();
    paint(&mut doc, green, rect(13, 5, 6, 6), [0, 228, 54, 255]);
    doc.set_opacity(ghost, 128).unwrap();

    let mask = doc.add_layer("mask", Place::Top).unwrap();
    for i in 0..8 {
        paint(
            &mut doc,
            mask,
            rect(15 + i, 8 + i.min(7), 1, 8 - i.min(7)),
            [194, 195, 199, 255],
        );
    }
    let stripes = doc.add_layer("stripes", Place::Inside(mask)).unwrap();
    for y in (0..16).step_by(2) {
        paint(&mut doc, stripes, rect(0, y, 24, 1), [255, 163, 0, 255]);
    }

    let composite = doc.composite(0, rect(0, 0, 24, 16)).unwrap();
    octobit_golden::check_rgba("core/composite.png", &composite);

    // The colors of a rectangle match the whole image.
    let part = doc.composite(0, rect(9, 4, 7, 9)).unwrap();
    for y in 0..9 {
        for x in 0..7 {
            assert_eq!(part.get(x, y), composite.get(9 + x, 4 + y));
        }
    }
    assert_ne!(composite.get(0, 0), Some(Rgba8::opaque(255, 0, 255)));
}
