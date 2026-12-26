//! Random edits, recorded and replayed.

use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;
use crate::octo::{self, ReadOptions};
use crate::{Change, Flip, LayerId, Mask, Palette, PixelFormat, Place, Rect, Rgba8};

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

fn read(bytes: &[u8]) -> (Document, Info) {
    let options = ReadOptions { allow_draft: true };
    octo::read(bytes, &options).unwrap().into_parts()
}

/// An edit of a document, with free numbers that [`apply`] fits to what is there.
#[derive(Debug, Clone)]
enum Action {
    Write(usize, usize, (u32, u32, u32, u32), u8, bool),
    Stroke(usize, usize, Vec<(u32, u32)>, u8),
    AddLayer(usize, bool),
    AddGroup(usize),
    RemoveLayer(usize),
    MoveLayer(usize, usize),
    Opacity(usize, u8),
    Merge(usize),
    Group(usize, usize),
    AddFrame(usize),
    RemoveFrame(usize),
    MoveFrame(usize, usize),
    Duration(usize, u32),
    Canvas(u32, u32, i32, i32),
    Position(usize, usize, i32, i32),
    Link(usize, usize, usize),
    Unlink(usize, usize),
    RemoveCel(usize, usize),
    Crop(usize, usize),
    Flip(usize, usize, bool),
    Palette(u8),
    Transparent(Option<u8>),
    Mode(bool),
    Cancelled(usize),
    Failed(usize),
    Undo,
    Redo,
    Rename(u8),
    ColorNames(usize, bool),
    /// Begins a stroke, tells the recorder in the middle of it and may save a file there.
    Open(usize, bool),
    Save,
    /// Writes a file and goes on with the document in it, after a call of `save` or not.
    Reopen(bool),
    /// Goes on with a new recorder for the same document.
    Again,
    /// Sets how many steps the document keeps.
    Limit(usize),
    /// Forgets the undo steps.
    Forget,
}

fn action() -> impl Strategy<Value = Action> {
    let n = 0..8usize;
    let area = (0..14u32, 0..12u32, 1..6u32, 1..6u32);
    let pixels = prop_oneof![
        (n.clone(), n.clone(), area, 0..6u8, any::<bool>())
            .prop_map(|(l, f, r, c, m)| Action::Write(l, f, r, c, m)),
        (
            n.clone(),
            n.clone(),
            proptest::collection::vec((0..16u32, 0..14u32), 1..12),
            0..6u8
        )
            .prop_map(|(l, f, p, c)| Action::Stroke(l, f, p, c)),
    ];
    let layers = prop_oneof![
        (n.clone(), any::<bool>()).prop_map(|(l, rgba)| Action::AddLayer(l, rgba)),
        n.clone().prop_map(Action::AddGroup),
        n.clone().prop_map(Action::RemoveLayer),
        (n.clone(), n.clone()).prop_map(|(a, b)| Action::MoveLayer(a, b)),
        (n.clone(), any::<u8>()).prop_map(|(l, o)| Action::Opacity(l, o)),
        n.clone().prop_map(Action::Merge),
        (n.clone(), n.clone()).prop_map(|(a, b)| Action::Group(a, b)),
    ];
    let frames = prop_oneof![
        n.clone().prop_map(Action::AddFrame),
        n.clone().prop_map(Action::RemoveFrame),
        (n.clone(), n.clone()).prop_map(|(a, b)| Action::MoveFrame(a, b)),
        (n.clone(), 1..500u32).prop_map(|(f, d)| Action::Duration(f, d)),
    ];
    let cels = prop_oneof![
        (n.clone(), n.clone(), -9..9i32, -9..9i32)
            .prop_map(|(l, f, x, y)| Action::Position(l, f, x, y)),
        (n.clone(), n.clone(), n.clone()).prop_map(|(l, a, b)| Action::Link(l, a, b)),
        (n.clone(), n.clone()).prop_map(|(l, f)| Action::Unlink(l, f)),
        (n.clone(), n.clone()).prop_map(|(l, f)| Action::RemoveCel(l, f)),
        (n.clone(), n.clone()).prop_map(|(l, f)| Action::Crop(l, f)),
        (n.clone(), n.clone(), any::<bool>()).prop_map(|(l, f, h)| Action::Flip(l, f, h)),
    ];
    let document = prop_oneof![
        (1..18u32, 1..18u32, -5..5i32, -5..5i32)
            .prop_map(|(w, h, x, y)| Action::Canvas(w, h, x, y)),
        (1..9u8).prop_map(Action::Palette),
        proptest::option::of(0..6u8).prop_map(Action::Transparent),
        any::<bool>().prop_map(Action::Mode),
        n.clone().prop_map(Action::Cancelled),
        n.prop_map(Action::Failed),
        (0..3u8).prop_map(Action::Rename),
        Just(Action::Save),
        Just(Action::Save),
        any::<bool>().prop_map(Action::Reopen),
        any::<bool>().prop_map(Action::Reopen),
        Just(Action::Again),
        prop_oneof![0..4usize, Just(50)].prop_map(Action::Limit),
        Just(Action::Forget),
        (0..8usize, any::<bool>()).prop_map(|(i, named)| Action::ColorNames(i, named)),
        (0..8usize, any::<bool>()).prop_map(|(l, save)| Action::Open(l, save)),
    ];
    prop_oneof![
        6 => pixels,
        3 => layers,
        2 => frames,
        3 => cels,
        2 => document,
        3 => Just(Action::Undo),
        2 => Just(Action::Redo),
    ]
}

/// Every layer of a document, in some fixed order.
fn layers(doc: &Document) -> Vec<LayerId> {
    let mut out = doc.roots().to_vec();
    let mut i = 0;
    while let Some(&id) = out.get(i) {
        out.extend_from_slice(doc.layer(id).unwrap().children());
        i += 1;
    }
    out
}

fn write(
    doc: &mut Document,
    layer: LayerId,
    frame: usize,
    at: Rect,
    color: u8,
    mask: Option<&Mask>,
) -> Result<(), DocumentError> {
    let count = (at.width * at.height) as usize;
    match doc.layer(layer).and_then(|l| l.format()) {
        Some(PixelFormat::Indexed) => {
            doc.write_indexed(layer, frame, at, &vec![color; count], mask)?;
        }
        _ => {
            let color = [color * 40, 9, 200, if color == 0 { 0 } else { 100 + color }];
            doc.write_rgba(layer, frame, at, &color.repeat(count), mask)?;
        }
    }
    Ok(())
}

/// Makes an edit. Many fail or change nothing, which is part of the test.
fn apply(doc: &mut Document, op: &Action) {
    let all = layers(doc);
    let layer = |i: usize| {
        all.get(i % all.len().max(1))
            .copied()
            .unwrap_or(LayerId::new(999))
    };
    let place = |i: usize| match (all.is_empty(), i % 3) {
        (true, _) => Place::Top,
        (_, 0) => Place::Above(layer(i / 3)),
        (_, 1) => Place::Below(layer(i / 3)),
        _ => Place::Inside(layer(i / 3)),
    };
    let frames = doc.frame_count();
    let (width, height) = (doc.width(), doc.height());
    let clip = |(x, y, w, h): (u32, u32, u32, u32)| {
        let (x, y) = (x % width, y % height);
        rect(x, y, w.min(width - x), h.min(height - y))
    };
    // What fails has changed nothing, and the document stays in step with the log.
    match *op {
        Action::Write(l, f, area, color, masked) => {
            let at = clip(area);
            let bits = (0..at.width * at.height)
                .map(|i| u8::from(i % 3 != 1))
                .collect();
            let mask = Mask::from_bytes(at.width, at.height, bits).unwrap();
            let _ = write(
                doc,
                layer(l),
                f % frames,
                at,
                color,
                masked.then_some(&mask),
            );
        }
        Action::Stroke(l, f, ref points, color) => {
            let _ = doc.step(|d| {
                for &(x, y) in points {
                    write(d, layer(l), f % frames, clip((x, y, 2, 1)), color, None)?;
                }
                Ok::<_, DocumentError>(())
            });
        }
        Action::AddLayer(at, rgba) => {
            let format = if rgba {
                PixelFormat::Rgba
            } else {
                PixelFormat::Indexed
            };
            let _ = doc.add_layer("layer", place(at), format);
        }
        Action::AddGroup(at) => drop(doc.add_group("group", place(at))),
        Action::RemoveLayer(l) => drop(doc.remove_layer(layer(l))),
        Action::MoveLayer(l, at) => drop(doc.move_layer(layer(l), place(at))),
        Action::Opacity(l, opacity) => drop(doc.set_opacity(layer(l), opacity)),
        Action::Merge(l) => drop(doc.merge_down(layer(l))),
        Action::Group(a, b) => drop(doc.group_layers(&[layer(a), layer(b)], "both")),
        Action::AddFrame(at) => drop(doc.add_frame(at % (frames + 1))),
        Action::RemoveFrame(f) => drop(doc.remove_frame(f % frames)),
        Action::MoveFrame(a, b) => drop(doc.move_frame(a % frames, b % frames)),
        Action::Duration(f, ms) => drop(doc.set_frame_duration(f % frames, ms)),
        Action::Canvas(w, h, x, y) => drop(doc.resize_canvas(w, h, x, y)),
        Action::Position(l, f, x, y) => drop(doc.set_cel_position(layer(l), f % frames, x, y)),
        Action::Link(l, a, b) => drop(doc.link_cel(layer(l), a % frames, b % frames)),
        Action::Unlink(l, f) => drop(doc.unlink_cel(layer(l), f % frames)),
        Action::RemoveCel(l, f) => drop(doc.remove_cel(layer(l), f % frames)),
        Action::Crop(l, f) => drop(doc.crop_cel(layer(l), f % frames)),
        Action::Flip(l, f, h) => {
            let flip = if h { Flip::Horizontal } else { Flip::Vertical };
            let _ = doc.flip_layer(layer(l), f % frames, flip);
        }
        Action::Palette(colors) => drop(doc.set_palette(palette(colors))),
        Action::Transparent(index) => drop(doc.set_transparent_index(index)),
        Action::Mode(rgba) => {
            let mode = if rgba {
                PixelFormat::Rgba
            } else {
                PixelFormat::Indexed
            };
            doc.set_color_mode(mode);
        }
        Action::Cancelled(l) => {
            doc.begin_step();
            let _ = write(doc, layer(l), 0, clip((3, 3, 4, 4)), 1, None);
            let _ = doc.add_group("gone", Place::Top);
            doc.cancel_step().unwrap();
        }
        Action::Failed(l) => {
            let _ = doc.step(|d| {
                write(d, layer(l), 0, clip((1, 1, 5, 2)), 2, None)?;
                d.remove_frame(frames)
            });
        }
        Action::Undo => drop(doc.undo().unwrap()),
        Action::Redo => drop(doc.redo().unwrap()),
        Action::Limit(limit) => doc.set_history_limit(limit),
        Action::Forget => doc.clear_history(),
        Action::Open(l, _) => {
            doc.begin_step();
            let _ = write(doc, layer(l), 0, clip((2, 1, 3, 9)), 3, None);
            let _ = doc.add_group("open", Place::Top);
        }
        Action::Rename(_)
        | Action::ColorNames(..)
        | Action::Save
        | Action::Reopen(_)
        | Action::Again => {}
    }
}

/// What a replay must have after an entry.
#[derive(Debug, Clone)]
struct State {
    doc: Document,
    info: Info,
    /// What the recorder thinks that the replay keeps for undo.
    held: Option<u64>,
    /// What the recorder counted as the work of the step, if the last entry is one.
    work: Option<u64>,
}

/// A document in an editor with a recorder.
struct Editor {
    doc: Document,
    info: Info,
    recorder: Recorder,
    /// The states by how many events a replay has given until then.
    states: BTreeMap<usize, State>,
    /// The log at the last of them.
    log: Log,
    /// Whether to record without the info.
    alone: bool,
}

/// Returns the part of an info that a log records, for this many colors.
fn names_of(doc: &Document, info: &Info) -> Info {
    let mut names = Info {
        name: info.name.clone(),
        pixel_width: info.pixel_width,
        pixel_height: info.pixel_height,
        grid: info.grid,
        palette_name: info.palette_name.clone(),
        color_names: info.color_names.clone(),
        ..Info::default()
    };
    names.color_names.truncate(doc.palette().colors().len());
    while names.color_names.last() == Some(&None) {
        names.color_names.pop();
    }
    names
}

/// The segments of a log and the counts of its recorder before a call.
struct Counted {
    status: Status,
    segments: Vec<Arc<OutChunk>>,
}

impl Counted {
    fn of(recorder: &Recorder) -> Self {
        let chunks = recorder.log.chunks.iter();
        Self {
            status: recorder.status(),
            segments: chunks.filter(|c| c.tag == HIST).cloned().collect(),
        }
    }

    /// Checks that what left the log or is missing in it was counted.
    fn check(&self, recorder: &Recorder) {
        let after = Self::of(recorder);
        let (was, now) = (self.status, after.status);
        assert!(!now.lost);
        let is_gap = |chunk: &&Arc<OutChunk>| {
            first_kind(&chunk.as_chunk().payload().unwrap()) == Ok(Some(ENTRY_GAP))
        };
        let gaps = |list: &[Arc<OutChunk>]| list.iter().filter(is_gap).count() as u64;
        if now.restarts > was.restarts {
            assert!(after.segments.is_empty());
            return;
        }
        let marked = now.gaps - was.gaps;
        let mut kept = &self.segments[..];
        if marked > 0 && kept.last().as_ref().is_some_and(is_gap) {
            // The new gap may have replaced it.
            kept = &kept[..kept.len() - 1];
        }
        assert!(after.segments.starts_with(kept));
        assert!(gaps(&after.segments) <= gaps(&self.segments) + marked);
        assert_eq!(
            marked > 0,
            was.lost || gaps(&after.segments[kept.len()..]) > 0
        );
    }
}

/// Returns how many events a replay of a log gives.
fn events(log: &Log) -> usize {
    let mut gaps = 0;
    let mut events = 0;
    let mut keyframes = 0;
    for chunk in &log.chunks {
        match chunk.tag {
            HIST => {
                let payload = chunk.as_chunk().payload().unwrap();
                gaps += usize::from(first_kind(&payload) == Ok(Some(ENTRY_GAP)));
                events += SegmentHeader::read(&payload).unwrap().entries as usize;
            }
            // The documents here fit in one part.
            _ => keyframes += 1,
        }
    }
    // The first keyframe and those after gaps give no event of their own.
    events + keyframes - 1 - gaps
}

impl Editor {
    fn new(doc: Document, alone: bool) -> Self {
        let info = Info::default();
        let recorder = Recorder::new(&doc, &info).unwrap();
        Self {
            doc,
            info,
            recorder,
            states: BTreeMap::new(),
            log: Log::empty(),
            alone,
        }
    }

    /// Notes the document as the one that a replay has at the end of the log.
    fn note(&mut self, log: usize, held: Option<u64>) {
        let started = matches!(self.recorder.start, recorder::Start::Done);
        let old = std::mem::replace(&mut self.log, self.recorder.log.clone());
        let same = old == self.log;
        if old.chunks.first() != self.log.chunks.first() {
            // A full log starts over at the document.
            self.states.clear();
        }
        if !started && same && self.states.contains_key(&log) {
            // Nothing happened since the file was read, whose images are cropped. The
            // replay still has the state from before.
            return;
        }
        self.states.retain(|&at, _| at < log);
        let state = State {
            doc: self.doc.clone(),
            info: self.recorder.known(),
            held,
            work: None,
        };
        self.states.insert(log, state);
    }

    fn record(&mut self) {
        let (doc, undo, redo) = (self.doc.clone(), self.doc.can_undo(), self.doc.can_redo());
        let open = self.doc.is_step_open();
        let before = events(&self.recorder.log) + self.recorder.count;
        let step = self.recorder.step;
        let source = Source::Tool;
        let was = Counted::of(&self.recorder);
        match self.alone {
            true => self.recorder.record_document(&mut self.doc, source, "pen"),
            false => self
                .recorder
                .record(&mut self.doc, &self.info, source, "pen"),
        }
        .unwrap();
        was.check(&self.recorder);
        if !self.alone && !open {
            assert_eq!(self.recorder.known(), names_of(&self.doc, &self.info));
        }
        assert_eq!(self.doc, doc, "recording changed the document");
        assert_eq!((self.doc.can_undo(), self.doc.can_redo()), (undo, redo));
        let after = events(&self.recorder.log) + self.recorder.count;
        if open {
            assert_eq!(after, before);
        } else {
            let held = self.recorder.held;
            self.note(after, Some(held));
            if self.recorder.step > step
                && let Some(state) = self.states.get_mut(&after)
            {
                state.work = self.recorder.undo.back().map(|step| step.work);
            }
        }
    }

    fn save(&mut self) {
        let (doc, undo, redo) = (self.doc.clone(), self.doc.can_undo(), self.doc.can_redo());
        let was = Counted::of(&self.recorder);
        self.recorder.save(&mut self.doc, &mut self.info).unwrap();
        was.check(&self.recorder);
        assert_eq!(self.recorder.known(), names_of(&self.doc, &self.info));
        assert_eq!(self.doc, doc, "saving changed the document");
        assert_eq!((self.doc.can_undo(), self.doc.can_redo()), (undo, redo));
        self.note(
            events(self.info.history.as_ref().unwrap()),
            Some(self.recorder.held),
        );
        let log = self.info.history.as_ref().unwrap();
        assert!(log.ends_at(&self.doc, &self.info).unwrap());
        // Another call finds nothing to do.
        let before = self.info.clone();
        self.recorder.save(&mut self.doc, &mut self.info).unwrap();
        assert_eq!(self.info, before);
    }

    fn reopen(&mut self) {
        let saved = events(self.info.history.as_ref().unwrap());
        self.states.retain(|&at, _| at <= saved);
        let bytes = octo::write(&self.doc, &self.info).unwrap();
        let (doc, info) = read(&bytes);
        let log = info.history.as_ref().unwrap();
        log.verify(&doc, &info).unwrap();
        // The gap of the file can have the place of one that was not saved.
        let marked = info.history != self.info.history;
        // Opening and writing a file changes nothing, with a recorder or without.
        assert_eq!(octo::write(&doc, &info).unwrap(), bytes);
        self.recorder = Recorder::new(&doc, &info).unwrap();
        (self.doc, self.info) = (doc, info);
        let kept = self.info.history.clone().unwrap();
        self.recorder.save(&mut self.doc, &mut self.info).unwrap();
        assert_eq!(self.info.history.as_ref(), Some(&kept));
        if kept.chunks.first() != self.log.chunks.first() {
            self.states.clear();
        }
        // Steps that were not saved are not in the file. It may have a gap for them.
        let events = events(&kept);
        self.states.retain(|&at, _| at <= events);
        let ends = self.states.last_key_value();
        if ends.is_none_or(|(&at, state)| {
            marked
                || at < events
                || state_hash(&state.doc, &state.info) != state_hash(&self.doc, &self.info)
        }) {
            self.note(events, None);
        }
        self.log = kept;
    }

    /// Checks that the recorder writes the file that everybody else does, whatever it knows.
    fn write(&self) {
        let bytes = self.recorder.write(&self.doc, &self.info);
        assert_eq!(bytes, octo::write(&self.doc, &self.info));
        // Also with the log that the recorder has right now, which may miss entries.
        let info = Info {
            history: Some(self.recorder.log.clone()),
            ..self.info.clone()
        };
        let bytes = self.recorder.write(&self.doc, &info);
        assert_eq!(bytes, octo::write(&self.doc, &info));
    }

    fn play(&mut self, op: &Action) {
        apply(&mut self.doc, op);
        let name = |n: usize| ["", "day", "night"][n % 3].to_owned();
        match *op {
            Action::Rename(n) => {
                self.info.name = name(n.into());
                self.info.palette_name = name(usize::from(n) + 1);
                self.info.pixel_width = 1 + n;
            }
            Action::ColorNames(i, named) => {
                // It may name a color that the palette does not have.
                self.info.color_names.resize(i + 1, None);
                self.info.color_names[i] = named.then(|| "ink".to_owned());
            }
            Action::Open(_, save) => {
                self.record();
                if save {
                    let mut info = self.info.clone();
                    self.recorder.save(&mut self.doc, &mut info).unwrap();
                    let (doc, info) = read(&octo::write(&self.doc, &info).unwrap());
                    info.history.as_ref().unwrap().verify(&doc, &info).unwrap();
                }
                self.doc.end_step();
            }
            Action::Save => self.save(),
            Action::Reopen(save) => {
                if save {
                    self.save();
                }
                if self.info.history.is_some() {
                    self.reopen();
                }
            }
            Action::Again => {
                self.save();
                self.recorder = Recorder::new(&self.doc, &self.info).unwrap();
            }
            _ => {}
        }
    }
}

/// Caps that random edits of small documents reach, or those of the format.
fn random_caps() -> impl Strategy<Value = Caps> {
    let low = (300..3000usize, 4000..60_000u64, 4..40usize, 300..4000u64);
    let more = (300..5000u64, 1..2000usize, 1..4000u64);
    let low =
        (low, more).prop_map(
            |((segment, log, chunks, undo), (work, flush, distance))| Caps {
                segment,
                log,
                chunks,
                undo,
                work,
                flush,
                keyframe_distance: distance,
            },
        );
    prop_oneof![1 => Just(CAPS), 2 => low]
}

/// Plays random edits and calls the recorder after some of them.
fn play(ops: &[(Action, bool)], transparent: Option<u8>, alone: bool) -> Editor {
    let doc = Document::with_palette(16, 14, palette(6), transparent).unwrap();
    let mut editor = Editor::new(doc, alone);
    for (op, record) in ops {
        editor.play(op);
        editor.write();
        if *record {
            editor.record();
            editor.write();
        }
    }
    editor.save();
    editor
}

fn actions(max: usize) -> impl Strategy<Value = Vec<(Action, bool)>> {
    proptest::collection::vec((action(), proptest::bool::weighted(0.85)), 1..max)
}

fn named(doc: &Document, info: &Info) -> Vec<u8> {
    let mut out = Out::default();
    let header = entry::Edit::set_header(doc, info);
    let palette = entry::Edit::set_palette(doc, info);
    let edits = vec![header, palette];
    let step = Entry::Step(Step::new(Source::Tool, edits));
    step.write(&mut out).unwrap();
    out.bytes
}

/// The rectangle of a frame that changes report, or everything for a broad change.
fn redraw(old: &Document, new: &Document, changes: &[Change], frame: usize) -> bool {
    let same = (old.width(), old.height(), old.frame_count())
        == (new.width(), new.height(), new.frame_count());
    let broad = |change: &Change| {
        !matches!(
            change,
            Change::Pixels { .. } | Change::Cel { .. } | Change::ColorMode
        )
    };
    if !same || changes.iter().any(broad) {
        return true;
    }
    let canvas = rect(0, 0, new.width(), new.height());
    let (a, b) = (
        old.composite(frame, canvas).unwrap(),
        new.composite(frame, canvas).unwrap(),
    );
    (0..canvas.width * canvas.height).all(|i| {
        let (x, y) = (i % canvas.width, i / canvas.width);
        let inside = |change: &Change| {
            matches!(change, Change::Pixels { frame: f, rect: r, .. }
                if *f == frame && x >= r.x && y >= r.y && x - r.x < r.width && y - r.y < r.height)
        };
        a.get(x, y) == b.get(x, y) || changes.iter().any(inside)
    })
}

proptest! {
    // `PROPTEST_CASES` sets how many cases run.
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// A replay has the document that the editor had after every action, whatever the
    /// editor did, reports every pixel that changed, and keeps as much for undo as the
    /// recorder expects. The log survives a file.
    #[test]
    fn random_edits_replay_to_the_same_documents(
        ops in actions(50),
        transparent in proptest::option::weighted(0.8, 0..2u8),
        caps in random_caps(),
        alone in any::<bool>(),
    ) {
        let _caps = LowCaps::set(caps);
        let editor = play(&ops, transparent, alone);
        let log = editor.info.history.as_ref().unwrap();
        let mut replay = log.replay().unwrap();
        let mut before = replay.document().clone();
        let mut at = 0;
        let mut seen = 0;
        while let Some(event) = replay.advance().unwrap() {
            at += 1;
            let changes = match event {
                Event::Step { changes, .. }
                | Event::Undo { changes, .. }
                | Event::Redo { changes, .. } => Some(changes),
                Event::Gap { checked, .. }
                | Event::Checkpoint { checked, .. }
                | Event::Keyframe { checked, .. }
                | Event::Reopened { checked, .. } => {
                    prop_assert!(checked);
                    None
                }
                _ => None,
            };
            let doc = replay.document();
            if let Some(changes) = changes {
                for frame in 0..doc.frame_count() {
                    prop_assert!(redraw(&before, doc, &changes, frame), "{:?}", changes);
                }
            }
            if let Some(state) = editor.states.get(&at) {
                seen += 1;
                // The same images in the same places, not only the same picture.
                prop_assert_eq!(doc, &state.doc);
                prop_assert_eq!(named(doc, replay.info()), named(&state.doc, &state.info));
                if let Some(held) = state.held {
                    prop_assert_eq!(replay.held, held);
                }
                if let Some(work) = state.work {
                    prop_assert_eq!(replay.state.last_work, work);
                }
            }
            before = replay.document().clone();
        }
        let first = usize::from(editor.states.contains_key(&0));
        prop_assert_eq!(seen + first, editor.states.len());

        let bytes = octo::write(&editor.doc, &editor.info).unwrap();
        let (doc, info) = read(&bytes);
        prop_assert_eq!(&info.history, &editor.info.history);
        prop_assert_eq!(info.history.as_ref().unwrap().verify(&doc, &info), Ok(()));
        prop_assert_eq!(octo::write(&doc, &info).unwrap(), bytes);
    }

    /// Without names, a recorder that does not see the info writes the same log.
    #[test]
    fn the_info_is_not_needed(ops in actions(50), caps in random_caps()) {
        let _caps = LowCaps::set(caps);
        let renames = |op: &Action| matches!(op, Action::Rename(_) | Action::ColorNames(..));
        let ops: Vec<_> = ops.into_iter().filter(|(op, _)| !renames(op)).collect();
        let (one, two) = (play(&ops, Some(0), false), play(&ops, Some(0), true));
        prop_assert_eq!(&one.doc, &two.doc);
        prop_assert_eq!(&one.info, &two.info);
        prop_assert_eq!(one.recorder.status(), two.recorder.status());
    }

    /// Going to a step from anywhere gives the document that a replay from the start has
    /// there.
    #[test]
    fn seeking_gives_what_a_replay_does(
        ops in actions(30),
        steps in proptest::collection::vec(any::<proptest::sample::Index>(), 1..6),
    ) {
        let _caps = LowCaps::set(Caps { keyframe_distance: 200, ..CAPS });
        let editor = play(&ops, Some(0), false);
        let log = editor.info.history.as_ref().unwrap();
        let mut replay = log.replay().unwrap();
        let mut states = vec![replay.document().clone()];
        while let Some(event) = replay.advance().unwrap() {
            if let Event::Step { number, .. } = event {
                prop_assert_eq!(number, states.len() as u64);
                states.push(replay.document().clone());
            }
        }
        prop_assert_eq!(log.last_step().unwrap() + 1, states.len() as u64);
        for step in steps {
            let step = step.index(states.len());
            replay.seek(step as u64).unwrap();
            prop_assert_eq!(replay.document(), &states[step], "step {}", step);
            prop_assert_eq!(replay.step(), step as u64);
        }
        replay.seek(u64::MAX).unwrap();
        prop_assert_eq!(replay.compare(&editor.doc, &editor.info), Ok(()));
    }

    /// A changed byte in a segment that another one follows breaks the chain. The last
    /// segment has only its checkpoint, so there a change is found unless the replay still
    /// ends at the document: a delay, a tool name and the like.
    #[test]
    fn a_flipped_byte_is_found(
        ops in actions(20),
        last in any::<bool>(),
        at in any::<proptest::sample::Index>(),
        mask in 1..=255u8,
    ) {
        let mut editor = play(&ops, Some(0), false);
        editor.doc.set_history_limit(50);
        for name in ["one", "two"] {
            editor.doc.add_group(name, Place::Top).unwrap();
            editor.save();
        }
        let (doc, info) = (editor.doc, editor.info);
        let mut log = info.history.clone().unwrap();
        let segments = log.chunks.iter().enumerate().rev();
        let mut segments = segments.filter(|(_, chunk)| chunk.tag == HIST);
        let i = segments.nth(usize::from(!last)).unwrap().0;
        let mut payload = log.chunks[i].as_chunk().payload().unwrap().into_owned();
        let at = at.index(payload.len());
        payload[at] ^= mask;
        log.chunks[i] = Arc::new(OutChunk::stored(HIST, payload).unwrap());
        let result = log.verify(&doc, &info);
        prop_assert!(last || result.is_err());
        if result.is_ok() {
            // Nothing covers the session entry, which can even turn into a note, or the
            // delay, source and tool of a step.
            let all = |log: &Log| -> Vec<Entry> {
                let entries = log.segments().flat_map(|segment| {
                    segment.unwrap().entries().collect::<Vec<_>>()
                });
                let entries = entries.map(Result::unwrap);
                let entries = entries.filter(|entry| !matches!(entry, Entry::Session(_)));
                entries.map(|entry| match entry {
                    Entry::Step(step) => Entry::Step(Step::new(Source::Tool, step.edits)),
                    // Both hold the state that the document has.
                    Entry::Reopened(state) => Entry::Checkpoint(state),
                    entry => entry,
                }).collect()
            };
            prop_assert_eq!(all(&log), all(info.history.as_ref().unwrap()));
        }
    }
}
