//! Golden-image tests for `octobit-pixel`. Expected images are in `tests/golden/pixel/` at
//! the workspace root; the `octobit-golden` crate explains how to update them.

use octobit_core::{Connectivity, IndexedBuffer, Palette, Rgba8, RgbaBuffer};
use octobit_pixel::{
    Dither, OutlineSide, downscale, generate_palette, map_to_palette, outline, scale2x, upscale,
};

/// A 120x80 test card from integer arithmetic only: hue runs from left to right, white blends
/// in at the top and black at the bottom, and the right 12 columns fade to transparent.
fn sweep() -> RgbaBuffer {
    let (width, height) = (120u32, 80u32);
    let mut bytes = Vec::new();
    for y in 0..height {
        for x in 0..width {
            // Six hue segments of 20 pixels: red, yellow, green, cyan, blue, magenta.
            let step = (x % 20) * 255 / 19;
            let [r, g, b] = match x / 20 {
                0 => [255, step, 0],
                1 => [255 - step, 255, 0],
                2 => [0, 255, step],
                3 => [0, 255 - step, 255],
                4 => [step, 0, 255],
                _ => [255, 0, 255 - step],
            };
            let blend = |channel: u32| {
                if y < height / 2 {
                    let white = height / 2 - y;
                    (channel * (height / 2 - white) + 255 * white) / (height / 2)
                } else {
                    channel * (height - y) / (height / 2)
                }
            };
            let alpha = if x < width - 12 {
                255
            } else {
                (width - 1 - x) * 255 / 11
            };
            bytes.extend([r, g, b, alpha].map(|v| v as u8));
            let last = bytes.len() - 4;
            for channel in &mut bytes[last..last + 3] {
                *channel = blend(u32::from(*channel)) as u8;
            }
        }
    }
    RgbaBuffer::from_bytes(width, height, bytes).unwrap()
}

/// The PICO-8 palette with a transparent color in front.
fn palette() -> Palette {
    let colors = [
        0x000000, 0x1d2b53, 0x7e2553, 0x008751, 0xab5236, 0x5f574f, 0xc2c3c7, 0xfff1e8, 0xff004d,
        0xffa300, 0xffec27, 0x00e436, 0x29adff, 0x83769c, 0xff77a8, 0xffccaa,
    ];
    let opaque = colors
        .iter()
        .map(|&c: &u32| Rgba8::opaque((c >> 16) as u8, (c >> 8) as u8, c as u8));
    Palette::new(std::iter::once(Rgba8::TRANSPARENT).chain(opaque).collect()).unwrap()
}

#[test]
fn photo_to_template() {
    let input = sweep();
    octobit_golden::check_rgba("pixel/sweep.png", &input);

    let small = downscale(&input, 48, 32).unwrap();
    octobit_golden::check_rgba("pixel/sweep-48x32.png", &small);

    let palette = palette();
    for (name, dither) in [
        ("none", Dither::None),
        ("bayer", Dither::Bayer),
        ("floyd-steinberg", Dither::FloydSteinberg),
    ] {
        let template = map_to_palette(&small, &palette, dither).unwrap();
        octobit_golden::check_indexed(
            &format!("pixel/sweep-48x32-{name}.png"),
            &template,
            &palette,
        );
    }
}

/// The test card in a palette generated for it: 8 and 16 colors, the first of them
/// transparent for the faded columns on the right, mapped without dithering.
#[test]
fn photo_to_generated_palette() {
    let input = sweep();
    for colors in [8, 16] {
        let palette = generate_palette(&input, colors).unwrap();
        assert_eq!(palette.colors().len(), colors);
        let template = map_to_palette(&input, &palette, Dither::None).unwrap();
        octobit_golden::check_indexed(
            &format!("pixel/sweep-palette-{colors}.png"),
            &template,
            &palette,
        );
    }
}

/// A 16x16 sprite from integer arithmetic only: a red ball with a dark outline on a
/// transparent background, crossed by a 1-pixel white diagonal line.
fn sprite() -> IndexedBuffer {
    let mut pixels = Vec::new();
    for y in 0..16i32 {
        for x in 0..16i32 {
            // Squared distance from the center (7.5, 7.5), in half pixels.
            let distance = (2 * x - 15).pow(2) + (2 * y - 15).pow(2);
            let index = if x + y == 15 {
                3
            } else if distance <= 121 {
                2
            } else if distance <= 196 {
                1
            } else {
                0
            };
            pixels.push(index);
        }
    }
    IndexedBuffer::from_pixels(16, 16, pixels).unwrap()
}

/// Transparent, dark outline, red and white.
fn sprite_palette() -> Palette {
    Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(0x1d, 0x2b, 0x53),
        Rgba8::opaque(0xff, 0x00, 0x4d),
        Rgba8::opaque(0xff, 0xf1, 0xe8),
    ])
    .unwrap()
}

#[test]
fn sprite_for_print() {
    let input = sprite();
    let palette = sprite_palette();
    octobit_golden::check_indexed("pixel/sprite.png", &input, &palette);

    let x4 = upscale(&input, 4).unwrap();
    octobit_golden::check_indexed("pixel/sprite-x4.png", &x4, &palette);

    let smooth = scale2x(&input).unwrap();
    octobit_golden::check_indexed("pixel/sprite-scale2x.png", &smooth, &palette);

    let twice = scale2x(&smooth).unwrap();
    octobit_golden::check_indexed("pixel/sprite-scale2x-twice.png", &twice, &palette);
}

/// The sprite with a yellow outline (index 4): outside, around the ball, and inside, on its
/// own edge pixels, each with 4 and with 8 neighbours.
#[test]
fn sprite_outline() {
    let input = sprite();
    let mut colors = sprite_palette().colors().to_vec();
    colors.push(Rgba8::opaque(0xff, 0xec, 0x27));
    let palette = Palette::new(colors).unwrap();
    for (side, side_name) in [
        (OutlineSide::Outside, "outside"),
        (OutlineSide::Inside, "inside"),
    ] {
        for (connectivity, neighbours) in [(Connectivity::Four, 4), (Connectivity::Eight, 8)] {
            let outlined = outline(&input, 4, 0, side, connectivity).unwrap();
            octobit_golden::check_indexed(
                &format!("pixel/sprite-outline-{side_name}-{neighbours}.png"),
                &outlined,
                &palette,
            );
        }
    }
}
