use octobit_core::{Oklab, Palette, Rgba8};

/// Finds the palette color for any color, with the same rules as `map_to_palette` in
/// `octobit-pixel` without dithering.
pub(crate) struct Nearest {
    /// The entries a visible color can take. Never empty, because a palette is never empty.
    candidates: Vec<(u8, Oklab)>,
    /// The first fully transparent entry.
    transparent: Option<u8>,
}

impl Nearest {
    pub(crate) fn new(palette: &Palette) -> Self {
        let colors = palette.colors();
        let all_transparent = colors.iter().all(|c| c.a == 0);
        let mut candidates = Vec::with_capacity(colors.len());
        candidates.extend(
            (0..=u8::MAX)
                .zip(colors)
                .filter(|(_, c)| c.a > 0 || all_transparent)
                .map(|(i, c)| (i, c.to_oklab())),
        );
        let transparent = (0..=u8::MAX)
            .zip(colors)
            .find(|(_, c)| c.a == 0)
            .map(|(i, _)| i);
        Self {
            candidates,
            transparent,
        }
    }

    /// Returns the index for `color`: the first fully transparent entry for alpha below 128,
    /// otherwise the candidate nearest in OKLab, the lower index on a tie.
    pub(crate) fn index(&self, color: Rgba8) -> u8 {
        if let Some(index) = self.transparent.filter(|_| color.a < 128) {
            return index;
        }
        let lab = color.to_oklab();
        let mut best = None;
        for &(index, entry) in &self.candidates {
            let distance = lab.distance_squared(entry);
            if best.is_none_or(|(_, d)| distance < d) {
                best = Some((index, distance));
            }
        }
        best.map_or(0, |(index, _)| index)
    }
}
