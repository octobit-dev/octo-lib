//! Golden-image tests for `octobit-lint`. Expected images are in `tests/golden/lint/` at the
//! workspace root; the `octobit-golden` crate explains how to update them.

use octobit_core::{IndexedBuffer, Palette, Rgba8, RgbaBuffer};
use octobit_lint::{
    Finding, NEAR_DUPLICATE_DISTANCE, PaletteFinding, Rule, double_pixels, fix_double_pixels,
    fix_near_duplicate_colors, fix_off_palette, fix_orphan_pixels, fix_semi_transparent_pixels,
    fix_unused_colors, near_duplicate_colors, off_palette, off_palette_indexed, orphan_pixels,
    semi_transparent_pixels, unused_colors,
};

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
    let orphans = orphan_pixels(&indexed).unwrap();
    let off = off_palette(&input, &palette).unwrap();
    assert_eq!(
        positions(&orphans),
        [(31, 0), (5, 4), (14, 10), (27, 12), (21, 14), (20, 17)]
    );
    assert_eq!(positions(&off), [(14, 10), (27, 12), (16, 16), (17, 16)]);
    assert!(orphans.iter().all(|f| f.rule == Rule::OrphanPixel));
    assert!(off.iter().all(|f| f.rule == Rule::OffPalette));
    assert_eq!(off_palette_indexed(&indexed, &palette).unwrap(), off);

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

/// The palette of the outline sprite: transparent, outline, body, highlight, an unused green
/// and a body color one step off in red, which is a near duplicate.
fn outline_palette() -> Palette {
    let colors = [0x1d2b53, 0x29adff, 0xfff1e8, 0x00e436, 0x2aadff];
    Palette::new(
        std::iter::once(Rgba8::TRANSPARENT)
            .chain(colors.map(hex))
            .collect(),
    )
    .unwrap()
}

/// Colors the outline sprite uses that are not in [`outline_palette`]: the outline at alpha
/// 200, a dark red and the body at alpha 60. They follow the palette, so their indices are off
/// the palette.
fn extras() -> [Rgba8; 3] {
    [
        Rgba8::new(0x1d, 0x2b, 0x53, 200),
        hex(0x7e2553),
        Rgba8::new(0x29, 0xad, 0xff, 60),
    ]
}

fn with_extras(palette: &Palette) -> Palette {
    Palette::new(palette.colors().iter().copied().chain(extras()).collect()).unwrap()
}

/// A 20x16 blob with a 1-pixel outline. Planted: doubles at (4, 2) and (15, 13), a stray
/// highlight pixel and a faint pixel in the corner (orphans), two near-duplicate body pixels, two
/// semi-transparent outline pixels and two dark red pixels (off the palette).
fn outline_sprite() -> IndexedBuffer {
    let rows = [
        "....................",
        ".......oooooo.......",
        "....ooobbbbbboo.....",
        "....obbbbbbbbbbo....",
        "...obbhhbbbbbbbbo...",
        "...obbhhbbbbbbbbo...",
        "..obbbbbbbbbbnnbbo..",
        "..obbbbbbbbbbbbbbo..",
        "..obbbbbbbbbbbbbbo..",
        "..obbbbbbbbbhbbbbo..",
        "...obbbbbbbbbbbbo...",
        "...obbbbbbxxbbbbo...",
        "....obbbbbbbbbbo....",
        ".....oobbbbbbooo....",
        ".......oossoo.......",
        "f...................",
    ];
    let pixels = rows
        .concat()
        .bytes()
        .map(|c| match c {
            b'.' => 0,
            b'o' => 1,
            b'b' => 2,
            b'h' => 3,
            b'n' => 5,
            b's' => 6,
            b'x' => 7,
            b'f' => 8,
            _ => unreachable!(),
        })
        .collect();
    IndexedBuffer::from_pixels(20, 16, pixels).unwrap()
}

#[test]
fn outline_findings_and_fixes() {
    let indexed = outline_sprite();
    let palette = outline_palette();
    let extended = with_extras(&palette);
    let input = to_rgba(&indexed, &extended);
    octobit_golden::check_rgba("lint/outline.png", &input);

    let orphans = orphan_pixels(&indexed).unwrap();
    let doubles = double_pixels(&indexed).unwrap();
    let off = off_palette(&input, &palette).unwrap();
    let semi = semi_transparent_pixels(&input).unwrap();
    assert_eq!(positions(&orphans), [(12, 9), (0, 15)]);
    assert_eq!(positions(&doubles), [(4, 2), (15, 13)]);
    assert_eq!(
        positions(&off),
        [(10, 11), (11, 11), (9, 14), (10, 14), (0, 15)]
    );
    assert_eq!(positions(&semi), [(9, 14), (10, 14), (0, 15)]);

    let unused = unused_colors(&indexed, &palette);
    let near = near_duplicate_colors(&palette, NEAR_DUPLICATE_DISTANCE).unwrap();
    let unused_rule = Rule::UnusedColor;
    let near_rule = Rule::NearDuplicateColor;
    assert_eq!(
        unused,
        [PaletteFinding {
            rule: unused_rule,
            index: 4,
            other: None
        }]
    );
    assert_eq!(
        near,
        [PaletteFinding {
            rule: near_rule,
            index: 2,
            other: Some(5)
        }]
    );

    // The overlay: the sprite dimmed, then one marker color per pixel rule and one for a pixel
    // with several findings.
    let dim = |c: Rgba8| {
        if c.a == 0 {
            Rgba8::opaque(24, 24, 24)
        } else {
            Rgba8::opaque(c.r / 3 + 32, c.g / 3 + 32, c.b / 3 + 32)
        }
    };
    let mut colors: Vec<Rgba8> = extended.colors().iter().map(|&c| dim(c)).collect();
    let first_marker = colors.len() as u8;
    colors.extend([0xffec27, 0xff77a8, 0x00e436, 0x83769c, 0xffffff].map(hex));
    let overlay_palette = Palette::new(colors).unwrap();
    let mut overlay = indexed.clone();
    let mut marked: Vec<(u32, u32)> = Vec::new();
    for (marker, findings) in (first_marker..).zip([&orphans, &doubles, &off, &semi]) {
        for f in findings {
            let several = marked.contains(&(f.x, f.y));
            overlay
                .set(f.x, f.y, if several { first_marker + 4 } else { marker })
                .unwrap();
            marked.push((f.x, f.y));
        }
    }
    octobit_golden::check_indexed("lint/outline-findings.png", &overlay, &overlay_palette);

    // All fixes: palette first, then the indexed pixel rules, then the RGBA rules.
    let mut fixed = indexed.clone();
    let merge = fix_near_duplicate_colors(&palette, &near);
    fixed.apply(&merge.pixel_changes(&fixed).unwrap()).unwrap();
    let unused = unused_colors(&fixed, &merge.palette);
    let removal = fix_unused_colors(&merge.palette, &unused);
    fixed
        .apply(&removal.pixel_changes(&fixed).unwrap())
        .unwrap();
    let palette = removal.palette;
    assert_eq!(
        palette.colors(),
        &[
            Rgba8::TRANSPARENT,
            hex(0x1d2b53),
            hex(0x29adff),
            hex(0xfff1e8)
        ]
    );

    let changes = fix_orphan_pixels(&fixed, &orphan_pixels(&fixed).unwrap()).unwrap();
    fixed.apply(&changes).unwrap();
    let changes = fix_double_pixels(&fixed, &double_pixels(&fixed).unwrap()).unwrap();
    fixed.apply(&changes).unwrap();

    let mut output = to_rgba(&fixed, &with_extras(&palette));
    for change in
        fix_semi_transparent_pixels(&output, &semi_transparent_pixels(&output).unwrap()).unwrap()
    {
        output.set(change.x, change.y, change.color).unwrap();
    }
    for change in
        fix_off_palette(&output, &palette, &off_palette(&output, &palette).unwrap()).unwrap()
    {
        output.set(change.x, change.y, change.color).unwrap();
    }
    octobit_golden::check_rgba("lint/outline-fixed.png", &output);

    assert!(orphan_pixels(&fixed).unwrap().is_empty());
    assert!(double_pixels(&fixed).unwrap().is_empty());
    assert!(off_palette(&output, &palette).unwrap().is_empty());
    assert!(semi_transparent_pixels(&output).unwrap().is_empty());
    assert!(unused_colors(&fixed, &palette).is_empty());
    assert!(
        near_duplicate_colors(&palette, NEAR_DUPLICATE_DISTANCE)
            .unwrap()
            .is_empty()
    );
}
