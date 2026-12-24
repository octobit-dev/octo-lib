//! Property tests: random strokes, commands and edits, with layers and frames added and
//! removed and the history limit changing. Every undo returns the state from before its
//! step, every redo the state after it, every changed pixel lies in a reported rectangle,
//! and every flag of `Events` says exactly what changed.

use std::collections::BTreeMap;

use octobit_core::{Change, Document, DocumentError, Palette, PixelFormat, Place, Rect, Rgba8};
use octobit_core::{Selection, Style};
use octobit_editor::{AnyTool, Editor, EditorError, Events};
use octobit_tools::{
    Color, Eraser, FloodFill, MagicWand, Modifiers, Pencil, SelectShape, SelectTool, SelectionMode,
    ShapeKind, ShapeTool,
};
use proptest::prelude::*;

const W: u32 = 16;
const H: u32 = 12;

/// A document edit, run at once or queued during a stroke. Layers are picked by their
/// place among the root layers when the edit runs.
#[derive(Debug, Clone)]
enum Ed {
    /// Writes a pixel in frame 0; index 7 is outside the palette and fails.
    Dot(usize, u32, u32, u8),
    AddLayer,
    RemoveLayer(usize),
    AddFrame(usize),
    /// Fails on the last frame.
    RemoveFrame(usize),
    /// Moves a frame and gives it another duration, so it really moves.
    MoveFrame(usize, usize),
}

#[derive(Debug, Clone)]
enum Op {
    Stroke {
        tool: u8,
        layer: usize,
        frame: usize,
        color: u8,
        points: Vec<(i32, i32)>,
        queued: Vec<Ed>,
        cancel: bool,
    },
    SelectAll,
    Deselect,
    Invert,
    Undo,
    Redo,
    Limit(usize),
    Edit(Ed),
}

fn ed() -> impl Strategy<Value = Ed> {
    prop_oneof![
        4 => (0..3usize, 0..W, 0..H, prop_oneof![0..4u8, Just(7u8)])
            .prop_map(|(l, x, y, c)| Ed::Dot(l, x, y, c)),
        1 => Just(Ed::AddLayer),
        1 => (0..3usize).prop_map(Ed::RemoveLayer),
        1 => (0..4usize).prop_map(Ed::AddFrame),
        1 => (0..4usize).prop_map(Ed::RemoveFrame),
        1 => (0..4usize, 0..4usize).prop_map(|(a, b)| Ed::MoveFrame(a, b)),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    let point = (-3..W as i32 + 3, -3..H as i32 + 3);
    prop_oneof![
        6 => (
            0..9u8,
            0..3usize,
            0..3usize,
            1..4u8,
            prop::collection::vec(point, 1..6),
            prop::collection::vec(ed(), 0..3),
            prop::bool::weighted(0.2),
        )
            .prop_map(|(tool, layer, frame, color, points, queued, cancel)| Op::Stroke {
                tool,
                layer,
                frame,
                color,
                points,
                queued,
                cancel,
            }),
        1 => Just(Op::SelectAll),
        1 => Just(Op::Deselect),
        1 => Just(Op::Invert),
        3 => Just(Op::Undo),
        2 => Just(Op::Redo),
        1 => (0..5usize).prop_map(Op::Limit),
        3 => ed().prop_map(Op::Edit),
    ]
}

fn tool(id: u8) -> AnyTool {
    let mut pencil = Pencil::new();
    pencil.pixel_perfect = true;
    match id {
        0 => Pencil::new().into(),
        1 => pencil.into(),
        2 => Eraser::new().into(),
        3 => ShapeTool::new(ShapeKind::Rectangle, Style::Fill).into(),
        4 => ShapeTool::new(ShapeKind::Ellipse, Style::Outline).into(),
        5 => FloodFill::new().into(),
        6 => SelectTool::new(SelectShape::Rectangle, SelectionMode::Add).into(),
        7 => SelectTool::new(SelectShape::Lasso, SelectionMode::Subtract).into(),
        _ => MagicWand::new().into(),
    }
}

fn start() -> Editor {
    let palette = Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 0, 0),
        Rgba8::opaque(0, 255, 0),
        Rgba8::opaque(0, 0, 255),
    ])
    .unwrap();
    let mut doc = Document::with_palette(W, H, palette, Some(0)).unwrap();
    let a = doc
        .add_layer("a", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.add_layer("b", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.write_indexed(
        a,
        0,
        Rect {
            x: 2,
            y: 2,
            width: 3,
            height: 3,
        },
        &[2; 9],
        None,
    )
    .unwrap();
    let mut editor = Editor::new(doc);
    editor.set_history_limit(3).unwrap();
    editor
}

fn edit(ed: Ed) -> impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync {
    move |doc| {
        let layer = |doc: &Document, i: usize| {
            let roots = doc.roots();
            roots.get(i % roots.len().max(1)).copied()
        };
        let frames = doc.frame_count();
        match ed {
            Ed::Dot(i, x, y, c) => {
                let Some(id) = layer(doc, i) else {
                    return Ok(Vec::new());
                };
                let dot = Rect {
                    x,
                    y,
                    width: 1,
                    height: 1,
                };
                doc.write_indexed(id, 0, dot, &[c], None)
            }
            Ed::AddLayer => doc
                .add_layer("n", Place::Top, PixelFormat::Indexed)
                .map(|_| vec![Change::Layers]),
            Ed::RemoveLayer(i) => match layer(doc, i) {
                Some(id) => doc.remove_layer(id),
                None => Ok(Vec::new()),
            },
            Ed::AddFrame(at) => doc.add_frame(at % (frames + 1)),
            Ed::RemoveFrame(at) => doc.remove_frame(at % frames),
            Ed::MoveFrame(from, to) => {
                let mut changes = doc.set_frame_duration(from % frames, 250)?;
                changes.extend(doc.move_frame(from % frames, to % frames)?);
                Ok(changes)
            }
        }
    }
}

/// What undo and redo must give back.
type State = (Document, Option<Selection>);

fn state(editor: &Editor) -> State {
    (editor.document().clone(), editor.selection().cloned())
}

/// The states the editor's history should move between, by position. A stroke whose
/// queued edits add an unknown number of steps leaves a gap, and positions in it are
/// learned on the way back.
#[derive(Default)]
struct Timeline {
    states: BTreeMap<u64, State>,
    pos: u64,
}

impl Timeline {
    fn new(editor: &Editor) -> Self {
        Self {
            states: BTreeMap::from([(1 << 32, state(editor))]),
            pos: 1 << 32,
        }
    }

    fn added(&mut self, editor: &Editor, steps: u64) {
        self.pos += steps;
        self.states.split_off(&self.pos);
        self.states.insert(self.pos, state(editor));
    }

    fn moved(&mut self, editor: &Editor, back: bool) -> Result<(), TestCaseError> {
        if back {
            self.pos -= 1;
        } else {
            self.pos += 1;
        }
        let now = state(editor);
        match self.states.get(&self.pos) {
            Some(expected) => {
                prop_assert!(expected.0 == now.0, "document differs after undo or redo");
                prop_assert_eq!(&expected.1, &now.1);
            }
            None => {
                self.states.insert(self.pos, now);
            }
        }
        Ok(())
    }
}

/// What the flags of one call are compared against.
struct Before {
    doc: Document,
    selection: Option<Selection>,
    layer: Option<octobit_core::LayerId>,
    frame: (usize, Option<u64>),
    color: Color,
}

fn before(editor: &Editor) -> Before {
    Before {
        doc: editor.document().clone(),
        selection: editor.selection().cloned(),
        layer: editor.layer(),
        frame: (editor.frame(), editor.document().frame_key(editor.frame())),
        color: editor.color(),
    }
}

/// Checks the events of one call against what changed, and the editor's own invariants.
fn check(editor: &Editor, was: &Before, events: &Events) -> Result<(), TestCaseError> {
    let doc = editor.document();
    prop_assert_eq!(
        events.selection,
        was.selection.as_ref() != editor.selection()
    );
    prop_assert_eq!(events.layer, was.layer != editor.layer());
    let frame = (editor.frame(), doc.frame_key(editor.frame()));
    prop_assert_eq!(events.frame, was.frame != frame);
    prop_assert_eq!(events.color, was.color != editor.color());
    prop_assert!(editor.frame() < doc.frame_count());
    match editor.layer() {
        Some(id) => prop_assert!(doc.layer(id).is_some()),
        None => prop_assert!(doc.roots().is_empty()),
    }
    prop_assert!(!editor.selection().is_some_and(Selection::is_empty));
    for change in &events.changes {
        if let Change::Pixels { layer, .. } | Change::Cel { layer, .. } = change {
            prop_assert!(doc.layer(*layer).is_some(), "change for a removed layer");
        }
    }
    // Merged: each change once, one rectangle per layer and frame.
    for (i, change) in events.changes.iter().enumerate() {
        let rest = events.changes.get(i + 1..).unwrap_or_default();
        prop_assert!(
            !rest.contains(change),
            "a change repeats: {:?}",
            events.changes
        );
        if let Change::Pixels { layer, frame, .. } = *change {
            let again = rest.iter().any(|c| {
                matches!(*c, Change::Pixels { layer: l, frame: f, .. } if l == layer && f == frame)
            });
            prop_assert!(!again, "two rectangles for one layer and frame");
        }
    }
    let broad = events
        .changes
        .iter()
        .any(|c| matches!(c, Change::Layers | Change::Frames | Change::Canvas));
    if broad || was.doc.frame_count() != doc.frame_count() {
        return Ok(());
    }
    let canvas = Rect {
        x: 0,
        y: 0,
        width: W,
        height: H,
    };
    for &layer in doc.roots() {
        for frame in 0..doc.frame_count() {
            let old = was.doc.read_indexed(layer, frame, canvas).unwrap();
            let new = doc.read_indexed(layer, frame, canvas).unwrap();
            let rects: Vec<Rect> = events
                .changes
                .iter()
                .filter_map(|c| match *c {
                    Change::Pixels {
                        layer: l,
                        frame: f,
                        rect,
                    } if l == layer && f == frame => Some(rect),
                    _ => None,
                })
                .collect();
            for (i, (a, b)) in old.pixels().iter().zip(new.pixels()).enumerate() {
                if a == b {
                    continue;
                }
                let (x, y) = (i as u32 % W, i as u32 / W);
                let inside = rects.iter().any(|r| {
                    (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
                });
                prop_assert!(
                    inside,
                    "pixel ({}, {}) changed outside the rectangles",
                    x,
                    y
                );
            }
        }
    }
    Ok(())
}

/// Runs one call, checks its events and returns them.
fn call(
    editor: &mut Editor,
    f: impl FnOnce(&mut Editor) -> Result<Events, EditorError>,
) -> Result<Option<Events>, TestCaseError> {
    let was = before(editor);
    match f(editor) {
        Ok(events) => {
            check(editor, &was, &events)?;
            Ok(Some(events))
        }
        Err(_) => {
            // A failed call changes nothing.
            prop_assert!(*editor.document() == was.doc);
            prop_assert_eq!(editor.selection(), was.selection.as_ref());
            Ok(None)
        }
    }
}

fn run(editor: &mut Editor, timeline: &mut Timeline, op: Op) -> Result<(), TestCaseError> {
    let start = state(editor);
    match op {
        Op::Stroke {
            tool: id,
            layer,
            frame,
            color,
            points,
            queued,
            cancel,
        } => {
            editor.set_tool(tool(id)).unwrap();
            let roots = editor.document().roots().to_vec();
            if let Some(&id) = roots.get(layer % roots.len().max(1)) {
                call(editor, |e| e.set_layer(id))?;
            }
            let frames = editor.document().frame_count();
            call(editor, |e| e.set_frame(frame % frames))?;
            editor.set_color(Color::Index(color));
            let none = Modifiers::new();
            let (&first, rest) = points.split_first().unwrap();
            if call(editor, |e| e.pointer_down(first, none))?.is_none() {
                prop_assert!(editor.layer().is_none());
                prop_assert!(!editor.in_stroke());
                return Ok(());
            }
            for &p in rest {
                call(editor, |e| e.pointer_move(p, none))?;
            }
            let count = queued.len();
            for ed in queued {
                let (_, events) = editor.edit(edit(ed)).unwrap();
                prop_assert!(events.is_empty());
            }
            prop_assert_eq!(editor.queued_edits(), count);
            let end = if cancel {
                call(editor, Editor::cancel)?
            } else {
                let last = *points.last().unwrap();
                call(editor, |e| e.pointer_up(last, none))?
            };
            let end = end.unwrap();
            prop_assert!(!editor.in_stroke());
            prop_assert_eq!(editor.queued_edits(), 0);
            let changed = state(editor) != start;
            prop_assert!(
                !changed || end.history,
                "a stroke changed state without a step"
            );
            if count > 0 {
                // An unknown number of steps: leave a gap.
                timeline.added(editor, 1000);
            } else if end.history {
                timeline.added(editor, 1);
            }
        }
        Op::SelectAll | Op::Deselect | Op::Invert => {
            let events = call(editor, |e| match op {
                Op::SelectAll => e.select_all(),
                Op::Deselect => e.deselect(),
                _ => e.invert_selection(),
            })?
            .unwrap();
            prop_assert_eq!(events.history, state(editor) != start);
            if events.history {
                timeline.added(editor, 1);
            }
        }
        Op::Undo | Op::Redo => {
            let back = matches!(op, Op::Undo);
            let could = if back {
                editor.can_undo()
            } else {
                editor.can_redo()
            };
            let events = call(editor, |e| if back { e.undo() } else { e.redo() })?.unwrap();
            prop_assert_eq!(events.history, could);
            if could {
                timeline.moved(editor, back)?;
            }
        }
        Op::Limit(limit) => {
            call(editor, |e| e.set_history_limit(limit))?;
            prop_assert!(state(editor) == start);
        }
        Op::Edit(ed) => {
            let events = call(editor, |e| e.edit(edit(ed)).map(|(_, events)| events))?;
            let changed = state(editor) != start;
            match events {
                Some(events) => {
                    prop_assert_eq!(events.history, changed);
                    if events.history {
                        timeline.added(editor, 1);
                    }
                }
                None => prop_assert!(!changed),
            }
        }
    }
    prop_assert!(!editor.document().is_step_open());
    Ok(())
}

/// Redoes what is left, undoes everything step by step, then redoes and undoes it again,
/// comparing each state with the one the timeline knows.
fn walk_history(editor: &mut Editor, timeline: &mut Timeline) -> Result<(), TestCaseError> {
    while editor.can_redo() {
        call(editor, Editor::redo)?;
        timeline.moved(editor, false)?;
    }
    let mut undos = 0;
    while editor.can_undo() {
        call(editor, Editor::undo)?;
        timeline.moved(editor, true)?;
        undos += 1;
    }
    prop_assert!(undos <= editor.history_limit());
    for _ in 0..undos {
        call(editor, Editor::redo)?;
        timeline.moved(editor, false)?;
    }
    prop_assert!(!editor.can_redo());
    for _ in 0..undos {
        call(editor, Editor::undo)?;
        timeline.moved(editor, true)?;
    }
    prop_assert!(!editor.can_undo());
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn history_moves_one_step_at_a_time(ops in prop::collection::vec(op(), 0..32)) {
        let mut editor = start();
        let mut timeline = Timeline::new(&editor);
        for op in ops {
            run(&mut editor, &mut timeline, op)?;
        }
        walk_history(&mut editor, &mut timeline)?;
    }

    #[test]
    fn the_same_calls_give_the_same_state(ops in prop::collection::vec(op(), 0..16)) {
        let mut one = start();
        let mut two = start();
        let (mut t1, mut t2) = (Timeline::new(&one), Timeline::new(&two));
        for op in ops {
            run(&mut one, &mut t1, op.clone())?;
            run(&mut two, &mut t2, op)?;
        }
        prop_assert!(one.document() == two.document());
        prop_assert_eq!(one.selection(), two.selection());
        prop_assert_eq!((one.layer(), one.frame()), (two.layer(), two.frame()));
        prop_assert_eq!((one.can_undo(), one.can_redo()), (two.can_undo(), two.can_redo()));
    }
}
