//! A shape preview that lives in the document and changes by the pixels that differ between
//! two pointer moves.
//!
//! The preview keeps the painted pixels of the shape on screen as sorted spans, the original
//! value of every pixel it ever painted, read from the layer the first time, and nothing
//! else. A move paints the pixels of the new shape that the old one did not cover and gives
//! the others back their original value, in one [`Document::write_spans`] call, so it costs
//! about the pixels that change.
//!
//! The step of the drag must end as if the final shape had been drawn once. Two things can
//! differ after many moves, and both are fixed by taking the step back and drawing the shape
//! once in a new step:
//!
//! - The step crops a cel to the pixels it wrote that are not empty, including pixels of
//!   earlier previews that were given back. This is checked on pointer up: the bounds of
//!   every pixel painted with a color that is not empty must equal the bounds of the shape.
//! - The step records every move, so it grows with the drag. It is redrawn once it holds
//!   more than twice the pixels of the shape and 64 Ki more, which keeps it within a small
//!   multiple of one shape and costs each move a constant amount on average.
//!
//! On an indexed layer without a transparent index, pixels outside a cel cannot be given
//! back, so each move takes back the step and draws the shape again, as one write.
//!
//! The preview relies on the [`Tool`](crate::Tool) contract: during the drag only the tool
//! writes to the document. A pixel written by someone else may get back the value the
//! preview read before, at once or when a later move removes it, and taking back the step
//! drops such writes too.

use octobit_core::{BufferError, Change, Document, PixelFormat, Span};

use crate::paint::{Target, copy, merge};
use crate::{Context, ToolError};

/// Pixels the step may hold on top of twice the shape before it is redrawn.
const SLACK: u64 = 1 << 16;

/// The bounds of some pixels: left, top, right and bottom, all included.
type Bounds = (i32, i32, i32, i32);

/// A shape shown in the document during a drag.
#[derive(Debug, Clone)]
pub(crate) struct Preview {
    target: Target,
    /// Whether moves write only what changed. See the module docs.
    incremental: bool,
    /// Whether the color is empty, so painting never grows a cel.
    empty_ink: bool,
    /// The selected pixels on the canvas as sorted spans, or `None` to paint everywhere.
    selected: Option<Vec<Span>>,
    /// The painted pixels of the preview in the document, sorted.
    shown: Vec<Span>,
    /// The original values of the pixels the drag has painted.
    originals: Originals,
    /// The bounds of the pixels painted with the color since the step began.
    painted: Option<Bounds>,
    /// The pixels written since the step began.
    recorded: u64,
    /// Changes made to the document that no update has reported yet.
    pending: Vec<Change>,
}

impl Preview {
    /// Starts a preview for `target`, with the selection of `ctx`.
    pub(crate) fn new(ctx: &Context<'_>, target: Target) -> Result<Self, ToolError> {
        let doc = &*ctx.document;
        let (width, height) = (i64::from(doc.width()), i64::from(doc.height()));
        let selected = match ctx.selection.as_ref() {
            None => None,
            Some(selection) => {
                let (dx, dy) = (i64::from(selection.x()), i64::from(selection.y()));
                let mut spans = Vec::new();
                for span in selection.mask().spans() {
                    let y = i64::from(span.y) + dy;
                    let left = (i64::from(span.left) + dx).max(0);
                    let right = (i64::from(span.right) + dx).min(width - 1);
                    if !(0..height).contains(&y) || left > right {
                        continue;
                    }
                    // Inside the canvas, so every value fits in i32.
                    let (Ok(y), Ok(left), Ok(right)) =
                        (i32::try_from(y), i32::try_from(left), i32::try_from(right))
                    else {
                        continue;
                    };
                    spans.try_reserve(1).map_err(|_| too_large(doc))?;
                    spans.push(Span { y, left, right });
                }
                Some(spans)
            }
        };
        let transparent = doc.transparent_index();
        let pixel = target.pixel();
        let empty_ink = match target.format {
            PixelFormat::Indexed => pixel.first().copied() == transparent,
            _ => pixel.get(3) == Some(&0),
        };
        Ok(Self {
            target,
            incremental: target.format != PixelFormat::Indexed || transparent.is_some(),
            empty_ink,
            selected,
            shown: Vec::new(),
            originals: Originals::default(),
            painted: None,
            recorded: 0,
            pending: Vec::new(),
        })
    }

    /// Returns the changes no update has reported yet.
    pub(crate) fn take_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.pending)
    }

    /// Shows the shape `spans`, which lie on the canvas, inside the selection, in place of
    /// the last one. On an error the document shows the last shape, or none if memory runs
    /// out for putting it back, and the changes stay pending.
    pub(crate) fn show(&mut self, doc: &mut Document, spans: Vec<Span>) -> Result<(), ToolError> {
        let mut new = normalize(spans);
        if let Some(selected) = &self.selected {
            new = intersect(&new, selected).ok_or_else(|| too_large(doc))?;
        }
        if !self.incremental {
            return self.redraw(doc, new);
        }
        let removed = subtract(&self.shown, &new).ok_or_else(|| too_large(doc))?;
        let added = subtract(&new, &self.shown).ok_or_else(|| too_large(doc))?;
        if removed.is_empty() && added.is_empty() {
            return Ok(());
        }
        for &span in &added {
            self.originals.ensure(doc, &self.target, span)?;
        }
        let (spans, bytes) = self.bytes(doc, &removed, &added)?;
        let changes = doc.write_spans(self.target.layer, self.target.frame, &spans, &bytes)?;
        merge(&mut self.pending, changes);
        self.recorded = self.recorded.saturating_add(count(&spans));
        if !self.empty_ink {
            self.painted = union(self.painted, bounds(&added));
        }
        self.shown = new;
        if self.recorded > count(&self.shown).saturating_mul(2).saturating_add(SLACK) {
            self.redraw(doc, copy(&self.shown)?)?;
        }
        Ok(())
    }

    /// Makes the step hold what drawing the shown shape once gives, if it may not: nothing
    /// if the shape changes no pixel, and otherwise the cels of one write.
    pub(crate) fn finish(&mut self, doc: &mut Document) -> Result<(), ToolError> {
        if !self.incremental {
            return Ok(());
        }
        if self.unchanged() {
            let changes = doc.cancel_step()?;
            doc.begin_step();
            merge(&mut self.pending, changes);
            self.recorded = 0;
            self.painted = None;
        } else if !self.empty_ink && self.painted != bounds(&self.shown) {
            self.redraw(doc, copy(&self.shown)?)?;
        }
        Ok(())
    }

    /// Returns whether every pixel of the shape had the color before the drag.
    fn unchanged(&self) -> bool {
        let pixel = self.ink();
        self.shown.iter().all(|&span| {
            self.originals
                .get(span, pixel.len())
                .is_some_and(|kept| kept.chunks_exact(pixel.len()).all(|p| p == pixel))
        })
    }

    /// Returns the bytes of the color as the layer stores them: RGBA alpha 0 as zeros.
    fn ink(&self) -> &[u8] {
        if self.empty_ink && self.target.format == PixelFormat::Rgba {
            &[0; 4]
        } else {
            self.target.pixel()
        }
    }

    /// Takes back the step and draws `new` once in a new step. If that fails, it draws the
    /// last shape again.
    fn redraw(&mut self, doc: &mut Document, new: Vec<Span>) -> Result<(), ToolError> {
        let changes = doc.cancel_step()?;
        doc.begin_step();
        merge(&mut self.pending, changes);
        let last = std::mem::take(&mut self.shown);
        self.painted = None;
        self.recorded = 0;
        let drawn = self.draw(doc, new);
        if drawn.is_err() {
            // It was drawn before, so only running out of memory stops it.
            let _ = self.draw(doc, last);
        }
        drawn
    }

    /// Draws `new` in a step that holds nothing yet.
    fn draw(&mut self, doc: &mut Document, new: Vec<Span>) -> Result<(), ToolError> {
        let (spans, bytes) = self.bytes(doc, &[], &new)?;
        let changes = doc.write_spans(self.target.layer, self.target.frame, &spans, &bytes)?;
        merge(&mut self.pending, changes);
        self.recorded = count(&new);
        if !self.empty_ink {
            self.painted = bounds(&new);
        }
        self.shown = new;
        Ok(())
    }

    /// Returns the spans of `removed` and `added` in order, with their original values and
    /// the color.
    fn bytes(
        &self,
        doc: &Document,
        removed: &[Span],
        added: &[Span],
    ) -> Result<(Vec<Span>, Vec<u8>), ToolError> {
        let pixel = self.target.pixel();
        let bpp = pixel.len();
        let total = count(removed).saturating_add(count(added));
        let len = usize::try_from(total)
            .ok()
            .and_then(|n| n.checked_mul(bpp))
            .ok_or_else(|| too_large(doc))?;
        let mut spans = Vec::new();
        let mut bytes = Vec::new();
        spans
            .try_reserve_exact(removed.len() + added.len())
            .map_err(|_| too_large(doc))?;
        bytes.try_reserve_exact(len).map_err(|_| too_large(doc))?;
        let (mut r, mut a) = (removed.iter().peekable(), added.iter().peekable());
        loop {
            let take_removed = match (r.peek(), a.peek()) {
                (Some(x), Some(y)) => (x.y, x.left) < (y.y, y.left),
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if take_removed {
                let Some(&span) = r.next() else { break };
                let original = self
                    .originals
                    .get(span, bpp)
                    .ok_or_else(|| too_large(doc))?;
                bytes.extend_from_slice(original);
                spans.push(span);
            } else {
                let Some(&span) = a.next() else { break };
                for _ in span.left..=span.right {
                    bytes.extend_from_slice(pixel);
                }
                spans.push(span);
            }
        }
        Ok((spans, bytes))
    }
}

/// The values of a layer before the drag painted it: for each row of the canvas, a run of
/// pixels from its first column, empty if the row has none. No rows at all before the first
/// run.
#[derive(Debug, Clone, Default)]
struct Originals {
    rows: Vec<(i32, Vec<u8>)>,
}

impl Originals {
    /// Reads the pixels of `span` from the layer if they are not kept yet. A row's run grows
    /// by at least its own length, so each pixel is copied a few times at most.
    ///
    /// Pixels the drag has painted are always kept, and during the drag only the tool
    /// writes, so a pixel read here that the drag has not painted holds its value from
    /// before the drag.
    fn ensure(&mut self, doc: &Document, target: &Target, span: Span) -> Result<(), ToolError> {
        let last = i32::try_from(doc.width()).unwrap_or(i32::MAX) - 1;
        let bpp = target.pixel().len();
        if self.rows.is_empty() {
            let height = usize::try_from(doc.height()).unwrap_or(usize::MAX);
            self.rows
                .try_reserve_exact(height)
                .map_err(|_| too_large(doc))?;
            self.rows.resize(height, (0, Vec::new()));
        }
        let row = usize::try_from(span.y).ok();
        let Some((start, kept)) = row.and_then(|y| self.rows.get_mut(y)) else {
            // The spans lie on the canvas, so this never happens.
            return Err(BufferError::OutOfBounds { x: 0, y: 0 }.into());
        };
        if kept.is_empty() {
            *kept = target.read_run(doc, span.y, span.left, span.right)?;
            *start = span.left;
            return Ok(());
        }
        let len = i32::try_from(kept.len() / bpp).unwrap_or(i32::MAX);
        let end = *start + len - 1;
        if span.left >= *start && span.right <= end {
            return Ok(());
        }
        let from = if span.left < *start {
            span.left.min(*start - len).max(0)
        } else {
            *start
        };
        let to = if span.right > end {
            span.right.max(end + len).min(last)
        } else {
            end
        };
        let mut bytes = Vec::new();
        let size = usize::try_from(to - from + 1).unwrap_or(0) * bpp;
        bytes.try_reserve_exact(size).map_err(|_| too_large(doc))?;
        if from < *start {
            bytes.extend(target.read_run(doc, span.y, from, *start - 1)?);
        }
        bytes.extend_from_slice(kept);
        if to > end {
            bytes.extend(target.read_run(doc, span.y, end + 1, to)?);
        }
        *start = from;
        *kept = bytes;
        Ok(())
    }

    /// Returns the kept values of `span`.
    fn get(&self, span: Span, bpp: usize) -> Option<&[u8]> {
        let (start, kept) = self.rows.get(usize::try_from(span.y).ok()?)?;
        let from = usize::try_from(span.left - start).ok()?;
        let to = usize::try_from(span.right - start).ok()? + 1;
        kept.get(from * bpp..to * bpp)
    }
}

/// The error for a list that does not fit in memory.
fn too_large(doc: &Document) -> ToolError {
    BufferError::TooLarge {
        width: doc.width(),
        height: doc.height(),
    }
    .into()
}

/// Returns the number of pixels in `spans`.
fn count(spans: &[Span]) -> u64 {
    spans.iter().map(Span::len).fold(0, u64::saturating_add)
}

/// Returns the bounds of `spans`, or `None` if there are none.
fn bounds(spans: &[Span]) -> Option<Bounds> {
    spans
        .iter()
        .fold(None, |b, s| union(b, Some((s.left, s.y, s.right, s.y))))
}

/// Returns the bounds around both.
fn union(a: Option<Bounds>, b: Option<Bounds>) -> Option<Bounds> {
    match (a, b) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))),
        (a, None) => a,
        (None, b) => b,
    }
}

/// Sorts `spans` by row and column and joins spans that overlap or touch.
pub(crate) fn normalize(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_unstable_by_key(|s| (s.y, s.left));
    spans.dedup_by(|next, last| {
        let joins = last.y == next.y && i64::from(next.left) <= i64::from(last.right) + 1;
        if joins {
            last.right = last.right.max(next.right);
        }
        joins
    });
    spans
}

/// Returns the pixels of `a` that are not in `b`. Both are sorted and do not overlap.
/// `None` if memory runs out.
pub(crate) fn subtract(a: &[Span], b: &[Span]) -> Option<Vec<Span>> {
    let mut out = Vec::new();
    let mut j = 0;
    for &span in a {
        j += b
            .get(j..)?
            .partition_point(|s| (s.y, s.right) < (span.y, span.left));
        let mut left = span.left;
        for cut in b
            .get(j..)?
            .iter()
            .take_while(|s| s.y == span.y && s.left <= span.right)
        {
            if cut.left > left {
                out.try_reserve(1).ok()?;
                out.push(Span {
                    y: span.y,
                    left,
                    right: cut.left - 1,
                });
            }
            left = left.max(cut.right.saturating_add(1));
        }
        if left <= span.right {
            out.try_reserve(1).ok()?;
            out.push(Span { left, ..span });
        }
    }
    Some(out)
}

/// Returns the pixels in both `a` and `b`. Both are sorted and do not overlap. `None` if
/// memory runs out.
pub(crate) fn intersect(a: &[Span], b: &[Span]) -> Option<Vec<Span>> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while let (Some(&x), Some(&y)) = (a.get(i), b.get(j)) {
        if (x.y, x.right) < (y.y, y.left) {
            i += 1;
        } else if (y.y, y.right) < (x.y, x.left) {
            // Skip every span of `b` before `x` at once: a selection may have many.
            j += b
                .get(j..)?
                .partition_point(|s| (s.y, s.right) < (x.y, x.left));
        } else {
            out.try_reserve(1).ok()?;
            out.push(Span {
                y: x.y,
                left: x.left.max(y.left),
                right: x.right.min(y.right),
            });
            if x.right < y.right {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    fn pixels(spans: &[Span]) -> Vec<(i32, i32)> {
        spans
            .iter()
            .flat_map(|s| (s.left..=s.right).map(move |x| (x, s.y)))
            .collect()
    }

    fn sorted(spans: &[Span]) -> bool {
        spans
            .windows(2)
            .all(|w| (w[0].y, w[0].right + 1) < (w[1].y, w[1].left))
    }

    fn spans() -> impl Strategy<Value = Vec<Span>> {
        vec((0i32..6, 0i32..20, 0i32..5), 0..12).prop_map(|v| {
            normalize(
                v.into_iter()
                    .map(|(y, left, len)| Span {
                        y,
                        left,
                        right: left + len,
                    })
                    .collect(),
            )
        })
    }

    proptest! {
        #[test]
        fn set_operations_match_pixel_sets(a in spans(), b in spans()) {
            prop_assert!(sorted(&a) && sorted(&b));
            let (pa, pb) = (pixels(&a), pixels(&b));
            let minus = subtract(&a, &b).unwrap();
            let both = intersect(&a, &b).unwrap();
            prop_assert!(sorted(&minus) || minus.windows(2).all(|w| (w[0].y, w[0].right) < (w[1].y, w[1].left)));
            prop_assert!(both.windows(2).all(|w| (w[0].y, w[0].right) < (w[1].y, w[1].left)));
            let want_minus: Vec<_> = pa.iter().copied().filter(|p| !pb.contains(p)).collect();
            let want_both: Vec<_> = pa.iter().copied().filter(|p| pb.contains(p)).collect();
            prop_assert_eq!(pixels(&minus), want_minus);
            prop_assert_eq!(pixels(&both), want_both);
        }
    }

    #[test]
    fn the_step_stays_within_a_few_shapes() {
        use octobit_core::{Place, Rgba8, Style, ellipse};

        use crate::Color;
        use crate::paint::Ink;

        let mut doc = Document::new(300, 300).unwrap();
        let layer = doc.add_layer("l", Place::Top, PixelFormat::Rgba).unwrap();
        let mut selection = None;
        let red = Color::Rgba(Rgba8::opaque(255, 0, 0));
        let ctx = Context::new(&mut doc, layer, 0, red, &mut selection);
        let target = Target::new(&ctx, Ink::Color).unwrap();
        let mut preview = Preview::new(&ctx, target).unwrap();
        doc.begin_step();
        let mut redrawn = 0;
        for i in 0..60 {
            let to = if i % 2 == 0 {
                (290, 290)
            } else {
                (20 + i, 20 + i)
            };
            let area = octobit_core::Rect {
                x: 0,
                y: 0,
                width: 300,
                height: 300,
            };
            let spans = ellipse((5, 5), to, Style::Fill).clip(area).collect();
            let before = preview.recorded;
            preview.show(&mut doc, spans).unwrap();
            let shape = count(&preview.shown);
            assert!(preview.recorded <= shape * 2 + SLACK, "move {i}");
            if preview.recorded == shape && before > 0 {
                redrawn += 1;
            }
        }
        assert!(redrawn >= 5, "redrawn {redrawn} times");
        doc.end_step();
    }

    #[test]
    fn normalize_joins_touching_spans() {
        let s = |y, left, right| Span { y, left, right };
        let out = normalize(vec![
            s(1, 4, 5),
            s(0, 3, 3),
            s(1, 0, 3),
            s(0, 0, 1),
            s(1, 9, 9),
        ]);
        assert_eq!(out, [s(0, 0, 1), s(0, 3, 3), s(1, 0, 5), s(1, 9, 9)]);
        assert_eq!(normalize(Vec::new()), []);
    }
}
