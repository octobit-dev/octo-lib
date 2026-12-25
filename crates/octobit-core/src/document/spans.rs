//! Writing pixels into spans of rows, so that scattered pixels cost only themselves.

use super::change::Changes;
use super::model::at;
use super::{CelData, Change, Document, DocumentError, LayerId, Touched, position};
use crate::history::Edit;
use crate::image::{self, Area};
use crate::{BufferError, Image, ImageId, PixelFormat, Rect, Span};

/// A checked span write.
struct SpanWrite<'a> {
    layer: LayerId,
    frame: usize,
    format: PixelFormat,
    spans: &'a [Span],
    /// The pixels of the spans, one after another, RGBA alpha 0 stored as zeros.
    data: &'a [u8],
    /// The number of pixels in the spans.
    total: usize,
    /// The canvas bounds of the written pixels that are not empty, if any.
    content: Option<Area>,
}

impl SpanWrite<'_> {
    /// Returns each span with its pixels.
    fn pieces(&self) -> impl Iterator<Item = (Span, &[u8])> {
        let bpp = self.format.bytes_per_pixel();
        let mut rest = self.data;
        self.spans.iter().map_while(move |&span| {
            let len = usize::try_from(span.len()).ok()?.checked_mul(bpp)?;
            let (bytes, tail) = rest.split_at_checked(len)?;
            rest = tail;
            Some((span, bytes))
        })
    }
}

impl Document {
    /// Writes pixels into `spans` of a layer in one frame: one byte per pixel on an indexed
    /// layer, an index as for [`write_indexed`](Self::write_indexed), four on an RGBA layer,
    /// as for [`write_rgba`](Self::write_rgba). `bytes` holds the pixels of each span from
    /// left to right, span after span. The spans lie on the canvas, sorted by row and then
    /// by column, and do not overlap.
    ///
    /// Use it for scattered pixels, for example where a shape preview changes between two
    /// pointer moves: it costs and records only the pixels of the spans, where a masked
    /// write records their bounding rectangle. Cels grow and are created as with
    /// [`write_indexed`](Self::write_indexed), and no spans change nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::InvalidSpan`] for the first span that is empty, reaches
    /// outside the canvas or does not come after the span before it,
    /// [`DocumentError::Buffer`] if `bytes` does not hold the pixels of the spans, and
    /// otherwise the errors of [`write_indexed`](Self::write_indexed) and
    /// [`write_rgba`](Self::write_rgba), except [`DocumentError::FormatMismatch`]: the
    /// layer's format decides the size of a pixel.
    ///
    /// ```
    /// use octobit_core::{Document, PixelFormat, Place, Rect, Span};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// let red = [255, 0, 0, 255];
    ///
    /// // Two pixels in opposite corners, written and undone as one step.
    /// let spans = [Span { y: 0, left: 0, right: 0 }, Span { y: 7, left: 7, right: 7 }];
    /// doc.write_spans(ink, 0, &spans, &red.repeat(2))?;
    /// let corner = doc.read_rgba(ink, 0, Rect { x: 7, y: 7, width: 1, height: 1 })?;
    /// assert_eq!(corner.as_bytes(), &red);
    ///
    /// doc.undo()?;
    /// assert!(doc.layer(ink).and_then(|l| l.cel(0)).is_none());
    /// # Ok::<(), octobit_core::DocumentError>(())
    /// ```
    pub fn write_spans(
        &mut self,
        layer: LayerId,
        frame: usize,
        spans: &[Span],
        bytes: &[u8],
    ) -> Result<Vec<Change>, DocumentError> {
        let format = self.check_writable(layer)?;
        self.check_frame(frame)?;
        let canvas = self.model.canvas();
        let mut total: usize = 0;
        let mut previous: Option<Span> = None;
        for &span in spans {
            let inside = span.left >= 0
                && span.left <= span.right
                && span.y >= 0
                && i64::from(span.right) < canvas.width
                && i64::from(span.y) < canvas.height;
            let ordered = previous.is_none_or(|p| (p.y, p.right) < (span.y, span.left));
            if !inside || !ordered {
                return Err(DocumentError::InvalidSpan(span));
            }
            // Disjoint spans on the canvas hold at most 64 Mi pixels.
            total = total.saturating_add(usize::try_from(span.len()).unwrap_or(usize::MAX));
            previous = Some(span);
        }
        let bpp = format.bytes_per_pixel();
        let expected = total.saturating_mul(bpp);
        if bytes.len() != expected {
            return Err(BufferError::LengthMismatch {
                expected,
                actual: bytes.len(),
            }
            .into());
        }
        if spans.is_empty() {
            return Ok(Vec::new());
        }
        let too_large = BufferError::TooLarge {
            width: u32::try_from(total).unwrap_or(u32::MAX),
            height: 1,
        };
        let data = self.checked_values(format, bytes, None, too_large)?;
        let transparent = self.model.transparent;
        let mut write = SpanWrite {
            layer,
            frame,
            format,
            spans,
            data: &data,
            total,
            content: None,
        };
        let mut content = Area::new(0, 0, 0, 0);
        for (span, pixels) in write.pieces() {
            let filled = |p: &[u8]| !image::is_empty_pixel(format, p, transparent);
            let first = pixels.chunks_exact(bpp).position(filled);
            let last = pixels.chunks_exact(bpp).rposition(filled);
            if let (Some(first), Some(last)) = (first, last) {
                // Both are below the span length, which fits in i64.
                let (first, last) = (first as i64, last as i64);
                let x = i64::from(span.left) + first;
                content = content.union(Area::new(x, i64::from(span.y), last - first + 1, 1));
            }
        }
        write.content = (!content.is_empty()).then_some(content);
        match self.model.pixels(layer).and_then(|p| p.cel(frame)) {
            Some((cel, _)) => self.spans_into(cel, &write),
            None => self.spans_new(&write),
        }
    }

    /// Writes spans into a frame without a cel: a new cel around the written pixels that
    /// are not empty.
    fn spans_new(&mut self, write: &SpanWrite<'_>) -> Result<Vec<Change>, DocumentError> {
        let Some(content) = write.content else {
            return Ok(Vec::new());
        };
        let no_empty = write.format == PixelFormat::Indexed && self.model.transparent.is_none();
        if no_empty && i128::try_from(write.total).ok() != Some(content.pixels()) {
            return Err(DocumentError::NoTransparentIndex);
        }
        self.check_ids(2)?;
        let (width, height) = content.size()?;
        let mut image = Image::filled(write.format, width, height, self.model.empty_byte())?;
        let bpp = write.format.bytes_per_pixel();
        let target = image.bytes_mut();
        for (span, pixels) in write.pieces() {
            let Some((at, from, to)) = overlap(span, content) else {
                continue;
            };
            let (Ok(row), Ok(at), Ok(from), Ok(to)) = (
                usize::try_from(i64::from(span.y) - content.y),
                usize::try_from(at - content.x),
                usize::try_from(from),
                usize::try_from(to),
            ) else {
                continue;
            };
            let start = (row * width as usize + at) * bpp;
            let len = (to - from) * bpp;
            if let (Some(dst), Some(src)) = (
                target.get_mut(start..start + len),
                pixels.get(from * bpp..to * bpp),
            ) {
                dst.copy_from_slice(src);
            }
        }
        let (x, y) = position(content)?;
        let id = ImageId::new(self.new_id()?);
        let cel = CelData::new(self.new_id()?, id, x, y);
        self.make_room(1, 0, 0)?;
        let mut changes = Changes::default();
        let own = self.begin_write();
        let set = Edit::SetCel {
            layer: write.layer,
            frame: write.frame,
            cel: Some(cel),
            image: Some((id, image)),
        };
        self.record(set, &mut changes);
        let full = Area::new(0, 0, content.width, content.height);
        let touched = Touched {
            original: Area::new(0, 0, 0, 0),
            written: full,
        };
        self.touched.insert((write.layer, id), touched);
        self.end_write(own);
        Ok(changes.into_vec())
    }

    /// Writes spans into the image of an existing cel, growing it if needed. Only the part
    /// of each span from its first to its last changed pixel is recorded.
    fn spans_into(
        &mut self,
        cel: CelData,
        write: &SpanWrite<'_>,
    ) -> Result<Vec<Change>, DocumentError> {
        let layer = write.layer;
        let pixels = self.pixels(layer)?;
        let current = pixels.images.get(&cel.image).ok_or(DocumentError::NoCel {
            layer,
            frame: write.frame,
        })?;
        let bounds = at(cel, current);
        let before = self
            .touched
            .get(&(layer, cel.image))
            .copied()
            .unwrap_or(Touched {
                original: current.area_at(0, 0),
                written: Area::new(0, 0, 0, 0),
            });

        let grow = match write.content {
            Some(content) if !bounds.contains(content) => {
                // Without empty pixels, the old image and the spans must cover the grown
                // image.
                let covers = |exact: Area| {
                    let outside: i128 = write
                        .spans
                        .iter()
                        .map(|&span| {
                            let all = i128::from(span.len());
                            let inside = overlap(span, bounds).map_or(0, |(_, from, to)| to - from);
                            all - i128::from(inside)
                        })
                        .sum();
                    exact.pixels() == bounds.pixels() + outside
                };
                Some(self.grow(cel, bounds, layer, write.format, content, covers)?)
            }
            _ => None,
        };
        let area = grow.as_ref().map_or(bounds, |(area, _)| *area);

        // The changed part of each span inside the image, in the image's coordinates after
        // growing, with its new pixels.
        let bpp = write.format.bytes_per_pixel();
        let empty = [self.model.empty_byte(), 0, 0, 0];
        let empty = match write.format {
            PixelFormat::Indexed => &empty[..1],
            PixelFormat::Rgba => &[0; 4][..],
        };
        let old_bytes = current.bytes();
        let old = |x: i64, y: i64| -> &[u8] {
            if x < bounds.x || x >= bounds.right() || y < bounds.y || y >= bounds.bottom() {
                return empty;
            }
            usize::try_from((y - bounds.y) * bounds.width + x - bounds.x)
                .ok()
                .and_then(|i| old_bytes.get(i * bpp..(i + 1) * bpp))
                .unwrap_or(empty)
        };
        let too_large = || BufferError::TooLarge {
            width: u32::try_from(write.total).unwrap_or(u32::MAX),
            height: 1,
        };
        let mut runs: Vec<Rect> = Vec::new();
        let mut bytes: Vec<u8> = Vec::new();
        for (span, pixels) in write.pieces() {
            let Some((_, from, to)) = overlap(span, area) else {
                continue;
            };
            let (y, left) = (i64::from(span.y), i64::from(span.left));
            let new = |i: i64| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| pixels.get(i * bpp..(i + 1) * bpp))
            };
            let differs = |i: &i64| new(*i).is_some_and(|p| p != old(left + i, y));
            let (Some(first), Some(last)) =
                ((from..to).find(differs), (from..to).rev().find(differs))
            else {
                continue;
            };
            let (Ok(x), Ok(row), Ok(width), Ok(start), Ok(end)) = (
                u32::try_from(left + first - area.x),
                u32::try_from(y - area.y),
                u32::try_from(last - first + 1),
                usize::try_from(first),
                usize::try_from(last + 1),
            ) else {
                continue;
            };
            let Some(changed) = pixels.get(start * bpp..end * bpp) else {
                continue;
            };
            runs.try_reserve(1).map_err(|_| too_large())?;
            bytes.try_reserve(changed.len()).map_err(|_| too_large())?;
            runs.push(Rect {
                x,
                y: row,
                width,
                height: 1,
            });
            bytes.extend_from_slice(changed);
        }
        if runs.is_empty() && grow.is_none() {
            return Ok(Vec::new());
        }

        self.make_room(2, 0, 0)?;
        let mut changes = Changes::default();
        let own = self.begin_write();
        let mut touched = before;
        if let Some((grown, blank)) = grow {
            let relative = grown.offset(-bounds.x, -bounds.y);
            let resize = Edit::Resize {
                layer,
                image: cel.image,
                area: relative,
                buffer: crate::history::Buffer::Blank(blank),
            };
            self.record(resize, &mut changes);
            touched = touched.resized(relative);
        }
        if !runs.is_empty() {
            let edit = Edit::Runs {
                layer,
                image: cel.image,
                runs,
                bytes,
            };
            self.record(edit, &mut changes);
        }
        if let Some(content) = write.content {
            let after = Touched {
                written: touched.written.union(content.offset(-area.x, -area.y)),
                ..touched
            };
            if after.target() != touched.target()
                && let Ok(pixels) = self.pixels(layer)
            {
                changes.extend(
                    pixels
                        .showing(cel.image)
                        .map(|(frame, _)| Change::Cel { layer, frame }),
                );
            }
            touched = after;
        }
        self.touched.insert((layer, cel.image), touched);
        self.end_write(own);
        Ok(changes.into_vec())
    }
}

/// Returns the part of `span` inside `area`: its first column on the canvas, and the range
/// of its pixels from the start of the span, or `None` if nothing is inside.
fn overlap(span: Span, area: Area) -> Option<(i64, i64, i64)> {
    let y = i64::from(span.y);
    if y < area.y || y >= area.bottom() {
        return None;
    }
    let left = i64::from(span.left);
    let from = left.max(area.x);
    let to = (i64::from(span.right) + 1).min(area.right());
    (from < to).then_some((from, from - left, to - left))
}
