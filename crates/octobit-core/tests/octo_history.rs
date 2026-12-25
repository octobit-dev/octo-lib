//! Tests of the history log in `.octo` version 2 files through the public API: recording and
//! replay against documents, gaps, the hash chain, logs of later versions, and broken and
//! hostile logs.

#![cfg(feature = "octo")]

mod octo_support;

use octo_support::{RawChunk, find, join, split};
use octobit_core::octo::history::{
    Entry, Event, HistoryError, HistoryFault, Log, Recorder, Session, Source,
};
use octobit_core::octo::{self, Info, Limit, OctoError, ReadOptions};
use octobit_core::{Document, ImageId, LayerId, Palette, PixelFormat, Place, Rect, Rgba8};

fn drafts() -> ReadOptions {
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    options
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn palette(colors: u8) -> Palette {
    let colors =
        (0..colors).map(|i| Rgba8::new(i * 20, 255 - i * 9, 90, if i == 0 { 0 } else { 255 }));
    Palette::new(colors.collect()).unwrap()
}

fn malformed(reason: &'static str) -> HistoryFault {
    HistoryFault::Invalid(OctoError::Malformed {
        chunk: *b"hIST",
        reason,
    })
}

/// A document in an editor that records it.
struct Editor {
    doc: Document,
    info: Info,
    recorder: Recorder,
    /// The log of the last save.
    log: Log,
}

impl Editor {
    fn new(doc: &Document) -> Self {
        Self::with(doc.clone(), Info::default())
    }

    /// Opens a file and goes on with its log.
    fn open(bytes: &[u8]) -> Self {
        let (doc, info) = read(bytes);
        Self::with(doc, info)
    }

    fn with(mut doc: Document, mut info: Info) -> Self {
        let mut recorder = Recorder::new(&doc, &info).unwrap();
        // Nothing happened yet, so this only gives the log of a new document.
        let known = info.history.clone();
        recorder.save(&mut doc, &mut info).unwrap();
        let log = info.history.clone().unwrap();
        assert!(known.is_none_or(|known| known == log));
        Self {
            doc,
            info,
            recorder,
            log,
        }
    }

    /// Goes on with the document in another recorder, as after a crash of the editor.
    fn again(&mut self) {
        self.recorder = Recorder::new(&self.doc, &self.info).unwrap();
    }

    fn record(&mut self, source: Source, tool: &str) {
        let copy = self.doc.clone();
        self.recorder
            .record(&mut self.doc, &self.info, source, tool)
            .unwrap();
        assert_eq!(self.doc, copy, "recording changed the document");
    }

    fn step<T>(&mut self, f: impl FnOnce(&mut Document) -> T) -> T {
        let out = f(&mut self.doc);
        self.record(Source::Tool, "pencil");
        out
    }

    fn undo(&mut self) {
        self.step(|d| d.undo().unwrap());
    }

    fn redo(&mut self) {
        self.step(|d| d.redo().unwrap());
    }

    /// Changes the document and loses its undo, so the log gets a gap.
    fn unrecorded(&mut self, f: impl FnOnce(&mut Document)) {
        f(&mut self.doc);
        self.doc.clear_history();
        self.doc.add_group("gone", Place::Top).unwrap();
        self.doc.undo().unwrap();
        self.doc.clear_history();
    }

    fn save(&mut self) {
        self.recorder.save(&mut self.doc, &mut self.info).unwrap();
        self.log = self.info.history.clone().unwrap();
        self.log.verify(&self.doc, &self.info).unwrap();
    }

    fn file(&self) -> Vec<u8> {
        octo::write(&self.doc, &self.info).unwrap()
    }
}

/// Returns the kinds of the entries: `S`ession, step `+`, undo `<`, redo `>`, checkpoint
/// `.`, gap `G`, reopened `R`, with `u` for a step that is an undo or a redo.
fn shape(log: &Log) -> String {
    let kind = |entry: &Entry| match entry {
        Entry::Session(_) => 'S',
        Entry::Step(step) if step.source == Source::Undo => 'u',
        Entry::Step(_) => '+',
        Entry::Undo => '<',
        Entry::Redo => '>',
        Entry::Checkpoint(_) => '.',
        Entry::Gap(_) => 'G',
        Entry::Reopened(_) => 'R',
        _ => '?',
    };
    entries(log).iter().map(kind).collect()
}

fn is_gap(entry: &Entry) -> bool {
    matches!(entry, Entry::Gap(_))
}

/// Returns the entries of all segments.
fn entries(log: &Log) -> Vec<Entry> {
    let entries = log
        .segments()
        .flat_map(|segment| segment.unwrap().entries().collect::<Vec<_>>());
    entries.map(Result::unwrap).collect()
}

/// Returns how many gaps a log has.
fn gaps(log: &Log) -> usize {
    entries(log).iter().filter(|e| is_gap(e)).count()
}

fn read(bytes: &[u8]) -> (Document, Info) {
    octo::read(bytes, &drafts()).unwrap().into_parts()
}

/// Replays to the end or to the first error.
fn run(log: &Log) -> Result<(Document, Info), HistoryError> {
    let mut replay = log.replay()?;
    while replay.advance()?.is_some() {}
    Ok(replay.into_parts())
}

/// A log on a 12x10 document with an indexed layer, id 2, whose image 3 (4x3 at (1, 1)) is
/// shown by cel 4, and a group, id 5. The steps of the setup are 1 to 3.
fn setup() -> Editor {
    let doc = Document::with_palette(12, 10, palette(6), Some(0)).unwrap();
    let mut r = Editor::new(&doc);
    r.step(|d| {
        d.add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap()
    });
    r.step(|d| {
        d.write_indexed(LayerId::new(2), 0, rect(1, 1, 4, 3), &[1; 12], None)
            .unwrap()
    });
    r.step(|d| d.add_group("group", Place::Top).unwrap());
    r
}

const INK: LayerId = LayerId::new(2);

const IMAGE: ImageId = ImageId::new(3);

const GROUP: LayerId = LayerId::new(5);

#[test]
fn setup_has_the_ids_the_tests_use() {
    let r = setup();
    let cel = r.doc.layer(INK).unwrap().cel(0).unwrap();
    assert_eq!((cel.image_id(), cel.id().get()), (IMAGE, 4));
    assert!(r.doc.layer(GROUP).is_some());
}

/// The fields that only the info holds are recorded when they change, alone or together with
/// the document, and an undo in the log brings the old ones back.
#[test]
fn info_changes_are_recorded() {
    let mut r = setup();
    r.info.name = "hero".to_owned();
    r.info.pixel_width = 2;
    (r.info.grid.x, r.info.grid.width, r.info.grid.height) = (-1, 8, 8);
    r.record(Source::Script, "");
    r.save();
    assert_eq!(shape(&r.log), "S++++.");
    let named = run(&r.log).unwrap().1;
    assert_eq!((named.name.as_str(), named.pixel_width), ("hero", 2));
    assert_eq!(named.grid, r.info.grid);

    // A palette with names for its colors is one step.
    let old = r.info.clone();
    r.info.palette_name = "Day".to_owned();
    // The last name has no color, and the one before it is none.
    r.info.color_names = vec![Some("none".to_owned()), None, Some("lost".to_owned())];
    r.step(|d| d.set_palette(palette(2)).unwrap());
    r.save();
    let named = run(&r.log).unwrap().1;
    assert_eq!(named.palette_name, "Day");
    assert_eq!(named.color_names, [Some("none".to_owned())]);
    // The editor undoes the names itself.
    let new = std::mem::replace(&mut r.info, old);
    r.undo();
    r.info.palette_name.clone_from(&new.palette_name);
    r.info.color_names.clone_from(&new.color_names);
    r.redo();
    r.save();
    assert_eq!(shape(&r.log), "S++++.+.<>.");
    // One that does not leaves the names as they are, which takes a step.
    r.undo();
    r.save();
    assert_eq!(shape(&r.log), "S++++.+.<>.<+.");
}

/// A document gets another name without anything else, and the editor only saves.
#[test]
fn a_rename_that_nobody_reported_is_in_the_log() {
    let mut r = setup();
    r.save();
    r.info.name = "other".to_owned();
    r.save();
    assert_eq!(shape(&r.log), "S+++.+.");
    assert_eq!(gaps(&r.log), 0);
}

/// A cancelled stroke uses up ids and leaves no step, so the next id of the document is
/// ahead of the one a replay knows. The state does not include it.
#[test]
fn ids_of_a_cancelled_step_do_not_matter() {
    let mut r = setup();
    r.doc.begin_step();
    r.doc
        .add_layer("gone", Place::Top, PixelFormat::Rgba)
        .unwrap();
    r.doc.cancel_step().unwrap();
    r.save();
    let bytes = r.file();
    let next_id = |bytes: &[u8]| split(bytes).1[0].payload()[26..30].to_vec();
    let (replayed, info) = run(&r.log).unwrap();
    assert_ne!(
        next_id(&bytes),
        next_id(&octo::write(&replayed, &info).unwrap())
    );
    let (doc, info) = read(&bytes);
    let log = info.history.as_ref().expect("the log is kept");
    assert_eq!(log.verify(&doc, &info), Ok(()));
    // Going on from there keeps the missing number.
    let id = r.step(|d| d.add_layer("next", Place::Top, PixelFormat::Rgba).unwrap());
    assert_eq!(id, LayerId::new(7));
    r.save();
}

#[test]
fn a_file_keeps_its_log() {
    let mut r = setup();
    r.save();
    let bytes = r.file();
    let (doc, info) = read(&bytes);
    assert_eq!(info.history.as_ref(), Some(&r.log));
    assert_eq!(octo::write(&doc, &info).unwrap(), bytes);
    // The editor state and the metadata are not part of the history.
    let mut other = info.clone();
    other.meta.insert("title".to_owned(), "x".to_owned());
    let again = read(&octo::write(&doc, &other).unwrap()).1;
    assert_eq!(again.history, info.history);

    // A copy without history.
    let mut copy = info;
    copy.history = None;
    let (_, chunks) = split(&octo::write(&doc, &copy).unwrap());
    assert!(chunks.iter().all(|chunk| chunk.tag[0] != b'h'));
}

/// A document that changed without a record keeps its log, with a gap.
#[test]
fn a_changed_document_marks_a_gap() {
    let mut r = setup();
    r.save();
    let (mut doc, info) = read(&r.file());
    doc.set_opacity(INK, 7).unwrap();
    assert!(!r.log.ends_at(&doc, &info).unwrap());
    assert_eq!(
        r.log.verify(&doc, &info).unwrap_err().reason,
        HistoryFault::Document
    );
    let bytes = octo::write(&doc, &info).unwrap();
    // Writing takes the info as it is.
    assert_eq!(info.history.as_ref(), Some(&r.log));
    let (again, marked) = read(&bytes);
    let log = marked.history.as_ref().unwrap();
    assert_eq!(gaps(log), 1);
    assert!(log.ends_at(&again, &marked).unwrap());
    log.verify(&again, &marked).unwrap();
    assert_eq!(octo::write(&again, &marked).unwrap(), bytes);

    // The replay has the document from before and from after the gap.
    let mut replay = log.replay().unwrap();
    let mut before = replay.document().clone();
    loop {
        match replay.advance().unwrap() {
            Some(Event::Gap { checked, .. }) => break assert!(checked),
            Some(_) => before = replay.document().clone(),
            None => panic!("the replay has no gap"),
        }
    }
    assert_eq!(before, r.doc);
    assert_eq!(replay.document(), &again);
    assert!(replay.advance().unwrap().is_none());

    // A changed name is a change of the state too.
    let mut renamed = info.clone();
    renamed.name = "other".to_owned();
    let (doc, renamed) = read(&octo::write(&doc, &renamed).unwrap());
    let log = renamed.history.as_ref().unwrap();
    assert_eq!(gaps(log), 1);
    log.verify(&doc, &renamed).unwrap();
}

/// A script that changes a file and knows nothing of its history costs one keyframe,
/// however often it runs.
#[test]
fn a_hundred_unrecorded_edits_leave_one_gap() {
    let mut r = setup();
    r.save();
    let mut bytes = r.file();
    let mut sizes = Vec::new();
    for i in 0..100u32 {
        let (mut doc, info) = read(&bytes);
        let at = rect(i % 12, i / 12, 1, 1);
        doc.write_indexed(INK, 0, at, &[(i % 5) as u8 + 1], None)
            .unwrap();
        bytes = octo::write(&doc, &info).unwrap();
        sizes.push(bytes.len());

        let (saved, info) = read(&bytes);
        let log = info.history.as_ref().unwrap();
        assert_eq!(gaps(log), 1);
        log.verify(&saved, &info).unwrap();
        let (replayed, _) = run(log).unwrap();
        assert_eq!(replayed, saved);
        assert_eq!(replayed.composite(0, rect(0, 0, 12, 10)), {
            doc.composite(0, rect(0, 0, 12, 10))
        });
    }
    let (first, last) = (sizes[0], sizes[99]);
    assert!(last < first + 200, "the file grew from {first} to {last}");

    // Recording goes on after it, and the steps from before are still there.
    let mut r = Editor::open(&bytes);
    r.step(|d| d.set_opacity(INK, 9).unwrap());
    r.save();
    assert_eq!(gaps(&r.log), 1);
    let steps = entries(&r.log);
    let steps = steps.iter().filter(|e| matches!(e, Entry::Step(_)));
    assert_eq!(steps.count(), 4);
    // The next unrecorded change gets its own gap, since steps came between.
    r.unrecorded(|d| drop(d.set_opacity(INK, 8).unwrap()));
    r.save();
    assert_eq!(gaps(&r.log), 2);
    // Two in a row share one.
    r.unrecorded(|d| drop(d.set_opacity(INK, 7).unwrap()));
    r.save();
    assert_eq!(gaps(&r.log), 2);
}

/// A gap does not need a session before it or a checkpoint, and a session goes on after it.
#[test]
fn gaps_stand_outside_sessions() {
    let old = Document::with_palette(12, 10, palette(6), Some(0)).unwrap();
    let start = Editor::new(&old);
    let mut r = setup();
    // The log of another document.
    r.info.history = Some(start.log);
    r.again();
    r.step(|d| d.set_opacity(INK, 1).unwrap());
    r.save();
    assert_eq!(shape(&r.log), "G");
    r.step(|d| d.set_opacity(INK, 2).unwrap());
    r.unrecorded(|d| drop(d.set_opacity(INK, 3).unwrap()));
    r.record(Source::Tool, "");
    // Undo stops at a gap, and there the document has no steps left either.
    r.step(|d| d.set_opacity(INK, 4).unwrap());
    r.save();
    assert_eq!(shape(&r.log), "GS+G+.");
    let (doc, info) = read(&r.file());
    assert_eq!(info.history.as_ref(), Some(&r.log));
    r.log.verify(&doc, &info).unwrap();
}

/// A log whose end cannot be read says nothing about the document, so it stays as it is.
#[test]
fn an_unreadable_log_is_written_back() {
    let bytes = three_sessions();
    let tags = |bytes: &[u8]| -> Vec<[u8; 4]> { split(bytes).1.iter().map(|c| c.tag).collect() };
    let (mut doc, info) = edited(&bytes, |c| {
        let i = nth(c, b"hIST", 2);
        c[i].edit(|p| p.truncate(60));
    });
    doc.set_opacity(INK, 3).unwrap();
    let (_, before) = split(&bytes);
    let written = octo::write(&doc, &info).unwrap();
    assert_eq!(
        tags(&written),
        before.iter().map(|c| c.tag).collect::<Vec<_>>()
    );
    assert_eq!(read(&written).1.history, info.history);
    // Nothing can go on from it, and the caller decides to start another one.
    assert!(info.history.as_ref().unwrap().last_step().is_err());
    assert!(Recorder::new(&doc, &info).is_err());
    let mut info = info;
    info.history = None;
    assert!(Recorder::new(&doc, &info).is_ok());
}

/// The same holds for the keyframe that ends a log, also one after a gap. Nothing may follow
/// it, because no replay gets past it.
#[test]
fn a_log_with_a_damaged_last_keyframe_is_written_back() {
    // The last session of this log starts with a keyframe.
    let after_a_session = {
        let (header, mut chunks) = split(&with_keyframe().file());
        chunks.remove(nth(&chunks, b"hIST", 1));
        join(&header, &chunks)
    };
    let after_a_gap = {
        let mut r = setup();
        r.save();
        r.unrecorded(|d| drop(d.set_opacity(INK, 5).unwrap()));
        r.save();
        r.file()
    };
    type Damage = fn(&mut RawChunk);
    let damages: [Damage; 4] = [
        |chunk| chunk.edit(|p| p.truncate(60)),
        // The keyframe goes on in a part that is not there.
        |chunk| chunk.edit(|p| p[10] = 1),
        |chunk| {
            let at = chunk.stored.len() / 2;
            chunk.stored[at] ^= 1;
        },
        // Too short, and of a later version.
        |chunk| {
            chunk.edit(|p| {
                p[8] = 1;
                p[10] = 1;
            });
        },
    ];
    for bytes in [after_a_session, after_a_gap] {
        for opacity in [None, Some(3)] {
            let damaged = |damage: &dyn Fn(&mut RawChunk)| {
                let (mut doc, info) = edited(&bytes, |c| {
                    let i = nth(c, b"hKEY", 1);
                    damage(&mut c[i]);
                });
                if let Some(opacity) = opacity {
                    doc.set_opacity(INK, opacity).unwrap();
                }
                let written = read(&octo::write(&doc, &info).unwrap()).1;
                (
                    written.history == info.history,
                    Recorder::new(&doc, &info).is_ok(),
                )
            };
            for damage in damages {
                assert_eq!(damaged(&damage), (true, false));
            }
            // One that is whole and that this version cannot read is no damage, be it of a
            // later version or with a part of 2.0 that is not supported.
            let later = damaged(&|chunk| {
                chunk.edit(|p| p[8] = 1);
                edit_keyframe(chunk, |inner| inner.insert(1, RawChunk::new(b"XNEW", b"")));
            });
            assert_eq!(later, (false, true));
            let ramp = damaged(&|chunk| {
                edit_keyframe(chunk, |inner| find(inner, b"PALT").edit(add_ramp));
            });
            assert_eq!(ramp, (false, true));
        }
    }
}

/// A segment with a length that no segment can have means damage. The log stays as it is, so
/// that the damage can be reported, and only a sound log without room starts over.
#[test]
fn a_log_with_an_impossible_length_is_written_back() {
    for raw_len in [(256 << 20) + 1, u32::MAX] {
        let (mut doc, info) = edited(&three_sessions(), |c| {
            let i = nth(c, b"hIST", 0);
            c[i].raw_len = raw_len;
        });
        doc.set_opacity(INK, 3).unwrap();
        let written = read(&octo::write(&doc, &info).unwrap()).1;
        assert_eq!(written.history, info.history);
        assert_eq!(
            Recorder::new(&doc, &info).err(),
            Some(OctoError::Limit(Limit::History))
        );
    }
}

/// A log of 4 GiB has no room for a gap and its keyframe. It starts over at the document.
#[test]
fn a_full_log_loses_its_start() {
    let (mut doc, info) = edited(&three_sessions(), |c| {
        let i = nth(c, b"hIST", 1);
        // Segments that only claim their size; writing does not inflate them.
        // The sum stays a few bytes below 4 GiB.
        let mut full = c[i].clone();
        full.raw_len = 256 << 20;
        let log = c.iter().filter(|c| c.tag[0] == b'h');
        let used: u32 = log.map(|c| c.raw_len).sum();
        let mut rest = full.clone();
        rest.raw_len -= used + 8;
        c.splice(i..i, vec![full; 15]);
        c.insert(i, rest);
    });
    doc.set_opacity(INK, 3).unwrap();
    // A recorder does the same.
    let mut r = Editor {
        recorder: Recorder::new(&doc, &info).unwrap(),
        log: info.history.clone().unwrap(),
        doc: doc.clone(),
        info: info.clone(),
    };
    r.save();
    assert_eq!(shape(&r.log), "");
    assert_eq!(r.log.last_step(), Ok(5));
    r.step(|d| d.set_opacity(INK, 4).unwrap());
    r.save();
    assert_eq!(shape(&r.log), "S+.");
    assert_eq!(r.log.last_step(), Ok(6));

    let (doc, info) = read(&octo::write(&doc, &info).unwrap());
    let log = info.history.as_ref().unwrap();
    assert_eq!(log.segments().count(), 0);
    log.verify(&doc, &info).unwrap();
    // It goes on with the step numbers of the old log.
    assert_eq!(log.replay().unwrap().step(), 5);
}

/// A reopened file: the recorder goes on with the document that was read, whose images the
/// file cropped, and says so in the log instead of storing the document again.
#[test]
fn sessions_continue_after_reading_a_file() {
    let mut r = setup();
    r.save();
    r.step(|d| {
        d.write_indexed(INK, 0, rect(1, 1, 4, 1), &[0; 4], None)
            .unwrap()
    });
    r.save();
    let bytes = r.file();
    let mut next = Editor::open(&bytes);
    assert_ne!(next.doc, r.doc);
    // Opening and saving changes nothing.
    next.save();
    assert_eq!(next.file(), bytes);
    next.step(|d| {
        d.write_indexed(INK, 0, rect(0, 0, 3, 3), &[4; 9], None)
            .unwrap()
    });
    next.save();
    assert_eq!(shape(&next.log), "S+++.+.SR+.");
    let keyframes = split(&next.file()).1;
    let keyframes = keyframes.iter().filter(|c| &c.tag == b"hKEY");
    assert_eq!(keyframes.count(), 1);
    let firsts: Vec<u64> = next
        .log
        .segments()
        .map(|segment| segment.unwrap().first_step())
        .collect();
    assert_eq!(firsts, [1, 4, 5]);
    assert!(next.log.segments().all(|s| !s.unwrap().is_compacted()));
    assert_eq!(run(&next.log).unwrap().0, next.doc);
}

/// A log without segments is the keyframe alone.
#[test]
fn a_log_without_steps_ends_at_its_keyframe() {
    let r = Editor::new(&setup().doc);
    assert_eq!(shape(&r.log), "");
    assert_eq!(r.log.last_step(), Ok(0));
    assert!(r.log.ends_at(&r.doc, &r.info).unwrap());
    assert!(
        !r.log
            .ends_at(&Document::new(12, 10).unwrap(), &r.info)
            .unwrap()
    );
}

/// A document in memory can have empty margins that its file does not have. A recorder that
/// starts there stores it, so that the edits after it name the right places.
#[test]
fn a_document_with_margins_gets_a_keyframe() {
    let mut r = with_keyframe();
    let keyframes = split(&r.file()).1;
    let keyframes = keyframes.iter().filter(|c| &c.tag == b"hKEY");
    assert_eq!(keyframes.count(), 2);
    assert_eq!(shape(&r.log), "S++++.S+.");
    assert_eq!(run(&r.log).unwrap().0, r.doc);

    // Seeking starts at the keyframe if that is the shorter way.
    let mut replay = r.log.replay().unwrap();
    for (to, layers) in [(5, 2), (2, 1), (4, 2), (0, 0), (9, 2), (1, 1), (3, 2)] {
        replay.seek(to).unwrap();
        assert_eq!(replay.step(), to.min(5));
        assert_eq!(replay.document().roots().len(), layers, "{to}");
    }
    // The document keeps its undo steps from before the keyframe. A replay does not.
    let mut states = vec![r.doc.clone()];
    while r.doc.can_undo() {
        r.undo();
        states.push(r.doc.clone());
    }
    for state in states.iter().rev().skip(1) {
        r.redo();
        assert_eq!(&r.doc, state);
    }
    r.save();
    assert_eq!(shape(&r.log), "S++++.S+.<uuuu<<<<u.");
}

/// A log with a keyframe after step 4: `setup` and an image with an empty row, which a second
/// recorder takes over and changes in step 5.
fn with_keyframe() -> Editor {
    let mut r = setup();
    r.step(|d| {
        d.write_indexed(INK, 0, rect(1, 1, 4, 1), &[0; 4], None)
            .unwrap()
    });
    r.save();
    r.again();
    r.step(|d| {
        d.write_indexed(INK, 0, rect(2, 2, 1, 1), &[3], None)
            .unwrap()
    });
    r.save();
    r
}

/// Every way in which a caller can use the recorder wrongly gives a log that replays, with a
/// gap where something is missing.
#[test]
fn mistakes_are_gaps_and_not_broken_logs() {
    // Calls that were forgotten cost nothing while the document has the steps.
    let mut r = setup();
    r.doc.set_opacity(INK, 1).unwrap();
    r.doc.set_opacity(INK, 2).unwrap();
    r.doc.set_opacity(INK, 3).unwrap();
    r.doc.undo().unwrap();
    r.record(Source::Tool, "slider");
    r.doc.undo().unwrap();
    r.doc.undo().unwrap();
    r.doc.undo().unwrap();
    r.doc.set_opacity(INK, 4).unwrap();
    r.save();
    assert_eq!(shape(&r.log), "S+++++<<<+.");

    // Steps that the document no longer has.
    let mut r = setup();
    r.doc.set_history_limit(1);
    r.doc.set_opacity(INK, 1).unwrap();
    r.doc.set_opacity(INK, 2).unwrap();
    r.save();
    assert_eq!(shape(&r.log), "S+++G");
    r.doc.set_history_limit(0);
    r.step(|d| d.set_opacity(INK, 3).unwrap());
    r.save();
    assert_eq!(shape(&r.log), "S+++G");

    // Another document, and a clone that went its own way.
    let mut r = setup();
    let mut other = r.doc.clone();
    r.step(|d| d.set_opacity(INK, 1).unwrap());
    other.set_opacity(INK, 1).unwrap();
    other.set_opacity(INK, 2).unwrap();
    r.doc = other;
    r.save();
    // Both have the first three steps, so the log undoes its own way and takes the other.
    assert_eq!(shape(&r.log), "S++++<++.");
    r.doc = Document::new(3, 3).unwrap();
    r.save();
    assert_eq!(shape(&r.log), "S++++<++.G");

    // A document from a replay has no steps, and its changes have no number.
    let (doc, _) = run(&r.log).unwrap();
    r.doc = doc;
    r.step(|d| d.add_group("more", Place::Top).unwrap());
    r.save();
    assert_eq!(gaps(&r.log), 1);
}

/// The recorder redoes undone steps to look at them, also if the document may keep fewer steps
/// than it has to redo.
#[test]
fn a_lower_history_limit_keeps_undone_steps() {
    for limit in 0..3 {
        let mut r = setup();
        r.doc.undo().unwrap();
        r.doc.undo().unwrap();
        r.doc.undo().unwrap();
        r.doc.set_history_limit(limit);
        let undo = r.doc.can_undo();
        let mut saved = Editor {
            doc: r.doc.clone(),
            info: r.info.clone(),
            recorder: r.recorder.clone(),
            log: r.log.clone(),
        };
        saved.save();
        r.record(Source::Tool, "");
        assert_eq!(saved.doc, r.doc);
        assert_eq!(r.doc.history_limit(), limit);
        assert_eq!((r.doc.can_undo(), r.doc.can_redo()), (undo, true));
        r.save();
        assert_eq!(shape(&r.log), "S+++<<<.");
        assert_eq!(saved.log, r.log);
    }
}

/// A stroke spans many calls. The recorder waits for its end, and a file written in the
/// middle of it says that its document is ahead of the log.
#[test]
fn open_steps_wait() {
    let mut r = setup();
    r.doc.begin_step();
    for x in 0..5 {
        r.doc
            .write_indexed(INK, 0, rect(x, 0, 1, 1), &[2], None)
            .unwrap();
        r.record(Source::Tool, "pencil");
    }
    let mut info = r.info.clone();
    r.recorder.save(&mut r.doc, &mut info).unwrap();
    let (doc, info) = read(&octo::write(&r.doc, &info).unwrap());
    let log = info.history.as_ref().unwrap();
    assert_eq!(shape(log), "S+++G");
    log.verify(&doc, &info).unwrap();
    r.doc.end_step();
    r.record(Source::Tool, "pencil");
    // A cancelled one leaves nothing, and neither does one that changes nothing.
    r.doc.begin_step();
    r.doc.set_opacity(INK, 9).unwrap();
    r.record(Source::Tool, "pencil");
    r.doc.cancel_step().unwrap();
    r.step(|d| d.set_opacity(INK, 255).unwrap());
    r.save();
    assert_eq!(shape(&r.log), "S++++.");

    // A recorder that starts in the middle of a step has nothing to compare it with.
    r.doc.begin_step();
    r.doc.set_opacity(INK, 9).unwrap();
    r.again();
    r.doc.end_step();
    r.save();
    assert_eq!(shape(&r.log), "S++++.G");
}

/// What a step says about itself.
#[test]
fn steps_have_a_source_a_tool_and_a_delay() {
    let mut r = Editor::new(&Document::new(4, 4).unwrap());
    let mut session = Session::default();
    assert_eq!(session.engine, env!("CARGO_PKG_VERSION"));
    session.software = "x".repeat(1 << 17);
    assert!(r.recorder.set_session(session.clone()).is_err());
    session.software = "Studio".to_owned();
    session.start = 1000;
    r.recorder.set_session(session.clone()).unwrap();
    // The session is written with the first entry, so nothing changed so far does this.
    r.record(Source::Tool, "");
    r.recorder.set_session(session.clone()).unwrap();
    r.recorder.add_delay(20);
    r.recorder.add_delay(5);
    r.doc.add_group("a", Place::Top).unwrap();
    r.record(Source::Import, "paste");
    assert_eq!(
        r.recorder.set_session(Session::default()),
        Err(OctoError::Malformed {
            chunk: *b"hIST",
            reason: "the session already has an entry",
        })
    );
    // The time before an undo belongs to the next step.
    r.recorder.add_delay(7);
    r.undo();
    r.recorder.add_delay(u64::MAX);
    r.step(|d| d.add_group("b", Place::Top).unwrap());
    r.step(|d| d.add_group("c", Place::Top).unwrap());
    r.save();
    let entries = entries(&r.log);
    assert_eq!(entries[0], Entry::Session(session));
    let steps: Vec<_> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Step(step) => Some((step.source, step.tool.as_str(), step.delay)),
            _ => None,
        })
        .collect();
    assert_eq!(
        steps,
        [
            (Source::Import, "paste", 25),
            (Source::Tool, "pencil", u32::MAX),
            (Source::Tool, "pencil", 0)
        ]
    );
}

/// A name that no file can hold is an error, for the recorder as for the writer, and the log
/// goes on when it is gone.
#[test]
fn a_document_beyond_the_limits_waits() {
    let mut r = setup();
    r.info.name = "n".repeat(1 << 17);
    let result = r.recorder.record(&mut r.doc, &r.info, Source::Tool, "");
    assert!(matches!(result, Err(OctoError::Limit(_))), "{result:?}");
    assert!(octo::write(&r.doc, &r.info).is_err());
    r.info.name = "short".to_owned();
    r.save();
    assert_eq!(shape(&r.log), "S+++G");
}

/// A tool name that no entry can hold is a mistake of the caller. It costs no gap.
#[test]
fn a_tool_name_has_a_limit() {
    let mut r = setup();
    let name = "t".repeat((64 << 10) + 1);
    let record = |r: &mut Editor, tool: &str| {
        let (doc, info) = (&mut r.doc, &r.info);
        r.recorder.record(doc, info, Source::Tool, tool)
    };
    let refused = Err(OctoError::Limit(Limit::Name));
    assert_eq!(record(&mut r, &name), refused);
    r.doc.set_opacity(INK, 9).unwrap();
    assert_eq!(record(&mut r, &name), refused);
    assert_eq!(record(&mut r, &name[1..]), Ok(()));
    r.save();
    assert_eq!(shape(&r.log), "S++++.");
    let entries = entries(&r.log);
    let Entry::Step(step) = &entries[4] else {
        panic!("{:?}", entries[4]);
    };
    assert_eq!(step.tool, name[1..]);
}

/// Applies `f` to the chunks of a file with a log and reads it again.
fn edited(bytes: &[u8], f: impl FnOnce(&mut Vec<RawChunk>)) -> (Document, Info) {
    let (header, mut chunks) = split(bytes);
    f(&mut chunks);
    read(&join(&header, &chunks))
}

/// Returns the error of a file whose log was changed. The document opens all the same.
fn verify_edited(bytes: &[u8], f: impl FnOnce(&mut Vec<RawChunk>)) -> HistoryError {
    let (doc, info) = edited(bytes, f);
    assert_eq!(doc, read(bytes).0);
    info.history
        .as_ref()
        .unwrap()
        .verify(&doc, &info)
        .unwrap_err()
}

/// A file with three sessions of one segment each.
fn three_sessions() -> Vec<u8> {
    let mut r = setup();
    r.save();
    for color in 2..4 {
        r.again();
        r.step(|d| {
            d.write_indexed(INK, 0, rect(1, 1, 1, 1), &[color], None)
                .unwrap()
        });
        r.undo();
        r.redo();
        r.save();
    }
    r.file()
}

fn nth(chunks: &[RawChunk], tag: &[u8; 4], n: usize) -> usize {
    let mut found = chunks.iter().enumerate().filter(|(_, c)| &c.tag == tag);
    found.nth(n).unwrap().0
}

#[test]
fn the_chain_shows_missing_moved_and_changed_segments() {
    let bytes = three_sessions();
    let chain = |segment, step| HistoryError_::new(segment, step, HistoryFault::Chain);
    let check = |error: HistoryError, expected: HistoryError_| {
        assert_eq!(HistoryError_::from(error), expected);
    };
    check(
        verify_edited(&bytes, |c| {
            c.remove(nth(c, b"hIST", 1));
        }),
        chain(2, 3),
    );
    check(
        verify_edited(&bytes, |c| {
            let (a, b) = (nth(c, b"hIST", 1), nth(c, b"hIST", 2));
            c.swap(a, b);
        }),
        chain(2, 3),
    );
    check(
        verify_edited(&bytes, |c| {
            let i = nth(c, b"hIST", 0);
            // The start time of the session, which nothing but the chain covers.
            c[i].edit(|p| p[48 + 5 + 8] ^= 1);
        }),
        chain(2, 3),
    );
    check(
        verify_edited(&bytes, |c| {
            let i = nth(c, b"hKEY", 0);
            // The last byte of the canvas height in `HEAD`, before its CRC is checked.
            c[i].edit(|p| *p.last_mut().unwrap() ^= 1);
        }),
        HistoryError_::new(0, 0, HistoryFault::Invalid(OctoError::Crc(*b"OEND"))),
    );
    check(
        verify_edited(&bytes, |c| {
            c.remove(nth(c, b"hKEY", 0));
        }),
        HistoryError_::new(0, 0, HistoryFault::Invalid(OctoError::ChunkOrder(*b"hKEY"))),
    );
    check(
        verify_edited(&bytes, |c| {
            // Without the last session the log is sound and ends too early.
            c.remove(nth(c, b"hIST", 2));
        }),
        HistoryError_::new(2, 4, HistoryFault::Document),
    );
}

/// The fields of a `HistoryError`, to compare it with an expected one.
#[derive(Debug, PartialEq)]
struct HistoryError_ {
    segment: usize,
    step: u64,
    reason: HistoryFault,
}

impl HistoryError_ {
    fn new(segment: usize, step: u64, reason: HistoryFault) -> Self {
        Self {
            segment,
            step,
            reason,
        }
    }
}

impl From<HistoryError> for HistoryError_ {
    fn from(error: HistoryError) -> Self {
        Self::new(error.segment, error.step, error.reason)
    }
}

/// Builds a segment by hand after the first keyframe of a new 4x4 document.
fn segment(first: u64, entries: &[(u8, Vec<u8>)]) -> (Document, Info, Vec<u8>) {
    let mut r = Editor::new(&Document::new(4, 4).unwrap());
    r.step(|d| d.add_group("", Place::Top).unwrap());
    r.undo();
    r.save();
    let bytes = r.file();
    let (_, chunks) = split(&bytes);
    let mut p = chunks[nth(&chunks, b"hIST", 0)].payload();
    p[..8].copy_from_slice(&first.to_le_bytes());
    p[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    p.truncate(48);
    for (kind, body) in entries {
        p.push(*kind);
        p.extend_from_slice(&(body.len() as u32).to_le_bytes());
        p.extend_from_slice(body);
    }
    let (doc, info) = edited(&bytes, |c| {
        let i = nth(c, b"hIST", 0);
        c[i].set_payload(&p);
    });
    (doc, info, p)
}

fn session_body() -> Vec<u8> {
    vec![0; 16]
}

fn step_body(edits: &[&[u8]]) -> Vec<u8> {
    let mut body = vec![0; 9];
    body.extend_from_slice(&(edits.len() as u32).to_le_bytes());
    body.extend(edits.concat());
    body
}

/// The state hash of a document as a checkpoint holds it: the minor version and SHA-256.
fn state_body(doc: &Document, info: &Info) -> Vec<u8> {
    let mut info = info.clone();
    info.history = Some(Editor::new(&Document::new(1, 1).unwrap()).log);
    // The gap has the state too.
    let (_, chunks) = split(&octo::write(doc, &info).unwrap());
    let payload = chunks[nth(&chunks, b"hIST", 0)].payload();
    payload[payload.len() - 34..].to_vec()
}

/// An edit of a step: its op, the length of its body and the body.
fn edit(op: u16, body: &[u8]) -> Vec<u8> {
    let len = (body.len() as u32).to_le_bytes();
    [&op.to_le_bytes()[..], &len, body].concat()
}

/// Longer bodies, notes, sources and edits that leave the picture alone come from later
/// minor versions, and the replay goes on over them.
#[test]
fn a_log_of_a_later_version_replays() {
    let empty = Document::new(4, 4).unwrap();
    let mut checkpoint = state_body(&empty, &Info::default());
    checkpoint.extend_from_slice(&[7; 3]);
    let mut session = session_body();
    session.push(9);
    let mut step = step_body(&[&edit(0x8000, b"tag"), &edit(u16::MAX, &[])]);
    step[4] = 200;
    step.extend_from_slice(&[1; 12]);
    let note = (128, b"actor".to_vec());
    let raw = [
        note.clone(),
        (0, session),
        (1, step),
        (255, Vec::new()),
        (2, vec![5]),
        (3, vec![5]),
        (4, checkpoint),
        note,
    ];
    let (doc, info, _) = segment(1, &raw);
    let log = info.history.as_ref().unwrap();
    log.verify(&doc, &info).unwrap();
    assert!(log.ends_at(&doc, &info).unwrap());
    let read = entries(log);
    assert_eq!(read.len(), 5);
    let Entry::Step(step) = &read[1] else {
        panic!("{:?}", read[1]);
    };
    assert_eq!((step.source, step.edits.len()), (Source::Unknown(200), 2));
    // The next segment goes on from the last step, and what was read is written again.
    let stored = split(&octo::write(&doc, &info).unwrap()).1;
    let mut more = Editor::with(doc, info);
    more.step(|d| d.add_group("", Place::Top).unwrap());
    more.save();
    let second = more.log.segments().nth(1).unwrap().unwrap();
    assert_eq!(second.first_step(), 2);
    let first = |chunks: Vec<RawChunk>| chunks[nth(&chunks, b"hIST", 0)].stored.clone();
    assert_eq!(first(split(&more.file()).1), first(stored));
}

/// Every edit may be longer in a later minor version. The new field here has a value that
/// is not its default, so the later version put its number on the checkpoint, which this
/// one then does not compare.
#[test]
fn later_edit_fields_and_states_are_reported() {
    let r = with_keyframe();
    let bytes = r.file();
    let later = |c: &mut Vec<RawChunk>, checkpoint: u16| {
        // Adds two bytes to the end of every edit of the last segment.
        let i = nth(c, b"hIST", 1);
        c[i].edit(|p| {
            // The header, the session, then the step.
            let session = u32::from_le_bytes(p[49..53].try_into().unwrap());
            let entry = 48 + 5 + session as usize;
            // After the delay, the source and the tool `pencil`.
            let edits = entry + 5 + 15;
            let len = |p: &[u8], at: usize| u32::from_le_bytes(p[at..at + 4].try_into().unwrap());
            let count = len(p, edits);
            let mut at = edits + 4;
            for _ in 0..count {
                let edit = len(p, at + 2);
                p[at + 2..at + 6].copy_from_slice(&(edit + 2).to_le_bytes());
                at += 6 + edit as usize;
                p.splice(at..at, [9, 9]);
                at += 2;
            }
            let entry_len = len(p, entry + 1) + 2 * count;
            p[entry + 1..entry + 5].copy_from_slice(&entry_len.to_le_bytes());
            let at = p.len() - 34;
            p[at..at + 2].copy_from_slice(&checkpoint.to_le_bytes());
            if checkpoint > 0 {
                p[at + 2..].fill(0xAB);
            }
        });
    };
    // The bytes alone do not matter.
    let (doc, info) = edited(&bytes, |c| later(c, 0));
    info.history.as_ref().unwrap().verify(&doc, &info).unwrap();

    let (doc, info) = edited(&bytes, |c| {
        later(c, 3);
        let i = nth(c, b"hKEY", 1);
        c[i].edit(|p| p[8..10].copy_from_slice(&2u16.to_le_bytes()));
    });
    let log = info.history.as_ref().unwrap();
    // The first place it could not compare is the keyframe.
    let error = log.verify(&doc, &info).unwrap_err();
    assert_eq!((error.segment, error.step), (1, 4));
    assert_eq!(error.reason, HistoryFault::NewerVersion(2));
    let mut replay = log.replay().unwrap();
    let mut checked = Vec::new();
    while let Some(event) = replay.advance().unwrap() {
        match event {
            Event::Checkpoint { checked: c, .. } => checked.push(("checkpoint", c)),
            Event::Keyframe { checked: c, .. } => checked.push(("keyframe", c)),
            _ => {}
        }
    }
    assert_eq!(
        checked,
        [
            ("checkpoint", true),
            ("keyframe", false),
            ("checkpoint", false)
        ]
    );
    assert_eq!(replay.document(), &r.doc);
    // This version drops what it does not know, so its file has another state: a gap.
    assert!(!log.ends_at(&doc, &info).unwrap());
    let (doc, info) = read(&octo::write(&doc, &info).unwrap());
    let log = info.history.as_ref().unwrap();
    assert_eq!(gaps(log), 1);
    assert_eq!(
        log.verify(&doc, &info).unwrap_err().reason,
        HistoryFault::NewerVersion(2)
    );
    assert_eq!(run(log).unwrap().0, doc);

    // A gap before a state of a later version.
    let mut r = Editor::open(&bytes);
    r.unrecorded(|d| drop(d.set_opacity(INK, 5).unwrap()));
    r.save();
    let (doc, info) = edited(&r.file(), |c| {
        let i = nth(c, b"hIST", 2);
        c[i].edit(|p| {
            let at = p.len() - 34;
            p[at] = 4;
            p[at + 9] ^= 1;
        });
    });
    let log = info.history.as_ref().unwrap();
    let error = log.verify(&doc, &info).unwrap_err();
    assert_eq!(error.reason, HistoryFault::NewerVersion(4));
}

/// A keyframe of a later version with something this library does not know cannot start or
/// continue a replay.
#[test]
fn a_keyframe_of_a_later_version_can_be_unreadable() {
    let bytes = three_sessions();
    let change = |minor: u16| {
        move |c: &mut Vec<RawChunk>| {
            let i = nth(c, b"hKEY", 0);
            c[i].edit(|p| p[8..10].copy_from_slice(&minor.to_le_bytes()));
            edit_keyframe(&mut c[i], |inner| {
                // The color mode of `HEAD`, right after the canvas size.
                inner[0].edit(|p| p[8] = 9);
            });
        }
    };
    let error = verify_edited(&bytes, change(1));
    assert_eq!(error.reason, HistoryFault::NewerVersion(1));
    let error = verify_edited(&bytes, change(0));
    assert!(matches!(error.reason, HistoryFault::Invalid(_)));
    // Chunks of types it does not know: one that says it can be skipped, and one that a
    // reader must know.
    let start = |minor: u16, tag: &[u8; 4]| {
        let (doc, info) = edited(&bytes, |c| {
            let i = nth(c, b"hKEY", 0);
            c[i].edit(|p| p[8..10].copy_from_slice(&minor.to_le_bytes()));
            edit_keyframe(&mut c[i], |inner| {
                inner.insert(1, RawChunk::new(tag, b"later"));
            });
        });
        let replay = info.history.as_ref().unwrap().replay();
        assert!(doc.layer(INK).is_some());
        replay.map(drop).map_err(|error| error.reason)
    };
    assert_eq!(start(0, b"tNEW"), Ok(()));
    assert_eq!(start(5, b"tNEW"), Ok(()));
    assert_eq!(start(5, b"XNEW"), Err(HistoryFault::NewerVersion(5)));
    assert!(matches!(start(0, b"XNEW"), Err(HistoryFault::Invalid(_))));
}

/// Color locks, layer flags 3 to 5 and the fields of a mask that is not there are in no state
/// hash of version 0, so a replay goes on without them. Ramps are in it.
#[test]
fn fields_outside_the_state_hash_do_not_stop_a_replay() {
    let mut doc = Document::new(4, 4).unwrap();
    doc.add_group("", Place::Top).unwrap();
    let info = Info::default();
    let end = (4, state_body(&doc, &info));
    let palette = {
        let (_, chunks) = split(&octo::write(&doc, &info).unwrap());
        chunks[nth(&chunks, b"PALT", 0)].payload()
    };
    // The id, an empty name, the number of colors and the first color come before its flags.
    let locked = |p: &mut Vec<u8>| p[4 + 4 + 2 + 4] |= 2;
    // Visible, with bits 3 to 5; opaque; no tileset and no mask, but a place, a default and
    // flags of one; no name.
    let mut props = vec![0b11_1001, 0, 255, 0, 0, 0];
    props.extend_from_slice(&[0; 8]);
    props.extend_from_slice(&[5, 0, 0, 0, 6, 0, 0, 0, 255, 1]);
    props.extend_from_slice(&[0; 4]);
    let replay = |palette: &[u8]| {
        let mut plain = props.clone();
        plain[0] = 1;
        // The index, then the layer: id 2 at the root, a group.
        let layer = [0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0];
        let edits = [
            edit(3, &[&layer[..], &props].concat()),
            edit(2, &[&[2, 0, 0, 0][..], &plain].concat()),
            edit(2, &[&[2, 0, 0, 0][..], &props].concat()),
            edit(15, palette),
        ];
        let edits: Vec<&[u8]> = edits.iter().map(Vec::as_slice).collect();
        let entries = [(0, session_body()), (1, step_body(&edits)), end.clone()];
        let (_, info, _) = segment(1, &entries);
        run(info.history.as_ref().unwrap()).map_err(|error| error.reason)
    };
    let ramps = HistoryFault::Invalid(OctoError::Unsupported("palette ramps"));
    let mut p = palette.clone();
    locked(&mut p);
    assert_eq!(replay(&p).unwrap().0, doc);
    let mut p = palette;
    add_ramp(&mut p);
    assert_eq!(replay(&p).unwrap_err(), ramps);

    // The same in a keyframe.
    let bytes = Editor::new(&doc).file();
    let verify = |change: &dyn Fn(&mut Vec<u8>)| {
        let (doc, info) = edited(&bytes, |c| {
            let i = nth(c, b"hKEY", 0);
            edit_keyframe(&mut c[i], |inner| {
                find(inner, b"PALT").edit(change);
                // After the ids, the kind and the format.
                find(inner, b"LAYR").edit(|p| p[10] |= 0b11_1000);
            });
        });
        let log = info.history.as_ref().unwrap();
        log.verify(&doc, &info).map_err(|error| error.reason)
    };
    assert_eq!(verify(&locked), Ok(()));
    assert_eq!(verify(&add_ramp), Err(ramps));
}

/// Adds a ramp without a name, of the first color, to a `PALT` payload that has none.
fn add_ramp(p: &mut Vec<u8>) {
    p.truncate(p.len() - 2);
    p.extend_from_slice(&[1, 0, 0, 0, 0, 0, 1, 0, 0]);
}

/// Changes the chunks inside a keyframe of one part.
fn edit_keyframe(chunk: &mut RawChunk, f: impl FnOnce(&mut Vec<RawChunk>)) {
    let payload = chunk.payload();
    let (_, mut inner) = split(&[&[0; 16][..], &payload[12..]].concat());
    f(&mut inner);
    let stream = join(&[0; 16], &inner);
    chunk.set_payload(&[&payload[..12], &stream[16..]].concat());
}

/// Gaps that do not have their keyframe, or share a segment.
#[test]
fn broken_gaps_name_the_place() {
    let mut r = setup();
    r.save();
    r.unrecorded(|d| drop(d.set_opacity(INK, 5).unwrap()));
    r.save();
    let bytes = r.file();
    read(&bytes)
        .1
        .history
        .unwrap()
        .verify(&r.doc, &r.info)
        .unwrap();
    let reason = |f: &dyn Fn(&mut Vec<RawChunk>)| verify_edited(&bytes, f).reason;
    let order = |tag| HistoryFault::Invalid(OctoError::ChunkOrder(tag));
    // No keyframe after the gap.
    assert_eq!(
        reason(&|c| {
            c.remove(nth(c, b"hKEY", 1));
        }),
        order(*b"hKEY")
    );
    // Another state than the gap names.
    assert_eq!(
        reason(&|c| {
            let i = nth(c, b"hIST", 1);
            c[i].edit(|p| *p.last_mut().unwrap() ^= 1);
        }),
        HistoryFault::Keyframe
    );
    // Another step number.
    assert_eq!(
        reason(&|c| {
            let i = nth(c, b"hKEY", 1);
            c[i].edit(|p| p[0] = 9);
        }),
        HistoryFault::StepNumber {
            found: 9,
            expected: 3
        }
    );
    // Another entry in the segment, before or after it. Notes may be there.
    let entries = |c: &mut Vec<RawChunk>, extra: &[u8], first: bool| {
        let i = nth(c, b"hIST", 1);
        c[i].edit(|p| {
            p[8] = 2;
            let at = if first { 48 } else { p.len() };
            p.splice(at..at, extra.iter().copied());
        });
    };
    let alone = malformed("a gap shares its segment with other entries");
    for first in [true, false] {
        let session = [&[0u8, 16, 0, 0, 0][..], &[0; 16]].concat();
        assert_eq!(reason(&|c| entries(c, &session, first)), alone);
        let (doc, info) = edited(&bytes, |c| entries(c, &[200, 1, 0, 0, 0, 7], first));
        info.history.as_ref().unwrap().verify(&doc, &info).unwrap();
    }
    // A body that is too short.
    assert_eq!(
        reason(&|c| {
            let i = nth(c, b"hIST", 1);
            c[i].edit(|p| {
                p[49] = 33;
                p.pop();
            });
        }),
        malformed("the payload ends before its fields")
    );
}

#[test]
fn broken_segments_name_the_place() {
    let start = (0, session_body());
    let reason = |first: u64, entries: &[(u8, Vec<u8>)]| {
        let (doc, info, _) = segment(first, entries);
        let log = info.history.as_ref().unwrap();
        let error = log.verify(&doc, &info).unwrap_err();
        // `segments` finds what does not need a replay, and never panics.
        for segment in log.segments().flatten() {
            segment.entries().for_each(drop);
        }
        (error.step, error.reason)
    };
    let ends = "the payload ends before its fields";
    assert_eq!(reason(1, &[]), (0, malformed("a segment has no entries")));
    for kind in [7, 127] {
        assert_eq!(
            reason(1, &[start.clone(), (kind, Vec::new())]),
            (0, HistoryFault::UnknownEntry(kind))
        );
    }
    for op in [0u16, 16, 18, 500, 0x7FFF] {
        let edit = edit(op, &[0; 4]);
        assert_eq!(
            reason(1, &[start.clone(), (1, step_body(&[&edit]))]),
            (1, HistoryFault::UnknownEdit(op))
        );
    }
    assert_eq!(
        reason(7, std::slice::from_ref(&start)),
        (
            0,
            HistoryFault::StepNumber {
                found: 7,
                expected: 1
            }
        )
    );
    assert_eq!(
        reason(1, &[(4, vec![0; 34])]).1,
        malformed("the log does not start with a session")
    );
    assert_eq!(
        reason(1, &[start.clone(), start.clone()]).1,
        malformed("a session starts inside a segment")
    );
    assert_eq!(
        reason(1, &[start.clone(), (2, vec![])]),
        (0, HistoryFault::NothingToUndo)
    );
    assert_eq!(
        reason(1, &[start.clone(), (3, vec![])]),
        (0, HistoryFault::NothingToRedo)
    );
    assert_eq!(
        reason(1, &[start.clone(), (4, vec![0; 34])]),
        (0, HistoryFault::Checkpoint)
    );
    assert_eq!(
        reason(1, &[start.clone(), (4, vec![0; 33])]),
        (0, malformed(ends))
    );
    assert_eq!(
        reason(1, &[start.clone(), (1, vec![0; 8])]),
        (1, malformed(ends))
    );
    // An edit count past the limit and one past the body.
    for (count, expected) in [
        (
            u32::MAX,
            HistoryFault::Invalid(OctoError::Limit(Limit::StepEdits)),
        ),
        (1000, malformed("a count is larger than the payload")),
    ] {
        let mut body = vec![0; 9];
        body.extend_from_slice(&count.to_le_bytes());
        assert_eq!(reason(1, &[start.clone(), (1, body)]), (1, expected));
    }
    // An image that claims 64 Mi pixels it does not have, and one of too many.
    let image = |width: u32, height: u32| {
        let mut body = vec![9, 0, 0, 0, 1, 0, 0, 0];
        body.extend_from_slice(&width.to_le_bytes());
        body.extend_from_slice(&height.to_le_bytes());
        let edit = edit(13, &body);
        reason(1, &[start.clone(), (1, step_body(&[&edit]))]).1
    };
    assert_eq!(image(1 << 13, 1 << 13), malformed(ends));
    assert_eq!(image(0, 5), malformed("an image is empty"));
    assert_eq!(
        image(u32::MAX, u32::MAX),
        HistoryFault::Invalid(OctoError::Limit(Limit::ImagePixels))
    );
    // An edit longer than its step.
    let mut long = edit(4, &[2, 0, 0, 0]);
    long[2] = 5;
    assert_eq!(
        reason(1, &[start, (1, step_body(&[&long]))]).1,
        malformed(ends)
    );
}

#[test]
fn hostile_lengths_are_checked_before_use() {
    let bytes = three_sessions();
    let error = verify_edited(&bytes, |c| {
        let i = nth(c, b"hIST", 0);
        // The length of the first entry.
        c[i].edit(|p| p[49..53].copy_from_slice(&u32::MAX.to_le_bytes()));
    });
    assert_eq!(
        error.reason,
        malformed("the payload ends before its fields")
    );
    let error = verify_edited(&bytes, |c| {
        let i = nth(c, b"hIST", 0);
        c[i].edit(|p| p.push(0));
    });
    assert_eq!(
        error.reason,
        malformed("data follows the entries of a segment")
    );
    // Raw lengths past the caps are refused before anything is inflated.
    for (raw_len, limit) in [
        ((256 << 20) + 1, Limit::ChunkLength),
        (u32::MAX, Limit::History),
    ] {
        let error = verify_edited(&bytes, |c| {
            let i = nth(c, b"hIST", 0);
            c[i].raw_len = raw_len;
        });
        assert_eq!(error.reason, HistoryFault::Invalid(OctoError::Limit(limit)));
    }
    let error = verify_edited(&bytes, |c| {
        let i = nth(c, b"hIST", 1);
        c[i].raw_len += 1;
    });
    assert_eq!(
        error.reason,
        HistoryFault::Invalid(OctoError::Zlib(*b"hIST"))
    );
    // A codec of a later version.
    let error = verify_edited(&bytes, |c| {
        let i = nth(c, b"hIST", 1);
        c[i].codec = 2;
    });
    assert!(matches!(
        error.reason,
        HistoryFault::Invalid(OctoError::UnsupportedValue { value: 2, .. })
    ));
}

/// A keyframe holds a document and nothing else, so it never nests.
#[test]
fn keyframes_do_not_nest() {
    let bytes = three_sessions();
    for tag in [b"hKEY", b"hIST", b"hSIG", b"iNDX", b"pRVW"] {
        let error = verify_edited(&bytes, |c| {
            let i = nth(c, b"hKEY", 0);
            let payload = c[i].payload();
            edit_keyframe(&mut c[i], |inner| {
                inner.insert(1, RawChunk::new(tag, &payload));
            });
        });
        assert_eq!(
            error.reason,
            HistoryFault::Invalid(OctoError::ChunkOrder(*tag))
        );
    }
    // Ramps would be lost, and no checkpoint would match.
    let error = verify_edited(&bytes, |c| {
        let i = nth(c, b"hKEY", 0);
        edit_keyframe(&mut c[i], |inner| {
            let at = nth(inner, b"PALT", 0);
            inner[at].edit(|p| {
                p.truncate(p.len() - 2);
                p.extend_from_slice(&[1, 0, 0, 0, 0, 0, 1, 0, 2]);
            });
        });
    });
    assert_eq!(
        error.reason,
        HistoryFault::Invalid(OctoError::Unsupported("palette ramps"))
    );
}

/// `hSIG` is not checked: it stays where it is while the document has not changed, also when
/// a session or a gap is added.
#[test]
fn signatures_stay_in_place() {
    let (doc, info) = edited(&three_sessions(), |c| {
        let i = nth(c, b"hIST", 1);
        c.insert(i + 1, RawChunk::new(b"hSIG", b"some later algorithm"));
    });
    info.history.as_ref().unwrap().verify(&doc, &info).unwrap();
    let mut r = Editor::with(doc, info);
    r.step(|d| d.add_group("", Place::Top).unwrap());
    r.save();
    let (mut doc, saved) = (r.doc, r.info);
    let tags = |bytes: &[u8]| -> Vec<[u8; 4]> {
        let (_, chunks) = split(bytes);
        chunks
            .iter()
            .map(|c| c.tag)
            .filter(|t| t[0] == b'h')
            .collect()
    };
    let bytes = octo::write(&doc, &saved).unwrap();
    assert_eq!(
        tags(&bytes),
        [*b"hKEY", *b"hIST", *b"hIST", *b"hSIG", *b"hIST", *b"hIST"]
    );
    doc.set_visible(INK, false).unwrap();
    assert_eq!(
        tags(&octo::write(&doc, &saved).unwrap())[5..],
        [*b"hIST", *b"hIST", *b"hKEY"]
    );

    // Signatures say nothing about the document, so none stops a replay, wherever it is.
    let signed = |f: &dyn Fn(&mut Vec<RawChunk>)| {
        let (doc, info) = edited(&bytes, f);
        let log = info.history.as_ref().unwrap();
        let mut replay = log.replay().unwrap();
        let mut found = Vec::new();
        while let Some(event) = replay.advance().unwrap() {
            if let Event::Signature { placed, .. } = event {
                found.push(placed);
            }
        }
        log.verify(&doc, &info).unwrap();
        found
    };
    let signature = RawChunk::new(b"hSIG", b"");
    assert_eq!(signed(&|_| {}), [true]);
    // Two people sign the same segment.
    let twice = signed(&|c| c.insert(nth(c, b"hSIG", 0), signature.clone()));
    assert_eq!(twice, [true, true]);
    let misplaced = signed(&|c| {
        let i = nth(c, b"hKEY", 0);
        c.insert(i + 1, signature.clone());
        c.insert(i, signature.clone());
        c.push(signature.clone());
        // `OEND` stays the last chunk.
        let last = c.len() - 2;
        c.swap(last, last + 1);
    });
    assert_eq!(misplaced, [false, false, true, true]);
}

/// A signature between a gap and its keyframe or after a keyframe does not hide them.
#[test]
fn signatures_do_not_split_gaps_and_keyframes() {
    let mut r = setup();
    r.save();
    r.unrecorded(|d| drop(d.set_opacity(INK, 5).unwrap()));
    r.save();
    let (doc, info) = edited(&r.file(), |c| {
        let i = nth(c, b"hKEY", 1);
        c.insert(i + 1, RawChunk::new(b"hSIG", b"after"));
        c.insert(i, RawChunk::new(b"hSIG", b"between"));
    });
    let log = info.history.as_ref().unwrap();
    log.verify(&doc, &info).unwrap();
    assert!(log.ends_at(&doc, &info).unwrap());
    let mut replay = log.replay().unwrap();
    replay.seek(u64::MAX).unwrap();
    assert_eq!(replay.step(), 3);
    assert_eq!(replay.document(), &doc);
    assert_eq!(replay.advance(), Ok(None));
}

/// The largest image a file may hold, 64 Mi pixels of RGBA. As one edit its pixels alone
/// fill a segment, so the step is refused and becomes a gap. A keyframe holds it in parts.
#[test]
#[ignore = "needs 2 GB and a release build"]
fn the_largest_layer_fits_a_keyframe_and_not_a_step() {
    let mut info = Info::default();
    let mut doc = Document::new(8192, 8192).unwrap();
    let ink = doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    let mut noise = 1u32;
    let mut pixels = vec![0; 8192 * 8192 * 4];
    for pixel in pixels.as_chunks_mut::<4>().0 {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        *pixel = (noise | 0xFF00_0000).to_le_bytes();
    }
    doc.write_rgba(ink, 0, rect(0, 0, 8192, 8192), &pixels, None)
        .unwrap();
    drop(pixels);

    let import = Source::Import;
    recorder.record(&mut doc, &info, import, "").unwrap();
    recorder.save(&mut doc, &mut info).unwrap();
    drop(recorder);
    doc.clear_history();
    let bytes = octo::write(&doc, &info).unwrap();
    drop((doc, info));
    let (doc, info) = read(&bytes);
    drop(bytes);
    let log = info.history.as_ref().unwrap();
    assert_eq!(gaps(log), 1);
    log.verify(&doc, &info).unwrap();
}
