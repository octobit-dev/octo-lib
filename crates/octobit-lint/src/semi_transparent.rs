use octobit_core::{BufferError, Rgba8, RgbaBuffer};

use crate::memory::Lists;
use crate::neighbours::confirmed_with;
use crate::{Finding, RgbaChange, Rule};

/// Finds pixels that are neither opaque nor fully transparent: alpha strictly between 0 and
/// 255.
///
/// Returns one [`Rule::SemiTransparentPixel`] finding per pixel, in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the findings do not fit in memory.
pub fn semi_transparent_pixels(image: &RgbaBuffer) -> Result<Vec<Finding>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let (pixels, _) = image.as_bytes().as_chunks::<4>();
    // `RgbaBuffer` is never empty, so `width` is at least 1.
    let width = image.width() as usize;
    let mut findings = Vec::new();
    for (y, row) in (0u32..).zip(pixels.chunks_exact(width)) {
        for (x, pixel) in (0u32..).zip(row) {
            if is_semi_transparent(pixel[3]) {
                let rule = Rule::SemiTransparentPixel;
                lists.push(&mut findings, Finding { rule, x, y })?;
            }
        }
    }
    Ok(findings)
}

fn is_semi_transparent(alpha: u8) -> bool {
    alpha != 0 && alpha != 255
}

/// Returns the changes that fix the given semi-transparent findings: alpha 128 and above
/// becomes 255, alpha below 128 becomes 0. Red, green and blue stay as they are.
///
/// Findings of other rules and pixels that are not semi-transparent are skipped. Returns the
/// changes in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the changes do not fit in memory.
pub fn fix_semi_transparent_pixels(
    image: &RgbaBuffer,
    findings: &[Finding],
) -> Result<Vec<RgbaChange>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let semi = |x, y| image.get(x, y).is_some_and(|c| is_semi_transparent(c.a));
    let targets = confirmed_with(lists, findings, Rule::SemiTransparentPixel, semi, || {
        semi_transparent_pixels(image)
    })?;
    let mut changes = lists.with_room(targets.len())?;
    changes.extend(targets.into_iter().filter_map(|(x, y)| {
        let c = image.get(x, y)?;
        let a = if c.a >= 128 { 255 } else { 0 };
        let color = Rgba8::new(c.r, c.g, c.b, a);
        Some(RgbaChange { x, y, color })
    }));
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn rgba(width: u32, alphas: &[u8]) -> RgbaBuffer {
        let bytes = alphas.iter().flat_map(|&a| [10, 20, 30, a]).collect();
        RgbaBuffer::from_bytes(width, alphas.len() as u32 / width, bytes).unwrap()
    }

    #[test]
    fn finds_alpha_between_0_and_255() {
        let image = rgba(3, &[0, 1, 255, 127, 128, 254]);
        let findings = semi_transparent_pixels(&image).unwrap();
        let positions: Vec<(u32, u32)> = findings.iter().map(|f| (f.x, f.y)).collect();
        assert_eq!(positions, [(1, 0), (0, 1), (1, 1), (2, 1)]);
        assert!(
            findings
                .iter()
                .all(|f| f.rule == Rule::SemiTransparentPixel)
        );
    }

    #[test]
    fn fix_snaps_alpha_at_128() {
        let image = rgba(4, &[1, 127, 128, 254]);
        let changes =
            fix_semi_transparent_pixels(&image, &semi_transparent_pixels(&image).unwrap()).unwrap();
        let alphas: Vec<u8> = changes.iter().map(|c| c.color.a).collect();
        assert_eq!(alphas, [0, 0, 255, 255]);
        assert!(
            changes
                .iter()
                .all(|c| (c.color.r, c.color.g, c.color.b) == (10, 20, 30))
        );
    }

    #[test]
    fn fix_skips_opaque_and_transparent_pixels() {
        let image = rgba(2, &[0, 255]);
        let findings = [0, 1].map(|x| Finding {
            rule: Rule::SemiTransparentPixel,
            x,
            y: 0,
        });
        assert!(
            fix_semi_transparent_pixels(&image, &findings)
                .unwrap()
                .is_empty()
        );
    }

    proptest! {
        #[test]
        fn fix_removes_every_finding(
            width in 1u32..10,
            height in 1u32..10,
            alphas in proptest::collection::vec(any::<u8>(), 100),
        ) {
            let image = rgba(width, &alphas[..(width * height) as usize]);
            let findings = semi_transparent_pixels(&image).unwrap();
            let keys: Vec<(u32, u32)> = findings.iter().map(|f| (f.y, f.x)).collect();
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));

            let changes = fix_semi_transparent_pixels(&image, &findings).unwrap();
            prop_assert_eq!(changes.len(), findings.len());
            let mut fixed = image.clone();
            for change in &changes {
                fixed.set(change.x, change.y, change.color).unwrap();
            }
            prop_assert!(semi_transparent_pixels(&fixed).unwrap().is_empty());
        }

        /// The fix gives what sorting the changes of every requested finding gives.
        #[test]
        fn fix_matches_a_sort(
            alphas in proptest::collection::vec(any::<u8>(), 12),
            requested in proptest::collection::vec(((0u32..5, 0u32..4), any::<bool>()), 0..30),
        ) {
            let image = rgba(4, &alphas);
            let findings: Vec<Finding> = requested
                .into_iter()
                .map(|((x, y), semi)| Finding {
                    rule: if semi { Rule::SemiTransparentPixel } else { Rule::OffPalette },
                    x,
                    y,
                })
                .collect();

            let mut expected: Vec<RgbaChange> = findings
                .iter()
                .filter(|f| f.rule == Rule::SemiTransparentPixel)
                .filter_map(|f| {
                    let c = image.get(f.x, f.y)?;
                    let a = if c.a >= 128 { 255 } else { 0 };
                    is_semi_transparent(c.a).then(|| RgbaChange {
                        x: f.x,
                        y: f.y,
                        color: Rgba8::new(c.r, c.g, c.b, a),
                    })
                })
                .collect();
            expected.sort_unstable_by_key(|c| (c.y, c.x));
            expected.dedup();
            prop_assert_eq!(fix_semi_transparent_pixels(&image, &findings).unwrap(), expected);
        }
    }
}
