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
//! A fully transparent result is stored as `[0, 0, 0, 0]`.

use crate::document::{Content, LayerId, Model};
use crate::{BufferError, Rect, RgbaBuffer};

/// Returns `a * b / 255` rounded to the nearest integer. The result never ties, because 255
/// is odd.
pub(crate) fn mul255(a: u8, b: u8) -> u8 {
    // At most (255 * 255 + 127) / 255 = 255, so the cast never truncates.
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}

/// Blends one source pixel over one destination pixel.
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

/// Composites `frame` inside `rect`, which the caller has checked against the canvas, and
/// returns the RGBA bytes of the rectangle.
///
/// Returns [`BufferError::TooLarge`] if a buffer of the rectangle does not fit in memory.
pub(crate) fn composite(model: &Model, frame: usize, rect: Rect) -> Result<Vec<u8>, BufferError> {
    let mut out = zeroed(rect)?;
    draw_list(model, &model.roots, frame, rect, &mut out)?;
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

/// Allocates an empty buffer for `rect` with room for all its bytes.
fn with_capacity(rect: Rect) -> Result<Vec<u8>, BufferError> {
    let mut out = Vec::new();
    out.try_reserve_exact(rect_len(rect)?)
        .map_err(|_| BufferError::TooLarge {
            width: rect.width,
            height: rect.height,
        })?;
    Ok(out)
}

/// Allocates a transparent buffer for `rect`.
fn zeroed(rect: Rect) -> Result<Vec<u8>, BufferError> {
    let len = rect_len(rect)?;
    let mut out = with_capacity(rect)?;
    out.resize(len, 0);
    Ok(out)
}

/// Draws the visible layers of `list`, bottom to top, over `dst`.
fn draw_list(
    model: &Model,
    list: &[LayerId],
    frame: usize,
    rect: Rect,
    dst: &mut [u8],
) -> Result<(), BufferError> {
    for id in list {
        let Some(layer) = model.layers.get(id) else {
            continue;
        };
        let opacity = layer.props.opacity;
        if !layer.props.visible || opacity == 0 {
            continue;
        }
        match &layer.content {
            Content::Group if opacity == 255 => {
                draw_list(model, &layer.children, frame, rect, dst)?;
            }
            Content::Group => {
                let mut isolated = zeroed(rect)?;
                draw_list(model, &layer.children, frame, rect, &mut isolated)?;
                blend(dst, &isolated, opacity);
            }
            Content::Pixel(cels) => {
                let Some(cel) = cels.get(frame) else {
                    continue;
                };
                if layer.children.is_empty() {
                    blend_cel(dst, cel, rect, opacity);
                } else {
                    // Children are clipped to the alpha of this layer and drawn over it, then
                    // the result is blended with the layer opacity, as Studio does.
                    let mut base = crop(cel, rect)?;
                    let mut children = zeroed(rect)?;
                    draw_list(model, &layer.children, frame, rect, &mut children)?;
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

/// Returns the bytes of `rect` inside `cel`.
fn crop(cel: &RgbaBuffer, rect: Rect) -> Result<Vec<u8>, BufferError> {
    let mut out = with_capacity(rect)?;
    for row in cel_rows(cel, rect) {
        out.extend_from_slice(row);
    }
    Ok(out)
}

/// Blends the pixels of `cel` inside `rect` over `dst`, which holds the bytes of `rect`.
fn blend_cel(dst: &mut [u8], cel: &RgbaBuffer, rect: Rect, opacity: u8) {
    let row_len = rect.width as usize * 4;
    for (d, s) in dst.chunks_exact_mut(row_len).zip(cel_rows(cel, rect)) {
        blend(d, s, opacity);
    }
}

/// Iterates over the rows of `rect` inside `cel`. Rows outside the cel are skipped.
fn cel_rows(cel: &RgbaBuffer, rect: Rect) -> impl Iterator<Item = &[u8]> {
    let stride = cel.width() as usize * 4;
    let start = rect.x as usize * 4;
    let len = rect.width as usize * 4;
    let bytes = cel.as_bytes();
    (rect.y..rect.y.saturating_add(rect.height)).filter_map(move |y| {
        let offset = y as usize * stride + start;
        bytes.get(offset..offset + len)
    })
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
