use octobit_core::{IndexedBuffer, LinearRgb, Oklab, Palette, Rgba8, RgbaBuffer};

use crate::linear::{add, clamp, scale, sub};
use crate::{PixelError, filled, with_room};

/// How [`map_to_palette`] handles colors that fall between palette colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Dither {
    /// Every pixel takes its nearest palette color. Flat areas stay flat and gradients show
    /// bands.
    #[default]
    None,
    /// Ordered dithering with a 4x4 Bayer matrix: colors between palette colors become a fixed,
    /// repeating pattern of them. A pixel depends only on its own color and position, so
    /// changing one part of the image leaves the rest alone.
    Bayer,
    /// Floyd-Steinberg error diffusion: the difference between a color and the palette color
    /// it gets moves to the pixels right and below. It keeps more detail than [`Dither::Bayer`],
    /// but one changed pixel can change many after it.
    FloydSteinberg,
}

/// Replaces every pixel of `image` with the index of a palette color.
///
/// Without dithering a pixel takes the palette color nearest to it in OKLab, the color space
/// where distance matches how different colors look. On a tie the lower index wins. Mixes for
/// dithering are computed in linear light, so a dithered area keeps the brightness of the
/// original.
///
/// Transparency: a pixel with alpha below 128 takes the first fully transparent palette
/// color, if the palette has one. Every other pixel takes one of the palette colors that are
/// not fully transparent, compared by color only, or any palette color if all of them are
/// transparent.
///
/// # Errors
///
/// Returns [`PixelError::Buffer`] if the output does not fit in memory.
pub fn map_to_palette(
    image: &RgbaBuffer,
    palette: &Palette,
    dither: Dither,
) -> Result<IndexedBuffer, PixelError> {
    let (width, height) = (image.width(), image.height());
    let mut indices = with_room(image.as_bytes().len() / 4, width, height)?;

    let matcher = Matcher::new(palette, width, height)?;
    let (pixels, _) = image.as_bytes().as_chunks::<4>();
    // Only error diffusion needs the two rows.
    let mut errors = match dither {
        Dither::FloydSteinberg => Errors::new(width, height)?,
        Dither::None | Dither::Bayer => Errors::default(),
    };
    for (y, row) in (0..).zip(pixels.chunks_exact(width as usize)) {
        for (x, &[r, g, b, a]) in (0..).zip(row) {
            let pixel = Rgba8::new(r, g, b, a);
            if let Some(index) = matcher.transparent.filter(|_| pixel.a < 128) {
                indices.push(index);
                continue;
            }
            let color = pixel.to_linear();
            let index = match dither {
                Dither::Bayer => matcher.pattern(color, BAYER[y % 4][x % 4]),
                Dither::FloydSteinberg => {
                    let wanted = clamp(add(color, errors.current[x + 1]));
                    let entry = matcher.nearest(wanted);
                    errors.spread(x, sub(wanted, entry.linear));
                    entry.index
                }
                Dither::None => matcher.nearest(color).index,
            };
            indices.push(index);
        }
        errors.next_row();
    }
    Ok(IndexedBuffer::from_pixels(width, height, indices)?)
}

/// Bayer's 4x4 threshold matrix: the order in which pixels of a 4x4 tile switch from the
/// darkest pattern color to the lightest.
const BAYER: [[usize; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

#[derive(Debug, Clone, Copy)]
struct Entry {
    index: u8,
    lab: Oklab,
    linear: LinearRgb,
}

/// Palette colors prepared for searching.
struct Matcher {
    /// The colors that a visible pixel can take. Never empty, because a palette has at least
    /// one color.
    candidates: Vec<Entry>,
    /// The first fully transparent palette color.
    transparent: Option<u8>,
}

impl Matcher {
    /// Fails for an image of `width` x `height` if the colors do not fit in memory.
    fn new(palette: &Palette, width: u32, height: u32) -> Result<Self, PixelError> {
        let colors = palette.colors();
        let all_transparent = colors.iter().all(|c| c.a == 0);
        let mut candidates = with_room(colors.len(), width, height)?;
        let mut transparent = None;
        for (index, color) in (0..=u8::MAX).zip(colors) {
            if color.a == 0 && transparent.is_none() {
                transparent = Some(index);
            }
            if color.a > 0 || all_transparent {
                let linear = color.to_linear();
                candidates.push(Entry {
                    index,
                    lab: linear.to_oklab(),
                    linear,
                });
            }
        }
        Ok(Self {
            candidates,
            transparent,
        })
    }

    /// Returns the candidate nearest to `color` in OKLab, the first one on a tie.
    fn nearest(&self, color: LinearRgb) -> Entry {
        let lab = color.to_oklab();
        let mut best = self.candidates[0];
        let mut best_distance = lab.distance_squared(best.lab);
        for &entry in &self.candidates[1..] {
            let distance = lab.distance_squared(entry.lab);
            if distance < best_distance {
                best = entry;
                best_distance = distance;
            }
        }
        best
    }

    /// Knoll's pattern dithering: picks 16 palette colors whose average is `color`, sorts
    /// them from dark to light and returns the one at `threshold`. Each pick aims at `color`
    /// plus the error of the picks before it, so the mix ends up right even for palettes
    /// whose colors are not evenly spaced.
    fn pattern(&self, color: LinearRgb, threshold: usize) -> u8 {
        let mut picks = [self.candidates[0]; 16];
        let mut error = LinearRgb::default();
        for pick in &mut picks {
            *pick = self.nearest(clamp(add(color, error)));
            error = add(error, sub(color, pick.linear));
        }
        picks.sort_by(|a, b| a.lab.l.total_cmp(&b.lab.l));
        picks[threshold].index
    }
}

/// Floyd-Steinberg errors for the current and the next row, with one extra column on each
/// side so that pixels at the edges need no special case.
#[derive(Default)]
struct Errors {
    current: Vec<LinearRgb>,
    next: Vec<LinearRgb>,
}

impl Errors {
    fn new(width: u32, height: u32) -> Result<Self, PixelError> {
        let row = || {
            let len = (width as usize).saturating_add(2);
            filled(len, LinearRgb::default(), width, height)
        };
        Ok(Self {
            current: row()?,
            next: row()?,
        })
    }

    /// Spreads the error of pixel `x`: 7/16 to the right, 3/16 below left, 5/16 below and
    /// 1/16 below right. Index `x + 1` is pixel `x`.
    fn spread(&mut self, x: usize, error: LinearRgb) {
        let share = |sixteenths: f32| scale(error, sixteenths / 16.0);
        self.current[x + 2] = add(self.current[x + 2], share(7.0));
        self.next[x] = add(self.next[x], share(3.0));
        self.next[x + 1] = add(self.next[x + 1], share(5.0));
        self.next[x + 2] = add(self.next[x + 2], share(1.0));
    }

    fn next_row(&mut self) {
        std::mem::swap(&mut self.current, &mut self.next);
        self.next.fill(LinearRgb::default());
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const BLACK: Rgba8 = Rgba8::opaque(0, 0, 0);
    const WHITE: Rgba8 = Rgba8::opaque(255, 255, 255);
    const CLEAR: Rgba8 = Rgba8::TRANSPARENT;

    fn black_and_white() -> Palette {
        Palette::new(vec![BLACK, WHITE]).unwrap()
    }

    fn count(buffer: &IndexedBuffer, index: u8) -> usize {
        buffer.pixels().iter().filter(|&&i| i == index).count()
    }

    #[test]
    fn picks_the_nearest_color_in_oklab() {
        let palette = Palette::new(vec![
            Rgba8::opaque(255, 0, 0),
            Rgba8::opaque(0, 0, 255),
            WHITE,
        ])
        .unwrap();
        let bytes = [200, 30, 40, 255, 40, 40, 180, 255, 230, 230, 240, 255].to_vec();
        let image = RgbaBuffer::from_bytes(3, 1, bytes).unwrap();

        let mapped = map_to_palette(&image, &palette, Dither::None).unwrap();

        assert_eq!(mapped.pixels(), &[0, 1, 2]);
    }

    #[test]
    fn transparent_pixels_take_the_first_transparent_color() {
        let palette = Palette::new(vec![BLACK, CLEAR, WHITE, CLEAR]).unwrap();
        let bytes = [255, 255, 255, 127, 255, 255, 255, 128, 0, 0, 0, 255].to_vec();
        let image = RgbaBuffer::from_bytes(3, 1, bytes).unwrap();

        for dither in [Dither::None, Dither::Bayer, Dither::FloydSteinberg] {
            let mapped = map_to_palette(&image, &palette, dither).unwrap();
            assert_eq!(mapped.pixels(), &[1, 2, 0], "{dither:?}");
        }
    }

    #[test]
    fn without_a_transparent_color_transparent_pixels_map_by_color() {
        let image = RgbaBuffer::new(2, 2, Rgba8::new(250, 250, 250, 0)).unwrap();
        let mapped = map_to_palette(&image, &black_and_white(), Dither::None).unwrap();
        assert_eq!(mapped.pixels(), &[1, 1, 1, 1]);
    }

    #[test]
    fn dithering_mixes_half_the_light_half_and_half() {
        // sRGB 188 is half the light of white.
        let gray = RgbaBuffer::new(16, 16, Rgba8::opaque(188, 188, 188)).unwrap();

        let flat = map_to_palette(&gray, &black_and_white(), Dither::None).unwrap();
        assert_eq!(count(&flat, 1), 256);

        let bayer = map_to_palette(&gray, &black_and_white(), Dither::Bayer).unwrap();
        assert_eq!(count(&bayer, 1), 128);
        // A checkerboard: every 2x2 block has two whites.
        for (x, y) in [(0, 0), (2, 0), (0, 2), (14, 14)] {
            let block = [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)];
            let whites = block.iter().filter(|&&(x, y)| bayer.get(x, y) == Some(1));
            assert_eq!(whites.count(), 2);
        }

        // Error diffusion starts with no error at the top and left edges, which adds a few
        // whites there, so count inside a 4-pixel border of a larger area.
        let gray = RgbaBuffer::new(64, 64, Rgba8::opaque(188, 188, 188)).unwrap();
        let diffused = map_to_palette(&gray, &black_and_white(), Dither::FloydSteinberg).unwrap();
        let inside = (4..60).flat_map(|y| (4..60).map(move |x| (x, y)));
        let whites = inside
            .filter(|&(x, y)| diffused.get(x, y) == Some(1))
            .count();
        assert!((1536..=1600).contains(&whites), "{whites} of 3136");
    }

    #[test]
    fn bayer_depends_only_on_color_and_position() {
        let mut image = RgbaBuffer::new(8, 8, Rgba8::opaque(90, 90, 90)).unwrap();
        let before = map_to_palette(&image, &black_and_white(), Dither::Bayer).unwrap();
        image.set(0, 0, WHITE).unwrap();
        let after = map_to_palette(&image, &black_and_white(), Dither::Bayer).unwrap();

        assert_eq!(before.diff(&after).unwrap().len(), 1);
    }

    fn palette_colors() -> impl Strategy<Value = Vec<Rgba8>> {
        proptest::collection::vec(any::<[u8; 4]>(), 1..=256).prop_map(|colors| {
            colors
                .into_iter()
                .map(|[r, g, b, a]| Rgba8::new(r, g, b, a))
                .collect()
        })
    }

    fn any_image() -> impl Strategy<Value = RgbaBuffer> {
        (1u32..10, 1u32..10).prop_flat_map(|(width, height)| {
            proptest::collection::vec(any::<u8>(), (width * height * 4) as usize)
                .prop_map(move |bytes| RgbaBuffer::from_bytes(width, height, bytes).unwrap())
        })
    }

    fn any_dither() -> impl Strategy<Value = Dither> {
        prop_oneof![
            Just(Dither::None),
            Just(Dither::Bayer),
            Just(Dither::FloydSteinberg)
        ]
    }

    proptest! {
        #[test]
        fn indices_stay_inside_the_palette(
            colors in palette_colors(),
            image in any_image(),
            dither in any_dither(),
        ) {
            let palette = Palette::new(colors).unwrap();
            let mapped = map_to_palette(&image, &palette, dither).unwrap();
            prop_assert_eq!((mapped.width(), mapped.height()), (image.width(), image.height()));
            for &index in mapped.pixels() {
                prop_assert!(palette.get(index).is_some());
            }
        }

        #[test]
        fn palette_colors_map_to_themselves(colors in palette_colors(), dither in any_dither()) {
            let opaque: Vec<Rgba8> =
                colors.iter().map(|c| Rgba8::opaque(c.r, c.g, c.b)).collect();
            let palette = Palette::new(opaque.clone()).unwrap();
            let bytes = opaque.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
            let image = RgbaBuffer::from_bytes(opaque.len() as u32, 1, bytes).unwrap();

            let mapped = map_to_palette(&image, &palette, dither).unwrap();
            for (&index, &color) in mapped.pixels().iter().zip(&opaque) {
                prop_assert_eq!(palette.get(index), Some(color));
            }
        }
    }
}
