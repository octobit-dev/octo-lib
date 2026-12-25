//! The editor functions of `octobit-editor.wasm`. The functions in `document` that read or
//! edit a document take the handle of an editor too, except those for steps, adding layers and
//! info. Every function that can change an editor puts an event record into the word output,
//! whose layout is at `put_events` in `state/editor.rs`, and returns its length.

use super::{code, with};

/// Turns a document into an editor, without a copy. Returns the handle of the editor; the one
/// of the document becomes invalid.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_new(document: i32) -> i32 {
    code(with(|state| state.editor_new(document)))
}

/// Turns an editor back into its document, without a copy. Returns the handle of the document;
/// the one of the editor becomes invalid.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_into_document(editor: i32) -> i32 {
    code(with(|state| state.editor_into_document(editor)))
}

/// Puts what an editor holds besides its document into the word output and returns 11: flags
/// (bit 0 in a stroke, bit 1 something is selected, bit 2 the color is RGBA), active layer or
/// 0, active frame, indexed color, RGBA color (r, g, b and a from the lowest byte), history
/// limit, number of queued edits, and x, y (signed), width and height around the selection.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_state(editor: i32) -> i32 {
    code(with(|state| state.editor_state(editor)))
}

/// Passes on a pointer event: `phase` 0 down, 1 move, 2 up; `modifiers` bit 0 constrain, bit 1
/// from the center.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_pointer(
    editor: i32,
    phase: u32,
    x: i32,
    y: i32,
    modifiers: u32,
) -> i32 {
    code(with(|state| {
        state.editor_pointer(editor, phase, (x, y), modifiers)
    }))
}

/// Runs a command: 0 cancel the stroke, 1 select all, 2 deselect, 3 invert the selection, 4
/// clear the selected pixels.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_command(editor: i32, command: u32) -> i32 {
    code(with(|state| state.editor_command(editor, command)))
}

/// Sets the tool: a kind and three options, the table is at `tool_from` in `state/editor.rs`.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_set_tool(editor: i32, kind: u32, a: u32, b: u32, c: u32) -> i32 {
    code(with(|state| state.editor_set_tool(editor, kind, [a, b, c])))
}

/// Puts the kind and the three options of the tool into the word output and returns 4.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_tool(editor: i32) -> i32 {
    code(with(|state| state.editor_tool(editor)))
}

/// Sets the indexed color (`kind` 0) or the RGBA color (`kind` 1; r, g, b and a from the lowest
/// byte).
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_set_color(editor: i32, kind: u32, value: u32) -> i32 {
    code(with(|state| state.editor_set_color(editor, kind, value)))
}

/// Makes a layer active.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_set_layer(editor: i32, layer: u32) -> i32 {
    code(with(|state| state.editor_set_layer(editor, layer)))
}

/// Makes a frame active.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_set_frame(editor: i32, frame: u32) -> i32 {
    code(with(|state| state.editor_set_frame(editor, frame)))
}

/// Sets how many steps the history keeps.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_set_history_limit(editor: i32, limit: u32) -> i32 {
    code(with(|state| state.editor_set_history_limit(editor, limit)))
}

/// Adds a layer, with the arguments of `octo_document_add_layer`, and makes it active.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_add_layer(
    editor: i32,
    kind: u32,
    place: u32,
    at: u32,
    name_len: u32,
) -> i32 {
    code(with(|state| {
        state.editor_add_layer(editor, kind, [place, at], name_len)
    }))
}

/// Adds a layer, with the arguments of `octo_document_add_layer`, as an edit that waits for the
/// end of a stroke.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_insert_layer(
    editor: i32,
    kind: u32,
    place: u32,
    at: u32,
    name_len: u32,
) -> i32 {
    code(with(|state| {
        state.editor_insert_layer(editor, kind, [place, at], name_len)
    }))
}

/// Puts the outline of the selection into the word output and returns the number of words: per
/// loop its number of points, then x and y (signed) of each. More than `max_points` points are
/// one word, `u32::MAX`.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_outline(editor: i32, max_points: u32) -> i32 {
    code(with(|state| state.editor_outline(editor, max_points)))
}

/// Puts one byte per pixel of a rectangle of the canvas into the output, 1 for selected ones,
/// and returns their number.
#[unsafe(no_mangle)]
pub extern "C" fn octo_editor_mask(editor: i32, x: u32, y: u32, width: u32, height: u32) -> i32 {
    code(with(|state| {
        state.editor_mask(editor, [x, y, width, height])
    }))
}
