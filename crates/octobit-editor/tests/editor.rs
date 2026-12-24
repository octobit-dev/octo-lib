//! Commands, strokes, history and events of the editor.

use octobit_core::{
    Change, Document, DocumentError, LayerId, Palette, PixelFormat, Place, Rect, Rgba8, Style,
};
use octobit_editor::{AnyTool, Editor, EditorError, Events};
use octobit_tools::{
    Color, Eraser, FloodFill, MagicWand, Modifiers, Pencil, SelectShape, SelectTool, SelectionMode,
    ShapeKind, ShapeTool, ToolError,
};

const NONE: Modifiers = Modifiers::new();
const RED: Color = Color::Index(1);
const BLUE: Color = Color::Index(2);

fn palette() -> Palette {
    Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 0, 0),
        Rgba8::opaque(0, 0, 255),
    ])
    .unwrap()
}

/// An 8x8 editor with one indexed layer, drawing in red.
fn editor() -> (Editor, LayerId) {
    let mut doc = Document::with_palette(8, 8, palette(), Some(0)).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let editor = Editor::new(doc);
    (editor, ink)
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn drag(editor: &mut Editor, points: &[(i32, i32)]) -> Events {
    let (&first, rest) = points.split_first().unwrap();
    editor.pointer_down(first, NONE).unwrap();
    for &p in rest {
        editor.pointer_move(p, NONE).unwrap();
    }
    editor.pointer_up(*points.last().unwrap(), NONE).unwrap()
}

fn pixel(editor: &Editor, layer: LayerId, x: u32, y: u32) -> u8 {
    editor
        .document()
        .read_indexed(layer, 0, rect(x, y, 1, 1))
        .unwrap()
        .pixels()[0]
}

fn select_rect() -> SelectTool {
    SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace)
}

#[test]
fn new_picks_the_topmost_pixel_layer_and_a_color() {
    let mut doc = Document::with_palette(4, 4, palette(), Some(0)).unwrap();
    assert_eq!(Editor::new(doc.clone()).layer(), None);
    let bottom = doc
        .add_layer("bottom", Place::Top, PixelFormat::Rgba)
        .unwrap();
    let group = doc.add_group("group", Place::Top).unwrap();
    let inner = doc
        .add_layer("inner", Place::Inside(group), PixelFormat::Indexed)
        .unwrap();
    doc.add_group("empty", Place::Top).unwrap();
    let editor = Editor::new(doc.clone());
    assert_eq!(editor.layer(), Some(inner));
    assert_eq!(editor.color(), Color::Index(1));
    assert_eq!(editor.frame(), 0);
    assert!(editor.selection().is_none());
    assert!(matches!(editor.tool(), AnyTool::Pencil(_)));
    // The document's own history is not reachable from the editor.
    assert!(!editor.can_undo() && !editor.document().can_undo());

    doc.remove_layer(group).unwrap();
    let editor = Editor::new(doc);
    assert_eq!(editor.layer(), Some(bottom));
    assert_eq!(editor.color(), Color::Rgba(Rgba8::opaque(0, 0, 0)));

    // A palette of only the transparent index gives index 0.
    let mut doc = Document::new(4, 4).unwrap();
    doc.add_layer("a", Place::Top, PixelFormat::Indexed)
        .unwrap();
    assert_eq!(Editor::new(doc).color(), Color::Index(0));
}

#[test]
fn pointer_down_without_a_layer() {
    let mut editor = Editor::new(Document::new(4, 4).unwrap());
    assert_eq!(editor.pointer_down((0, 0), NONE), Err(EditorError::NoLayer));
    assert!(!editor.in_stroke());
    // Move, up and cancel without a stroke do nothing.
    assert!(editor.pointer_move((1, 1), NONE).unwrap().is_empty());
    assert!(editor.pointer_up((1, 1), NONE).unwrap().is_empty());
    assert!(editor.cancel().unwrap().is_empty());
}

#[test]
fn stroke_is_one_step_with_merged_changes() {
    let (mut editor, ink) = editor();
    editor.set_color(RED);
    let down = editor.pointer_down((1, 1), NONE).unwrap();
    assert!(editor.in_stroke());
    assert!(!down.history);
    assert!(!editor.can_undo());
    editor.pointer_move((4, 1), NONE).unwrap();
    let up = editor.pointer_up((4, 3), NONE).unwrap();
    assert!(!editor.in_stroke());
    assert!(up.history && editor.can_undo());
    assert_eq!(pixel(&editor, ink, 4, 3), 1);

    let undo = editor.undo().unwrap();
    assert_eq!(
        undo.changes
            .iter()
            .filter(|c| matches!(c, Change::Pixels { .. }))
            .collect::<Vec<_>>(),
        vec![&Change::Pixels {
            layer: ink,
            frame: 0,
            rect: rect(1, 1, 4, 3)
        }]
    );
    assert!(undo.history && !undo.selection);
    assert!(!editor.can_undo() && editor.can_redo());
    assert_eq!(pixel(&editor, ink, 4, 3), 0);

    editor.redo().unwrap();
    assert_eq!(pixel(&editor, ink, 4, 3), 1);
    // Nothing more to redo: an empty result.
    let nothing = editor.redo().unwrap();
    assert!(nothing.changes.is_empty() && !nothing.history);
}

#[test]
fn undo_and_redo_across_pixel_and_selection_steps() {
    let (mut editor, ink) = editor();
    drag(&mut editor, &[(0, 0), (3, 0)]); // 1: pixels
    editor.set_tool(select_rect()).unwrap();
    drag(&mut editor, &[(0, 0), (2, 2)]); // 2: selection
    editor.set_tool(Pencil::new()).unwrap();
    drag(&mut editor, &[(0, 1), (7, 1)]); // 3: pixels, clipped to the selection
    editor.invert_selection().unwrap(); // 4: selection
    let after_select = editor.selection().cloned();
    assert_eq!(pixel(&editor, ink, 2, 1), 1);
    assert_eq!(pixel(&editor, ink, 3, 1), 0);

    // 4: the inverted selection goes back to the rectangle.
    let e = editor.undo().unwrap();
    assert!(e.selection && e.changes.is_empty());
    assert_eq!(
        editor.selection().and_then(|s| s.bounds()),
        Some((0, 0, 3, 3))
    );
    // 3: pixels only; the selection stays.
    let e = editor.undo().unwrap();
    assert!(!e.selection && !e.changes.is_empty());
    assert_eq!(pixel(&editor, ink, 2, 1), 0);
    assert!(editor.selection().is_some());
    // 2: the selection goes.
    let e = editor.undo().unwrap();
    assert!(e.selection && e.changes.is_empty());
    assert!(editor.selection().is_none());
    // 1: the first stroke goes.
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 0, 0), 0);
    assert!(!editor.can_undo());

    for _ in 0..4 {
        editor.redo().unwrap();
    }
    assert!(!editor.can_redo());
    assert_eq!(pixel(&editor, ink, 0, 0), 1);
    assert_eq!(pixel(&editor, ink, 2, 1), 1);
    assert_eq!(editor.selection().cloned(), after_select);
}

#[test]
fn a_selection_step_after_undo_clears_redo_and_keeps_pixel_history_in_step() {
    let (mut editor, ink) = editor();
    drag(&mut editor, &[(0, 0)]);
    drag(&mut editor, &[(1, 0)]);
    editor.undo().unwrap();
    assert!(editor.can_redo());
    editor.select_all().unwrap();
    assert!(!editor.can_redo());
    // The document still holds the undone stroke for redo, but the editor never reaches
    // it: the next undo takes back the selection, then the first stroke.
    editor.undo().unwrap();
    assert!(editor.selection().is_none());
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 0, 0), 0);
    editor.redo().unwrap();
    assert_eq!(pixel(&editor, ink, 0, 0), 1);
    assert_eq!(pixel(&editor, ink, 1, 0), 0);
    editor.redo().unwrap();
    assert!(editor.selection().is_some());
    assert!(!editor.can_redo());
}

#[test]
fn painting_does_not_record_the_selection() {
    let (mut editor, ink) = editor();
    editor.select_all().unwrap();
    drag(&mut editor, &[(0, 0), (5, 0)]);
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 0, 0), 0);
    assert!(editor.selection().is_some());
    editor.undo().unwrap();
    assert!(editor.selection().is_none());
    assert!(!editor.can_undo());
}

#[test]
fn selection_strokes_that_change_nothing_record_nothing() {
    let (mut editor, _) = editor();
    editor.set_tool(select_rect()).unwrap();
    // A click deselects, and there is nothing to deselect.
    let e = drag(&mut editor, &[(3, 3)]);
    assert!(!e.history && !editor.can_undo());
    assert!(!e.selection);
    // The same rectangle twice is one step.
    editor.pointer_down((1, 1), NONE).unwrap();
    assert!(editor.pointer_move((4, 4), NONE).unwrap().selection);
    let e = editor.pointer_up((4, 4), NONE).unwrap();
    assert!(!e.selection && e.history);
    let e = drag(&mut editor, &[(1, 1), (4, 4)]);
    assert!(!e.selection && !e.history);
    editor.undo().unwrap();
    assert!(!editor.can_undo());
    assert!(editor.selection().is_none());
}

#[test]
fn magic_wand_is_undoable() {
    let (mut editor, _) = editor();
    drag(&mut editor, &[(0, 0), (7, 0)]);
    editor.set_tool(MagicWand::new()).unwrap();
    assert!(editor.pointer_down((2, 0), NONE).unwrap().selection);
    editor.pointer_up((2, 0), NONE).unwrap();
    assert_eq!(editor.selection().map(|s| s.count()), Some(8));
    // Clicking the same area again changes nothing.
    assert!(!editor.pointer_down((5, 0), NONE).unwrap().selection);
    let e = editor.pointer_up((5, 0), NONE).unwrap();
    assert!(!e.selection && !e.history);
    editor.undo().unwrap();
    assert!(editor.selection().is_none());
    assert!(editor.can_undo());
}

#[test]
fn select_all_deselect_and_invert() {
    let (mut editor, _) = editor();
    let e = editor.invert_selection().unwrap();
    assert!(e.selection && e.history);
    assert_eq!(editor.selection().map(|s| s.count()), Some(64));
    // Select all again changes nothing and records nothing.
    let e = editor.select_all().unwrap();
    assert!(e.is_empty());
    // Inverting everything leaves no selection.
    editor.invert_selection().unwrap();
    assert!(editor.selection().is_none());
    assert!(editor.deselect().unwrap().is_empty());

    editor.set_tool(select_rect()).unwrap();
    drag(&mut editor, &[(-2, -2), (1, 1)]);
    editor.invert_selection().unwrap();
    assert_eq!(editor.selection().map(|s| s.count()), Some(60));
    editor.deselect().unwrap();
    for _ in 0..4 {
        editor.undo().unwrap();
    }
    assert_eq!(editor.selection().map(|s| s.count()), Some(64));
}

#[test]
fn cancel_takes_back_the_stroke_and_records_nothing() {
    let (mut editor, ink) = editor();
    drag(&mut editor, &[(0, 7)]);
    editor.pointer_down((0, 0), NONE).unwrap();
    editor.pointer_move((5, 0), NONE).unwrap();
    let e = editor.cancel().unwrap();
    assert!(!editor.in_stroke());
    assert!(e.changes.contains(&Change::Pixels {
        layer: ink,
        frame: 0,
        rect: rect(0, 0, 6, 1)
    }));
    assert!(!e.history);
    assert_eq!(pixel(&editor, ink, 3, 0), 0);
    // The earlier stroke is still the one to undo.
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 0, 7), 0);
    assert!(!editor.can_undo());

    // A cancelled selection drag puts the selection back.
    editor.select_all().unwrap();
    editor.set_tool(select_rect()).unwrap();
    editor.pointer_down((1, 1), NONE).unwrap();
    editor.pointer_move((2, 2), NONE).unwrap();
    assert_eq!(editor.selection().map(|s| s.count()), Some(4));
    let e = editor.cancel().unwrap();
    assert!(e.selection && !e.history);
    assert_eq!(editor.selection().map(|s| s.count()), Some(64));
}

#[test]
fn commands_wait_for_the_stroke() {
    let (mut editor, ink) = editor();
    drag(&mut editor, &[(0, 0)]);
    editor.pointer_down((1, 1), NONE).unwrap();
    let busy = Err(EditorError::StrokeInProgress);
    assert_eq!(editor.undo(), busy);
    assert_eq!(editor.redo(), busy);
    assert_eq!(editor.set_tool(Eraser::new()), busy);
    assert_eq!(editor.select_all(), busy);
    assert_eq!(editor.deselect(), busy);
    assert_eq!(editor.invert_selection(), busy);
    assert_eq!(editor.set_history_limit(3), busy);
    assert_eq!(editor.pointer_down((2, 2), NONE), busy);
    assert_eq!(
        editor.add_layer("x", Place::Top, PixelFormat::Rgba).err(),
        Some(EditorError::StrokeInProgress)
    );
    assert!(matches!(editor.tool(), AnyTool::Pencil(_)));
    assert!(editor.in_stroke());

    editor.pointer_up((1, 2), NONE).unwrap();
    assert_eq!(pixel(&editor, ink, 1, 2), 1);
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 1, 2), 0);
    assert_eq!(pixel(&editor, ink, 0, 0), 1);
}

#[test]
fn color_layer_and_frame_apply_from_the_next_stroke() {
    let (mut editor, ink) = editor();
    let (other, _) = editor
        .add_layer("other", Place::Top, PixelFormat::Indexed)
        .unwrap();
    editor.edit(|doc| doc.add_frame(1)).unwrap();
    editor.set_layer(ink).unwrap();
    editor.set_color(RED);

    editor.pointer_down((0, 0), NONE).unwrap();
    let e = editor.set_color(BLUE);
    assert!(e.color);
    let e = editor.set_layer(other).unwrap();
    assert!(e.layer);
    let e = editor.set_frame(1).unwrap();
    assert!(e.frame);
    editor.pointer_up((3, 0), NONE).unwrap();
    assert_eq!(pixel(&editor, ink, 3, 0), 1);
    assert!(editor.document().layer(other).unwrap().cel(0).is_none());

    drag(&mut editor, &[(0, 1)]);
    let read = editor
        .document()
        .read_indexed(other, 1, rect(0, 1, 1, 1))
        .unwrap();
    assert_eq!(read.pixels(), &[2]);

    // Unchanged values report nothing.
    assert!(!editor.set_color(BLUE).color);
    assert!(!editor.set_frame(1).unwrap().frame);
}

#[test]
fn set_layer_and_frame_check_their_argument() {
    let (mut editor, ink) = editor();
    let mut other = Document::new(8, 8).unwrap();
    let mut ghost = ink;
    for _ in 0..4 {
        ghost = other.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    }
    assert_ne!(ghost, ink);
    assert_eq!(
        editor.set_layer(ghost),
        Err(EditorError::Document(DocumentError::UnknownLayer(ghost)))
    );
    assert_eq!(
        editor.set_frame(1),
        Err(EditorError::Document(DocumentError::FrameOutOfRange {
            frame: 1,
            count: 1
        }))
    );
    assert_eq!(editor.layer(), Some(ink));
}

#[test]
fn switching_tools_mid_stroke_fails_and_keeps_the_stroke() {
    let (mut editor, ink) = editor();
    editor
        .set_tool(ShapeTool::new(ShapeKind::Line, Style::Outline))
        .unwrap();
    editor.pointer_down((0, 0), NONE).unwrap();
    editor.pointer_move((7, 0), NONE).unwrap();
    assert_eq!(
        editor.set_tool(FloodFill::new()),
        Err(EditorError::StrokeInProgress)
    );
    editor.pointer_move((7, 7), NONE).unwrap();
    editor.pointer_up((7, 7), NONE).unwrap();
    assert_eq!(pixel(&editor, ink, 7, 7), 1);
    assert_eq!(pixel(&editor, ink, 7, 0), 0);
    let e = editor.set_tool(FloodFill::new()).unwrap();
    assert!(e.tool);
    assert!(matches!(editor.tool(), AnyTool::FloodFill(_)));
}

#[test]
fn queued_edits_run_after_pointer_up_in_order() {
    let (mut editor, ink) = editor();
    let dot = rect(6, 6, 1, 1);
    // Ids count every call, also one that runs at once.
    let (first, _) = editor.edit(|_| Ok(Vec::new())).unwrap();
    editor.pointer_down((0, 0), NONE).unwrap();
    editor
        .edit(move |doc| doc.write_indexed(ink, 0, dot, &[1], None))
        .unwrap();
    // Fails: index 9 is not in the palette. It is taken back and reported.
    let (bad, _) = editor
        .edit(move |doc| doc.write_indexed(ink, 0, dot, &[9], None))
        .unwrap();
    let (last, e) = editor
        .edit(move |doc| doc.write_indexed(ink, 0, dot, &[2], None))
        .unwrap();
    assert!(e.is_empty());
    assert_eq!((first, bad, last), (0, 2, 3));
    assert_eq!(editor.queued_edits(), 3);
    assert_eq!(pixel(&editor, ink, 6, 6), 0);

    let up = editor.pointer_up((1, 0), NONE).unwrap();
    assert_eq!(editor.queued_edits(), 0);
    assert_eq!(pixel(&editor, ink, 6, 6), 2);
    assert_eq!(up.failed.len(), 1);
    assert!(matches!(
        up.failed[0],
        (2, DocumentError::IndexOutOfPalette { index: 9, .. })
    ));
    // The stroke and the queued pixel come as one rectangle of the layer.
    let pixels: Vec<_> = up
        .changes
        .iter()
        .filter(|c| matches!(c, Change::Pixels { .. }))
        .collect();
    assert_eq!(
        pixels,
        vec![&Change::Pixels {
            layer: ink,
            frame: 0,
            rect: rect(1, 0, 6, 7)
        }]
    );

    // Stroke, edit 1 and edit 3 are three steps, undone last first.
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 6, 6), 1);
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 6, 6), 0);
    assert_eq!(pixel(&editor, ink, 1, 0), 1);
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 1, 0), 0);
    assert!(!editor.can_undo());
}

#[test]
fn cancel_also_runs_the_queue() {
    let (mut editor, ink) = editor();
    editor.pointer_down((0, 0), NONE).unwrap();
    editor
        .edit(move |doc| doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[2], None))
        .unwrap();
    let e = editor.cancel().unwrap();
    assert_eq!(pixel(&editor, ink, 0, 0), 2);
    assert!(e.history);
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, ink, 0, 0), 0);
    assert!(!editor.can_undo());
}

#[test]
fn an_edit_outside_a_stroke_runs_at_once() {
    let (mut editor, ink) = editor();
    let (_, e) = editor.edit(move |doc| doc.set_opacity(ink, 10)).unwrap();
    assert_eq!(e.changes, vec![Change::Layer(ink)]);
    assert!(e.history);
    // A failing edit leaves nothing behind.
    let half_done = editor.edit(move |doc| {
        doc.write_indexed(ink, 0, rect(0, 0, 1, 1), &[1], None)?;
        doc.write_indexed(ink, 0, rect(1, 0, 1, 1), &[9], None)
    });
    assert!(matches!(
        half_done,
        Err(EditorError::Document(
            DocumentError::IndexOutOfPalette { .. }
        ))
    ));
    assert_eq!(pixel(&editor, ink, 0, 0), 0);
    // An edit that changes nothing records nothing.
    editor.undo().unwrap();
    assert!(!editor.can_undo());
    editor.edit(|_| Ok(Vec::new())).unwrap();
    assert!(!editor.can_undo());
}

#[test]
fn removing_the_active_layer_or_frame_moves_to_another() {
    let (mut editor, ink) = editor();
    let (top, e) = editor
        .add_layer("top", Place::Top, PixelFormat::Rgba)
        .unwrap();
    assert!(e.layer && e.history);
    assert_eq!(e.changes, vec![Change::Layers]);
    assert_eq!(editor.layer(), Some(top));

    let (_, e) = editor.edit(move |doc| doc.remove_layer(top)).unwrap();
    assert!(e.layer);
    assert_eq!(editor.layer(), Some(ink));
    editor.edit(move |doc| doc.remove_layer(ink)).unwrap();
    assert_eq!(editor.layer(), None);
    let e = editor.undo().unwrap();
    assert!(e.layer);
    assert_eq!(editor.layer(), Some(ink));

    editor.edit(|doc| doc.add_frame(1)).unwrap();
    editor.set_frame(1).unwrap();
    let e = editor.undo().unwrap();
    assert!(e.frame);
    assert_eq!(editor.frame(), 0);
}

#[test]
fn tool_errors_start_no_stroke() {
    let (mut editor, ink) = editor();
    editor.edit(move |doc| doc.set_locked(ink, true)).unwrap();
    editor.set_tool(select_rect()).unwrap();
    // A selection tool does not mind the lock; a painting tool does.
    drag(&mut editor, &[(0, 0), (2, 2)]);
    editor.set_tool(Pencil::new()).unwrap();
    assert_eq!(
        editor.pointer_down((0, 0), NONE),
        Err(EditorError::Tool(ToolError::Document(
            DocumentError::Locked(ink)
        )))
    );
    assert!(!editor.in_stroke());
    assert!(editor.can_undo());
}

#[test]
fn history_limit_counts_every_step() {
    let (mut editor, ink) = editor();
    editor.set_history_limit(2).unwrap();
    drag(&mut editor, &[(0, 0)]);
    editor.select_all().unwrap();
    drag(&mut editor, &[(1, 0)]);
    editor.deselect().unwrap();
    // Two steps are left: the second stroke and the deselect.
    editor.undo().unwrap();
    editor.undo().unwrap();
    assert!(!editor.can_undo());
    assert_eq!(pixel(&editor, ink, 1, 0), 0);
    assert_eq!(pixel(&editor, ink, 0, 0), 1);
    assert!(editor.selection().is_some());
    editor.redo().unwrap();
    editor.redo().unwrap();
    assert_eq!(pixel(&editor, ink, 1, 0), 1);
    assert!(editor.selection().is_none());

    // Strokes only: the document drops the same steps as the editor.
    for x in 2..8 {
        drag(&mut editor, &[(x, 0)]);
    }
    editor.undo().unwrap();
    editor.undo().unwrap();
    assert!(!editor.can_undo());
    assert_eq!(pixel(&editor, ink, 5, 0), 1);
    assert_eq!(pixel(&editor, ink, 6, 0), 0);

    editor.redo().unwrap();
    let e = editor.set_history_limit(0).unwrap();
    assert!(e.history);
    assert!(!editor.can_undo());
    editor.select_all().unwrap();
    drag(&mut editor, &[(0, 4)]);
    assert!(!editor.can_undo());
    assert_eq!(editor.history_limit(), 0);
}

#[test]
fn a_lower_limit_after_undo_keeps_history_in_step() {
    let (mut editor, ink) = editor();
    for x in 0..4 {
        drag(&mut editor, &[(x, 0)]);
    }
    for _ in 0..4 {
        editor.undo().unwrap();
    }
    editor.set_history_limit(2).unwrap();
    for _ in 0..4 {
        editor.redo().unwrap();
    }
    assert!(!editor.can_redo());
    editor.undo().unwrap();
    editor.undo().unwrap();
    assert!(!editor.can_undo());
    assert_eq!(pixel(&editor, ink, 1, 0), 1);
    assert_eq!(pixel(&editor, ink, 2, 0), 0);
}

#[test]
fn into_document_ends_an_open_stroke_and_clears_history() {
    let (mut first, ink) = editor();
    first.pointer_down((0, 0), NONE).unwrap();
    let doc = first.into_document();
    assert!(!doc.is_step_open());
    assert_eq!(
        doc.read_indexed(ink, 0, rect(0, 0, 1, 1)).unwrap().pixels(),
        &[1]
    );
    assert!(!doc.can_undo() && !doc.can_redo());

    // An undone stroke under a selection step leaves no redo in the document.
    let (mut second, _) = editor();
    drag(&mut second, &[(0, 0)]);
    second.undo().unwrap();
    second.select_all().unwrap();
    assert!(second.document().can_redo());
    let doc = second.into_document();
    assert!(!doc.can_undo() && !doc.can_redo());
}

#[test]
fn errors_display_and_chain() {
    use std::error::Error;
    let error = EditorError::Tool(ToolError::InProgress);
    assert_eq!(error.to_string(), "a stroke is already in progress");
    assert!(error.source().is_some());
    assert_eq!(
        EditorError::StrokeInProgress.to_string(),
        "a stroke is in progress"
    );
    assert!(EditorError::NoLayer.source().is_none());
    assert!(format!("{:?}", editor().0).contains("in_stroke"));
}

#[test]
fn an_editor_is_send_and_sync() {
    fn both<T: Send + Sync>() {}
    both::<Editor>();
    both::<Events>();
    both::<EditorError>();
}

#[test]
fn set_tool_refuses_a_tool_in_the_middle_of_a_stroke() {
    let (mut editor, _) = editor();
    editor.set_tool(select_rect()).unwrap();
    editor.pointer_down((0, 0), NONE).unwrap();
    editor.pointer_move((3, 3), NONE).unwrap();
    let saved = editor.tool().clone();
    editor.cancel().unwrap();
    assert_eq!(
        editor.set_tool(saved),
        Err(EditorError::Tool(ToolError::InProgress))
    );
    // The editor is not wedged: the next stroke starts and ends as usual.
    drag(&mut editor, &[(5, 5), (6, 6)]);
    assert!(!editor.in_stroke());
    assert_eq!(
        editor.selection().and_then(|s| s.bounds()),
        Some((5, 5, 2, 2))
    );
    editor.undo().unwrap();
    assert!(editor.selection().is_none());
}

#[test]
fn replacing_the_document_in_an_edit_clears_history() {
    let (mut editor, ink) = editor();
    for x in 0..3 {
        drag(&mut editor, &[(x, 0)]);
    }
    let fresh = Document::with_palette(8, 8, palette(), Some(0)).unwrap();
    let (_, e) = editor
        .edit(move |doc| {
            *doc = fresh;
            Ok(vec![Change::Layers])
        })
        .unwrap();
    assert!(e.history && e.layer);
    assert!(!editor.can_undo() && !editor.can_redo());
    assert!(!editor.document().can_undo());
    assert_eq!(editor.layer(), None);
    assert!(editor.document().layer(ink).is_none());
    // Undo has nothing to take back, and new steps work as before.
    assert!(editor.undo().unwrap().is_empty());
    let (layer, _) = editor
        .add_layer("new", Place::Top, PixelFormat::Indexed)
        .unwrap();
    drag(&mut editor, &[(1, 1)]);
    editor.undo().unwrap();
    editor.undo().unwrap();
    assert!(editor.document().layer(layer).is_none());
    assert!(!editor.can_undo());
}

#[test]
fn history_flag_comes_with_every_step() {
    let (mut editor, _) = editor();
    assert!(drag(&mut editor, &[(0, 0)]).history);
    // can_undo stays true from here on, yet each new step is reported.
    assert!(drag(&mut editor, &[(1, 0)]).history);
    assert!(editor.select_all().unwrap().history);
    assert!(editor.undo().unwrap().history);
    assert!(editor.undo().unwrap().history);
    assert!(editor.redo().unwrap().history);
    // Commands that add no step leave it unset.
    assert!(!editor.set_color(BLUE).history);
    assert!(!editor.set_frame(0).unwrap().history);
    assert!(!editor.pointer_down((2, 2), NONE).unwrap().history);
    assert!(!editor.pointer_move((3, 2), NONE).unwrap().history);
    assert!(editor.pointer_up((3, 2), NONE).unwrap().history);
}

#[test]
fn the_active_frame_follows_frame_edits() {
    let (mut editor, _) = editor();
    for _ in 0..3 {
        editor.edit(|doc| doc.add_frame(0)).unwrap();
    }
    let key = |editor: &Editor, frame| editor.document().frame_key(frame);
    editor.set_frame(1).unwrap();
    let active = key(&editor, 1);

    // A frame removed before the active one shifts its index down.
    let (_, e) = editor.edit(|doc| doc.remove_frame(0)).unwrap();
    assert!(e.frame);
    assert_eq!(editor.frame(), 0);
    assert_eq!(key(&editor, 0), active);
    // A frame added before it shifts it up.
    let (_, e) = editor.edit(|doc| doc.add_frame(0)).unwrap();
    assert!(e.frame);
    assert_eq!((editor.frame(), key(&editor, 1)), (1, active));
    // A frame added after it changes nothing for it.
    let (_, e) = editor.edit(|doc| doc.add_frame(4)).unwrap();
    assert!(!e.frame);
    assert_eq!(editor.frame(), 1);
    // Moving it moves the active index along. Frames that are all alike do not move.
    editor.edit(|doc| doc.set_frame_duration(1, 200)).unwrap();
    let (_, e) = editor.edit(|doc| doc.move_frame(1, 3)).unwrap();
    assert!(e.frame);
    assert_eq!((editor.frame(), key(&editor, 3)), (3, active));
    // Undo puts it back at 1.
    assert!(editor.undo().unwrap().frame);
    assert_eq!((editor.frame(), key(&editor, 1)), (1, active));

    // Removing it makes the frame that takes its index active.
    let next = key(&editor, 2);
    let (_, e) = editor.edit(|doc| doc.remove_frame(1)).unwrap();
    assert!(e.frame);
    assert_eq!((editor.frame(), key(&editor, 1)), (1, next));
    // The last frame removed: the new last frame.
    let count = editor.document().frame_count();
    editor.set_frame(count - 1).unwrap();
    let (_, e) = editor.edit(move |doc| doc.remove_frame(count - 1)).unwrap();
    assert!(e.frame);
    assert_eq!(editor.frame(), count - 2);
}

#[test]
fn removing_the_active_frame_in_a_queued_edit() {
    let (mut editor, ink) = editor();
    editor.edit(|doc| doc.add_frame(1)).unwrap();
    editor.set_frame(1).unwrap();
    editor.pointer_down((0, 0), NONE).unwrap();
    editor.edit(|doc| doc.remove_frame(0)).unwrap();
    let e = editor.pointer_up((2, 0), NONE).unwrap();
    assert!(e.frame);
    assert_eq!(editor.frame(), 0);
    // The stroke drew in what is now frame 0.
    let read = editor
        .document()
        .read_indexed(ink, 0, rect(2, 0, 1, 1))
        .unwrap();
    assert_eq!(read.pixels(), &[1]);
}

#[test]
fn each_layer_format_has_its_own_color() {
    let (mut editor, ink) = editor();
    let (rgba, e) = editor
        .add_layer("rgba", Place::Top, PixelFormat::Rgba)
        .unwrap();
    // The new layer is RGBA, so the color is the RGBA one.
    assert!(e.color && e.layer);
    assert_eq!(editor.color(), Color::Rgba(Rgba8::opaque(0, 0, 0)));
    // Setting an index keeps drawing on this layer black, and reports the change.
    assert!(editor.set_color(BLUE).color);
    assert_eq!(editor.color(), Color::Rgba(Rgba8::opaque(0, 0, 0)));
    drag(&mut editor, &[(0, 0)]);
    let black = editor
        .document()
        .read_rgba(rgba, 0, rect(0, 0, 1, 1))
        .unwrap();
    assert_eq!(black.as_bytes(), &[0, 0, 0, 255]);

    let e = editor.set_layer(ink).unwrap();
    assert!(e.color && e.layer);
    assert_eq!(editor.color(), BLUE);
    drag(&mut editor, &[(1, 0)]);
    assert_eq!(pixel(&editor, ink, 1, 0), 2);
    // Removing a layer that is not active changes neither.
    let (_, e) = editor.edit(move |doc| doc.remove_layer(rgba)).unwrap();
    assert!(!e.color && !e.layer);
    assert_eq!(editor.color(), BLUE);
}

#[test]
fn a_queued_edit_that_removes_the_strokes_layer() {
    let (mut editor, ink) = editor();
    let (top, _) = editor
        .add_layer("top", Place::Top, PixelFormat::Indexed)
        .unwrap();
    editor.pointer_down((0, 0), NONE).unwrap();
    editor.pointer_move((3, 0), NONE).unwrap();
    editor.edit(move |doc| doc.remove_layer(top)).unwrap();
    let e = editor.pointer_up((3, 1), NONE).unwrap();
    assert!(e.layer);
    assert_eq!(editor.layer(), Some(ink));
    assert!(e.changes.contains(&Change::Layers));
    for change in &e.changes {
        match change {
            Change::Pixels { layer, .. } | Change::Cel { layer, .. } | Change::Layer(layer) => {
                assert_ne!(*layer, top)
            }
            _ => {}
        }
    }
    // Undo brings the layer back with the stroke on it.
    editor.undo().unwrap();
    assert_eq!(pixel(&editor, top, 3, 1), 1);
}

#[test]
fn a_failed_queued_edit_keeps_the_active_frame() {
    let (mut editor, _) = editor();
    for _ in 0..3 {
        editor.edit(|doc| doc.add_frame(0)).unwrap();
    }
    editor.set_frame(2).unwrap();
    let key = editor.document().frame_key(2);
    editor.pointer_down((0, 0), NONE).unwrap();
    editor
        .edit(|doc| {
            doc.remove_frame(2)?;
            Err(DocumentError::LastFrame)
        })
        .unwrap();
    let e = editor.pointer_up((1, 0), NONE).unwrap();
    assert_eq!(e.failed.len(), 1);
    assert_eq!(editor.frame(), 2);
    assert_eq!(editor.document().frame_key(2), key);
    assert!(!e.frame);
}

#[test]
fn undo_returns_to_a_removed_frame() {
    let (mut editor, _) = editor();
    editor.edit(|doc| doc.add_frame(1)).unwrap();
    editor.edit(|doc| doc.add_frame(2)).unwrap();
    let key = |editor: &Editor, frame| editor.document().frame_key(frame);
    let (b, c) = (key(&editor, 1), key(&editor, 2));
    editor.set_frame(1).unwrap();

    let (_, e) = editor.edit(|doc| doc.remove_frame(1)).unwrap();
    assert!(e.frame);
    assert_eq!((editor.frame(), key(&editor, 1)), (1, c));
    let e = editor.undo().unwrap();
    assert!(e.frame);
    assert_eq!((editor.frame(), key(&editor, 1)), (1, b));
    let e = editor.redo().unwrap();
    assert!(e.frame);
    assert_eq!((editor.frame(), key(&editor, 1)), (1, c));

    // A frame chosen after the step is left alone by undo of a step that did not move it.
    editor.undo().unwrap();
    editor.set_frame(0).unwrap();
    editor.edit(|doc| doc.set_frame_duration(2, 30)).unwrap();
    assert!(!editor.undo().unwrap().frame);
    assert_eq!(editor.frame(), 0);
}

#[test]
fn undo_returns_to_the_layer_from_before() {
    let (mut editor, ink) = editor();
    let (top, _) = editor
        .add_layer("top", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let e = editor.undo().unwrap();
    assert!(e.layer);
    assert_eq!(editor.layer(), Some(ink));
    let e = editor.redo().unwrap();
    assert!(e.layer);
    assert_eq!(editor.layer(), Some(top));

    // Removing the bottom layer while it is active moves to the top one; undo moves back.
    editor.set_layer(ink).unwrap();
    editor.edit(move |doc| doc.remove_layer(ink)).unwrap();
    assert_eq!(editor.layer(), Some(top));
    assert!(editor.undo().unwrap().layer);
    assert_eq!(editor.layer(), Some(ink));
    assert!(editor.redo().unwrap().layer);
    assert_eq!(editor.layer(), Some(top));
}
