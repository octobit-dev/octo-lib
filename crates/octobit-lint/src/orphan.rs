use octobit_core::IndexedBuffer;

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
pub fn orphan_pixels(image: &IndexedBuffer) -> Vec<Finding> {
    // `IndexedBuffer` is never empty, so `width` is at least 1.
    let width = image.width() as usize;
    let mut findings = Vec::new();
    if image.width() == 1 && image.height() == 1 {
        return findings;
    }
    let rows: Vec<&[u8]> = image.pixels().chunks_exact(width).collect();
    for (y, row) in (0u32..).zip(&rows) {
        let index = y as usize;
        let above = index.checked_sub(1).and_then(|i| rows.get(i));
        let below = rows.get(index + 1);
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
            let orphan =
                !beside && !above.is_some_and(|r| same(r)) && !below.is_some_and(|r| same(r));
            if orphan {
                findings.push(Finding {
                    rule: Rule::OrphanPixel,
                    x,
                    y,
                });
            }
        }
    }
    findings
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
        assert!(orphan_pixels(&image(1, &[&[3]])).is_empty());
    }

    #[test]
    fn two_different_pixels_are_both_orphans() {
        let findings = orphan_pixels(&image(2, &[&[0, 1]]));
        assert_eq!(positions(&findings), [(0, 0), (1, 0)]);
        assert!(findings.iter().all(|f| f.rule == Rule::OrphanPixel));
    }

    #[test]
    fn diagonal_line_is_not_flagged() {
        let img = image(
            4,
            &[&[1, 0, 0, 0], &[0, 1, 0, 0], &[0, 0, 1, 0], &[0, 0, 0, 1]],
        );
        assert!(orphan_pixels(&img).is_empty());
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
            positions(&orphan_pixels(&img)),
            [(0, 0), (4, 1), (2, 2), (3, 4)]
        );
    }

    #[test]
    fn single_row_and_column() {
        assert_eq!(
            positions(&orphan_pixels(&image(5, &[&[0, 0, 1, 0, 0]]))),
            [(2, 0)]
        );
        assert_eq!(
            positions(&orphan_pixels(&image(1, &[&[0], &[1], &[1], &[2]]))),
            [(0, 0), (0, 3)]
        );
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
            let findings = orphan_pixels(&image);
            prop_assert_eq!(positions(&findings), naive(&image));
            prop_assert!(findings.iter().all(|f| f.rule == Rule::OrphanPixel));
        }

        #[test]
        fn single_color_image_has_no_orphans(
            width in 1u32..20,
            height in 1u32..20,
            color in any::<u8>(),
        ) {
            let image = IndexedBuffer::new(width, height, color).unwrap();
            prop_assert!(orphan_pixels(&image).is_empty());
        }

        #[test]
        fn findings_are_row_major_without_duplicates(image in any_image()) {
            let keys: Vec<(u32, u32)> = orphan_pixels(&image).iter().map(|f| (f.y, f.x)).collect();
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
        }
    }
}
