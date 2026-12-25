//! Recording what the editor does in the history log of a `.octo` file.
//!
//! The editor records after each document step, inside the call that made it. Only here a
//! queued edit still has its own label, and only here the step is in the document's history
//! for sure: with a low limit the next step may drop it.

use octobit_core::octo::history::{Recorder, Session, Source, Status};
use octobit_core::octo::{Info, Limit, OctoError};
use octobit_core::{Change, Document, DocumentError};

use crate::{Editor, EditorError, Events};

/// What went wrong with the history log, in [`Events::log`]. The drawing is not affected.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogTrouble {
    /// What was done last is not in the log yet, for example because memory ran out. The
    /// editor tries again before the next command that changes the document, and in
    /// [`Editor::save_log`]. If [`Status::lost`] is set too, only the latter tries again, and
    /// everything until then becomes one gap.
    Behind(OctoError),
    /// Something is missing in the log for good, and the log says so with a gap.
    Gap,
    /// The log was full and started over at the document as it is now. What was recorded
    /// before is gone, but for the log that the last [`Editor::save_log`] put into an info.
    Restarted,
}

/// What made a step, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Label {
    source: Source,
    tool: &'static str,
}

impl Label {
    pub(crate) const SCRIPT: Self = Self {
        source: Source::Script,
        tool: "",
    };

    /// For undo and redo, which the log knows by itself. It is only used for a redo of a step
    /// that the log missed.
    pub(crate) const UNDO: Self = Self {
        source: Source::Undo,
        tool: "",
    };

    pub(crate) fn tool(id: &'static str) -> Self {
        Self {
            source: Source::Tool,
            tool: id,
        }
    }
}

/// The recorder of an editor, if it records.
#[derive(Debug)]
pub(crate) struct Recording(Option<Box<Active>>);

#[derive(Debug)]
struct Active {
    recorder: Recorder,
    /// The label of the steps that are not in the log yet, if a call failed.
    behind: Option<Label>,
    /// What the next [`Events`] report. It waits here, because a call that fails returns none.
    trouble: Option<LogTrouble>,
}

impl Recording {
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
    /// the document changes.
    pub(crate) fn retry(&mut self, doc: &mut Document) {
        if let Some(active) = &mut self.0 {
            active.retry(doc);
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
        if let Some(label) = self.behind {
            self.record(doc, label);
        }
    }

    fn record(&mut self, doc: &mut Document, label: Label) {
        let before = self.recorder.status();
        if before.lost {
            // Each try would look at the whole document, as a save does.
            return;
        }
        let label = match self.behind {
            Some(behind) if behind == label || label == Label::UNDO => behind,
            // One call of the recorder has one label for all that is missing.
            Some(_) => Label::SCRIPT,
            None => label,
        };
        #[cfg(test)]
        let failed = failing::check();
        #[cfg(not(test))]
        let failed = Ok(());
        let result =
            failed.and_then(|()| self.recorder.record_document(doc, label.source, label.tool));
        self.behind = result.is_err().then_some(label);
        self.note(before, result.err());
    }

    fn save(&mut self, doc: &mut Document, info: &mut Info) -> Result<(), OctoError> {
        self.retry(doc);
        let before = self.recorder.status();
        let result = self.recorder.save(doc, info);
        if result.is_ok() {
            self.behind = None;
        }
        // The caller gets the error, but nothing else says that something is gone.
        self.note(before, None);
        result
    }

    /// Keeps what a call of the recorder did for the next events.
    fn note(&mut self, before: Status, error: Option<OctoError>) {
        let after = self.recorder.status();
        let (gap, restart) = (after.gaps > before.gaps, after.restarts > before.restarts);
        self.trouble = worst(self.trouble.take(), gap, restart, error);
    }
}

/// Returns what to report after a call that marked a gap, started the log over or failed.
/// What is missing for good stays until it is reported, and what is only late counts no more
/// once it is recorded.
fn worst(
    trouble: Option<LogTrouble>,
    gap: bool,
    restart: bool,
    error: Option<OctoError>,
) -> Option<LogTrouble> {
    match trouble {
        _ if restart => Some(LogTrouble::Restarted),
        Some(LogTrouble::Restarted) => trouble,
        _ if gap => Some(LogTrouble::Gap),
        Some(LogTrouble::Gap) => trouble,
        _ => error.map(LogTrouble::Behind),
    }
}

impl Editor {
    /// Starts to record the history log of a `.octo` file: every step from here on, with
    /// undo and redo, so the file can replay how the drawing was made. The log goes on with
    /// the one in [`Info::history`], or starts at the document as it is now.
    ///
    /// The log holds everything that is drawn, also what is erased or undone later. Each step
    /// also has its [`Source`] and the id of its tool, `clear` for [`clear`](Self::clear), and
    /// the session the version of this library. `session` can add the name of the program,
    /// and the time if the user turned timing on. Selections are not in the log. An editor
    /// that never calls this records nothing.
    ///
    /// The editor records inside the calls that make a step, and none of them fails because
    /// of the log: [`Events::log`] tells what went wrong. The editor keeps nothing of `info`
    /// but the names the log records, such as the document name. Pass the same info to
    /// [`save_log`](Self::save_log) before writing the file.
    ///
    /// If the log of the info does not end at the document, it gets a gap here, which
    /// [`recording`](Self::recording) counts.
    ///
    /// ```
    /// use octobit_editor::octobit_core::octo::history::{Entry, Session, Source};
    /// use octobit_editor::octobit_core::octo::{self, Info};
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
    /// assert_eq!(events.log, None);
    /// editor.undo()?;
    ///
    /// // Every save: the log first, then the file.
    /// editor.save_log(&mut info)?;
    /// let bytes = octo::write(editor.document(), &info)?;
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
    /// Returns [`EditorError::StrokeInProgress`] during a stroke, [`EditorError::Recording`]
    /// if the editor records already, and [`EditorError::Log`] if the end of the log is
    /// broken, the document is beyond the limits of the format, a name of the session is
    /// longer than 64 KiB, or memory runs out. Then the editor does not record.
    pub fn start_recording(&mut self, info: &Info, session: Session) -> Result<(), EditorError> {
        self.idle()?;
        if self.recording.is_on() {
            return Err(EditorError::Recording);
        }
        let mut recorder = Recorder::new(&self.document, info)?;
        recorder.set_session(session)?;
        // Marks the gap of a log that ends elsewhere, or the first stroke would be in it.
        recorder.record_document(&mut self.document, Source::Script, "")?;
        self.recording = Recording(Some(Box::new(Active {
            recorder,
            behind: None,
            trouble: None,
        })));
        let limit = self.recording.limit(self.limit);
        self.document.set_history_limit(limit);
        Ok(())
    }

    /// Stops recording and drops the log. Call [`save_log`](Self::save_log) first to keep what
    /// it has. Without a recording it does nothing.
    pub fn stop_recording(&mut self) {
        self.recording.stop(&mut self.document, self.limit);
    }

    /// Returns how the recording goes, or `None` if the editor does not record.
    #[must_use]
    pub fn recording(&self) -> Option<Status> {
        let active = self.recording.0.as_ref()?;
        Some(active.recorder.status())
    }

    /// Ends the log at the document and puts it into [`Info::history`], together with a step
    /// for the names that changed in `info`. Then write the file with
    /// [`octo::write`](fn@octobit_core::octo::write). Recording goes on afterwards. Without a
    /// recording it does nothing, so a program can call it before every save.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::StrokeInProgress`] during a stroke, and [`EditorError::Log`] if
    /// memory runs out or the document is beyond the limits of the format. Then the info still
    /// gets the log as far as it is written, unless memory does not suffice for that, and a
    /// file with it gets a gap. The editor keeps what is missing for the next call. A step
    /// that only the save could record has [`Source::Script`].
    pub fn save_log(&mut self, info: &mut Info) -> Result<(), EditorError> {
        self.idle()?;
        match &mut self.recording.0 {
            Some(active) => Ok(active.save(&mut self.document, info)?),
            None => Ok(()),
        }
    }

    /// Adds time to the delay of the next step in the log. Call it only if the user turned
    /// timing on, with the milliseconds since the last call, before pointer up and every
    /// command: they record their step before they return. Without a recording it does
    /// nothing.
    pub fn add_delay(&mut self, milliseconds: u64) {
        if let Some(active) = &mut self.recording.0 {
            active.recorder.add_delay(milliseconds);
        }
    }

    /// Applies an edit as [`edit`](Self::edit) does, and says in the log what made it, for
    /// example [`Source::Import`] for a paste. `tool` is the stable id of a tool, or empty.
    /// [`edit`](Self::edit) is the same with [`Source::Script`] and no tool.
    ///
    /// Use only [`Source::Tool`], [`Source::Import`], [`Source::Generated`] and
    /// [`Source::Script`], see [`Recorder::record`].
    ///
    /// # Errors
    ///
    /// The errors of [`edit`](Self::edit), and [`EditorError::Log`] for a `tool` above 64 KiB.
    ///
    /// ```
    /// use octobit_editor::Editor;
    /// use octobit_editor::octobit_core::octo::history::Source;
    /// use octobit_editor::octobit_core::{Change, Document, Place};
    ///
    /// let mut editor = Editor::new(Document::new(8, 8)?);
    /// editor.edit_as(Source::Import, "", |doc| {
    ///     doc.add_group("pasted", Place::Top)?;
    ///     Ok(vec![Change::Layers])
    /// })?;
    /// assert_eq!(editor.document().roots().len(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn edit_as(
        &mut self,
        source: Source,
        tool: &'static str,
        edit: impl FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync + 'static,
    ) -> Result<(u64, Events), EditorError> {
        // The recorder would refuse it with every step.
        if tool.len() > 64 << 10 {
            return Err(OctoError::Limit(Limit::Name).into());
        }
        self.submit(Label { source, tool }, edit)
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

    /// Saves the log, checks it against the document and returns the tools, or the sources
    /// where no tool made the step.
    fn labels(editor: &mut Editor, info: &mut Info) -> Vec<String> {
        editor.save_log(info).unwrap();
        let log = info.history.as_ref().unwrap();
        log.verify(editor.document(), info).unwrap();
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
        assert_eq!(events.log, BEHIND);
        assert!(events.history && editor.can_undo());
        editor
            .set_tool(ShapeTool::new(ShapeKind::Line, Style::Outline))
            .unwrap();
        // The next command records it first.
        assert_eq!(editor.pointer_down((0, 9), NONE).unwrap().log, None);
        editor.pointer_up((5, 9), NONE).unwrap();
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "line"]);

        // Undo too, so it is an undo of that step.
        failing::next(1);
        assert_eq!(stroke(&mut editor, 2).log, BEHIND);
        assert_eq!(editor.undo().unwrap().log, None);
        failing::next(1);
        assert_eq!(editor.redo().unwrap().log, BEHIND);
        assert_eq!(editor.clear().unwrap().log, None);
        let all = ["pencil", "line", "line", "-", "+", "clear"];
        assert_eq!(labels(&mut editor, &mut info), all);
        assert_eq!(editor.recording().unwrap().gaps, 0);
    }

    #[test]
    fn a_failure_before_the_queue_is_made_good_in_the_same_call() {
        let (mut editor, mut info) = editor();
        editor.pointer_down((1, 1), NONE).unwrap();
        editor.edit_as(Source::Import, "", frame).unwrap();
        editor.edit_as(Source::Generated, "dither", frame).unwrap();
        failing::next(1);
        let events = editor.pointer_up((4, 4), NONE).unwrap();
        assert_eq!(events.log, None);
        let expected = ["pencil", "Import", "dither"];
        assert_eq!(labels(&mut editor, &mut info), expected);
    }

    #[test]
    fn several_missing_steps_keep_a_common_label() {
        for (same, label) in [(true, "pencil"), (false, "Script")] {
            let (mut editor, mut info) = editor();
            // The stroke, another try before the next step, and that step.
            failing::next(3);
            assert_eq!(stroke(&mut editor, 1).log, BEHIND);
            let events = match same {
                true => stroke(&mut editor, 2),
                false => editor.clear().unwrap(),
            };
            assert_eq!(events.log, BEHIND);
            assert_eq!(editor.edit(frame).unwrap().1.log, None);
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
            assert_eq!(events.log, BEHIND);
        }
        assert_eq!(labels(&mut editor, &mut info), ["pencil"]);
        // Once the log needs nothing, it does not know the tool of a redo.
        failing::next(2);
        stroke(&mut editor, 2);
        assert_eq!(editor.undo().unwrap().log, None);
        editor.redo().unwrap();
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "Undo"]);
    }

    #[test]
    fn a_save_catches_up() {
        // A second failure leaves the step to the save itself, which has no label for it.
        for (failures, label) in [(1, "pencil"), (2, "Script")] {
            let (mut editor, mut info) = editor();
            failing::next(failures);
            assert_eq!(stroke(&mut editor, 1).log, BEHIND);
            assert_eq!(labels(&mut editor, &mut info), [label]);
            assert_eq!(stroke(&mut editor, 2).log, None);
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
        assert_eq!(events.log, BEHIND);
        failing::next(1);
        assert!(editor.pointer_down((1, 1), NONE).is_err());
        assert_eq!(editor.select_all().unwrap().log, BEHIND);
        assert_eq!(editor.deselect().unwrap().log, None);
    }

    /// With a low limit the document forgets a step that could not be recorded in time.
    #[test]
    fn a_low_limit_gives_an_honest_gap() {
        for limit in [0, 1] {
            let (mut editor, mut info) = editor();
            editor.set_history_limit(limit).unwrap();
            // One failure costs nothing.
            failing::next(1);
            assert_eq!(stroke(&mut editor, 1).log, BEHIND);
            assert_eq!(stroke(&mut editor, 2).log, None);
            // The next stroke drops the one before it.
            failing::next(2);
            assert_eq!(stroke(&mut editor, 3).log, BEHIND);
            assert_eq!(stroke(&mut editor, 4).log, Some(LogTrouble::Gap));
            assert_eq!(stroke(&mut editor, 5).log, None);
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
        assert_eq!(editor.set_history_limit(0).unwrap().log, None);
        assert_eq!(labels(&mut editor, &mut info), ["pencil", "pencil"]);
    }

    #[test]
    fn the_worst_trouble_is_reported() {
        let error = || Some(OctoError::OutOfMemory);
        let (gap, restarted) = (Some(LogTrouble::Gap), Some(LogTrouble::Restarted));
        assert_eq!(worst(None, false, false, None), None);
        assert_eq!(worst(None, false, false, error()), BEHIND);
        assert_eq!(worst(BEHIND, false, false, None), None);
        assert_eq!(worst(BEHIND, true, false, None), gap);
        assert_eq!(worst(gap.clone(), false, false, error()), gap);
        assert_eq!(worst(gap.clone(), false, true, None), restarted);
        assert_eq!(worst(restarted.clone(), true, false, error()), restarted);
        assert_eq!(worst(restarted.clone(), false, false, None), restarted);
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
                events.log = None;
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
