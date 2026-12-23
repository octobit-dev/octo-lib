use std::iter::FusedIterator;

/// Returns the pixels of a straight line from `from` to `to`, both included.
///
/// The line is Bresenham's: one pixel for every column or row along the longer axis, so a
/// line has `max(|dx|, |dy|) + 1` pixels, each pixel appears once and consecutive pixels touch
/// at an edge or a corner. On the shorter axis each pixel is the one nearest to the ideal
/// line. A tie goes to the pixel nearer to the endpoint that comes first by `(x, y)`, so
/// `line(a, b)` and `line(b, a)` give the same pixels in reverse order.
///
/// Points may be negative, for a line that starts or ends off the canvas. The iterator does
/// not allocate. It uses integer arithmetic only and gives the same pixels on every target,
/// for any `i32` points.
///
/// ```
/// use octobit_core::line;
///
/// let pixels: Vec<(i32, i32)> = line((0, 0), (4, 2)).collect();
/// assert_eq!(pixels, [(0, 0), (1, 0), (2, 1), (3, 1), (4, 2)]);
///
/// let back: Vec<(i32, i32)> = line((4, 2), (0, 0)).collect();
/// assert_eq!(back, [(4, 2), (3, 1), (2, 1), (1, 0), (0, 0)]);
///
/// let off_canvas: Vec<(i32, i32)> = line((-2, 1), (1, 1)).collect();
/// assert_eq!(off_canvas, [(-2, 1), (-1, 1), (0, 1), (1, 1)]);
/// ```
pub fn line(from: (i32, i32), to: (i32, i32)) -> Line {
    let reversed = to < from;
    let (start, end) = if reversed { (to, from) } else { (from, to) };
    let dx = u64::from(start.0.abs_diff(end.0));
    let dy = u64::from(start.1.abs_diff(end.1));
    Line {
        start,
        end,
        steps: dx.max(dy),
        reversed,
        front: 0,
        back: dx.max(dy) + 1,
    }
}

/// The pixels of a line, in drawing order. Created by [`line()`].
#[derive(Debug, Clone)]
pub struct Line {
    /// The endpoint that comes first by `(x, y)`. Pixels are chosen walking from here.
    start: (i32, i32),
    /// The other endpoint.
    end: (i32, i32),
    /// Steps along the longer axis: the number of pixels minus one.
    steps: u64,
    /// Whether pixels are given from `end` to `start`.
    reversed: bool,
    /// Index of the next pixel to give, counted in drawing order.
    front: u64,
    /// One past the index of the last pixel to give.
    back: u64,
}

impl Line {
    /// Returns pixel `i` counted from `start`, for `i <= steps`.
    fn pixel(&self, i: u64) -> (i32, i32) {
        (
            coordinate(self.start.0, self.end.0, i, self.steps),
            coordinate(self.start.1, self.end.1, i, self.steps),
        )
    }
}

/// Returns the coordinate on one axis of pixel `i` of `steps`, walking from `start` to `end`.
///
/// The offset from `start` is `i * d / steps` rounded to the nearest integer, with ties
/// rounded down, towards `start`. `d <= steps` and `i <= steps`, so the offset is at most `d`
/// and the coordinate stays between `start` and `end`.
fn coordinate(start: i32, end: i32, i: u64, steps: u64) -> i32 {
    let d = u64::from(start.abs_diff(end));
    // i and d are below 2^32, so i * d fits in 64 bits, and 2 * r < 2 * steps does too.
    // 64-bit division is one instruction on wasm32; 128-bit division is a library call.
    let product = i * d;
    let offset = match (product.checked_div(steps), product.checked_rem(steps)) {
        (Some(q), Some(r)) => q + u64::from(2 * r > steps),
        // A single point: zero steps, zero offset.
        _ => 0,
    };
    let at = if end >= start {
        i64::from(start).saturating_add_unsigned(offset)
    } else {
        i64::from(start).saturating_sub_unsigned(offset)
    };
    // The offset is at most d, so `at` lies between start and end.
    i32::try_from(at).unwrap_or(end)
}

/// Returns the leftmost and rightmost column of the pixels of `line(a, b)` in row `y`, or
/// `None` if the line has no pixel in that row. The pixels of a line in one row are always
/// next to each other.
pub(crate) fn row_run(a: (i32, i32), b: (i32, i32), y: i32) -> Option<(i32, i32)> {
    let (start, end) = if b < a { (b, a) } else { (a, b) };
    if y < start.1.min(end.1) || y > start.1.max(end.1) {
        return None;
    }
    // `start` comes first by x, so the line runs to the right or straight down.
    let dx = u64::from(start.0.abs_diff(end.0));
    let dy = u64::from(start.1.abs_diff(end.1));
    let k = u64::from(start.1.abs_diff(y));
    if dy == 0 {
        return Some((start.0, end.0));
    }
    if dy >= dx {
        // One pixel per row: pixel k counted from `start`.
        let x = coordinate(start.0, end.0, k, dy);
        return Some((x, x));
    }
    // One pixel per column, pixel i in column start.0 + i. Its row offset is i * dy / dx
    // rounded with ties down, which is k exactly when (2k - 1) * dx < 2 * i * dy <=
    // (2k + 1) * dx. dx, dy and k are below 2^32, so the products are below 2^66 and need
    // u128.
    let (dx, dy, k) = (u128::from(dx), u128::from(dy), u128::from(k));
    let first = if k == 0 {
        0
    } else {
        (2 * k - 1) * dx / (2 * dy) + 1
    };
    let last = ((2 * k + 1) * dx / (2 * dy)).min(dx);
    // first <= last <= dx, and start.0 + dx = end.0, so both columns fit in i32.
    let column = |offset: u128| {
        let offset = u64::try_from(offset).unwrap_or(0);
        i32::try_from(i64::from(start.0).saturating_add_unsigned(offset)).unwrap_or(end.0)
    };
    Some((column(first), column(last)))
}

impl Iterator for Line {
    type Item = (i32, i32);

    fn next(&mut self) -> Option<(i32, i32)> {
        if self.front >= self.back {
            return None;
        }
        let i = self.front;
        self.front += 1;
        let from_start = if self.reversed { self.steps - i } else { i };
        Some(self.pixel(from_start))
    }

    /// The exact number of pixels left. A line of 2^32 pixels on a target with a 32-bit
    /// `usize` reports `(usize::MAX, None)` until its first pixel is taken.
    fn size_hint(&self) -> (usize, Option<usize>) {
        match usize::try_from(self.back - self.front) {
            Ok(left) => (left, Some(left)),
            Err(_) => (usize::MAX, None),
        }
    }

    fn nth(&mut self, n: usize) -> Option<(i32, i32)> {
        let left = self.back - self.front;
        match u64::try_from(n) {
            Ok(n) if n < left => {
                self.front += n;
                self.next()
            }
            _ => {
                self.front = self.back;
                None
            }
        }
    }
}

impl FusedIterator for Line {}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use proptest::prelude::*;

    use super::*;

    fn points(from: (i32, i32), to: (i32, i32)) -> Vec<(i32, i32)> {
        line(from, to).collect()
    }

    #[test]
    fn a_single_point() {
        assert_eq!(points((3, 7), (3, 7)), [(3, 7)]);
    }

    #[test]
    fn horizontal_both_ways() {
        assert_eq!(points((1, 2), (4, 2)), [(1, 2), (2, 2), (3, 2), (4, 2)]);
        assert_eq!(points((4, 2), (1, 2)), [(4, 2), (3, 2), (2, 2), (1, 2)]);
    }

    #[test]
    fn vertical_both_ways() {
        assert_eq!(points((5, 0), (5, 3)), [(5, 0), (5, 1), (5, 2), (5, 3)]);
        assert_eq!(points((5, 3), (5, 0)), [(5, 3), (5, 2), (5, 1), (5, 0)]);
    }

    #[test]
    fn diagonals() {
        assert_eq!(points((0, 0), (3, 3)), [(0, 0), (1, 1), (2, 2), (3, 3)]);
        assert_eq!(points((3, 0), (0, 3)), [(3, 0), (2, 1), (1, 2), (0, 3)]);
        assert_eq!(points((0, 3), (3, 0)), [(0, 3), (1, 2), (2, 1), (3, 0)]);
    }

    #[test]
    fn known_bresenham_lines() {
        assert_eq!(
            points((0, 0), (5, 2)),
            [(0, 0), (1, 0), (2, 1), (3, 1), (4, 2), (5, 2)]
        );
        assert_eq!(
            points((0, 0), (8, 3)),
            [
                (0, 0),
                (1, 0),
                (2, 1),
                (3, 1),
                (4, 1),
                (5, 2),
                (6, 2),
                (7, 3),
                (8, 3)
            ]
        );
        assert_eq!(
            points((1, 1), (2, 5)),
            [(1, 1), (1, 2), (1, 3), (2, 4), (2, 5)]
        );
        assert_eq!(points((6, 1), (0, 3)), {
            let mut back = points((0, 3), (6, 1));
            back.reverse();
            back
        });
        assert_eq!(
            points((0, 3), (6, 1)),
            [(0, 3), (1, 3), (2, 2), (3, 2), (4, 2), (5, 1), (6, 1)]
        );
    }

    #[test]
    fn ties_go_towards_the_first_endpoint() {
        assert_eq!(points((0, 0), (2, 1)), [(0, 0), (1, 0), (2, 1)]);
        assert_eq!(points((2, 1), (0, 0)), [(2, 1), (1, 0), (0, 0)]);
        assert_eq!(points((0, 1), (2, 0)), [(0, 1), (1, 1), (2, 0)]);
    }

    #[test]
    fn negative_points() {
        assert_eq!(
            points((-3, -1), (0, 0)),
            [(-3, -1), (-2, -1), (-1, 0), (0, 0)]
        );
        assert_eq!(points((1, -2), (-1, 2)), {
            let mut back = points((-1, 2), (1, -2));
            back.reverse();
            back
        });
    }

    #[test]
    fn extreme_coordinates_do_not_overflow() {
        let (min, max) = (i32::MIN, i32::MAX);
        let mut long = line((min, min), (max, max - 1));
        assert_eq!(long.next(), Some((min, min)));
        let left = u32::MAX as usize;
        assert_eq!(long.size_hint(), (left, Some(left)));
        assert_eq!(long.nth(left - 1), Some((max, max - 1)));
        assert_eq!(long.next(), None);
        assert_eq!(points((max, 0), (max, 2)), [(max, 0), (max, 1), (max, 2)]);
        assert_eq!(
            points((min, min), (min + 1, min)),
            [(min, min), (min + 1, min)]
        );
        assert_eq!(
            points((max, max), (max - 1, max)),
            [(max, max), (max - 1, max)]
        );
    }

    #[test]
    fn row_run_at_extreme_coordinates() {
        let (min, max) = (i32::MIN, i32::MAX);
        assert_eq!(row_run((min, 0), (max, 1), 0), Some((min, -1)));
        assert_eq!(row_run((min, 0), (max, 1), 1), Some((0, max)));
        assert_eq!(row_run((max, max), (min, max - 1), max), Some((0, max)));
        assert_eq!(row_run((min, min), (max, max), max), Some((max, max)));
        assert_eq!(row_run((min, min), (max, max), min), Some((min, min)));
        assert_eq!(row_run((5, 5), (9, 5), 6), None);
        assert_eq!(row_run((5, -5), (9, -5), -5), Some((5, 9)));
    }

    #[test]
    fn nth_skips_and_ends() {
        let mut pixels = line((0, 0), (9, 0));
        assert_eq!(pixels.nth(3), Some((3, 0)));
        assert_eq!(pixels.size_hint(), (6, Some(6)));
        assert_eq!(pixels.nth(10), None);
        assert_eq!(pixels.next(), None);
    }

    fn point() -> impl Strategy<Value = (i32, i32)> {
        prop_oneof![(-20i32..20, -20i32..20), (-100i32..100, -100i32..100)]
    }

    proptest! {
        #[test]
        fn has_one_pixel_per_step_on_the_longer_axis(a in point(), b in point()) {
            let pixels = points(a, b);
            let steps = a.0.abs_diff(b.0).max(a.1.abs_diff(b.1));
            prop_assert_eq!(pixels.len(), steps as usize + 1);
            prop_assert_eq!(pixels.first(), Some(&a));
            prop_assert_eq!(pixels.last(), Some(&b));
        }

        #[test]
        fn steps_to_a_neighbour_along_the_longer_axis(a in point(), b in point()) {
            let pixels = points(a, b);
            let x_major = a.0.abs_diff(b.0) >= a.1.abs_diff(b.1);
            for pair in pixels.windows(2) {
                let (dx, dy) = (pair[0].0.abs_diff(pair[1].0), pair[0].1.abs_diff(pair[1].1));
                prop_assert!(dx <= 1 && dy <= 1);
                prop_assert_eq!(if x_major { dx } else { dy }, 1);
            }
        }

        #[test]
        fn has_no_duplicates_and_stays_in_the_bounding_box(a in point(), b in point()) {
            let pixels = points(a, b);
            let unique: HashSet<_> = pixels.iter().copied().collect();
            prop_assert_eq!(unique.len(), pixels.len());
            for (x, y) in pixels {
                prop_assert!(a.0.min(b.0) <= x && x <= a.0.max(b.0));
                prop_assert!(a.1.min(b.1) <= y && y <= a.1.max(b.1));
            }
        }

        #[test]
        fn is_the_same_both_ways(a in point(), b in point()) {
            let mut back = points(b, a);
            back.reverse();
            prop_assert_eq!(points(a, b), back);
        }

        #[test]
        fn size_hint_is_exact_while_iterating(a in point(), b in point()) {
            let mut pixels = line(a, b);
            let mut left = pixels.clone().count();
            loop {
                prop_assert_eq!(pixels.size_hint(), (left, Some(left)));
                if pixels.next().is_none() {
                    break;
                }
                left -= 1;
            }
            prop_assert_eq!(left, 0);
            prop_assert_eq!(pixels.next(), None);
        }

        #[test]
        fn row_run_matches_the_pixels_in_each_row(a in point(), b in point()) {
            let pixels = points(a, b);
            for y in a.1.min(b.1) - 1..=a.1.max(b.1) + 1 {
                let xs: Vec<i32> = pixels.iter().filter(|p| p.1 == y).map(|p| p.0).collect();
                let expected = xs.iter().min().zip(xs.iter().max()).map(|(&l, &r)| (l, r));
                prop_assert_eq!(row_run(a, b, y), expected);
                if let Some((l, r)) = expected {
                    prop_assert_eq!(xs.len() as i32, r - l + 1);
                }
            }
        }

        #[test]
        fn is_the_same_shifted_far_away(a in point(), b in point()) {
            // Shifting both endpoints near either end of i32 gives the same shape.
            for shift in [i32::MAX - 100, i32::MIN + 100] {
                let far: Vec<_> = line((a.0 + shift, a.1 + shift), (b.0 + shift, b.1 + shift))
                    .map(|(x, y)| (x - shift, y - shift))
                    .collect();
                prop_assert_eq!(far, points(a, b));
            }
        }
    }
}
