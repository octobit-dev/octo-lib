use octobit_core::IndexedBuffer;

use crate::Finding;

/// Offsets of the 8 neighbours of a pixel, in row-major order.
pub(crate) const NEIGHBOURS: [(i64, i64); 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

/// Reads pixels of an indexed image by signed coordinates, so callers can step outside it.
pub(crate) struct Grid<'a> {
    pixels: &'a [u8],
    width: i64,
    height: i64,
}

impl<'a> Grid<'a> {
    pub(crate) fn new(image: &'a IndexedBuffer) -> Self {
        Self::from_pixels(image.pixels(), image.width(), image.height())
    }

    pub(crate) fn from_pixels(pixels: &'a [u8], width: u32, height: u32) -> Self {
        Self {
            pixels,
            width: i64::from(width),
            height: i64::from(height),
        }
    }

    /// Returns the index at `(x, y)`, or `None` outside the image.
    pub(crate) fn get(&self, x: i64, y: i64) -> Option<u8> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        self.pixels.get((y * self.width + x) as usize).copied()
    }
}

/// Returns the most common value, the lower one on a tie, or `None` if there are none.
pub(crate) fn most_common(values: impl IntoIterator<Item = u8>) -> Option<u8> {
    ranked(values).first().copied()
}

/// Returns the distinct values from most to least common, the lower one first on a tie.
pub(crate) fn ranked(values: impl IntoIterator<Item = u8>) -> Vec<u8> {
    let mut counts: Vec<(u8, u32)> = Vec::new();
    for value in values {
        match counts.iter_mut().find(|(v, _)| *v == value) {
            Some((_, count)) => *count += 1,
            None => counts.push((value, 1)),
        }
    }
    counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    counts.into_iter().map(|(value, _)| value).collect()
}

/// Returns the positions of `requested` findings of `rule` that are also in `reported`, sorted
/// in row-major order without duplicates. `reported` must be in row-major order.
pub(crate) fn confirmed(
    requested: &[Finding],
    reported: &[Finding],
    rule: crate::Rule,
) -> Vec<(u32, u32)> {
    let mut positions: Vec<(u32, u32)> = requested
        .iter()
        .filter(|f| f.rule == rule)
        .map(|f| (f.y, f.x))
        .filter(|key| reported.binary_search_by_key(key, |r| (r.y, r.x)).is_ok())
        .collect();
    positions.sort_unstable();
    positions.dedup();
    positions.into_iter().map(|(y, x)| (x, y)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_common_takes_the_lower_value_on_a_tie() {
        assert_eq!(most_common([3, 1, 3, 1, 2]), Some(1));
        assert_eq!(most_common([5, 2, 5]), Some(5));
        assert_eq!(most_common([]), None);
    }
}
