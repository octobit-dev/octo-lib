//! Recording with real memory running out, which only WebAssembly reports: the drawing
//! stays, the log catches up, and an allocation that nobody checks would abort this test.

#![cfg(all(target_family = "wasm", feature = "octo"))]

use octobit_core::octo::OctoError;
use octobit_core::octo::history::{Entry, Session, Source};
use octobit_core::{BufferError, Document, DocumentError, PixelFormat, Place, Rect};
use octobit_editor::{Editor, EditorError, LogTrouble, Modifiers};

/// Takes all memory except one hole of `free` bytes and many of 1 KiB while `f` runs. Ending a
/// stroke makes small allocations that it cannot check, with a log or without.
fn with_free<T>(free: usize, f: impl FnOnce() -> T) -> T {
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(1 << 16);
    let hole = vec![0u8; free];
    let mut small = Vec::with_capacity(256);
    for _ in 0..256 {
        small.push(vec![0u8; 1024]);
        // Keeps the holes apart.
        blocks.push(vec![0u8; 16]);
    }
    for shift in (4..30).rev() {
        let mut block = Vec::new();
        while blocks.len() < blocks.capacity() && block.try_reserve_exact(1 << shift).is_ok() {
            blocks.push(std::mem::take(&mut block));
        }
    }
    assert!(blocks.len() < blocks.capacity(), "memory is not full");
    drop(std::hint::black_box((hole, small)));
    let out = f();
    drop(std::hint::black_box(blocks));
    out
}

fn is_memory(error: &OctoError) -> bool {
    matches!(
        error,
        OctoError::OutOfMemory
            | OctoError::Document(DocumentError::Buffer(BufferError::TooLarge { .. }))
    )
}

#[test]
fn a_recording_survives_full_memory() {
    let mut doc = Document::new(400, 400).unwrap();
    let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    let mut editor = Editor::new(doc);
    let mut info = octobit_core::octo::Info::default();
    let none = Modifiers::new();
    // Starting needs memory too, and a start that fails leaves no recording.
    let mut attempt = 0;
    loop {
        let session = Session::default();
        let start = || editor.start_recording(&info, session);
        let Err(error) = with_free(attempt * attempt * 512, start) else {
            break;
        };
        assert!(matches!(&error, EditorError::Log(e) if is_memory(e)));
        assert_eq!(editor.recording(), None);
        attempt += 1;
    }
    assert!(attempt > 0);

    let mut behind = 0;
    let mut sources = Vec::new();
    for free in 0..60usize {
        let y = free as i32 * 5;
        editor.pointer_down((1, y), none).unwrap();
        editor.pointer_move((390, y + 40), none).unwrap();
        let area = Rect {
            x: 0,
            y: 0,
            width: 200,
            height: 200,
        };
        let paint = move |doc: &mut Document| {
            doc.write_rgba(ink, 0, area, &[free as u8 + 1; 160_000], None)
        };
        editor.edit_from(Source::Import, "", paint).unwrap();
        let steps = editor.document().recorded_steps();
        // The memory may end in the stroke, in the edit or in the log. The first two are
        // errors of the editor, and the stroke goes on until there is enough.
        let mut more = 0;
        let events = loop {
            let up = with_free(free * free * 1024 + more, || {
                editor.pointer_up((390, y + 40), none)
            });
            match up {
                Ok(events) => break events,
                Err(error) => {
                    assert!(matches!(error, EditorError::Tool(_)), "{error:?}");
                    more += 1 << 16;
                }
            }
        };
        let made = editor.document().recorded_steps() - steps;
        assert_eq!(made as usize, 2 - events.failed.len());
        sources.push(Source::Tool);
        sources.extend(events.failed.is_empty().then_some(Source::Import));
        if let Some(trouble) = events.log_trouble {
            assert!(matches!(&trouble, LogTrouble::Behind(e) if is_memory(e)));
            behind += 1;
        }
    }
    assert!(behind > 0);

    let mut attempt = 0;
    let save = |editor: &mut Editor, info: &mut _, attempt: usize| {
        with_free(attempt * attempt * 512, || editor.save_log(info)).unwrap()
    };
    while let Some(trouble) = save(&mut editor, &mut info, attempt) {
        assert!(matches!(&trouble, LogTrouble::Behind(e) if is_memory(e)));
        attempt += 1;
    }
    assert!(attempt > 0);
    let status = editor.recording().unwrap();
    assert_eq!((status.gaps, status.restarts, status.lost), (0, 0, false));
    let log = info.history.as_ref().unwrap();
    log.verify(editor.document(), &info).unwrap();
    let mut found = Vec::new();
    for segment in log.segments() {
        for entry in segment.unwrap().entries() {
            if let Entry::Step(step) = entry.unwrap() {
                found.push(step.source);
            }
        }
    }
    // A step that waited together with one of another source is a script's.
    assert_eq!(found.len(), sources.len());
    for (found, expected) in found.iter().zip(&sources) {
        assert!(found == expected || *found == Source::Script);
    }
    assert!(found.contains(&Source::Tool) && found.contains(&Source::Import));
}
