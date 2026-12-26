//! Editors: the entry `@octobit-dev/lib/editor`.
//!
//! An editor owns its document, so both kinds of object share one table: every function that
//! reads a document takes the handle of an editor too, and every edit of a document runs
//! through [`Editor::edit`] on one. A call that can change an editor puts an event record into
//! the word output, see [`put_events`].

use octobit_core::octo::Info;
use octobit_core::octo::history::Session;
use octobit_core::{BufferError, Change, Connectivity, PixelFormat, Rect, Rgba8, Style};
use octobit_editor::octobit_tools::{
    Eraser, FloodFill, MagicWand, Pencil, SelectShape, SelectTool, SelectionMode, ShapeKind,
    ShapeTool, ToolError,
};
use octobit_editor::{AnyTool, Color, Editor, EditorError, Events, LogTrouble, Modifiers};

use super::document::{
    CHANGE_WORDS, EVERYTHING, Edit, Object, OctoInfo, change_words, document_code, flag, message,
    octo_code, place_from, text, with_message,
};
use super::{SMALL, State, put_words, reserve, room};
use crate::Code;

/// Words of an event record before its lists.
const HEADER: usize = 10;
/// Words of a failed edit in an event record.
const FAILED_WORDS: usize = 4;

/// Flags of an event record.
const SELECTION: u32 = 1;
const HISTORY: u32 = 2;
const TOOL: u32 = 4;
const LAYER: u32 = 8;
const FRAME: u32 = 16;
const COLOR: u32 = 32;
const CAN_UNDO: u32 = 64;
const CAN_REDO: u32 = 128;
const QUEUED: u32 = 256;
const EDIT: u32 = 512;
/// The [trouble](Troubles) with the log is a number above the other flags.
const TROUBLE_SHIFT: u32 = 10;

/// Flags of [`State::editor_recording`].
const LOG_BEHIND: u32 = 1;
const LOG_LOST: u32 = 2;

/// Words of [`State::editor_state`].
const STATE_WORDS: usize = 11;

/// A tool option that is left out: the tool keeps its default.
const DEFAULT: u32 = u32::MAX;

/// What went wrong with the history log and no call has told yet: a set of the numbers 1
/// behind, 2 gap and 3 restarted, as the bits 1, 2 and 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Troubles(u32);

impl Troubles {
    const BEHIND: u32 = 1;
    const GAP: u32 = 2;
    const RESTARTED: u32 = 4;

    fn add(&mut self, trouble: Option<&LogTrouble>) {
        self.0 |= match trouble {
            None => 0,
            Some(LogTrouble::Gap) => Self::GAP,
            Some(LogTrouble::Restarted) => Self::RESTARTED,
            // `Behind` and any trouble that a later editor adds.
            Some(_) => Self::BEHIND,
        };
    }

    /// Takes out the worst one and returns its number, or 0. The others wait for the next
    /// call, but a log that started over has no gap any more.
    fn take(&mut self) -> u32 {
        let (number, rest) = match self.0 {
            0 => (0, 0),
            all if all & Self::RESTARTED != 0 => (3, all & Self::BEHIND),
            all if all & Self::GAP != 0 => (2, all & Self::BEHIND),
            _ => (1, 0),
        };
        self.0 = rest;
        number
    }
}

/// What the bindings know about the recording of an editor.
#[derive(Debug, Default)]
pub(crate) struct Link {
    /// The handle of the info that gets the log, or 0 if the editor does not record or the info
    /// was freed. No two editors have the same.
    info: i32,
    /// Trouble from a save, which has no event record to tell it.
    troubles: Troubles,
}

/// What an event record holds besides the [`Events`].
#[derive(Default)]
struct Extra {
    /// The id of the edit if the call was one, and whether it waits for the stroke to end.
    edit: Option<u64>,
    queued: bool,
    /// The layer that [`State::editor_add_layer`] added, or 0.
    layer: u32,
}

impl State {
    /// Whether `object` is the handle of an editor.
    pub(crate) fn is_editor(&self, object: i32) -> bool {
        matches!(self.objects.get(object), Ok(Object::Editor(..)))
    }

    /// Takes the byte input, cut to its first `len` bytes, without a copy.
    pub(crate) fn take_input(&mut self, len: usize) -> Result<Vec<u8>, Code> {
        if len > self.input.len() {
            return Err(Code::InvalidArgument);
        }
        let mut input = std::mem::take(&mut self.input);
        input.truncate(len);
        Ok(input)
    }

    /// Turns a document into an editor and returns its handle. The one of the document becomes
    /// invalid.
    pub(crate) fn editor_new(&mut self, document: i32) -> Result<i32, Code> {
        if self.is_editor(document) {
            return Err(Code::InvalidHandle);
        }
        // The list keeps its room, so reading the state or the tool needs no memory.
        self.word_output.clear();
        reserve(&mut self.word_output, STATE_WORDS)?;
        let Object::Document(doc) = self.take_object(document)? else {
            return Err(Code::InvalidHandle);
        };
        // The slot of the document is free, so this needs no memory for the table.
        self.objects
            .insert(Object::Editor(Box::new(Editor::new(doc)), Link::default()))
    }

    /// Turns an editor back into its document and returns the handle of that. If it records, the
    /// info gets the log. Fails during a stroke, and with [`Code::OutOfMemory`] if there is no
    /// memory to save the log whole.
    pub(crate) fn editor_into_document(&mut self, editor: i32) -> Result<i32, Code> {
        self.end_log(editor)?;
        let Object::Editor(editor, _) = self.take_object(editor)? else {
            return Err(Code::InvalidHandle);
        };
        self.objects
            .insert(Object::Document(editor.into_document()))
    }

    /// Fails with [`Code::StrokeInProgress`] during a stroke, and with [`Code::InvalidHandle`]
    /// for anything but an editor.
    pub(crate) fn idle(&mut self, editor: i32) -> Result<(), Code> {
        let Object::Editor(editor, _) = self.objects.get(editor)? else {
            return Err(Code::InvalidHandle);
        };
        if editor.in_stroke() {
            return Err(editor_fail(
                &mut self.output,
                &EditorError::StrokeInProgress,
            ));
        }
        Ok(())
    }

    /// Puts what an editor holds besides its document into the word output and returns 11:
    /// flags (bit 0 in a stroke, bit 1 something is selected, bit 2 the active layer draws with
    /// RGBA), the active layer or 0, the active frame, the indexed color, the RGBA color as
    /// [`color_word`] packs it, the history limit, the number of queued edits, and x and y
    /// (signed), width and height of the rectangle around the selection.
    pub(crate) fn editor_state(&mut self, editor: i32) -> Result<i32, Code> {
        let Object::Editor(editor, _) = self.objects.get(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let bounds = editor.selection().and_then(|s| s.bounds());
        let (x, y, width, height) = bounds.unwrap_or_default();
        let flags = u32::from(editor.in_stroke())
            | (u32::from(bounds.is_some()) << 1)
            | (u32::from(matches!(editor.color(), Color::Rgba(_))) << 2);
        let words: [u32; STATE_WORDS] = [
            flags,
            editor.layer().map_or(0, |id| id.get()),
            count(editor.frame()),
            editor.indexed_color().into(),
            color_word(editor.rgba_color()),
            count(editor.history_limit()),
            count(editor.queued_edits()),
            x.cast_unsigned(),
            y.cast_unsigned(),
            width,
            height,
        ];
        put_words(&mut self.word_output, words, words.len())
    }

    /// Passes a pointer event to an editor: `phase` 0 for down, 1 for move and 2 for up.
    /// `modifiers` has bit 0 for constrain and bit 1 for from the center.
    pub(crate) fn editor_pointer(
        &mut self,
        editor: i32,
        phase: u32,
        point: (i32, i32),
        modifiers: u32,
    ) -> Result<i32, Code> {
        if modifiers > 3 {
            return Err(Code::InvalidArgument);
        }
        let modifiers = Modifiers::new()
            .with_constrain(modifiers & 1 != 0)
            .with_from_center(modifiers & 2 != 0);
        let ed = self.editor(editor)?;
        let result = match phase {
            0 => ed.pointer_down(point, modifiers),
            1 => ed.pointer_move(point, modifiers),
            2 => ed.pointer_up(point, modifiers),
            _ => return Err(Code::InvalidArgument),
        };
        self.report(editor, result, Extra::default())
    }

    /// Runs a command without arguments: 0 cancels the stroke, 1 selects all, 2 deselects, 3
    /// inverts the selection and 4 clears the selected pixels.
    pub(crate) fn editor_command(&mut self, editor: i32, command: u32) -> Result<i32, Code> {
        let ed = self.editor(editor)?;
        let result = match command {
            0 => ed.cancel(),
            1 => ed.select_all(),
            2 => ed.deselect(),
            3 => ed.invert_selection(),
            4 => ed.clear(),
            _ => return Err(Code::InvalidArgument),
        };
        self.report(editor, result, Extra::default())
    }

    /// Undoes a step of an editor, or redoes one if `forward`.
    pub(crate) fn editor_step(&mut self, editor: i32, forward: bool) -> Result<i32, Code> {
        let ed = self.editor(editor)?;
        let result = if forward { ed.redo() } else { ed.undo() };
        self.report(editor, result, Extra::default())
    }

    /// Sets the tool from the words [`tool_from`] reads.
    pub(crate) fn editor_set_tool(
        &mut self,
        editor: i32,
        kind: u32,
        options: [u32; 3],
    ) -> Result<i32, Code> {
        let tool = tool_from(kind, options)?;
        let result = self.editor(editor)?.set_tool(tool);
        self.report(editor, result, Extra::default())
    }

    /// Puts the tool into the word output, its kind and three options as [`tool_from`] reads
    /// them, and returns 4.
    pub(crate) fn editor_tool(&mut self, editor: i32) -> Result<i32, Code> {
        let Object::Editor(editor, _) = self.objects.get(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let words = tool_words(editor.tool())?;
        put_words(&mut self.word_output, words, words.len())
    }

    /// Sets the indexed color to `value` if `kind` is 0, and the RGBA color to the color
    /// packed as [`color_word`] does if it is 1.
    pub(crate) fn editor_set_color(
        &mut self,
        editor: i32,
        kind: u32,
        value: u32,
    ) -> Result<i32, Code> {
        let color = match kind {
            0 => Color::Index(u8::try_from(value).map_err(|_| Code::InvalidArgument)?),
            1 => {
                let [r, g, b, a] = value.to_le_bytes();
                Color::Rgba(Rgba8::new(r, g, b, a))
            }
            _ => return Err(Code::InvalidArgument),
        };
        let result = self.editor(editor)?.set_color(color);
        self.report(editor, result, Extra::default())
    }

    pub(crate) fn editor_set_layer(&mut self, editor: i32, layer: u32) -> Result<i32, Code> {
        let layer = octobit_core::LayerId::new(layer);
        let result = self.editor(editor)?.set_layer(layer);
        self.report(editor, result, Extra::default())
    }

    pub(crate) fn editor_set_frame(&mut self, editor: i32, frame: u32) -> Result<i32, Code> {
        let result = self.editor(editor)?.set_frame(frame as usize);
        self.report(editor, result, Extra::default())
    }

    pub(crate) fn editor_set_history_limit(
        &mut self,
        editor: i32,
        limit: u32,
    ) -> Result<i32, Code> {
        let result = self.editor(editor)?.set_history_limit(limit as usize);
        self.report(editor, result, Extra::default())
    }

    /// Adds a layer and makes it active. The arguments are those of
    /// [`State::document_add_layer`], and the event record holds the id.
    pub(crate) fn editor_add_layer(
        &mut self,
        editor: i32,
        kind: u32,
        [place, at]: [u32; 2],
        name_len: u32,
    ) -> Result<i32, Code> {
        let place = place_from(place, at)?;
        let format = layer_format(kind)?;
        // The name must stay in reach while the editor is borrowed.
        let input = std::mem::take(&mut self.input);
        let added = text(&input, name_len).and_then(|name| {
            let ed = self.editor(editor)?;
            Ok(match format {
                Some(format) => ed.add_layer(name, place, format),
                None => ed.add_group(name, place),
            })
        });
        self.input = input;
        let (layer, result) = match added? {
            Ok((id, events)) => (id.get(), Ok(events)),
            Err(error) => (0, Err(error)),
        };
        let extra = Extra {
            layer,
            ..Extra::default()
        };
        self.report(editor, result, extra)
    }

    /// Runs an edit of the document of an editor, now or after the stroke.
    pub(crate) fn editor_edit(&mut self, editor: i32, edit: Edit) -> Result<i32, Code> {
        let result = self.editor(editor)?.edit(edit);
        self.report_edit(editor, result)
    }

    fn report_edit(
        &mut self,
        editor: i32,
        result: Result<(u64, Events), EditorError>,
    ) -> Result<i32, Code> {
        let Object::Editor(ed, _) = self.objects.get(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let queued = ed.in_stroke();
        let (edit, result) = match result {
            Ok((edit, events)) => (Some(edit), Ok(events)),
            Err(error) => (None, Err(error)),
        };
        let extra = Extra {
            edit,
            queued,
            layer: 0,
        };
        self.report(editor, result, extra)
    }

    /// Makes the info of a document that was not read from a file, and returns its handle.
    pub(crate) fn info_new(&mut self) -> Result<i32, Code> {
        self.infos.insert(OctoInfo {
            // The version that `octo_write` writes.
            version: 2,
            info: Info::default(),
        })
    }

    /// Starts to record the history log of an editor, for the info with this handle. The name of
    /// the program is the first `software_len` bytes of the byte input, and `started` the time
    /// in Unix milliseconds or 0. Returns the number of the [trouble](Troubles), or 0. Fails with
    /// [`Code::AlreadyRecording`] if an editor records for this info, which can hold one log.
    pub(crate) fn editor_start_recording(
        &mut self,
        editor: i32,
        info: i32,
        software_len: u32,
        started: u64,
    ) -> Result<i32, Code> {
        let software = text(&self.input, software_len)?;
        room(SMALL.saturating_add(software.len()))?;
        let mut session = Session::default();
        session.software = software.to_owned();
        session.start = started;
        let to = &self.infos.get(info)?.info;
        let taken =
            |object: &mut Object| matches!(object, Object::Editor(_, link) if link.info == info);
        if self.objects.values_mut().any(taken) {
            let text = "an editor records for this info already";
            return Err(with_message(
                &mut self.output,
                Code::AlreadyRecording,
                &text,
            ));
        }
        let Object::Editor(ed, link) = self.objects.get_mut(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let trouble = ed
            .start_recording(to, session)
            .map_err(|e| editor_fail(&mut self.output, &e))?;
        *link = Link {
            info,
            ..Link::default()
        };
        link.troubles.add(trouble.as_ref());
        Ok(link.troubles.take().cast_signed())
    }

    /// Puts the log into the info and stops recording. Returns the number of the
    /// [trouble](Troubles) with the log that no call has told yet, or 0. Without a recording it
    /// does nothing. Fails during a stroke, and with [`Code::OutOfMemory`] if there is no memory
    /// to save the log whole. Then the editor records on.
    pub(crate) fn editor_stop_recording(&mut self, editor: i32) -> Result<i32, Code> {
        self.end_log(editor)?;
        let Object::Editor(ed, link) = self.objects.get_mut(editor)? else {
            return Err(Code::InvalidHandle);
        };
        ed.stop_recording();
        Ok(std::mem::take(link).troubles.take().cast_signed())
    }

    /// Puts how the recording of an editor goes into the word output and returns 4: flags (bit 0
    /// something is not in the log or the info yet, bit 1 the log lost its place), the number of
    /// gaps, how often the log started over, and the handle of the info, or 0 if it was freed.
    /// Returns 0 if the editor does not record.
    pub(crate) fn editor_recording(&mut self, editor: i32) -> Result<i32, Code> {
        let Object::Editor(editor, link) = self.objects.get(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let Some(recording) = editor.recording() else {
            return Ok(0);
        };
        let flags = [(recording.behind, LOG_BEHIND), (recording.lost, LOG_LOST)];
        let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        let words = [
            all_set(&flags),
            count(recording.gaps),
            count(recording.restarts),
            link.info.cast_unsigned(),
        ];
        put_words(&mut self.word_output, words, words.len())
    }

    /// Adds time to the delay of the next step in the log.
    pub(crate) fn editor_add_delay(&mut self, editor: i32, delay: u32) -> Result<i32, Code> {
        let Object::Editor(editor, _) = self.objects.get_mut(editor)? else {
            return Err(Code::InvalidHandle);
        };
        editor.add_delay(delay.into());
        Ok(0)
    }

    /// Returns the handle of the info to write an editor with. That is `info`, unless the
    /// editor records: then it is the info of the recording, which gets the log first if
    /// `history`. Another info would get a log that is not its own, so it is an error, and so is
    /// an info of the recording that was freed. Fails during a stroke.
    pub(crate) fn info_to_write(
        &mut self,
        editor: i32,
        info: i32,
        history: bool,
    ) -> Result<i32, Code> {
        self.idle(editor)?;
        let linked = match self.objects.get(editor)? {
            Object::Editor(ed, link) if ed.recording().is_some() => link.info,
            _ => return Ok(info),
        };
        if info != 0 && info != linked {
            self.infos.get(info)?;
            return Err(Code::InvalidArgument);
        }
        if linked == 0 {
            return Err(Code::InvalidHandle);
        }
        if history {
            self.save_log(editor)?;
        }
        Ok(linked)
    }

    /// Tells the editor that records for an info that it was freed. Its handle comes again after
    /// 32767 others in the same slot, for an info that is not the one of the editor.
    pub(crate) fn unlink(&mut self, info: i32) {
        for object in self.objects.values_mut() {
            if let Object::Editor(_, link) = object
                && link.info == info
            {
                link.info = 0;
            }
        }
    }

    /// Puts the log into the info before the recording ends. What is not in the info then is
    /// gone, so this fails if more memory could bring it in. A limit of the format could stop
    /// every later try too, so it does not count.
    fn end_log(&mut self, editor: i32) -> Result<(), Code> {
        let mut trouble = self.save_log(editor)?;
        if matches!(trouble, Some(LogTrouble::Restarted)) {
            // The log started over and may be behind too, which the next save tells.
            trouble = self.save_log(editor)?;
        }
        match trouble {
            Some(LogTrouble::Behind(error)) if octo_code(&error) == Code::OutOfMemory => {
                Err(Code::OutOfMemory)
            }
            _ => Ok(()),
        }
    }

    /// Puts the log of an editor that records into its info and returns what went wrong, which
    /// also waits for the next event record. Does nothing if the info was freed, because nobody
    /// could read the log. Fails during a stroke, also without a recording.
    fn save_log(&mut self, editor: i32) -> Result<Option<LogTrouble>, Code> {
        self.idle(editor)?;
        let Object::Editor(ed, link) = self.objects.get_mut(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let Ok(info) = self.infos.get_mut(link.info) else {
            return Ok(None);
        };
        let trouble = ed
            .save_log(&mut info.info)
            .map_err(|e| editor_fail(&mut self.output, &e))?;
        // This save has what the last one left out, or says so again.
        link.troubles.0 &= !Troubles::BEHIND;
        link.troubles.add(trouble.as_ref());
        Ok(trouble)
    }

    /// Puts the outline of the selection into the word output and returns the number of words:
    /// for each loop its number of points, then x and y (signed) of each. An outline of more
    /// than `max_points` points is the one word `u32::MAX`.
    pub(crate) fn editor_outline(&mut self, editor: i32, max_points: u32) -> Result<i32, Code> {
        let Object::Editor(editor, _) = self.objects.get(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let loops = match editor.selection() {
            Some(selection) => selection.outline(max_points as usize),
            None => Ok(Vec::new()),
        };
        let loops = match loops {
            Ok(loops) => loops,
            Err(BufferError::TooManyPoints { .. }) => {
                return put_words(&mut self.word_output, [u32::MAX], 1);
            }
            Err(error) => return Err(error.into()),
        };
        // A selection starts on a canvas of at most 65535 pixels a side, so its corners fit.
        let word = |at: i64| i32::try_from(at).unwrap_or(i32::MAX).cast_unsigned();
        let len = loops.iter().map(|points| 1 + 2 * points.len()).sum();
        let words = &mut self.word_output;
        words.clear();
        reserve(words, len)?;
        for points in &loops {
            words.push(u32::try_from(points.len()).unwrap_or(u32::MAX));
            for &(x, y) in points {
                words.extend([word(x), word(y)]);
            }
        }
        super::output_len(words)
    }

    /// Puts one byte per pixel of a rectangle of the canvas into the output, 1 for selected
    /// pixels and 0 for others, and returns their number.
    pub(crate) fn editor_mask(
        &mut self,
        editor: i32,
        [x, y, width, height]: [u32; 4],
    ) -> Result<i32, Code> {
        let Object::Editor(editor, _) = self.objects.get(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let doc = editor.document();
        let inside = |at: u32, len: u32, side: u32| {
            len > 0 && at.checked_add(len).is_some_and(|end| end <= side)
        };
        if !inside(x, width, doc.width()) || !inside(y, height, doc.height()) {
            return Err(Code::OutOfBounds);
        }
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        let mask = match editor.selection() {
            Some(selection) => selection.to_mask(rect),
            None => octobit_core::Mask::empty(width, height),
        }?;
        self.output.clear();
        reserve(&mut self.output, mask.as_bytes().len())?;
        self.output.extend_from_slice(mask.as_bytes());
        super::output_len(&self.output)
    }

    /// Returns an editor for a call that can change it, after making room for what cannot fail
    /// after the change: an event record with every edit in the queue failed, and the
    /// lists the editor builds it from.
    fn editor(&mut self, editor: i32) -> Result<&mut Editor, Code> {
        let Object::Editor(editor, _) = self.objects.get_mut(editor)? else {
            return Err(Code::InvalidHandle);
        };
        let edits = editor.queued_edits().saturating_add(1);
        self.word_output.clear();
        reserve(
            &mut self.word_output,
            edits
                .saturating_mul(FAILED_WORDS)
                .saturating_add(HEADER + EVERYTHING.len() * CHANGE_WORDS),
        )?;
        // An edit of a linked cel reports two changes per frame, and the editor sorts them in
        // three lists. The queue adds an error or a few changes per edit.
        let lists = editor
            .document()
            .frame_count()
            .saturating_mul(512)
            .saturating_add(edits.saturating_mul(512));
        room(SMALL.saturating_add(lists))?;
        Ok(editor)
    }

    /// Puts the event record of a call into the word output, or the message of its error into
    /// the output.
    fn report(
        &mut self,
        editor: i32,
        result: Result<Events, EditorError>,
        extra: Extra,
    ) -> Result<i32, Code> {
        let events = result.map_err(|e| editor_fail(&mut self.output, &e))?;
        let Object::Editor(editor, link) = self.objects.get_mut(editor)? else {
            return Err(Code::InvalidHandle);
        };
        link.troubles.add(events.log_trouble.as_ref());
        put_events(
            &mut self.word_output,
            &mut self.output,
            editor,
            &events,
            &extra,
            link.troubles.take(),
        )
    }
}

/// Replaces `words` with an event record and returns its length:
///
/// | words | content |
/// |---|---|
/// | 0 | flags: 1 selection, 2 history, 4 tool, 8 layer, 16 frame, 32 color, 64 can undo, 128 can redo, 256 the edit waits for the stroke to end, 512 the call was an edit; and 1024 times the number of the [trouble](Troubles) with the log: 1 behind, 2 gap, 3 restarted |
/// | 1, 2 | the number of changes and of failed edits |
/// | 3, 4 | the id of the edit, low and high word, or 0 |
/// | 5 | the layer that was added and made active, or 0 |
/// | 6 to 9 | x, y, width and height of what to draw again in the active frame, 0 for nothing |
/// | 7 per change | as [`change_words`] |
/// | 4 per failed edit | the id of the edit, low and high word, the positive [`Code`] and the length of its message |
///
/// The messages go one after another into `output`. The call has changed the editor, so this
/// never fails after [`State::editor`] made room: changes that do not fit become
/// [`EVERYTHING`], and messages that do not fit are left out.
fn put_events(
    words: &mut Vec<u32>,
    output: &mut Vec<u8>,
    editor: &Editor,
    events: &Events,
    extra: &Extra,
    trouble: u32,
) -> Result<i32, Code> {
    let lists = events.failed.len() * FAILED_WORDS;
    words.clear();
    let whole = HEADER + events.changes.len() * CHANGE_WORDS + lists;
    let changes: &[Change] = match words.try_reserve_exact(whole) {
        Ok(()) => &events.changes,
        Err(_) => &EVERYTHING,
    };
    let redraw = events
        .redraw(editor.document(), editor.frame())
        .unwrap_or(Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
    let flags = [
        (events.selection, SELECTION),
        (events.history, HISTORY),
        (events.tool, TOOL),
        (events.layer, LAYER),
        (events.frame, FRAME),
        (events.color, COLOR),
        (editor.can_undo(), CAN_UNDO),
        (editor.can_redo(), CAN_REDO),
        (extra.queued, QUEUED),
        (extra.edit.is_some(), EDIT),
    ];
    let halves = |id: u64| [id as u32, (id >> 32) as u32];
    let [low, high] = halves(extra.edit.unwrap_or(0));
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    words.extend([
        all_set(&flags) | (trouble << TROUBLE_SHIFT),
        count(changes.len()),
        count(events.failed.len()),
        low,
        high,
        extra.layer,
        redraw.x,
        redraw.y,
        redraw.width,
        redraw.height,
    ]);
    words.extend(changes.iter().flat_map(change_words));
    output.clear();
    for (edit, error) in &events.failed {
        let [low, high] = halves(*edit);
        let code = document_code(error);
        let text = message(code, error)
            .filter(|text| output.try_reserve(text.len()).is_ok())
            .unwrap_or_default();
        output.extend_from_slice(text.as_bytes());
        words.extend([low, high, (code as i32).unsigned_abs(), count(text.len())]);
    }
    super::output_len(words)
}

/// Joins the bits of the flags that are set.
fn all_set(flags: &[(bool, u32)]) -> u32 {
    let set = flags.iter().filter(|(on, _)| *on);
    set.fold(0, |all, (_, bit)| all | bit)
}

/// The format of a new layer: 0 for indexed, 1 for RGBA and 2 for a group, which has none.
fn layer_format(kind: u32) -> Result<Option<PixelFormat>, Code> {
    match kind {
        0 => Ok(Some(PixelFormat::Indexed)),
        1 => Ok(Some(PixelFormat::Rgba)),
        2 => Ok(None),
        _ => Err(Code::InvalidArgument),
    }
}

/// A color as one word: r, g, b and a from the lowest byte.
fn color_word(color: Rgba8) -> u32 {
    u32::from_le_bytes([color.r, color.g, color.b, color.a])
}

/// Reads a tool from its kind and three options:
///
/// | kind | options |
/// |---|---|
/// | 0 pencil, 1 eraser | pixel perfect |
/// | 2 line | |
/// | 3 rectangle, 4 ellipse | filled |
/// | 5 fill | contiguous, connectivity (0 four, 1 eight) |
/// | 6 select | shape (0 rectangle, 1 ellipse, 2 lasso), mode (0 replace, 1 add, 2 subtract, 3 intersect) |
/// | 7 magic wand | contiguous, connectivity, mode |
///
/// Every option but the shape can be [`DEFAULT`], which keeps the one of the tool. A shape is
/// an outline and a selection replaces the last one by default. Options that a tool does not
/// have are 0.
fn tool_from(kind: u32, options: [u32; 3]) -> Result<AnyTool, Code> {
    fn option<T>(
        value: u32,
        read: impl FnOnce(u32) -> Result<T, Code>,
        default: T,
    ) -> Result<T, Code> {
        if value == DEFAULT {
            Ok(default)
        } else {
            read(value)
        }
    }
    let used = match kind {
        0 | 1 | 3 | 4 => 1,
        5 | 6 => 2,
        7 => 3,
        _ => 0,
    };
    if options.iter().skip(used).any(|&word| word != 0) {
        return Err(Code::InvalidArgument);
    }
    let [a, b, c] = options;
    Ok(match kind {
        0 => {
            let mut tool = Pencil::new();
            tool.pixel_perfect = option(a, flag, tool.pixel_perfect)?;
            tool.into()
        }
        1 => {
            let mut tool = Eraser::new();
            tool.pixel_perfect = option(a, flag, tool.pixel_perfect)?;
            tool.into()
        }
        2 => ShapeTool::new(ShapeKind::Line, Style::Outline).into(),
        3 | 4 => {
            let shape = if kind == 3 {
                ShapeKind::Rectangle
            } else {
                ShapeKind::Ellipse
            };
            let style = if option(a, flag, false)? {
                Style::Fill
            } else {
                Style::Outline
            };
            ShapeTool::new(shape, style).into()
        }
        5 => {
            let mut tool = FloodFill::new();
            tool.contiguous = option(a, flag, tool.contiguous)?;
            tool.connectivity = option(b, connectivity_from, tool.connectivity)?;
            tool.into()
        }
        6 => {
            let shape = match a {
                0 => SelectShape::Rectangle,
                1 => SelectShape::Ellipse,
                2 => SelectShape::Lasso,
                _ => return Err(Code::InvalidArgument),
            };
            SelectTool::new(shape, option(b, mode_from, SelectionMode::default())?).into()
        }
        7 => {
            let mut tool = MagicWand::new();
            tool.contiguous = option(a, flag, tool.contiguous)?;
            tool.connectivity = option(b, connectivity_from, tool.connectivity)?;
            tool.mode = option(c, mode_from, tool.mode)?;
            tool.into()
        }
        _ => return Err(Code::InvalidArgument),
    })
}

/// The kind and options of a tool, from which [`tool_from`] makes the same tool.
fn tool_words(tool: &AnyTool) -> Result<[u32; 4], Code> {
    let connectivity = |c: Connectivity| u32::from(c == Connectivity::Eight);
    let mode = |mode: SelectionMode| match mode {
        SelectionMode::Replace => 0,
        SelectionMode::Add => 1,
        SelectionMode::Subtract => 2,
        SelectionMode::Intersect => 3,
    };
    Ok(match tool {
        AnyTool::Pencil(tool) => [0, tool.pixel_perfect.into(), 0, 0],
        AnyTool::Eraser(tool) => [1, tool.pixel_perfect.into(), 0, 0],
        AnyTool::Shape(tool) => {
            let filled = u32::from(tool.style == Style::Fill);
            match tool.kind {
                ShapeKind::Line => [2, 0, 0, 0],
                ShapeKind::Rectangle => [3, filled, 0, 0],
                ShapeKind::Ellipse => [4, filled, 0, 0],
                _ => return Err(Code::InvalidArgument),
            }
        }
        AnyTool::FloodFill(tool) => [
            5,
            tool.contiguous.into(),
            connectivity(tool.connectivity),
            0,
        ],
        AnyTool::Select(tool) => {
            let shape = match tool.shape {
                SelectShape::Rectangle => 0,
                SelectShape::Ellipse => 1,
                SelectShape::Lasso => 2,
                _ => return Err(Code::InvalidArgument),
            };
            [6, shape, mode(tool.mode), 0]
        }
        AnyTool::MagicWand(tool) => [
            7,
            tool.contiguous.into(),
            connectivity(tool.connectivity),
            mode(tool.mode),
        ],
        // No call of the bindings sets a tool that a later version adds.
        _ => return Err(Code::InvalidArgument),
    })
}

fn connectivity_from(word: u32) -> Result<Connectivity, Code> {
    Ok(if flag(word)? {
        Connectivity::Eight
    } else {
        Connectivity::Four
    })
}

fn mode_from(word: u32) -> Result<SelectionMode, Code> {
    match word {
        0 => Ok(SelectionMode::Replace),
        1 => Ok(SelectionMode::Add),
        2 => Ok(SelectionMode::Subtract),
        3 => Ok(SelectionMode::Intersect),
        _ => Err(Code::InvalidArgument),
    }
}

/// Returns the code of an editor error and, for the codes from -9 down, puts its message into
/// `output`.
fn editor_fail(output: &mut Vec<u8>, error: &EditorError) -> Code {
    with_message(output, editor_code(error), error)
}

fn editor_code(error: &EditorError) -> Code {
    match error {
        EditorError::Document(error) | EditorError::Tool(ToolError::Document(error)) => {
            document_code(error)
        }
        EditorError::Buffer(error) | EditorError::Tool(ToolError::Buffer(error)) => {
            error.clone().into()
        }
        EditorError::Tool(ToolError::ColorMismatch { .. }) => Code::FormatMismatch,
        EditorError::Tool(ToolError::Interrupted) => Code::Interrupted,
        EditorError::StrokeInProgress | EditorError::Tool(ToolError::InProgress) => {
            Code::StrokeInProgress
        }
        EditorError::NoLayer => Code::NoLayer,
        EditorError::AlreadyRecording => Code::AlreadyRecording,
        EditorError::Log(error) => octo_code(error),
        _ => Code::InvalidArgument,
    }
}

#[cfg(test)]
mod tests {
    use octobit_core::octo::history::{Entry, Event, Log};
    use octobit_core::octo::{self, Limit, OctoError, ReadOptions};
    use octobit_core::{Document, DocumentError, LayerId, Palette, Place};
    use proptest::prelude::*;

    use super::*;

    const W: u32 = 12;
    const H: u32 = 9;

    /// Cases per property. Tests on `wasm32` run slower, and the native run covers the same
    /// code.
    const CASES: u32 = if cfg!(target_arch = "wasm32") {
        32
    } else {
        512
    };

    fn set_input(state: &mut State, bytes: &[u8]) {
        state.input(bytes.len() as u32).unwrap();
        state.input.copy_from_slice(bytes);
    }

    /// An indexed document of three colors with an indexed and an RGBA layer, ids 2 and 3.
    fn document() -> Document {
        let colors = [[0, 0, 0, 0], [255, 0, 0, 255], [0, 0, 255, 255]];
        let colors = colors.map(|[r, g, b, a]| Rgba8::new(r, g, b, a));
        let palette = Palette::new(colors.to_vec()).unwrap();
        let mut doc = Document::with_palette(W, H, palette, Some(0)).unwrap();
        doc.add_layer("a", Place::Top, PixelFormat::Indexed)
            .unwrap();
        doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
        doc
    }

    fn state_with(doc: Document) -> (State, i32) {
        let mut state = State::new();
        let handle = state.objects.insert(Object::Document(doc)).unwrap();
        let editor = state.editor_new(handle).unwrap();
        (state, editor)
    }

    /// The event record in the word output, with the messages from the output.
    #[derive(Debug, Clone, PartialEq)]
    struct Record {
        flags: u32,
        edit: u64,
        layer: u32,
        redraw: Option<Rect>,
        changes: Vec<[u32; CHANGE_WORDS]>,
        failed: Vec<(u64, u32, String)>,
    }

    fn record(state: &State) -> Record {
        let words = &state.word_output;
        let wide = |low: u32, high: u32| u64::from(high) << 32 | u64::from(low);
        let [changes, failed] = [1, 2].map(|i| words[i] as usize);
        let (head, rest) = words.split_at(HEADER);
        let (change, fail) = rest.split_at(changes * CHANGE_WORDS);
        assert_eq!(fail.len(), failed * FAILED_WORDS);
        let mut messages = state.output.as_slice();
        Record {
            flags: head[0],
            edit: wide(head[3], head[4]),
            layer: head[5],
            redraw: (head[8] > 0).then(|| Rect {
                x: head[6],
                y: head[7],
                width: head[8],
                height: head[9],
            }),
            changes: change.as_chunks().0.to_vec(),
            failed: fail
                .chunks(FAILED_WORDS)
                .map(|w| {
                    let (text, rest) = messages.split_at(w[3] as usize);
                    messages = rest;
                    let text = String::from_utf8(text.to_vec()).unwrap();
                    (wide(w[0], w[1]), w[2], text)
                })
                .collect(),
        }
    }

    /// A call of the bindings.
    #[derive(Debug, Clone)]
    enum Call {
        Pointer(u32, (i32, i32), u32),
        Command(u32),
        Undo(bool),
        Tool(u32, [u32; 3]),
        Color(u32, u32),
        Layer(u32),
        Frame(u32),
        Limit(u32),
        /// Kind and place.
        AddLayer(u32, [u32; 2]),
        RemoveLayer(u32),
        Rename(u32),
        MoveLayer(u32, [u32; 2]),
        Visible(u32, bool),
        Locked(u32, bool),
        Opacity(u32, u8),
        AddFrame(u32),
        RemoveFrame(u32),
        MoveFrame(u32, u32),
        Write(u32, u32, [u32; 4], u8, bool),
        Palette(u8),
        Resize(u32, u32, i32, i32),
    }

    fn call() -> impl Strategy<Value = Call> {
        let point = || (-3..W as i32 + 3, -3..H as i32 + 3);
        let layer = || 2..8u32;
        let place = || prop_oneof![Just([0, 0]), (1..4u32, 2..8u32).prop_map(|(p, at)| [p, at])];
        // Every list index a tool can take and one more, or the default.
        let word = || prop_oneof![0..5u32, Just(DEFAULT)];
        let tool = (0..8u32, [word(), word(), word()]).prop_map(|(kind, mut options)| {
            let used = [1, 1, 0, 1, 1, 2, 2, 3][kind as usize];
            options[used..].fill(0);
            Call::Tool(kind, options)
        });
        let events = prop_oneof![
            2 => (point(), 0..4u32).prop_map(|(p, m)| Call::Pointer(0, p, m)),
            3 => (point(), 0..4u32).prop_map(|(p, m)| Call::Pointer(1, p, m)),
            2 => (point(), 0..4u32).prop_map(|(p, m)| Call::Pointer(2, p, m)),
            2 => (0..5u32).prop_map(Call::Command),
            2 => any::<bool>().prop_map(Call::Undo),
            3 => tool,
            1 => (0..5u32).prop_map(|index| Call::Color(0, index)),
            1 => any::<u32>().prop_map(|rgba| Call::Color(1, rgba)),
            1 => layer().prop_map(Call::Layer),
            1 => (0..4u32).prop_map(Call::Frame),
            1 => (0..6u32).prop_map(Call::Limit),
        ];
        let edits = prop_oneof![
            2 => (0..3u32, place()).prop_map(|(k, p)| Call::AddLayer(k, p)),
            1 => layer().prop_map(Call::RemoveLayer),
            1 => layer().prop_map(Call::Rename),
            1 => (layer(), place()).prop_map(|(l, p)| Call::MoveLayer(l, p)),
            1 => (layer(), any::<bool>()).prop_map(|(l, on)| Call::Visible(l, on)),
            1 => (layer(), any::<bool>()).prop_map(|(l, on)| Call::Locked(l, on)),
            1 => (layer(), any::<u8>()).prop_map(|(l, o)| Call::Opacity(l, o)),
            1 => (0..4u32).prop_map(Call::AddFrame),
            1 => (0..4u32).prop_map(Call::RemoveFrame),
            1 => (0..4u32, 0..4u32).prop_map(|(a, b)| Call::MoveFrame(a, b)),
            3 => (layer(), 0..3u32, (0..W, 0..H, 1..4u32, 1..3u32), 0..5u8, any::<bool>())
                .prop_map(|(l, f, (x, y, w, h), c, rgba)| Call::Write(l, f, [x, y, w, h], c, rgba)),
            1 => (1..5u8).prop_map(Call::Palette),
            1 => (3..=W, 3..=H, -3..4i32, -3..4i32).prop_map(|(w, h, x, y)| Call::Resize(w, h, x, y)),
        ];
        prop_oneof![2 => events, 1 => edits]
    }

    /// Makes a call on the state.
    fn send(state: &mut State, ed: i32, call: &Call) -> Result<i32, Code> {
        match *call {
            Call::Pointer(phase, point, modifiers) => {
                state.editor_pointer(ed, phase, point, modifiers)
            }
            Call::Command(command) => state.editor_command(ed, command),
            Call::Undo(true) => state.document_undo(ed),
            Call::Undo(false) => state.document_redo(ed),
            Call::Tool(kind, options) => state.editor_set_tool(ed, kind, options),
            Call::Color(kind, value) => state.editor_set_color(ed, kind, value),
            Call::Layer(id) => state.editor_set_layer(ed, id),
            Call::Frame(frame) => state.editor_set_frame(ed, frame),
            Call::Limit(limit) => state.editor_set_history_limit(ed, limit),
            Call::AddLayer(kind, place) => {
                set_input(state, b"new");
                state.editor_add_layer(ed, kind, place, 3)
            }
            Call::RemoveLayer(id) => state.document_remove_layer(ed, id),
            Call::Rename(id) => {
                set_input(state, "nazwa ł".as_bytes());
                state.document_rename_layer(ed, id, 8)
            }
            Call::MoveLayer(id, place) => state.document_move_layer(ed, id, place),
            Call::Visible(id, on) => state.document_set_visible(ed, id, on.into()),
            Call::Locked(id, on) => state.document_set_locked(ed, id, on.into()),
            Call::Opacity(id, opacity) => state.document_set_opacity(ed, id, opacity.into()),
            Call::AddFrame(at) => state.document_add_frame(ed, at),
            Call::RemoveFrame(at) => state.document_remove_frame(ed, at),
            Call::MoveFrame(from, to) => state.document_move_frame(ed, from, to),
            Call::Write(id, frame, rect, color, rgba) => {
                set_input(state, &pixels(rect, color, rgba));
                let format = if rgba {
                    PixelFormat::Rgba
                } else {
                    PixelFormat::Indexed
                };
                state.document_write(ed, [id, frame], rect, format)
            }
            Call::Palette(colors) => {
                set_input(state, &vec![200; usize::from(colors) * 4]);
                state.document_set_palette(ed, colors.into())
            }
            Call::Resize(width, height, x, y) => {
                state.document_resize_canvas(ed, [width, height], [x, y])
            }
        }
    }

    fn pixels([_, _, width, height]: [u32; 4], color: u8, rgba: bool) -> Vec<u8> {
        let count = (width * height) as usize * if rgba { 4 } else { 1 };
        vec![color; count]
    }

    /// What the same call on an [`Editor`] returns: its events, the id if it was an edit and the
    /// layer if it added one at once.
    type Done = (Events, Option<u64>, u32);

    /// Makes a call on an editor.
    fn mirror(ed: &mut Editor, call: &Call) -> Result<Done, EditorError> {
        let plain = |events| (events, None, 0);
        let edit = |ed: &mut Editor, f: Edit| ed.edit(f).map(|(id, e)| (e, Some(id), 0));
        let place = |[place, at]: [u32; 2]| match place {
            0 => Place::Top,
            1 => Place::Above(LayerId::new(at)),
            2 => Place::Below(LayerId::new(at)),
            _ => Place::Inside(LayerId::new(at)),
        };
        let id = LayerId::new;
        match *call {
            Call::Pointer(phase, point, bits) => {
                let modifiers = Modifiers::new()
                    .with_constrain(bits & 1 != 0)
                    .with_from_center(bits & 2 != 0);
                match phase {
                    0 => ed.pointer_down(point, modifiers),
                    1 => ed.pointer_move(point, modifiers),
                    _ => ed.pointer_up(point, modifiers),
                }
                .map(plain)
            }
            Call::Command(0) => ed.cancel().map(plain),
            Call::Command(1) => ed.select_all().map(plain),
            Call::Command(2) => ed.deselect().map(plain),
            Call::Command(3) => ed.invert_selection().map(plain),
            Call::Command(_) => ed.clear().map(plain),
            Call::Undo(true) => ed.undo().map(plain),
            Call::Undo(false) => ed.redo().map(plain),
            Call::Tool(kind, options) => ed.set_tool(tool(kind, options)).map(plain),
            Call::Color(0, index) => ed.set_color(Color::Index(index as u8)).map(plain),
            Call::Color(_, rgba) => {
                let [r, g, b, a] = rgba.to_le_bytes();
                ed.set_color(Color::Rgba(Rgba8::new(r, g, b, a))).map(plain)
            }
            Call::Layer(layer) => ed.set_layer(id(layer)).map(plain),
            Call::Frame(frame) => ed.set_frame(frame as usize).map(plain),
            Call::Limit(limit) => ed.set_history_limit(limit as usize).map(plain),
            Call::AddLayer(kind, at) => match kind {
                0 => ed.add_layer("new", place(at), PixelFormat::Indexed),
                1 => ed.add_layer("new", place(at), PixelFormat::Rgba),
                _ => ed.add_group("new", place(at)),
            }
            .map(|(layer, events)| (events, None, layer.get())),
            Call::RemoveLayer(layer) => edit(ed, Box::new(move |d| d.remove_layer(id(layer)))),
            Call::Rename(layer) => {
                edit(ed, Box::new(move |d| d.rename_layer(id(layer), "nazwa ł")))
            }
            Call::MoveLayer(layer, at) => {
                edit(ed, Box::new(move |d| d.move_layer(id(layer), place(at))))
            }
            Call::Visible(layer, on) => edit(ed, Box::new(move |d| d.set_visible(id(layer), on))),
            Call::Locked(layer, on) => edit(ed, Box::new(move |d| d.set_locked(id(layer), on))),
            Call::Opacity(layer, o) => edit(ed, Box::new(move |d| d.set_opacity(id(layer), o))),
            Call::AddFrame(at) => edit(ed, Box::new(move |d| d.add_frame(at as usize))),
            Call::RemoveFrame(at) => edit(ed, Box::new(move |d| d.remove_frame(at as usize))),
            Call::MoveFrame(from, to) => edit(
                ed,
                Box::new(move |d| d.move_frame(from as usize, to as usize)),
            ),
            Call::Write(layer, frame, rect, color, rgba) => {
                let bytes = pixels(rect, color, rgba);
                let [x, y, width, height] = rect;
                let rect = Rect {
                    x,
                    y,
                    width,
                    height,
                };
                let frame = frame as usize;
                edit(
                    ed,
                    Box::new(move |d| {
                        if rgba {
                            d.write_rgba(id(layer), frame, rect, &bytes, None)
                        } else {
                            d.write_indexed(id(layer), frame, rect, &bytes, None)
                        }
                    }),
                )
            }
            Call::Palette(colors) => {
                let color = Rgba8::new(200, 200, 200, 200);
                let palette = Palette::new(vec![color; colors.into()]).unwrap();
                edit(ed, Box::new(move |d| d.set_palette(palette)))
            }
            Call::Resize(width, height, x, y) => {
                edit(ed, Box::new(move |d| d.resize_canvas(width, height, x, y)))
            }
        }
    }

    /// The tool of kind `kind` whose options are the entries of its lists.
    fn tool(kind: u32, [a, b, c]: [u32; 3]) -> AnyTool {
        let modes = [
            SelectionMode::Replace,
            SelectionMode::Add,
            SelectionMode::Subtract,
            SelectionMode::Intersect,
        ];
        let mode = |word: u32| modes[if word == DEFAULT { 0 } else { word as usize }];
        let flag = |word: u32, default| if word == DEFAULT { default } else { word == 1 };
        let eight = |word: u32| {
            if word == 1 {
                Connectivity::Eight
            } else {
                Connectivity::Four
            }
        };
        let style = if a == 1 { Style::Fill } else { Style::Outline };
        match kind {
            0 => {
                let mut tool = Pencil::new();
                tool.pixel_perfect = flag(a, false);
                tool.into()
            }
            1 => {
                let mut tool = Eraser::new();
                tool.pixel_perfect = flag(a, false);
                tool.into()
            }
            2 => ShapeTool::new(ShapeKind::Line, Style::Outline).into(),
            3 => ShapeTool::new(ShapeKind::Rectangle, style).into(),
            4 => ShapeTool::new(ShapeKind::Ellipse, style).into(),
            5 => {
                let mut tool = FloodFill::new();
                tool.contiguous = flag(a, true);
                tool.connectivity = eight(b);
                tool.into()
            }
            6 => {
                let shapes = [
                    SelectShape::Rectangle,
                    SelectShape::Ellipse,
                    SelectShape::Lasso,
                ];
                SelectTool::new(shapes[a as usize], mode(b)).into()
            }
            _ => {
                let mut tool = MagicWand::new();
                tool.contiguous = flag(a, true);
                tool.connectivity = eight(b);
                tool.mode = mode(c);
                tool.into()
            }
        }
    }

    /// Whether every option is one the tool has.
    fn valid_tool(kind: u32, options: [u32; 3]) -> bool {
        let most: [u32; 3] = [
            [2, 1, 1],
            [2, 1, 1],
            [1, 1, 1],
            [2, 1, 1],
            [2, 1, 1],
            [2, 2, 1],
            [3, 4, 1],
            [2, 2, 4],
        ][kind as usize];
        let shape_is_missing = kind == 6 && options[0] == DEFAULT;
        !shape_is_missing
            && std::iter::zip(options, most).all(|(word, most)| word == DEFAULT || word < most)
    }

    fn whole(doc: &Document) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: doc.width(),
            height: doc.height(),
        }
    }

    /// A picture as a screen keeps it, redrawn only where the events say.
    struct Screen {
        width: u32,
        pixels: Vec<u8>,
    }

    impl Screen {
        fn draw(&mut self, doc: &Document, frame: usize, rect: Rect) {
            if rect == whole(doc) {
                self.width = rect.width;
                self.pixels = vec![0; (rect.width * rect.height * 4) as usize];
            }
            let part = doc.composite(frame, rect).unwrap();
            let row = rect.width as usize * 4;
            for (i, line) in part.as_bytes().chunks(row).enumerate() {
                let at = ((rect.y as usize + i) * self.width as usize + rect.x as usize) * 4;
                self.pixels[at..at + row].copy_from_slice(line);
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(CASES))]

        /// Calls through the bindings do and report the same as on an [`Editor`], and a screen
        /// that draws only `redraw` again shows the picture.
        #[test]
        fn calls_do_what_the_editor_does(calls in prop::collection::vec(call(), 1..60)) {
            let mut expected = Editor::new(document());
            let (mut state, ed) = state_with(document());
            let mut screen = Screen { width: 0, pixels: Vec::new() };
            screen.draw(expected.document(), 0, whole(expected.document()));
            for call in &calls {
                let result = send(&mut state, ed, call);
                if let &Call::Tool(kind, options) = call
                    && !valid_tool(kind, options)
                {
                    prop_assert_eq!(result, Err(Code::InvalidArgument));
                    continue;
                }
                match mirror(&mut expected, call) {
                    Err(error) => {
                        let code = editor_code(&error);
                        prop_assert_eq!(result, Err(code), "{:?}", call);
                        if (code as i32) <= Code::UnknownLayer as i32 {
                            prop_assert_eq!(&state.output, &error.to_string().into_bytes());
                        }
                    }
                    Ok((events, edit, layer)) => {
                        prop_assert_eq!(result, Ok(state.word_output.len() as i32), "{:?}", call);
                        let got = record(&state);
                        let redraw = events.redraw(expected.document(), expected.frame());
                        prop_assert_eq!(got.redraw, redraw);
                        let all: Vec<_> = events.changes.iter().map(change_words).collect();
                        prop_assert_eq!(&got.changes, &all);
                        prop_assert_eq!(got.layer, layer);
                        prop_assert_eq!(got.edit, edit.unwrap_or(0));
                        let queued = edit.is_some() && expected.in_stroke();
                        let flags = [
                            events.selection,
                            events.history,
                            events.tool,
                            events.layer,
                            events.frame,
                            events.color,
                            expected.can_undo(),
                            expected.can_redo(),
                            queued,
                            edit.is_some(),
                        ];
                        let flags = flags.iter().rev().fold(0, |all, &on| all << 1 | u32::from(on));
                        prop_assert_eq!(got.flags, flags);
                        let failed: Vec<_> = events
                            .failed
                            .iter()
                            .map(|(id, e)| {
                                let code = document_code(e);
                                let text = message(code, e).unwrap_or_default();
                                (*id, (code as i32).unsigned_abs(), text)
                            })
                            .collect();
                        prop_assert_eq!(&got.failed, &failed);
                        if let Some(rect) = redraw {
                            screen.draw(expected.document(), expected.frame(), rect);
                        }
                    }
                }
                let Ok(Object::Editor(got, _)) = state.objects.get(ed) else {
                    return Err(TestCaseError::fail("no editor"));
                };
                prop_assert!(got.document() == expected.document());
                prop_assert_eq!(got.selection(), expected.selection());
                prop_assert_eq!(got.layer(), expected.layer());
                prop_assert_eq!(got.frame(), expected.frame());
                prop_assert_eq!(got.color(), expected.color());
                prop_assert_eq!(got.indexed_color(), expected.indexed_color());
                prop_assert_eq!(got.rgba_color(), expected.rgba_color());
                prop_assert_eq!(got.in_stroke(), expected.in_stroke());
                prop_assert_eq!(got.queued_edits(), expected.queued_edits());
                prop_assert_eq!(got.history_limit(), expected.history_limit());
                prop_assert_eq!(tool_words(got.tool()), tool_words(expected.tool()));
                let doc = expected.document();
                let picture = doc.composite(expected.frame(), whole(doc)).unwrap();
                prop_assert_eq!(&screen.pixels, picture.as_bytes());
            }
        }
    }

    #[test]
    fn tools_come_back_as_they_were_set() {
        let (mut state, ed) = state_with(document());
        for kind in 0..8 {
            for a in 0..3 {
                for b in 0..4 {
                    for c in 0..4 {
                        let used = [1, 1, 0, 1, 1, 2, 2, 3][kind as usize];
                        let mut options = [a, b, c];
                        options[used..].fill(0);
                        let valid = valid_tool(kind, options);
                        let set = state.editor_set_tool(ed, kind, options);
                        assert_eq!(set.is_ok(), valid, "{kind} {options:?}");
                        if valid {
                            assert_eq!(state.editor_tool(ed), Ok(4));
                            assert_eq!(
                                state.word_output,
                                [kind, options[0], options[1], options[2]]
                            );
                        }
                    }
                }
            }
        }
        let bad = Err(Code::InvalidArgument);
        assert_eq!(state.editor_set_tool(ed, 8, [0; 3]), bad);
        // Options the tool does not have.
        assert_eq!(state.editor_set_tool(ed, 2, [1, 0, 0]), bad);
        assert_eq!(state.editor_set_tool(ed, 0, [0, 0, DEFAULT]), bad);
    }

    #[test]
    fn arguments_out_of_range_are_errors() {
        let (mut state, ed) = state_with(document());
        let bad = Err(Code::InvalidArgument);
        assert_eq!(state.editor_pointer(ed, 3, (0, 0), 0), bad);
        assert_eq!(state.editor_pointer(ed, 0, (0, 0), 4), bad);
        assert_eq!(state.editor_command(ed, 5), bad);
        assert_eq!(state.editor_set_color(ed, 0, 256), bad);
        assert_eq!(state.editor_set_color(ed, 2, 0), bad);
        assert_eq!(
            state.editor_set_color(ed, 0, 3),
            Err(Code::IndexOutOfPalette)
        );
        assert_eq!(state.editor_set_layer(ed, 0), Err(Code::UnknownLayer));
        assert_eq!(
            state.editor_set_frame(ed, u32::MAX),
            Err(Code::FrameOutOfRange)
        );
        set_input(&mut state, b"ab");
        assert_eq!(state.editor_add_layer(ed, 3, [0, 0], 2), bad);
        assert_eq!(state.editor_add_layer(ed, 0, [4, 0], 2), bad);
        assert_eq!(state.editor_add_layer(ed, 0, [0, 0], 3), bad);
        assert_eq!(
            state.document_write(ed, [2, 0], [0, 0, 3, 1], PixelFormat::Indexed),
            bad
        );
        let outside = Err(Code::OutOfBounds);
        for rect in [
            [0, 0, 0, 1],
            [0, 0, W + 1, 1],
            [W, 0, 1, 1],
            [1, 0, u32::MAX, 1],
        ] {
            assert_eq!(state.editor_mask(ed, rect), outside, "{rect:?}");
        }
        assert_eq!(state.editor_mask(ed, [0, 0, W, H]), Ok((W * H) as i32));
        assert!(state.output.iter().all(|&b| b == 0));
        assert_eq!(state.editor_outline(ed, 0), Ok(0));
    }

    #[test]
    fn handles_are_for_one_kind_of_object() {
        let mut state = State::new();
        let doc = state.objects.insert(Object::Document(document())).unwrap();
        let gone = Err(Code::InvalidHandle);
        assert_eq!(state.editor_state(doc), gone);
        assert_eq!(state.editor_command(doc, 1), gone);
        assert_eq!(state.editor_into_document(doc), gone);
        let rect = [0, 0, 2, 2];
        state.document_composite(doc, 0, rect).unwrap();
        let ed = state.editor_new(doc).unwrap();
        // The document moved, and its picture went with it.
        assert!(state.picture.is_none());
        assert_eq!(state.document_undo(doc), gone);
        assert_eq!(state.editor_new(doc), gone);
        // Another editor cannot take it, and calls for documents alone refuse it.
        assert_eq!(state.editor_new(ed), gone);
        assert_eq!(state.document_begin_step(ed), gone);
        assert_eq!(state.document_end_step(ed), gone);
        set_input(&mut state, b"a");
        assert_eq!(state.document_add_layer(ed, 0, [0, 0], 1), gone);
        assert_eq!(state.editor_state(ed), Ok(11));
        let back = state.editor_into_document(ed).unwrap();
        assert_eq!(state.editor_state(ed), gone);
        assert!(state.document(back).unwrap() == &document());
        assert_eq!(state.document_free(back), Ok(0));
        assert_eq!(state.document_free(back), gone);
    }

    #[test]
    fn a_stroke_keeps_the_editor_open_and_unsaved() {
        let (mut state, ed) = state_with(document());
        state.editor_pointer(ed, 0, (1, 1), 0).unwrap();
        let busy = Err(Code::StrokeInProgress);
        for history in [0, 1] {
            assert_eq!(state.octo_write(ed, 0, history), busy);
        }
        assert_eq!(state.editor_into_document(ed), busy);
        assert!(!state.output.is_empty());
        assert_eq!(
            state.editor_command(ed, 0),
            Ok(state.word_output.len() as i32)
        );
        assert!(state.octo_write(ed, 0, 1).unwrap() > 0);
    }

    #[test]
    fn every_editor_error_has_a_code() {
        let code = |error: EditorError| editor_code(&error);
        let in_progress = Code::StrokeInProgress;
        assert_eq!(code(EditorError::StrokeInProgress), in_progress);
        assert_eq!(code(ToolError::InProgress.into()), in_progress);
        assert_eq!(code(EditorError::NoLayer), Code::NoLayer);
        assert_eq!(code(ToolError::Interrupted.into()), Code::Interrupted);
        let locked = DocumentError::Locked(LayerId::new(2));
        assert_eq!(code(locked.clone().into()), Code::Locked);
        assert_eq!(code(ToolError::Document(locked).into()), Code::Locked);
        let large = BufferError::TooLarge {
            width: 1,
            height: 1,
        };
        assert_eq!(code(large.clone().into()), Code::OutOfMemory);
        assert_eq!(code(ToolError::Buffer(large).into()), Code::OutOfMemory);
        let mismatch = ToolError::ColorMismatch {
            layer: LayerId::new(2),
            format: PixelFormat::Rgba,
        };
        assert_eq!(code(mismatch.into()), Code::FormatMismatch);
        assert_eq!(code(EditorError::AlreadyRecording), Code::AlreadyRecording);
        let limit = OctoError::Limit(Limit::Text);
        assert_eq!(code(EditorError::Log(limit)), Code::Limit);
    }

    /// Starts to record for a new info and returns its handle.
    fn start(state: &mut State, ed: i32) -> i32 {
        let info = state.info_new().unwrap();
        set_input(state, b"tests");
        assert_eq!(state.editor_start_recording(ed, info, 5, 77), Ok(0));
        info
    }

    fn session() -> Session {
        let mut session = Session::default();
        session.software = "tests".to_owned();
        session.start = 77;
        session
    }

    /// Adds an RGBA layer and returns the trouble in the event record.
    fn add_layer(state: &mut State, ed: i32) -> u32 {
        set_input(state, b"new");
        state.editor_add_layer(ed, 1, [0, 0], 3).unwrap();
        state.word_output[0] >> TROUBLE_SHIFT
    }

    /// Gives a layer a name longer than a file can hold, which the log cannot hold either.
    fn name_too_long(state: &mut State, ed: i32) -> u32 {
        const LEN: usize = (64 << 10) + 1;
        set_input(state, &[b'n'; LEN]);
        state.document_rename_layer(ed, 2, LEN as u32).unwrap();
        state.word_output[0] >> TROUBLE_SHIFT
    }

    fn name_short(state: &mut State, ed: i32) -> u32 {
        set_input(state, b"n");
        state.document_rename_layer(ed, 2, 1).unwrap();
        state.word_output[0] >> TROUBLE_SHIFT
    }

    /// Flags, gaps and restarts.
    fn status(state: &mut State, ed: i32) -> [u32; 3] {
        assert_eq!(state.editor_recording(ed), Ok(4));
        state.word_output[..3].try_into().unwrap()
    }

    fn read(bytes: &[u8]) -> (Document, Info) {
        let mut options = ReadOptions::default();
        options.allow_draft = true;
        octo::read(bytes, &options).unwrap().into_parts()
    }

    fn log(state: &State, info: i32) -> Option<&Log> {
        state.infos.get(info).unwrap().info.history.as_ref()
    }

    fn count(log: Option<&Log>, kind: fn(&Entry) -> bool) -> usize {
        let segments = log.unwrap().segments().map(Result::unwrap);
        let entries = segments.flat_map(|s| s.entries().map(Result::unwrap).collect::<Vec<_>>());
        entries.filter(kind).count()
    }

    fn steps(log: Option<&Log>) -> usize {
        count(log, |entry| matches!(entry, Entry::Step(_)))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(CASES / 4))]

        /// A session through the bindings gives the file of the same session with an
        /// [`Editor`], with saves on the way.
        #[test]
        fn a_recorded_session_gives_the_file_of_the_editor(
            calls in prop::collection::vec((call(), 0..12u32), 1..40),
        ) {
            let mut expected = Editor::new(document());
            let (mut state, ed) = state_with(document());
            let info = start(&mut state, ed);
            let mut mine = Info::default();
            expected.start_recording(&mine, session()).unwrap();
            for (call, extra) in &calls {
                let _ = send(&mut state, ed, call);
                if !matches!(call, &Call::Tool(kind, options) if !valid_tool(kind, options)) {
                    let _ = mirror(&mut expected, call);
                }
                state.editor_add_delay(ed, *extra).unwrap();
                expected.add_delay(u64::from(*extra));
                if *extra == 0 && !expected.in_stroke() {
                    state.octo_write(ed, 0, 1).unwrap();
                    expected.save_log(&mut mine).unwrap();
                    let bytes = octo::write(expected.document(), &mine).unwrap();
                    prop_assert_eq!(&state.output, &bytes);
                }
            }
            if expected.in_stroke() {
                state.editor_command(ed, 0).unwrap();
                expected.cancel().unwrap();
            }
            state.octo_write(ed, info, 1).unwrap();
            expected.save_log(&mut mine).unwrap();
            let bytes = octo::write(expected.document(), &mine).unwrap();
            prop_assert_eq!(&state.output, &bytes);
            prop_assert_eq!(status(&mut state, ed), [0; 3]);

            let (doc, info) = read(&bytes);
            let log = info.history.as_ref().unwrap();
            prop_assert!(log.verify(&doc, &info).is_ok());
        }
    }

    #[test]
    fn a_recorded_session_replays_picture_by_picture() {
        let (mut state, ed) = state_with(document());
        let info = start(&mut state, ed);
        let picture = |doc: &Document| doc.composite(0, whole(doc)).unwrap().as_bytes().to_vec();
        let mut pictures = Vec::new();
        for round in 0..3 {
            let calls = [
                Call::Color(1, 0xff00_ff00 + round),
                Call::Pointer(0, (1, 1), 0),
                Call::Pointer(1, (9, 4 + round as i32), 0),
                Call::Pointer(2, (9, 8), 0),
                Call::Write(3, 0, [round, 3, 2, 2], 90, true),
                Call::Undo(true),
                Call::Undo(true),
                Call::Undo(false),
                Call::Resize(W - round, H, 0, 0),
            ];
            for call in calls {
                send(&mut state, ed, &call).unwrap();
                if state.word_output[0] & HISTORY != 0 {
                    pictures.push(picture(state.document(ed).unwrap()));
                }
            }
            state.octo_write(ed, info, 1).unwrap();
        }
        let (doc, info) = read(&state.output);
        let log = info.history.as_ref().unwrap();
        log.verify(&doc, &info).unwrap();
        assert_eq!(count(Some(log), |e| matches!(e, Entry::Gap(_))), 0);
        let mut replay = log.replay().unwrap();
        let mut replayed = Vec::new();
        while let Some(event) = replay.advance().unwrap() {
            if matches!(
                event,
                Event::Step { .. } | Event::Undo { .. } | Event::Redo { .. }
            ) {
                replayed.push(picture(replay.document()));
            }
        }
        assert!(pictures.len() > 15);
        assert!(replayed == pictures);
    }

    #[test]
    fn a_save_takes_the_info_of_the_recording() {
        let (mut state, ed) = state_with(document());
        let other = state.info_new().unwrap();
        // Without a recording any info is right.
        assert!(state.octo_write(ed, other, 1).is_ok());
        assert_eq!(state.editor_recording(ed), Ok(0));
        let info = start(&mut state, ed);
        assert_eq!(state.editor_recording(ed), Ok(4));
        assert_eq!(state.word_output[3], info as u32);
        add_layer(&mut state, ed);

        // Another info is an error and changes nothing.
        for history in [0, 1] {
            let result = state.octo_write(ed, other, history);
            assert_eq!(result, Err(Code::InvalidArgument));
        }
        assert!(log(&state, other).is_none() && log(&state, info).is_none());

        // Without the history nothing gets the log.
        for info in [0, info] {
            state.octo_write(ed, info, 0).unwrap();
            assert!(read(&state.output).1.history.is_none());
        }
        assert!(log(&state, info).is_none());

        // The info of the recording, given or not.
        state.octo_write(ed, info, 1).unwrap();
        assert_eq!(steps(read(&state.output).1.history.as_ref()), 1);
        assert_eq!(steps(log(&state, info)), 1);
        add_layer(&mut state, ed);
        state.octo_write(ed, 0, 1).unwrap();
        assert_eq!(steps(read(&state.output).1.history.as_ref()), 2);

        // Without the history the log in the info stays as the last save left it.
        add_layer(&mut state, ed);
        state.octo_write(ed, info, 0).unwrap();
        assert!(read(&state.output).1.history.is_none());
        assert_eq!(steps(log(&state, info)), 2);
        state.octo_write(ed, info, 1).unwrap();
        assert_eq!(steps(log(&state, info)), 3);
        assert_eq!(count(log(&state, info), |e| matches!(e, Entry::Gap(_))), 0);
    }

    #[test]
    fn the_end_of_a_recording_puts_the_log_into_the_info() {
        for close in [false, true] {
            let (mut state, ed) = state_with(document());
            let info = start(&mut state, ed);
            add_layer(&mut state, ed);
            if close {
                state.editor_into_document(ed).unwrap();
            } else {
                assert_eq!(state.editor_stop_recording(ed), Ok(0));
                assert_eq!(state.editor_recording(ed), Ok(0));
                assert_eq!(state.editor_stop_recording(ed), Ok(0));
                // Nothing more is recorded, and any info is right again.
                add_layer(&mut state, ed);
                let other = state.info_new().unwrap();
                assert!(state.octo_write(ed, other, 1).is_ok());
            }
            assert_eq!(steps(log(&state, info)), 1);
        }
        let (mut state, ed) = state_with(document());
        let info = start(&mut state, ed);
        add_layer(&mut state, ed);
        state.document_free(ed).unwrap();
        assert!(log(&state, info).is_none());
    }

    #[test]
    fn an_info_that_was_freed_stops_only_a_save() {
        let (mut state, ed) = state_with(document());
        let info = start(&mut state, ed);
        state.octo_info_free(info).unwrap();
        // The next info takes its slot, and is another one.
        let next = state.info_new().unwrap();
        assert_ne!(next, info);
        assert_eq!(status(&mut state, ed), [0; 3]);
        assert_eq!(state.word_output[3], 0);
        assert_eq!(add_layer(&mut state, ed), 0);
        for history in [0, 1] {
            let gone = Err(Code::InvalidHandle);
            assert_eq!(state.octo_write(ed, 0, history), gone);
            assert_eq!(state.octo_write(ed, info, history), gone);
        }
        assert_eq!(state.editor_stop_recording(ed), Ok(0));
        assert!(state.octo_write(ed, 0, 1).is_ok());
        assert!(log(&state, next).is_none());

        let info = start(&mut state, ed);
        state.octo_info_free(info).unwrap();
        assert!(state.editor_into_document(ed).is_ok());
    }

    /// A slot gives out the same handle again after 32767 objects. An editor that outlives them
    /// does not take the new info for the one it lost.
    #[test]
    fn an_info_with_the_handle_of_a_freed_one_is_another() {
        let (mut state, ed) = state_with(document());
        let info = start(&mut state, ed);
        add_layer(&mut state, ed);
        state.octo_info_free(info).unwrap();
        let again = loop {
            let next = state.info_new().unwrap();
            if next == info {
                break next;
            }
            state.octo_info_free(next).unwrap();
        };
        for history in [0, 1] {
            let another = Err(Code::InvalidArgument);
            assert_eq!(state.octo_write(ed, again, history), another);
            assert_eq!(state.octo_write(ed, 0, history), Err(Code::InvalidHandle));
        }
        // Another editor can record for it.
        let ed2 = state.objects.insert(Object::Document(document())).unwrap();
        let ed2 = state.editor_new(ed2).unwrap();
        assert_eq!(state.editor_start_recording(ed2, again, 0, 0), Ok(0));
        assert_eq!(state.editor_stop_recording(ed), Ok(0));
        assert!(log(&state, again).is_none());
    }

    #[test]
    fn an_info_gets_the_log_of_one_editor() {
        let (mut state, a) = state_with(document());
        let b = state.objects.insert(Object::Document(document())).unwrap();
        let b = state.editor_new(b).unwrap();
        let info = start(&mut state, a);
        state.output.clear();
        let taken = Err(Code::AlreadyRecording);
        assert_eq!(state.editor_start_recording(b, info, 0, 0), taken);
        assert!(!state.output.is_empty());
        assert_eq!(state.editor_recording(b), Ok(0));
        // One that was freed is not taken, it is gone.
        let gone = Err(Code::InvalidHandle);
        assert_eq!(state.editor_start_recording(b, 0, 0, 0), gone);
        // The editor that records says the same about any info.
        let other = state.info_new().unwrap();
        assert_eq!(state.editor_start_recording(a, other, 0, 0), taken);

        // However the recording ends, the info is free again.
        state.editor_stop_recording(a).unwrap();
        assert_eq!(state.editor_start_recording(b, info, 0, 0), Ok(0));
        assert_eq!(state.editor_start_recording(a, info, 0, 0), taken);
        state.editor_into_document(b).unwrap();
        assert_eq!(state.editor_start_recording(a, info, 0, 0), Ok(0));
        state.document_free(a).unwrap();
        let c = state.objects.insert(Object::Document(document())).unwrap();
        let c = state.editor_new(c).unwrap();
        assert_eq!(state.editor_start_recording(c, info, 0, 0), Ok(0));
    }

    #[test]
    fn recording_starts_and_stops_between_strokes() {
        let (mut state, ed) = state_with(document());
        let info = state.info_new().unwrap();
        let busy = Err(Code::StrokeInProgress);
        state.editor_pointer(ed, 0, (1, 1), 0).unwrap();
        assert_eq!(state.editor_start_recording(ed, info, 0, 0), busy);
        assert_eq!(state.editor_stop_recording(ed), busy);
        state.editor_command(ed, 0).unwrap();
        assert_eq!(state.editor_recording(ed), Ok(0));

        let gone = Err(Code::InvalidHandle);
        assert_eq!(state.editor_start_recording(ed, info + 1, 0, 0), gone);
        assert_eq!(state.editor_start_recording(info + 9, info, 0, 0), gone);
        assert_eq!(state.editor_recording(ed), Ok(0));
        assert_eq!(state.editor_start_recording(ed, info, 0, 0), Ok(0));
        let again = Err(Code::AlreadyRecording);
        assert_eq!(state.editor_start_recording(ed, info, 0, 0), again);
        assert!(!state.output.is_empty());

        state.editor_pointer(ed, 0, (1, 1), 0).unwrap();
        assert_eq!(state.editor_stop_recording(ed), busy);
        for history in [0, 1] {
            assert_eq!(state.octo_write(ed, info, history), busy);
        }
        assert_eq!(state.editor_into_document(ed), busy);
        assert_eq!(status(&mut state, ed), [0; 3]);
        state.editor_command(ed, 0).unwrap();
        assert!(log(&state, info).is_none());
    }

    #[test]
    fn a_step_that_the_log_cannot_hold_is_late_and_then_a_gap() {
        let (mut state, ed) = state_with(document());
        let info = start(&mut state, ed);
        assert_eq!(name_too_long(&mut state, ed), 1);
        assert_eq!(status(&mut state, ed)[0] & LOG_BEHIND, LOG_BEHIND);
        // Each save says so in the next event record, once.
        assert_eq!(state.octo_write(ed, info, 1), Err(Code::Limit));
        assert_eq!(status(&mut state, ed)[0] & LOG_BEHIND, LOG_BEHIND);
        state.editor_command(ed, 1).unwrap();
        assert_eq!(state.word_output[0] >> TROUBLE_SHIFT, 1);
        state.editor_command(ed, 2).unwrap();
        assert_eq!(state.word_output[0] >> TROUBLE_SHIFT, 0);

        name_short(&mut state, ed);
        state.octo_write(ed, info, 1).unwrap();
        let [flags, gaps, restarts] = status(&mut state, ed);
        assert_eq!((flags, restarts), (0, 0));
        let bytes = state.output.clone();
        let (doc, file) = read(&bytes);
        file.history.as_ref().unwrap().verify(&doc, &file).unwrap();
        let in_file = count(file.history.as_ref(), |e| matches!(e, Entry::Gap(_)));
        assert_eq!((gaps, in_file), (1, 1));
        state.editor_command(ed, 1).unwrap();
        assert_eq!(state.word_output[0] >> TROUBLE_SHIFT, 2);
        assert_eq!(state.editor_stop_recording(ed), Ok(0));
    }

    #[test]
    fn a_save_that_fails_is_behind_until_one_works() {
        let (mut state, ed) = state_with(document());
        let info = start(&mut state, ed);
        add_layer(&mut state, ed);
        let name = |state: &mut State, len| {
            state.infos.get_mut(info).unwrap().info.name = "n".repeat(len);
        };
        // Every step is in the log, but the name does not fit into it.
        name(&mut state, (64 << 10) + 1);
        for history in [1, 0] {
            assert_eq!(state.octo_write(ed, 0, history), Err(Code::Limit));
            assert_eq!(status(&mut state, ed), [LOG_BEHIND, 0, 0]);
        }
        name(&mut state, 1);
        state.octo_write(ed, 0, 1).unwrap();
        assert_eq!(status(&mut state, ed), [0; 3]);
        // The save that worked took the trouble back before an event record told it.
        assert_eq!(add_layer(&mut state, ed), 0);
    }

    #[test]
    fn stopping_returns_what_no_event_told() {
        let (mut state, ed) = state_with(document());
        start(&mut state, ed);
        assert_eq!(name_too_long(&mut state, ed), 1);
        assert_eq!(state.editor_stop_recording(ed), Ok(1));

        // The gap of the save, which no event record told.
        name_short(&mut state, ed);
        let info = start(&mut state, ed);
        name_too_long(&mut state, ed);
        name_short(&mut state, ed);
        state.octo_write(ed, info, 1).unwrap();
        assert_eq!(state.editor_stop_recording(ed), Ok(2));
    }

    #[test]
    fn a_document_changed_without_a_recording_starts_with_a_gap() {
        let (mut state, ed) = state_with(document());
        let info = start(&mut state, ed);
        state.editor_stop_recording(ed).unwrap();
        assert_eq!(state.editor_start_recording(ed, info, 0, 0), Ok(0));
        state.editor_stop_recording(ed).unwrap();
        add_layer(&mut state, ed);
        assert_eq!(state.editor_start_recording(ed, info, 0, 0), Ok(2));
        assert_eq!(status(&mut state, ed), [0, 1, 0]);
    }

    #[test]
    fn the_worst_trouble_comes_first() {
        let mut all = Troubles::default();
        assert_eq!(all.take(), 0);
        for trouble in [
            LogTrouble::Behind(OctoError::OutOfMemory),
            LogTrouble::Gap,
            LogTrouble::Restarted,
        ] {
            all.add(Some(&trouble));
        }
        // A log that started over has no gap any more.
        assert_eq!([all.take(), all.take(), all.take()], [3, 1, 0]);
        all.add(Some(&LogTrouble::Gap));
        all.add(Some(&LogTrouble::Behind(OctoError::OutOfMemory)));
        all.add(None);
        assert_eq!([all.take(), all.take(), all.take()], [2, 1, 0]);
    }
}
