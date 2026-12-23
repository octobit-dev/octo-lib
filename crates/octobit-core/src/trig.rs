//! Sine, cosine and arctangent in degrees from basic `f64` arithmetic, so results are
//! identical on every target.
//!
//! `f64::sin`, `cos` and `atan2` call the platform's math library, whose last bits can differ
//! between native and `wasm32`. These functions use only `+ - * /`, `sqrt` and the exact
//! operations `%`, `round` and `abs`, with Taylor series after range reduction. Against the
//! standard library in `f64` they are off by at most 6e-16 for sine and cosine and 6e-14
//! degrees for the arctangent, two `f64` steps at 180 degrees, measured by the tests below on
//! native and `wasm32`. That is far below the precision of the `f32` results built from them.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

const DEG_TO_RAD: f64 = PI / 180.0;
const RAD_TO_DEG: f64 = 180.0 / PI;

/// tan(pi / 8). Above it, the arctangent is taken around 1 instead of 0.
const TAN_PI_8: f64 = 0.414_213_562_373_095_03;

/// Returns the sine and cosine of an angle in degrees. Angles that are not finite give NaN.
pub(crate) fn sin_cos_deg(degrees: f64) -> (f64, f64) {
    // `%` is exact, and so is the subtraction for angles that come from `f32`, so the
    // reduced angle t lies in -45 to 45 degrees with no rounding error.
    let x = degrees % 360.0;
    let quadrant = (x / 90.0).round();
    let t = (x - 90.0 * quadrant) * DEG_TO_RAD;
    let (sin, cos) = (sin_series(t), cos_series(t));
    // A NaN quadrant casts to 0, and the NaN in t carries through.
    match (quadrant as i32).rem_euclid(4) {
        0 => (sin, cos),
        1 => (cos, -sin),
        2 => (-sin, -cos),
        _ => (-cos, sin),
    }
}

/// Returns the angle of the point (x, y) in degrees, from -180 to 180, like `f64::atan2`.
/// The origin gives 0 and NaN gives NaN. Two cases differ from `f64::atan2`: both
/// coordinates infinite give NaN instead of a multiple of 45, and `(-0.0, x)` with a
/// negative x gives 180 instead of -180.
pub(crate) fn atan2_deg(y: f64, x: f64) -> f64 {
    let (ax, ay) = (x.abs(), y.abs());
    if ax == 0.0 && ay == 0.0 {
        return 0.0;
    }
    // Fold the plane onto the first octant, where the ratio t lies in 0 to 1.
    let mut angle = if ay <= ax {
        atan_unit(ay / ax)
    } else {
        FRAC_PI_2 - atan_unit(ax / ay)
    };
    if x < 0.0 {
        angle = PI - angle;
    }
    if y < 0.0 {
        angle = -angle;
    }
    angle * RAD_TO_DEG
}

/// Arctangent in radians for t from 0 to 1.
fn atan_unit(t: f64) -> f64 {
    // atan(t) = pi/4 + atan((t - 1) / (t + 1)) brings t under tan(pi/8), and the half-angle
    // step atan(u) = 2 atan(u / (1 + sqrt(1 + u^2))) brings it under tan(pi/16), about 0.2,
    // where 12 terms of the series reach full precision.
    let (base, u) = if t > TAN_PI_8 {
        (FRAC_PI_4, (t - 1.0) / (t + 1.0))
    } else {
        (0.0, t)
    };
    let v = u / (1.0 + (1.0 + u * u).sqrt());
    base + 2.0 * atan_series(v)
}

/// Taylor series of the arctangent up to v^23, for |v| up to 0.2. The next term is below
/// 1e-18.
fn atan_series(v: f64) -> f64 {
    const C: [f64; 11] = [
        -1.0 / 3.0,
        1.0 / 5.0,
        -1.0 / 7.0,
        1.0 / 9.0,
        -1.0 / 11.0,
        1.0 / 13.0,
        -1.0 / 15.0,
        1.0 / 17.0,
        -1.0 / 19.0,
        1.0 / 21.0,
        -1.0 / 23.0,
    ];
    let v2 = v * v;
    let mut sum = 0.0;
    for c in C.iter().rev() {
        sum = sum * v2 + c;
    }
    v + v * v2 * sum
}

/// Taylor series of the sine up to x^15, for |x| up to pi/4. The next term is below 5e-17.
fn sin_series(x: f64) -> f64 {
    const C: [f64; 7] = [
        -1.0 / 6.0,
        1.0 / 120.0,
        -1.0 / 5040.0,
        1.0 / 362_880.0,
        -1.0 / 39_916_800.0,
        1.0 / 6_227_020_800.0,
        -1.0 / 1_307_674_368_000.0,
    ];
    let x2 = x * x;
    let mut sum = 0.0;
    for c in C.iter().rev() {
        sum = sum * x2 + c;
    }
    x + x * x2 * sum
}

/// Taylor series of the cosine up to x^16, for |x| up to pi/4. The next term is below 3e-18.
fn cos_series(x: f64) -> f64 {
    const C: [f64; 8] = [
        -1.0 / 2.0,
        1.0 / 24.0,
        -1.0 / 720.0,
        1.0 / 40_320.0,
        -1.0 / 3_628_800.0,
        1.0 / 479_001_600.0,
        -1.0 / 87_178_291_200.0,
        1.0 / 20_922_789_888_000.0,
    ];
    let x2 = x * x;
    let mut sum = 0.0;
    for c in C.iter().rev() {
        sum = sum * x2 + c;
    }
    1.0 + x2 * sum
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference in `f64` from the standard library, after the same exact reduction to one
    /// turn, so the reference does not lose precision on large angles.
    fn reference_sin_cos(degrees: f64) -> (f64, f64) {
        let radians = (degrees % 360.0).to_radians();
        (radians.sin(), radians.cos())
    }

    #[test]
    fn sine_and_cosine_match_f64_within_6e_16() {
        let mut worst = 0.0_f64;
        let mut check = |degrees: f64| {
            let (sin, cos) = sin_cos_deg(degrees);
            let (ref_sin, ref_cos) = reference_sin_cos(degrees);
            worst = worst.max((sin - ref_sin).abs()).max((cos - ref_cos).abs());
        };
        // Every thousandth of a degree over two turns each way.
        for i in -720_000..=720_000 {
            check(f64::from(i) / 1000.0);
        }
        // Every `f32` hue just around the quadrant boundaries, and large angles.
        for base in [0.0_f32, 45.0, 90.0, 180.0, 270.0, 360.0, -90.0] {
            let mut x = base;
            for _ in 0..1000 {
                check(f64::from(x));
                x = f32::from_bits(x.to_bits() + 1);
            }
        }
        for i in 0..10_000 {
            check(f64::from(i) * 9_876.543);
        }
        assert!(worst <= 6e-16, "worst error {worst:e}");
    }

    #[test]
    fn whole_quadrants_are_exact() {
        assert_eq!(sin_cos_deg(0.0), (0.0, 1.0));
        assert_eq!(sin_cos_deg(90.0), (1.0, -0.0));
        assert_eq!(sin_cos_deg(180.0), (-0.0, -1.0));
        assert_eq!(sin_cos_deg(270.0), (-1.0, 0.0));
        assert_eq!(sin_cos_deg(360.0), sin_cos_deg(0.0));
        assert_eq!(sin_cos_deg(-90.0), sin_cos_deg(270.0));
        assert_eq!(sin_cos_deg(400.0), sin_cos_deg(40.0));
    }

    #[test]
    fn sine_and_cosine_of_non_finite_angles_are_nan() {
        for degrees in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let (sin, cos) = sin_cos_deg(degrees);
            assert!(sin.is_nan() && cos.is_nan(), "{degrees}");
        }
    }

    #[test]
    fn arctangent_matches_f64_within_6e_14_degrees() {
        let mut worst = 0.0_f64;
        let mut check = |y: f64, x: f64| {
            let expected = y.atan2(x).to_degrees();
            worst = worst.max((atan2_deg(y, x) - expected).abs());
        };
        // A 1001 x 1001 grid over -1 to 1 at three scales, plus points close to the octant
        // boundaries, where the reduction switches branches.
        for scale in [1e-6, 1.0, 1e3] {
            for i in -500..=500 {
                for j in -500..=500 {
                    check(f64::from(i) / 500.0 * scale, f64::from(j) / 500.0 * scale);
                }
            }
        }
        for i in 0..100_000 {
            let angle = f64::from(i) * 0.0036;
            let (y, x) = (angle.to_radians().sin(), angle.to_radians().cos());
            check(y, x);
            check(y * TAN_PI_8, x);
            check(x * TAN_PI_8, y);
        }
        assert!(worst <= 6e-14, "worst error {worst:e} degrees");
    }

    #[test]
    fn arctangent_handles_axes_and_special_values() {
        assert_eq!(atan2_deg(0.0, 0.0), 0.0);
        assert_eq!(atan2_deg(-0.0, -0.0), 0.0);
        assert_eq!(atan2_deg(0.0, 1.0), 0.0);
        assert_eq!(atan2_deg(1.0, 0.0), 90.0);
        assert_eq!(atan2_deg(0.0, -1.0), 180.0);
        assert_eq!(atan2_deg(-1.0, 0.0), -90.0);
        assert_eq!(atan2_deg(1.0, f64::INFINITY), 0.0);
        assert_eq!(atan2_deg(f64::INFINITY, 1.0), 90.0);
        assert!(atan2_deg(f64::NAN, 1.0).is_nan());
        assert!(atan2_deg(1.0, f64::NAN).is_nan());
        // The two documented differences from `f64::atan2`.
        assert!(atan2_deg(f64::INFINITY, f64::INFINITY).is_nan());
        assert!(atan2_deg(f64::NEG_INFINITY, f64::INFINITY).is_nan());
        assert_eq!(atan2_deg(-0.0, -1.0), 180.0);
    }
}
