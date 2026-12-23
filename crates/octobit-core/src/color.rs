use crate::srgb;

/// An sRGB color with 8 bits per channel and straight (not premultiplied) alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba8 {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel: 0 is fully transparent, 255 is fully opaque.
    pub a: u8,
}

impl Rgba8 {
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);

    /// Creates a color from its four channels.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Creates a fully opaque color.
    pub const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Converts the red, green and blue channels to linear RGB. Alpha is left out.
    pub fn to_linear(self) -> LinearRgb {
        LinearRgb {
            r: srgb::to_linear(self.r),
            g: srgb::to_linear(self.g),
            b: srgb::to_linear(self.b),
        }
    }

    /// Converts the red, green and blue channels to OKLab. Alpha is left out.
    pub fn to_oklab(self) -> Oklab {
        self.to_linear().to_oklab()
    }

    /// Creates a color from linear RGB and an alpha value. Each channel is clamped to 0 to 1
    /// and rounded to the nearest 8-bit value.
    pub fn from_linear(color: LinearRgb, alpha: u8) -> Self {
        Self {
            r: srgb::from_linear(color.r),
            g: srgb::from_linear(color.g),
            b: srgb::from_linear(color.b),
            a: alpha,
        }
    }

    /// Creates a color from OKLab and an alpha value. Colors outside the sRGB gamut are
    /// clipped channel by channel.
    pub fn from_oklab(color: Oklab, alpha: u8) -> Self {
        Self::from_linear(color.to_linear(), alpha)
    }
}

/// A color in linear-light sRGB: channels from 0 to 1, proportional to the light they emit.
///
/// Mixing and averaging colors is correct here, unlike in sRGB, which is gamma-encoded.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LinearRgb {
    /// Red channel.
    pub r: f32,
    /// Green channel.
    pub g: f32,
    /// Blue channel.
    pub b: f32,
}

// The matrices are Björn Ottosson's reference values for OKLab, rounded to `f32` by the
// compiler. Rust never reorders or fuses floating-point operations, so these functions give
// the same bits on every target.
impl LinearRgb {
    /// Converts the color to OKLab.
    #[allow(clippy::excessive_precision)]
    pub fn to_oklab(self) -> Oklab {
        let LinearRgb { r, g, b } = self;
        let l = cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
        let m = cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
        let s = cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
        Oklab {
            l: 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            a: 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            b: 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        }
    }
}

/// A color in OKLab, a perceptual color space by Björn Ottosson.
///
/// `l` is lightness from 0 (black) to 1 (white). `a` runs from green to red and `b` from blue
/// to yellow, both roughly between -0.4 and 0.4. Equal distances look like roughly equal
/// differences in color, which makes OKLab the space for palette mapping.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Oklab {
    /// Lightness.
    pub l: f32,
    /// Green (negative) to red (positive).
    pub a: f32,
    /// Blue (negative) to yellow (positive).
    pub b: f32,
}

/// Coefficients of OKLab `a` and `b` in the cone responses l, m and s, before cubing. `l`
/// has coefficient 1 in each.
pub(crate) const LAB_TO_LMS: [[f64; 2]; 3] = [
    [0.3963377774, 0.2158037573],
    [-0.1055613458, -0.0638541728],
    [-0.0894841775, -1.2914855480],
];

/// Rows of the matrix from cubed cone responses to linear red, green and blue.
pub(crate) const LMS_TO_LINEAR: [[f64; 3]; 3] = [
    [4.0767416621, -3.3077115913, 0.2309699292],
    [-1.2684380046, 2.6097574011, -0.3413193965],
    [-0.0041960863, -0.7034186147, 1.7076147010],
];

/// Rounds a matrix to `f32` at compile time. Every coefficient rounds to the same `f32` as
/// its decimal literal would.
const fn rows_to_f32<const N: usize>(m: [[f64; N]; 3]) -> [[f32; N]; 3] {
    let mut out = [[0.0; N]; 3];
    let mut i = 0;
    while i < 3 {
        let mut j = 0;
        while j < N {
            out[i][j] = m[i][j] as f32;
            j += 1;
        }
        i += 1;
    }
    out
}

impl Oklab {
    /// Converts the color to linear RGB. Colors outside the sRGB gamut give channels below 0
    /// or above 1.
    pub fn to_linear(self) -> LinearRgb {
        const K: [[f32; 2]; 3] = rows_to_f32(LAB_TO_LMS);
        const W: [[f32; 3]; 3] = rows_to_f32(LMS_TO_LINEAR);
        let Oklab { l, a, b } = self;
        let l_ = l + K[0][0] * a + K[0][1] * b;
        let m_ = l + K[1][0] * a + K[1][1] * b;
        let s_ = l + K[2][0] * a + K[2][1] * b;
        let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
        LinearRgb {
            r: W[0][0] * l + W[0][1] * m + W[0][2] * s,
            g: W[1][0] * l + W[1][1] * m + W[1][2] * s,
            b: W[2][0] * l + W[2][1] * m + W[2][2] * s,
        }
    }

    /// Returns the squared distance to `other`. The nearest color has the smallest squared
    /// distance, so comparisons need no square root.
    pub fn distance_squared(self, other: Self) -> f32 {
        let (dl, da, db) = (self.l - other.l, self.a - other.a, self.b - other.b);
        dl * dl + da * da + db * db
    }
}

/// Cube root from basic arithmetic only, which gives the same bits on every target.
/// `f32::cbrt` calls the platform's math library, whose last bits can differ.
fn cbrt(x: f32) -> f32 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let magnitude = x.abs();
    // Dividing the exponent bits by 3 gives a first guess within a few percent.
    let mut y = f32::from_bits(magnitude.to_bits() / 3 + 0x2a50_8935);
    // Newton's method: every step roughly doubles the number of correct digits.
    for _ in 0..4 {
        y -= (y * y * y - magnitude) / (3.0 * y * y);
    }
    y.copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: Oklab, expected: (f32, f32, f32)) -> bool {
        (actual.l - expected.0).abs() < 1e-4
            && (actual.a - expected.1).abs() < 1e-4
            && (actual.b - expected.2).abs() < 1e-4
    }

    #[test]
    fn converts_reference_colors_to_oklab() {
        // Values from Björn Ottosson's reference implementation.
        let cases = [
            (Rgba8::opaque(255, 255, 255), (1.0, 0.0, 0.0)),
            (Rgba8::opaque(0, 0, 0), (0.0, 0.0, 0.0)),
            (Rgba8::opaque(255, 0, 0), (0.627955, 0.224863, 0.125846)),
            (Rgba8::opaque(0, 255, 0), (0.866440, -0.233888, 0.179498)),
            (Rgba8::opaque(0, 0, 255), (0.452014, -0.032457, -0.311528)),
        ];
        for (color, expected) in cases {
            assert!(close(color.to_oklab(), expected), "{color:?}");
        }
    }

    #[test]
    fn cube_root_matches_f64_within_two_ulps() {
        let mut x = 1e-10_f32;
        while x < 1e10 {
            for value in [x, -x] {
                let expected = f64::from(value).cbrt() as f32;
                let ulps = cbrt(value).to_bits().abs_diff(expected.to_bits());
                assert!(ulps <= 2, "cbrt({value}) is {ulps} ulps off");
            }
            x *= 1.37;
        }
        assert_eq!(cbrt(0.0), 0.0);
    }

    #[test]
    fn colors_survive_a_round_trip_through_oklab() {
        for r in (0..=255).step_by(5) {
            for g in (0..=255).step_by(5) {
                for b in (0..=255).step_by(5) {
                    let color = Rgba8::new(r, g, b, 7);
                    assert_eq!(Rgba8::from_oklab(color.to_oklab(), 7), color);
                }
            }
        }
    }

    #[test]
    fn distance_is_zero_only_for_the_same_color() {
        let red = Rgba8::opaque(255, 0, 0).to_oklab();
        let orange = Rgba8::opaque(255, 128, 0).to_oklab();

        assert_eq!(red.distance_squared(red), 0.0);
        assert!(red.distance_squared(orange) > 0.0);
        assert_eq!(red.distance_squared(orange), orange.distance_squared(red));
    }

    /// FNV-1a over the bits of every OKLab value in a sweep of sRGB colors. The checksum must
    /// be the same on every target. A change in it is a change in output, which the
    /// versioning rules in docs.md count as breaking.
    fn oklab_checksum() -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for r in (0..=255).step_by(3) {
            for g in (0..=255).step_by(3) {
                for b in (0..=255).step_by(3) {
                    let lab = Rgba8::opaque(r, g, b).to_oklab();
                    for bits in [lab.l.to_bits(), lab.a.to_bits(), lab.b.to_bits()] {
                        for byte in bits.to_le_bytes() {
                            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                        }
                    }
                }
            }
        }
        hash
    }

    #[test]
    fn oklab_output_is_stable() {
        assert_eq!(oklab_checksum(), 0xf710_9f1e_08c6_9f82);
    }
}
