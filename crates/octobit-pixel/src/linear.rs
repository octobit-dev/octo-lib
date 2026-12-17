//! Arithmetic on linear RGB colors, used for averaging and for carrying dithering errors.

use octobit_core::LinearRgb;

pub(crate) fn add(a: LinearRgb, b: LinearRgb) -> LinearRgb {
    LinearRgb {
        r: a.r + b.r,
        g: a.g + b.g,
        b: a.b + b.b,
    }
}

pub(crate) fn sub(a: LinearRgb, b: LinearRgb) -> LinearRgb {
    LinearRgb {
        r: a.r - b.r,
        g: a.g - b.g,
        b: a.b - b.b,
    }
}

pub(crate) fn scale(a: LinearRgb, factor: f32) -> LinearRgb {
    LinearRgb {
        r: a.r * factor,
        g: a.g * factor,
        b: a.b * factor,
    }
}

/// Clamps every channel to the range from 0 to 1, the colors a screen can show.
pub(crate) fn clamp(a: LinearRgb) -> LinearRgb {
    LinearRgb {
        r: a.r.clamp(0.0, 1.0),
        g: a.g.clamp(0.0, 1.0),
        b: a.b.clamp(0.0, 1.0),
    }
}
