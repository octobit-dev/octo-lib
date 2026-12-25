use octobit_core::{BufferError, IndexedBuffer};

use crate::Finding;
use crate::memory::Lists;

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
    insertion_sort(&mut counts, |a, b| a.1 > b.1 || (a.1 == b.1 && a.0 < b.0));
    counts.into_iter().map(|(value, _)| value).collect()
}

/// Sorts `items` so that no item comes after one it is `less` than, keeping the order of
/// equal items. Lists here hold at most 256 items, and an insertion sort is much smaller in
/// WebAssembly than `slice::sort`.
pub(crate) fn insertion_sort<T>(items: &mut [T], less: impl Fn(&T, &T) -> bool) {
    for i in 1..items.len() {
        let mut j = i;
        while j > 0 && less(&items[j], &items[j - 1]) {
            items.swap(j, j - 1);
            j -= 1;
        }
    }
}

/// Returns the positions of `requested` findings of `rule` that are also in `reported`, in
/// row-major order without duplicates. `reported` must be in row-major order without
/// duplicates, as every rule returns its findings.
pub(crate) fn confirmed(
    lists: Lists,
    requested: &[Finding],
    reported: &[Finding],
    rule: crate::Rule,
) -> Result<Vec<(u32, u32)>, BufferError> {
    let mut wanted = lists.flags(reported.len())?;
    // Requests usually come in the order the rule reported them, so look right after the last
    // hit before searching.
    let mut next = 0;
    for f in requested.iter().filter(|f| f.rule == rule) {
        let key = (f.y, f.x);
        let found = match reported.get(next) {
            Some(r) if (r.y, r.x) == key => Ok(next),
            _ => reported.binary_search_by_key(&key, |r| (r.y, r.x)),
        };
        if let Ok(i) = found {
            wanted[i] = true;
            next = i + 1;
        }
    }
    let mut hits = Vec::new();
    for (r, _) in reported.iter().zip(wanted).filter(|&(_, wanted)| wanted) {
        lists.push(&mut hits, (r.x, r.y))?;
    }
    Ok(hits)
}

/// Returns the positions of `requested` findings of `rule` at which `holds` is true, in
/// row-major order without duplicates. `holds` must be true exactly at the findings `report`
/// returns.
///
/// Requests usually come in the order the rule reported them. Then each one is checked on its
/// own, so a few findings in a large image cost little. Only when the hits come out of order
/// or repeat does this run `report` on the whole image and fall back to [`confirmed`].
pub(crate) fn confirmed_with(
    lists: Lists,
    requested: &[Finding],
    rule: crate::Rule,
    holds: impl Fn(u32, u32) -> bool,
    report: impl FnOnce() -> Result<Vec<Finding>, BufferError>,
) -> Result<Vec<(u32, u32)>, BufferError> {
    let mut hits: Vec<(u32, u32)> = Vec::new();
    for f in requested.iter().filter(|f| f.rule == rule) {
        if holds(f.x, f.y) {
            if hits.last().is_some_and(|&(x, y)| (y, x) >= (f.y, f.x)) {
                return confirmed(lists, requested, &report()?, rule);
            }
            lists.push(&mut hits, (f.x, f.y))?;
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rule;
    use proptest::prelude::*;

    #[test]
    fn most_common_takes_the_lower_value_on_a_tie() {
        assert_eq!(most_common([3, 1, 3, 1, 2]), Some(1));
        assert_eq!(most_common([5, 2, 5]), Some(5));
        assert_eq!(most_common([]), None);
    }

    fn finding(rule: Rule, (x, y): (u32, u32)) -> Finding {
        Finding { rule, x, y }
    }

    proptest! {
        /// The insertion sort orders like the standard stable sort.
        #[test]
        fn insertion_sort_matches_sort_by(mut items in proptest::collection::vec(any::<(u8, u8)>(), 0..300)) {
            let mut expected = items.clone();
            expected.sort_by_key(|item| item.0);
            insertion_sort(&mut items, |a, b| a.0 < b.0);
            prop_assert_eq!(items, expected);
        }

        #[test]
        fn ranked_matches_a_sort(values in proptest::collection::vec(0u8..12, 0..20)) {
            let mut counts: Vec<(u8, u32)> = Vec::new();
            for &value in &values {
                match counts.iter_mut().find(|(v, _)| *v == value) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((value, 1)),
                }
            }
            counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let expected: Vec<u8> = counts.into_iter().map(|(value, _)| value).collect();
            prop_assert_eq!(ranked(values), expected);
        }

        /// `confirmed` gives what sorting and deduplicating the requested positions gives.
        #[test]
        fn confirmed_matches_a_sort(
            reported in proptest::collection::btree_set((0u32..6, 0u32..6), 0..20),
            requested in proptest::collection::vec(((0u32..7, 0u32..7), any::<bool>()), 0..40),
        ) {
            // Row-major order without duplicates, as rules report findings.
            let reported: Vec<Finding> = reported
                .into_iter()
                .map(|(y, x)| finding(Rule::OrphanPixel, (x, y)))
                .collect();
            let requested: Vec<Finding> = requested
                .into_iter()
                .map(|(position, orphan)| {
                    let rule = if orphan { Rule::OrphanPixel } else { Rule::DoublePixel };
                    finding(rule, position)
                })
                .collect();

            let mut expected: Vec<(u32, u32)> = requested
                .iter()
                .filter(|f| f.rule == Rule::OrphanPixel)
                .map(|f| (f.y, f.x))
                .filter(|key| reported.binary_search_by_key(key, |r| (r.y, r.x)).is_ok())
                .collect();
            expected.sort_unstable();
            expected.dedup();
            let expected: Vec<(u32, u32)> = expected.into_iter().map(|(y, x)| (x, y)).collect();
            prop_assert_eq!(confirmed(Lists::new(7, 7), &requested, &reported, Rule::OrphanPixel), Ok(expected));
        }

        /// `confirmed_with` gives what `confirmed` gives, in order or not.
        #[test]
        fn confirmed_with_matches_confirmed(
            reported in proptest::collection::btree_set((0u32..6, 0u32..6), 0..20),
            requested in proptest::collection::vec(((0u32..7, 0u32..7), any::<bool>()), 0..40),
            sorted in any::<bool>(),
        ) {
            let reported: Vec<Finding> = reported
                .into_iter()
                .map(|(y, x)| finding(Rule::OrphanPixel, (x, y)))
                .collect();
            let mut requested: Vec<Finding> = requested
                .into_iter()
                .map(|(position, orphan)| {
                    let rule = if orphan { Rule::OrphanPixel } else { Rule::DoublePixel };
                    finding(rule, position)
                })
                .collect();
            if sorted {
                // The usual case: requests in row-major order, as a rule reports them.
                requested.sort_by_key(|f| (f.y, f.x));
                requested.dedup();
            }
            let holds = |x, y| reported.iter().any(|r| (r.x, r.y) == (x, y));
            prop_assert_eq!(
                confirmed_with(Lists::new(7, 7), &requested, Rule::OrphanPixel, holds, || Ok(reported.clone())),
                confirmed(Lists::new(7, 7), &requested, &reported, Rule::OrphanPixel)
            );
        }
    }
}
