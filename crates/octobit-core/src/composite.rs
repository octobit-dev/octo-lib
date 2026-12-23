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

use crate::document::{Content, LayerId, Model};
use crate::image::{Area, for_overlap};
use crate::{BufferError, Image, Palette, Rect};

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

/// Blends one source pixel over one destination pixel.
#[inline(always)]
fn over_pixel(d: &mut [u8; 4], s: &[u8; 4], opacity: u8) {
    let sa = mul255(s[3], opacity);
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

/// Blends `src` over `dst` pixel by pixel. Both hold RGBA bytes of the same length.
pub(crate) fn blend(dst: &mut [u8], src: &[u8], opacity: u8) {
    if opacity == 0 {
        return;
    }
    let (dst, _) = dst.as_chunks_mut::<4>();
    let (src, _) = src.as_chunks::<4>();
    for (d, s) in dst.iter_mut().zip(src) {
        over_pixel(d, s, opacity);
    }
}

/// Blends `image`, placed at `at`, over `dst`, RGBA bytes that cover `area`. Pixels outside
/// `area` are left out.
pub(crate) fn draw(dst: &mut [u8], area: Area, image: &Image, at: Area, opacity: u8, lut: &Lut) {
    if opacity == 0 {
        return;
    }
    match image {
        Image::Rgba(_) => for_overlap(dst, area, 4, image.bytes(), at, 4, |d, s| {
            blend(d, s, opacity);
        }),
        Image::Indexed(_) => for_overlap(dst, area, 4, image.bytes(), at, 1, |d, s| {
            for (d, &i) in d.as_chunks_mut::<4>().0.iter_mut().zip(s) {
                over_pixel(d, &lut[usize::from(i)], opacity);
            }
        }),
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
    target.draw_list(&model.roots, &mut out)?;
    Ok(out)
}

/// Returns the byte length of `rect`, or an error if it does not fit in `usize`.
fn rect_len(rect: Rect) -> Result<usize, BufferError> {
    (rect.width as usize)
        .checked_mul(rect.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(BufferError::TooLarge {
            width: rect.width,
            height: rect.height,
        })
}

/// Allocates a transparent buffer for `rect`.
fn zeroed(rect: Rect) -> Result<Vec<u8>, BufferError> {
    let len = rect_len(rect)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|_| BufferError::TooLarge {
            width: rect.width,
            height: rect.height,
        })?;
    out.resize(len, 0);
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
    /// Draws the visible layers of `list`, bottom to top, over `dst`.
    fn draw_list(&self, list: &[LayerId], dst: &mut [u8]) -> Result<(), BufferError> {
        for id in list {
            let Some(layer) = self.model.layers.get(id) else {
                continue;
            };
            let opacity = layer.props.opacity;
            if !layer.props.visible || opacity == 0 {
                continue;
            }
            match &layer.content {
                Content::Group if opacity == 255 => {
                    self.draw_list(&layer.children, dst)?;
                }
                Content::Group => {
                    let mut isolated = zeroed(self.rect)?;
                    self.draw_list(&layer.children, &mut isolated)?;
                    blend(dst, &isolated, opacity);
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
                        draw(dst, self.area, image, at, opacity, self.lut);
                    } else {
                        // Children are clipped to the alpha of this layer and drawn over it,
                        // then the result is blended with the opacity, as Studio does.
                        let mut base = zeroed(self.rect)?;
                        copy(&mut base, self.area, image, at, self.lut);
                        let mut children = zeroed(self.rect)?;
                        self.draw_list(&layer.children, &mut children)?;
                        let (base_pixels, _) = base.as_chunks_mut::<4>();
                        let (child_pixels, _) = children.as_chunks_mut::<4>();
                        for (b, c) in base_pixels.iter_mut().zip(child_pixels) {
                            c[3] = mul255(c[3], b[3]);
                            over_pixel(b, c, 255);
                        }
                        blend(dst, &base, opacity);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over(dst: [u8; 4], src: [u8; 4], opacity: u8) -> [u8; 4] {
        let mut d = dst;
        over_pixel(&mut d, &src, opacity);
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
}
