//! What one editor call changed.

use std::collections::{BTreeMap, HashSet};

use octobit_core::{Change, DocumentError, Rect};

/// What one call to an [`Editor`](crate::Editor) changed, for the shell to redraw.
///
/// Every call that can change something returns one. A shell redraws the rectangles in
/// [`changes`](Self::changes) and refreshes the panels whose flag is set; nothing else
/// changed. Edits queued during a stroke are reported by the call that ends the stroke,
/// usually pointer up or cancel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Events {
    /// What changed in the document, merged as one [`Document`](octobit_core::Document)
    /// edit reports it: each change once per layer and frame, with the pixel rectangles of
    /// one layer and frame joined into one.
    pub changes: Vec<Change>,
    /// Whether the selection changed.
    pub selection: bool,
    /// Whether a step was added, undone, redone or dropped, so a history panel or a
    /// modified marker should refresh. [`can_undo`](crate::Editor::can_undo) and
    /// [`can_redo`](crate::Editor::can_redo) can only change when this is set.
    pub history: bool,
    /// Whether the tool was set.
    pub tool: bool,
    /// Whether the active layer changed, by a command or because an edit or undo removed
    /// it.
    pub layer: bool,
    /// Whether the active frame changed: its index, because an edit, undo or redo added,
    /// removed or moved frames before it, or the frame itself, because it was removed.
    pub frame: bool,
    /// Whether [`color`](crate::Editor::color) changed, or the stored color of the other
    /// format, which [`set_color`](crate::Editor::set_color) sets. A new active layer of
    /// the other format changes the color too.
    pub color: bool,
    /// Queued edits that failed when they were applied after the stroke, in queue order,
    /// each with the id [`edit`](crate::Editor::edit) returned for it. Each was taken back
    /// and left nothing behind.
    pub failed: Vec<(u64, DocumentError)>,
}

impl Events {
    /// Returns whether nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Merges changes so each comes once, at its first place, with the rectangles of one layer
/// and frame joined into one.
pub(crate) fn merge(changes: Vec<Change>) -> Vec<Change> {
    if changes.len() < 2 {
        return changes;
    }
    let mut out: Vec<Change> = Vec::with_capacity(changes.len());
    let mut pixels: BTreeMap<(u32, usize), usize> = BTreeMap::new();
    // Only asked for membership, so the hash order never shows.
    let mut seen: HashSet<Change> = HashSet::new();
    for change in changes {
        if let Change::Pixels { layer, frame, rect } = change {
            match pixels
                .get(&(layer.get(), frame))
                .and_then(|&i| out.get_mut(i))
            {
                Some(Change::Pixels { rect: joined, .. }) => *joined = union(*joined, rect),
                _ => {
                    pixels.insert((layer.get(), frame), out.len());
                    out.push(change);
                }
            }
        } else if seen.insert(change) {
            out.push(change);
        }
    }
    out
}

/// Returns the smallest rectangle around `a` and `b`.
fn union(a: Rect, b: Rect) -> Rect {
    let end = |at: u32, size: u32| u64::from(at) + u64::from(size);
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = end(a.x, a.width).max(end(b.x, b.width));
    let bottom = end(a.y, a.height).max(end(b.y, b.height));
    // Both rectangles lie on the canvas, whose sides fit in u32.
    let size = |from: u32, to: u64| u32::try_from(to - u64::from(from)).unwrap_or(u32::MAX);
    Rect {
        x,
        y,
        width: size(x, right),
        height: size(y, bottom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octobit_core::{Document, PixelFormat, Place};

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn joins_rectangles_per_layer_and_frame() {
        let mut doc = Document::new(8, 8).unwrap();
        let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
        let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
        let px = |layer, frame, r| Change::Pixels {
            layer,
            frame,
            rect: r,
        };
        let merged = merge(vec![
            px(a, 0, rect(1, 1, 1, 1)),
            Change::Layers,
            px(b, 0, rect(0, 0, 2, 2)),
            px(a, 0, rect(4, 5, 2, 1)),
            Change::Layers,
            px(a, 1, rect(7, 7, 1, 1)),
            Change::Layer(a),
            Change::Layer(a),
        ]);
        assert_eq!(
            merged,
            vec![
                px(a, 0, rect(1, 1, 5, 5)),
                Change::Layers,
                px(b, 0, rect(0, 0, 2, 2)),
                px(a, 1, rect(7, 7, 1, 1)),
                Change::Layer(a),
            ]
        );
    }

    #[test]
    fn union_at_the_largest_coordinates() {
        let far = rect(u32::MAX - 1, u32::MAX - 1, 1, 1);
        assert_eq!(union(rect(0, 0, 1, 1), far), rect(0, 0, u32::MAX, u32::MAX));
        assert_eq!(union(far, far), far);
    }

    #[test]
    fn short_lists_stay() {
        assert!(merge(Vec::new()).is_empty());
        assert_eq!(merge(vec![Change::Frames]), vec![Change::Frames]);
    }
}
