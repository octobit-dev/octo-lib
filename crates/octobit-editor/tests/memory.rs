//! An editor with little memory: a call that needs more than there is fails with a typed error
//! instead of ending the program, and changes nothing.
//!
//! One test, because the limit holds for the whole process. The limits lie in the middle of a
//! list of 90 KB or more that has to fail, so small changes in what else is allocated do not
//! matter.

use std::alloc::System;

use cap::Cap;
use octobit_core::{BufferError, Document, Palette, PixelFormat, Place, Rect, Rgba8};
use octobit_editor::{Editor, EditorError, Events, Modifiers};
use octobit_tools::{MagicWand, SelectShape, SelectTool, SelectionMode, ToolError};

#[global_allocator]
static MEMORY: Cap<System> = Cap::new(System, usize::MAX);

/// Runs `call` with only `free` bytes left.
fn with_free<T>(free: usize, call: impl FnOnce() -> T) -> T {
    MEMORY.set_limit(MEMORY.allocated() + free).unwrap();
    let result = call();
    MEMORY.set_limit(usize::MAX).unwrap();
    result
}

fn assert_out_of_memory(result: Result<Events, EditorError>) {
    let error = result.expect_err("fits in memory");
    let too_large = matches!(
        error,
        EditorError::Buffer(BufferError::TooLarge { .. })
            | EditorError::Tool(ToolError::Buffer(BufferError::TooLarge { .. }))
    );
    assert!(too_large, "{error}");
}

/// An editor whose selection is every other pixel of the canvas: 1 MiB as a mask and 128 KiB
/// in history.
fn dithered() -> Editor {
    let mut doc = Document::new(1024, 1024).unwrap();
    let ink = doc
        .add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let all = Rect {
        x: 0,
        y: 0,
        width: 1024,
        height: 1024,
    };
    let pixels: Vec<u8> = (0..1024 * 1024)
        .map(|i| u8::from((i / 1024 + i) % 2 == 0))
        .collect();
    doc.set_palette(Palette::new(vec![Rgba8::new(0, 0, 0, 0); 2]).unwrap())
        .unwrap();
    doc.write_indexed(ink, 0, all, &pixels, None).unwrap();
    let mut editor = Editor::new(doc);
    let mut wand = MagicWand::new();
    wand.contiguous = false;
    editor.set_tool(wand).unwrap();
    editor.pointer_down((0, 0), Modifiers::new()).unwrap();
    editor.pointer_up((0, 0), Modifiers::new()).unwrap();
    editor
}

#[test]
fn calls_without_enough_memory_fail_and_change_nothing() {
    let none = Modifiers::new();

    // The copies of the selection that the editor and the tool keep during a stroke.
    let mut editor = dithered();
    let before = editor.selection().cloned();
    let select = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
    editor.set_tool(select).unwrap();
    for free in [100_000, 200_000] {
        assert_out_of_memory(with_free(free, || editor.pointer_down((5, 5), none)));
        assert!(!editor.in_stroke());
        assert!(editor.selection() == before.as_ref());
    }

    // The new selection of an invert.
    for free in [500_000, 1_500_000] {
        assert_out_of_memory(with_free(free, || editor.invert_selection()));
        assert!(editor.selection() == before.as_ref());
    }
    editor.invert_selection().unwrap();
    let inverted = editor.selection().unwrap();
    assert!(inverted.contains(1, 0) && !inverted.contains(0, 0));

    // The search for a layer to draw on, in a group with many children.
    let mut doc = Document::new(1, 1).unwrap();
    doc.set_history_limit(0);
    let group = doc.add_group("", Place::Top).unwrap();
    for _ in 0..40_000 {
        doc.add_group("", Place::Inside(group)).unwrap();
    }
    let mut editor = with_free(100_000, || Editor::new(doc));
    assert_eq!(editor.layer(), None);
    with_free(100_000, || editor.set_frame(0)).unwrap();

    // The lists of steps, which grow while many steps are done and undone.
    let mut editor = Editor::new(Document::new(1, 1).unwrap());
    editor.set_history_limit(usize::MAX).unwrap();
    let toggle = |editor: &mut Editor| match editor.selection() {
        None => editor.select_all(),
        Some(_) => editor.deselect(),
    };
    let mut failed = 0;
    for _ in 0..5000 {
        let selected = editor.selection().is_some();
        if let Err(error) = with_free(90_000, || toggle(&mut editor)) {
            assert_out_of_memory(Err(error));
            assert_eq!(editor.selection().is_some(), selected);
            toggle(&mut editor).unwrap();
            failed += 1;
        }
    }
    assert!(failed > 0);
    let mut failed = 0;
    let mut undone = 0;
    while editor.can_undo() {
        if let Err(error) = with_free(90_000, || editor.undo()) {
            assert_out_of_memory(Err(error));
            editor.undo().unwrap();
            failed += 1;
        }
        undone += 1;
    }
    assert!(failed > 0);
    assert_eq!(undone, 5000);
}
