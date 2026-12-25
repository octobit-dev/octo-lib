//! Golden-image tests for `octobit-core`. Expected images are in `tests/golden/core/` at the
//! workspace root; the `octobit-golden` crate explains how to update them.

#[cfg(feature = "gif")]
use octobit_core::gif::AnimationEncoder;
use octobit_core::{
    BlendMode, Connectivity, Document, IndexedBuffer, LayerId, Mask, Palette, PixelFormat, Place,
    Rect, Regions, Rgba8, RgbaBuffer, Selection, Shape, Span, Style, Template, ellipse, line,
    polygon, rectangle,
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
    let last = 32;
    let mut border = Vec::new();
    border.extend((0..last).map(|x| (x, 0)));
    border.extend((0..last).map(|y| (last, y)));
    border.extend((0..last).map(|x| (last - x, last)));
    border.extend((0..last).map(|y| (0, last - y)));

    let mut canvas = IndexedBuffer::new(SIZE, SIZE, 0).unwrap();
    for (n, &end) in border.iter().step_by(4).enumerate() {
        let index = 1 + (n % 3) as u8;
        for (x, y) in line((16, 16), end) {
            let (x, y) = (u32::try_from(x).unwrap(), u32::try_from(y).unwrap());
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
    let progress = template.progress(&canvas).unwrap();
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
    doc.write_rgba(layer, 0, rect, &bytes, None).unwrap();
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
    let back = doc
        .add_layer("background", Place::Top, PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, back, rect(0, 0, 24, 16), [29, 43, 83, 255]);
    paint(&mut doc, back, rect(0, 12, 24, 4), [0, 135, 81, 255]);

    let glass = doc
        .add_layer("glass", Place::Top, PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, glass, rect(1, 1, 8, 8), [255, 241, 232, 128]);
    paint(&mut doc, glass, rect(3, 3, 4, 4), [255, 236, 39, 200]);

    let shadow = doc
        .add_layer("shadow", Place::Top, PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, shadow, rect(5, 10, 14, 4), [0, 0, 0, 255]);
    doc.set_opacity(shadow, 96).unwrap();

    let hidden = doc
        .add_layer("hidden", Place::Top, PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, hidden, rect(0, 0, 24, 16), [255, 0, 255, 255]);
    doc.set_visible(hidden, false).unwrap();

    let ghost = doc.add_group("ghost", Place::Top).unwrap();
    let red = doc
        .add_layer("red", Place::Inside(ghost), PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, red, rect(10, 2, 6, 6), [255, 0, 77, 255]);
    let green = doc
        .add_layer("green", Place::Inside(ghost), PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, green, rect(13, 5, 6, 6), [0, 228, 54, 255]);
    doc.set_opacity(ghost, 128).unwrap();

    let mask = doc
        .add_layer("mask", Place::Top, PixelFormat::Rgba)
        .unwrap();
    for i in 0..8 {
        paint(
            &mut doc,
            mask,
            rect(15 + i, 8 + i.min(7), 1, 8 - i.min(7)),
            [194, 195, 199, 255],
        );
    }
    let stripes = doc
        .add_layer("stripes", Place::Inside(mask), PixelFormat::Rgba)
        .unwrap();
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

/// A 32x32 RGBA image from a function of x and y.
fn gradient(pixel: impl Fn(u8, u8) -> [u8; 4]) -> Vec<u8> {
    (0..32 * 32u32)
        .flat_map(|i| pixel((i % 32) as u8, (i / 32) as u8))
        .collect()
}

/// A 32x32 document with one layer: a gradient whose alpha falls from 255 to 15 in its
/// lower half.
fn blend_backdrop() -> (Document, LayerId) {
    let back = gradient(|x, y| {
        let alpha = if y < 16 { 255 } else { 255 - (y - 15) * 15 };
        [x * 8 + 4, y * 8 + 4, 255 - x * 8, alpha]
    });
    let mut doc = Document::new(32, 32).unwrap();
    let layer = doc
        .add_layer("back", Place::Top, PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(layer, 0, rect(0, 0, 32, 32), &back, None)
        .unwrap();
    (doc, layer)
}

/// One composite per blend mode: the backdrop of [`blend_backdrop`] under a gradient whose
/// alpha falls from 255 to 75 in its right half and that uses the mode.
#[test]
fn composite_of_every_blend_mode() {
    let names = [
        (BlendMode::Normal, "normal"),
        (BlendMode::Multiply, "multiply"),
        (BlendMode::Screen, "screen"),
        (BlendMode::Overlay, "overlay"),
        (BlendMode::Darken, "darken"),
        (BlendMode::Lighten, "lighten"),
        (BlendMode::HardLight, "hard-light"),
        (BlendMode::Difference, "difference"),
        (BlendMode::Exclusion, "exclusion"),
        (BlendMode::Addition, "addition"),
        (BlendMode::Subtract, "subtract"),
    ];
    assert_eq!(names.len(), BlendMode::ALL.len());
    let front = gradient(|x, y| {
        let alpha = if x < 16 { 255 } else { 255 - (x - 15) * 11 };
        [255 - y * 8, x * 4 + 64, (x * 8) ^ (y * 8), alpha]
    });
    let (normal, _) = blend_backdrop();
    for (mode, name) in names {
        let mut doc = normal.clone();
        let layer = doc
            .add_layer("front", Place::Top, PixelFormat::Rgba)
            .unwrap();
        doc.write_rgba(layer, 0, rect(0, 0, 32, 32), &front, None)
            .unwrap();
        doc.set_blend_mode(layer, mode).unwrap();
        let composite = doc.composite(0, rect(0, 0, 32, 32)).unwrap();
        octobit_golden::check_rgba(&format!("core/blend-{name}.png"), &composite);
    }
}

/// A layer clipped to a base over the backdrop: the base is a diamond of skin color, opaque
/// on the left and at alpha 140 on the right, and the clipped layer covers the canvas with
/// diagonal stripes in `mode`. Outside the diamond the composite is the backdrop alone.
fn clipped_composite(mode: BlendMode, color: [u8; 3]) -> RgbaBuffer {
    let (mut doc, _) = blend_backdrop();
    let backdrop = doc.composite(0, rect(0, 0, 32, 32)).unwrap();
    let base = doc
        .add_layer("base", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let diamond = gradient(|x, y| {
        let inside = x.abs_diff(16) + y.abs_diff(16) <= 12;
        match (inside, x < 16) {
            (false, _) => [0; 4],
            (true, true) => [230, 180, 140, 255],
            (true, false) => [230, 180, 140, 140],
        }
    });
    doc.write_rgba(base, 0, rect(0, 0, 32, 32), &diamond, None)
        .unwrap();
    let stripes = gradient(|x, y| {
        let alpha = if (x + y) % 8 < 4 { 255 } else { 0 };
        [color[0], color[1], color[2], alpha]
    });
    let child = doc
        .add_layer("child", Place::Inside(base), PixelFormat::Rgba)
        .unwrap();
    doc.write_rgba(child, 0, rect(0, 0, 32, 32), &stripes, None)
        .unwrap();
    doc.set_blend_mode(child, mode).unwrap();
    let composite = doc.composite(0, rect(0, 0, 32, 32)).unwrap();
    for (i, &d) in diamond.iter().enumerate().skip(3).step_by(4) {
        if d == 0 {
            let at = i - 3..i + 1;
            assert_eq!(&composite.as_bytes()[at.clone()], &backdrop.as_bytes()[at]);
        }
    }
    composite
}

/// A multiply shadow clipped to the diamond darkens it and nothing else.
#[test]
fn composite_of_a_multiply_shadow_clipped_to_a_layer() {
    let composite = clipped_composite(BlendMode::Multiply, [90, 60, 140]);
    // An opaque base pixel under a stripe: mul255(230, 90) = 81, mul255(180, 60) = 42 and
    // mul255(140, 140) = 77.
    assert_eq!(composite.get(10, 14), Some(Rgba8::opaque(81, 42, 77)));
    assert_eq!(composite.get(10, 12), Some(Rgba8::opaque(230, 180, 140)));
    octobit_golden::check_rgba("core/blend-clipped-multiply.png", &composite);
}

/// A screen light clipped to the diamond lightens it and nothing else.
#[test]
fn composite_of_a_screen_light_clipped_to_a_layer() {
    let composite = clipped_composite(BlendMode::Screen, [40, 90, 200]);
    // 230 + 40 - mul255(230, 40) = 234, 180 + 90 - 64 = 206, 140 + 200 - 110 = 230.
    assert_eq!(composite.get(10, 14), Some(Rgba8::opaque(234, 206, 230)));
    octobit_golden::check_rgba("core/blend-clipped-screen.png", &composite);
}

/// A normal group at opacity 128 over the backdrop, holding an opaque square and a gray
/// blue square in multiply mode that overlaps it and the backdrop.
#[test]
fn composite_of_a_normal_group_below_full_opacity() {
    let (mut doc, _) = blend_backdrop();
    let group = doc.add_group("group", Place::Top).unwrap();
    let square = doc
        .add_layer("square", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, square, rect(4, 4, 14, 14), [250, 200, 60, 255]);
    let shade = doc
        .add_layer("shade", Place::Inside(group), PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, shade, rect(10, 10, 18, 20), [120, 140, 200, 255]);
    doc.set_blend_mode(shade, BlendMode::Multiply).unwrap();
    let at = |doc: &Document, opacity| {
        let mut doc = doc.clone();
        doc.set_opacity(group, opacity).unwrap();
        doc.composite(0, rect(0, 0, 32, 32)).unwrap()
    };
    // The picture changes smoothly up to full opacity: from 254 to 255 no byte moves by
    // more than 1, while at 128 the backdrop shows through.
    let (full, almost, half) = (at(&doc, 255), at(&doc, 254), at(&doc, 128));
    let largest = |a: &RgbaBuffer, b: &RgbaBuffer| {
        a.as_bytes()
            .iter()
            .zip(b.as_bytes())
            .map(|(x, y)| x.abs_diff(*y))
            .max()
    };
    assert_eq!(largest(&full, &almost), Some(1));
    assert!(largest(&full, &half) > Some(60));
    octobit_golden::check_rgba("core/blend-group-opacity.png", &half);
}

/// PICO-8 colors after a transparent index 0.
fn scene_palette() -> Palette {
    let hex = [
        0x1d2b53ff, 0x7e2553ff, 0x008751ff, 0xab5236ff, 0xffa300ff, 0xffec27ff, 0xfff1e8ff,
        0xff004dff,
    ];
    let mut colors = vec![Rgba8::TRANSPARENT];
    colors.extend(hex.iter().map(|&c: &u32| {
        let [r, g, b, a] = c.to_be_bytes();
        Rgba8::new(r, g, b, a)
    }));
    Palette::new(colors).unwrap()
}

/// Two frames of a 16x12 indexed scene, side by side with a 1-pixel gap: a background linked
/// across both frames, a ball whose two cels share one image at two positions (the first
/// partly off the canvas), a shadow at cel opacity 96, and an RGBA glow at layer opacity 200
/// and cel opacity 128.
#[test]
fn composite_of_indexed_layers_with_cels_and_links() {
    let mut doc = Document::with_palette(16, 12, scene_palette(), Some(0)).unwrap();
    doc.add_frame(1).unwrap();
    let back = doc
        .add_layer("background", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(back, 0, rect(0, 0, 16, 12), &[1; 192], None)
        .unwrap();
    doc.write_indexed(back, 0, rect(0, 9, 16, 3), &[3; 48], None)
        .unwrap();
    doc.link_cel(back, 0, 1).unwrap();

    let shadow = doc
        .add_layer("shadow", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(shadow, 1, rect(6, 8, 5, 1), &[2; 5], None)
        .unwrap();
    doc.set_cel_opacity(shadow, 1, 96).unwrap();

    let ball = doc
        .add_layer("ball", Place::Top, PixelFormat::Indexed)
        .unwrap();
    #[rustfmt::skip]
    let pixels = [
        0, 5, 5, 5, 0,
        5, 6, 7, 5, 5,
        5, 7, 5, 5, 4,
        5, 5, 5, 4, 4,
        0, 4, 4, 4, 0,
    ];
    doc.write_indexed(ball, 0, rect(0, 3, 5, 5), &pixels, None)
        .unwrap();
    doc.set_cel_position(ball, 0, -2, 3).unwrap();
    doc.link_cel(ball, 0, 1).unwrap();
    doc.set_cel_position(ball, 1, 6, 2).unwrap();
    // A pixel written through frame 1 shows in frame 0 too.
    doc.write_indexed(ball, 1, rect(9, 2, 1, 1), &[8], None)
        .unwrap();

    let glow = doc
        .add_layer("glow", Place::Top, PixelFormat::Rgba)
        .unwrap();
    paint(&mut doc, glow, rect(9, 6, 6, 4), [255, 241, 232, 255]);
    doc.set_cel_opacity(glow, 0, 128).unwrap();
    doc.set_opacity(glow, 200).unwrap();

    let frames: Vec<_> = (0..2)
        .map(|frame| doc.composite(frame, rect(0, 0, 16, 12)).unwrap())
        .collect();
    let mut bytes = Vec::new();
    for y in 0..12 {
        for (i, frame) in frames.iter().enumerate() {
            if i > 0 {
                bytes.extend_from_slice(&[0; 4]);
            }
            let row = 16 * 4 * y;
            bytes.extend_from_slice(&frame.as_bytes()[row..row + 16 * 4]);
        }
    }
    let image = RgbaBuffer::from_bytes(33, 12, bytes).unwrap();
    octobit_golden::check_rgba("core/cels.png", &image);
}

/// Colors for shape sheets: background, outline, fill, and the shape's bounding rectangle.
fn shape_palette() -> Palette {
    Palette::new(vec![
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(95, 87, 79),
    ])
    .unwrap()
}

/// Sets every pixel of `spans` to `index`.
fn paint_spans(buffer: &mut IndexedBuffer, spans: impl IntoIterator<Item = Span>, index: u8) {
    buffer.fill_spans(spans, index, None).unwrap();
}

/// The corners of `rect`, as a drag from its top left to its bottom right pixel gives them.
fn corners(rect: Rect) -> ((i32, i32), (i32, i32)) {
    let (x, y) = (
        i32::try_from(rect.x).unwrap(),
        i32::try_from(rect.y).unwrap(),
    );
    let (w, h) = (
        i32::try_from(rect.width).unwrap(),
        i32::try_from(rect.height).unwrap(),
    );
    ((x, y), (x + w - 1, y + h - 1))
}

/// Draws the ellipse in `rect` on its gray bounding rectangle: the fill in red under the
/// outline in light.
fn paint_ellipse(buffer: &mut IndexedBuffer, rect: Rect) {
    let (from, to) = corners(rect);
    fill(buffer, rect, 3);
    paint_spans(buffer, ellipse(from, to, Style::Fill), 2);
    paint_spans(buffer, ellipse(from, to, Style::Outline), 1);
}

/// Every ellipse from 1x1 to 12x12: width grows to the right and height downwards, each in a
/// 12x12 cell with a 1-pixel gap.
#[test]
fn ellipses_from_1x1_to_12x12() {
    const CELL: u32 = 13;
    let mut sheet = IndexedBuffer::new(12 * CELL + 1, 12 * CELL + 1, 0).unwrap();
    for h in 1..=12 {
        for w in 1..=12 {
            let (x, y) = (1 + (w - 1) * CELL, 1 + (h - 1) * CELL);
            paint_ellipse(&mut sheet, rect(x, y, w, h));
        }
    }
    octobit_golden::check_indexed("core/ellipses-small.png", &sheet, &shape_palette());
}

/// Large, flat and thin ellipses.
#[test]
fn large_and_flat_ellipses() {
    let mut sheet = IndexedBuffer::new(258, 113, 0).unwrap();
    for r in [
        rect(1, 1, 64, 64),
        rect(66, 1, 63, 40),
        rect(130, 1, 40, 63),
        rect(171, 1, 9, 50),
        rect(181, 1, 3, 60),
        rect(185, 1, 2, 30),
        rect(188, 1, 69, 69),
        rect(66, 42, 63, 9),
        rect(66, 52, 63, 4),
        rect(66, 57, 63, 3),
        rect(66, 61, 63, 2),
        rect(171, 61, 15, 9),
        rect(1, 71, 256, 30),
        rect(1, 102, 100, 10),
        rect(102, 102, 155, 5),
        rect(102, 108, 155, 4),
    ] {
        paint_ellipse(&mut sheet, r);
    }
    octobit_golden::check_indexed("core/ellipses-large.png", &sheet, &shape_palette());
}

/// Polygons filled by the nonzero rule, in red under their outline in light: a pentagram, a
/// concave lasso, a bow tie that crosses itself, a square traced twice and a 2-point line.
#[test]
fn polygon_fills() {
    let mut sheet = IndexedBuffer::new(96, 48, 0).unwrap();
    let shapes: [&[(i32, i32)]; 5] = [
        &[(16, 2), (25, 29), (2, 12), (30, 12), (7, 29)],
        &[
            (36, 3),
            (58, 6),
            (50, 14),
            (60, 26),
            (44, 30),
            (47, 18),
            (38, 22),
        ],
        &[(66, 4), (92, 26), (92, 4), (66, 26)],
        &[
            (4, 34),
            (20, 34),
            (20, 45),
            (4, 45),
            (4, 34),
            (20, 34),
            (20, 45),
            (4, 45),
        ],
        &[(30, 44), (90, 33)],
    ];
    for points in shapes {
        paint_spans(&mut sheet, polygon(points, Style::Fill).unwrap(), 2);
        paint_spans(&mut sheet, polygon(points, Style::Outline).unwrap(), 1);
    }
    octobit_golden::check_indexed("core/polygons.png", &sheet, &shape_palette());
}

/// Two selections A (an ellipse) and B (a lasso) on a 24x16 canvas, then A or B, A and B,
/// A minus B, not A, and A drawn 6 pixels to the right and 4 up, partly off the canvas, side
/// by side with a 1-pixel gap.
#[test]
fn selection_operations() {
    const W: u32 = 24;
    const H: u32 = 16;
    let canvas = rect(0, 0, W, H);
    let a = Mask::from_spans(W, H, ellipse((1, 2), (15, 13), Style::Fill).clip(canvas)).unwrap();
    let lasso = [(10, 1), (22, 6), (17, 14), (8, 11), (13, 8)];
    let b = Mask::from_spans(W, H, polygon(&lasso, Style::Fill).unwrap().clip(canvas)).unwrap();
    let combined = |op: fn(&mut Mask, &Mask) -> Result<(), octobit_core::BufferError>| {
        let mut m = a.clone();
        op(&mut m, &b).unwrap();
        m
    };
    let mut inverse = a.clone();
    inverse.invert();
    let moved = ellipse((7, -2), (21, 9), Style::Fill).clip(canvas);
    let panels = [
        a.clone(),
        b.clone(),
        combined(Mask::union),
        combined(Mask::intersect),
        combined(Mask::subtract),
        inverse,
        Mask::from_spans(W, H, moved).unwrap(),
    ];
    let mut sheet = IndexedBuffer::new((W + 1) * 7 - 1, H, 3).unwrap();
    for (i, panel) in (0..).zip(&panels) {
        for span in panel.spans() {
            for x in span.left..=span.right {
                let x = u32::try_from(x).unwrap();
                let y = u32::try_from(span.y).unwrap();
                sheet.set(i * (W + 1) + x, y, 1).unwrap();
            }
        }
        for y in 0..H {
            for x in 0..W {
                if !panel.contains(x, y) {
                    sheet.set(i * (W + 1) + x, y, 0).unwrap();
                }
            }
        }
    }
    octobit_golden::check_indexed("core/selection-operations.png", &sheet, &shape_palette());
}

/// Shapes painted with `fill_spans` on a 40x28 canvas, each clipped to it: a rectangle dragged
/// past the top left corner, an ellipse past the right edge, and a filled lasso and its
/// outline painted only inside a circular selection, whose outline is drawn in gray. The
/// same strokes on an RGBA image give the same colors and changed rectangles.
#[test]
fn fill_spans_through_a_selection() {
    const W: u32 = 40;
    const H: u32 = 28;
    let canvas = rect(0, 0, W, H);
    let palette = shape_palette();
    let selection =
        Mask::from_spans(W, H, ellipse((8, 4), (33, 27), Style::Fill).clip(canvas)).unwrap();
    let lasso = [(2, 10), (38, 6), (30, 26), (16, 14), (4, 26)];
    let polygon = |style| polygon(&lasso, style).unwrap().clip(canvas).collect();
    let strokes: [(Vec<Span>, u8, Option<&Mask>); 6] = [
        (
            rectangle((-6, -4), (9, 7), Style::Fill)
                .clip(canvas)
                .collect(),
            2,
            None,
        ),
        (
            rectangle((-6, -4), (9, 7), Style::Outline)
                .clip(canvas)
                .collect(),
            1,
            None,
        ),
        (
            ellipse((30, 1), (49, 12), Style::Outline)
                .clip(canvas)
                .collect(),
            1,
            None,
        ),
        (
            ellipse((8, 4), (33, 27), Style::Outline)
                .clip(canvas)
                .collect(),
            3,
            None,
        ),
        (polygon(Style::Fill), 2, Some(&selection)),
        (polygon(Style::Outline), 1, Some(&selection)),
    ];
    let mut sheet = IndexedBuffer::new(W, H, 0).unwrap();
    let colors = palette.colors();
    let mut image = RgbaBuffer::new(W, H, colors[0]).unwrap();
    for (spans, index, mask) in strokes {
        let changed = sheet
            .fill_spans(spans.iter().copied(), index, mask)
            .unwrap();
        let color = colors[usize::from(index)];
        assert_eq!(image.fill_spans(spans, color, mask).unwrap(), changed);
    }
    octobit_golden::check_indexed("core/fill-spans.png", &sheet, &palette);
    for y in 0..H {
        for x in 0..W {
            let index = sheet.get(x, y).unwrap();
            assert_eq!(image.get(x, y), Some(colors[usize::from(index)]));
        }
    }
}

/// Magic wand on the region input from the light diagonal line at (8, 14): contiguous with 4
/// and with 8 neighbours, and every pixel of its index. Selected pixels are yellow.
#[test]
fn magic_wand() {
    let input = region_input();
    let mut palette: Vec<Rgba8> = region_palette().colors().to_vec();
    palette.push(Rgba8::opaque(255, 236, 39));
    let palette = Palette::new(palette).unwrap();
    let (w, h) = (input.width(), input.height());
    let selections = [
        Mask::from_flood(&input, 8, 14, Connectivity::Four).unwrap(),
        Mask::from_flood(&input, 8, 14, Connectivity::Eight).unwrap(),
        Mask::from_flood(&input, 40, 2, Connectivity::Four).unwrap(),
        Mask::from_flood(&input, 40, 2, Connectivity::Eight).unwrap(),
        Mask::from_index(&input, input.get(8, 14).unwrap()).unwrap(),
    ];
    let mut sheet = IndexedBuffer::new((w + 1) * 5 - 1, h, 1).unwrap();
    for (i, selection) in (0..).zip(&selections) {
        for y in 0..h {
            for x in 0..w {
                let index = if selection.contains(x, y) {
                    4
                } else {
                    input.get(x, y).unwrap()
                };
                sheet.set(i * (w + 1) + x, y, index).unwrap();
            }
        }
    }
    octobit_golden::check_indexed("core/magic-wand.png", &sheet, &palette);
}

/// Outlines of an ellipse with a hole, a lasso, two holes and
/// two pixels that touch at a corner, and a selection past the top left edge, 8 image pixels
/// per canvas pixel. Selected pixels are gray. Lines that run right or down are white, lines
/// that run left or up are red, and the first point of each loop is blue.
#[test]
fn selection_outline() {
    const SCALE: i32 = 8;
    const W: i32 = 14;
    const H: i32 = 12;
    let fill = |spans: &mut dyn Iterator<Item = Span>| Selection::from_spans(spans).unwrap();
    let mut ring = fill(&mut ellipse((1, 1), (12, 10), Style::Fill));
    ring.subtract(&fill(&mut ellipse((4, 4), (8, 7), Style::Fill)))
        .unwrap();
    let lasso =
        fill(&mut polygon(&[(1, 1), (12, 3), (6, 6), (12, 10), (2, 9)], Style::Fill).unwrap());
    #[rustfmt::skip]
    let bytes = vec![
        1, 1, 1, 1, 1, 0, 0,
        1, 0, 1, 1, 1, 0, 0,
        1, 1, 0, 0, 1, 0, 0,
        1, 1, 1, 1, 1, 0, 0,
        0, 0, 0, 0, 0, 1, 0,
        0, 0, 0, 0, 0, 0, 1,
    ];
    let corners = Selection::from_mask(Mask::from_bytes(7, 6, bytes).unwrap(), 3, 3).unwrap();
    let past = fill(&mut ellipse((-6, -4), (5, 6), Style::Fill));

    let palette = Palette::new(vec![
        Rgba8::opaque(29, 43, 83),
        Rgba8::opaque(95, 87, 79),
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(41, 173, 255),
    ])
    .unwrap();
    let (width, height) = (W * SCALE + 1, H * SCALE + 1);
    let mut sheet = IndexedBuffer::new((width * 4) as u32, height as u32, 0).unwrap();
    for (panel, selection) in (0..).zip([ring, lasso, corners, past]) {
        // Pixels off the panel are left out.
        let mut set = |x: i32, y: i32, index: u8| {
            if (0..width).contains(&x) && (0..height).contains(&y) {
                sheet
                    .set((panel * width + x) as u32, y as u32, index)
                    .unwrap();
            }
        };
        for y in 0..H * SCALE {
            for x in 0..W * SCALE {
                if selection.contains(x / SCALE, y / SCALE) {
                    set(x, y, 1);
                }
            }
        }
        let scaled = |(x, y): (i64, i64)| (x as i32 * SCALE, y as i32 * SCALE);
        let loops = selection.outline(1000).unwrap();
        for points in &loops {
            for (i, &from) in points.iter().enumerate() {
                let to = points[(i + 1) % points.len()];
                let index = if to > from { 2 } else { 3 };
                for (x, y) in line(scaled(from), scaled(to)) {
                    set(x, y, index);
                }
            }
        }
        for points in &loops {
            let (x, y) = scaled(points[0]);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                set(x + dx, y + dy, 4);
            }
        }
    }
    octobit_golden::check_indexed("core/selection-outline.png", &sheet, &palette);
}
