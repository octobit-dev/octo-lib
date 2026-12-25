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

/// The changes of one call, merged as they come: each kind once per layer and frame, at its
/// first place, with the rectangles of one layer and frame joined into one. So the changes of
/// a step take memory by what it changed and not by how many edits it has.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    list: Vec<Change>,
    /// Where each kind, layer and frame is in `list`.
    seen: BTreeMap<(u8, u32, usize), usize>,
    /// The place after the last change. Edits of one image report the same cels in the same
    /// order, so the next change is often there, which saves the search.
    next: usize,
    /// Whether to drop every change.
    ignore: bool,
}

impl Changes {
    /// Returns a list that stays empty and takes no memory, for edits nobody asks about.
    pub(crate) fn ignored() -> Self {
        Self {
            ignore: true,
            ..Self::default()
        }
    }

    pub(crate) fn push(&mut self, change: Change) {
        if self.ignore {
            return;
        }
        let key = key(change);
        let index = if self
            .list
            .get(self.next)
            .is_some_and(|c| self::key(*c) == key)
        {
            self.next
        } else if let Some(&index) = self.seen.get(&key) {
            index
        } else {
            self.seen.insert(key, self.list.len());
            self.list.push(change);
            self.next = self.list.len();
            return;
        };
        self.next = index + 1;
        if let (Some(Change::Pixels { rect, .. }), Change::Pixels { rect: more, .. }) =
            (self.list.get_mut(index), change)
        {
            let joined = Area::from_rect(*rect).union(Area::from_rect(more));
            if let Some(joined) = joined.to_rect() {
                *rect = joined;
            }
        }
    }

    pub(crate) fn into_vec(self) -> Vec<Change> {
        self.list
    }
}

impl Extend<Change> for Changes {
    fn extend<T: IntoIterator<Item = Change>>(&mut self, changes: T) {
        changes.into_iter().for_each(|change| self.push(change));
    }
}

/// Returns what two changes must share to be merged.
fn key(change: Change) -> (u8, u32, usize) {
    match change {
        Change::Pixels { layer, frame, .. } => (0, layer.get(), frame),
        Change::Cel { layer, frame } => (1, layer.get(), frame),
        Change::Layer(layer) => (2, layer.get(), 0),
        Change::Layers => (3, 0, 0),
        Change::Frames => (4, 0, 0),
        Change::Canvas => (5, 0, 0),
        Change::Palette => (6, 0, 0),
        Change::ColorMode => (7, 0, 0),
    }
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
        let mut merged = Changes::default();
        merged.extend(changes);
        assert_eq!(
            merged.into_vec(),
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

    /// Many edits of an image that many cels show take the memory of one.
    #[test]
    fn repeated_changes_take_no_memory() {
        let mut changes = Changes::default();
        for i in 0..1000 {
            for frame in 0..50 {
                let layer = LayerId::new(1);
                changes.push(Change::Cel { layer, frame });
                let rect = rect(i % 7, 0, 1, 1);
                changes.push(Change::Pixels { layer, frame, rect });
            }
        }
        assert_eq!((changes.list.len(), changes.seen.len()), (100, 100));
        assert!(changes.list.capacity() < 256);
        let last = changes.into_vec().pop();
        assert!(matches!(last, Some(Change::Pixels { rect, .. }) if rect.width == 7));
    }
}
