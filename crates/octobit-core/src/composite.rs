//! Compositing of the layer tree with integer source-over blending.
//!
//! Colors are straight-alpha sRGB bytes in and out. For a source pixel `s` with alpha `as`
//! (already multiplied by the layer opacity) over a destination pixel `d` with alpha `ad`, in
//! units where 255 means fully opaque:
//!
//! ```text
//! ws  = as * 255
//! wd  = ad * (255 - as)
//! a   = ws + wd                          alpha in units of 255 * 255
//! out = (s * ws + d * wd) / a            each color channel, rounded half up
//! oa  = a / 255                          rounded to nearest
//! ```
//!
//! Layer opacity multiplies the pixel alpha as `alpha * opacity / 255`, rounded to nearest.
//! A cel's opacity first multiplies its layer's opacity the same way (spec/octo.md, 5.4).
//! Indexed pixels turn into their palette color; the transparent index draws nothing. A
//! fully transparent result is stored as `[0, 0, 0, 0]`.
//!
//! A [`BlendMode`] other than normal first mixes the source color with the blend result by
//! the destination alpha, then blends as above (spec/octo.md, 5.3). Layers clipped to a
//! pixel layer draw onto its pixels, their alpha multiplied by its alpha. A normal group
//! draws its children onto the layers below it and mixes the result with them by its
//! opacity; a group with another mode composites its children on their own (5.4).

use crate::document::{Content, LayerId, Model};
use crate::image::{Area, for_overlap, for_overlap_at};
use crate::{BufferError, Image, Palette, Rect};

/// How a layer mixes its colors with the colors below it, as `.octo` defines them
/// (spec/octo.md, section 5.3).
///
/// Every mode works on straight-alpha bytes with integer arithmetic, so the result is the
/// same on every target. With `B(d, s)` the mode's function of a destination and a source
/// channel, each source channel first becomes `((255 - da) * s + da * B(d, s) + 127) / 255`
/// for destination alpha `da`, and then blends with normal source-over. Over a transparent
/// destination every mode draws the source color.
///
/// The numbers are the `.octo` blend field, which takes them from Aseprite. Modes that
/// `.octo` reserves for later versions are not part of this enum yet.
///
/// ```
/// use octobit_core::BlendMode;
///
/// assert_eq!(BlendMode::from_octo(8), Some(BlendMode::HardLight));
/// assert_eq!(BlendMode::Multiply.octo(), 1);
/// // Color dodge is reserved.
/// assert_eq!(BlendMode::from_octo(6), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum BlendMode {
    /// The source covers the destination: `B(d, s) = s`.
    #[default]
    Normal,
    /// Darkens: `B(d, s) = d * s / 255`.
    Multiply,
    /// Lightens: `B(d, s) = d + s - d * s / 255`.
    Screen,
    /// Multiply or screen by the destination: hard light with source and destination
    /// swapped.
    Overlay,
    /// The darker channel: `B(d, s) = min(d, s)`.
    Darken,
    /// The lighter channel: `B(d, s) = max(d, s)`.
    Lighten,
    /// Multiply or screen by the source, with `2 * s` as the factor.
    HardLight,
    /// `B(d, s) = |d - s|`.
    Difference,
    /// Like difference with less contrast: `B(d, s) = d + s - 2 * d * s / 255`.
    Exclusion,
    /// `B(d, s) = min(255, d + s)`, also called linear dodge.
    Addition,
    /// `B(d, s) = max(0, d - s)`.
    Subtract,
}

impl BlendMode {
    /// Every mode in the order of its number.
    pub const ALL: &'static [Self] = &[
        Self::Normal,
        Self::Multiply,
        Self::Screen,
        Self::Overlay,
        Self::Darken,
        Self::Lighten,
        Self::HardLight,
        Self::Difference,
        Self::Exclusion,
        Self::Addition,
        Self::Subtract,
    ];

    /// Returns the number of the mode in the `.octo` blend field.
    pub const fn octo(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Multiply => 1,
            Self::Screen => 2,
            Self::Overlay => 3,
            Self::Darken => 4,
            Self::Lighten => 5,
            Self::HardLight => 8,
            Self::Difference => 10,
            Self::Exclusion => 11,
            Self::Addition => 16,
            Self::Subtract => 17,
        }
    }

    /// Returns the mode with this number in the `.octo` blend field, or `None` for a number
    /// that is reserved or unknown.
    pub const fn from_octo(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::Normal,
            1 => Self::Multiply,
            2 => Self::Screen,
            3 => Self::Overlay,
            4 => Self::Darken,
            5 => Self::Lighten,
            8 => Self::HardLight,
            10 => Self::Difference,
            11 => Self::Exclusion,
            16 => Self::Addition,
            17 => Self::Subtract,
            _ => return None,
        })
    }
}

/// RGBA bytes of every index: palette colors, `[0, 0, 0, 0]` for the transparent index and
/// for indices past the end of the palette.
pub(crate) type Lut = [[u8; 4]; 256];

/// Returns `a * b / 255` rounded to the nearest integer. The result never ties, because 255
/// is odd.
pub(crate) fn mul255(a: u8, b: u8) -> u8 {
    // At most (255 * 255 + 127) / 255 = 255, so the cast never truncates.
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}

/// Returns the colors indexed pixels show.
pub(crate) fn lut(palette: &Palette, transparent: Option<u8>) -> Lut {
    let mut lut = [[0; 4]; 256];
    for (entry, color) in lut.iter_mut().zip(palette.colors()) {
        if color.a > 0 {
            *entry = [color.r, color.g, color.b, color.a];
        }
    }
    if let Some(index) = transparent {
        lut[usize::from(index)] = [0; 4];
    }
    lut
}

/// Blends the color of `s` over one destination pixel with alpha `sa`, the source alpha
/// after opacity and clipping (spec/octo.md 5.2).
#[inline(always)]
fn over_pixel(d: &mut [u8; 4], s: &[u8; 4], sa: u8) {
    if sa == 0 {
        return;
    }
    if sa == 255 || d[3] == 0 {
        *d = [s[0], s[1], s[2], sa];
        return;
    }
    let ws = u32::from(sa) * 255;
    let wd = u32::from(d[3]) * (255 - u32::from(sa));
    let a = ws + wd;
    for c in 0..3 {
        let n = u32::from(s[c]) * ws + u32::from(d[c]) * wd;
        // n / a is a weighted mean of two bytes, so it fits in u8.
        d[c] = ((2 * n + a) / (2 * a)) as u8;
    }
    d[3] = ((a + 127) / 255) as u8;
}

/// `hard_light(d, s)` of spec/octo.md 5.3: multiply by `2 * s` for dark sources, screen by
/// `2 * s - 255` for light ones.
#[inline(always)]
fn hard_light(d: u8, s: u8) -> u8 {
    if s <= 127 {
        // 2 * s is at most 254.
        mul255(d, 2 * s)
    } else {
        // 2 * s - 255 is 1 to 255 for s from 128.
        let t = (2 * u32::from(s) - 255) as u8;
        screen(d, t)
    }
}

/// `d + s - mul255(d, s)`, at most 255 because `mul255(d, s) >= d + s - 255`.
#[inline(always)]
fn screen(d: u8, s: u8) -> u8 {
    (u32::from(d) + u32::from(s) - u32::from(mul255(d, s))) as u8
}

/// `B(d, s)` of a mode other than normal, for one channel.
#[inline(always)]
fn blend_channel(mode: BlendMode, d: u8, s: u8) -> u8 {
    match mode {
        BlendMode::Normal => s,
        BlendMode::Multiply => mul255(d, s),
        BlendMode::Screen => screen(d, s),
        BlendMode::Overlay => hard_light(s, d),
        BlendMode::Darken => d.min(s),
        BlendMode::Lighten => d.max(s),
        BlendMode::HardLight => hard_light(d, s),
        BlendMode::Difference => d.abs_diff(s),
        BlendMode::Exclusion => {
            let (d, s) = (u32::from(d), u32::from(s));
            // 255 * (d + s) - 2 * d * s = d * (255 - s) + s * (255 - d), never negative, and
            // at most 255 * 255.
            ((255 * (d + s) - 2 * d * s + 127) / 255) as u8
        }
        BlendMode::Addition => d.saturating_add(s),
        BlendMode::Subtract => d.saturating_sub(s),
    }
}

/// Blends the color of `s` over one destination pixel with alpha `sa` and a blend mode.
#[inline(always)]
fn blend_pixel(d: &mut [u8; 4], s: &[u8; 4], sa: u8, mode: BlendMode) {
    let da = u32::from(d[3]);
    let mut m = *s;
    // A source that draws nothing needs no mixing, and over a transparent pixel every mode
    // draws the source color.
    if sa > 0 && da > 0 {
        for c in 0..3 {
            let b = u32::from(blend_channel(mode, d[c], s[c]));
            // A weighted mean of two bytes, so it fits in u8.
            m[c] = (((255 - da) * u32::from(s[c]) + da * b + 127) / 255) as u8;
        }
    }
    over_pixel(d, &m, sa);
}

/// Draws a row of source pixels over a row of destination pixels. With `clip`, the alphas
/// of the layer the destination is clipped to, each source alpha is multiplied by the clip
/// alpha of its pixel before the opacity (spec/octo.md 5.4, step 4).
#[inline(always)]
fn draw_row(
    dst: &mut [[u8; 4]],
    src: impl Iterator<Item = [u8; 4]>,
    clip: Option<&[u8]>,
    (opacity, mode): (u8, BlendMode),
) {
    let pixels = dst.iter_mut().zip(src);
    match (clip, mode) {
        (None, BlendMode::Normal) => {
            for (d, s) in pixels {
                over_pixel(d, &s, mul255(s[3], opacity));
            }
        }
        (None, _) => {
            for (d, s) in pixels {
                blend_pixel(d, &s, mul255(s[3], opacity), mode);
            }
        }
        (Some(clip), BlendMode::Normal) => {
            for ((d, s), &c) in pixels.zip(clip) {
                over_pixel(d, &s, mul255(mul255(s[3], c), opacity));
            }
        }
        (Some(clip), _) => {
            for ((d, s), &c) in pixels.zip(clip) {
                blend_pixel(d, &s, mul255(mul255(s[3], c), opacity), mode);
            }
        }
    }
}

/// Blends `src` over `dst` pixel by pixel. Both hold RGBA bytes of the same length, and
/// `clip`, if given, one alpha per pixel.
pub(crate) fn blend(
    dst: &mut [u8],
    src: &[u8],
    (opacity, mode): (u8, BlendMode),
    clip: Option<&[u8]>,
) {
    if opacity == 0 {
        return;
    }
    let (dst, _) = dst.as_chunks_mut::<4>();
    let (src, _) = src.as_chunks::<4>();
    draw_row(dst, src.iter().copied(), clip, (opacity, mode));
}

/// Blends `image`, placed at `at`, over `dst`, RGBA bytes that cover `area`. Pixels outside
/// `area` are left out. `clip`, if given, holds one alpha per pixel of `dst`.
pub(crate) fn draw(
    dst: &mut [u8],
    area: Area,
    image: &Image,
    at: Area,
    how: (u8, BlendMode),
    lut: &Lut,
    clip: Option<&[u8]>,
) {
    if how.0 == 0 {
        return;
    }
    let clip_row = |pixel: usize, len: usize| {
        clip.map(|clip| {
            pixel
                .checked_add(len)
                .and_then(|end| clip.get(pixel..end))
                .unwrap_or_default()
        })
    };
    match image {
        Image::Rgba(_) => for_overlap_at(dst, area, 4, image.bytes(), at, 4, |pixel, d, s| {
            let (d, _) = d.as_chunks_mut::<4>();
            let clip = clip_row(pixel, d.len());
            draw_row(d, s.as_chunks::<4>().0.iter().copied(), clip, how);
        }),
        Image::Indexed(_) => {
            for_overlap_at(dst, area, 4, image.bytes(), at, 1, |pixel, d, s| {
                let (d, _) = d.as_chunks_mut::<4>();
                let clip = clip_row(pixel, d.len());
                let colors = s.iter().map(|&i| lut[usize::from(i)]);
                draw_row(d, colors, clip, how);
            });
        }
    }
}

/// Mixes `group`, a copy of `dst` that the children of a normal group were drawn onto,
/// back into `dst` with the group opacity `t` (spec/octo.md 5.4, step 5). Colors are
/// weighted by alpha, so a transparent backdrop does not darken them.
fn mix(dst: &mut [u8], group: &[u8], t: u8) {
    let (dst, _) = dst.as_chunks_mut::<4>();
    let (group, _) = group.as_chunks::<4>();
    let t = u32::from(t);
    for (p, q) in dst.iter_mut().zip(group) {
        // The mix of a pixel with itself is the pixel.
        if p == q && p[3] != 0 {
            continue;
        }
        let wp = (255 - t) * u32::from(p[3]);
        let wq = t * u32::from(q[3]);
        let w = wp + wq;
        // Below 128 the alpha rounds to 0, and a transparent pixel has no color.
        if w < 128 {
            *p = [0; 4];
            continue;
        }
        for c in 0..3 {
            // 2 * n + w is at most 2 * 255^3 + 255^2, and n / w is a weighted mean of two
            // bytes.
            let n = wp * u32::from(p[c]) + wq * u32::from(q[c]);
            p[c] = ((2 * n + w) / (2 * w)) as u8;
        }
        p[3] = ((w + 127) / 255) as u8;
    }
}

/// Copies `image`, placed at `at`, into `dst`, RGBA bytes that cover `area`, as RGBA.
fn copy(dst: &mut [u8], area: Area, image: &Image, at: Area, lut: &Lut) {
    match image {
        Image::Rgba(_) => for_overlap(dst, area, 4, image.bytes(), at, 4, |d, s| {
            d.copy_from_slice(s);
        }),
        Image::Indexed(_) => for_overlap(dst, area, 4, image.bytes(), at, 1, |d, s| {
            for (d, &i) in d.as_chunks_mut::<4>().0.iter_mut().zip(s) {
                *d = lut[usize::from(i)];
            }
        }),
    }
}

/// Composites `frame` inside `rect`, which the caller has checked against the canvas, and
/// returns the RGBA bytes of the rectangle.
///
/// Returns [`BufferError::TooLarge`] if a buffer of the rectangle does not fit in memory.
pub(crate) fn composite(model: &Model, frame: usize, rect: Rect) -> Result<Vec<u8>, BufferError> {
    let mut out = zeroed(rect)?;
    let lut = lut(&model.palette, model.transparent);
    let target = Target {
        model,
        frame,
        rect,
        area: Area::from_rect(rect),
        lut: &lut,
    };
    target.draw_list(&model.roots, &mut out, None)?;
    Ok(out)
}

/// Returns the error for a buffer of `rect` that does not fit in memory.
fn too_large(rect: Rect) -> BufferError {
    BufferError::TooLarge {
        width: rect.width,
        height: rect.height,
    }
}

/// Returns the byte length of `rect`, or an error if it does not fit in `usize`.
fn rect_len(rect: Rect) -> Result<usize, BufferError> {
    (rect.width as usize)
        .checked_mul(rect.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(too_large(rect))
}

/// Allocates a transparent buffer for `rect`.
fn zeroed(rect: Rect) -> Result<Vec<u8>, BufferError> {
    let len = rect_len(rect)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| too_large(rect))?;
    out.resize(len, 0);
    Ok(out)
}

/// Collects `bytes` into a new buffer, or returns an error for a buffer of `rect` if it
/// does not fit in memory.
fn collect(
    rect: Rect,
    len: usize,
    bytes: impl Iterator<Item = u8>,
) -> Result<Vec<u8>, BufferError> {
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| too_large(rect))?;
    out.extend(bytes);
    Ok(out)
}

/// What a composite draws: one frame of a model inside a canvas rectangle.
struct Target<'a> {
    model: &'a Model,
    frame: usize,
    rect: Rect,
    area: Area,
    lut: &'a Lut,
}

impl Target<'_> {
    /// Draws the visible layers of `list`, bottom to top, over `dst`. With `clip`, one
    /// alpha per pixel, the layers are clipped to it (spec/octo.md 5.4, step 4).
    fn draw_list(
        &self,
        list: &[LayerId],
        dst: &mut [u8],
        clip: Option<&[u8]>,
    ) -> Result<(), BufferError> {
        for id in list {
            let Some(layer) = self.model.layers.get(id) else {
                continue;
            };
            let opacity = layer.props.opacity;
            let mode = layer.props.blend;
            if !layer.props.visible || opacity == 0 {
                continue;
            }
            match &layer.content {
                Content::Group if mode == BlendMode::Normal && opacity == 255 => {
                    self.draw_list(&layer.children, dst, clip)?;
                }
                Content::Group if mode == BlendMode::Normal => {
                    // The children draw onto a copy of what is below, which then mixes with
                    // the original by the opacity.
                    let mut group = collect(self.rect, dst.len(), dst.iter().copied())?;
                    self.draw_list(&layer.children, &mut group, clip)?;
                    mix(dst, &group, opacity);
                }
                Content::Group => {
                    let mut isolated = zeroed(self.rect)?;
                    self.draw_list(&layer.children, &mut isolated, None)?;
                    blend(dst, &isolated, (opacity, mode), clip);
                }
                Content::Pixel(pixels) => {
                    let Some((cel, image)) = pixels.cel(self.frame) else {
                        continue;
                    };
                    let opacity = mul255(opacity, cel.opacity);
                    let at = image.area_at(i64::from(cel.x), i64::from(cel.y));
                    if opacity == 0 || at.intersect(self.area).is_empty() {
                        continue;
                    }
                    if layer.children.is_empty() {
                        draw(dst, self.area, image, at, (opacity, mode), self.lut, clip);
                    } else {
                        // The children draw onto the pixels of this layer, clipped to their
                        // alpha, then the result blends with the opacity and mode.
                        let mut base = zeroed(self.rect)?;
                        copy(&mut base, self.area, image, at, self.lut);
                        let alpha = collect(
                            self.rect,
                            base.len() / 4,
                            base.iter().skip(3).step_by(4).copied(),
                        )?;
                        self.draw_list(&layer.children, &mut base, Some(&alpha))?;
                        blend(dst, &base, (opacity, mode), clip);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// `B(d, s)` written from the table in spec/octo.md 5.3 with signed integers, apart from
    /// the engine's code.
    fn spec_blend(mode: BlendMode, d: i64, s: i64) -> i64 {
        let mul = |a: i64, b: i64| (a * b + 127) / 255;
        let hard_light = |d: i64, s: i64| {
            if s <= 127 {
                mul(d, 2 * s)
            } else {
                let t = 2 * s - 255;
                d + t - mul(d, t)
            }
        };
        match mode {
            BlendMode::Normal => s,
            BlendMode::Multiply => mul(d, s),
            BlendMode::Screen => d + s - mul(d, s),
            BlendMode::Overlay => hard_light(s, d),
            BlendMode::Darken => d.min(s),
            BlendMode::Lighten => d.max(s),
            BlendMode::HardLight => hard_light(d, s),
            BlendMode::Difference => (d - s).abs(),
            BlendMode::Exclusion => (255 * (d + s) - 2 * d * s + 127) / 255,
            BlendMode::Addition => (d + s).min(255),
            BlendMode::Subtract => (d - s).max(0),
        }
    }

    /// Source-over of spec/octo.md 5.2 after the mixing of 5.3, with signed integers.
    fn spec_pixel(d: [u8; 4], s: [u8; 4], op: u8, mode: BlendMode) -> [u8; 4] {
        let [d, s] = [d, s].map(|p| p.map(i64::from));
        let op = i64::from(op);
        let mul = |a: i64, b: i64| (a * b + 127) / 255;
        let mut m = s;
        for c in 0..3 {
            m[c] = ((255 - d[3]) * s[c] + d[3] * spec_blend(mode, d[c], s[c]) + 127) / 255;
        }
        let a = mul(s[3], op);
        let out = if a == 0 {
            d
        } else if a == 255 || d[3] == 0 {
            [m[0], m[1], m[2], a]
        } else {
            let ws = a * 255;
            let wd = d[3] * (255 - a);
            let w = ws + wd;
            let c = |i: usize| (2 * (m[i] * ws + d[i] * wd) + w) / (2 * w);
            [c(0), c(1), c(2), (w + 127) / 255]
        };
        out.map(|v| u8::try_from(v).unwrap())
    }

    fn pixel(d: [u8; 4], s: [u8; 4], opacity: u8, mode: BlendMode) -> [u8; 4] {
        let mut out = d;
        blend(&mut out, &s, (opacity, mode), None);
        out
    }

    fn clipped(d: [u8; 4], s: [u8; 4], clip: u8, opacity: u8, mode: BlendMode) -> [u8; 4] {
        let mut out = d;
        blend(&mut out, &s, (opacity, mode), Some(&[clip]));
        out
    }

    fn mixed(p: [u8; 4], q: [u8; 4], t: u8) -> [u8; 4] {
        let mut out = p;
        mix(&mut out, &q, t);
        out
    }

    #[test]
    fn blend_numbers_round_trip_and_reserved_ones_fail() {
        for value in 0..=u8::MAX {
            if let Some(mode) = BlendMode::from_octo(value) {
                assert_eq!(mode.octo(), value);
            }
        }
        let numbers: Vec<u8> = BlendMode::ALL.iter().map(|m| m.octo()).collect();
        assert_eq!(numbers, [0, 1, 2, 3, 4, 5, 8, 10, 11, 16, 17]);
        let known = (0..=u8::MAX).filter_map(BlendMode::from_octo).count();
        assert_eq!(known, BlendMode::ALL.len());
        // Color dodge, color burn, soft light, hue to luminosity, divide and pass through.
        for reserved in [6, 7, 9, 12, 13, 14, 15, 18, 64] {
            assert_eq!(BlendMode::from_octo(reserved), None);
        }
        assert_eq!(BlendMode::default(), BlendMode::Normal);
    }

    #[test]
    fn every_blend_function_matches_the_spec_for_every_pair() {
        for &mode in BlendMode::ALL {
            for d in 0..=u8::MAX {
                for s in 0..=u8::MAX {
                    let expected = spec_blend(mode, i64::from(d), i64::from(s));
                    assert!((0..=255).contains(&expected), "{mode:?} {d} {s}");
                    assert_eq!(
                        i64::from(blend_channel(mode, d, s)),
                        expected,
                        "{mode:?} {d} {s}"
                    );
                }
            }
        }
    }

    #[test]
    fn spot_values_of_the_blend_functions() {
        let b = |mode, d, s| blend_channel(mode, d, s);
        assert_eq!(b(BlendMode::Multiply, 255, 128), 128);
        assert_eq!(b(BlendMode::Multiply, 100, 128), 50);
        assert_eq!(b(BlendMode::Screen, 0, 77), 77);
        assert_eq!(b(BlendMode::Screen, 128, 128), 192);
        assert_eq!(b(BlendMode::HardLight, 200, 127), 199);
        assert_eq!(b(BlendMode::HardLight, 200, 255), 255);
        assert_eq!(b(BlendMode::Overlay, 127, 200), 199);
        assert_eq!(b(BlendMode::Difference, 10, 200), 190);
        assert_eq!(b(BlendMode::Exclusion, 255, 255), 0);
        // 256 - 2 * 128 * 128 / 255 = 127.498
        assert_eq!(b(BlendMode::Exclusion, 128, 128), 127);
        assert_eq!(b(BlendMode::Addition, 200, 100), 255);
        assert_eq!(b(BlendMode::Subtract, 100, 200), 0);
    }

    /// FNV-1a over the pixels of every mode, every `(d, s)` channel pair and a few alphas
    /// and opacities. It runs on native and `wasm32` and pins the bytes of spec/octo.md 5.3.
    #[test]
    fn blend_checksum() {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &mode in BlendMode::ALL {
            for (da, sa, op) in [
                (255, 255, 255),
                (128, 200, 255),
                (60, 255, 128),
                (0, 90, 255),
            ] {
                for d in 0..=u8::MAX {
                    for s in (0..=u8::MAX).step_by(3) {
                        let out = pixel([d, s, d ^ s, da], [s, d, 255 - s, sa], op, mode);
                        for byte in out {
                            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                        }
                    }
                }
            }
        }
        assert_eq!(hash, 0x30a1_3bee_414c_0a80);
    }

    proptest! {
        #[test]
        fn blended_pixels_match_the_spec(
            d in any::<[u8; 4]>(),
            s in any::<[u8; 4]>(),
            opacity in any::<u8>(),
            mode in prop::sample::select(BlendMode::ALL),
        ) {
            prop_assert_eq!(pixel(d, s, opacity, mode), spec_pixel(d, s, opacity, mode));
        }

        #[test]
        fn normal_is_the_old_source_over(
            d in any::<[u8; 4]>(),
            s in any::<[u8; 4]>(),
            opacity in any::<u8>(),
        ) {
            let mut old = d;
            over_pixel(&mut old, &s, mul255(s[3], opacity));
            let mut mixed = d;
            blend_pixel(&mut mixed, &s, mul255(s[3], opacity), BlendMode::Normal);
            prop_assert_eq!(pixel(d, s, opacity, BlendMode::Normal), old);
            prop_assert_eq!(mixed, old);
        }

        #[test]
        fn every_mode_draws_the_source_over_a_transparent_pixel(
            rgb in any::<[u8; 3]>(),
            s in any::<[u8; 4]>(),
            opacity in any::<u8>(),
            mode in prop::sample::select(BlendMode::ALL),
        ) {
            let d = [rgb[0], rgb[1], rgb[2], 0];
            prop_assert_eq!(
                pixel(d, s, opacity, mode),
                pixel(d, s, opacity, BlendMode::Normal)
            );
        }

        #[test]
        fn opacity_zero_keeps_the_destination(
            d in any::<[u8; 4]>(),
            s in any::<[u8; 4]>(),
            mode in prop::sample::select(BlendMode::ALL),
        ) {
            prop_assert_eq!(pixel(d, s, 0, mode), d);
            prop_assert_eq!(clipped(d, s, 255, 0, mode), d);
            let mut alone = d;
            blend_pixel(&mut alone, &s, 0, mode);
            prop_assert_eq!(alone, d);
        }
    }

    fn over(dst: [u8; 4], src: [u8; 4], opacity: u8) -> [u8; 4] {
        let mut d = dst;
        over_pixel(&mut d, &src, mul255(src[3], opacity));
        d
    }

    #[test]
    fn mul255_rounds_to_nearest() {
        assert_eq!(mul255(255, 255), 255);
        assert_eq!(mul255(0, 255), 0);
        assert_eq!(mul255(128, 255), 128);
        assert_eq!(mul255(255, 128), 128);
        // 100 * 128 / 255 = 50.196...
        assert_eq!(mul255(100, 128), 50);
        // 200 * 128 / 255 = 100.39...
        assert_eq!(mul255(200, 128), 100);
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                let exact = f64::from(a) * f64::from(b) / 255.0;
                assert!((f64::from(mul255(a, b)) - exact).abs() <= 0.5);
            }
        }
    }

    #[test]
    fn opaque_source_replaces_the_destination() {
        assert_eq!(
            over([1, 2, 3, 200], [10, 20, 30, 255], 255),
            [10, 20, 30, 255]
        );
    }

    #[test]
    fn transparent_source_keeps_the_destination() {
        assert_eq!(over([1, 2, 3, 200], [10, 20, 30, 0], 255), [1, 2, 3, 200]);
        assert_eq!(over([1, 2, 3, 200], [10, 20, 30, 255], 0), [1, 2, 3, 200]);
    }

    #[test]
    fn source_over_transparent_keeps_the_source_with_its_alpha() {
        assert_eq!(
            over([0, 0, 0, 0], [10, 20, 30, 255], 128),
            [10, 20, 30, 128]
        );
    }

    #[test]
    fn half_white_over_opaque_black_is_mid_gray() {
        // ws = 128 * 255, wd = 255 * 127, out = 255 * 32640 / 65025 = 128.0
        assert_eq!(
            over([0, 0, 0, 255], [255, 255, 255, 128], 255),
            [128, 128, 128, 255]
        );
    }

    #[test]
    fn two_half_transparent_pixels_mix_by_weight() {
        // as = 128, ad = 128: ws = 32640, wd = 128 * 127 = 16256, a = 48896.
        // red: 255 * 32640 / 48896 = 170.22 -> 170, blue: 255 * 16256 / 48896 = 84.78 -> 85
        // alpha: 48896 / 255 = 191.75 -> 192
        assert_eq!(
            over([0, 0, 255, 128], [255, 0, 0, 128], 255),
            [170, 0, 85, 192]
        );
    }

    /// The mix of spec/octo.md 5.4 step 5 with signed integers.
    fn spec_mix(p: [u8; 4], q: [u8; 4], t: u8) -> [u8; 4] {
        let [p, q] = [p, q].map(|v| v.map(i64::from));
        let t = i64::from(t);
        let (wp, wq) = ((255 - t) * p[3], t * q[3]);
        let w = wp + wq;
        if w < 128 {
            return [0; 4];
        }
        let c = |i: usize| (2 * (wp * p[i] + wq * q[i]) + w) / (2 * w);
        [c(0), c(1), c(2), (w + 127) / 255].map(|v| u8::try_from(v).unwrap())
    }

    proptest! {
        #[test]
        fn clipped_pixels_match_the_spec(
            d in any::<[u8; 4]>(),
            s in any::<[u8; 4]>(),
            clip in any::<u8>(),
            opacity in any::<u8>(),
            mode in prop::sample::select(BlendMode::ALL),
        ) {
            // Step 4: the source alpha is multiplied by the clip alpha before the opacity.
            let spec_s = [s[0], s[1], s[2], ((u32::from(s[3]) * u32::from(clip) + 127) / 255) as u8];
            prop_assert_eq!(clipped(d, s, clip, opacity, mode), spec_pixel(d, spec_s, opacity, mode));
            prop_assert_eq!(clipped(d, s, 255, opacity, mode), pixel(d, s, opacity, mode));
            prop_assert_eq!(clipped(d, s, 0, opacity, mode), d);
        }

        #[test]
        fn mixed_pixels_match_the_spec(p in any::<[u8; 4]>(), q in any::<[u8; 4]>(), t in any::<u8>()) {
            prop_assert_eq!(mixed(p, q, t), spec_mix(p, q, t));
        }

        #[test]
        fn transparent_results_have_no_color(
            d in any::<[u8; 4]>(),
            s in any::<[u8; 4]>(),
            clip in any::<u8>(),
            t in any::<u8>(),
            mode in prop::sample::select(BlendMode::ALL),
        ) {
            // Spec 5: a result with alpha 0 is (0, 0, 0, 0). Drawing keeps a clean
            // destination clean, and a mix never leaves color behind.
            let d = if d[3] == 0 { [0; 4] } else { d };
            for out in [clipped(d, s, clip, t, mode), mixed(d, s, t)] {
                prop_assert!(out[3] > 0 || out == [0; 4], "{:?}", out);
            }
        }

        #[test]
        fn mixing_ends_at_the_backdrop_and_at_the_group(
            p in any::<[u8; 4]>(),
            q in any::<[u8; 4]>(),
        ) {
            let p = if p[3] == 0 { [0; 4] } else { p };
            let q = if q[3] == 0 { [0; 4] } else { q };
            prop_assert_eq!(mixed(p, q, 0), p);
            prop_assert_eq!(mixed(p, q, 255), q);
            prop_assert_eq!(mixed(p, p, 77), p);
        }

        #[test]
        fn mixing_equal_alphas_is_the_channel_mix(
            p in any::<[u8; 4]>(),
            q in any::<[u8; 3]>(),
            t in any::<u8>(),
        ) {
            // With the same alpha the weights cancel, which gives the mix of step 6.
            prop_assume!(p[3] > 0);
            let q = [q[0], q[1], q[2], p[3]];
            let t32 = u32::from(t);
            let channel = |c: usize| {
                (((255 - t32) * u32::from(p[c]) + t32 * u32::from(q[c]) + 127) / 255) as u8
            };
            prop_assert_eq!(mixed(p, q, t), [channel(0), channel(1), channel(2), p[3]]);
        }
    }

    #[test]
    fn mixing_over_a_transparent_backdrop_keeps_the_color() {
        assert_eq!(mixed([0; 4], [255, 0, 0, 255], 128), [255, 0, 0, 128]);
        // w = 100 * 1 rounds to alpha 0, so no color is left.
        assert_eq!(mixed([0; 4], [200, 10, 30, 1], 100), [0; 4]);
        // w = 128 is the smallest weight with alpha 1.
        assert_eq!(mixed([0; 4], [200, 10, 30, 1], 128), [200, 10, 30, 1]);
        // An opaque backdrop: (127 * 100 + 128 * 200) / 255 = 150.2
        assert_eq!(
            mixed([100, 0, 0, 255], [200, 0, 0, 255], 128),
            [150, 0, 0, 255]
        );
    }

    /// FNV-1a over clipped pixels of every mode and over mixed pixels, on native and
    /// `wasm32`. It pins the bytes of spec/octo.md 5.4, steps 4 and 5.
    #[test]
    fn clip_and_mix_checksum() {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut add = |out: [u8; 4]| {
            for byte in out {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        for &mode in BlendMode::ALL {
            for (da, sa, clip, op) in [
                (255, 255, 128, 255),
                (128, 200, 77, 255),
                (60, 255, 200, 128),
            ] {
                for d in (0..=u8::MAX).step_by(3) {
                    for s in (0..=u8::MAX).step_by(5) {
                        add(clipped(
                            [d, s, d ^ s, da],
                            [s, d, 255 - s, sa],
                            clip,
                            op,
                            mode,
                        ));
                    }
                }
            }
        }
        for (pa, qa, t) in [(255, 255, 128), (0, 255, 128), (90, 200, 254), (200, 30, 1)] {
            for p in (0..=u8::MAX).step_by(3) {
                for q in (0..=u8::MAX).step_by(5) {
                    add(mixed([p, q, p ^ q, pa], [q, p, 255 - q, qa], t));
                }
            }
        }
        assert_eq!(hash, 0xda3e_710a_6edc_b00c);
    }
}
