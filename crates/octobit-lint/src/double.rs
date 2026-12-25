use octobit_core::{BufferError, IndexedBuffer, PixelChange};

use crate::memory::Lists;
use crate::neighbours::{Grid, NEIGHBOURS, confirmed_with, ranked};
use crate::{Finding, Rule};

/// Finds doubles: corner pixels of an L in a 1-pixel line, which make the line look 2 pixels
/// thick there.
///
/// A pixel is a double when all of these hold:
///
/// - exactly 2 of its 8 neighbours have its index,
/// - one of them is left or right of it and the other above or below it, so the two touch at
///   a corner and the line stays connected without the pixel,
/// - the line does not run on straight through both: the pixels one step further from the
///   pixel, beyond each of the two, do not both have its index. That keeps the corners of
///   rectangles and other right angles,
/// - at least one of the two has another neighbour with the index, so the L is part of a
///   longer line. A lone L of 3 pixels, such as a small eye or highlight, is left alone.
///
/// In this line of `#` on a background of `.`, the pixel at `D` is a double. Without it the
/// line is a clean diagonal.
///
/// ```text
/// . . . # .
/// . . # D .
/// . # . . .
/// # . . . .
/// ```
///
/// Returns one [`Rule::DoublePixel`] finding per double, in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the findings do not fit in memory.
pub fn double_pixels(image: &IndexedBuffer) -> Result<Vec<Finding>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let grid = Grid::new(image);
    let mut findings = Vec::new();
    for y in 0..image.height() {
        for x in 0..image.width() {
            let (gx, gy) = (i64::from(x), i64::from(y));
            if grid
                .get(gx, gy)
                .is_some_and(|value| is_double(&grid, gx, gy, value))
            {
                let rule = Rule::DoublePixel;
                lists.push(&mut findings, Finding { rule, x, y })?;
            }
        }
    }
    Ok(findings)
}

/// Returns `true` if the pixel at `(x, y)` would be a double with index `value`.
fn is_double(grid: &Grid<'_>, x: i64, y: i64, value: u8) -> bool {
    let mut count = 0;
    let mut horizontal = None;
    let mut vertical = None;
    for (dx, dy) in NEIGHBOURS {
        if grid.get(x + dx, y + dy) == Some(value) {
            count += 1;
            if dy == 0 {
                horizontal = Some(dx);
            } else if dx == 0 {
                vertical = Some(dy);
            }
        }
    }
    let (Some(dx), Some(dy)) = (horizontal, vertical) else {
        return false;
    };
    let straight = grid.get(x + 2 * dx, y) == Some(value) && grid.get(x, y + 2 * dy) == Some(value);
    let (h, v) = ((x + dx, y), (x, y + dy));
    count == 2
        && !straight
        && (continues(grid, h, [(x, y), v], value) || continues(grid, v, [(x, y), h], value))
}

/// Returns `true` if the pixel `at` has a neighbour with `value` other than the two `skip`
/// pixels.
fn continues(grid: &Grid<'_>, at: (i64, i64), skip: [(i64, i64); 2], value: u8) -> bool {
    NEIGHBOURS.iter().any(|&(dx, dy)| {
        let p = (at.0 + dx, at.1 + dy);
        !skip.contains(&p) && grid.get(p.0, p.1) == Some(value)
    })
}

/// Returns the changes that fix the given double findings: each double takes the most common
/// index among its neighbours that have a different index, the lower index on a tie.
///
/// If that index would make the pixel a double again, the next most common index is used.
/// Doubles of one index never touch each other, so the line they belong to stays connected.
/// A double with no other double within 2 pixels always gets fixed.
///
/// Doubles closer together, for example where lines of two colors cross, are fixed one at a
/// time in row-major order, each on the image with the fixes before it. A double that an
/// earlier fix already removed is skipped, and an index that would turn an earlier fixed pixel
/// back into a double is passed over. If no index is left, the double stays. So no changed
/// pixel is a double afterwards.
///
/// Findings of other rules and pixels that are not doubles in `image` are skipped. Returns the
/// changes in row-major order.
///
/// # Errors
///
/// Returns [`BufferError::TooLarge`] if the changes or a copy of the pixels do not fit in memory.
pub fn fix_double_pixels(
    image: &IndexedBuffer,
    findings: &[Finding],
) -> Result<Vec<PixelChange>, BufferError> {
    let lists = Lists::new(image.width(), image.height());
    let grid = Grid::new(image);
    let double = |x, y| {
        let (x, y) = (i64::from(x), i64::from(y));
        grid.get(x, y).is_some_and(|v| is_double(&grid, x, y, v))
    };
    let targets = confirmed_with(lists, findings, Rule::DoublePixel, double, || {
        double_pixels(image)
    })?;
    let (width, height) = (image.width(), image.height());
    let mut pixels = lists.copy(image.pixels())?;
    let mut changes = Vec::new();
    for (x, y) in targets {
        let (x, y) = (i64::from(x), i64::from(y));
        let offset = (y * i64::from(width) + x) as usize;
        let grid = Grid::from_pixels(&pixels, width, height);
        let Some(value) = grid.get(x, y).filter(|&v| is_double(&grid, x, y, v)) else {
            continue;
        };
        let candidates = ranked(
            NEIGHBOURS
                .iter()
                .filter_map(|&(dx, dy)| grid.get(x + dx, y + dy))
                .filter(|&v| v != value),
        );
        // The double rule looks up to 2 pixels away, so only fixes that close can matter.
        // `changes` is in row-major order, so only its tail can be that close.
        let near: Vec<(i64, i64)> = changes
            .iter()
            .rev()
            .map(|c: &PixelChange| (i64::from(c.x), i64::from(c.y)))
            .take_while(|&(_, ny)| ny + 2 >= y)
            .filter(|&(nx, ny)| nx.abs_diff(x) <= 2 && ny.abs_diff(y) <= 2)
            .collect();
        let clean = |pixels: &mut [u8], c: u8| {
            pixels[offset] = c;
            let grid = Grid::from_pixels(pixels, width, height);
            let clean = !is_double(&grid, x, y, c)
                && !near.iter().any(|&(nx, ny)| {
                    grid.get(nx, ny)
                        .is_some_and(|v| is_double(&grid, nx, ny, v))
                });
            pixels[offset] = value;
            clean
        };
        if let Some(index) = candidates.iter().copied().find(|&c| clean(&mut pixels, c)) {
            pixels[offset] = index;
            let (x, y) = (x as u32, y as u32);
            lists.push(&mut changes, PixelChange { x, y, index })?;
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn image(rows: &[&str]) -> IndexedBuffer {
        let pixels: Vec<u8> = rows
            .iter()
            .flat_map(|row| row.split_whitespace())
            .map(|c| match c {
                "." => 0,
                "#" => 1,
                other => other.parse().unwrap(),
            })
            .collect();
        let width = rows[0].split_whitespace().count() as u32;
        IndexedBuffer::from_pixels(width, rows.len() as u32, pixels).unwrap()
    }

    fn positions(findings: &[Finding]) -> Vec<(u32, u32)> {
        findings.iter().map(|f| (f.x, f.y)).collect()
    }

    #[test]
    fn finds_the_corner_of_an_l_in_a_diagonal() {
        let img = image(&[". . . # .", ". . # # .", ". # . . .", "# . . . ."]);
        let findings = double_pixels(&img).unwrap();
        assert_eq!(positions(&findings), [(3, 1)]);
        assert!(findings.iter().all(|f| f.rule == Rule::DoublePixel));
    }

    #[test]
    fn clean_lines_have_no_doubles() {
        let diagonal = image(&[". . . #", ". . # .", ". # . .", "# . . ."]);
        assert!(double_pixels(&diagonal).unwrap().is_empty());
        let straight = image(&[". . . .", "# # # #", ". . . ."]);
        assert!(double_pixels(&straight).unwrap().is_empty());
        // Steps of two pixels: every pixel has 3 neighbours of its index or none in an L.
        let steps = image(&["# # . . . .", ". . # # . .", ". . . . # #"]);
        assert!(double_pixels(&steps).unwrap().is_empty());
    }

    #[test]
    fn rectangle_corners_are_not_doubles() {
        let img = image(&["# # # #", "# . . #", "# . . #", "# # # #"]);
        assert!(double_pixels(&img).unwrap().is_empty());
    }

    #[test]
    fn short_hook_at_a_line_end_is_a_double() {
        // The arm going up is 1 pixel long, so the corner is not a right angle of two lines.
        let img = image(&["# . . .", "# # # #"]);
        assert_eq!(positions(&double_pixels(&img).unwrap()), [(0, 1)]);
    }

    #[test]
    fn a_lone_l_is_not_a_double() {
        let img = image(&[". . . .", ". # . .", ". # # .", ". . . ."]);
        assert!(double_pixels(&img).unwrap().is_empty());
    }

    #[test]
    fn filled_areas_have_no_doubles() {
        let img = image(&["# # .", "# # .", ". . ."]);
        assert!(double_pixels(&img).unwrap().is_empty());
    }

    #[test]
    fn fix_removes_the_corner() {
        let img = image(&[". . . # .", ". . # # .", ". # . . .", "# . . . ."]);
        let changes = fix_double_pixels(&img, &double_pixels(&img).unwrap()).unwrap();
        assert_eq!(
            changes,
            [PixelChange {
                x: 3,
                y: 1,
                index: 0
            }]
        );
        let mut fixed = img.clone();
        fixed.apply(&changes).unwrap();
        assert!(double_pixels(&fixed).unwrap().is_empty());
    }

    #[test]
    fn fix_skips_a_color_that_makes_a_new_double() {
        let img = image(&["5 # 5 5", "2 # # #", "5 2 5 5"]);
        // (1, 1) is a double: index 1 above and right, and the right arm goes on. Other
        // neighbours: 5 four times, 2 twice; 5 wins.
        assert_eq!(positions(&double_pixels(&img).unwrap()), [(1, 1)]);
        let changes = fix_double_pixels(&img, &double_pixels(&img).unwrap()).unwrap();
        assert_eq!(
            changes,
            [PixelChange {
                x: 1,
                y: 1,
                index: 5
            }]
        );

        let img = image(&["5 # 6 9", "2 # # #", "7 2 8 9", "9 2 9 9"]);
        // Other neighbours: 2 twice, 5, 6, 7 and 8 once. 2 would make (1, 1) a double of 2
        // (left and below, and the line of 2 goes on down), so 5 is used.
        let changes = fix_double_pixels(&img, &double_pixels(&img).unwrap()).unwrap();
        assert_eq!(
            changes,
            [PixelChange {
                x: 1,
                y: 1,
                index: 5
            }]
        );
    }

    fn any_image() -> impl Strategy<Value = IndexedBuffer> {
        (1u32..12, 1u32..12, 1u8..5).prop_flat_map(|(width, height, colors)| {
            proptest::collection::vec(0..colors, (width * height) as usize)
                .prop_map(move |pixels| IndexedBuffer::from_pixels(width, height, pixels).unwrap())
        })
    }

    /// Checks the definition pixel by pixel with `get`.
    fn naive(image: &IndexedBuffer) -> Vec<(u32, u32)> {
        let at = |x: i64, y: i64| {
            if x < 0 || y < 0 {
                None
            } else {
                image.get(x as u32, y as u32)
            }
        };
        let mut doubles = Vec::new();
        for y in 0..i64::from(image.height()) {
            for x in 0..i64::from(image.width()) {
                let v = at(x, y);
                let same: Vec<(i64, i64)> = [-1i64, 0, 1]
                    .iter()
                    .flat_map(|&dy| [-1i64, 0, 1].map(|dx| (dx, dy)))
                    .filter(|&d| d != (0, 0) && at(x + d.0, y + d.1) == v)
                    .collect();
                if same.len() != 2 {
                    continue;
                }
                let h = same.iter().find(|d| d.1 == 0);
                let w = same.iter().find(|d| d.0 == 0);
                if let (Some(h), Some(w)) = (h, w) {
                    let straight = at(x + 2 * h.0, y) == v && at(x, y + 2 * w.1) == v;
                    let (hp, wp) = ((x + h.0, y), (x, y + w.1));
                    let more = |p: (i64, i64), other: (i64, i64)| {
                        [-1i64, 0, 1].iter().any(|&dy| {
                            [-1i64, 0, 1].iter().any(|&dx| {
                                let q = (p.0 + dx, p.1 + dy);
                                q != p && q != (x, y) && q != other && at(q.0, q.1) == v
                            })
                        })
                    };
                    if !straight && (more(hp, wp) || more(wp, hp)) {
                        doubles.push((x as u32, y as u32));
                    }
                }
            }
        }
        doubles
    }

    proptest! {
        #[test]
        fn matches_naive_check(image in any_image()) {
            prop_assert_eq!(positions(&double_pixels(&image).unwrap()), naive(&image));
        }

        #[test]
        fn doubles_never_touch_doubles_of_the_same_index(image in any_image()) {
            let doubles = double_pixels(&image).unwrap();
            for a in &doubles {
                for b in &doubles {
                    let touch = a != b && a.x.abs_diff(b.x) <= 1 && a.y.abs_diff(b.y) <= 1;
                    let same = image.get(a.x, a.y) == image.get(b.x, b.y);
                    prop_assert!(!(touch && same));
                }
            }
        }

        #[test]
        fn fix_leaves_no_doubles_at_the_fixed_pixels(image in any_image()) {
            let findings = double_pixels(&image).unwrap();
            let changes = fix_double_pixels(&image, &findings).unwrap();
            let keys: Vec<(u32, u32)> = changes.iter().map(|c| (c.y, c.x)).collect();
            prop_assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
            prop_assert!(changes.iter().all(|c| image.pixels().contains(&c.index)));
            for change in &changes {
                let finding = Finding { rule: Rule::DoublePixel, x: change.x, y: change.y };
                prop_assert!(findings.contains(&finding));
            }

            let mut fixed = image.clone();
            fixed.apply(&changes).unwrap();
            let after = double_pixels(&fixed).unwrap();
            for change in &changes {
                prop_assert!(!after.iter().any(|a| (a.x, a.y) == (change.x, change.y)));
            }
            // A double with no other double within 2 pixels is always fixed.
            for f in &findings {
                let alone = findings.iter().all(|g| {
                    g == f || g.x.abs_diff(f.x) > 2 || g.y.abs_diff(f.y) > 2
                });
                if alone {
                    prop_assert!(changes.iter().any(|c| (c.x, c.y) == (f.x, f.y)));
                }
            }
        }

        /// Findings out of order or repeated give the same changes as in row-major order.
        #[test]
        fn fix_ignores_the_order_of_findings(image in any_image(), extra in (0u32..13, 0u32..13)) {
            let mut findings = double_pixels(&image).unwrap();
            let expected = fix_double_pixels(&image, &findings).unwrap();
            let extra = Finding { rule: Rule::DoublePixel, x: extra.0, y: extra.1 };
            if !findings.contains(&extra) {
                findings.push(extra);
            }
            findings.extend(findings.clone());
            findings.reverse();
            prop_assert_eq!(fix_double_pixels(&image, &findings).unwrap(), expected);
        }

        #[test]
        fn fix_skips_pixels_that_are_not_doubles(image in any_image(), x in 0u32..12, y in 0u32..12) {
            let finding = Finding { rule: Rule::DoublePixel, x, y };
            if !double_pixels(&image).unwrap().contains(&finding) {
                prop_assert!(fix_double_pixels(&image, &[finding]).unwrap().is_empty());
            }
        }
    }
}
