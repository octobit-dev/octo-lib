//! Erasing the selected pixels of a cel, or all of them.

use octobit_core::{
    BufferError, Cel, Change, Document, DocumentError, LayerId, Mask, PixelFormat, Rect, Selection,
    Span,
};

/// The bytes history keeps for a run of pixels besides the pixels: its rectangle.
const RUN_BYTES: u64 = 16;

/// A checked write of empty pixels into one cel.
#[derive(Debug)]
pub(crate) struct Clear {
    layer: LayerId,
    frame: usize,
    format: PixelFormat,
    area: Area,
    /// Empty pixels for the whole area.
    bytes: Vec<u8>,
}

/// The pixels to erase, in the form that history keeps in fewer bytes.
#[derive(Debug, PartialEq, Eq)]
enum Area {
    /// The pixels of the mask in a rectangle, or all of them.
    Rect(Rect, Option<Mask>),
    /// Runs of pixels, for a selection with little in the rectangle around it.
    Spans(Vec<Span>),
}

impl Clear {
    /// Checks the layer and plans to erase its pixels in `frame` that are on the canvas and
    /// in `selection`, or all on the canvas without one. `None` if there are none.
    pub(crate) fn new(
        doc: &Document,
        selection: Option<&Selection>,
        id: LayerId,
        frame: usize,
    ) -> Result<Option<Self>, DocumentError> {
        let layer = doc.layer(id).ok_or(DocumentError::UnknownLayer(id))?;
        let format = layer.format().ok_or(DocumentError::NotPixelLayer(id))?;
        if layer.locked() {
            return Err(DocumentError::Locked(id));
        }
        let empty = match format {
            PixelFormat::Rgba => 0,
            _ => doc
                .transparent_index()
                .ok_or(DocumentError::NoTransparentIndex)?,
        };
        // Pixels outside the cel are empty already.
        let rect = layer
            .cel(frame)
            .and_then(|cel| overlap(doc, selection, &cel));
        let Some(rect) = rect else {
            return Ok(None);
        };
        let bpp = format.bytes_per_pixel();
        let area = match selection {
            None => Area::Rect(rect, None),
            Some(selection) => match runs(selection, rect, bpp)? {
                Some(spans) => Area::Spans(spans),
                None => Area::Rect(rect, Some(selection.to_mask(rect)?)),
            },
        };
        let pixels = match &area {
            Area::Rect(rect, _) => u64::from(rect.width) * u64::from(rect.height),
            Area::Spans(spans) => spans.iter().map(Span::len).sum(),
        };
        let len = usize::try_from(pixels)
            .ok()
            .and_then(|pixels| pixels.checked_mul(bpp))
            .ok_or_else(|| too_large(rect))?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| too_large(rect))?;
        bytes.resize(len, empty);
        Ok(Some(Self {
            layer: id,
            frame,
            format,
            area,
            bytes,
        }))
    }

    /// Erases the pixels.
    pub(crate) fn write(&self, doc: &mut Document) -> Result<Vec<Change>, DocumentError> {
        let (layer, frame, bytes) = (self.layer, self.frame, &self.bytes);
        match (&self.area, self.format) {
            (Area::Spans(spans), _) => doc.write_spans(layer, frame, spans, bytes),
            (Area::Rect(rect, mask), PixelFormat::Rgba) => {
                doc.write_rgba(layer, frame, *rect, bytes, mask.as_ref())
            }
            (Area::Rect(rect, mask), _) => {
                doc.write_indexed(layer, frame, *rect, bytes, mask.as_ref())
            }
        }
    }
}

fn too_large(rect: Rect) -> BufferError {
    BufferError::TooLarge {
        width: rect.width,
        height: rect.height,
    }
}

/// Returns the canvas rectangle in which pixels of `cel` can be selected, or `None` if there
/// are none. Without a selection every pixel counts as selected.
fn overlap(doc: &Document, selection: Option<&Selection>, cel: &Cel<'_>) -> Option<Rect> {
    let (x, y, width, height) = match selection {
        Some(selection) => selection.bounds()?,
        None => (0, 0, doc.width(), doc.height()),
    };
    // Returns the first position and the length that the three share on one axis.
    let shared = |size: u32, (a, a_len): (i32, u32), (b, b_len): (i32, u32)| {
        let end = |start: i32, len: u32| i64::from(start) + i64::from(len);
        let from = a.max(b).max(0);
        let to = i64::from(size).min(end(a, a_len)).min(end(b, b_len));
        let len = u32::try_from(to - i64::from(from))
            .ok()
            .filter(|&l| l > 0)?;
        Some((u32::try_from(from).ok()?, len))
    };
    let (x, width) = shared(doc.width(), (x, width), (cel.x(), cel.width()))?;
    let (y, height) = shared(doc.height(), (y, height), (cel.y(), cel.height()))?;
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

/// Returns the runs of selected pixels in `rect`, or `None` if history keeps the whole
/// rectangle in as few bytes.
fn runs(selection: &Selection, rect: Rect, bpp: usize) -> Result<Option<Vec<Span>>, BufferError> {
    let bpp = bpp as u64;
    let whole = u64::from(rect.width) * u64::from(rect.height) * bpp;
    let (left, top) = (i64::from(rect.x), i64::from(rect.y));
    let right = left + i64::from(rect.width) - 1;
    let bottom = top + i64::from(rect.height);
    let (dx, dy) = (i64::from(selection.x()), i64::from(selection.y()));
    let mut spans = Vec::new();
    let mut cost = 0;
    for span in selection.mask().spans() {
        let y = i64::from(span.y) + dy;
        if y >= bottom {
            break;
        }
        let from = (i64::from(span.left) + dx).max(left);
        let to = (i64::from(span.right) + dx).min(right);
        if y < top || from > to {
            continue;
        }
        // The canvas is at most 65535 on a side, so every value fits.
        let (Ok(y), Ok(left), Ok(right)) =
            (i32::try_from(y), i32::try_from(from), i32::try_from(to))
        else {
            continue;
        };
        let run = Span { y, left, right };
        cost += run.len() * bpp + RUN_BYTES;
        if cost >= whole {
            return Ok(None);
        }
        spans.try_reserve(1).map_err(|_| too_large(rect))?;
        spans.push(run);
    }
    Ok(Some(spans))
}

#[cfg(test)]
mod tests {
    use super::*;
    use octobit_core::{Place, Style, rectangle};

    fn dots(points: &[(i32, i32)]) -> Selection {
        Selection::from_spans(points.iter().map(|&(x, y)| Span {
            y,
            left: x,
            right: x,
        }))
        .unwrap()
    }

    /// The runs of `selection` in a rectangle of 8 x 8 pixels at (2, 2).
    fn in_rect(selection: &Selection, bpp: usize) -> Option<Vec<(i32, i32, i32)>> {
        let rect = Rect {
            x: 2,
            y: 2,
            width: 8,
            height: 8,
        };
        let spans = runs(selection, rect, bpp).unwrap()?;
        Some(spans.iter().map(|s| (s.y, s.left, s.right)).collect())
    }

    #[test]
    fn runs_are_cut_to_the_rectangle() {
        let mut selection = dots(&[(-5, 3), (1, 1), (2, 2), (9, 9), (10, 9), (3, 40)]);
        assert_eq!(in_rect(&selection, 4), Some(vec![(2, 2, 2), (9, 9, 9)]));
        let row = Selection::from_spans(rectangle((-3, 4), (30, 4), Style::Fill)).unwrap();
        selection.union(&row).unwrap();
        assert_eq!(
            in_rect(&selection, 4),
            Some(vec![(2, 2, 2), (4, 2, 9), (9, 9, 9)])
        );
        assert_eq!(in_rect(&dots(&[(0, 5), (20, 5)]), 4), Some(vec![]));
    }

    #[test]
    fn the_rectangle_wins_when_runs_cost_as_much() {
        // 64 bytes for the rectangle and 17 for each pixel.
        assert!(in_rect(&dots(&[(2, 2), (4, 2), (6, 2)]), 1).is_some());
        assert!(in_rect(&dots(&[(2, 2), (4, 2), (6, 2), (8, 2)]), 1).is_none());
        // 256 bytes, with 8 rows of 16 + 4 * 4 bytes: a tie.
        let half = Selection::from_spans(rectangle((2, 2), (5, 9), Style::Fill)).unwrap();
        assert!(in_rect(&half, 4).is_none());
    }

    #[test]
    fn two_far_pixels_are_two_runs() {
        let mut doc = Document::new(64, 64).unwrap();
        let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
        let all = Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        };
        doc.write_rgba(ink, 0, all, &[255; 64 * 64 * 4], None)
            .unwrap();
        let corners = dots(&[(0, 0), (63, 63)]);
        let clear = Clear::new(&doc, Some(&corners), ink, 0).unwrap().unwrap();
        assert!(matches!(&clear.area, Area::Spans(spans) if spans.len() == 2));
        assert_eq!(clear.bytes.len(), 8);
        // Without a selection there is no mask to build.
        let clear = Clear::new(&doc, None, ink, 0).unwrap().unwrap();
        assert_eq!(clear.area, Area::Rect(all, None));
    }
}
