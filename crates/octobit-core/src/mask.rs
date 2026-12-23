use crate::indexed::pixel_count;
use crate::{BufferError, RgbaBuffer};

/// The outline of a canvas that is not a full rectangle. [`Mask::new`] turns it into a
/// [`Mask`] for a given canvas size.
///
/// Every shape is as large as the canvas allows. A pixel belongs to a shape when its center
/// lies inside the shape or on its edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Shape {
    /// Every pixel of the canvas.
    Full,
    /// The largest square, centered. Its side is the smaller of the width and the height. When
    /// the free space does not split evenly, the extra pixel stays on the right or the bottom.
    Square,
    /// The circle inscribed in [`Square`](Self::Square).
    Circle,
    /// A triangle with its base along the bottom edge and its apex at the middle of the top
    /// edge.
    Triangle,
}

/// A set of pixels on a canvas, one byte per pixel: 1 for a pixel in the mask and 0 for one
/// outside it.
///
/// A mask marks the usable pixels of a canvas that is not a full rectangle, or the selected
/// pixels of an editor. Selections are built from shapes with
/// [`from_spans`](Self::from_spans) or from a canvas with [`from_index`](Self::from_index)
/// and [`from_flood`](Self::from_flood), and combined with [`union`](Self::union),
/// [`intersect`](Self::intersect), [`subtract`](Self::subtract) and [`invert`](Self::invert).
///
/// Bytes are stored row by row, starting at the top left corner, so other languages can read
/// [`as_bytes`](Self::as_bytes) without this library.
///
/// ```
/// use octobit_core::{Mask, Shape};
///
/// let mask = Mask::new(5, 5, Shape::Circle)?;
/// assert!(mask.contains(2, 2));
/// assert!(!mask.contains(0, 0));
/// assert_eq!(mask.count(), 21);
///
/// let restored = Mask::from_bytes(5, 5, mask.as_bytes().to_vec())?;
/// assert_eq!(restored, mask);
/// # Ok::<(), octobit_core::BufferError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bytes: Vec<u8>,
    pub(crate) count: usize,
}

impl Mask {
    /// Creates the mask of `shape` on a `width` by `height` canvas.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::ZeroSize`] if `width` or `height` is zero and
    /// [`BufferError::TooLarge`] if the mask does not fit in memory.
    pub fn new(width: u32, height: u32, shape: Shape) -> Result<Self, BufferError> {
        let len = pixel_count(width, height)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| BufferError::TooLarge { width, height })?;
        let inside = Inside::new(width, height, shape);
        for y in 0..height {
            bytes.extend((0..width).map(|x| u8::from(inside.contains(x, y))));
        }
        Ok(Self::with_count(width, height, bytes))
    }

    /// Creates a mask from bytes stored row by row, for example ones from
    /// [`as_bytes`](Self::as_bytes).
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::ZeroSize`] if `width` or `height` is zero,
    /// [`BufferError::TooLarge`] if `width * height` does not fit in `usize`,
    /// [`BufferError::LengthMismatch`] if `bytes` does not hold exactly `width * height` bytes
    /// and [`BufferError::InvalidMaskByte`] for the first byte that is neither 0 nor 1.
    pub fn from_bytes(width: u32, height: u32, bytes: Vec<u8>) -> Result<Self, BufferError> {
        let expected = pixel_count(width, height)?;
        if bytes.len() != expected {
            return Err(BufferError::LengthMismatch {
                expected,
                actual: bytes.len(),
            });
        }
        if let Some((offset, &value)) = bytes.iter().enumerate().find(|(_, b)| **b > 1) {
            return Err(BufferError::InvalidMaskByte { offset, value });
        }
        Ok(Self::with_count(width, height, bytes))
    }

    /// Creates a mask from the alpha channel of `image`: a pixel is in the mask when its alpha
    /// is 128 or more.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::TooLarge`] if the mask does not fit in memory.
    pub fn from_alpha(image: &RgbaBuffer) -> Result<Self, BufferError> {
        let (width, height) = (image.width(), image.height());
        let len = pixel_count(width, height)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| BufferError::TooLarge { width, height })?;
        bytes.extend(
            image
                .as_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&[_, _, _, a]| u8::from(a >= 128)),
        );
        Ok(Self::with_count(width, height, bytes))
    }

    /// Returns the width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Returns the height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Returns whether the pixel at (`x`, `y`) is in the mask. Pixels past its edges are not.
    pub fn contains(&self, x: u32, y: u32) -> bool {
        (x < self.width && y < self.height)
            .then(|| y as usize * self.width as usize + x as usize)
            .and_then(|i| self.bytes.get(i))
            .is_some_and(|&b| b == 1)
    }

    /// Returns the number of pixels in the mask.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Returns one byte per pixel, 1 for a pixel in the mask and 0 for one outside it, row by row from the top left
    /// corner. Together with the width and height this is the whole mask.
    /// [`from_bytes`](Self::from_bytes) restores it.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn with_count(width: u32, height: u32, bytes: Vec<u8>) -> Self {
        let count = bytes.iter().filter(|&&b| b == 1).count();
        Self {
            width,
            height,
            bytes,
            count,
        }
    }
}

/// A shape fitted to a canvas size. All tests use doubled coordinates, where the center of
/// pixel (x, y) is (2x + 1, 2y + 1) and the canvas spans (0, 0) to (2 * width, 2 * height),
/// so every test is exact integer arithmetic.
struct Inside {
    shape: Shape,
    width: i64,
    height: i64,
    /// Side of the square and diameter of the circle.
    side: i64,
    /// Left and top edge of the square.
    left: i64,
    top: i64,
}

impl Inside {
    fn new(width: u32, height: u32, shape: Shape) -> Self {
        let (width, height) = (i64::from(width), i64::from(height));
        let side = width.min(height);
        Self {
            shape,
            width,
            height,
            side,
            left: (width - side) / 2,
            top: (height - side) / 2,
        }
    }

    fn contains(&self, x: u32, y: u32) -> bool {
        let (x, y) = (i64::from(x), i64::from(y));
        match self.shape {
            Shape::Full => true,
            Shape::Square => {
                (self.left..self.left + self.side).contains(&x)
                    && (self.top..self.top + self.side).contains(&y)
            }
            Shape::Circle => {
                // Offsets from the center of the square, doubled. Inside the square each is
                // below 2^33 in size, so the squares and their sum fit in i128.
                let inside = (self.left..self.left + self.side).contains(&x)
                    && (self.top..self.top + self.side).contains(&y);
                let dx = i128::from(2 * (x - self.left) + 1 - self.side);
                let dy = i128::from(2 * (y - self.top) + 1 - self.side);
                let side = i128::from(self.side);
                inside && dx * dx + dy * dy <= side * side
            }
            Shape::Triangle => {
                // The left edge runs from (0, 2h) to (w, 0) and the right edge from (2w, 2h)
                // to (w, 0). A center (px, py) is on the inner side of the left edge when
                // px * 2h >= w * (2h - py), and of the right edge when the same holds for
                // 2w - px. The base is the bottom of the canvas, below every center. Each
                // product is below 2^66 / 2, so it fits in i128.
                let px = i128::from(2 * x + 1);
                let py = i128::from(2 * y + 1);
                let (w, h2) = (i128::from(self.width), i128::from(2 * self.height));
                let rest = w * (h2 - py);
                px * h2 >= rest && (2 * w - px) * h2 >= rest
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::Rgba8;

    const SHAPES: [Shape; 4] = [Shape::Full, Shape::Square, Shape::Circle, Shape::Triangle];

    fn rows(mask: &Mask) -> Vec<String> {
        mask.as_bytes()
            .chunks(mask.width() as usize)
            .map(|row| {
                row.iter()
                    .map(|&b| if b == 1 { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn circle_on_a_very_wide_canvas_does_not_overflow() {
        let max = u32::MAX;
        let wide = Inside::new(max, 1, Shape::Circle);
        assert!(!wide.contains(max - 1, 0));
        assert!(!wide.contains(0, 0));
        assert!(wide.contains(max / 2, 0));
        let tall = Inside::new(1, max, Shape::Circle);
        assert!(!tall.contains(0, max - 1));
        assert!(tall.contains(0, max / 2));
    }

    #[test]
    fn small_shapes() {
        let circle = Mask::new(7, 7, Shape::Circle).unwrap();
        assert_eq!(
            rows(&circle),
            [
                "..###..", ".#####.", "#######", "#######", "#######", ".#####.", "..###..",
            ]
        );
        let triangle = Mask::new(7, 4, Shape::Triangle).unwrap();
        assert_eq!(
            rows(&triangle),
            ["...#...", "..###..", ".#####.", "#######"]
        );
        let square = Mask::new(6, 3, Shape::Square).unwrap();
        assert_eq!(rows(&square), [".###..", ".###..", ".###.."]);
        let circle = Mask::new(3, 6, Shape::Circle).unwrap();
        assert_eq!(rows(&circle), ["...", "###", "###", "###", "...", "..."]);
    }

    #[test]
    fn one_pixel_canvas() {
        for shape in SHAPES {
            let mask = Mask::new(1, 1, shape).unwrap();
            assert_eq!(mask.as_bytes(), [1]);
            assert_eq!(mask.count(), 1);
        }
    }

    #[test]
    fn contains_is_false_outside() {
        let mask = Mask::new(4, 3, Shape::Full).unwrap();
        assert!(mask.contains(3, 2));
        assert!(!mask.contains(4, 0));
        assert!(!mask.contains(0, 3));
        assert!(!mask.contains(u32::MAX, u32::MAX));
    }

    #[test]
    fn new_rejects_bad_sizes() {
        assert_eq!(Mask::new(0, 5, Shape::Full), Err(BufferError::ZeroSize));
        assert_eq!(Mask::new(5, 0, Shape::Circle), Err(BufferError::ZeroSize));
    }

    #[test]
    fn from_bytes_rejects_bad_data() {
        assert_eq!(
            Mask::from_bytes(2, 2, vec![1, 0, 1]),
            Err(BufferError::LengthMismatch {
                expected: 4,
                actual: 3
            })
        );
        assert_eq!(
            Mask::from_bytes(2, 2, vec![1, 0, 255, 2]),
            Err(BufferError::InvalidMaskByte {
                offset: 2,
                value: 255
            })
        );
        assert_eq!(
            Mask::from_bytes(0, 2, Vec::new()),
            Err(BufferError::ZeroSize)
        );
        let mask = Mask::from_bytes(2, 2, vec![1, 0, 1, 1]).unwrap();
        assert_eq!(mask.count(), 3);
        assert!(!mask.contains(1, 0));
    }

    #[test]
    fn from_alpha_uses_half_alpha() {
        let mut image = RgbaBuffer::new(3, 1, Rgba8::new(0, 0, 0, 0)).unwrap();
        image.set(1, 0, Rgba8::new(9, 9, 9, 127)).unwrap();
        image.set(2, 0, Rgba8::new(9, 9, 9, 128)).unwrap();
        let mask = Mask::from_alpha(&image).unwrap();
        assert_eq!(mask.as_bytes(), [0, 0, 1]);
        assert_eq!(mask.count(), 1);
        assert_eq!((mask.width(), mask.height()), (3, 1));
    }

    fn shape() -> impl Strategy<Value = Shape> {
        prop::sample::select(SHAPES.to_vec())
    }

    fn mirrored_x(mask: &Mask) -> bool {
        let (w, h) = (mask.width(), mask.height());
        (0..h).all(|y| (0..w).all(|x| mask.contains(x, y) == mask.contains(w - 1 - x, y)))
    }

    fn mirrored_y(mask: &Mask) -> bool {
        let (w, h) = (mask.width(), mask.height());
        (0..h).all(|y| (0..w).all(|x| mask.contains(x, y) == mask.contains(x, h - 1 - y)))
    }

    proptest! {
        #[test]
        fn count_matches_contains(w in 1u32..64, h in 1u32..64, shape in shape()) {
            let mask = Mask::new(w, h, shape).unwrap();
            let contained = (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|&(x, y)| mask.contains(x, y))
                .count();
            prop_assert_eq!(mask.count(), contained);
            prop_assert!(mask.count() >= 1);
            prop_assert!(mask.as_bytes().iter().all(|&b| b <= 1));
        }

        #[test]
        fn full_contains_all(w in 1u32..64, h in 1u32..64) {
            let mask = Mask::new(w, h, Shape::Full).unwrap();
            prop_assert_eq!(mask.count(), (w * h) as usize);
        }

        #[test]
        fn shapes_are_symmetric(w in 1u32..64, h in 1u32..64) {
            let triangle = Mask::new(w, h, Shape::Triangle).unwrap();
            prop_assert!(mirrored_x(&triangle));
            // A centered square is symmetric along an axis when the free space on that axis
            // splits evenly.
            let side = w.min(h);
            for shape in [Shape::Square, Shape::Circle] {
                let mask = Mask::new(w, h, shape).unwrap();
                if (w - side) % 2 == 0 {
                    prop_assert!(mirrored_x(&mask));
                }
                if (h - side) % 2 == 0 {
                    prop_assert!(mirrored_y(&mask));
                }
            }
        }

        #[test]
        fn circle_is_inside_square(w in 1u32..64, h in 1u32..64) {
            let circle = Mask::new(w, h, Shape::Circle).unwrap();
            let square = Mask::new(w, h, Shape::Square).unwrap();
            let outside = circle
                .as_bytes()
                .iter()
                .zip(square.as_bytes())
                .any(|(&c, &s)| c > s);
            prop_assert!(!outside);
        }

        #[test]
        fn bytes_round_trip(w in 1u32..64, h in 1u32..64, shape in shape()) {
            let mask = Mask::new(w, h, shape).unwrap();
            let restored = Mask::from_bytes(w, h, mask.as_bytes().to_vec()).unwrap();
            prop_assert_eq!(restored, mask);
        }
    }
}
