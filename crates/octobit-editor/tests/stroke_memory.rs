//! Strokes that end with real memory running out, which only WebAssembly reports: an
//! allocation that nobody checks would abort these tests.

#![cfg(target_family = "wasm")]

use octobit_core::{
    BufferError, Change, Document, DocumentError, LayerId, PixelFormat, Place, Rect,
};
use octobit_editor::{Editor, EditorError, Events, Modifiers};
use octobit_tools::ToolError;

/// Takes all memory except one hole of `free` bytes while `f` runs.
fn with_free<T>(free: usize, f: impl FnOnce() -> T) -> T {
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(1 << 16);
    let hole = vec![0u8; free];
    for shift in (0..30).rev() {
        let mut block = Vec::new();
        while blocks.len() < blocks.capacity() && block.try_reserve_exact(1 << shift).is_ok() {
            blocks.push(std::mem::take(&mut block));
        }
    }
    assert!(blocks.len() < blocks.capacity(), "memory is not full");
    drop(std::hint::black_box(hole));
    let out = f();
    drop(std::hint::black_box(blocks));
    out
}

const FREE: [usize; 12] = [
    0, 40, 120, 200, 400, 1000, 4096, 10_000, 30_000, 60_000, 100_000, 200_000,
];

fn is_memory(error: &EditorError) -> bool {
    matches!(
        error,
        EditorError::Buffer(BufferError::TooLarge { .. })
            | EditorError::Tool(ToolError::Buffer(BufferError::TooLarge { .. }))
            | EditorError::Tool(ToolError::Document(DocumentError::Buffer(
                BufferError::TooLarge { .. }
            )))
    )
}

/// An editor in the middle of a stroke of `moves` moves, and where the pointer is.
fn stroke(moves: i32) -> (Editor, LayerId, (i32, i32)) {
    let mut doc = Document::new(1100, 64).unwrap();
    let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    let mut editor = Editor::new(doc);
    editor.pointer_down((0, 0), Modifiers::new()).unwrap();
    let mut at = (0, 0);
    for i in 1..=moves {
        at = (i, i % 50);
        editor.pointer_move(at, Modifiers::new()).unwrap();
    }
    (editor, ink, at)
}

/// Lifts the pointer with `free` bytes of memory, and again with more as long as it fails.
fn lift(editor: &mut Editor, at: (i32, i32), mut free: usize) -> Events {
    loop {
        match with_free(free, || editor.pointer_up(at, Modifiers::new())) {
            Ok(events) => return events,
            Err(error) => assert!(is_memory(&error), "{error:?}"),
        }
        assert!(editor.in_stroke());
        free = free * 2 + 1000;
    }
}

#[test]
fn a_stroke_ends_with_any_memory() {
    for moves in [
        0, 1, 2, 3, 7, 14, 15, 30, 31, 62, 251, 252, 253, 254, 507, 510, 1022,
    ] {
        for free in FREE {
            let (mut editor, _, at) = stroke(moves);
            let steps = editor.document().recorded_steps();
            let events = with_free(free, || editor.pointer_up(at, Modifiers::new()));
            // Nothing is drawn any more, so little is needed, and nothing fails halfway.
            match events {
                Ok(events) => assert!(events.changes.is_empty()),
                Err(error) => {
                    assert!(is_memory(&error), "{error:?}");
                    assert!(editor.in_stroke());
                    lift(&mut editor, at, free);
                }
            }
            assert!(!editor.in_stroke());
            assert_eq!(editor.document().recorded_steps(), steps + 1);
            editor.undo().unwrap();
            let (ink, doc) = (editor.layer().unwrap(), editor.document());
            assert!(doc.layer(ink).unwrap().cel(0).is_none());
        }
    }
}

#[test]
fn queued_edits_end_with_any_memory() {
    let area = Rect {
        x: 0,
        y: 0,
        width: 100,
        height: 40,
    };
    let (mut missing, mut failures) = (0, 0);
    for free in (0..120).map(|i| i * i * 200) {
        let (mut editor, ink, at) = stroke(30);
        for i in 0..5u8 {
            editor
                .edit(move |doc| doc.write_rgba(ink, 0, area, &[i + 1; 16_000], None))
                .unwrap();
            // Many changes at once.
            editor
                .edit(move |doc| {
                    let mut all = Vec::new();
                    for n in 0..400u32 {
                        doc.set_opacity(ink, n as u8)?;
                        let changes = [
                            Change::Layer(ink),
                            Change::Cel {
                                layer: ink,
                                frame: 0,
                            },
                        ];
                        all.try_reserve(2).map_err(|_| BufferError::TooLarge {
                            width: n,
                            height: 1,
                        })?;
                        all.extend(changes);
                    }
                    Ok(all)
                })
                .unwrap();
        }
        let steps = editor.document().recorded_steps();
        let events = lift(&mut editor, at, free);
        let made = editor.document().recorded_steps() - steps;
        assert!(made as usize >= 11 - events.failed.len());
        assert_eq!(editor.queued_edits(), 0);
        failures += events.failed.len();
        // What an edit changed is always redrawn, if need be with everything else.
        if made > 1 {
            let redraw = events.redraw(editor.document(), 0).unwrap();
            assert!(redraw.width >= 100 && redraw.height >= 40, "{redraw:?}");
        }
        missing += usize::from(events.changes.contains(&Change::ColorMode));
        while editor.can_undo() {
            editor.undo().unwrap();
        }
    }
    assert!(failures > 0);
    // Both ways to report happen.
    assert!((1..120).contains(&missing), "{missing}");
}
