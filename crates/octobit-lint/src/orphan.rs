use octobit_core::{BufferError, IndexedBuffer, PixelChange};

use crate::memory::Lists;
use crate::neighbours::{Grid, NEIGHBOURS, confirmed_with, most_common};
use crate::{Finding, Rule};

/// Finds orphan pixels: pixels with no neighbour of their own color.
///
/// A pixel has up to 8 neighbours: the pixels that share an edge or a corner with it. Only
/// neighbours inside the image count. A pixel is an orphan when it has at least one neighbour
/// and none of its neighbours has the same index. Corner neighbours count, so a 1-pixel diagonal
/// line, which is common in pixel art, is not flagged. The only pixel without neighbours is the
/// pixel of a 1x1 image, so a 1x1 image has no orphans.
///
/// Returns one [`Rule::OrphanPixel`] finding per orphan, in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the findings do not fit in memory.
pub fn orphan_pixels(image: &IndexedBuffer) -> Result<Vec<Finding>, BufferError> {
    // `IndexedBuffer` is never empty, so `width` is at least 1.
    let width = image.width() as usize;
    let mut findings = Vec::new();
    if image.width() == 1 && image.height() == 1 {
        return Ok(findings);
    }
    let lists = Lists::new(image.width(), image.height());
    let rows = image.pixels().chunks_exact(width);
    let aboves = std::iter::once(None).chain(rows.clone().map(Some));
    let belows = rows.clone().skip(1).map(Some).chain([None]);
    for (((y, row), above), below) in (0u32..).zip(rows).zip(aboves).zip(belows) {
        for (x, &value) in (0u32..).zip(row.iter()) {
            let column = x as usize;
            let left = column.saturating_sub(1);
            let right = (column + 1).min(width.saturating_sub(1));
            let same = |row: &[u8]| {
                row.get(left..=right)
                    .is_some_and(|span| span.contains(&value))
            };
            let beside = column
                .checked_sub(1)
                .and_then(|i| row.get(i))
                .into_iter()
                .chain(row.get(column + 1))
                .any(|&v| v == value);
            let orphan = !beside && !above.is_some_and(same) && !below.is_some_and(same);
            if orphan {
                let rule = Rule::OrphanPixel;
                lists.push(&mut findings, Finding { rule, x, y })?;
            }
        }
    }
    Ok(findings)
}

/// Returns `true` if the pixel at `(x, y)` is an orphan, as [`orphan_pixels`] decides.
fn is_orphan(grid: &Grid<'_>, x: i64, y: i64) -> bool {
    let Some(value) = grid.get(x, y) else {
        return false;
    };
    let mut lonely = false;
    for (dx, dy) in NEIGHBOURS {
        match grid.get(x + dx, y + dy) {
            Some(v) if v == value => return false,
            Some(_) => lonely = true,
            None => {}
        }
    }
    lonely
}

/// Returns the changes that fix the given orphan findings: each orphan takes the most common
/// index among its neighbours, the lower index on a tie.
///
/// Orphans are fixed one at a time in row-major order, and an orphan counts only settled
/// neighbours: pixels that are not orphans and orphans fixed before it. When no neighbour is
/// settled, it counts all neighbours, and the orphans among them that have the chosen index
/// keep it and are settled too. Either way a fixed pixel ends up next to a pixel of its index
/// that does not change, so the fixed image has no orphans at those pixels.
///
/// Findings of other rules and pixels that are not orphans in `image` are skipped. Returns the
/// changes in row-major order, only for pixels whose index changes.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the changes or a copy of the pixels do not fit in memory.
pub fn fix_orphan_pixels(
    image: &IndexedBuffer,
    findings: &[Finding],
) -> Result<Vec<PixelChange>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let grid = Grid::new(image);
    let orphan = |x, y| is_orphan(&grid, i64::from(x), i64::from(y));
    let targets = confirmed_with(lists, findings, Rule::OrphanPixel, orphan, || {
        orphan_pixels(image)
    })?;
    let (width, height) = (i64::from(image.width()), i64::from(image.height()));
    let offset = |x: i64, y: i64| {
        (x >= 0 && y >= 0 && x < width && y < height).then(|| (y * width + x) as usize)
    };
    let mut pixels = lists.copy(image.pixels())?;
    let mut pending = lists.flags(pixels.len())?;
    for &(x, y) in &targets {
        if let Some(i) = offset(i64::from(x), i64::from(y)) {
            pending[i] = true;
        }
    }

    let mut changes = Vec::new();
    for &(x, y) in &targets {
        let (cx, cy) = (i64::from(x), i64::from(y));
        let Some(center) = offset(cx, cy).filter(|&i| pending[i]) else {
            continue;
        };
        pending[center] = false;
        let around: Vec<usize> = NEIGHBOURS
            .iter()
            .filter_map(|&(dx, dy)| offset(cx + dx, cy + dy))
            .collect();
        let settled = most_common(around.iter().filter(|&&i| !pending[i]).map(|&i| pixels[i]));
        let value = match settled {
            Some(value) => value,
            None => {
                let Some(value) = most_common(around.iter().map(|&i| pixels[i])) else {
                    continue;
                };
                for &i in &around {
                    if pixels[i] == value {
                        pending[i] = false;
                    }
                }
                value
            }
        };
        if value != pixels[center] {
            pixels[center] = value;
            lists.push(&mut changes, PixelChange { x, y, index: value })?;
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn image(width: u32, rows: &[&[u8]]) -> IndexedBuffer {
        let pixels = rows.concat();
        IndexedBuffer::from_pixels(width, rows.len() as u32, pixels).unwrap()
    }

    fn positions(findings: &[Finding]) -> Vec<(u32, u32)> {
        findings.iter().map(|f| (f.x, f.y)).collect()
    }

    /// Checks every neighbour one by one with `get`.
    fn naive(image: &IndexedBuffer) -> Vec<(u32, u32)> {
        let mut orphans = Vec::new();
        for y in 0..image.height() {
            for x in 0..image.width() {
                let value = image.get(x, y).unwrap();
                let mut neighbours = 0;
                let mut same = 0;
                for dy in -1i64..=1 {
                    for dx in -1i64..=1 {
                        if (dx, dy) == (0, 0) {
                            continue;
                        }
                        let (nx, ny) = (i64::from(x) + dx, i64::from(y) + dy);
                        if nx < 0 || ny < 0 {
                            continue;
                        }
                        if let Some(v) = image.get(nx as u32, ny as u32) {
                            neighbours += 1;
                            if v == value {
                                same += 1;
                            }
                        }
                    }
                }
                if neighbours > 0 && same == 0 {
                    orphans.push((x, y));
                }
            }
        }
        orphans
    }

    #[test]
    fn single_pixel_image_has_no_orphans() {
        assert!(orphan_pixels(&image(1, &[&[3]])).unwrap().is_empty());
    }

    #[test]
    fn two_different_pixels_are_both_orphans() {
        let findings = orphan_pixels(&image(2, &[&[0, 1]])).unwrap();
        assert_eq!(positions(&findings), [(0, 0), (1, 0)]);
        assert!(findings.iter().all(|f| f.rule == Rule::OrphanPixel));
    }

    #[test]
    fn diagonal_line_is_not_flagged() {
        let img = image(
            4,
            &[&[1, 0, 0, 0], &[0, 1, 0, 0], &[0, 0, 1, 0], &[0, 0, 0, 1]],
        );
        assert!(orphan_pixels(&img).unwrap().is_empty());
    }

    #[test]
    fn lone_pixels_on_edges_and_corners() {
        let img = image(
            5,
            &[
                &[1, 0, 0, 0, 0],
                &[0, 0, 0, 0, 2],
                &[0, 0, 3, 0, 0],
                &[0, 0, 0, 0, 0],
                &[0, 0, 0, 4, 0],
            ],
        );
        assert_eq!(
            positions(&orphan_pixels(&img).unwrap()),
            [(0, 0), (4, 1), (2, 2), (3, 4)]
        );
    }

    #[test]
    fn single_row_and_column() {
        assert_eq!(
            positions(&orphan_pixels(&image(5, &[&[0, 0, 1, 0, 0]])).unwrap()),
            [(2, 0)]
        );
        assert_eq!(
            positions(&orphan_pixels(&image(1, &[&[0], &[1], &[1], &[2]])).unwrap()),
            [(0, 0), (0, 3)]
        );
    }

    #[test]
    fn fix_takes_the_most_common_neighbour() {
        let img = image(3, &[&[2, 2, 1], &[1, 0, 2], &[3, 3, 1]]);
        let findings = [Finding {
            rule: Rule::OrphanPixel,
            x: 1,
            y: 1,
        }];
        // Neighbours: 2, 2, 1, 1, 2, 3, 3, 1. Indices 1 and 2 tie, the lower wins.
        assert_eq!(
            fix_orphan_pixels(&img, &findings).unwrap(),
            [PixelChange {
                x: 1,
                y: 1,
                index: 1
            }]
        );
    }

    #[test]
    fn fix_of_two_orphans_side_by_side() {
        let img = image(2, &[&[0, 1]]);
        let findings = orphan_pixels(&img).unwrap();
        // The left pixel has no settled neighbour, takes the right one's index, and the right
        // one keeps it.
        let changes = fix_orphan_pixels(&img, &findings).unwrap();
        assert_eq!(
            changes,
            [PixelChange {
                x: 0,
                y: 0,
                index: 1
            }]
        );
    }

    #[test]
    fn fix_ignores_other_rules() {
        let img = image(3, &[&[0, 0, 0], &[0, 1, 0], &[0, 0, 0]]);
        let other = Finding {
            rule: Rule::OffPalette,
            x: 1,
            y: 1,
        };
        assert!(fix_orphan_pixels(&img, &[other]).unwrap().is_empty());
    }

    fn any_image() -> impl Strategy<Value = IndexedBuffer> {
        (1u32..12, 1u32..12, 1u8..5).prop_flat_map(|(width, height, colors)| {
            proptest::collection::vec(0..colors, (width * height) as usize)
                .prop_map(move |pixels| IndexedBuffer::from_pixels(width, height, pixels).unwrap())
        })
    }

    proptest! {
        #[test]
        fn matches_naive_neighbour_check(image in any_image()) {
            let findings = orphan_pixels(&image).unwrap();
            prop_assert_eq!(positions(&findings), naive(&image));
            prop_assert!(findings.iter().all(|f| f.rule == Rule::OrphanPixel));
        }

        #[test]
        fn is_orphan_matches_the_scan(image in any_image()) {
            let grid = Grid::new(&image);
            let mut expected = Vec::new();
            for y in -1..=i64::from(image.height()) {
                for x in -1..=i64::from(image.width()) {
                    if is_orphan(&grid, x, y) {
                        expected.push((x as u32, y as u32));
                    }
                }
            }
            prop_assert_eq!(positions(&orphan_pixels(&image).unwrap()), expected);
        }

        /// Findings out of order or repeated give the same changes as in row-major order.
        #[test]
        fn fix_ignores_the_order_of_findings(image in any_image(), extra in (0u32..13, 0u32..13)) {
            let mut findings = orphan_pixels(&image).unwrap();
            let expected = fix_orphan_pixels(&image, &findings).unwrap();
            let extra = Finding { rule: Rule::OrphanPixel, x: extra.0, y: extra.1 };
            if !findings.contains(&extra) {
                findings.push(extra);
            }
            findings.extend(findings.clone());
            findings.reverse();
            prop_assert_eq!(fix_orphan_pixels(&image, &findings).unwrap(), expected);
        }

        #[test]
        fn single_color_image_has_no_orphans(
            width in 1u32..20,
            height in 1u32..20,
            color in any::<u8>(),
        ) {
            let image = IndexedBuffer::new(width, height, color).unwrap();
            prop_assert!(orphan_pixels(&image).unwrap().is_empty());
        }

        #[test]
        fn findings_are_row_major_without_duplicates(image in any_image()) {
            let keys: Vec<(u32, u32)> = orphan_pixels(&image).unwrap().iter().map(|f| (f.y, f.x)).collect();
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
        }

        #[test]
        fn fix_leaves_no_orphans_at_the_fixed_pixels(image in any_image()) {
            let findings = orphan_pixels(&image).unwrap();
            let changes = fix_orphan_pixels(&image, &findings).unwrap();
            let keys: Vec<(u32, u32)> = changes.iter().map(|c| (c.y, c.x)).collect();
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
            let used: Vec<u8> = image.pixels().to_vec();
            prop_assert!(changes.iter().all(|c| used.contains(&c.index)));

            let mut fixed = image.clone();
            fixed.apply(&changes).unwrap();
            let after = orphan_pixels(&fixed).unwrap();
            for finding in &findings {
                prop_assert!(!after.iter().any(|a| (a.x, a.y) == (finding.x, finding.y)));
            }
        }

        #[test]
        fn fix_skips_pixels_that_are_not_orphans(image in any_image(), x in 0u32..12, y in 0u32..12) {
            let finding = Finding { rule: Rule::OrphanPixel, x, y };
            if !orphan_pixels(&image).unwrap().contains(&finding) {
                prop_assert!(fix_orphan_pixels(&image, &[finding]).unwrap().is_empty());
            }
        }
    }
}
