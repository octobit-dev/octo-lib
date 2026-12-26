//! What one editor call changed.

use std::collections::{BTreeMap, TryReserveError};

use octobit_core::{Change, Document, DocumentError, Rect};

/// What one call to an [`Editor`](crate::Editor) changed, for the shell to redraw.
///
/// Every call that can change something returns one. After each call, a shell composites
/// the rectangle [`redraw`](Self::redraw) returns for the frame it shows, draws the border
/// again if [`selection`](Self::selection) is set, and refreshes the panels whose flag is
/// set. A layer or frame panel reads [`changes`](Self::changes) as well. Edits queued during
/// a stroke are reported by the call that ends the stroke, usually pointer up or cancel, and
/// what a pointer event changed before it failed by the next one that succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Events {
    /// What changed in the document, merged as one [`Document`](octobit_core::Document)
    /// edit reports it: each change once per layer and frame, with the pixel rectangles of
    /// one layer and frame joined into one.
    ///
    /// Every change fits the document as it is after the call: its layer and frame exist,
    /// and its rectangle lies on the canvas and is not empty, so
    /// [`Document::composite`](octobit_core::Document::composite) takes it. A change of a
    /// layer or frame that a later edit in the same call removed is left out, a frame that
    /// moved has its new index, and a rectangle is cut to a canvas that became smaller.
    ///
    /// [`redraw`](Self::redraw) says what they mean for the pixels of a frame. A panel that
    /// does not know a kind of change should read everything it shows again.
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
    /// removed or moved frames before it, or the frame itself, because it was removed or
    /// [`set_frame`](crate::Editor::set_frame) chose another. A shell that shows the active
    /// frame then draws all of it, which [`redraw`](Self::redraw) takes into account.
    pub frame: bool,
    /// Whether [`color`](crate::Editor::color) changed, or the stored color of the other
    /// format, which [`set_color`](crate::Editor::set_color) sets. A new active layer of
    /// the other format changes the color too, and so does an edit, undo or redo whose
    /// palette lost the indexed color or has it again.
    pub color: bool,
    /// Queued edits that failed when they were applied after the stroke, in queue order,
    /// each with the id [`edit`](crate::Editor::edit) returned for it. Each was taken back
    /// and left nothing behind, unless memory ran out for that: then what it did stays, as a
    /// step, and the changes of these events name everything.
    pub failed: Vec<(u64, DocumentError)>,
    /// What went wrong with the history log while the editor records, see
    /// [`start_recording`](crate::Editor::start_recording). The call did everything else.
    ///
    /// `None` means that nothing new went wrong, not that the log is complete:
    /// [`recording`](crate::Editor::recording) tells that. What went wrong in a call that
    /// failed, and the second of two things in one call, comes with a later call or with
    /// [`save_log`](crate::Editor::save_log), which returns its own trouble.
    #[cfg(feature = "octo")]
    pub log_trouble: Option<crate::LogTrouble>,
    /// The index of the new active frame if [`frame`](Self::frame) is set.
    pub(crate) active: Option<usize>,
}

impl Events {
    /// Returns whether nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Returns the part of the canvas to draw again on a screen that shows `frame` of `doc`,
    /// the editor's document after the call, or `None` if the picture is the same. The
    /// rectangle is not empty and [`Document::composite`] takes it.
    ///
    /// It joins the [`Change::Pixels`] of `frame`. It is the whole canvas if `frame` just
    /// became the active frame, and for every frame after any other change, also of a kind
    /// added later, except [`Change::Cel`] and [`Change::ColorMode`], which change no pixel.
    /// Pass [`Editor::frame`](crate::Editor::frame) if the screen shows the active frame. It
    /// is `None` for a frame that does not exist.
    ///
    /// ```
    /// use octobit_editor::octobit_core::{Document, PixelFormat, Place, Rect};
    /// use octobit_editor::{Editor, Modifiers};
    ///
    /// let mut doc = Document::new(8, 8)?;
    /// doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// doc.add_frame(1)?;
    /// let mut editor = Editor::new(doc);
    ///
    /// let events = editor.pointer_down((2, 3), Modifiers::new())?;
    /// let dot = Rect { x: 2, y: 3, width: 1, height: 1 };
    /// assert_eq!(events.redraw(editor.document(), 0), Some(dot));
    /// assert_eq!(events.redraw(editor.document(), 1), None);
    ///
    /// let events = editor.set_frame(1)?;
    /// let all = Rect { x: 0, y: 0, width: 8, height: 8 };
    /// assert_eq!(events.redraw(editor.document(), editor.frame()), Some(all));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn redraw(&self, doc: &Document, frame: usize) -> Option<Rect> {
        doc.frame_key(frame)?;
        let canvas = Rect {
            x: 0,
            y: 0,
            width: doc.width(),
            height: doc.height(),
        };
        // The frame itself did not change, but a screen that follows it showed another one.
        if self.active == Some(frame) {
            return Some(canvas);
        }
        let mut joined: Option<Rect> = None;
        for change in &self.changes {
            match *change {
                Change::Pixels { frame: f, rect, .. } => {
                    if f == frame {
                        joined = Some(joined.map_or(rect, |j| union(j, rect)));
                    }
                }
                Change::Cel { .. } | Change::ColorMode => {}
                _ => return Some(canvas),
            }
        }
        joined
    }
}

/// A change with the key of the frame it names, which stays valid while later edits add,
/// remove and move frames.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Keyed {
    change: Change,
    /// `None` for a change that names no frame.
    key: Option<u64>,
}

/// What the queued edits after a stroke changed, collected while more of them run. The
/// document has changed by the time a list must grow, so a lack of memory is no error here:
/// then the changes give way to [`WHOLE`].
#[derive(Debug)]
pub(crate) struct Pending {
    list: Vec<Keyed>,
    /// Set aside for what [`resolve`] allocates.
    held: Vec<u8>,
    /// Empty, with room for [`WHOLE`].
    whole: Vec<Change>,
    lost: bool,
}

/// Changes that say that everything may look different.
const WHOLE: [Change; 5] = [
    Change::Canvas,
    Change::Frames,
    Change::Layers,
    Change::Palette,
    Change::ColorMode,
];

impl Pending {
    /// Allocates what a lack of memory takes later. Call it before the document changes.
    pub(crate) fn new() -> Result<Self, TryReserveError> {
        let mut whole = Vec::new();
        whole.try_reserve_exact(WHOLE.len())?;
        Ok(Self {
            list: Vec::new(),
            held: Vec::new(),
            whole,
            lost: false,
        })
    }

    /// Adds `changes`, which `doc` just reported.
    pub(crate) fn add(&mut self, doc: &Document, changes: Vec<Change>) {
        if self.lost {
            return;
        }
        // Above what the lists, maps and sets of `resolve` take for each frame and change.
        let bytes = (self.list.len().saturating_add(changes.len()))
            .saturating_mul(256)
            .saturating_add(doc.frame_count().saturating_mul(96))
            .saturating_add(4096);
        if self.list.try_reserve(changes.len()).is_err()
            || self.held.try_reserve_exact(bytes).is_err()
        {
            self.lose();
            return;
        }
        // Without this the compiler may remove the allocation.
        std::hint::black_box(&mut self.held);
        add_keyed(&mut self.list, doc, changes);
    }

    /// Gives up on the single changes.
    pub(crate) fn lose(&mut self) {
        self.lost = true;
        self.list = Vec::new();
        self.held = Vec::new();
    }

    /// Returns the changes as they are in `doc` now.
    pub(crate) fn finish(mut self, doc: &Document) -> Vec<Change> {
        if self.lost {
            self.whole.extend(WHOLE);
            return self.whole;
        }
        drop(self.held);
        resolve(doc, self.list)
    }
}

/// Returns the frame a change names.
fn frame_of(change: &mut Change) -> Option<&mut usize> {
    match change {
        Change::Pixels { frame, .. } | Change::Cel { frame, .. } => Some(frame),
        _ => None,
    }
}

/// Adds `changes`, which `doc` just reported, to `out` with the keys of their frames.
/// Changes of a frame that does not exist any more are left out.
fn add_keyed(out: &mut Vec<Keyed>, doc: &Document, changes: Vec<Change>) {
    for mut change in changes {
        let key = match frame_of(&mut change) {
            Some(&mut frame) => match doc.frame_key(frame) {
                Some(key) => Some(key),
                None => continue,
            },
            None => None,
        };
        out.push(Keyed { change, key });
    }
}

/// Returns the changes with the frames where they are in `doc` now, as [`valid`] does.
fn resolve(doc: &Document, keyed: Vec<Keyed>) -> Vec<Change> {
    let mut frames = BTreeMap::new();
    for frame in 0..doc.frame_count() {
        if let Some(key) = doc.frame_key(frame) {
            frames.insert(key, frame);
        }
    }
    let changes = keyed
        .into_iter()
        .filter_map(|Keyed { mut change, key }| {
            if let Some(frame) = frame_of(&mut change) {
                *frame = *frames.get(&key?)?;
            }
            Some(change)
        })
        .collect();
    valid(doc, changes)
}

/// Returns the changes that fit `doc` as it is now, merged: without those of missing layers
/// and frames, and with rectangles cut to the canvas.
pub(crate) fn valid(doc: &Document, changes: Vec<Change>) -> Vec<Change> {
    merge(
        changes
            .into_iter()
            .filter_map(|mut change| {
                if let Change::Pixels { layer, .. }
                | Change::Cel { layer, .. }
                | Change::Layer(layer) = change
                {
                    doc.layer(layer)?;
                }
                if let Some(frame) = frame_of(&mut change) {
                    doc.frame_key(*frame)?;
                }
                if let Change::Pixels { rect, .. } = &mut change {
                    *rect = clip(*rect, doc.width(), doc.height())?;
                }
                Some(change)
            })
            .collect(),
    )
}

/// Returns the part of `rect` on a `width` x `height` canvas, or `None` without one.
fn clip(rect: Rect, width: u32, height: u32) -> Option<Rect> {
    let rect = Rect {
        width: rect.width.min(width.checked_sub(rect.x)?),
        height: rect.height.min(height.checked_sub(rect.y)?),
        ..rect
    };
    (rect.width > 0 && rect.height > 0).then_some(rect)
}

/// Merges changes so each comes once, at its first place, with the rectangles of one layer
/// and frame joined into one.
fn merge(changes: Vec<Change>) -> Vec<Change> {
    if changes.len() < 2 {
        return changes;
    }
    let mut out: Vec<Change> = Vec::with_capacity(changes.len());
    // Where the changes with a layer are in `out`, by kind, layer and frame.
    let mut places: BTreeMap<(u8, u32, usize), usize> = BTreeMap::new();
    // The others, of which there are only a few kinds.
    let mut whole: Vec<Change> = Vec::new();
    for change in changes {
        let key = match change {
            Change::Pixels { layer, frame, .. } => (0, layer.get(), frame),
            Change::Cel { layer, frame } => (1, layer.get(), frame),
            Change::Layer(layer) => (2, layer.get(), 0),
            _ => {
                if !whole.contains(&change) {
                    whole.push(change);
                    out.push(change);
                }
                continue;
            }
        };
        let place = *places.entry(key).or_insert(out.len());
        match (out.get_mut(place), change) {
            (None, _) => out.push(change),
            (Some(Change::Pixels { rect: joined, .. }), Change::Pixels { rect, .. }) => {
                *joined = union(*joined, rect);
            }
            _ => {}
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
    fn clip_at_the_edges() {
        assert_eq!(clip(rect(2, 3, 9, 9), 8, 8), Some(rect(2, 3, 6, 5)));
        assert_eq!(clip(rect(8, 0, 1, 1), 8, 8), None);
        assert_eq!(clip(rect(0, 9, 1, 1), 8, 8), None);
        assert_eq!(clip(rect(1, 1, 0, 1), 8, 8), None);
        let all = rect(0, 0, u32::MAX, u32::MAX);
        assert_eq!(clip(all, 8, 8), Some(rect(0, 0, 8, 8)));
        assert_eq!(clip(rect(u32::MAX, u32::MAX, 1, 1), 8, 8), None);
    }

    #[test]
    fn changes_follow_their_frames_and_fit_the_document() {
        let mut doc = Document::new(8, 8).unwrap();
        let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
        let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
        doc.add_frame(1).unwrap();
        doc.add_frame(2).unwrap();
        let px = |layer, frame, r| Change::Pixels {
            layer,
            frame,
            rect: r,
        };
        let mut keyed = Vec::new();
        let changes = vec![
            px(a, 0, rect(0, 0, 8, 8)),
            px(a, 1, rect(1, 1, 1, 1)),
            px(a, 2, rect(2, 0, 6, 1)),
            px(a, 2, rect(6, 6, 2, 2)),
            px(b, 2, rect(0, 0, 1, 1)),
            // No such frame, from an edit that reports what is not there.
            Change::Cel { layer: a, frame: 9 },
            Change::Layer(b),
        ];
        add_keyed(&mut keyed, &doc, changes);
        doc.remove_frame(0).unwrap();
        doc.add_frame(0).unwrap();
        doc.add_frame(0).unwrap();
        doc.remove_layer(b).unwrap();
        doc.resize_canvas(5, 5, 0, 0).unwrap();
        add_keyed(
            &mut keyed,
            &doc,
            vec![px(a, 2, rect(0, 0, 1, 1)), Change::Canvas],
        );
        assert_eq!(
            resolve(&doc, keyed),
            vec![
                px(a, 2, rect(0, 0, 2, 2)),
                px(a, 3, rect(2, 0, 3, 1)),
                Change::Canvas,
            ]
        );
    }

    #[test]
    fn redraw_joins_rectangles_and_takes_broad_changes_whole() {
        let mut doc = Document::new(8, 6).unwrap();
        let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
        let b = doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
        doc.add_frame(1).unwrap();
        let all = Some(rect(0, 0, 8, 6));
        let px = |layer, frame, r| Change::Pixels {
            layer,
            frame,
            rect: r,
        };
        let mut events = Events {
            changes: vec![
                px(a, 0, rect(1, 1, 1, 1)),
                Change::Cel { layer: a, frame: 0 },
                px(b, 0, rect(3, 2, 2, 1)),
                Change::ColorMode,
            ],
            selection: true,
            history: true,
            layer: true,
            ..Events::default()
        };
        assert_eq!(events.redraw(&doc, 0), Some(rect(1, 1, 4, 2)));
        assert_eq!(events.redraw(&doc, 1), None);
        assert_eq!(events.redraw(&doc, 2), None);
        for broad in [
            Change::Canvas,
            Change::Frames,
            Change::Layers,
            Change::Layer(a),
            Change::Palette,
        ] {
            events.changes.push(broad);
            assert_eq!(events.redraw(&doc, 0), all, "{broad:?}");
            assert_eq!(events.redraw(&doc, 1), all, "{broad:?}");
            assert_eq!(events.redraw(&doc, 2), None);
            events.changes.pop();
        }
        events.changes.clear();
        assert_eq!(events.redraw(&doc, 0), None);
        // A new active frame concerns only the screen that shows it.
        events.active = Some(1);
        assert_eq!(events.redraw(&doc, 0), None);
        assert_eq!(events.redraw(&doc, 1), all);
    }

    #[test]
    fn short_lists_stay() {
        assert!(merge(Vec::new()).is_empty());
        assert_eq!(merge(vec![Change::Frames]), vec![Change::Frames]);
    }
}
