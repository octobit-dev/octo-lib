//! Painting shape spans into buffers.

use crate::{BufferError, IndexedBuffer, Mask, Rect, Rgba8, RgbaBuffer, Span};

impl IndexedBuffer {
    /// Sets every pixel of `spans` to palette index `index`, and returns the smallest
    /// rectangle around the pixels that changed, or `None` if none did.
    ///
    /// Pixels outside the buffer are left out, and so are pixels outside `mask` when one is
    /// given, for example a selection. Pixels that already hold `index` do not count as
    /// changed. The buffer does not check `index` against a palette; the caller does.
    ///
    /// The cost is one step per span plus one per pixel inside the buffer. Shapes reach
    /// past the canvas without limit, so [`clip`](crate::Ellipse::clip) them to the buffer
    /// first: then they cost time for their rows on the canvas only.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if `mask` has a different size than the
    /// buffer. Nothing is painted in that case.
    ///
    /// ```
    /// use octobit_core::{IndexedBuffer, Mask, Rect, Style, ellipse, rectangle};
    ///
    /// let mut canvas = IndexedBuffer::new(8, 8, 0)?;
    /// let area = Rect { x: 0, y: 0, width: 8, height: 8 };
    ///
    /// // A rectangle dragged past the top left corner.
    /// let shape = rectangle((-3, -3), (2, 1), Style::Fill).clip(area);
    /// let changed = canvas.fill_spans(shape, 1, None)?;
    /// assert_eq!(changed, Some(Rect { x: 0, y: 0, width: 3, height: 2 }));
    ///
    /// // The same rectangle again changes nothing.
    /// let shape = rectangle((-3, -3), (2, 1), Style::Fill).clip(area);
    /// assert_eq!(canvas.fill_spans(shape, 1, None)?, None);
    ///
    /// // A filled square painted only inside a circular selection.
    /// let selection = Mask::from_spans(8, 8, ellipse((2, 2), (6, 6), Style::Fill).clip(area))?;
    /// let square = rectangle((0, 0), (7, 7), Style::Fill).clip(area);
    /// let changed = canvas.fill_spans(square, 2, Some(&selection))?;
    /// assert_eq!(changed, Some(Rect { x: 2, y: 2, width: 5, height: 5 }));
    /// assert_eq!(canvas.get(0, 0), Some(1));
    /// assert_eq!(canvas.get(2, 2), Some(0));
    /// assert_eq!(canvas.get(4, 4), Some(2));
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn fill_spans(
        &mut self,
        spans: impl IntoIterator<Item = Span>,
        index: u8,
        mask: Option<&Mask>,
    ) -> Result<Option<Rect>, BufferError> {
        let (width, height) = (self.width(), self.height());
        let pixels = self.pixels_mut();
        fill(width, height, spans, mask, |i| match pixels.get_mut(i) {
            Some(pixel) if *pixel != index => {
                *pixel = index;
                true
            }
            _ => false,
        })
    }
}

impl RgbaBuffer {
    /// Sets every pixel of `spans` to `color`, and returns the smallest rectangle around the
    /// pixels that changed, or `None` if none did.
    ///
    /// The color replaces the pixel, alpha included, without blending. Otherwise this works
    /// like [`IndexedBuffer::fill_spans`]: pixels outside the buffer and outside `mask` are
    /// left out, and pixels that already hold `color` do not count as changed.
    ///
    /// # Errors
    ///
    /// Returns [`BufferError::SizeMismatch`] if `mask` has a different size than the
    /// buffer. Nothing is painted in that case.
    ///
    /// ```
    /// use octobit_core::{Rect, Rgba8, RgbaBuffer, Style, ellipse};
    ///
    /// let mut image = RgbaBuffer::new(4, 4, Rgba8::new(0, 0, 0, 0))?;
    /// let area = Rect { x: 0, y: 0, width: 4, height: 4 };
    /// let red = Rgba8::opaque(255, 0, 0);
    /// let changed = image.fill_spans(ellipse((1, 1), (5, 5), Style::Fill).clip(area), red, None)?;
    /// assert_eq!(changed, Some(Rect { x: 1, y: 1, width: 3, height: 3 }));
    /// assert_eq!(image.get(1, 1), Some(Rgba8::new(0, 0, 0, 0)));
    /// assert_eq!(image.get(3, 3), Some(red));
    /// # Ok::<(), octobit_core::BufferError>(())
    /// ```
    pub fn fill_spans(
        &mut self,
        spans: impl IntoIterator<Item = Span>,
        color: Rgba8,
        mask: Option<&Mask>,
    ) -> Result<Option<Rect>, BufferError> {
        let (width, height) = (self.width(), self.height());
        let bytes = self.as_bytes_mut();
        let color = [color.r, color.g, color.b, color.a];
        fill(width, height, spans, mask, |i| {
            match i.checked_mul(4).and_then(|at| bytes.get_mut(at..at + 4)) {
                Some(pixel) if *pixel != color => {
                    pixel.copy_from_slice(&color);
                    true
                }
                _ => false,
            }
        })
    }
}

/// Calls `set` with the offset of every pixel of `spans` inside a `width` x `height` buffer
/// and inside `mask`, and returns the smallest rectangle around the pixels for which `set`
/// returned `true`.
fn fill(
    width: u32,
    height: u32,
    spans: impl IntoIterator<Item = Span>,
    mask: Option<&Mask>,
    mut set: impl FnMut(usize) -> bool,
) -> Result<Option<Rect>, BufferError> {
    if mask.is_some_and(|m| (m.width(), m.height()) != (width, height)) {
        return Err(BufferError::SizeMismatch);
    }
    let selected = mask.map(Mask::as_bytes);
    // Left, top, right and bottom edge of the changes, inclusive.
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for span in spans {
        let Some((y, left, right)) = span.within(width, height) else {
            continue;
        };
        let row = y as usize * width as usize;
        let mut changed: Option<(u32, u32)> = None;
        for x in left..=right {
            let i = row + x as usize;
            if selected.is_some_and(|bytes| bytes.get(i) != Some(&1)) || !set(i) {
                continue;
            }
            changed = Some(changed.map_or((x, x), |(first, _)| (first, x)));
        }
        if let Some((first, last)) = changed {
            bounds = Some(bounds.map_or((first, y, last, y), |(l, t, r, b)| {
                (l.min(first), t.min(y), r.max(last), b.max(y))
            }));
        }
    }
    Ok(bounds.map(|(left, top, right, bottom)| Rect {
        x: left,
        y: top,
        width: right - left + 1,
        height: bottom - top + 1,
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::{Shape, Style, ellipse, polygon};

    fn span(y: i32, left: i32, right: i32) -> Span {
        Span { y, left, right }
    }

    #[test]
    fn spans_outside_the_buffer_change_nothing() {
        let mut buffer = IndexedBuffer::new(4, 3, 0).unwrap();
        let spans = [
            span(-1, 0, 3),
            span(3, 0, 3),
            span(0, -5, -1),
            span(0, 4, 9),
            span(1, 3, 2),
            span(i32::MIN, i32::MIN, i32::MAX),
        ];
        assert_eq!(buffer.fill_spans(spans, 1, None), Ok(None));
        assert_eq!(buffer, IndexedBuffer::new(4, 3, 0).unwrap());
        let spans = [span(1, i32::MIN, i32::MAX), span(2, -3, 0)];
        assert_eq!(
            buffer.fill_spans(spans, 1, None),
            Ok(Some(Rect {
                x: 0,
                y: 1,
                width: 4,
                height: 2
            }))
        );
        assert_eq!(buffer.pixels(), &[0, 0, 0, 0, 1, 1, 1, 1, 1, 0, 0, 0]);
    }

    #[test]
    fn a_mask_of_another_size_is_an_error() {
        let mut buffer = IndexedBuffer::new(4, 3, 0).unwrap();
        let mask = Mask::new(3, 4, Shape::Full).unwrap();
        let all = [span(0, 0, 9), span(1, 0, 9), span(2, 0, 9)];
        assert_eq!(
            buffer.fill_spans(all, 1, Some(&mask)),
            Err(BufferError::SizeMismatch)
        );
        assert_eq!(buffer, IndexedBuffer::new(4, 3, 0).unwrap());
        let mut image = RgbaBuffer::new(4, 3, Rgba8::opaque(0, 0, 0)).unwrap();
        let red = Rgba8::opaque(255, 0, 0);
        assert_eq!(
            image.fill_spans(all, red, Some(&mask)),
            Err(BufferError::SizeMismatch)
        );
        assert_eq!(
            image,
            RgbaBuffer::new(4, 3, Rgba8::opaque(0, 0, 0)).unwrap()
        );
    }

    #[test]
    fn rgba_replaces_alpha_too() {
        let mut image = RgbaBuffer::new(3, 1, Rgba8::opaque(9, 9, 9)).unwrap();
        let clear = Rgba8::new(0, 0, 0, 0);
        let changed = image.fill_spans([span(0, 1, 1)], clear, None).unwrap();
        assert_eq!(
            changed,
            Some(Rect {
                x: 1,
                y: 0,
                width: 1,
                height: 1
            })
        );
        assert_eq!(image.get(1, 0), Some(clear));
        assert_eq!(image.get(0, 0), Some(Rgba8::opaque(9, 9, 9)));
    }

    /// A buffer, a mask of the same size and some spans around them.
    fn case() -> impl Strategy<Value = (IndexedBuffer, Mask, Vec<Span>)> {
        (1u32..12, 1u32..12).prop_flat_map(|(w, h)| {
            let n = (w * h) as usize;
            (
                vec(0u8..3, n).prop_map(move |p| IndexedBuffer::from_pixels(w, h, p).unwrap()),
                vec(0u8..2, n).prop_map(move |b| Mask::from_bytes(w, h, b).unwrap()),
                vec((-3i32..15, -3i32..15, 0i32..10), 0..8)
                    .prop_map(|v| v.into_iter().map(|(y, l, n)| span(y, l, l + n)).collect()),
            )
        })
    }

    fn inside(rect: Option<Rect>, x: u32, y: u32) -> bool {
        rect.is_some_and(|r| x >= r.x && x - r.x < r.width && y >= r.y && y - r.y < r.height)
    }

    proptest! {
        #[test]
        fn only_spans_inside_the_mask_change_and_the_rect_bounds_them(
            (before, mask, spans) in case(),
            use_mask in any::<bool>(),
        ) {
            let mask = use_mask.then_some(&mask);
            let mut after = before.clone();
            let rect = after.fill_spans(spans.iter().copied(), 2, mask).unwrap();
            let painted: HashSet<(i32, i32)> = spans
                .iter()
                .flat_map(|s| (s.left..=s.right).map(move |x| (x, s.y)))
                .collect();
            let mut changed = Vec::new();
            for y in 0..before.height() {
                for x in 0..before.width() {
                    let hit = painted.contains(&(x as i32, y as i32))
                        && mask.is_none_or(|m| m.contains(x, y));
                    let expected = if hit { 2 } else { before.get(x, y).unwrap() };
                    prop_assert_eq!(after.get(x, y), Some(expected));
                    if after.get(x, y) != before.get(x, y) {
                        changed.push((x, y));
                    }
                }
            }
            // The rect is the bounding box of exactly the changed pixels.
            let expected = changed.iter().fold(None, |b: Option<(u32, u32, u32, u32)>, &(x, y)| {
                Some(b.map_or((x, y, x, y), |(l, t, r, bo)| (l.min(x), t.min(y), r.max(x), bo.max(y))))
            });
            prop_assert_eq!(rect, expected.map(|(l, t, r, b)| Rect { x: l, y: t, width: r - l + 1, height: b - t + 1 }));
            prop_assert!(changed.iter().all(|&(x, y)| inside(rect, x, y)));
        }

        #[test]
        fn rgba_matches_indexed(
            (before, mask, spans) in case(),
            use_mask in any::<bool>(),
        ) {
            let mask = use_mask.then_some(&mask);
            let colors = [Rgba8::opaque(0, 0, 0), Rgba8::new(10, 20, 30, 40), Rgba8::opaque(255, 0, 77)];
            let to_rgba = |b: &IndexedBuffer| {
                let bytes = b.pixels().iter().flat_map(|&p| {
                    let c = colors[p as usize];
                    [c.r, c.g, c.b, c.a]
                });
                RgbaBuffer::from_bytes(b.width(), b.height(), bytes.collect()).unwrap()
            };
            let mut indexed = before.clone();
            let mut rgba = to_rgba(&before);
            let a = indexed.fill_spans(spans.iter().copied(), 2, mask).unwrap();
            let b = rgba.fill_spans(spans.iter().copied(), colors[2], mask).unwrap();
            prop_assert_eq!(a, b);
            prop_assert_eq!(rgba, to_rgba(&indexed));
        }

        #[test]
        fn clipped_shapes_paint_like_unclipped_ones(
            w in 1u32..16,
            h in 1u32..16,
            a in (-20i32..30, -20i32..30),
            b in (-20i32..30, -20i32..30),
        ) {
            let area = Rect { x: 0, y: 0, width: w, height: h };
            for style in [Style::Outline, Style::Fill] {
                let mut clipped = IndexedBuffer::new(w, h, 0).unwrap();
                let mut whole = clipped.clone();
                let r1 = clipped.fill_spans(ellipse(a, b, style).clip(area), 1, None).unwrap();
                let r2 = whole.fill_spans(ellipse(a, b, style), 1, None).unwrap();
                prop_assert_eq!(r1, r2);
                prop_assert_eq!(&clipped, &whole);
                let points = [a, b, (a.0, b.1)];
                let r1 = clipped.fill_spans(polygon(&points, style).unwrap().clip(area), 2, None).unwrap();
                let r2 = whole.fill_spans(polygon(&points, style).unwrap(), 2, None).unwrap();
                prop_assert_eq!(r1, r2);
                prop_assert_eq!(&clipped, &whole);
            }
        }
    }
}
