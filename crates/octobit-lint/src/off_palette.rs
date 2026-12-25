use octobit_core::{BufferError, IndexedBuffer, Palette, RgbaBuffer};

use crate::memory::Lists;
use crate::nearest::Nearest;
use crate::neighbours::{confirmed_with, insertion_sort};
use crate::{Finding, RgbaChange, Rule};

/// Packs the four channels of a color into one `u32` for sorting and searching.
fn pack(pixel: [u8; 4]) -> u32 {
    u32::from_be_bytes(pixel)
}

/// Finds pixels whose exact RGBA color is not in `palette`.
///
/// Colors are compared channel by channel, with no tolerance. One exception: a fully
/// transparent pixel (alpha 0) is on the palette when the palette has any fully transparent
/// color, whatever the red, green and blue channels of either, because they are invisible.
///
/// Returns one [`Rule::OffPalette`] finding per pixel, in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the findings do not fit in memory.
pub fn off_palette(image: &RgbaBuffer, palette: &Palette) -> Result<Vec<Finding>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let colors = Colors::new(palette);
    let (pixels, _) = image.as_bytes().as_chunks::<4>();
    // `RgbaBuffer` is never empty, so `width` is at least 1.
    let width = image.width() as usize;
    let mut findings = Vec::new();
    for (y, row) in (0u32..).zip(pixels.chunks_exact(width)) {
        for (x, &pixel) in (0u32..).zip(row) {
            if !colors.contains(pixel) {
                let rule = Rule::OffPalette;
                lists.push(&mut findings, Finding { rule, x, y })?;
            }
        }
    }
    Ok(findings)
}

/// The colors of a palette, sorted for searching.
struct Colors {
    packed: Vec<u32>,
    has_transparent: bool,
}

impl Colors {
    fn new(palette: &Palette) -> Self {
        let mut packed: Vec<u32> = palette
            .colors()
            .iter()
            .map(|c| pack([c.r, c.g, c.b, c.a]))
            .collect();
        insertion_sort(&mut packed, |a, b| a < b);
        packed.dedup();
        let has_transparent = palette.colors().iter().any(|c| c.a == 0);
        Self {
            packed,
            has_transparent,
        }
    }

    /// Returns `true` if a pixel of this color is on the palette, as [`off_palette`] decides.
    fn contains(&self, pixel: [u8; 4]) -> bool {
        (pixel[3] == 0 && self.has_transparent) || self.packed.binary_search(&pack(pixel)).is_ok()
    }
}

/// Finds pixels whose index is not in `palette`: the index is equal to or larger than the
/// number of palette colors.
///
/// Returns one [`Rule::OffPalette`] finding per pixel, in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the findings do not fit in memory.
pub fn off_palette_indexed(
    image: &IndexedBuffer,
    palette: &Palette,
) -> Result<Vec<Finding>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let len = palette.colors().len();
    // `IndexedBuffer` is never empty, so `width` is at least 1.
    let width = image.width() as usize;
    let mut findings = Vec::new();
    for (y, row) in (0u32..).zip(image.pixels().chunks_exact(width)) {
        for (x, &index) in (0u32..).zip(row) {
            if usize::from(index) >= len {
                let rule = Rule::OffPalette;
                lists.push(&mut findings, Finding { rule, x, y })?;
            }
        }
    }
    Ok(findings)
}

/// Returns the changes that fix the given off-palette findings of an RGBA image: each pixel
/// takes the palette color nearest to it in OKLab, the lower index on a tie.
///
/// The rules are those of `map_to_palette` in `octobit-pixel` without dithering: a pixel with
/// alpha below 128 takes the first fully transparent palette color, if there is one. Every
/// other pixel takes one of the palette colors that are not fully transparent, compared by
/// color only, or any palette color if all of them are transparent.
///
/// Findings of other rules and pixels that [`off_palette`] does not report are skipped.
/// Returns the changes in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the changes do not fit in memory.
pub fn fix_off_palette(
    image: &RgbaBuffer,
    palette: &Palette,
    findings: &[Finding],
) -> Result<Vec<RgbaChange>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let colors = Colors::new(palette);
    let off = |x, y| {
        image
            .get(x, y)
            .is_some_and(|c| !colors.contains([c.r, c.g, c.b, c.a]))
    };
    let targets = confirmed_with(lists, findings, Rule::OffPalette, off, || {
        off_palette(image, palette)
    })?;
    let nearest = Nearest::new(palette);
    let mut changes = lists.with_room(targets.len())?;
    changes.extend(targets.into_iter().filter_map(|(x, y)| {
        let color = palette.get(nearest.index(image.get(x, y)?))?;
        Some(RgbaChange { x, y, color })
    }));
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use octobit_core::Rgba8;
    use proptest::prelude::*;

    fn positions(findings: &[Finding]) -> Vec<(u32, u32)> {
        findings.iter().map(|f| (f.x, f.y)).collect()
    }

    fn rgba(width: u32, colors: &[Rgba8]) -> RgbaBuffer {
        let bytes = colors.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
        RgbaBuffer::from_bytes(width, colors.len() as u32 / width, bytes).unwrap()
    }

    const BLACK: Rgba8 = Rgba8::opaque(0, 0, 0);
    const WHITE: Rgba8 = Rgba8::opaque(255, 255, 255);

    #[test]
    fn finds_colors_outside_the_palette() {
        let palette = Palette::new(vec![BLACK, WHITE]).unwrap();
        let image = rgba(
            3,
            &[
                BLACK,
                Rgba8::opaque(254, 255, 255),
                WHITE,
                Rgba8::new(0, 0, 0, 254),
                WHITE,
                Rgba8::opaque(1, 0, 0),
            ],
        );
        let findings = off_palette(&image, &palette).unwrap();
        assert_eq!(positions(&findings), [(1, 0), (0, 1), (2, 1)]);
        assert!(findings.iter().all(|f| f.rule == Rule::OffPalette));
    }

    #[test]
    fn transparent_pixels_match_any_transparent_palette_color() {
        let hidden_red = Rgba8::new(255, 0, 0, 0);
        let image = rgba(2, &[hidden_red, BLACK]);

        let with = Palette::new(vec![Rgba8::TRANSPARENT, BLACK]).unwrap();
        assert!(off_palette(&image, &with).unwrap().is_empty());

        let without = Palette::new(vec![BLACK]).unwrap();
        assert_eq!(positions(&off_palette(&image, &without).unwrap()), [(0, 0)]);
    }

    #[test]
    fn indexed_finds_indices_past_the_palette() {
        let palette = Palette::new(vec![BLACK, WHITE]).unwrap();
        let image = IndexedBuffer::from_pixels(3, 2, vec![0, 1, 2, 255, 1, 0]).unwrap();
        let findings = off_palette_indexed(&image, &palette).unwrap();
        assert_eq!(positions(&findings), [(2, 0), (0, 1)]);
        assert!(findings.iter().all(|f| f.rule == Rule::OffPalette));
    }

    #[test]
    fn fix_takes_the_nearest_color() {
        let red = Rgba8::opaque(200, 0, 0);
        let palette = Palette::new(vec![Rgba8::TRANSPARENT, BLACK, WHITE, red]).unwrap();
        let image = rgba(
            4,
            &[
                Rgba8::opaque(240, 240, 240),
                Rgba8::opaque(180, 20, 10),
                Rgba8::new(255, 255, 255, 100),
                Rgba8::new(10, 10, 10, 128),
            ],
        );
        let changes =
            fix_off_palette(&image, &palette, &off_palette(&image, &palette).unwrap()).unwrap();
        let colors: Vec<Rgba8> = changes.iter().map(|c| c.color).collect();
        assert_eq!(colors, [WHITE, red, Rgba8::TRANSPARENT, BLACK]);
    }

    #[test]
    fn fix_skips_pixels_on_the_palette() {
        let palette = Palette::new(vec![BLACK, WHITE]).unwrap();
        let image = rgba(2, &[BLACK, WHITE]);
        let finding = Finding {
            rule: Rule::OffPalette,
            x: 0,
            y: 0,
        };
        assert!(
            fix_off_palette(&image, &palette, &[finding])
                .unwrap()
                .is_empty()
        );
    }

    fn any_color() -> impl Strategy<Value = Rgba8> {
        // Few channel values, so palette colors and image colors often match.
        let channel = prop_oneof![Just(0u8), Just(128), Just(255)];
        (channel.clone(), channel.clone(), channel.clone(), channel)
            .prop_map(|(r, g, b, a)| Rgba8::new(r, g, b, a))
    }

    fn any_palette() -> impl Strategy<Value = Palette> {
        proptest::collection::vec(any_color(), 1..12).prop_map(|c| Palette::new(c).unwrap())
    }

    fn any_image() -> impl Strategy<Value = RgbaBuffer> {
        (1u32..10, 1u32..10).prop_flat_map(|(width, height)| {
            proptest::collection::vec(any_color(), (width * height) as usize)
                .prop_map(move |colors| rgba(width, &colors))
        })
    }

    proptest! {
        #[test]
        fn image_of_palette_colors_is_clean(
            palette in any_palette(),
            width in 1u32..10,
            height in 1u32..10,
            picks in proptest::collection::vec(any::<u8>(), 100),
        ) {
            let colors = palette.colors();
            let pixels: Vec<Rgba8> = (0..width * height)
                .map(|i| colors[usize::from(picks[i as usize % 100]) % colors.len()])
                .collect();
            prop_assert!(off_palette(&rgba(width, &pixels), &palette).unwrap().is_empty());
        }

        #[test]
        fn findings_are_exactly_the_colors_outside_the_palette(
            image in any_image(),
            palette in any_palette(),
        ) {
            let transparent = palette.colors().iter().any(|c| c.a == 0);
            let mut expected = Vec::new();
            for y in 0..image.height() {
                for x in 0..image.width() {
                    let color = image.get(x, y).unwrap();
                    if !palette.contains(color) && !(transparent && color.a == 0) {
                        expected.push((x, y));
                    }
                }
            }
            let findings = off_palette(&image, &palette).unwrap();
            prop_assert_eq!(positions(&findings), expected);
            for finding in &findings {
                prop_assert!(!palette.contains(image.get(finding.x, finding.y).unwrap()));
            }
        }

        #[test]
        fn findings_are_row_major_without_duplicates(
            image in any_image(),
            palette in any_palette(),
        ) {
            let keys: Vec<(u32, u32)> =
                off_palette(&image, &palette).unwrap().iter().map(|f| (f.y, f.x)).collect();
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
        }

        #[test]
        fn fix_puts_palette_colors_at_every_finding(image in any_image(), palette in any_palette()) {
            let findings = off_palette(&image, &palette).unwrap();
            let changes = fix_off_palette(&image, &palette, &findings).unwrap();
            prop_assert_eq!(changes.len(), findings.len());
            prop_assert!(changes.iter().all(|c| palette.contains(c.color)));
            let keys: Vec<(u32, u32)> = changes.iter().map(|c| (c.y, c.x)).collect();
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));

            let mut fixed = image.clone();
            for change in &changes {
                fixed.set(change.x, change.y, change.color).unwrap();
            }
            prop_assert!(off_palette(&fixed, &palette).unwrap().is_empty());
        }

        /// Findings out of order or repeated give the same changes as in row-major order.
        #[test]
        fn fix_ignores_the_order_of_findings(
            image in any_image(),
            palette in any_palette(),
            extra in (0u32..11, 0u32..11),
        ) {
            let mut findings = off_palette(&image, &palette).unwrap();
            let expected = fix_off_palette(&image, &palette, &findings).unwrap();
            let extra = Finding { rule: Rule::OffPalette, x: extra.0, y: extra.1 };
            if !findings.contains(&extra) {
                findings.push(extra);
            }
            findings.extend(findings.clone());
            findings.reverse();
            prop_assert_eq!(fix_off_palette(&image, &palette, &findings).unwrap(), expected);
        }

        #[test]
        fn indexed_findings_are_exactly_the_indices_past_the_palette(
            width in 1u32..10,
            height in 1u32..10,
            pixels in proptest::collection::vec(any::<u8>(), 100),
            palette in any_palette(),
        ) {
            let count = (width * height) as usize;
            let image = IndexedBuffer::from_pixels(width, height, pixels[..count].to_vec()).unwrap();
            let expected: Vec<(u32, u32)> = (0..count as u32)
                .filter(|&i| palette.get(pixels[i as usize]).is_none())
                .map(|i| (i % width, i / width))
                .collect();
            prop_assert_eq!(positions(&off_palette_indexed(&image, &palette).unwrap()), expected);
        }
    }
}
