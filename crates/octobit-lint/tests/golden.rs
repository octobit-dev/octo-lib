//! Golden-image tests for `octobit-lint`. Expected images are in `tests/golden/lint/` at the
//! workspace root; the `octobit-golden` crate explains how to update them.

use octobit_core::{IndexedBuffer, Palette, Rgba8, RgbaBuffer};
use octobit_lint::{Finding, Rule, off_palette, off_palette_indexed, orphan_pixels};

fn hex(color: u32) -> Rgba8 {
    Rgba8::opaque((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

/// The palette the sprite should use: transparent, outline, body, highlight, line and eye.
fn palette() -> Palette {
    let colors = [0x1d2b53, 0x29adff, 0xfff1e8, 0xff004d, 0x000000];
    Palette::new(
        std::iter::once(Rgba8::TRANSPARENT)
            .chain(colors.map(hex))
            .collect(),
    )
    .unwrap()
}

/// The palette with two extra colors that are close to palette colors but not in it: the body
/// color off by one in red, and the outline color at alpha 200.
fn extended_palette() -> Palette {
    let mut colors = palette().colors().to_vec();
    colors.push(hex(0x2aadff));
    colors.push(Rgba8::new(0x1d, 0x2b, 0x53, 200));
    Palette::new(colors).unwrap()
}

const OUTLINE: u8 = 1;
const BODY: u8 = 2;
const HIGHLIGHT: u8 = 3;
const LINE: u8 = 4;
const EYE: u8 = 5;
const NEAR_BODY: u8 = 6;
const SEMI_OUTLINE: u8 = 7;

/// A 32x24 sprite in the indices of [`extended_palette`]: a 1-pixel diagonal line, an outlined
/// body with a highlight and an eye, four stray pixels and four off-palette pixels.
fn sprite() -> IndexedBuffer {
    let mut image = IndexedBuffer::new(32, 24, 0).unwrap();
    let mut fill = |x0: u32, y0: u32, x1: u32, y1: u32, index: u8| {
        for y in y0..=y1 {
            for x in x0..=x1 {
                image.set(x, y, index).unwrap();
            }
        }
    };
    // Body with an outline, a highlight and an eye.
    fill(14, 4, 29, 19, OUTLINE);
    fill(15, 5, 28, 18, BODY);
    fill(17, 7, 19, 8, HIGHLIGHT);
    fill(24, 8, 25, 9, EYE);
    // Orphans: a stray highlight and a stray eye pixel in the body, a body pixel in the
    // background and a line pixel in the top right corner.
    fill(21, 14, 21, 14, HIGHLIGHT);
    fill(20, 17, 20, 17, EYE);
    fill(5, 4, 5, 4, BODY);
    fill(31, 0, 31, 0, LINE);
    // Off-palette: two neighbouring pixels of a near-body color (not orphans), one lone
    // near-body pixel and one semi-transparent outline pixel (both also orphans).
    fill(16, 16, 17, 16, NEAR_BODY);
    fill(27, 12, 27, 12, NEAR_BODY);
    fill(14, 10, 14, 10, SEMI_OUTLINE);
    // A 1-pixel diagonal line, which is not an orphan.
    for i in 0..10 {
        image.set(1 + i, 22 - i, LINE).unwrap();
    }
    image
}

fn to_rgba(image: &IndexedBuffer, palette: &Palette) -> RgbaBuffer {
    let bytes = image
        .pixels()
        .iter()
        .flat_map(|&i| {
            let c = palette.get(i).unwrap();
            [c.r, c.g, c.b, c.a]
        })
        .collect();
    RgbaBuffer::from_bytes(image.width(), image.height(), bytes).unwrap()
}

fn positions(findings: &[Finding]) -> Vec<(u32, u32)> {
    findings.iter().map(|f| (f.x, f.y)).collect()
}

#[test]
fn sprite_findings() {
    let indexed = sprite();
    let extended = extended_palette();
    let input = to_rgba(&indexed, &extended);
    octobit_golden::check_rgba("lint/sprite.png", &input);

    let palette = palette();
    let orphans = orphan_pixels(&indexed);
    let off = off_palette(&input, &palette);
    assert_eq!(
        positions(&orphans),
        [(31, 0), (5, 4), (14, 10), (27, 12), (21, 14), (20, 17)]
    );
    assert_eq!(positions(&off), [(14, 10), (27, 12), (16, 16), (17, 16)]);
    assert!(orphans.iter().all(|f| f.rule == Rule::OrphanPixel));
    assert!(off.iter().all(|f| f.rule == Rule::OffPalette));
    assert_eq!(off_palette_indexed(&indexed, &palette), off);

    // The overlay: the sprite dimmed, then one marker color per rule and one for both.
    let dim = |c: Rgba8| {
        if c.a == 0 {
            Rgba8::opaque(24, 24, 24)
        } else {
            Rgba8::opaque(c.r / 3 + 32, c.g / 3 + 32, c.b / 3 + 32)
        }
    };
    let mut colors: Vec<Rgba8> = extended.colors().iter().map(|&c| dim(c)).collect();
    let orphan_marker = colors.len() as u8;
    let off_marker = orphan_marker + 1;
    let both_marker = orphan_marker + 2;
    colors.extend([hex(0xffec27), hex(0x00e436), hex(0xffffff)]);
    let overlay_palette = Palette::new(colors).unwrap();

    let mut overlay = indexed.clone();
    for finding in &orphans {
        overlay.set(finding.x, finding.y, orphan_marker).unwrap();
    }
    for finding in &off {
        let both = orphans.iter().any(|o| (o.x, o.y) == (finding.x, finding.y));
        let marker = if both { both_marker } else { off_marker };
        overlay.set(finding.x, finding.y, marker).unwrap();
    }
    octobit_golden::check_indexed("lint/findings.png", &overlay, &overlay_palette);
}
