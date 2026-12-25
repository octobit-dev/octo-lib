//! What takes the place of `recording.rs` without the feature `octo`: nothing.

use octobit_core::Document;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Label;

impl Label {
    pub(crate) const SCRIPT: Self = Self;
    pub(crate) const UNDO: Self = Self;

    pub(crate) fn tool(_: &'static str) -> Self {
        Self
    }
}

#[derive(Debug)]
pub(crate) struct Recording;

impl Recording {
    pub(crate) const OFF: Self = Self;

    pub(crate) fn is_on(&self) -> bool {
        false
    }

    pub(crate) fn limit(&self, limit: usize) -> usize {
        limit
    }

    pub(crate) fn stop(&mut self, _: &mut Document, _: usize) {}

    pub(crate) fn retry(&mut self, _: &mut Document) {}

    pub(crate) fn record(&mut self, _: &mut Document, _: Label) {}
}
