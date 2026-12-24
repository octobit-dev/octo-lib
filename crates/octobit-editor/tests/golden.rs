//! Golden-image test for `octobit-editor`: a scripted session rendered as a composite.
//! Expected images are in `tests/golden/editor/` at the workspace root; the
//! `octobit-golden` crate explains how to update them.

use octobit_core::{Document, Palette, PixelFormat, Place, Rect, Rgba8, Style};
use octobit_editor::{Editor, Modifiers};
use octobit_tools::{
    Color, FloodFill, Pencil, SelectShape, SelectTool, SelectionMode, ShapeKind, ShapeTool,
};

const NONE: Modifiers = Modifiers::new();
const W: u32 = 48;
const H: u32 = 32;

fn drag(editor: &mut Editor, points: &[(i32, i32)]) {
    let (&first, rest) = points.split_first().unwrap();
    editor.pointer_down(first, NONE).unwrap();
    for &p in rest {
        editor.pointer_move(p, NONE).unwrap();
    }
    editor.pointer_up(*points.last().unwrap(), NONE).unwrap();
}

#[test]
fn session() {
    let palette = Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
        Rgba8::opaque(41, 173, 255),
        Rgba8::opaque(255, 236, 39),
    ])
    .unwrap();
    let doc = Document::with_palette(W, H, palette, Some(0)).unwrap();
    let mut editor = Editor::new(doc);

    // A dark RGBA background, filled through the editor.
    let (background, _) = editor
        .add_layer("background", Place::Top, PixelFormat::Rgba)
        .unwrap();
    editor.set_tool(FloodFill::new()).unwrap();
    editor
        .set_color(Color::Rgba(Rgba8::opaque(29, 43, 83)))
        .unwrap();
    drag(&mut editor, &[(0, 0)]);
    let (ink, _) = editor
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();

    // A frame of white pencil strokes.
    editor.set_tool(Pencil::new()).unwrap();
    editor.set_color(Color::Index(1)).unwrap();
    drag(&mut editor, &[(1, 1), (46, 1), (46, 30), (1, 30), (1, 1)]);

    // Select a rectangle, add an ellipse to it, and fill the selection red.
    editor
        .set_tool(SelectTool::new(
            SelectShape::Rectangle,
            SelectionMode::Replace,
        ))
        .unwrap();
    drag(&mut editor, &[(4, 4), (20, 14)]);
    editor
        .set_tool(SelectTool::new(SelectShape::Ellipse, SelectionMode::Add))
        .unwrap();
    drag(&mut editor, &[(14, 10), (30, 26)]);
    editor.set_tool(FloodFill::new()).unwrap();
    editor.set_color(Color::Index(2)).unwrap();
    drag(&mut editor, &[(10, 10)]);

    // Invert, scribble green outside the red area, then undo the scribble and the invert.
    editor.invert_selection().unwrap();
    editor.set_tool(Pencil::new()).unwrap();
    editor.set_color(Color::Index(3)).unwrap();
    drag(&mut editor, &[(3, 20), (40, 3)]);
    editor.undo().unwrap();
    editor.undo().unwrap();

    // A blue line clipped to the selection, with a queued yellow dot that lands after it.
    editor
        .set_tool(ShapeTool::new(ShapeKind::Line, Style::Outline))
        .unwrap();
    editor.set_color(Color::Index(4)).unwrap();
    editor.pointer_down((2, 28), NONE).unwrap();
    editor.pointer_move((30, 2), NONE).unwrap();
    let dot = Rect {
        x: 16,
        y: 15,
        width: 1,
        height: 1,
    };
    editor
        .edit(move |doc| doc.write_indexed(ink, 0, dot, &[5], None))
        .unwrap();
    editor.pointer_move((44, 22), NONE).unwrap();
    editor.pointer_up((44, 22), NONE).unwrap();

    // Deselect and draw a yellow rectangle outline, then undo and redo it.
    editor.deselect().unwrap();
    editor
        .set_tool(ShapeTool::new(ShapeKind::Rectangle, Style::Outline))
        .unwrap();
    editor.set_color(Color::Index(5)).unwrap();
    drag(&mut editor, &[(34, 4), (44, 12)]);
    editor.undo().unwrap();
    editor.redo().unwrap();

    assert_eq!(editor.layer(), Some(ink));
    assert!(editor.document().layer(background).is_some());
    let rect = Rect {
        x: 0,
        y: 0,
        width: W,
        height: H,
    };
    let image = editor.document().composite(0, rect).unwrap();
    octobit_golden::check_rgba("editor/session.png", &image);
}
