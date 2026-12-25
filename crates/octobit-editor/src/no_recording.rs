//! What takes the place of `recording.rs` without the feature `octo`: nothing.

use octobit_core::Document;

#[derive(Debug)]
pub(crate) enum Label {
    Step,
    Undo,
}

impl Label {
    pub(crate) const SCRIPT: Self = Self::Step;

    pub(crate) fn tool(_: &'static str) -> Self {
        Self::Step
    }
}

#[derive(Debug)]
pub(crate) struct EditorLog;

impl EditorLog {
    pub(crate) const OFF: Self = Self;

    pub(crate) fn is_on(&self) -> bool {
        false
    }

    pub(crate) fn limit(&self, limit: usize) -> usize {
        limit
    }

    pub(crate) fn stop(&mut self, _: &mut Document, _: usize) {}

    pub(crate) fn prepare(&mut self, _: &mut Document, _: usize) {}

    pub(crate) fn record(&mut self, _: &mut Document, _: Label) {}
}
