//! Golden-image tests for `octobit-pixel`. Expected images are in `tests/golden/pixel/` at
//! the workspace root; the `octobit-golden` crate explains how to update them.

use octobit_core::{Palette, Rgba8, RgbaBuffer};
use octobit_pixel::{Dither, downscale, map_to_palette};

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
