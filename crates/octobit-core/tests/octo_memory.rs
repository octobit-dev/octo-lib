//! Recording and replaying with real memory running out, which only WebAssembly reports: an
//! allocation that nobody checks would abort this whole test. `octo/v2/history/tests.rs`
//! fails each checked allocation in turn on every system.

#![cfg(all(target_family = "wasm", feature = "octo"))]

use octobit_core::octo::history::{Event, HistoryFault, Recorder, Source};
use octobit_core::octo::{self, Info, OctoError};
use octobit_core::{BufferError, Document, DocumentError, LayerId, PixelFormat, Place, Rect};

/// Takes all memory except one hole of `free` bytes while `f` runs.
fn with_free<T>(free: usize, f: impl FnOnce() -> T) -> T {
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(1 << 16);
    let hole = vec![0u8; free];
    for shift in (4..30).rev() {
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

/// Calls `f` with more and more memory until it works, and returns how often it did not.
fn sweep(mut f: impl FnMut() -> Result<(), OctoError>) -> usize {
    for attempt in 0.. {
        match with_free(attempt * attempt * 512, &mut f) {
            Ok(()) => return attempt,
            Err(
                OctoError::OutOfMemory
                | OctoError::Document(DocumentError::Buffer(BufferError::TooLarge { .. })),
            ) => {}
            Err(error) => panic!("{error:?}"),
        }
    }
    unreachable!()
}

fn paint(doc: &mut Document, layer: LayerId, x: u32, side: u32, value: u8) {
    let area = Rect {
        x,
        y: x,
        width: side,
        height: side,
    };
    let pixels = vec![value; (side * side * 4) as usize];
    doc.write_rgba(layer, 0, area, &pixels, None).unwrap();
}

#[test]
fn a_recorder_survives_full_memory() {
    let mut doc = Document::new(400, 400).unwrap();
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    let acts: [&dyn Fn(&mut Document); 6] = [
        &|doc| paint(doc, ink, 3, 40, 200),
        &|doc| paint(doc, ink, 100, 250, 255),
        // Several steps that are recorded together.
        &|doc| {
            for i in 0..12 {
                paint(doc, ink, i * 20, 150, 100 + i as u8);
            }
        },
        &|doc| {
            doc.step(|doc| {
                for i in 0..400 {
                    doc.set_opacity(ink, (i % 200) as u8)?;
                    doc.set_frame_duration(0, 20 + i)?;
                }
                doc.remove_layer(ink)
            })
            .unwrap();
        },
        &|doc| {
            for _ in 0..5 {
                doc.undo().unwrap();
            }
        },
        &|doc| {
            doc.redo().unwrap();
            doc.redo().unwrap();
        },
    ];
    for act in acts {
        act(&mut doc);
        let before = doc.clone();
        let failed = sweep(|| recorder.record(&mut doc, &info, Source::Tool, "pencil"));
        assert!(failed > 0);
        assert_eq!(doc, before);
    }
    assert!(sweep(|| recorder.save(&mut doc, &mut info)) > 0);
    let log = info.history.as_ref().unwrap();
    log.verify(&doc, &info).unwrap();
    let mut replay = log.replay().unwrap();
    while let Some(event) = replay.advance().unwrap() {
        assert!(!matches!(event, Event::Gap { .. }));
    }

    // The checks and the replay of the log, and a file that gets a gap.
    let failed = sweep(|| match log.verify(&doc, &info) {
        Ok(()) => Ok(()),
        Err(error) => match error.reason {
            HistoryFault::Invalid(error) => Err(error),
            reason => panic!("{reason:?}"),
        },
    });
    assert!(failed > 0);
    paint(&mut doc, ink, 0, 390, 9);
    let mut bytes = Vec::new();
    let failed = sweep(|| {
        bytes = octo::write(&doc, &info)?;
        Ok(())
    });
    assert!(failed > 0);
    let mut read = None;
    let failed = sweep(|| {
        read = Some(read_draft(&bytes)?);
        Ok(())
    });
    assert!(failed > 0);
    let (read, info) = read.unwrap();
    assert_eq!(read, doc);
    let log = info.history.as_ref().unwrap();
    log.verify(&doc, &info).unwrap();
}

fn read_draft(bytes: &[u8]) -> Result<(Document, Info), OctoError> {
    let mut options = octo::ReadOptions::default();
    options.allow_draft = true;
    Ok(octo::read(bytes, &options)?.into_parts())
}
