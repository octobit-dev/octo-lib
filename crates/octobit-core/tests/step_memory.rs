//! Steps with little memory left. Calls that return an error fail with one and change
//! nothing, and the calls that cannot fail, such as [`Document::end_step`], need no memory:
//! an allocation that fails there would abort this test.
//!
//! One test, because the limit holds for the whole process.

use octobit_core::{
    BufferError, Change, Document, DocumentError, LayerId, PixelFormat, Place, Rect,
};
#[cfg(target_family = "wasm")]
use octobit_core::{Palette, Rgba8};

#[cfg(not(target_family = "wasm"))]
mod limit {
    use std::alloc::System;

    use cap::Cap;

    #[global_allocator]
    static MEMORY: Cap<System> = Cap::new(System, usize::MAX);

    /// Runs `f` with only `free` bytes left.
    pub fn with_free<T>(free: usize, f: impl FnOnce() -> T) -> T {
        MEMORY.set_limit(MEMORY.allocated() + free).unwrap();
        let result = f();
        MEMORY.set_limit(usize::MAX).unwrap();
        result
    }
}

#[cfg(target_family = "wasm")]
mod limit {
    /// Takes all memory except one hole of `free` bytes while `f` runs.
    pub fn with_free<T>(free: usize, f: impl FnOnce() -> T) -> T {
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
}

use limit::with_free;

const RED: [u8; 4] = [255, 0, 0, 255];

/// Free bytes from none to more than any small part of a step takes.
const FREE: [usize; 12] = [
    0, 40, 120, 200, 400, 1000, 4096, 30_000, 60_000, 100_000, 200_000, 400_000,
];

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Paints a dot away from the edges, so that the step has an image to crop at its end.
fn dot(doc: &mut Document, layer: LayerId, i: u32) -> Result<Vec<Change>, DocumentError> {
    doc.write_rgba(layer, 0, rect(10 + i % 40, 10 + i % 37, 1, 1), &RED, None)
}

fn is_memory(error: &DocumentError) -> bool {
    matches!(error, DocumentError::Buffer(BufferError::TooLarge { .. }))
}

/// A document with `layers` layers, whose cels show in `frames` frames.
fn document(layers: u32, frames: usize) -> (Document, Vec<LayerId>) {
    let mut doc = Document::new(64, 64).unwrap();
    let mut ids = Vec::new();
    for frame in 1..frames {
        doc.add_frame(frame).unwrap();
    }
    for i in 0..layers {
        let id = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
        dot(&mut doc, id, i).unwrap();
        for frame in 1..frames {
            doc.link_cel(id, 0, frame).unwrap();
        }
        ids.push(id);
    }
    doc.clear_history();
    (doc, ids)
}

/// Ends `open` with every amount of free memory, and checks it against the same step ended
/// with enough, also after undo and redo.
fn ends_with_any_memory(open: &Document, end: fn(&mut Document)) {
    let mut expected = open.clone();
    end(&mut expected);
    let after = expected.clone();
    expected.undo().unwrap();
    for free in FREE {
        let mut doc = open.clone();
        with_free(free, || end(&mut doc));
        assert!(!doc.is_step_open());
        assert_eq!(doc, after);
        doc.undo().unwrap();
        assert_eq!(doc, expected);
        doc.redo().unwrap();
        assert_eq!(doc, after);
    }
}

fn steps_end() {
    // Every length around those where the list of edits is full, with one crop and several.
    for layers in [1, 3, 12] {
        let (start, ids) = document(layers, 1);
        let mut doc = start.clone();
        doc.begin_step();
        for i in 0..1100u32 {
            let layer = ids[i as usize % ids.len()];
            dot(&mut doc, layer, i + 50).unwrap();
            let edits = i + 1;
            let near = [4, 8, 16, 32, 64, 128, 256, 512, 1024]
                .iter()
                .any(|full| edits + 2 * layers >= *full && edits <= full + 2);
            if near && (layers == 1 || edits.is_multiple_of(7)) {
                ends_with_any_memory(&doc, Document::end_step);
            }
        }
    }

    // Cels linked in many frames, each of which a crop moves.
    let (mut doc, ids) = document(2, 300);
    doc.begin_step();
    for i in 0..9 {
        dot(&mut doc, ids[i % 2], 100 + i as u32).unwrap();
    }
    ends_with_any_memory(&doc, Document::end_step);

    // Nested steps, with edits before, in and after them.
    let (mut doc, ids) = document(3, 1);
    doc.begin_step();
    dot(&mut doc, ids[0], 100).unwrap();
    with_free(0, || doc.begin_step());
    dot(&mut doc, ids[1], 200).unwrap();
    with_free(0, || {
        doc.begin_step();
        doc.begin_step();
    });
    dot(&mut doc, ids[0], 300).unwrap();
    ends_with_any_memory(&doc, |doc| {
        for _ in 0..4 {
            doc.end_step();
        }
    });
    with_free(0, || doc.end_step());
    dot(&mut doc, ids[2], 400).unwrap();
    ends_with_any_memory(&doc, |doc| {
        for _ in 0..3 {
            doc.end_step();
        }
    });
    // An edit that is no pixel write crops first, and fails then.
    with_free(0, || {
        if cfg!(target_family = "wasm") {
            assert!(is_memory(&doc.set_opacity(ids[0], 7).unwrap_err()));
        }
        doc.end_step();
        doc.end_step();
        doc.end_step();
    });
    assert!(doc.can_undo() && !doc.is_step_open());

    // A full list of undo steps, and a step that ends without an own edit.
    let (mut doc, ids) = document(1, 1);
    doc.set_history_limit(usize::MAX);
    for i in 0..140 {
        with_free(0, || doc.begin_step());
        dot(&mut doc, ids[0], 90 + i).unwrap();
        with_free(0, || doc.end_step());
        with_free(0, || {
            doc.begin_step();
            doc.end_step();
        });
    }
    assert_eq!(doc.recorded_steps(), 140 + 2);

    // The calls beside `end_step` that end a step.
    let (mut doc, ids) = document(1, 1);
    doc.begin_step();
    dot(&mut doc, ids[0], 500).unwrap();
    let mut cleared = doc.clone();
    with_free(0, || cleared.clear_history());
    doc.end_step();
    assert_eq!(cleared, doc);
}

/// Calls `call` with more and more memory until it works. Before that it must leave the
/// document as it was. Returns how often it failed.
#[cfg(target_family = "wasm")]
fn sweep(
    doc: &mut Document,
    call: impl Fn(&mut Document) -> Result<Vec<Change>, DocumentError>,
) -> usize {
    let before = doc.clone();
    for attempt in 0.. {
        match with_free(attempt * attempt * 512, || call(doc)) {
            Ok(_) => return attempt,
            Err(error) => assert!(is_memory(&error), "{error}"),
        }
        assert_eq!(*doc, before);
        assert_eq!(doc.is_step_open(), before.is_step_open());
    }
    unreachable!()
}

/// Only WebAssembly checks for the memory of small lists, so only there can memory run out
/// anywhere.
#[cfg(target_family = "wasm")]
fn calls_fail_and_change_nothing() {
    let (mut doc, ids) = document(2, 4);
    let start = doc.clone();
    doc.begin_step();
    assert!(sweep(&mut doc, |doc| dot(doc, ids[0], 60)) > 0);
    let outer = doc.clone();
    doc.begin_step();
    assert!(sweep(&mut doc, |doc| dot(doc, ids[1], 90)) > 0);
    let spans = [20, 60].map(|y| octobit_core::Span {
        y,
        left: 9,
        right: 9,
    });
    let bytes = RED.repeat(2);
    let ink = ids[0];
    assert!(sweep(&mut doc, |doc| doc.write_spans(ink, 0, &spans, &bytes)) > 0);
    // The crop at the start of this call changes the size of the cels, but no pixel.
    let opacity = |doc: &mut Document| doc.set_opacity(ink, 90);
    doc.set_opacity(ink, 80).unwrap();
    assert!(sweep(&mut doc, opacity) > 0);
    dot(&mut doc, ink, 150).unwrap();
    assert!(sweep(&mut doc, Document::cancel_step) > 0);
    assert_eq!(doc, outer);
    dot(&mut doc, ink, 170).unwrap();
    with_free(0, || doc.end_step());
    let after = doc.clone();
    assert!(sweep(&mut doc, Document::undo) > 0);
    assert_eq!(doc, start);
    assert!(sweep(&mut doc, Document::redo) > 0);
    assert_eq!(doc, after);

    // New cels, by a write and by spans.
    doc.add_frame(0).unwrap();
    assert!(sweep(&mut doc, |doc| dot(doc, ink, 3)) > 0);
    doc.undo().unwrap();
    assert!(sweep(&mut doc, |doc| doc.write_spans(ink, 0, &spans, &bytes)) > 0);

    let colors = (0..=255).map(|i| Rgba8::new(i, 0, 0, 255)).collect();
    doc.set_palette(Palette::new(colors).unwrap()).unwrap();
    let color = Rgba8::new(1, 2, 3, 255);
    assert!(sweep(&mut doc, |doc| doc.set_palette_color(3, color)) > 0);
}

/// The list of edits of a long step, which doubles from 100 KB or more. The limits lie in the
/// middle of what that takes, so small changes in what else is allocated do not matter.
#[cfg(not(target_family = "wasm"))]
fn calls_fail_and_change_nothing() {
    let (mut doc, ids) = document(1, 1);
    // The image covers the canvas, so no write grows it.
    doc.write_rgba(ids[0], 0, rect(63, 63, 1, 1), &RED, None)
        .unwrap();
    let start = doc.clone();
    doc.begin_step();
    let mut failed = 0;
    for i in 0..2100u32 {
        let write = |doc: &mut Document| {
            let color = i.to_le_bytes().map(|b| b | 1);
            doc.write_rgba(ids[0], 0, rect(i % 64, 7, 1, 1), &color, None)
        };
        if i < 1000 {
            write(&mut doc).unwrap();
            continue;
        }
        let before = i.is_multiple_of(1024).then(|| doc.clone());
        if let Err(error) = with_free(80_000, || write(&mut doc)) {
            assert!(is_memory(&error), "{error}");
            assert!(doc.is_step_open());
            assert!(before.is_none_or(|before| doc == before));
            failed += 1;
            write(&mut doc).unwrap();
        }
    }
    assert_eq!(failed, 2);
    ends_with_any_memory(&doc, Document::end_step);
    with_free(0, || doc.end_step());
    let after = doc.clone();
    doc.undo().unwrap();
    assert_eq!(doc, start);
    doc.redo().unwrap();
    assert_eq!(doc, after);
}

#[test]
fn steps_end_without_memory() {
    calls_fail_and_change_nothing();
    steps_end();
}
