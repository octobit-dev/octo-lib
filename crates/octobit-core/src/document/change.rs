//! What an edit changed, for a UI to redraw.

use std::collections::BTreeMap;

use super::LayerId;
use crate::Rect;
use crate::image::Area;

/// What an operation, undo or redo changed, so a UI knows what to redraw.
///
/// One call reports each kind of change at most once for the same layer and frame: pixel
/// changes of one layer in one frame come as one rectangle around all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Change {
    /// Pixels of a layer in one frame look different inside a canvas rectangle. Linked cels
    /// report one change per frame.
    Pixels {
        /// The pixel layer.
        layer: LayerId,
        /// The frame.
        frame: usize,
        /// The canvas rectangle to redraw, never empty.
        rect: Rect,
    },
    /// The cel of a layer in a frame appeared, disappeared, moved, changed size or opacity,
    /// now shows another image, or its pixels changed off the canvas. What looks different
    /// comes as a [`Change::Pixels`], unless a broader change such as [`Change::Frames`]
    /// comes with it. The crop of an empty margin at the end of a step is not reported,
    /// because no pixel changes; see [`Document::begin_step`](super::Document::begin_step).
    Cel {
        /// The pixel layer.
        layer: LayerId,
        /// The frame.
        frame: usize,
    },
    /// Properties of one layer changed: name, visibility, lock, collapsed state, opacity or
    /// blend mode.
    Layer(LayerId),
    /// The layer tree changed: layers were added, removed, moved, merged or grouped. Every
    /// frame may look different.
    Layers,
    /// Frames were added, removed or moved, or a duration changed.
    /// [`Document::frame_key`](super::Document::frame_key) finds a frame again.
    Frames,
    /// The canvas size changed, and with it the position of every cel.
    Canvas,
    /// The palette or the transparent index changed. Every indexed layer may look different
    /// in every frame.
    Palette,
    /// The color mode changed. No pixel looks different.
    ColorMode,
}

/// Merges changes so each kind comes once per layer and frame, at its first place, with the
/// rectangles of one layer and frame joined into one.
pub(crate) fn merge(changes: Vec<Change>) -> Vec<Change> {
    if changes.len() < 2 {
        return changes;
    }
    let mut out: Vec<Change> = Vec::with_capacity(changes.len());
    let mut seen: BTreeMap<(u8, u32, usize), usize> = BTreeMap::new();
    for change in changes {
        let key = match change {
            Change::Pixels { layer, frame, .. } => (0, layer.get(), frame),
            Change::Cel { layer, frame } => (1, layer.get(), frame),
            Change::Layer(layer) => (2, layer.get(), 0),
            Change::Layers => (3, 0, 0),
            Change::Frames => (4, 0, 0),
            Change::Canvas => (5, 0, 0),
            Change::Palette => (6, 0, 0),
            Change::ColorMode => (7, 0, 0),
        };
        let Some(&index) = seen.get(&key) else {
            seen.insert(key, out.len());
            out.push(change);
            continue;
        };
        if let (Some(Change::Pixels { rect, .. }), Change::Pixels { rect: more, .. }) =
            (out.get_mut(index), change)
        {
            let joined = Area::from_rect(*rect).union(Area::from_rect(more));
            if let Some(joined) = joined.to_rect() {
                *rect = joined;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn merges_rectangles_of_one_layer_and_frame() {
        let (a, b) = (LayerId::new(1), LayerId::new(2));
        let changes = vec![
            Change::Pixels {
                layer: a,
                frame: 0,
                rect: rect(1, 1, 1, 1),
            },
            Change::Cel { layer: a, frame: 0 },
            Change::Pixels {
                layer: b,
                frame: 0,
                rect: rect(0, 0, 1, 1),
            },
            Change::Pixels {
                layer: a,
                frame: 0,
                rect: rect(4, 3, 2, 1),
            },
            Change::Pixels {
                layer: a,
                frame: 1,
                rect: rect(0, 0, 1, 1),
            },
            Change::Cel { layer: a, frame: 0 },
            Change::Layers,
            Change::Layers,
        ];
        assert_eq!(
            merge(changes),
            vec![
                Change::Pixels {
                    layer: a,
                    frame: 0,
                    rect: rect(1, 1, 5, 3),
                },
                Change::Cel { layer: a, frame: 0 },
                Change::Pixels {
                    layer: b,
                    frame: 0,
                    rect: rect(0, 0, 1, 1),
                },
                Change::Pixels {
                    layer: a,
                    frame: 1,
                    rect: rect(0, 0, 1, 1),
                },
                Change::Layers,
            ]
        );
    }
}
