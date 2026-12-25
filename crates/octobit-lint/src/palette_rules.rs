use octobit_core::{BufferError, IndexedBuffer, Palette, PixelChange, Rgba8};

use crate::memory::Lists;
use crate::nearest::Nearest;
use crate::{PaletteFinding, Rule};

/// The default threshold for [`near_duplicate_colors`]: an OKLab distance of 0.02, about the
/// smallest difference people see between two colors side by side.
pub const NEAR_DUPLICATE_DISTANCE: f32 = 0.02;

/// Finds palette entries that no pixel of `image` uses.
///
/// Returns one [`Rule::UnusedColor`] finding per entry, with `other` set to `None`, in index
/// order.
pub fn unused_colors(image: &IndexedBuffer, palette: &Palette) -> Vec<PaletteFinding> {
    let mut used = [false; 256];
    for &index in image.pixels() {
        used[usize::from(index)] = true;
    }
    (0..=u8::MAX)
        .zip(palette.colors())
        .filter(|&(index, _)| !used[usize::from(index)])
        .map(|(index, _)| PaletteFinding {
            rule: Rule::UnusedColor,
            index,
            other: None,
        })
        .collect()
}

/// Finds pairs of palette entries that look almost the same: the same alpha and an OKLab
/// distance below `threshold`. Two fully transparent entries are always a pair when
/// `threshold` is above 0, because their color does not show. Exact duplicates are pairs too.
///
/// Pass [`NEAR_DUPLICATE_DISTANCE`] for the default. A `threshold` of 0 or less, or NaN, finds
/// nothing.
///
/// Returns one [`Rule::NearDuplicateColor`] finding per pair, with the lower index in `index`
/// and the higher one in `other`, sorted by `index` and then `other`.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the pairs, at most 32640, do not fit in memory.
pub fn near_duplicate_colors(
    palette: &Palette,
    threshold: f32,
) -> Result<Vec<PaletteFinding>, BufferError> {
    // At most 256 colors.
    let lists = Lists::new(palette.colors().len() as u32, 1);
    let limit = threshold * threshold;
    let entries: Vec<(u8, Rgba8)> = (0..=u8::MAX)
        .zip(palette.colors().iter().copied())
        .collect();
    let labs: Vec<_> = entries.iter().map(|(_, c)| c.to_oklab()).collect();
    let mut findings = Vec::new();
    if threshold.is_nan() || threshold <= 0.0 {
        return Ok(findings);
    }
    for (i, &(index, a)) in entries.iter().enumerate() {
        for (j, &(other, b)) in entries.iter().enumerate().skip(i + 1) {
            if a.a != b.a {
                continue;
            }
            let distance = if a.a == 0 {
                0.0
            } else {
                labs[i].distance_squared(labs[j])
            };
            if distance == 0.0 || distance < limit {
                let pair = PaletteFinding {
                    rule: Rule::NearDuplicateColor,
                    index,
                    other: Some(other),
                };
                lists.push(&mut findings, pair)?;
            }
        }
    }
    Ok(findings)
}

/// A palette edit from a palette fix: the new palette and where each old index goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteFix {
    /// The palette after the fix.
    pub palette: Palette,
    /// The new index for each old index. An index past the end of the old palette moves down
    /// by the number of removed entries, so it stays past the end of the new palette.
    pub remap: [u8; 256],
}

impl PaletteFix {
    /// Returns the changes that move the pixels of `image` to their new indices, in row-major
    /// order, only for pixels whose index changes.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the changes do not fit in memory.
    pub fn pixel_changes(&self, image: &IndexedBuffer) -> Result<Vec<PixelChange>, BufferError> {
        let lists = Lists::new(image.width(), image.height());
        // `IndexedBuffer` is never empty, so `width` is at least 1.
        let width = image.width() as usize;
        let mut changes = Vec::new();
        for (y, row) in (0u32..).zip(image.pixels().chunks_exact(width)) {
            for (x, &old) in (0u32..).zip(row) {
                let index = self.remap[usize::from(old)];
                if index != old {
                    lists.push(&mut changes, PixelChange { x, y, index })?;
                }
            }
        }
        Ok(changes)
    }

    /// Builds the fix from `target`, which gives for every old index the old index it merges
    /// into, or `None` for a removed entry. Entries that are their own target stay. Removed
    /// entries take the new index `fallback` returns for their color.
    fn build(
        palette: &Palette,
        target: &[Option<u8>],
        fallback: impl Fn(&Palette, Rgba8) -> u8,
    ) -> Self {
        let colors = palette.colors();
        let kept: Vec<u8> = (0..=u8::MAX)
            .zip(target)
            .filter(|&(i, &t)| t == Some(i))
            .map(|(i, _)| i)
            .collect();
        let kept_colors: Vec<Rgba8> = kept.iter().map(|&i| colors[usize::from(i)]).collect();
        // `kept` is never empty: callers keep at least one entry.
        let new_palette = Palette::new(kept_colors).unwrap_or_else(|_| palette.clone());
        let mut position = [0u8; 256];
        for (new, &old) in (0..=u8::MAX).zip(&kept) {
            position[usize::from(old)] = new;
        }
        // At least one entry stays, so this fits in a `u8`.
        let removed = (colors.len() - kept.len()) as u8;
        let mut remap = [0u8; 256];
        for (old, slot) in (0..=u8::MAX).zip(remap.iter_mut()) {
            *slot = match target.get(usize::from(old)) {
                Some(&Some(t)) => position[usize::from(t)],
                Some(None) => fallback(&new_palette, colors[usize::from(old)]),
                None => old - removed,
            };
        }
        Self {
            palette: new_palette,
            remap,
        }
    }
}

/// Returns the fix for the given unused-color findings: the palette without those entries.
///
/// Later entries move down to fill the gaps. If the findings name every entry, entry 0 stays,
/// because a palette is never empty. A removed index maps to the nearest remaining color, as
/// in [`fix_off_palette`](crate::fix_off_palette), so an image that still uses it stays in the
/// palette. Findings of other rules and indices outside the palette are skipped.
pub fn fix_unused_colors(palette: &Palette, findings: &[PaletteFinding]) -> PaletteFix {
    let len = palette.colors().len();
    let mut target: Vec<Option<u8>> = (0..=u8::MAX).take(len).map(Some).collect();
    for finding in findings.iter().filter(|f| f.rule == Rule::UnusedColor) {
        if let Some(t) = target.get_mut(usize::from(finding.index)) {
            *t = None;
        }
    }
    if target.iter().all(Option::is_none) {
        target[0] = Some(0);
    }
    PaletteFix::build(palette, &target, |kept, color| {
        Nearest::new(kept).index(color)
    })
}

/// Returns the fix for the given near-duplicate findings: each pair merges into its lower
/// index, and the higher entry leaves the palette.
///
/// Pairs that share an entry merge into the lowest index among them. Later entries move down
/// to fill the gaps. Findings of other rules and pairs with an index outside the palette or
/// not in increasing order are skipped.
pub fn fix_near_duplicate_colors(palette: &Palette, findings: &[PaletteFinding]) -> PaletteFix {
    let len = palette.colors().len();
    let mut target: Vec<u8> = (0..=u8::MAX).take(len).collect();
    let root = |target: &[u8], mut i: u8| {
        while target[usize::from(i)] != i {
            i = target[usize::from(i)];
        }
        i
    };
    for finding in findings
        .iter()
        .filter(|f| f.rule == Rule::NearDuplicateColor)
    {
        let (a, Some(b)) = (finding.index, finding.other) else {
            continue;
        };
        if a >= b || usize::from(b) >= len {
            continue;
        }
        let (ra, rb) = (root(&target, a), root(&target, b));
        let (low, high) = (ra.min(rb), ra.max(rb));
        target[usize::from(high)] = low;
    }
    let roots: Vec<Option<u8>> = (0..=u8::MAX)
        .take(len)
        .map(|i| Some(root(&target, i)))
        .collect();
    // Every entry points at its root, which is kept, so the fallback is never used.
    PaletteFix::build(palette, &roots, |_, _| 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_tiny_threshold_still_finds_exact_duplicates() {
        let palette = Palette::new(vec![
            Rgba8::new(255, 255, 255, 255),
            Rgba8::new(255, 255, 255, 255),
            Rgba8::TRANSPARENT,
            Rgba8::new(1, 2, 3, 0),
        ])
        .unwrap();
        let pairs: Vec<_> = near_duplicate_colors(&palette, 1e-30)
            .unwrap()
            .iter()
            .map(|f| (f.index, f.other))
            .collect();
        assert_eq!(pairs, [(0, Some(1)), (2, Some(3))]);
    }

    const BLACK: Rgba8 = Rgba8::opaque(0, 0, 0);
    const WHITE: Rgba8 = Rgba8::opaque(255, 255, 255);
    const RED: Rgba8 = Rgba8::opaque(255, 0, 0);

    fn palette(colors: &[Rgba8]) -> Palette {
        Palette::new(colors.to_vec()).unwrap()
    }

    fn pairs(findings: &[PaletteFinding]) -> Vec<(u8, u8)> {
        findings
            .iter()
            .map(|f| (f.index, f.other.unwrap()))
            .collect()
    }

    #[test]
    fn finds_unused_entries() {
        let image = IndexedBuffer::from_pixels(3, 1, vec![0, 2, 7]).unwrap();
        let findings = unused_colors(&image, &palette(&[BLACK, WHITE, RED, BLACK]));
        let indices: Vec<u8> = findings.iter().map(|f| f.index).collect();
        assert_eq!(indices, [1, 3]);
        assert!(
            findings
                .iter()
                .all(|f| f.rule == Rule::UnusedColor && f.other.is_none())
        );
    }

    #[test]
    fn finds_near_duplicates_in_order() {
        let p = palette(&[
            WHITE,
            Rgba8::opaque(254, 255, 255),
            Rgba8::opaque(128, 128, 128),
            Rgba8::opaque(129, 128, 128),
            WHITE,
            Rgba8::new(255, 255, 255, 200),
            Rgba8::new(0, 0, 0, 0),
            Rgba8::new(255, 0, 0, 0),
        ]);
        let findings = near_duplicate_colors(&p, NEAR_DUPLICATE_DISTANCE).unwrap();
        assert_eq!(pairs(&findings), [(0, 1), (0, 4), (1, 4), (2, 3), (6, 7)]);
        assert!(findings.iter().all(|f| f.rule == Rule::NearDuplicateColor));
        assert!(near_duplicate_colors(&p, 0.0).unwrap().is_empty());
        assert!(near_duplicate_colors(&p, -1.0).unwrap().is_empty());
        assert!(near_duplicate_colors(&p, f32::NAN).unwrap().is_empty());
    }

    #[test]
    fn fix_removes_unused_entries() {
        let p = palette(&[BLACK, WHITE, RED, Rgba8::opaque(250, 250, 250)]);
        let image = IndexedBuffer::from_pixels(3, 1, vec![0, 2, 9]).unwrap();
        let fix = fix_unused_colors(&p, &unused_colors(&image, &p));
        assert_eq!(fix.palette, palette(&[BLACK, RED]));
        assert_eq!(fix.remap[..4], [0, 1, 1, 1]);
        // Index 9 was 5 past the end of the old palette and is 5 past the new one.
        assert_eq!(fix.remap[9], 7);
        assert_eq!(
            fix.pixel_changes(&image).unwrap(),
            [
                PixelChange {
                    x: 1,
                    y: 0,
                    index: 1
                },
                PixelChange {
                    x: 2,
                    y: 0,
                    index: 7
                }
            ]
        );
    }

    #[test]
    fn fix_keeps_entry_0_when_every_entry_is_unused() {
        let p = palette(&[BLACK, WHITE]);
        let image = IndexedBuffer::from_pixels(1, 1, vec![5]).unwrap();
        let fix = fix_unused_colors(&p, &unused_colors(&image, &p));
        assert_eq!(fix.palette, palette(&[BLACK]));
        assert_eq!(fix.remap[..2], [0, 0]);
        assert_eq!(fix.remap[5], 4);
    }

    #[test]
    fn fix_merges_near_duplicates_into_the_lower_index() {
        let near_white = Rgba8::opaque(254, 255, 255);
        let p = palette(&[BLACK, WHITE, RED, near_white, Rgba8::opaque(253, 255, 255)]);
        let findings = near_duplicate_colors(&p, NEAR_DUPLICATE_DISTANCE).unwrap();
        assert_eq!(pairs(&findings), [(1, 3), (1, 4), (3, 4)]);
        let fix = fix_near_duplicate_colors(&p, &findings);
        assert_eq!(fix.palette, palette(&[BLACK, WHITE, RED]));
        assert_eq!(fix.remap[..5], [0, 1, 2, 1, 1]);
        assert!(
            near_duplicate_colors(&fix.palette, NEAR_DUPLICATE_DISTANCE)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn fix_merges_chains_into_the_lowest_index() {
        let p = palette(&[BLACK, WHITE, RED, WHITE]);
        let pair = |index, other| PaletteFinding {
            rule: Rule::NearDuplicateColor,
            index,
            other: Some(other),
        };
        let fix = fix_near_duplicate_colors(&p, &[pair(2, 3), pair(1, 3), pair(9, 10), pair(2, 1)]);
        assert_eq!(fix.palette, palette(&[BLACK, WHITE]));
        assert_eq!(fix.remap[..4], [0, 1, 1, 1]);
    }

    fn any_color() -> impl Strategy<Value = Rgba8> {
        let channel = prop_oneof![Just(0u8), Just(1), Just(128), Just(255)];
        let alpha = prop_oneof![Just(0u8), Just(200), Just(255)];
        (channel.clone(), channel.clone(), channel, alpha)
            .prop_map(|(r, g, b, a)| Rgba8::new(r, g, b, a))
    }

    fn any_palette() -> impl Strategy<Value = Palette> {
        proptest::collection::vec(any_color(), 1..16).prop_map(|c| Palette::new(c).unwrap())
    }

    fn any_image(colors: u8) -> impl Strategy<Value = IndexedBuffer> {
        (1u32..8, 1u32..8).prop_flat_map(move |(width, height)| {
            proptest::collection::vec(0..colors, (width * height) as usize)
                .prop_map(move |pixels| IndexedBuffer::from_pixels(width, height, pixels).unwrap())
        })
    }

    fn apply(image: &IndexedBuffer, fix: &PaletteFix) -> IndexedBuffer {
        let mut fixed = image.clone();
        fixed.apply(&fix.pixel_changes(image).unwrap()).unwrap();
        fixed
    }

    /// Every pixel of `fixed` shows the color of the same pixel of `image`, or for an index
    /// outside the palette, stays outside it.
    fn same_picture(
        image: &IndexedBuffer,
        old: &Palette,
        fixed: &IndexedBuffer,
        new: &Palette,
    ) -> bool {
        image
            .pixels()
            .iter()
            .zip(fixed.pixels())
            .all(|(&a, &b)| match old.get(a) {
                Some(color) => new.get(b) == Some(color),
                None => new.get(b).is_none(),
            })
    }

    proptest! {
        #[test]
        fn unused_fix_removes_every_finding(palette in any_palette(), image in any_image(20)) {
            let findings = unused_colors(&image, &palette);
            let indices: Vec<u8> = findings.iter().map(|f| f.index).collect();
            prop_assert!(indices.windows(2).all(|pair| pair[0] < pair[1]));

            let fix = fix_unused_colors(&palette, &findings);
            let fixed = apply(&image, &fix);
            prop_assert!(same_picture(&image, &palette, &fixed, &fix.palette));
            let any_used = image.pixels().iter().any(|&i| palette.get(i).is_some());
            let after = unused_colors(&fixed, &fix.palette);
            if any_used {
                prop_assert!(after.is_empty());
            } else {
                prop_assert_eq!(after.len(), 1);
            }
            for index in 0..palette.colors().len() {
                prop_assert!(fix.palette.get(fix.remap[index]).is_some());
            }
        }

        #[test]
        fn near_duplicate_fix_removes_every_finding(
            palette in any_palette(),
            image in any_image(20),
            threshold in prop_oneof![Just(NEAR_DUPLICATE_DISTANCE), 0.0f32..0.5],
        ) {
            let findings = near_duplicate_colors(&palette, threshold).unwrap();
            let keys = pairs(&findings);
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
            prop_assert!(keys.iter().all(|&(a, b)| a < b));

            let fix = fix_near_duplicate_colors(&palette, &findings);
            prop_assert!(near_duplicate_colors(&fix.palette, threshold).unwrap().is_empty());
            prop_assert!(fix.palette.colors().iter().all(|&c| palette.contains(c)));
            for index in 0..palette.colors().len() {
                prop_assert!(fix.palette.get(fix.remap[index]).is_some());
            }
            let fixed = apply(&image, &fix);
            for (&a, &b) in image.pixels().iter().zip(fixed.pixels()) {
                prop_assert_eq!(palette.get(a).is_some(), fix.palette.get(b).is_some());
            }
        }
    }
}
