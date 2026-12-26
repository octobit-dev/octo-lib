//! Recording what the editor does in the history log of a `.octo` file.
//!
//! The editor records after each document step, inside the call that made it. Only here a
//! queued edit still has its own label, and only here the step is in the document's history
//! for sure: with a low limit the next step may drop it.

use std::borrow::Cow;

use octobit_core::octo::history::{Recorder, Session, Source, Status};
use octobit_core::octo::{Info, Limit, OctoError};
use octobit_core::{Change, Document, DocumentError};

use crate::{Editor, EditorError, Events};

/// What went wrong with the history log, from [`Events::log_trouble`],
/// [`Editor::start_recording`] and [`Editor::save_log`]. The drawing is not affected.
///
/// Part of the history is gone for good, and the user may want to know, after
/// [`Gap`](Self::Gap), after [`Restarted`](Self::Restarted), and after
/// [`Behind`](Self::Behind) when [`Recording::lost`] is set. Any other `Behind` can still turn
/// out well.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogTrouble {
    /// What was done last is not in the log yet, for example because memory ran out. The
    /// editor tries again before the next command that changes the document, and in
    /// [`Editor::save_log`]. A step that is undone before that is never in the log, and no
    /// gap says so.
    ///
    /// If [`Recording::lost`] is set, the missing steps are gone for good. The editor records
    /// nothing more until a [`Editor::save_log`] succeeds, which marks one gap for all of it.
    Behind(OctoError),
    /// Something is missing in the log for good, and the log says so with a gap.
    Gap,
    /// The log was full and started over at the document as it is now, without anything from
    /// before. The next [`Editor::save_log`] replaces the log in the info, so keep the last
    /// saved file first: only it has the old history. If `save_log` itself returns this, the
    /// info has the new log already, and the file on disk is the one to keep.
    Restarted,
}

/// How recording goes, from [`Editor::recording`]. The counts start at 0 with each
/// [`Editor::start_recording`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Recording {
    /// Whether something is not in the log or not in the info yet: steps that could not be
    /// recorded, or what the last [`Editor::save_log`] could not save, for example because of a
    /// name in the info that is too long. After such a save it stays true until one works. See
    /// [`LogTrouble::Behind`] for when the editor tries again.
    pub behind: bool,
    /// Whether those steps are gone for good. Nothing is recorded until an
    /// [`Editor::save_log`] succeeds, which marks a gap or, if the log is full, starts it over.
    /// Then [`behind`](Self::behind) is set too.
    pub lost: bool,
    /// How many gaps the log got. A gap that comes right after another one replaces it in the
    /// log, and both count.
    pub gaps: u64,
    /// How often the log was full and started over, without anything from before.
    pub restarts: u64,
}

/// What made a step, for the log.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Label {
    Step(Source, Cow<'static, str>),
    /// An undo or redo, which the log knows by itself. The label is only used for a redo of a
    /// step that the log missed.
    Undo,
}

impl Label {
    pub(crate) const SCRIPT: Self = Self::Step(Source::Script, Cow::Borrowed(""));

    pub(crate) fn tool(id: &'static str) -> Self {
        Self::Step(Source::Tool, Cow::Borrowed(id))
    }
}

/// The recorder of an editor, if it records.
#[derive(Debug)]
pub(crate) struct EditorLog(Option<Box<Active>>);

#[derive(Debug)]
struct Active {
    recorder: Recorder,
    /// The label of the steps that are not in the log yet, if a call failed.
    behind: Option<Label>,
    /// Whether the last save could not put the whole log into the info.
    unsaved: bool,
    /// What later [`Events`] report. It waits here, because a call that fails returns none.
    trouble: Trouble,
}

impl EditorLog {
    pub(crate) const OFF: Self = Self(None);

    pub(crate) fn is_on(&self) -> bool {
        self.0.is_some()
    }

    /// Returns the limit for the document's history while the editor keeps `limit` steps. The
    /// recorder needs the newest step, so the document keeps at least that one.
    pub(crate) fn limit(&self, limit: usize) -> usize {
        match self.0 {
            Some(_) => limit.max(1),
            None => limit,
        }
    }

    /// Ends recording and gives the document its limit again.
    pub(crate) fn stop(&mut self, doc: &mut Document, limit: usize) {
        if self.0.take().is_some() {
            doc.set_history_limit(limit);
        }
    }

    /// Tries again to record what a call before failed to, with its own label. Call it before
    /// the document changes, with the limit of the editor. An edit may have set another one,
    /// and with 0 the document would drop every step before it is recorded.
    pub(crate) fn prepare(&mut self, doc: &mut Document, limit: usize) {
        let limit = self.limit(limit);
        if let Some(active) = &mut self.0 {
            active.retry(doc);
            doc.set_history_limit(limit);
        }
    }

    /// Records the step that was just made, undone or redone.
    pub(crate) fn record(&mut self, doc: &mut Document, label: Label) {
        if let Some(active) = &mut self.0 {
            active.record(doc, label);
        }
    }

    pub(crate) fn take_trouble(&mut self) -> Option<LogTrouble> {
        self.0.as_mut()?.trouble.take()
    }
}

impl Active {
    fn retry(&mut self, doc: &mut Document) {
        if let Some(label) = self.behind.take() {
            self.record(doc, label);
        }
    }

    fn record(&mut self, doc: &mut Document, label: Label) {
        // One call of the recorder has one label for all that is missing.
        let label = match self.behind.take() {
            Some(behind) if behind == label || label == Label::Undo => behind,
            None | Some(Label::Undo) => label,
            Some(Label::Step(..)) => Label::SCRIPT,
        };
        let before = self.recorder.status();
        if before.lost {
            // Each try would look at the whole document, as a save does.
            self.behind = Some(label);
            return;
        }
        let (source, tool) = match &label {
            Label::Step(source, tool) => (*source, tool.as_ref()),
            Label::Undo => (Source::Undo, ""),
        };
        let result =
            failing::check().and_then(|()| self.recorder.record_document(doc, source, tool));
        if result.is_err() {
            self.behind = Some(label);
        }
        self.note(before, result.err());
    }

    /// Saves the log and returns what went wrong, now or in a call that failed.
    fn save(&mut self, doc: &mut Document, info: &mut Info) -> Option<LogTrouble> {
        self.retry(doc);
        let before = self.recorder.status();
        let result = failing::check().and_then(|()| self.recorder.save(doc, info));
        self.unsaved = result.is_err();
        if result.is_ok() {
            self.behind = None;
        }
        self.note(before, result.err());
        // Of two troubles the caller gets the one that matters for the file it writes next.
        // `matches!`, since `==` would compare every error there is, 600 bytes of WebAssembly.
        if matches!(self.trouble.gone, Some(LogTrouble::Gap))
            && let Some(error) = self.trouble.late.take()
        {
            return Some(LogTrouble::Behind(error));
        }
        self.trouble.take()
    }

    /// Keeps what a call of the recorder did for later events.
    fn note(&mut self, before: Status, error: Option<OctoError>) {
        let after = self.recorder.status();
        let (gap, restart) = (after.gaps > before.gaps, after.restarts > before.restarts);
        self.trouble.add(gap, restart, error);
    }
}

/// What went wrong with the log and is not reported yet.
#[derive(Debug, Default, PartialEq, Eq)]
struct Trouble {
    /// [`LogTrouble::Gap`] or [`LogTrouble::Restarted`]. It stays until it is reported.
    gone: Option<LogTrouble>,
    /// Why the last call of the recorder failed. It counts no more once a call succeeds.
    late: Option<OctoError>,
}

impl Trouble {
    /// Adds what one call of the recorder did.
    fn add(&mut self, gap: bool, restart: bool, error: Option<OctoError>) {
        if restart {
            self.gone = Some(LogTrouble::Restarted);
        } else if gap && self.gone.is_none() {
            self.gone = Some(LogTrouble::Gap);
        }
        self.late = error;
    }

    /// Returns what to report first. The rest waits for the next call.
    fn take(&mut self) -> Option<LogTrouble> {
        let late = &mut self.late;
        self.gone
            .take()
            .or_else(|| late.take().map(LogTrouble::Behind))
    }
}

impl Editor {
    /// Starts to record the history log of a `.octo` file: every step from here on, with
    /// undo and redo, so the file can replay how the drawing was made. The log goes on with
    /// the one in [`Info::history`], or starts at the document as it is now.
    ///
    /// The log holds everything that is drawn, also what is erased or undone later. Each step
    /// also has its [`Source`] and the id of its tool, `clear` for [`clear`](Self::clear).
    /// Selections are not in the log. `session` can add the name of the program, and the time
    /// if the user turned timing on. The delays of the steps are 0 unless the program calls
    /// [`add_delay`](Self::add_delay). An editor that never calls this records nothing.
    ///
    /// The editor records inside the calls that make a step, and none of them fails because
    /// of the log: [`Events::log_trouble`] tells what went wrong. The editor keeps a copy of
    /// the log in `info` and of the names the log records, such as the document name. Pass the
    /// same info to [`save_log`](Self::save_log) before writing the file.
    ///
    /// With a [history limit](Self::set_history_limit) of 0 the document keeps one step for
    /// the recorder, so [`Document::history_limit`] of [`document`](Self::document) is 1 and
    /// its [`can_undo`](Document::can_undo) can be true. Those of the editor do not change.
    ///
    /// Returns [`LogTrouble::Gap`] if the log of the info does not end at the document, for
    /// example because the file was edited without a recording. If that log is also full,
    /// returns [`LogTrouble::Restarted`]. The editor records in both cases.
    ///
    /// ```
    /// use octobit_editor::octobit_core::octo::history::{Entry, Session, Source};
    /// use octobit_editor::octobit_core::octo::Info;
    /// use octobit_editor::octobit_core::{Document, PixelFormat, Place};
    /// use octobit_editor::{Editor, Modifiers};
    ///
    /// let mut doc = Document::new(16, 16)?;
    /// doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
    /// let mut editor = Editor::new(doc);
    /// let mut info = Info::default();
    /// editor.start_recording(&info, Session::default())?;
    ///
    /// editor.pointer_down((2, 2), Modifiers::new())?;
    /// let events = editor.pointer_up((9, 5), Modifiers::new())?;
    /// assert_eq!(events.log_trouble, None);
    /// editor.undo()?;
    ///
    /// // Every save: the log first, then the file, whatever happened to the log.
    /// let trouble = editor.save_log(&mut info)?;
    /// let bytes = editor.write_octo(&info)?;
    /// assert_eq!(trouble, None);
    ///
    /// let log = info.history.as_ref().expect("saving puts the log there");
    /// log.verify(editor.document(), &info)?;
    /// let mut steps = Vec::new();
    /// for segment in log.segments() {
    ///     for entry in segment?.entries() {
    ///         match entry? {
    ///             Entry::Step(step) => steps.push((step.source, step.tool)),
    ///             Entry::Undo => steps.push((Source::Undo, String::new())),
    ///             _ => {}
    ///         }
    ///     }
    /// }
    /// let pencil = (Source::Tool, "pencil".to_owned());
    /// assert_eq!(steps, [pencil, (Source::Undo, String::new())]);
    /// # assert!(!bytes.is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke,
    /// [`EditorError::AlreadyRecording`] if the editor records already, and
    /// [`EditorError::Log`] if the end of the log is broken, the document or a name in `info`
    /// is beyond the limits of the format, a name of the session is longer than 64 KiB, or
    /// memory runs out. Then the editor does not record.
    pub fn start_recording(
        &mut self,
        info: &Info,
        session: Session,
    ) -> Result<Option<LogTrouble>, EditorError> {
        self.idle()?;
        if self.log.is_on() {
            return Err(EditorError::AlreadyRecording);
        }
        let mut recorder = Recorder::new(&self.document, info)?;
        recorder.set_session(session)?;
        // Marks the gap of a log that ends elsewhere, or the first stroke would be in it.
        recorder.record_document(&mut self.document, Source::Script, "")?;
        let status = recorder.status();
        self.log = EditorLog(Some(Box::new(Active {
            recorder,
            behind: None,
            unsaved: false,
            trouble: Trouble::default(),
        })));
        let limit = self.log.limit(self.limit);
        self.document.set_history_limit(limit);
        let mut trouble = Trouble::default();
        trouble.add(status.gaps > 0, status.restarts > 0, None);
        Ok(trouble.take())
    }

    /// Stops recording and drops the log. Call [`save_log`](Self::save_log) first to keep what
    /// it has. Without a recording it does nothing.
    ///
    /// An info that got the log keeps it, and so do the files written with it. Set
    /// [`Info::history`] to `None` to remove it.
    pub fn stop_recording(&mut self) {
        self.log.stop(&mut self.document, self.limit);
    }

    /// Returns how the recording goes, or `None` if the editor does not record.
    #[must_use]
    pub fn recording(&self) -> Option<Recording> {
        let active = self.log.0.as_ref()?;
        let status = active.recorder.status();
        Some(Recording {
            behind: active.behind.is_some() || active.unsaved || status.lost,
            lost: status.lost,
            gaps: status.gaps,
            restarts: status.restarts,
        })
    }

    /// Ends the log at the document and puts it into [`Info::history`], together with a step
    /// for the names that changed in `info`. Then write the file with
    /// [`write_octo`](Self::write_octo). Recording goes on afterwards. Without a recording it
    /// does nothing, so a program can call it before every save.
    ///
    /// Returns what went wrong with the log, also in a call before that failed and had no
    /// events to report it, or `None`. Write the file in any case. If two things went wrong,
    /// later [`Events`] have the other one.
    ///
    /// [`LogTrouble::Behind`] says that the log could not be saved whole, because memory ran
    /// out or the document or a name in `info` is beyond the limits of the format. Then the
    /// info still gets the log as far as it is written, unless memory does not suffice for
    /// that, and a file with it gets a gap. The editor keeps what is missing for the next
    /// call, unless [`Recording::lost`] is set, and [`Recording::behind`] is set until then. A
    /// step that only the save could record has [`Source::Script`].
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke, also without a recording,
    /// and no other error.
    pub fn save_log(&mut self, info: &mut Info) -> Result<Option<LogTrouble>, EditorError> {
        self.idle()?;
        let active = self.log.0.as_mut();
        Ok(active.and_then(|active| active.save(&mut self.document, info)))
    }

    /// Writes a file with the same bytes as [`octo::write`](fn@octobit_core::octo::write) with
    /// [`document`](Self::document). It takes less time after a [`save_log`](Self::save_log)
    /// that saved the log whole, because nothing has to go through all pixels to find out where
    /// the log ends. It does not save the log itself, and works without a recording too.
    ///
    /// # Errors
    ///
    /// The errors of [`octo::write`](fn@octobit_core::octo::write).
    ///
    /// ```
    /// use octobit_editor::Editor;
    /// use octobit_editor::octobit_core::octo::history::Session;
    /// use octobit_editor::octobit_core::octo::{self, Info};
    /// use octobit_editor::octobit_core::{Document, Place};
    ///
    /// let mut editor = Editor::new(Document::new(8, 8)?);
    /// let mut info = Info::default();
    /// editor.start_recording(&info, Session::default())?;
    /// editor.add_group("body", Place::Top)?;
    ///
    /// editor.save_log(&mut info)?;
    /// let bytes = editor.write_octo(&info)?;
    /// assert_eq!(bytes, octo::write(editor.document(), &info)?);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn write_octo(&self, info: &Info) -> Result<Vec<u8>, OctoError> {
        match &self.log.0 {
            Some(active) => active.recorder.write(&self.document, info),
            None => octobit_core::octo::write(&self.document, info),
        }
    }

    /// Adds time to the delay of the next step in the log. Call it only if the user turned
    /// timing on, with the milliseconds since the last call, before pointer up and every
    /// command: they record their step before they return. Without a recording it does
    /// nothing.
    pub fn add_delay(&mut self, milliseconds: u64) {
        if let Some(active) = &mut self.log.0 {
            active.recorder.add_delay(milliseconds);
        }
    }

    /// Applies an edit as [`edit`](Self::edit) does, and says in the log where it comes from,
    /// for example [`Source::Import`] for a paste. `tool` is the stable id of a tool, or empty.
    /// [`edit`](Self::edit) is the same with [`Source::Script`] and no tool. Without a
    /// recording `source` and `tool` do nothing.
    ///
    /// Use only [`Source::Tool`], [`Source::Import`], [`Source::Generated`] and
    /// [`Source::Script`], see [`Recorder::record`].
    ///
    /// # Errors
    ///
    /// The errors of [`edit`](Self::edit), and [`EditorError::Log`] for a `tool` above 64 KiB,
    /// also without a recording. Then the edit is not applied.
    ///
    /// ```
    /// use octobit_editor::Editor;
    /// use octobit_editor::octobit_core::octo::history::Source;
    /// use octobit_editor::octobit_core::{Change, Document, Place};
    ///
    /// let mut editor = Editor::new(Document::new(8, 8)?);
    /// editor.edit_from(Source::Import, "", |doc| {
    ///     doc.add_group("pasted", Place::Top)?;
    ///     Ok(vec![Change::Layers])
    /// })?;
    /// assert_eq!(editor.document().roots().len(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn edit_from(
        &mut self,
        source: Source,
        tool: impl Into<Cow<'static, str>>,
        edit: impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync + 'static,
    ) -> Result<(u64, Events), EditorError> {
        let tool = tool.into();
        // The recorder would refuse it with every step.
        if tool.len() > 64 << 10 {
            return Err(OctoError::Limit(Limit::Name).into());
        }
        self.submit(Label::Step(source, tool), edit)
    }
}

#[cfg(not(test))]
mod failing {
    use super::OctoError;

    pub(super) const fn check() -> Result<(), OctoError> {
        Ok(())
    }
}

/// Makes calls of the recorder fail, as they do without memory.
#[cfg(test)]
mod failing {
    use std::cell::Cell;

    use super::OctoError;

    thread_local! {
        static NEXT: Cell<u32> = const { Cell::new(0) };
    }

    /// Lets the next `count` calls fail.
    pub(super) fn next(count: u32) {
        NEXT.set(count);
    }

    pub(super) fn check() -> Result<(), OctoError> {
        match NEXT.get() {
            0 => Ok(()),
            left => {
                NEXT.set(left - 1);
                Err(OctoError::OutOfMemory)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use octobit_core::octo::history::Entry;
    use octobit_core::octo::{self, ReadOptions};
    use octobit_core::{PixelFormat, Place, Rect, Rgba8, Style};
    use octobit_tools::{Color, Modifiers, ShapeKind, ShapeTool};

    use super::*;

    const NONE: Modifiers = Modifiers::new();
    const BEHIND: Option<LogTrouble> = Some(LogTrouble::Behind(OctoError::OutOfMemory));

    /// An editor that records, with one layer.
    fn editor() -> (Editor, Info) {
        let mut doc = Document::new(16, 16).unwrap();
        doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
        let mut editor = Editor::new(doc);
        let info = Info::default();
        editor.start_recording(&info, Session::default()).unwrap();
        (editor, info)
    }

    /// Draws a short line with the tool, in another color each time.
    fn stroke(editor: &mut Editor, y: i32) -> Events {
        let color = Rgba8::opaque(y as u8 + 1, 0, 0);
        editor.set_color(Color::Rgba(color)).unwrap();
        editor.pointer_down((1, y), NONE).unwrap();
        editor.pointer_up((5, y), NONE).unwrap()
    }

    fn frame(doc: &mut Document) -> Result<Vec<Change>, DocumentError> {
        doc.add_frame(0)
    }

    /// The editor writes the file that `octo::write` does.
    fn same_file(editor: &Editor, info: &Info) {
        let bytes = octo::write(editor.document(), info).unwrap();
        assert_eq!(editor.write_octo(info).unwrap(), bytes);
    }

    /// Saves the log, checks it against the document and returns the tools, or the sources
    /// where no tool made the step.
    fn labels(editor: &mut Editor, info: &mut Info) -> Vec<String> {
        assert_eq!(editor.save_log(info), Ok(None));
        let log = info.history.as_ref().unwrap();
        log.verify(editor.document(), info).unwrap();
        same_file(editor, info);
        let segments = log.segments().map(Result::unwrap);
        let entries = segments.flat_map(|segment| segment.entries().collect::<Vec<_>>());
        entries
            .filter_map(|entry| match entry.unwrap() {
                Entry::Step(step) if step.tool.is_empty() => Some(format!("{:?}", step.source)),
                Entry::Step(step) => Some(step.tool),
                Entry::Undo => Some("-".to_owned()),
                Entry::Redo => Some("+".to_owned()),
                Entry::Gap(_) => Some("gap".to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_failed_record_catches_up_with_its_own_label() {
        let (mut editor, mut info) = editor();
        failing::next(1);
        let events = stroke(&mut editor, 1);
        assert_eq!(events.log_trouble, BEHIND);
        assert!(events.history && editor.can_undo());
        editor
            .set_tool(ShapeTool::new(ShapeKind::Line, Style::Outline))
            .unwrap();
        // The next command records it first.
        assert_eq!(editor.pointer_down((0, 9), NONE).unwrap().log_trouble, None);
        editor.pointer_up((5, 9), NONE).unwrap();
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "line"]);

        // Undo too, so it is an undo of that step.
        failing::next(1);
        assert_eq!(stroke(&mut editor, 2).log_trouble, BEHIND);
        assert_eq!(editor.undo().unwrap().log_trouble, None);
        failing::next(1);
        assert_eq!(editor.redo().unwrap().log_trouble, BEHIND);
        assert_eq!(editor.clear().unwrap().log_trouble, None);
        let all = ["pencil", "line", "line", "-", "+", "clear"];
        assert_eq!(labels(&mut editor, &mut info), all);
        assert_eq!(editor.recording().unwrap().gaps, 0);
    }

    #[test]
    fn a_failure_before_the_queue_is_made_good_in_the_same_call() {
        let (mut editor, mut info) = editor();
        editor.pointer_down((1, 1), NONE).unwrap();
        editor.edit_from(Source::Import, "", frame).unwrap();
        editor
            .edit_from(Source::Generated, "dither", frame)
            .unwrap();
        failing::next(1);
        let events = editor.pointer_up((4, 4), NONE).unwrap();
        assert_eq!(events.log_trouble, None);
        let expected = ["pencil", "Import", "dither"];
        assert_eq!(labels(&mut editor, &mut info), expected);
    }

    #[test]
    fn several_missing_steps_keep_a_common_label() {
        for (same, label) in [(true, "pencil"), (false, "Script")] {
            let (mut editor, mut info) = editor();
            // The stroke, another try before the next step, and that step.
            failing::next(3);
            assert_eq!(stroke(&mut editor, 1).log_trouble, BEHIND);
            let events = match same {
                true => stroke(&mut editor, 2),
                false => editor.clear().unwrap(),
            };
            assert_eq!(events.log_trouble, BEHIND);
            assert_eq!(editor.edit(frame).unwrap().1.log_trouble, None);
            assert_eq!(labels(&mut editor, &mut info), [label, label, "Script"]);
        }
    }

    /// An undo and a redo in between do not change the label of a missing step.
    #[test]
    fn a_missing_step_keeps_its_label_through_undo_and_redo() {
        let (mut editor, mut info) = editor();
        failing::next(5);
        for events in [
            stroke(&mut editor, 1),
            editor.undo().unwrap(),
            editor.redo().unwrap(),
        ] {
            assert_eq!(events.log_trouble, BEHIND);
        }
        assert_eq!(labels(&mut editor, &mut info), ["pencil"]);
        // Once the log needs nothing, it does not know the tool of a redo.
        failing::next(2);
        stroke(&mut editor, 2);
        assert_eq!(editor.undo().unwrap().log_trouble, None);
        editor.redo().unwrap();
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "Undo"]);
    }

    /// An undo that waits for the log needs no label, so the next step keeps its own.
    #[test]
    fn a_step_after_a_missing_undo_keeps_its_label() {
        let (mut editor, mut info) = editor();
        stroke(&mut editor, 1);
        // The undo, and the try before the next stroke.
        failing::next(2);
        editor.undo().unwrap();
        stroke(&mut editor, 2);
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "-", "pencil"]);
    }

    #[test]
    fn a_save_catches_up() {
        // A second failure leaves the step to the save itself, which has no label for it.
        for (failures, label) in [(1, "pencil"), (2, "Script")] {
            let (mut editor, mut info) = editor();
            failing::next(failures);
            assert_eq!(stroke(&mut editor, 1).log_trouble, BEHIND);
            assert_eq!(labels(&mut editor, &mut info), [label]);
            assert_eq!(stroke(&mut editor, 2).log_trouble, None);
        }
    }

    /// A call that fails returns no events, so what went wrong comes with the next one.
    #[test]
    fn trouble_in_a_failed_call_is_reported_later() {
        let (mut editor, _) = editor();
        let ink = editor.layer().unwrap();
        editor.edit(move |doc| doc.set_locked(ink, true)).unwrap();
        failing::next(1);
        let (_, events) = editor.edit(frame).unwrap();
        assert_eq!(events.log_trouble, BEHIND);
        failing::next(1);
        assert!(editor.pointer_down((1, 1), NONE).is_err());
        assert_eq!(editor.select_all().unwrap().log_trouble, BEHIND);
        assert_eq!(editor.deselect().unwrap().log_trouble, None);
    }

    #[test]
    fn a_save_that_fails_says_so_and_goes_on() {
        let (mut editor, mut info) = editor();
        stroke(&mut editor, 1);
        failing::next(1);
        assert_eq!(editor.save_log(&mut info), Ok(BEHIND));
        // Every step is in the log of the editor, but not in the info. That stays so until a
        // save works, whatever the editor records.
        assert!(editor.recording().unwrap().behind);
        assert_eq!(stroke(&mut editor, 3).log_trouble, None);
        editor.undo().unwrap();
        assert!(editor.recording().unwrap().behind);
        assert!(!editor.recording().unwrap().lost);
        // The stroke, the try before the save, and the save.
        failing::next(3);
        stroke(&mut editor, 2);
        assert_eq!(editor.save_log(&mut info), Ok(BEHIND));
        assert!(editor.recording().unwrap().behind);
        same_file(&editor, &info);
        let expected = ["pencil", "pencil", "-", "pencil"];
        assert_eq!(labels(&mut editor, &mut info), expected);
        assert!(!editor.recording().unwrap().behind);
        assert_eq!(editor.select_all().unwrap().log_trouble, None);
    }

    /// A save hands over the trouble of a call that failed. If the save fails too, it says
    /// that first, and the next events have the rest.
    #[test]
    fn a_save_returns_the_trouble_that_waits() {
        for fails in [false, true] {
            let (mut editor, mut info) = editor();
            editor.set_history_limit(1).unwrap();
            // The second stroke drops the first one, which is not in the log.
            failing::next(3);
            stroke(&mut editor, 1);
            stroke(&mut editor, 2);
            // This marks the gap, and fails, so there are no events.
            editor.edit(|doc| doc.add_frame(99)).unwrap_err();
            assert_eq!(editor.recording().unwrap().gaps, 1);
            failing::next(u32::from(fails));
            let gap = Some(LogTrouble::Gap);
            let (now, later) = if fails { (BEHIND, gap) } else { (gap, None) };
            assert_eq!(editor.save_log(&mut info), Ok(now));
            assert_eq!(editor.select_all().unwrap().log_trouble, later);
            assert_eq!(labels(&mut editor, &mut info), ["gap"]);
        }
    }

    /// The file of a save without a whole log is good, and the next recording goes on after a
    /// gap.
    #[test]
    fn a_file_without_the_last_steps_has_a_gap() {
        let (mut editor, mut info) = editor();
        stroke(&mut editor, 1);
        assert_eq!(editor.save_log(&mut info), Ok(None));
        stroke(&mut editor, 2);
        failing::next(1);
        assert_eq!(editor.save_log(&mut info), Ok(BEHIND));
        let bytes = octo::write(editor.document(), &info).unwrap();
        same_file(&editor, &info);
        let mut options = ReadOptions::default();
        options.allow_draft = true;
        let (doc, mut read) = octo::read(&bytes, &options).unwrap().into_parts();
        assert_eq!(&doc, editor.document());
        let log = read.history.as_ref().unwrap();
        log.verify(&doc, &read).unwrap();
        let mut reopened = Editor::new(doc);
        let start = reopened.start_recording(&read, Session::default());
        assert_eq!(start, Ok(None));
        stroke(&mut reopened, 3);
        let expected = ["pencil", "gap", "pencil"];
        assert_eq!(labels(&mut reopened, &mut read), expected);
        // The editor itself has everything.
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "pencil"]);
    }

    /// With a low limit the document forgets a step that could not be recorded in time.
    #[test]
    fn a_low_limit_gives_an_honest_gap() {
        for limit in [0, 1] {
            let (mut editor, mut info) = editor();
            editor.set_history_limit(limit).unwrap();
            // One failure costs nothing.
            failing::next(1);
            assert_eq!(stroke(&mut editor, 1).log_trouble, BEHIND);
            assert_eq!(stroke(&mut editor, 2).log_trouble, None);
            // The next stroke drops the one before it.
            failing::next(2);
            assert_eq!(stroke(&mut editor, 3).log_trouble, BEHIND);
            assert_eq!(stroke(&mut editor, 4).log_trouble, Some(LogTrouble::Gap));
            assert_eq!(stroke(&mut editor, 5).log_trouble, None);
            assert_eq!(editor.recording().unwrap().gaps, 1);
            let expected = ["pencil", "pencil", "gap", "pencil"];
            assert_eq!(labels(&mut editor, &mut info), expected);
        }
    }

    /// A lower limit drops steps, but first the log gets those it misses.
    #[test]
    fn a_lower_limit_waits_for_the_log() {
        let (mut editor, mut info) = editor();
        failing::next(3);
        stroke(&mut editor, 1);
        stroke(&mut editor, 2);
        assert_eq!(editor.set_history_limit(0).unwrap().log_trouble, None);
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "pencil"]);
    }

    #[test]
    fn the_worst_trouble_is_reported_first() {
        // What each call of the recorder did: a gap, a restart, an error.
        let reported = |calls: &[(bool, bool, bool)]| {
            let mut trouble = Trouble::default();
            for &(gap, restart, error) in calls {
                trouble.add(gap, restart, error.then_some(OctoError::OutOfMemory));
            }
            [trouble.take(), trouble.take(), trouble.take()]
        };
        let (gap, restarted) = (Some(LogTrouble::Gap), Some(LogTrouble::Restarted));
        const FINE: (bool, bool, bool) = (false, false, false);
        const GAP: (bool, bool, bool) = (true, false, false);
        const RESTART: (bool, bool, bool) = (false, true, false);
        const FAIL: (bool, bool, bool) = (false, false, true);
        assert_eq!(reported(&[FINE]), [None, None, None]);
        assert_eq!(reported(&[FAIL]), [BEHIND, None, None]);
        assert_eq!(reported(&[FAIL, FINE]), [None, None, None]);
        assert_eq!(reported(&[FAIL, GAP]), [gap.clone(), None, None]);
        assert_eq!(reported(&[GAP, FINE]), [gap.clone(), None, None]);
        assert_eq!(reported(&[GAP, FAIL]), [gap.clone(), BEHIND, None]);
        assert_eq!(reported(&[GAP, RESTART]), [restarted.clone(), None, None]);
        assert_eq!(reported(&[RESTART, GAP]), [restarted.clone(), None, None]);
        assert_eq!(reported(&[RESTART, FAIL]), [restarted, BEHIND, None]);
    }

    /// The failures here stop before the recorder. The tests of `octobit-core` fail each of
    /// its allocations.
    #[test]
    fn failures_leave_the_drawing_alone() {
        let (mut one, _) = editor();
        let (mut two, _) = editor();
        two.stop_recording();
        let dot = Rect {
            x: 8,
            y: 8,
            width: 1,
            height: 1,
        };
        for y in 0..12 {
            let step = |editor: &mut Editor| {
                let mut events = match y % 4 {
                    0 | 1 => stroke(editor, y),
                    2 => editor.undo().unwrap(),
                    _ => {
                        let ink = editor.layer().unwrap();
                        let edit = move |doc: &mut Document| {
                            doc.write_rgba(ink, 0, dot, &[y as u8; 4], None)
                        };
                        editor.edit(edit).unwrap().1
                    }
                };
                events.log_trouble = None;
                events
            };
            let expected = step(&mut two);
            failing::next(1000);
            assert_eq!(step(&mut one), expected);
            failing::next(0);
            assert_eq!(one.document(), two.document());
            assert_eq!(one.can_undo(), two.can_undo());
        }
    }
}
