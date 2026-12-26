//! Property tests: random strokes, commands and edits, with layers and frames added and
//! removed and the history limit changing. Every undo returns the state from before its
//! step, every redo the state after it, every reported change fits the document, redrawing
//! only what is reported shows the whole new picture, and every flag of `Events` says
//! exactly what changed. An editor that records does the same, and its log replays to each
//! document on the way.

use std::collections::BTreeMap;

use octobit_core::{
    BlendMode, Change, Document, DocumentError, Palette, PixelFormat, Place, Rect, Rgba8,
};
use octobit_core::{Selection, Style};
use octobit_editor::{AnyTool, Editor, EditorError, Events};
use octobit_tools::{
    Color, Eraser, FloodFill, MagicWand, Modifiers, Pencil, SelectShape, SelectTool, SelectionMode,
    ShapeKind, ShapeTool,
};
use proptest::prelude::*;

const W: u32 = 16;
const H: u32 = 12;

/// Cases per property. Tests on `wasm32` run slower, on one thread, and the native run covers
/// the same code.
const CASES: u32 = if cfg!(target_arch = "wasm32") {
    64
} else {
    1024
};

/// A document edit, run at once or queued during a stroke. Layers are picked by their
/// place among the root layers when the edit runs.
#[derive(Debug, Clone)]
enum Ed {
    /// Writes a pixel in a frame; index 7 is outside the palette and fails, as does a
    /// group or a pixel outside a smaller canvas.
    Dot(usize, usize, u32, u32, u8),
    AddLayer(PixelFormat),
    AddGroup,
    RemoveLayer(usize),
    AddFrame(usize),
    /// Fails on the last frame.
    RemoveFrame(usize),
    /// Moves a frame and gives it another duration, so it really moves.
    MoveFrame(usize, usize),
    Link(usize, usize, usize),
    Resize(u32, u32, i32, i32),
    /// Fails if a pixel uses a color that would go.
    Palette(u8),
    Opacity(usize, u8),
    CelOpacity(usize, usize, u8),
    Blend(usize, bool),
    Visible(usize, bool),
    /// Draws, moves frames and resizes in one edit.
    Mixed(Vec<Ed>),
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
    Delete,
    AddGroup,
    Undo,
    Redo,
    Limit(usize),
    Edit(Ed),
}

fn plain_ed() -> impl Strategy<Value = Ed> {
    prop_oneof![
        8 => (0..3usize, 0..3usize, 0..W, 0..H, prop_oneof![0..4u8, Just(7u8)])
            .prop_map(|(l, f, x, y, c)| Ed::Dot(l, f, x, y, c)),
        1 => prop_oneof![Just(PixelFormat::Indexed), Just(PixelFormat::Rgba)]
            .prop_map(Ed::AddLayer),
        1 => Just(Ed::AddGroup),
        1 => (0..3usize).prop_map(Ed::RemoveLayer),
        2 => (0..4usize).prop_map(Ed::AddFrame),
        2 => (0..4usize).prop_map(Ed::RemoveFrame),
        2 => (0..4usize, 0..4usize).prop_map(|(a, b)| Ed::MoveFrame(a, b)),
        1 => (0..3usize, 0..3usize, 0..3usize).prop_map(|(l, a, b)| Ed::Link(l, a, b)),
        1 => (3..=W, 3..=H, -3..4i32, -3..4i32).prop_map(|(w, h, x, y)| Ed::Resize(w, h, x, y)),
        1 => (1..=5u8).prop_map(Ed::Palette),
        1 => (0..3usize, any::<u8>()).prop_map(|(l, o)| Ed::Opacity(l, o)),
        1 => (0..3usize, 0..3usize, any::<u8>()).prop_map(|(l, f, o)| Ed::CelOpacity(l, f, o)),
        1 => (0..3usize, any::<bool>()).prop_map(|(l, on)| Ed::Blend(l, on)),
        1 => (0..3usize, any::<bool>()).prop_map(|(l, on)| Ed::Visible(l, on)),
    ]
}

/// Edits, with [`Ed::Mixed`] among them if `mixed`.
fn ed(mixed: bool) -> impl Strategy<Value = Ed> {
    let several = prop::collection::vec(plain_ed(), 2..5).prop_map(Ed::Mixed);
    prop_oneof![
        8 => plain_ed(),
        u32::from(mixed) => several,
    ]
}

fn op(mixed: bool) -> impl Strategy<Value = Op> {
    let point = (-3..W as i32 + 3, -3..H as i32 + 3);
    prop_oneof![
        6 => (
            0..9u8,
            0..3usize,
            0..3usize,
            1..4u8,
            prop::collection::vec(point, 1..6),
            prop::collection::vec(ed(mixed), 0..4),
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
        2 => Just(Op::Delete),
        1 => Just(Op::AddGroup),
        3 => Just(Op::Undo),
        2 => Just(Op::Redo),
        1 => (0..5usize).prop_map(Op::Limit),
        4 => ed(mixed).prop_map(Op::Edit),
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
            Ed::Mixed(edits) => {
                let mut changes = Vec::new();
                for ed in edits {
                    // One that fails changes nothing, and the others go on.
                    if let Ok(more) = edit(ed)(doc) {
                        changes.extend(more);
                    }
                }
                Ok(changes)
            }
            Ed::Dot(i, frame, x, y, c) => {
                let Some(id) = layer(doc, i) else {
                    return Ok(Vec::new());
                };
                let dot = Rect {
                    x,
                    y,
                    width: 1,
                    height: 1,
                };
                let frame = frame % frames;
                match doc.layer(id).and_then(|l| l.format()) {
                    Some(PixelFormat::Rgba) => {
                        doc.write_rgba(id, frame, dot, &[c * 30, 90, 200, c * 36], None)
                    }
                    _ => doc.write_indexed(id, frame, dot, &[c], None),
                }
            }
            Ed::AddGroup => doc.add_group("g", Place::Top).map(|_| vec![Change::Layers]),
            Ed::AddLayer(format) => doc
                .add_layer("n", Place::Top, format)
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
            Ed::Link(i, from, to) => match layer(doc, i) {
                Some(id) => doc.link_cel(id, from % frames, to % frames),
                None => Ok(Vec::new()),
            },
            Ed::Resize(w, h, x, y) => doc.resize_canvas(w, h, x, y),
            Ed::Palette(n) => {
                let color = |i: u8| match i {
                    0 => Rgba8::TRANSPARENT,
                    _ => Rgba8::opaque(i * 50, n * 50, 255 - i * 50),
                };
                doc.set_palette(Palette::new((0..n).map(color).collect()).unwrap())
            }
            Ed::Opacity(i, opacity) => match layer(doc, i) {
                Some(id) => doc.set_opacity(id, opacity),
                None => Ok(Vec::new()),
            },
            Ed::CelOpacity(i, frame, opacity) => match layer(doc, i) {
                Some(id) => doc.set_cel_opacity(id, frame % frames, opacity),
                None => Ok(Vec::new()),
            },
            Ed::Blend(i, on) => match layer(doc, i) {
                Some(id) if on => doc.set_blend_mode(id, BlendMode::Multiply),
                Some(id) => doc.set_blend_mode(id, BlendMode::Normal),
                None => Ok(Vec::new()),
            },
            Ed::Visible(i, visible) => match layer(doc, i) {
                Some(id) => doc.set_visible(id, visible),
                None => Ok(Vec::new()),
            },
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
    color: (Color, u8, Rgba8),
}

fn colors(editor: &Editor) -> (Color, u8, Rgba8) {
    (editor.color(), editor.indexed_color(), editor.rgba_color())
}

fn before(editor: &Editor) -> Before {
    Before {
        doc: editor.document().clone(),
        selection: editor.selection().cloned(),
        layer: editor.layer(),
        frame: (editor.frame(), editor.document().frame_key(editor.frame())),
        color: colors(editor),
    }
}

/// The whole canvas of `doc`.
fn canvas(doc: &Document) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: doc.width(),
        height: doc.height(),
    }
}

/// Returns the full composite of `frame`, four bytes per pixel.
fn picture(doc: &Document, frame: usize) -> Vec<u8> {
    let image = doc.composite(frame, canvas(doc)).unwrap();
    image.as_bytes().to_vec()
}

/// Draws the composite of `rect` over `picture`, as a shell does.
fn redraw(picture: &mut [u8], doc: &Document, frame: usize, rect: Rect) {
    let part = doc.composite(frame, rect).unwrap();
    let row = rect.width as usize * 4;
    for (y, bytes) in part.as_bytes().chunks_exact(row).enumerate() {
        let at = ((rect.y as usize + y) * doc.width() as usize + rect.x as usize) * 4;
        picture[at..at + row].copy_from_slice(bytes);
    }
}

/// Checks that a shell that showed `was` and draws only [`Events::redraw`] again shows the
/// document of `editor`, whether it shows a fixed frame or the active one.
fn check_redraw(was: &Before, editor: &Editor, events: &Events) -> Result<(), TestCaseError> {
    let doc = editor.document();
    let fixed = (0..doc.frame_count()).map(|frame| (frame, frame));
    for (old, frame) in fixed.chain([(was.frame.0, editor.frame())]) {
        let mut shown = if old < was.doc.frame_count() && canvas(&was.doc) == canvas(doc) {
            picture(&was.doc, old)
        } else {
            // Nothing to keep, so the whole canvas has to be drawn.
            vec![77; (doc.width() * doc.height() * 4) as usize]
        };
        let rect = events.redraw(doc, frame);
        if let Some(rect) = rect {
            // Without a change in the document only the new active frame is drawn.
            prop_assert!(!events.changes.is_empty() || (events.frame && frame == editor.frame()));
            redraw(&mut shown, doc, frame, rect);
        }
        prop_assert!(
            shown == picture(doc, frame),
            "frame {} differs after redrawing {:?} for {:?}",
            frame,
            rect,
            events.changes
        );
    }
    Ok(())
}

/// Checks that the rectangles are right for frames that moved: a shell that takes the
/// pictures of the frames along and draws only the rectangles shows `doc`. That holds as
/// long as no single edit both draws and moves frames.
fn check_moved_frames(
    was: &Document,
    doc: &Document,
    changes: &[Change],
) -> Result<(), TestCaseError> {
    let broad = |c: &Change| {
        matches!(
            c,
            Change::Canvas | Change::Layers | Change::Layer(_) | Change::Palette
        )
    };
    if changes.iter().any(broad) {
        return Ok(());
    }
    for frame in 0..doc.frame_count() {
        let key = doc.frame_key(frame);
        let Some(old) = (0..was.frame_count()).find(|&f| was.frame_key(f) == key) else {
            // A new frame, which `Change::Frames` names.
            prop_assert!(changes.contains(&Change::Frames));
            continue;
        };
        let mut shown = picture(was, old);
        for change in changes {
            if let Change::Pixels { frame: f, rect, .. } = *change
                && f == frame
            {
                redraw(&mut shown, doc, frame, rect);
            }
        }
        prop_assert!(
            shown == picture(doc, frame),
            "frame {} differs after redrawing {:?}",
            frame,
            changes
        );
    }
    Ok(())
}

/// Checks the events of one call against what changed, and the editor's own invariants.
fn check(
    editor: &Editor,
    was: &Before,
    events: &Events,
    follow: bool,
) -> Result<(), TestCaseError> {
    let doc = editor.document();
    prop_assert_eq!(
        events.selection,
        was.selection.as_ref() != editor.selection()
    );
    prop_assert_eq!(events.layer, was.layer != editor.layer());
    let frame = (editor.frame(), doc.frame_key(editor.frame()));
    prop_assert_eq!(events.frame, was.frame != frame);
    prop_assert_eq!(events.color, was.color != colors(editor));
    let index = editor.indexed_color();
    prop_assert!(
        usize::from(index) < doc.palette().colors().len() || Some(index) == doc.transparent_index(),
        "index {} is outside the palette",
        index
    );
    prop_assert!(editor.frame() < doc.frame_count());
    match editor.layer() {
        Some(id) => prop_assert!(doc.layer(id).is_some()),
        // Every layer is at the root here.
        None => {
            let group = |&id| doc.layer(id).is_some_and(|l| l.format().is_none());
            prop_assert!(doc.roots().iter().all(group), "a pixel layer is left out");
        }
    }
    prop_assert!(!editor.selection().is_some_and(Selection::is_empty));
    // Every change fits the document as it is now.
    for change in &events.changes {
        match *change {
            Change::Pixels { layer, frame, rect } => {
                prop_assert!(doc.layer(layer).is_some(), "change for a removed layer");
                let part = doc.composite(frame, rect);
                prop_assert!(part.is_ok(), "{:?}: {:?}", change, part);
            }
            Change::Cel { layer, frame } => {
                prop_assert!(doc.layer(layer).is_some(), "change for a removed layer");
                prop_assert!(frame < doc.frame_count());
            }
            Change::Layer(layer) => prop_assert!(doc.layer(layer).is_some()),
            _ => {}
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
    check_redraw(was, editor, events)?;
    if follow {
        check_moved_frames(&was.doc, doc, &events.changes)?;
    }
    Ok(())
}

/// Runs one call, checks its events and returns them.
fn call(
    editor: &mut Editor,
    follow: bool,
    f: impl FnOnce(&mut Editor) -> Result<Events, EditorError>,
) -> Result<Option<Events>, TestCaseError> {
    let was = before(editor);
    match f(editor) {
        Ok(events) => {
            check(editor, &was, &events, follow)?;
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

fn run(
    editor: &mut Editor,
    timeline: &mut Timeline,
    follow: bool,
    op: Op,
) -> Result<(), TestCaseError> {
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
                call(editor, follow, |e| e.set_layer(id))?;
            }
            let frames = editor.document().frame_count();
            call(editor, follow, |e| e.set_frame(frame % frames))?;
            // Fails for an index that a smaller palette does not have.
            let _ = editor.set_color(Color::Index(color));
            let none = Modifiers::new();
            let (&first, rest) = points.split_first().unwrap();
            if call(editor, follow, |e| e.pointer_down(first, none))?.is_none() {
                let format = editor
                    .layer()
                    .and_then(|id| editor.document().layer(id))
                    .and_then(|layer| layer.format());
                prop_assert!(format.is_none(), "a stroke failed on a pixel layer");
                prop_assert!(!editor.in_stroke());
                return Ok(());
            }
            for &p in rest {
                call(editor, follow, |e| e.pointer_move(p, none))?;
            }
            let count = queued.len();
            for ed in queued {
                let (_, events) = editor.edit(edit(ed)).unwrap();
                prop_assert!(events.is_empty());
            }
            prop_assert_eq!(editor.queued_edits(), count);
            let end = if cancel {
                call(editor, follow, Editor::cancel)?
            } else {
                let last = *points.last().unwrap();
                call(editor, follow, |e| e.pointer_up(last, none))?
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
        Op::AddGroup => {
            call(editor, follow, |e| {
                e.add_group("g", Place::Top).map(|(_, events)| events)
            })?
            .unwrap();
            timeline.added(editor, 1);
        }
        Op::Delete => {
            // Fails without an active pixel layer.
            if let Some(events) = call(editor, follow, Editor::clear)? {
                prop_assert_eq!(events.history, state(editor) != start);
                if events.history {
                    timeline.added(editor, 1);
                }
            }
        }
        Op::SelectAll | Op::Deselect | Op::Invert => {
            let events = call(editor, follow, |e| match op {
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
            let events = call(editor, follow, |e| if back { e.undo() } else { e.redo() })?.unwrap();
            prop_assert_eq!(events.history, could);
            if could {
                timeline.moved(editor, back)?;
            }
        }
        Op::Limit(limit) => {
            call(editor, follow, |e| e.set_history_limit(limit))?;
            prop_assert!(state(editor) == start);
        }
        Op::Edit(ed) => {
            // Several edits in one may take each other back and still be a step.
            let mixed = matches!(ed, Ed::Mixed(_));
            let events = call(editor, follow, |e| {
                e.edit(edit(ed)).map(|(_, events)| events)
            })?;
            let changed = state(editor) != start;
            match events {
                Some(events) => {
                    prop_assert!(events.history == changed || mixed && events.history);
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
fn walk_history(
    editor: &mut Editor,
    timeline: &mut Timeline,
    follow: bool,
) -> Result<(), TestCaseError> {
    while editor.can_redo() {
        call(editor, follow, Editor::redo)?;
        timeline.moved(editor, false)?;
    }
    let mut undos = 0;
    while editor.can_undo() {
        call(editor, follow, Editor::undo)?;
        timeline.moved(editor, true)?;
        undos += 1;
    }
    prop_assert!(undos <= editor.history_limit());
    for _ in 0..undos {
        call(editor, follow, Editor::redo)?;
        timeline.moved(editor, false)?;
    }
    prop_assert!(!editor.can_redo());
    for _ in 0..undos {
        call(editor, follow, Editor::undo)?;
        timeline.moved(editor, true)?;
    }
    prop_assert!(!editor.can_undo());
    Ok(())
}

/// A call that can change the indexed color.
#[derive(Debug, Clone)]
enum Pick {
    Set(u8),
    Colors(u8),
    /// A step that leaves the palette alone.
    Frame,
    Undo,
    Redo,
}

fn pick() -> impl Strategy<Value = Pick> {
    prop_oneof![
        3 => (0..8u8).prop_map(Pick::Set),
        3 => (1..=8u8).prop_map(Pick::Colors),
        1 => Just(Pick::Frame),
        3 => Just(Pick::Undo),
        3 => Just(Pick::Redo),
    ]
}

/// The indexed color as the docs of `Editor::set_color` promise it. History is a row of
/// places, each with a number of colors. The color was last set at one of them. At any
/// other it is what is left of it on the way there: every palette without it on the way
/// replaces it with its last color.
struct Model {
    colors: Vec<u8>,
    at: usize,
    set: (usize, u8),
}

impl Model {
    fn color(&self) -> u8 {
        let (from, mut color) = self.set;
        let mut pass = |place: usize| {
            // Index 0 is the transparent one and always there.
            color = color.min(self.colors[place] - 1);
        };
        if from <= self.at {
            (from..=self.at).for_each(&mut pass);
        } else {
            (self.at..=from).rev().for_each(&mut pass);
        }
        color
    }

    fn step(&mut self, colors: u8) {
        if self.set.0 > self.at {
            // The place where the color was set is gone.
            self.set = (self.at, self.color());
        }
        self.colors.truncate(self.at + 1);
        self.colors.push(colors);
        self.at += 1;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CASES))]

    #[test]
    fn the_indexed_color_is_what_the_docs_promise(
        picks in prop::collection::vec(pick(), 1..40),
    ) {
        let palette = |n: u8| {
            let gray = |i: u8| Rgba8::opaque(i, i, i);
            Palette::new((0..n).map(gray).collect()).unwrap()
        };
        let doc = Document::with_palette(W, H, palette(8), Some(0)).unwrap();
        let mut editor = Editor::new(doc);
        let mut model = Model { colors: vec![8], at: 0, set: (0, 1) };
        for pick in picks {
            let now = model.colors[model.at];
            match pick {
                Pick::Set(index) => {
                    let set = editor.set_color(Color::Index(index));
                    prop_assert_eq!(set.is_ok(), index < now);
                    if set.is_ok() {
                        model.set = (model.at, index);
                    }
                }
                Pick::Colors(n) => {
                    let (_, events) = editor.edit(move |doc| doc.set_palette(palette(n))).unwrap();
                    prop_assert_eq!(events.history, n != now);
                    if n != now {
                        model.step(n);
                    }
                }
                Pick::Frame => {
                    editor.edit(|doc| doc.add_frame(0)).unwrap();
                    model.step(now);
                }
                Pick::Undo => {
                    if editor.undo().unwrap().history {
                        model.at -= 1;
                    }
                }
                Pick::Redo => {
                    if editor.redo().unwrap().history {
                        model.at += 1;
                    }
                }
            }
            prop_assert_eq!(editor.indexed_color(), model.color());
        }
    }

    #[test]
    fn history_moves_one_step_at_a_time(ops in prop::collection::vec(op(true), 0..32)) {
        let mut editor = start();
        let mut timeline = Timeline::new(&editor);
        for op in ops {
            run(&mut editor, &mut timeline, false, op)?;
        }
        walk_history(&mut editor, &mut timeline, false)?;
    }

    #[test]
    fn rectangles_follow_their_frames(ops in prop::collection::vec(op(false), 0..32)) {
        let mut editor = start();
        let mut timeline = Timeline::new(&editor);
        for op in ops {
            run(&mut editor, &mut timeline, true, op)?;
        }
        walk_history(&mut editor, &mut timeline, true)?;
    }

    #[test]
    fn clear_erases_the_selection_or_everything(
        pixels in prop::collection::vec(0..4u8, (W * H) as usize),
        // From a few pixels to most of them, so both forms of the write come up.
        selected in (1..10u8).prop_flat_map(|tenths| {
            let on = (0..10u8).prop_map(move |n| u8::from(n < tenths));
            prop::collection::vec(on, (W * H) as usize)
        }),
        select in prop::bool::weighted(0.8),
        rgba in any::<bool>(),
    ) {
        let mut doc = start().into_document();
        // The wand picks the selection from this layer.
        let pattern = doc.add_layer("pattern", Place::Top, PixelFormat::Indexed).unwrap();
        doc.write_indexed(pattern, 0, canvas(&doc), &selected, None).unwrap();
        let format = if rgba { PixelFormat::Rgba } else { PixelFormat::Indexed };
        let layer = doc.add_layer("top", Place::Top, format).unwrap();
        let all = canvas(&doc);
        let read = |doc: &Document| match format {
            PixelFormat::Rgba => doc.read_rgba(layer, 0, all).unwrap().as_bytes().to_vec(),
            _ => doc.read_indexed(layer, 0, all).unwrap().pixels().to_vec(),
        };
        let bytes: Vec<u8> = if rgba {
            pixels.iter().flat_map(|&p| [9, p, 9, p * 80]).collect()
        } else {
            pixels
        };
        match format {
            PixelFormat::Rgba => doc.write_rgba(layer, 0, all, &bytes, None),
            _ => doc.write_indexed(layer, 0, all, &bytes, None),
        }
        .unwrap();
        let before = read(&doc);
        let mut editor = Editor::new(doc);
        let seed = selected.iter().position(|&s| s == 1).filter(|_| select);
        // Without a selection everything goes.
        let selected = if seed.is_some() { selected } else { vec![1; (W * H) as usize] };
        if let Some(seed) = seed {
            let mut wand = MagicWand::new();
            wand.contiguous = false;
            editor.set_layer(pattern).unwrap();
            editor.set_tool(wand).unwrap();
            let at = ((seed as u32 % W) as i32, (seed as u32 / W) as i32);
            editor.pointer_down(at, Modifiers::new()).unwrap();
            editor.pointer_up(at, Modifiers::new()).unwrap();
            editor.set_layer(layer).unwrap();
        }
        let events = call(&mut editor, true, Editor::clear)?.unwrap();
        let mut expected = before.clone();
        for (pixel, _) in expected
            .chunks_exact_mut(format.bytes_per_pixel())
            .zip(&selected)
            .filter(|&(_, &on)| on == 1)
        {
            pixel.fill(0);
        }
        prop_assert_eq!(events.history, expected != before);
        prop_assert_eq!(read(editor.document()), expected);
        if events.history {
            editor.undo().unwrap();
            prop_assert_eq!(read(editor.document()), before);
        }
    }

    #[test]
    fn the_same_calls_give_the_same_state(ops in prop::collection::vec(op(true), 0..16)) {
        let mut one = start();
        let mut two = start();
        let (mut t1, mut t2) = (Timeline::new(&one), Timeline::new(&two));
        for op in ops {
            run(&mut one, &mut t1, false, op.clone())?;
            run(&mut two, &mut t2, false, op)?;
        }
        prop_assert!(one.document() == two.document());
        prop_assert_eq!(one.selection(), two.selection());
        prop_assert_eq!((one.layer(), one.frame()), (two.layer(), two.frame()));
        prop_assert_eq!((one.can_undo(), one.can_redo()), (two.can_undo(), two.can_redo()));
    }
}

/// Random sessions with a history log.
#[cfg(feature = "octo")]
mod recording {
    use octobit_core::octo::history::{Event, Session};
    use octobit_core::octo::{self, Info, ReadOptions};

    use super::*;

    /// A call, or something that happens to the log in between.
    #[derive(Debug, Clone)]
    enum Act {
        Op(Op),
        /// Saves after the name of the document or a color changed, or not.
        Save(Option<u8>),
        /// Saves, writes a file and goes on with a new recorder.
        Again,
    }

    fn act() -> impl Strategy<Value = Act> {
        prop_oneof![
            12 => op(true).prop_map(Act::Op),
            1 => proptest::option::of(0..6u8).prop_map(Act::Save),
            1 => Just(Act::Again),
        ]
    }

    /// Makes the calls of `op` and returns what they return.
    fn play(editor: &mut Editor, op: &Op) -> Vec<Result<Events, EditorError>> {
        match op.clone() {
            Op::Stroke {
                tool: id,
                layer,
                frame,
                color,
                points,
                queued,
                cancel,
            } => {
                let mut out = vec![editor.set_tool(tool(id))];
                let roots = editor.document().roots().to_vec();
                if let Some(&id) = roots.get(layer % roots.len().max(1)) {
                    out.push(editor.set_layer(id));
                }
                out.push(editor.set_frame(frame % editor.document().frame_count()));
                out.push(editor.set_color(Color::Index(color)));
                let none = Modifiers::new();
                let (&first, rest) = points.split_first().unwrap();
                out.push(editor.pointer_down(first, none));
                out.extend(rest.iter().map(|&p| editor.pointer_move(p, none)));
                for ed in queued {
                    out.push(editor.edit(edit(ed)).map(|(_, events)| events));
                }
                out.push(match cancel {
                    true => editor.cancel(),
                    false => editor.pointer_up(*points.last().unwrap(), none),
                });
                out
            }
            Op::SelectAll => vec![editor.select_all()],
            Op::Deselect => vec![editor.deselect()],
            Op::Invert => vec![editor.invert_selection()],
            Op::Delete => vec![editor.clear()],
            Op::AddGroup => vec![editor.add_group("g", Place::Top).map(|(_, events)| events)],
            Op::Undo => vec![editor.undo()],
            Op::Redo => vec![editor.redo()],
            Op::Limit(limit) => vec![editor.set_history_limit(limit)],
            Op::Edit(ed) => vec![editor.edit(edit(ed)).map(|(_, events)| events)],
        }
    }

    fn save(editor: &mut Editor, info: &mut Info) -> Result<(), TestCaseError> {
        prop_assert_eq!(editor.save_log(info), Ok(None));
        let log = info.history.as_ref().unwrap();
        prop_assert_eq!(log.verify(editor.document(), info), Ok(()));
        let bytes = octo::write(editor.document(), info);
        prop_assert_eq!(editor.write_octo(info), bytes);
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(CASES))]

        #[test]
        fn a_recorded_session_replays(
            acts in prop::collection::vec(act(), 0..24),
            limit in prop_oneof![Just(0usize), Just(1), Just(3), Just(50)],
        ) {
            let mut plain = start();
            let mut editor = start();
            let mut info = Info::default();
            // More names than some palettes have colors.
            info.color_names = vec![Some("ink".to_owned()); 4];
            plain.set_history_limit(limit).unwrap();
            editor.set_history_limit(limit).unwrap();
            editor.start_recording(&info, Session::default()).unwrap();
            // The document after every act.
            let mut states = vec![editor.document().clone()];
            for act in acts {
                match act {
                    Act::Op(op) => {
                        let (one, two) = (play(&mut editor, &op), play(&mut plain, &op));
                        // The log had no trouble, or this would differ too.
                        prop_assert_eq!(one, two);
                    }
                    Act::Save(rename) => {
                        match rename {
                            Some(i @ 0..4) => {
                                info.color_names[usize::from(i)] = Some(format!("{}", states.len()));
                            }
                            Some(_) => info.name.push('x'),
                            None => {}
                        }
                        save(&mut editor, &mut info)?;
                    }
                    Act::Again => {
                        save(&mut editor, &mut info)?;
                        let mut options = ReadOptions::default();
                        options.allow_draft = true;
                        let bytes = octo::write(editor.document(), &info).unwrap();
                        let read = octo::read(&bytes, &options).unwrap().into_parts().1;
                        prop_assert_eq!(&read.history, &info.history);
                        editor.stop_recording();
                        prop_assert_eq!(editor.document().history_limit(), plain.history_limit());
                        editor.start_recording(&read, Session::default()).unwrap();
                    }
                }
                prop_assert!(editor.document() == plain.document());
                prop_assert_eq!(editor.selection(), plain.selection());
                prop_assert_eq!(
                    (editor.can_undo(), editor.can_redo(), editor.history_limit()),
                    (plain.can_undo(), plain.can_redo(), plain.history_limit())
                );
                let status = editor.recording().unwrap();
                prop_assert_eq!((status.gaps, status.restarts, status.behind), (0, 0, false));
                states.push(editor.document().clone());
            }
            save(&mut editor, &mut info)?;
            states.dedup();

            // The replay passes every document in order, with those of queued edits between.
            let mut replay = info.history.as_ref().unwrap().replay().unwrap();
            let mut left = states.iter().peekable();
            loop {
                while left.next_if(|&state| state == replay.document()).is_some() {}
                match replay.advance().unwrap() {
                    Some(event) => {
                        prop_assert!(!matches!(event, Event::Gap { .. }), "a gap");
                    }
                    None => break,
                }
            }
            prop_assert_eq!(left.count(), 0);

            // Both go back the same way, and the document has the limit of the caller again.
            while plain.can_undo() {
                prop_assert_eq!(editor.undo(), plain.undo());
                prop_assert!(editor.document() == plain.document());
            }
            prop_assert!(!editor.can_undo());
            prop_assert_eq!(editor.into_document().history_limit(), plain.history_limit());
        }
    }
}
