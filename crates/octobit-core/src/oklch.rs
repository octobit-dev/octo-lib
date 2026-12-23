use crate::color::{LAB_TO_LMS, LMS_TO_LINEAR, Oklab, Rgba8};
use crate::trig;

/// Chroma below which a color counts as gray. Grays converted from 8-bit sRGB stay under 3e-7
/// from rounding, while the least saturated other 8-bit colors are above 1e-3.
const ACHROMATIC: f64 = 1e-5;

/// How far a linear channel may lie outside 0 to 1 and still count as inside the sRGB gamut.
/// 8-bit colors converted to OKLCH land up to 1.8e-6 outside from rounding, and they must
/// count as inside.
const GAMUT_TOLERANCE: f64 = 1e-5;

/// Upper end of the chroma search in [`Oklch::map_to_srgb_gamut`]. No sRGB color has more
/// chroma than about 0.323.
const MAX_CHROMA: f32 = 0.5;

/// Upper limit on bisection steps for one crossing. The bisection stops once no `f32` lies
/// between its ends, after about 25 steps.
const BISECTION_STEPS: u32 = 64;

/// How many `f32` steps the gamut mapping goes down from a crossing when rounding to `f32`
/// puts it just outside.
const ROUNDING_STEPS: u32 = 8;

/// A color in OKLCH: OKLab in polar form, with lightness, chroma and hue.
///
/// Changing `h` turns a color around the gray axis while lightness and chroma stay put,
/// which makes hue shifts simple. `l` is the OKLab lightness from 0 (black) to 1
/// (white). `c` is the distance from gray, 0 for grays and up to about 0.32 inside sRGB. `h`
/// is the hue angle in degrees, where 0 points along OKLab `+a` and 90 along `+b`.
///
/// Grays have no hue. Conversions into OKLCH treat a chroma under 1e-5 as gray and return
/// chroma 0 and hue 0.
///
/// ```
/// use octobit_core::{Oklch, Rgba8};
///
/// let red = Rgba8::opaque(255, 0, 0).to_oklch();
/// assert!((red.h - 29.23).abs() < 0.01);
///
/// // Turn red 120 degrees towards green. That is outside sRGB, so bring it back inside.
/// let turned = Oklch { h: red.h + 120.0, ..red };
/// assert!(!turned.is_in_srgb_gamut());
/// let mapped = turned.map_to_srgb_gamut();
/// assert_eq!(Rgba8::from_oklch(mapped, 255), Rgba8::opaque(0, 164, 71));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Oklch {
    /// Lightness, the same as OKLab `l`.
    pub l: f32,
    /// Chroma: the distance from the gray axis.
    pub c: f32,
    /// Hue angle in degrees. Conversions into OKLCH return 0 to 360, 360 excluded. Methods
    /// accept any angle, and [`Oklch::map_to_srgb_gamut`] keeps it as given, unwrapped.
    pub h: f32,
}

impl Oklch {
    /// Converts the color to OKLab. Any hue works, so 400 is the same as 40 and -90 the same
    /// as 270. A hue that is not finite gives NaN in `a` and `b`.
    pub fn to_oklab(self) -> Oklab {
        let (sin, cos) = trig::sin_cos_deg(f64::from(self.h));
        let c = f64::from(self.c);
        Oklab {
            l: self.l,
            a: (c * cos) as f32,
            b: (c * sin) as f32,
        }
    }

    /// Whether the color is inside the sRGB gamut: every linear RGB channel lies in 0 to 1,
    /// give or take 1e-5.
    ///
    /// The channels are computed in `f64` from the fields as they are, so the answer is the
    /// same on every target. The tolerance keeps every 8-bit color inside after conversion
    /// to OKLCH, and is far below one 8-bit step, so [`Rgba8::from_oklch`] loses nothing
    /// visible to clipping on a color that is inside. NaN or infinite fields give `false`.
    ///
    /// ```
    /// use octobit_core::{Oklch, Rgba8};
    ///
    /// assert!(Rgba8::opaque(0, 0, 255).to_oklch().is_in_srgb_gamut());
    /// assert!(!Oklch { l: 0.7, c: 0.3, h: 200.0 }.is_in_srgb_gamut());
    /// ```
    pub fn is_in_srgb_gamut(self) -> bool {
        Ray::new(self.l, self.h).is_inside(f64::from(self.c))
    }

    /// Brings the color inside the sRGB gamut by lowering its chroma, keeping lightness and
    /// hue.
    ///
    /// Lightness is first clamped to 0 to 1. At 0 and 1 the chroma becomes 0, since only
    /// black and white are left there. A NaN lightness or chroma, or a negative chroma,
    /// counts as 0, and a hue that is not finite as 0 degrees. Any other hue is kept exactly
    /// as given: it is not wrapped to 0 to 360, and it stays when the chroma drops to 0.
    ///
    /// For a lightness strictly between 0 and 1, the result has the largest chroma that is
    /// at most the given one, at most 0.5, and inside by [`Oklch::is_in_srgb_gamut`]. A color
    /// that is inside comes back as it is, and more chroma in never gives less chroma out.
    /// A lightness of 0 or 1 or beyond always gives black or white, even where the tolerance
    /// of [`Oklch::is_in_srgb_gamut`] counts a tiny chroma or a lightness just outside 0 to 1
    /// as inside.
    ///
    /// Along a line of fixed lightness and hue a channel can leave 0 to 1 and come back, so
    /// the colors inside need not form one range of chroma. The search therefore splits the
    /// chroma range where each channel turns, finds where each channel leaves 0 to 1 on
    /// every piece, and keeps the highest of these points that is inside.
    ///
    /// Clipping each channel instead, as [`Rgba8::from_oklch`] does, would bend the hue, by
    /// more than 10 degrees for a light, saturated blue.
    pub fn map_to_srgb_gamut(self) -> Oklch {
        let l = if self.l.is_nan() {
            0.0
        } else {
            self.l.clamp(0.0, 1.0)
        };
        // Black and white are the only colors at the ends of the lightness range.
        let c = if self.c > 0.0 && l > 0.0 && l < 1.0 {
            self.c.min(MAX_CHROMA)
        } else {
            0.0
        };
        let h = if self.h.is_finite() { self.h } else { 0.0 };
        let ray = Ray::new(l, h);
        let c = ray.max_inside_chroma(c);
        Oklch { l, c, h }
    }
}

/// The colors at one lightness and hue, as a function of chroma. In OKLab the cone responses
/// before cubing are `l + c * k[i]`, so every linear channel is a cubic polynomial in c.
struct Ray {
    l: f64,
    k: [f64; 3],
}

impl Ray {
    fn new(l: f32, h: f32) -> Ray {
        let (sin, cos) = trig::sin_cos_deg(f64::from(h));
        Ray {
            l: f64::from(l),
            k: LAB_TO_LMS.map(|[ka, kb]| ka * cos + kb * sin),
        }
    }

    /// The linear channel with matrix row `w` at chroma `c`.
    fn channel(&self, w: &[f64; 3], c: f64) -> f64 {
        let cube = |k: f64| {
            let x = self.l + c * k;
            x * x * x
        };
        w[0] * cube(self.k[0]) + w[1] * cube(self.k[1]) + w[2] * cube(self.k[2])
    }

    /// Whether every channel at chroma `c` lies in 0 to 1, within [`GAMUT_TOLERANCE`].
    fn is_inside(&self, c: f64) -> bool {
        LMS_TO_LINEAR
            .iter()
            .all(|w| channel_fits(self.channel(w, c)))
    }

    /// The largest `f32` chroma from 0 to `c` that is inside. `c` is at least 0 and the
    /// lightness is in 0 to 1, where gray is always inside.
    fn max_inside_chroma(&self, c: f32) -> f32 {
        if self.is_inside(f64::from(c)) {
            return c;
        }
        // The highest point inside is a point where some channel leaves 0 to 1 as the
        // chroma grows, or 0.
        let mut best = 0.0_f32;
        for w in &LMS_TO_LINEAR {
            let ends = self.turning_points(w, f64::from(c));
            for piece in ends.windows(2) {
                let (a, b) = (piece[0], piece[1]);
                if b <= a || b <= f64::from(best) {
                    continue;
                }
                let Some(exit) = self.exit(w, a, b) else {
                    continue;
                };
                if let Some(x) = self.inside_at_or_below(exit) {
                    best = best.max(x);
                }
            }
        }
        best
    }

    /// Splits 0 to `end` at the chroma values where the channel with row `w` turns, the
    /// roots of its derivative. Returns `[0, t1, t2, end]` with `t1 <= t2`; a missing root is
    /// 0, which makes an empty piece.
    fn turning_points(&self, w: &[f64; 3], end: f64) -> [f64; 4] {
        // d/dc sum(w * (l + c k)^3) = 3 (s3 c^2 + 2 l s2 c + l^2 s1) with s_n = sum(w k^n).
        let [k0, k1, k2] = self.k;
        let s1 = w[0] * k0 + w[1] * k1 + w[2] * k2;
        let s2 = w[0] * k0 * k0 + w[1] * k1 * k1 + w[2] * k2 * k2;
        let s3 = w[0] * k0 * k0 * k0 + w[1] * k1 * k1 * k1 + w[2] * k2 * k2 * k2;
        let (qa, qb, qc) = (s3, 2.0 * self.l * s2, self.l * self.l * s1);
        let mut roots = [0.0, 0.0];
        if qa == 0.0 {
            if qb != 0.0 {
                roots[0] = -qc / qb;
            }
        } else {
            let disc = qb * qb - 4.0 * qa * qc;
            if disc >= 0.0 {
                // The form without cancellation: q has the sign of b.
                let q = -0.5 * (qb + disc.sqrt().copysign(qb));
                roots[0] = q / qa;
                if q != 0.0 {
                    roots[1] = qc / q;
                }
            }
        }
        let [mut t1, mut t2] = roots.map(|r| if r > 0.0 && r < end { r } else { 0.0 });
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        [0.0, t1, t2, end]
    }

    /// On a piece from `a` to `b` where the channel with row `w` is monotone, returns the
    /// last chroma where it fits in 0 to 1 before leaving, if it leaves.
    fn exit(&self, w: &[f64; 3], a: f64, b: f64) -> Option<f64> {
        let (va, vb) = (self.channel(w, a), self.channel(w, b));
        // A growing channel leaves at the top, a falling one at the bottom.
        let fits: fn(f64) -> bool = if vb > va {
            |v| v <= 1.0 + GAMUT_TOLERANCE
        } else {
            |v| v >= -GAMUT_TOLERANCE
        };
        if !fits(va) || fits(vb) {
            return None;
        }
        let (mut lo, mut hi) = (a, b);
        for _ in 0..BISECTION_STEPS {
            // The result is rounded down to `f32`, so it is settled once no `f32` lies above
            // `lo` and below `hi`.
            if f64::from(f32_at_or_below(hi)) <= lo {
                break;
            }
            let mid = (lo + hi) * 0.5;
            if mid <= lo || mid >= hi {
                break;
            }
            if fits(self.channel(w, mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some(lo)
    }

    /// The largest `f32` at or just below `c` that is inside, if one of the first few is.
    fn inside_at_or_below(&self, c: f64) -> Option<f32> {
        let mut x = f32_at_or_below(c);
        for _ in 0..ROUNDING_STEPS {
            if x < 0.0 {
                return None;
            }
            if self.is_inside(f64::from(x)) {
                return Some(x);
            }
            x = x.next_down();
        }
        None
    }
}

/// The largest `f32` at or below `c`.
fn f32_at_or_below(c: f64) -> f32 {
    let x = c as f32;
    if f64::from(x) > c { x.next_down() } else { x }
}

/// Whether one linear channel lies in 0 to 1, within [`GAMUT_TOLERANCE`].
fn channel_fits(v: f64) -> bool {
    (-GAMUT_TOLERANCE..=1.0 + GAMUT_TOLERANCE).contains(&v)
}

impl Oklab {
    /// Converts the color to OKLCH. A color with chroma under 1e-5 counts as gray and gets
    /// chroma 0 and hue 0. Otherwise the hue is in 0 to 360, 360 excluded.
    pub fn to_oklch(self) -> Oklch {
        let (a, b) = (f64::from(self.a), f64::from(self.b));
        // Squares of `f32` values are exact in `f64`, so this needs no `hypot`.
        let c = (a * a + b * b).sqrt();
        if c < ACHROMATIC {
            return Oklch {
                l: self.l,
                c: 0.0,
                h: 0.0,
            };
        }
        let mut h = trig::atan2_deg(b, a);
        if h < 0.0 {
            h += 360.0;
        }
        let h = h as f32;
        Oklch {
            l: self.l,
            c: c as f32,
            // A hue just under 360 can round up to it in `f32`.
            h: if h >= 360.0 { 0.0 } else { h },
        }
    }
}

impl Rgba8 {
    /// Converts the red, green and blue channels to OKLCH. Alpha is left out.
    pub fn to_oklch(self) -> Oklch {
        self.to_oklab().to_oklch()
    }

    /// Creates a color from OKLCH and an alpha value. Colors outside the sRGB gamut are
    /// clipped channel by channel, which can shift their hue; call
    /// [`Oklch::map_to_srgb_gamut`] first to keep it.
    pub fn from_oklch(color: Oklch, alpha: u8) -> Self {
        Self::from_oklab(color.to_oklab(), alpha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A fixed xorshift sequence of colors, with alpha, for sampled tests.
    fn sampled_colors(count: usize) -> impl Iterator<Item = Rgba8> {
        let mut state = 0x9e37_79b9_u32;
        (0..count).map(move |_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let [r, g, b, a] = state.to_le_bytes();
            Rgba8::new(r, g, b, a)
        })
    }

    fn lch(l: f32, c: f32, h: f32) -> Oklch {
        Oklch { l, c, h }
    }

    /// Hue difference in degrees, the short way around the circle.
    fn hue_distance(a: f64, b: f64) -> f64 {
        let d = (a - b).rem_euclid(360.0);
        d.min(360.0 - d)
    }

    #[test]
    fn converts_reference_colors_to_oklch() {
        // OKLCH values of the CSS Color 4 reference conversions.
        let cases = [
            (Rgba8::opaque(255, 0, 0), (0.627955, 0.257683, 29.2339)),
            (Rgba8::opaque(0, 255, 0), (0.866440, 0.294827, 142.4953)),
            (Rgba8::opaque(0, 0, 255), (0.452014, 0.313214, 264.052)),
            (Rgba8::opaque(255, 255, 0), (0.967983, 0.211006, 109.7692)),
        ];
        for (color, (l, c, h)) in cases {
            let lch = color.to_oklch();
            assert!((lch.l - l).abs() < 1e-4, "{color:?}: {lch:?}");
            assert!((lch.c - c).abs() < 1e-4, "{color:?}: {lch:?}");
            assert!((lch.h - h).abs() < 1e-2, "{color:?}: {lch:?}");
        }
    }

    #[test]
    fn grays_have_zero_chroma_and_hue() {
        for v in 0..=255 {
            let gray = Rgba8::new(v, v, v, 9);
            let lch = gray.to_oklch();
            assert_eq!((lch.c, lch.h), (0.0, 0.0), "{gray:?}");
            assert_eq!(lch.l, gray.to_oklab().l);
            assert_eq!(Rgba8::from_oklch(lch, 9), gray);
        }
        let tiny = Oklab {
            l: 0.5,
            a: 7e-6,
            b: -7e-6,
        };
        assert_eq!(
            tiny.to_oklch(),
            Oklch {
                l: 0.5,
                c: 0.0,
                h: 0.0
            }
        );
    }

    #[test]
    fn every_value_of_each_channel_survives_a_round_trip() {
        for v in 0..=255 {
            for color in [
                Rgba8::new(v, 0, 0, 255),
                Rgba8::new(0, v, 0, 255),
                Rgba8::new(0, 0, v, 255),
                Rgba8::new(v, 255, 255, 0),
                Rgba8::new(255, v, 255, 1),
                Rgba8::new(255, 255, v, 2),
                Rgba8::new(v, 255 - v, 128, v),
            ] {
                assert_eq!(Rgba8::from_oklch(color.to_oklch(), color.a), color);
            }
        }
    }

    #[test]
    fn sampled_colors_survive_a_round_trip() {
        for r in (0..=255).step_by(5) {
            for g in (0..=255).step_by(5) {
                for b in (0..=255).step_by(5) {
                    let color = Rgba8::new(r, g, b, 7);
                    assert_eq!(Rgba8::from_oklch(color.to_oklch(), 7), color);
                }
            }
        }
        for color in sampled_colors(100_000) {
            assert_eq!(Rgba8::from_oklch(color.to_oklch(), color.a), color);
        }
    }

    #[test]
    fn oklab_survives_a_round_trip_within_1e_7() {
        for color in sampled_colors(100_000) {
            let lab = color.to_oklab();
            let back = lab.to_oklch().to_oklab();
            assert_eq!(back.l, lab.l);
            assert!((back.a - lab.a).abs() < 1e-7, "{lab:?} {back:?}");
            assert!((back.b - lab.b).abs() < 1e-7, "{lab:?} {back:?}");
        }
    }

    #[test]
    fn hue_is_within_one_ulp_of_f64() {
        for color in sampled_colors(100_000) {
            let lab = color.to_oklab();
            let (a, b) = (f64::from(lab.a), f64::from(lab.b));
            if (a * a + b * b).sqrt() < ACHROMATIC {
                continue;
            }
            let expected = b.atan2(a).to_degrees().rem_euclid(360.0) as f32;
            let actual = lab.to_oklch().h;
            assert!(
                actual.to_bits().abs_diff(expected.to_bits()) <= 1,
                "{color:?}: {actual} vs {expected}"
            );
        }
    }

    #[test]
    fn hue_follows_the_angle_continuously() {
        // Walk around the gray axis in steps of 0.01 degrees at several lightness and
        // chroma values. The hue must track the angle and only ever grow.
        for (l, c) in [(0.2, 1e-4), (0.5, 0.01), (0.7, 0.1), (0.9, 0.4)] {
            let mut previous = None;
            for i in 0..36_000 {
                let angle = f64::from(i) / 100.0 + 0.005;
                let lab = Oklab {
                    l,
                    a: (c * angle.to_radians().cos()) as f32,
                    b: (c * angle.to_radians().sin()) as f32,
                };
                let h = f64::from(lab.to_oklch().h);
                assert!((0.0..360.0).contains(&h));
                assert!(hue_distance(h, angle) < 1e-4, "{l} {c} {angle}: {h}");
                if let Some(p) = previous {
                    assert!(h > p && h - p < 0.02, "{l} {c} {angle}: {p} -> {h}");
                }
                previous = Some(h);
            }
        }
    }

    #[test]
    fn any_hue_angle_works() {
        let at = |h| Oklch { l: 0.6, c: 0.1, h }.to_oklab();
        assert_eq!(at(360.0), at(0.0));
        assert_eq!(at(-90.0), at(270.0));
        assert_eq!(at(400.0), at(40.0));
        assert_eq!(at(-320.0), at(40.0));
        assert_eq!(at(90.0).a, 0.0);
        assert_eq!(at(90.0).b, 0.1);
        assert!(at(f32::NAN).a.is_nan());
        assert!(at(f32::INFINITY).b.is_nan());
    }

    #[test]
    fn hue_just_under_a_full_turn_becomes_zero() {
        let lab = Oklab {
            l: 0.5,
            a: 0.3,
            b: -1e-12,
        };
        assert_eq!(lab.to_oklch().h, 0.0);
    }

    #[test]
    fn non_finite_oklab_gives_nan_without_panicking() {
        for (a, b) in [
            (f32::NAN, 0.1),
            (0.1, f32::NAN),
            (f32::INFINITY, f32::INFINITY),
        ] {
            let lch = Oklab { l: 0.5, a, b }.to_oklch();
            assert!(lch.h.is_nan(), "{lch:?}");
        }
    }

    #[test]
    fn every_sampled_srgb_color_is_inside_the_gamut() {
        for r in (0..=255).step_by(3) {
            for g in (0..=255).step_by(3) {
                for b in (0..=255).step_by(3) {
                    let lch = Rgba8::opaque(r, g, b).to_oklch();
                    assert!(lch.is_in_srgb_gamut(), "{r} {g} {b}");
                    assert_eq!(lch.map_to_srgb_gamut(), lch);
                }
            }
        }
    }

    /// Checks the gamut mapping of one color.
    fn check_gamut_mapping(color: Oklch) {
        let mapped = color.map_to_srgb_gamut();
        assert!(mapped.is_in_srgb_gamut(), "{color:?} -> {mapped:?}");
        assert_eq!(mapped.l, color.l.clamp(0.0, 1.0), "{color:?}");
        assert_eq!(mapped.h, color.h, "{color:?}");
        assert!(mapped.c <= color.c.max(0.0), "{color:?} -> {mapped:?}");
        if mapped.c < color.c && mapped.l > 0.0 && mapped.l < 1.0 {
            // The chroma is where the color leaves the gamut.
            let more = Oklch {
                c: mapped.c + 1e-6,
                ..mapped
            };
            assert!(!more.is_in_srgb_gamut(), "{color:?} -> {mapped:?}");
        }
        // Going back through OKLab keeps lightness and hue.
        let back = mapped.to_oklab().to_oklch();
        assert_eq!(back.l, mapped.l);
        if mapped.c > 1e-3 {
            let distance = hue_distance(f64::from(back.h), f64::from(mapped.h));
            assert!(distance < 1e-3, "{color:?}: {back:?}");
        }
    }

    #[test]
    fn gamut_mapping_keeps_lightness_and_hue() {
        for l in 0..=50 {
            for c in 0..=25 {
                for h in 0..72 {
                    check_gamut_mapping(Oklch {
                        l: l as f32 / 50.0,
                        c: c as f32 / 50.0,
                        h: h as f32 * 5.0,
                    });
                }
            }
        }
    }

    #[test]
    fn gamut_mapping_handles_extreme_input() {
        let cases = [
            (lch(1.5, 0.2, 90.0), lch(1.0, 0.0, 90.0)),
            (lch(1.0, 0.2, 90.0), lch(1.0, 0.0, 90.0)),
            (lch(0.0, 0.2, 90.0), lch(0.0, 0.0, 90.0)),
            (lch(-0.5, 0.2, 90.0), lch(0.0, 0.0, 90.0)),
            (lch(f32::NAN, 0.2, 90.0), lch(0.0, 0.0, 90.0)),
            (lch(0.5, -0.2, 90.0), lch(0.5, 0.0, 90.0)),
            (lch(0.5, f32::NAN, 90.0), lch(0.5, 0.0, 90.0)),
            (lch(0.5, 0.0, f32::NAN), lch(0.5, 0.0, 0.0)),
            (lch(0.5, 0.1, f32::NEG_INFINITY), lch(0.5, 0.1, 0.0)),
            // The hue is kept as given, also when the chroma drops to 0.
            (lch(0.5, 0.0, -1234.5), lch(0.5, 0.0, -1234.5)),
            (lch(1.0, 0.3, 725.0), lch(1.0, 0.0, 725.0)),
        ];
        for (color, expected) in cases {
            assert_eq!(color.map_to_srgb_gamut(), expected, "{color:?}");
        }
        for color in [
            lch(0.5, f32::INFINITY, 200.0),
            lch(0.5, f32::MAX, -1e30),
            lch(0.5, 1e-30, 1e30),
            lch(1.0, 1.0, f32::INFINITY),
            lch(0.0, 1.0, 0.0),
            lch(f32::MIN_POSITIVE, 0.5, 30.0),
            lch(1.0 - f32::EPSILON, 0.5, 30.0),
        ] {
            let mapped = color.map_to_srgb_gamut();
            assert!(mapped.is_in_srgb_gamut(), "{color:?} -> {mapped:?}");
            assert!(mapped.c < MAX_CHROMA, "{color:?} -> {mapped:?}");
        }
    }

    #[test]
    fn inside_test_rejects_non_finite_fields() {
        assert!(lch(0.5, 0.0, 0.0).is_in_srgb_gamut());
        assert!(lch(0.0, 0.0, 0.0).is_in_srgb_gamut());
        assert!(lch(1.0, 0.0, 0.0).is_in_srgb_gamut());
        assert!(!lch(f32::NAN, 0.0, 0.0).is_in_srgb_gamut());
        assert!(!lch(0.5, f32::NAN, 0.0).is_in_srgb_gamut());
        assert!(!lch(0.5, 0.1, f32::INFINITY).is_in_srgb_gamut());
        assert!(!lch(0.5, f32::INFINITY, 0.0).is_in_srgb_gamut());
        assert!(!lch(1.1, 0.0, 0.0).is_in_srgb_gamut());
        assert!(!lch(-0.1, 0.0, 0.0).is_in_srgb_gamut());
    }

    #[test]
    fn pure_blue_keeps_its_chroma() {
        // Along the hue of pure blue the red channel dips below 0 well before the chroma
        // of blue itself, then comes back.
        let blue = Rgba8::opaque(0, 0, 255).to_oklch();
        assert!(blue.is_in_srgb_gamut());
        for c in [0.32, 0.35, 0.4, 0.5] {
            let mapped = Oklch { c, ..blue }.map_to_srgb_gamut();
            assert!(mapped.c >= 0.31, "{c}: {mapped:?}");
            let rgb = Rgba8::from_oklch(mapped, 255);
            assert!(rgb.r <= 2 && rgb.g <= 2 && rgb.b >= 253, "{c}: {rgb:?}");
        }
        let mapped = lch(0.45, 0.5, 264.1).map_to_srgb_gamut();
        assert!(mapped.c > 0.3116, "{mapped:?}");
    }

    #[test]
    fn gamut_mapping_skips_gaps_below_the_input_chroma() {
        // Inside up to 0.2586, outside up to about 0.292, inside again up to 0.2981.
        let at = |c| lch(0.4305, c, 264.12).map_to_srgb_gamut().c;
        assert_eq!(at(0.25), 0.25);
        assert!((at(0.27) - 0.2586).abs() < 1e-4, "{}", at(0.27));
        assert_eq!(at(0.295), 0.295);
        assert!((at(0.35) - 0.2981).abs() < 1e-4, "{}", at(0.35));
        // A dark blue is inside up to 0.1062 and never comes back.
        let dark = |c| lch(0.153, c, 264.0).map_to_srgb_gamut().c;
        assert_eq!(dark(0.106), 0.106);
        assert_eq!(dark(0.2), dark(0.1413));
        assert!((dark(0.2) - 0.1062).abs() < 1e-4, "{}", dark(0.2));
    }

    #[test]
    fn gamut_mapping_grows_with_chroma_along_lines_with_gaps() {
        for (l, h) in [
            (0.4305, 264.12),
            (0.153, 264.0),
            (0.452, 264.05),
            (0.8, 264.0),
        ] {
            let mut previous = 0.0;
            for i in 0..=5000 {
                let c = i as f32 * 1e-4;
                let mapped = lch(l, c, h).map_to_srgb_gamut();
                assert!(
                    mapped.c >= previous,
                    "{l} {h} {c}: {previous} -> {mapped:?}"
                );
                previous = mapped.c;
            }
        }
    }

    #[test]
    fn gamut_mapping_matches_dense_sampling() {
        // For each lightness and hue, sample the chroma every 1e-4 and compare the mapping
        // with the largest sample inside at or below the input chroma.
        let inputs = [
            0.02, 0.05, 0.1, 0.15, 0.2, 0.25, 0.28, 0.3, 0.32, 0.35, 0.4, 0.5,
        ];
        for li in 1..25 {
            let l = li as f32 / 25.0;
            for hi in 0..48 {
                let h = hi as f32 * 7.5;
                let ray = Ray::new(l, h);
                let samples: Vec<f32> = (0..=5000)
                    .map(|i| i as f32 * 1e-4)
                    .filter(|&c| ray.is_inside(f64::from(c)))
                    .collect();
                for c in inputs {
                    let mapped = lch(l, c, h).map_to_srgb_gamut();
                    let best = samples
                        .iter()
                        .copied()
                        .filter(|&s| s <= c)
                        .fold(0.0, f32::max);
                    assert!(mapped.is_in_srgb_gamut(), "{l} {h} {c}: {mapped:?}");
                    assert!(mapped.c <= c, "{l} {h} {c}: {mapped:?}");
                    assert!(mapped.c >= best, "{l} {h} {c}: {mapped:?} below {best}");
                    assert!(
                        mapped.c < best + 1e-4,
                        "{l} {h} {c}: {mapped:?} above {best}"
                    );
                    // Exact at the top: one `f32` more chroma is outside.
                    if mapped.c < c {
                        assert!(
                            !ray.is_inside(f64::from(mapped.c.next_up())),
                            "{l} {h} {c}: {mapped:?} is not the largest"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn mapped_colors_render_with_little_clipping() {
        // The inside test runs in `f64`; the `f32` conversion to linear RGB stays within
        // 2e-5 of 0 to 1, a small fraction of one 8-bit step.
        for li in 1..50 {
            for hi in 0..120 {
                for c in [0.1, 0.2, 0.3, 0.5] {
                    let mapped = lch(li as f32 / 50.0, c, hi as f32 * 3.0).map_to_srgb_gamut();
                    let lin = mapped.to_oklab().to_linear();
                    for v in [lin.r, lin.g, lin.b] {
                        assert!((-2e-5..=1.0 + 2e-5).contains(&v), "{mapped:?}: {lin:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn gamut_mapping_keeps_the_hue_that_clipping_bends() {
        // A light, saturated blue: clipping each channel turns it towards cyan.
        let color = Oklch {
            l: 0.8,
            c: 0.3,
            h: 264.0,
        };
        let mapped = Rgba8::from_oklch(color.map_to_srgb_gamut(), 255).to_oklch();
        let clipped = Rgba8::from_oklch(color, 255).to_oklch();
        let mapped_error = hue_distance(f64::from(mapped.h), 264.0);
        let clipped_error = hue_distance(f64::from(clipped.h), 264.0);
        assert!(mapped_error < 1.0, "{mapped:?}");
        assert!(clipped_error > 10.0, "{clipped:?}");
    }

    proptest! {
        #[test]
        fn mapped_colors_are_inside_and_stable(
            l in -0.5_f32..1.5,
            c in -0.1_f32..1.0,
            h in -1000.0_f32..1000.0,
        ) {
            let mapped = Oklch { l, c, h }.map_to_srgb_gamut();
            prop_assert!(mapped.is_in_srgb_gamut());
            prop_assert_eq!(mapped.l, l.clamp(0.0, 1.0));
            prop_assert_eq!(mapped.h, h);
            prop_assert_eq!(mapped.map_to_srgb_gamut(), mapped);
        }

        #[test]
        fn more_chroma_never_maps_to_less(
            l in 0.0_f32..1.0,
            h in -720.0_f32..720.0,
            a in 0.0_f32..0.6,
            b in 0.0_f32..0.6,
        ) {
            let (low, high) = (a.min(b), a.max(b));
            let low = lch(l, low, h).map_to_srgb_gamut();
            let high = lch(l, high, h).map_to_srgb_gamut();
            prop_assert!(low.c <= high.c, "{:?} {:?}", low, high);
        }

        #[test]
        fn hue_is_in_range_and_round_trips(
            l in 0.0_f32..1.0,
            a in -0.5_f32..0.5,
            b in -0.5_f32..0.5,
        ) {
            let lab = Oklab { l, a, b };
            let lch = lab.to_oklch();
            prop_assert!((0.0..360.0).contains(&lch.h));
            prop_assert!(lch.c >= 0.0);
            let back = lch.to_oklab();
            prop_assert!((back.a - a).abs() < 2e-7 && (back.b - b).abs() < 2e-7);
        }
    }

    /// FNV-1a over the bits of OKLCH conversions in both directions and of gamut mapping.
    /// The checksum must be the same on every target. A change in it is a change in output,
    /// which the versioning rules in docs.md count as breaking.
    fn oklch_checksum() -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut add = |values: [f32; 3]| {
            for value in values {
                for byte in value.to_bits().to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                }
            }
        };
        for r in (0..=255).step_by(3) {
            for g in (0..=255).step_by(3) {
                for b in (0..=255).step_by(3) {
                    let lch = Rgba8::opaque(r, g, b).to_oklch();
                    add([lch.l, lch.c, lch.h]);
                }
            }
        }
        for l in 0..=20 {
            for c in 0..=20 {
                for h in -10..=730 {
                    let color = Oklch {
                        l: l as f32 / 20.0,
                        c: c as f32 / 50.0,
                        h: h as f32 * 0.7,
                    };
                    let lab = color.to_oklab();
                    add([lab.l, lab.a, lab.b]);
                    if h % 7 == 0 {
                        let mapped = color.map_to_srgb_gamut();
                        add([mapped.l, mapped.c, mapped.h]);
                    }
                }
            }
        }
        // Hues that take the other paths of the range reduction, and octant boundaries.
        let hues = [
            1e30,
            -1e30,
            -0.0,
            45.0,
            135.0,
            -45.0,
            f32::MAX,
            -f32::MAX,
            -1e20,
            -3.3e37,
            -123_456.79,
            -16_777_215.0,
        ];
        for h in hues {
            for (l, c) in [(0.3, 0.05), (0.6, 0.2), (0.9, 0.5)] {
                let color = Oklch { l, c, h };
                let lab = color.to_oklab();
                add([lab.l, lab.a, lab.b]);
                let back = lab.to_oklch();
                add([back.l, back.c, back.h]);
                let mapped = color.map_to_srgb_gamut();
                add([mapped.l, mapped.c, mapped.h]);
            }
        }
        hash
    }

    #[test]
    fn oklch_output_is_stable() {
        assert_eq!(oklch_checksum(), 0x740e_9565_682d_7635);
    }
}
