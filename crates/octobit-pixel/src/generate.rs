use octobit_core::{BufferError, MAX_COLORS, Oklab, Palette, Rgba8, RgbaBuffer};

use crate::PixelError;

/// The most rounds of k-means. Images with few colors settle earlier; photos with many colors
/// stop here, which keeps the time bounded.
const MAX_ROUNDS: usize = 16;

/// Picks a palette of at most `colors` colors for `image`, for use with
/// [`map_to_palette`](crate::map_to_palette).
///
/// The palette comes from k-means in OKLab over the visible pixels, those with alpha 128 or
/// more, weighted by how many pixels have each color. The first color is the most common one;
/// each next one is the color with the largest product of pixel count and squared distance to
/// the colors picked so far. Then k-means runs for at most 16 rounds or until no color
/// changes cluster. Each cluster becomes its mean color, clamped to the range of red, green
/// and blue of the cluster's own pixels, so no channel leaves the range of the image. The
/// result has no randomness, does not depend on pixel order and gives the same bits on every
/// target. Counting the colors needs up to 8 bytes of scratch memory per pixel.
///
/// An image whose distinct visible colors fit in the slots left after the transparent color
/// gets exactly those colors. Palette colors are opaque and sorted by OKLab lightness, then
/// `a`, then `b`. If the image has pixels with alpha below 128, [`Rgba8::TRANSPARENT`] comes
/// first and takes one of the `colors` slots, unless `colors` is 1 and the image also has
/// visible pixels. An image with no visible pixels gets a palette of just the transparent
/// color.
///
/// # Errors
///
/// Returns [`PixelError::InvalidColorCount`] if `colors` is 0 or more than 256, and
/// [`PixelError::Buffer`] if the color counts do not fit in memory.
pub fn generate_palette(image: &RgbaBuffer, colors: usize) -> Result<Palette, PixelError> {
    if colors == 0 || colors > MAX_COLORS {
        return Err(PixelError::InvalidColorCount { colors });
    }
    let too_large = || BufferError::TooLarge {
        width: image.width(),
        height: image.height(),
    };
    let (bins, has_transparent) = histogram(image).ok_or_else(too_large)?;

    let mut palette = Vec::with_capacity(colors);
    if has_transparent && (colors >= 2 || bins.is_empty()) {
        palette.push(Rgba8::TRANSPARENT);
    }
    let room = colors - palette.len();
    let visible = if bins.len() <= room {
        bins.iter().map(|bin| bin.color()).collect()
    } else {
        k_means(&bins, room).ok_or_else(too_large)?
    };
    palette.extend(sorted_by_lightness(visible));
    // The palette holds 1 to `colors` colors, so this never fails.
    Palette::new(palette).map_err(|_| PixelError::InvalidColorCount { colors })
}

/// Sorts at most 256 colors by OKLab lightness, then `a`, then `b`, keeping the order of
/// equal colors, and drops repeats. An insertion sort is much smaller in WebAssembly than
/// `slice::sort_by`.
fn sorted_by_lightness(colors: Vec<Rgba8>) -> Vec<Rgba8> {
    let mut keyed: Vec<(Oklab, Rgba8)> = colors.into_iter().map(|c| (c.to_oklab(), c)).collect();
    let less = |a: &Oklab, b: &Oklab| {
        a.l.total_cmp(&b.l)
            .then(a.a.total_cmp(&b.a))
            .then(a.b.total_cmp(&b.b))
            .is_lt()
    };
    for i in 1..keyed.len() {
        let mut j = i;
        while j > 0 && less(&keyed[j].0, &keyed[j - 1].0) {
            keyed.swap(j, j - 1);
            j -= 1;
        }
    }
    let mut sorted: Vec<Rgba8> = keyed.into_iter().map(|(_, c)| c).collect();
    sorted.dedup();
    sorted
}

/// All pixels of one color.
#[derive(Debug, Clone, Copy)]
struct Bin {
    /// The color as 0xRRGGBB.
    rgb: u32,
    count: u64,
    lab: Oklab,
}

impl Bin {
    fn color(self) -> Rgba8 {
        opaque(self.rgb)
    }
}

/// The opaque color 0xRRGGBB.
fn opaque(rgb: u32) -> Rgba8 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Rgba8::opaque(r, g, b)
}

/// Counts the visible pixels of each color, sorted by color, and tells whether any pixel has
/// alpha below 128. Returns `None` if the counts do not fit in memory.
fn histogram(image: &RgbaBuffer) -> Option<(Vec<Bin>, bool)> {
    let (pixels, _) = image.as_bytes().as_chunks::<4>();
    let mut colors = Vec::new();
    colors.try_reserve_exact(pixels.len()).ok()?;
    let mut has_transparent = false;
    for &[r, g, b, a] in pixels {
        if a < 128 {
            has_transparent = true;
        } else {
            colors.push(u32::from_be_bytes([0, r, g, b]));
        }
    }
    // A radix sort, one byte per pass, puts equal colors next to each other.
    let mut sorted = Vec::new();
    sorted.try_reserve_exact(colors.len()).ok()?;
    sorted.resize(colors.len(), 0);
    for shift in [0, 8, 16] {
        let digit = |color: u32| ((color >> shift) & 0xff) as usize;
        let mut starts = [0usize; 256];
        for &color in &colors {
            starts[digit(color)] += 1;
        }
        let mut next = 0;
        for start in &mut starts {
            let count = *start;
            *start = next;
            next += count;
        }
        for &color in &colors {
            let slot = &mut starts[digit(color)];
            sorted[*slot] = color;
            *slot += 1;
        }
        std::mem::swap(&mut colors, &mut sorted);
    }
    drop(sorted);

    let mut bins = Vec::new();
    for run in colors.chunk_by(|a, b| a == b) {
        let rgb = run[0];
        bins.try_reserve(1).ok()?;
        bins.push(Bin {
            rgb,
            count: run.len() as u64,
            lab: opaque(rgb).to_oklab(),
        });
    }
    Some((bins, has_transparent))
}

/// Splits `bins` into at most `k` clusters and returns one color per non-empty cluster.
/// Returns `None` if the work lists do not fit in memory.
fn k_means(bins: &[Bin], k: usize) -> Option<Vec<Rgba8>> {
    let mut centers = Vec::new();
    centers.try_reserve_exact(k).ok()?;
    // Start with the most common color, the first one on a tie.
    let first = (0..bins.len()).fold(0, |best, i| {
        if bins[i].count > bins[best].count {
            i
        } else {
            best
        }
    });
    centers.push(bins[first].lab);

    let mut nearest = filled(bins.len(), 0.0f32)?;
    for (distance, bin) in nearest.iter_mut().zip(bins) {
        *distance = bin.lab.distance_squared(centers[0]);
    }
    while centers.len() < k {
        let mut best = None;
        let mut best_score = 0.0f64;
        for (i, (bin, &distance)) in bins.iter().zip(&nearest).enumerate() {
            let score = bin.count as f64 * f64::from(distance);
            if score > best_score {
                best = Some(i);
                best_score = score;
            }
        }
        // Every color already is a center.
        let Some(next) = best else { break };
        let center = bins[next].lab;
        centers.push(center);
        for (distance, bin) in nearest.iter_mut().zip(bins) {
            *distance = distance.min(bin.lab.distance_squared(center));
        }
    }
    drop(nearest);

    let mut clusters = filled(bins.len(), usize::MAX)?;
    for round in 0.. {
        let mut changed = false;
        for (cluster, bin) in clusters.iter_mut().zip(bins) {
            let nearest = nearest_center(&centers, bin.lab);
            if *cluster != nearest {
                *cluster = nearest;
                changed = true;
            }
        }
        if !changed || round + 1 == MAX_ROUNDS {
            break;
        }
        let sums = sums(bins, &clusters, centers.len())?;
        for (center, sum) in centers.iter_mut().zip(&sums) {
            // An empty cluster keeps its center and may win colors back in the next round.
            if sum.count > 0 {
                *center = sum.mean();
            }
        }
    }

    let colors = sums(bins, &clusters, centers.len())?
        .iter()
        .filter(|sum| sum.count > 0)
        .map(|sum| {
            let mean = Rgba8::from_oklab(sum.mean(), 255);
            Rgba8::opaque(
                mean.r.clamp(sum.low[0], sum.high[0]),
                mean.g.clamp(sum.low[1], sum.high[1]),
                mean.b.clamp(sum.low[2], sum.high[2]),
            )
        })
        .collect();
    Some(colors)
}

/// Returns the index of the center nearest to `lab`, the lower one on a tie.
fn nearest_center(centers: &[Oklab], lab: Oklab) -> usize {
    let mut best = 0;
    let mut best_distance = lab.distance_squared(centers[0]);
    for (i, &center) in centers.iter().enumerate().skip(1) {
        let distance = lab.distance_squared(center);
        if distance < best_distance {
            best = i;
            best_distance = distance;
        }
    }
    best
}

/// The weighted sum and the channel range of the colors in one cluster.
#[derive(Debug, Clone, Copy)]
struct Sum {
    count: u64,
    l: f64,
    a: f64,
    b: f64,
    low: [u8; 3],
    high: [u8; 3],
}

impl Sum {
    fn mean(&self) -> Oklab {
        let count = self.count as f64;
        Oklab {
            l: (self.l / count) as f32,
            a: (self.a / count) as f32,
            b: (self.b / count) as f32,
        }
    }
}

/// Sums every cluster in the order of `bins`, so the result is the same on every target.
/// Returns `None` if the sums do not fit in memory.
fn sums(bins: &[Bin], clusters: &[usize], k: usize) -> Option<Vec<Sum>> {
    let empty = Sum {
        count: 0,
        l: 0.0,
        a: 0.0,
        b: 0.0,
        low: [u8::MAX; 3],
        high: [0; 3],
    };
    let mut sums = filled(k, empty)?;
    for (bin, &cluster) in bins.iter().zip(clusters) {
        let sum = &mut sums[cluster];
        let weight = bin.count as f64;
        sum.count += bin.count;
        sum.l += f64::from(bin.lab.l) * weight;
        sum.a += f64::from(bin.lab.a) * weight;
        sum.b += f64::from(bin.lab.b) * weight;
        let [_, r, g, b] = bin.rgb.to_be_bytes();
        for (channel, value) in [r, g, b].into_iter().enumerate() {
            sum.low[channel] = sum.low[channel].min(value);
            sum.high[channel] = sum.high[channel].max(value);
        }
    }
    Some(sums)
}

/// Returns `len` copies of `value`, or `None` if they do not fit in memory. The caller knows
/// the size of the image and makes the error.
fn filled<T: Clone>(len: usize, value: T) -> Option<Vec<T>> {
    crate::filled(len, value, 0, 0).ok()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn image(colors: &[Rgba8]) -> RgbaBuffer {
        let bytes = colors.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect();
        RgbaBuffer::from_bytes(colors.len() as u32, 1, bytes).unwrap()
    }

    /// A 64x48 gradient with a dark diagonal band, from integer arithmetic only.
    fn gradient() -> RgbaBuffer {
        let mut bytes = Vec::new();
        for y in 0..48u32 {
            for x in 0..64u32 {
                let band = if (x + y) % 16 < 3 { 3 } else { 1 };
                bytes.extend([x * 4, y * 5, 255 - x * 2, 255].map(|v| (v / band) as u8));
            }
        }
        RgbaBuffer::from_bytes(64, 48, bytes).unwrap()
    }

    #[test]
    fn rejects_zero_and_more_than_256_colors() {
        let image = gradient();
        for colors in [0, 257] {
            assert_eq!(
                generate_palette(&image, colors),
                Err(PixelError::InvalidColorCount { colors })
            );
        }
        assert!(generate_palette(&image, 256).is_ok());
    }

    #[test]
    fn splits_two_groups_of_colors() {
        let reds = [Rgba8::opaque(250, 10, 10), Rgba8::opaque(240, 20, 0)];
        let blues = [Rgba8::opaque(0, 0, 200), Rgba8::opaque(10, 0, 220)];
        let input = image(&[reds[0], reds[1], blues[0], blues[1], blues[1]]);

        let palette = generate_palette(&input, 2).unwrap();

        let [dark, light] = palette.colors() else {
            panic!("{palette:?}")
        };
        assert!(dark.b > 200 && dark.r <= 10, "{dark:?}");
        assert!(light.r > 240 && light.b <= 10, "{light:?}");
    }

    #[test]
    fn transparent_color_comes_first_and_counts() {
        let input = image(&[
            Rgba8::new(9, 9, 9, 127),
            Rgba8::new(255, 255, 255, 128),
            Rgba8::opaque(0, 0, 0),
            Rgba8::opaque(255, 0, 0),
        ]);

        let palette = generate_palette(&input, 4).unwrap();
        assert_eq!(
            palette.colors(),
            &[
                Rgba8::TRANSPARENT,
                Rgba8::opaque(0, 0, 0),
                Rgba8::opaque(255, 0, 0),
                Rgba8::opaque(255, 255, 255),
            ]
        );
        assert_eq!(generate_palette(&input, 3).unwrap().colors().len(), 3);
        assert_eq!(generate_palette(&input, 1).unwrap().colors()[0].a, 255);

        let clear = RgbaBuffer::new(4, 4, Rgba8::new(200, 0, 0, 10)).unwrap();
        let palette = generate_palette(&clear, 8).unwrap();
        assert_eq!(palette.colors(), &[Rgba8::TRANSPARENT]);
    }

    /// FNV-1a over the generated palette of the gradient. The checksum must be the same on
    /// every target; a change in it is a change in output.
    #[test]
    fn output_is_stable() {
        let palette = generate_palette(&gradient(), 16).unwrap();
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for color in palette.colors() {
            for byte in [color.r, color.g, color.b, color.a] {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        assert_eq!(palette.colors().len(), 16);
        assert_eq!(hash, 0x9137_ab6f_aca9_0047);
    }

    fn any_pixels() -> impl Strategy<Value = Vec<Rgba8>> {
        proptest::collection::vec(any::<[u8; 4]>(), 1..200).prop_map(|pixels| {
            pixels
                .into_iter()
                .map(|[r, g, b, a]| Rgba8::new(r, g, b, a))
                .collect()
        })
    }

    proptest! {
        #[test]
        fn colors_stay_in_the_count_and_the_image_range(
            pixels in any_pixels(),
            colors in 1usize..=20,
        ) {
            let palette = generate_palette(&image(&pixels), colors).unwrap();
            prop_assert!(palette.colors().len() <= colors);

            let visible: Vec<Rgba8> = pixels.iter().copied().filter(|p| p.a >= 128).collect();
            for (i, color) in palette.colors().iter().enumerate() {
                if *color == Rgba8::TRANSPARENT {
                    prop_assert_eq!(i, 0);
                    prop_assert!(pixels.iter().any(|p| p.a < 128));
                    continue;
                }
                prop_assert_eq!(color.a, 255);
                let channels = |p: &Rgba8| [p.r, p.g, p.b];
                for c in 0..3 {
                    let low = visible.iter().map(|p| channels(p)[c]).min().unwrap();
                    let high = visible.iter().map(|p| channels(p)[c]).max().unwrap();
                    prop_assert!((low..=high).contains(&channels(color)[c]), "{color:?}");
                }
            }
        }

        #[test]
        fn few_colors_come_back_unchanged(
            colors in proptest::collection::vec(any::<[u8; 3]>(), 1..=16),
            repeats in 1usize..4,
        ) {
            let colors: Vec<Rgba8> = colors.iter().map(|&[r, g, b]| Rgba8::opaque(r, g, b)).collect();
            let pixels: Vec<Rgba8> = colors.iter().copied().cycle().take(colors.len() * repeats).collect();

            let palette = generate_palette(&image(&pixels), 16).unwrap();

            let mut expected = colors.clone();
            expected.sort_by_key(|c| (c.r, c.g, c.b));
            expected.dedup();
            let mut actual = palette.colors().to_vec();
            actual.sort_by_key(|c| (c.r, c.g, c.b));
            prop_assert_eq!(actual, expected);
        }

        /// The radix sort counts what the standard sort counts.
        #[test]
        fn histogram_matches_sort(pixels in any_pixels()) {
            // Few values per channel, so colors repeat.
            let pixels: Vec<Rgba8> = pixels
                .into_iter()
                .map(|c| Rgba8::new(c.r & 3, c.g & 1, c.b | 0xf0, c.a))
                .collect();
            let image = RgbaBuffer::from_bytes(
                pixels.len() as u32,
                1,
                pixels.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).collect(),
            )
            .unwrap();
            let mut visible: Vec<u32> = pixels
                .iter()
                .filter(|c| c.a >= 128)
                .map(|c| u32::from_be_bytes([0, c.r, c.g, c.b]))
                .collect();
            visible.sort_unstable();
            let expected: Vec<(u32, u64)> = visible
                .chunk_by(|a, b| a == b)
                .map(|run| (run[0], run.len() as u64))
                .collect();

            let (bins, has_transparent) = histogram(&image).unwrap();
            let actual: Vec<(u32, u64)> = bins.iter().map(|bin| (bin.rgb, bin.count)).collect();
            prop_assert_eq!(actual, expected);
            prop_assert_eq!(has_transparent, pixels.iter().any(|c| c.a < 128));
        }

        /// The insertion sort gives what the standard stable sort and `dedup` give.
        #[test]
        fn lightness_order_matches_sort_by(
            colors in proptest::collection::vec(any::<[u8; 3]>(), 0..=256),
            repeat in proptest::collection::vec(0usize..256, 0..40),
        ) {
            let mut colors: Vec<Rgba8> =
                colors.into_iter().map(|[r, g, b]| Rgba8::opaque(r, g, b)).collect();
            // Repeats, so `dedup` has work to do.
            let repeats: Vec<Rgba8> = repeat.iter().filter_map(|&i| colors.get(i).copied()).collect();
            colors.extend(repeats);

            let mut expected = colors.clone();
            expected.sort_by(|a, b| {
                let (a, b) = (a.to_oklab(), b.to_oklab());
                a.l.total_cmp(&b.l)
                    .then(a.a.total_cmp(&b.a))
                    .then(a.b.total_cmp(&b.b))
            });
            expected.dedup();
            prop_assert_eq!(sorted_by_lightness(colors), expected);
        }

        #[test]
        fn pixel_order_does_not_matter(pixels in any_pixels(), colors in 1usize..=8) {
            let first = generate_palette(&image(&pixels), colors).unwrap();
            prop_assert_eq!(&generate_palette(&image(&pixels), colors).unwrap(), &first);
            let reversed: Vec<Rgba8> = pixels.iter().rev().copied().collect();
            prop_assert_eq!(&generate_palette(&image(&reversed), colors).unwrap(), &first);
        }
    }
}
