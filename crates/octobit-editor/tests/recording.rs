//! Tests of recording the history log: what each call leaves in it, limits, saving, and
//! what happens when the log cannot go on. `src/recording.rs` tests calls of the recorder
//! that fail, and `tests/props.rs` random sessions.

#![cfg(feature = "octo")]

use octobit_core::octo::history::{Entry, Log, Session, Source};
use octobit_core::octo::{self, Info, Limit, OctoError, ReadOptions};
use octobit_core::{
    Change, Document, DocumentError, LayerId, Palette, PixelFormat, Place, Rect, Rgba8, Style,
};
use octobit_editor::{AnyTool, Editor, EditorError, Events, LogTrouble, Modifiers};
use octobit_tools::{
    Color, Eraser, FloodFill, MagicWand, Pencil, SelectShape, SelectTool, SelectionMode, ShapeKind,
    ShapeTool,
};

const NONE: Modifiers = Modifiers::new();

/// An editor of an 8x8 document with an indexed layer, and an info that names its colors.
fn setup() -> (Editor, Info) {
    let mut doc = Document::with_palette(8, 8, palette(5), Some(0)).unwrap();
    doc.add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let mut info = Info::default();
    info.name = "drawing".to_owned();
    info.color_names = ["none", "red", "green", "blue", "gray"]
        .map(|name| Some(name.to_owned()))
        .to_vec();
    (Editor::new(doc), info)
}

fn recording() -> (Editor, Info) {
    let (mut editor, info) = setup();
    editor.start_recording(&info, Session::default()).unwrap();
    (editor, info)
}

fn palette(colors: u8) -> Palette {
    let color = |i: u8| Rgba8::new(i * 40, 200 - i * 30, 90, if i == 0 { 0 } else { 255 });
    Palette::new((0..colors).map(color).collect()).unwrap()
}

fn drag(editor: &mut Editor, from: (i32, i32), to: (i32, i32)) -> Events {
    editor.pointer_down(from, NONE).unwrap();
    editor.pointer_up(to, NONE).unwrap()
}

/// Draws with a tool in color 1.
fn draw(editor: &mut Editor, tool: impl Into<AnyTool>, from: (i32, i32), to: (i32, i32)) {
    editor.set_tool(tool).unwrap();
    let events = drag(editor, from, to);
    assert_eq!(events.log_trouble, None);
}

fn dot(
    layer: LayerId,
    x: u32,
    color: u8,
) -> impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync {
    let at = Rect {
        x,
        y: 7,
        width: 1,
        height: 1,
    };
    move |doc| doc.write_indexed(layer, 0, at, &[color], None)
}

fn entries(log: &Log) -> Vec<Entry> {
    let segments = log.segments().map(Result::unwrap);
    let entries = segments.flat_map(|segment| segment.entries().collect::<Vec<_>>());
    entries.map(Result::unwrap).collect()
}

/// Returns the entries of a log: steps by source and tool, `-` for undo and `+` for redo.
fn shape(log: &Log) -> Vec<String> {
    let entry = |entry| match entry {
        Entry::Step(step) => Some(format!("{:?} {}", step.source, step.tool)),
        Entry::Undo => Some("-".to_owned()),
        Entry::Redo => Some("+".to_owned()),
        Entry::Gap(_) => Some("gap".to_owned()),
        _ => None,
    };
    entries(log).into_iter().filter_map(entry).collect()
}

/// Saves the log, checks it and that a file keeps it, and returns its entries.
fn save(editor: &mut Editor, info: &mut Info) -> Vec<String> {
    assert_eq!(editor.save_log(info), Ok(None));
    saved(editor, info)
}

/// Checks the log that a save put into the info and that a file keeps it, and returns its
/// entries.
fn saved(editor: &Editor, info: &Info) -> Vec<String> {
    let log = info.history.as_ref().unwrap();
    log.verify(editor.document(), info).unwrap();
    let bytes = octo::write(editor.document(), info).unwrap();
    assert_eq!(editor.write_octo(info).unwrap(), bytes);
    let (_, read) = read(&bytes);
    assert_eq!(read.history, info.history);
    shape(log)
}

fn read(bytes: &[u8]) -> (Document, Info) {
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    octo::read(bytes, &options).unwrap().into_parts()
}

#[test]
fn every_tool_has_its_id_in_the_log() {
    let (mut editor, mut info) = recording();
    let pencil = (0, 0);
    draw(&mut editor, Pencil::new(), pencil, (7, 0));
    let shape = |kind| ShapeTool::new(kind, Style::Outline);
    draw(&mut editor, shape(ShapeKind::Line), (0, 1), (7, 2));
    draw(&mut editor, shape(ShapeKind::Rectangle), (1, 3), (6, 7));
    draw(&mut editor, shape(ShapeKind::Ellipse), (2, 3), (7, 6));
    draw(&mut editor, FloodFill::new(), (4, 4), (4, 4));
    draw(&mut editor, Eraser::new(), (0, 0), (3, 0));
    // Selections are not in the log, and neither is their undo.
    let select = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
    draw(&mut editor, select, (0, 0), (3, 7));
    draw(&mut editor, MagicWand::new(), (0, 0), (0, 0));
    editor.select_all().unwrap();
    editor.invert_selection().unwrap();
    editor.undo().unwrap();
    editor.redo().unwrap();
    editor.deselect().unwrap();
    editor.clear().unwrap();
    let expected = [
        "pencil",
        "line",
        "rectangle",
        "ellipse",
        "fill",
        "eraser",
        "clear",
    ];
    let expected = expected.map(|id| format!("Tool {id}"));
    assert_eq!(save(&mut editor, &mut info), expected);
}

#[test]
fn commands_and_edits_are_steps_with_a_source() {
    let (mut editor, mut info) = recording();
    let ink = editor.layer().unwrap();
    editor
        .add_layer("top", Place::Top, PixelFormat::Rgba)
        .unwrap();
    editor.add_group("group", Place::Top).unwrap();
    editor.edit(dot(ink, 1, 2)).unwrap();
    editor
        .edit_from(Source::Import, "", dot(ink, 2, 2))
        .unwrap();
    editor
        .edit_from(Source::Generated, "dither", dot(ink, 3, 2))
        .unwrap();
    editor.undo().unwrap();
    editor.redo().unwrap();
    // Nothing of these is in the log: they change nothing or fail.
    editor.edit(dot(ink, 3, 2)).unwrap();
    editor.edit(dot(ink, 3, 99)).unwrap_err();
    editor.clear().unwrap_err();
    editor.pointer_down((0, 0), NONE).unwrap_err();
    editor.set_layer(ink).unwrap();
    editor.set_history_limit(2).unwrap();
    drag(&mut editor, (20, 20), (22, 20));
    editor.pointer_down((0, 0), NONE).unwrap();
    editor.pointer_move((5, 5), NONE).unwrap();
    editor.cancel().unwrap();
    let expected = [
        "Script ",
        "Script ",
        "Script ",
        "Import ",
        "Generated dither",
        "-",
        "+",
    ];
    assert_eq!(save(&mut editor, &mut info), expected);
}

#[test]
fn queued_edits_keep_their_labels_at_any_limit() {
    for limit in [0, 1, 2, 5, 50] {
        for cancel in [false, true] {
            let (mut editor, mut info) = recording();
            let ink = editor.layer().unwrap();
            editor.set_history_limit(limit).unwrap();
            editor.pointer_down((0, 0), NONE).unwrap();
            editor.pointer_move((7, 0), NONE).unwrap();
            for i in 0..8 {
                match i % 4 {
                    0 => editor.edit(dot(ink, i, 1)),
                    1 => editor.edit_from(Source::Import, "", dot(ink, i, 2)),
                    2 => editor.edit_from(Source::Tool, "move", dot(ink, i, 3)),
                    // Fails and leaves nothing.
                    _ => editor.edit_from(Source::Generated, "", dot(ink, i, 99)),
                }
                .unwrap();
            }
            let events = match cancel {
                true => editor.cancel().unwrap(),
                false => editor.pointer_up((7, 0), NONE).unwrap(),
            };
            assert_eq!((events.failed.len(), events.log_trouble), (2, None));
            let mut expected = vec!["Tool pencil"];
            if cancel {
                expected.clear();
            }
            for _ in 0..2 {
                expected.extend(["Script ", "Import ", "Tool move"]);
            }
            assert_eq!(save(&mut editor, &mut info), expected);
            assert_eq!(editor.can_undo(), limit > 0);
            assert_eq!(editor.recording().unwrap().gaps, 0);
        }
    }
}

/// The document keeps one step for the recorder, which the caller never sees.
#[test]
fn the_history_limit_is_the_callers_again() {
    for limit in [0, 1, 7] {
        let kept = limit.max(1);
        let (mut editor, info) = setup();
        editor.set_history_limit(limit).unwrap();
        editor.start_recording(&info, Session::default()).unwrap();
        assert_eq!(editor.history_limit(), limit);
        assert_eq!(editor.document().history_limit(), kept);
        drag(&mut editor, (0, 0), (3, 3));
        assert_eq!(editor.can_undo(), limit > 0);
        editor.undo().unwrap();
        editor.stop_recording();
        assert_eq!(editor.document().history_limit(), limit);
        assert_eq!(editor.recording(), None);
        assert_eq!(editor.can_redo(), limit > 0);
        editor.redo().unwrap();

        editor.start_recording(&info, Session::default()).unwrap();
        // The same after a limit set while recording, and during a stroke.
        editor.set_history_limit(3).unwrap();
        editor.set_history_limit(limit).unwrap();
        assert_eq!(editor.document().history_limit(), kept);
        editor.pointer_down((5, 5), NONE).unwrap();
        assert_eq!(editor.into_document().history_limit(), limit);
    }
}

/// Undo of a smaller palette brings the color names back, and the log needs no step to cut
/// them again.
#[test]
fn a_smaller_palette_and_its_undo_are_two_entries() {
    let (mut editor, mut info) = recording();
    editor.edit(|doc| doc.set_palette(palette(2))).unwrap();
    editor.undo().unwrap();
    editor.redo().unwrap();
    editor.undo().unwrap();
    // With the names of the info this would end with a step.
    assert_eq!(save(&mut editor, &mut info), ["Script ", "-", "+", "-"]);

    // A rename waits for the save, and the undo of what came before it still works.
    drag(&mut editor, (0, 0), (3, 3));
    info.name = "renamed".to_owned();
    let expected = ["Script ", "-", "+", "-", "Tool pencil", "Script "];
    assert_eq!(save(&mut editor, &mut info), expected);
    editor.undo().unwrap();
    assert_eq!(save(&mut editor, &mut info).last().unwrap(), "Undo ");
}

#[test]
fn a_file_goes_on_with_its_log() {
    let (mut editor, mut info) = recording();
    drag(&mut editor, (0, 0), (3, 3));
    let first = save(&mut editor, &mut info);
    let bytes = octo::write(editor.document(), &info).unwrap();
    // Saving again changes nothing.
    let log = info.history.clone();
    editor.save_log(&mut info).unwrap();
    assert_eq!(info.history, log);

    let (doc, mut info) = read(&bytes);
    let mut editor = Editor::new(doc);
    editor.start_recording(&info, Session::default()).unwrap();
    drag(&mut editor, (4, 0), (4, 3));
    let expected = [first, vec!["Tool pencil".to_owned()]].concat();
    assert_eq!(save(&mut editor, &mut info), expected);
    assert_eq!(editor.recording().unwrap().gaps, 0);

    // Recording stops and starts, with and without an edit that nobody recorded.
    editor.stop_recording();
    editor.start_recording(&info, Session::default()).unwrap();
    drag(&mut editor, (5, 0), (5, 3));
    let expected = [expected, vec!["Tool pencil".to_owned()]].concat();
    assert_eq!(save(&mut editor, &mut info), expected);
    editor.stop_recording();
    editor.clear().unwrap();
    let start = editor.start_recording(&info, Session::default());
    assert_eq!(start, Ok(Some(LogTrouble::Gap)));
    // The gap is there before the next stroke, which is a step of its own.
    assert_eq!(editor.recording().unwrap().gaps, 1);
    drag(&mut editor, (6, 0), (6, 3));
    let more = vec!["gap".to_owned(), "Tool pencil".to_owned()];
    assert_eq!(save(&mut editor, &mut info), [expected, more].concat());
}

#[test]
fn without_recording_nothing_happens() {
    let (mut editor, mut info) = setup();
    assert_eq!(editor.recording(), None);
    editor.stop_recording();
    editor.add_delay(5);
    editor.save_log(&mut info).unwrap();
    drag(&mut editor, (0, 0), (3, 3));
    editor.save_log(&mut info).unwrap();
    assert_eq!(info.history, None);
    let bytes = octo::write(editor.document(), &info);
    assert_eq!(editor.write_octo(&info), bytes);
    // An edit after a save is missing in the log of the info, so both mark a gap.
    editor.start_recording(&info, Session::default()).unwrap();
    editor.save_log(&mut info).unwrap();
    drag(&mut editor, (1, 0), (3, 7));
    let bytes = octo::write(editor.document(), &info);
    assert_eq!(editor.write_octo(&info), bytes);
    // During a stroke too.
    editor.save_log(&mut info).unwrap();
    editor.pointer_down((0, 0), NONE).unwrap();
    editor.pointer_move((5, 0), NONE).unwrap();
    let bytes = octo::write(editor.document(), &info);
    assert_eq!(editor.write_octo(&info), bytes);
}

#[test]
fn calls_at_the_wrong_time_fail() {
    let (mut editor, mut info) = recording();
    let start = |editor: &mut Editor, info: &Info| editor.start_recording(info, Session::default());
    assert_eq!(
        start(&mut editor, &info),
        Err(EditorError::AlreadyRecording)
    );
    editor.pointer_down((0, 0), NONE).unwrap();
    let busy = Err(EditorError::StrokeInProgress);
    assert_eq!(start(&mut editor, &info), busy);
    assert_eq!(editor.save_log(&mut info), busy);
    assert_eq!(info.history, None);
    // Stopping needs no pause. The stroke goes on without the log.
    editor.stop_recording();
    // Also without a recording, so a save never writes a preview.
    assert_eq!(editor.save_log(&mut info), busy);
    editor.pointer_up((3, 3), NONE).unwrap();
    assert!(editor.can_undo());

    let mut session = Session::default();
    session.software = "x".repeat(65537);
    let error = EditorError::Log(OctoError::Limit(Limit::Name));
    assert_eq!(editor.start_recording(&info, session), Err(error.clone()));
    assert_eq!(editor.recording(), None);
    let long = "x".repeat(65537);
    let ink = editor.layer().unwrap();
    let result = editor.edit_from(Source::Tool, long, dot(ink, 0, 1));
    assert_eq!(result, Err(error.clone()));
    assert_eq!(error.to_string(), OctoError::Limit(Limit::Name).to_string());
    assert!(std::error::Error::source(&error).is_some());
    start(&mut editor, &info).unwrap();
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
        })
    })
}

/// A log whose end is broken cannot go on, and the editor works all the same.
#[test]
fn a_broken_log_does_not_start() {
    let (mut editor, mut info) = recording();
    drag(&mut editor, (0, 0), (3, 3));
    editor.save_log(&mut info).unwrap();
    let mut bytes = octo::write(editor.document(), &info).unwrap();
    // The stored bytes of the only segment, with a CRC that fits them.
    let at = bytes.windows(4).rposition(|tag| tag == b"hIST").unwrap();
    let len = u32::from_le_bytes(bytes[at - 4..at].try_into().unwrap()) as usize;
    let end = at + 12 + len;
    bytes[at + 12..end].fill(0xFF);
    let crc = crc32(&bytes[at..end]);
    bytes[end..end + 4].copy_from_slice(&crc.to_le_bytes());
    let (doc, mut info) = read(&bytes);
    let mut editor = Editor::new(doc);
    let result = editor.start_recording(&info, Session::default());
    assert!(matches!(result, Err(EditorError::Log(_))), "{result:?}");
    assert_eq!(editor.recording(), None);
    info.history = None;
    editor.start_recording(&info, Session::default()).unwrap();
}

/// A document that no file can hold: the log is reported once, then only a save tries again,
/// and what was done until then is one gap.
#[test]
fn a_document_beyond_the_format_loses_its_place() {
    let (mut editor, mut info) = recording();
    let ink = editor.layer().unwrap();
    drag(&mut editor, (0, 0), (3, 3));
    let long = "x".repeat(65 << 20);
    let rename = move |doc: &mut Document| doc.rename_layer(ink, &long);
    let (_, events) = editor.edit(rename).unwrap();
    let limit = OctoError::Limit(Limit::Strings);
    assert_eq!(events.log_trouble, Some(LogTrouble::Behind(limit.clone())));
    assert!(events.history);
    assert!(editor.recording().unwrap().lost);
    assert_eq!(drag(&mut editor, (5, 0), (5, 3)).log_trouble, None);
    let behind = Ok(Some(LogTrouble::Behind(limit)));
    assert_eq!(editor.save_log(&mut info), behind);
    // The info has a log all the same.
    assert!(info.history.is_some());

    let (_, events) = editor
        .edit(move |doc| doc.rename_layer(ink, "ink"))
        .unwrap();
    // The save said it already.
    assert_eq!(events.log_trouble, None);
    let status = editor.recording().unwrap();
    assert_eq!((status.gaps, status.lost, status.behind), (0, true, true));
    assert_eq!(editor.save_log(&mut info), Ok(Some(LogTrouble::Gap)));
    assert_eq!(saved(&editor, &info), ["Tool pencil", "gap"]);
    let status = editor.recording().unwrap();
    assert_eq!((status.gaps, status.lost, status.behind), (1, false, false));
    // Each trouble is reported once.
    assert_eq!(drag(&mut editor, (6, 0), (6, 3)).log_trouble, None);
    assert_eq!(drag(&mut editor, (7, 0), (7, 3)).log_trouble, None);
    let expected = ["Tool pencil", "gap", "Tool pencil", "Tool pencil"];
    assert_eq!(save(&mut editor, &mut info), expected);
}

/// One call can leave a gap and then lose its place. The caller hears of both.
#[test]
fn a_gap_does_not_hide_a_lost_place() {
    let (mut editor, mut info) = recording();
    let ink = editor.layer().unwrap();
    let long = "x".repeat(65 << 20);
    editor.pointer_down((0, 0), NONE).unwrap();
    editor
        .edit(|doc| {
            // The step is gone before the recorder sees it.
            doc.set_history_limit(0);
            doc.add_frame(1)
        })
        .unwrap();
    editor
        .edit(move |doc| doc.rename_layer(ink, &long))
        .unwrap();
    let events = editor.pointer_up((3, 3), NONE).unwrap();
    assert_eq!(events.log_trouble, Some(LogTrouble::Gap));
    assert!(editor.recording().unwrap().lost);
    let limit = LogTrouble::Behind(OctoError::Limit(Limit::Strings));
    let events = editor.pointer_down((5, 0), NONE).unwrap();
    assert_eq!(events.log_trouble, Some(limit));
    assert_eq!(editor.pointer_up((5, 3), NONE).unwrap().log_trouble, None);

    editor
        .edit(move |doc| doc.rename_layer(ink, "ink"))
        .unwrap();
    assert_eq!(editor.save_log(&mut info), Ok(Some(LogTrouble::Gap)));
    assert_eq!(drag(&mut editor, (7, 0), (7, 3)).log_trouble, None);
    save(&mut editor, &mut info);
}

/// Names in the info that no file can hold fail the saves, and nothing is lost meanwhile.
#[test]
fn a_name_too_long_costs_no_history() {
    let (mut editor, mut info) = recording();
    drag(&mut editor, (0, 0), (0, 3));
    info.color_names[1] = Some("x".repeat(65537));
    let limit = LogTrouble::Behind(OctoError::Limit(Limit::Name));
    assert_eq!(editor.save_log(&mut info), Ok(Some(limit)));
    for x in 1..5 {
        assert_eq!(drag(&mut editor, (x, 0), (x, 3)).log_trouble, None);
    }
    info.color_names[1] = Some("ruby".to_owned());
    let expected = [vec!["Tool pencil"; 5], vec!["Script "]].concat();
    assert_eq!(save(&mut editor, &mut info), expected);
}

/// The recorder has a log of its own, so an info without one gets it back with the next save,
/// and stays without one only after the recording.
#[test]
fn history_is_gone_only_after_the_recording() {
    let (mut editor, mut info) = recording();
    drag(&mut editor, (0, 0), (0, 3));
    save(&mut editor, &mut info);
    let mut copy = info.clone();
    copy.history = None;
    let bytes = octo::write(editor.document(), &copy).unwrap();
    assert_eq!(read(&bytes).1.history, None);

    info.history = None;
    drag(&mut editor, (1, 0), (1, 3));
    assert_eq!(save(&mut editor, &mut info), ["Tool pencil"; 2]);

    editor.stop_recording();
    info.history = None;
    assert_eq!(editor.save_log(&mut info), Ok(None));
    let bytes = octo::write(editor.document(), &info).unwrap();
    assert_eq!(read(&bytes).1.history, None);
}

/// A tool name that is made at run time, and sources that say what only the library does.
#[test]
fn edits_say_where_they_come_from() {
    let (mut editor, mut info) = recording();
    let ink = editor.layer().unwrap();
    for (x, source, tool) in [(0, Source::Tool, "plugin"), (1, Source::Undo, "")] {
        editor
            .edit_from(source, tool.to_owned(), dot(ink, x, 1))
            .unwrap();
    }
    assert_eq!(save(&mut editor, &mut info), ["Tool plugin", "Undo "]);
}

/// Adds `count` empty signatures to a file with one segment of history. They count against
/// the 1 Mi chunks of a log, and nothing checks them.
fn sign(bytes: &[u8], count: usize) -> Vec<u8> {
    let at = bytes.windows(4).rposition(|tag| tag == b"hIST").unwrap();
    let len = u32::from_le_bytes(bytes[at - 4..at].try_into().unwrap()) as usize;
    let end = at + 12 + len + 4;
    let mut chunk = vec![0; 4];
    chunk.extend_from_slice(b"hSIG");
    chunk.extend_from_slice(&[0; 8]);
    let crc = crc32(&chunk[4..]);
    chunk.extend_from_slice(&crc.to_le_bytes());
    let mut signed = bytes[..end].to_vec();
    signed.extend(chunk.repeat(count));
    signed.extend_from_slice(&bytes[end..]);
    signed
}

/// A full log starts over, and the call where it happens says so: the start, a command or the
/// save.
#[test]
fn a_full_log_starts_over() {
    let (mut editor, mut info) = recording();
    drag(&mut editor, (0, 0), (3, 3));
    save(&mut editor, &mut info);
    let bytes = octo::write(editor.document(), &info).unwrap();
    // With the keyframe and the segment the log has all the chunks it may have.
    let (doc, full) = read(&sign(&bytes, (1 << 20) - 2));
    let restarted = Some(LogTrouble::Restarted);
    let after = |editor: &Editor| {
        let status = editor.recording().unwrap();
        assert_eq!((status.gaps, status.restarts, status.lost), (0, 1, false));
    };

    // The save cannot write another segment.
    let mut editor = Editor::new(doc.clone());
    let mut info = full.clone();
    let start = editor.start_recording(&info, Session::default());
    assert_eq!(start, Ok(None));
    assert_eq!(drag(&mut editor, (4, 0), (4, 3)).log_trouble, None);
    assert_eq!(editor.save_log(&mut info), Ok(restarted.clone()));
    after(&editor);
    assert_eq!(saved(&editor, &info), Vec::<String>::new());
    drag(&mut editor, (5, 0), (5, 3));
    assert_eq!(save(&mut editor, &mut info), ["Tool pencil"]);

    // A gap has no room either.
    let mut editor = Editor::new(doc.clone());
    editor.start_recording(&full, Session::default()).unwrap();
    let forget = |doc: &mut Document| {
        *doc = Document::new(3, 3)?;
        Ok(vec![Change::Canvas])
    };
    let (_, events) = editor.edit(forget).unwrap();
    let (_, next) = editor.edit(|doc| doc.add_frame(0)).unwrap();
    assert_eq!(events.log_trouble.or(next.log_trouble), restarted);
    after(&editor);

    // The document is not the one that the log ends at.
    let mut editor = Editor::new(doc);
    drag(&mut editor, (4, 0), (4, 3));
    let start = editor.start_recording(&full, Session::default());
    assert_eq!(start, Ok(restarted));
    after(&editor);
}

/// An edit that breaks the rules of [`Editor::edit`] gives a gap and never a wrong log.
#[test]
fn an_edit_that_forgets_the_history_gives_a_gap() {
    type Edit = fn(&mut Document) -> Result<Vec<Change>, DocumentError>;
    let edits: [Edit; 3] = [
        |doc| {
            doc.add_frame(0)?;
            doc.clear_history();
            Ok(Vec::new())
        },
        |doc| {
            *doc = Document::new(3, 3)?;
            Ok(vec![Change::Canvas])
        },
        |doc| {
            doc.add_frame(0)?;
            doc.set_history_limit(0);
            Ok(vec![Change::Frames])
        },
    ];
    for edit in edits {
        let (mut editor, mut info) = recording();
        drag(&mut editor, (0, 0), (3, 3));
        let (_, events) = editor.edit(edit).unwrap();
        // Without a step in the document, only the next call sees it.
        let (_, next) = editor.edit(|doc| doc.add_frame(0)).unwrap();
        assert_eq!(
            events.log_trouble.or(next.log_trouble),
            Some(LogTrouble::Gap)
        );
        let entries = save(&mut editor, &mut info);
        assert_eq!(entries[..2], ["Tool pencil", "gap"]);
    }
}

/// An edit may not change the limit of the document. If it does, only its own step is lost.
#[test]
fn a_limit_set_by_an_edit_does_not_last() {
    type Edit = fn(&mut Document) -> Result<Vec<Change>, DocumentError>;
    let edits: [(Edit, u64); 2] = [
        (
            |doc| {
                doc.set_history_limit(0);
                Ok(Vec::new())
            },
            0,
        ),
        (
            |doc| {
                doc.set_history_limit(0);
                doc.add_frame(0)
            },
            1,
        ),
    ];
    for (edit, gaps) in edits {
        let (mut editor, _) = recording();
        editor.edit(edit).unwrap();
        for x in 0..4 {
            drag(&mut editor, (x, 0), (x, 3));
        }
        assert_eq!(editor.recording().unwrap().gaps, gaps);
        assert_eq!(editor.document().history_limit(), 50);
    }
}

#[test]
fn time_goes_to_the_next_step() {
    let (mut editor, mut info) = setup();
    let mut session = Session::default();
    session.software = "test".to_owned();
    session.start = 1234;
    editor.start_recording(&info, session.clone()).unwrap();
    editor.add_delay(70);
    drag(&mut editor, (0, 0), (3, 3));
    editor.add_delay(5);
    editor.undo().unwrap();
    editor.add_delay(6);
    editor.set_color(Color::Index(2)).unwrap();
    drag(&mut editor, (4, 0), (4, 3));
    editor.save_log(&mut info).unwrap();
    let entries = entries(info.history.as_ref().unwrap());
    assert_eq!(entries[0], Entry::Session(session));
    let delays = entries.iter().filter_map(|entry| match entry {
        Entry::Step(step) => Some(step.delay),
        _ => None,
    });
    assert_eq!(delays.collect::<Vec<_>>(), [70, 11]);
}
