//! The document functions of `octobit-document.wasm`. Functions that edit a document put
//! their changes into the word output, seven words each, and return the number of words.
//! On an editor they put an event record there instead, see `editor`. Booleans are 0 or 1. A
//! place is a kind (0 top, 1 above, 2 below, 3 inside) and a layer id.

use octobit_core::{Document, PixelFormat};

use super::{code, with, with_any_memory};
use crate::Code;

fn read(document: i32, f: impl FnOnce(&Document) -> i32) -> i32 {
    code(with_any_memory(|state| state.document(document).map(f)))
}

/// Creates an empty document, `color_mode` 0 for indexed and 1 for RGBA. Returns its handle.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_new(width: u32, height: u32, color_mode: u32) -> i32 {
    code(with(|state| state.document_new(width, height, color_mode)))
}

/// Creates an indexed document with the first `colors` RGBA colors of the byte input as its
/// palette and the transparent index `transparent`, 256 for none. Returns its handle.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_with_palette(
    width: u32,
    height: u32,
    colors: u32,
    transparent: u32,
) -> i32 {
    code(with(|state| {
        state.document_with_palette(width, height, colors, transparent)
    }))
}

/// Frees a document or an editor. Its handle becomes invalid.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_free(document: i32) -> i32 {
    code(with_any_memory(|state| state.document_free(document)))
}

/// Returns the canvas width.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_width(document: i32) -> i32 {
    read(document, |doc| doc.width() as i32)
}

/// Returns the canvas height.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_height(document: i32) -> i32 {
    read(document, |doc| doc.height() as i32)
}

/// Returns the color mode: 0 for indexed, 1 for RGBA.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_color_mode(document: i32) -> i32 {
    read(document, |doc| {
        i32::from(doc.color_mode() != PixelFormat::Indexed)
    })
}

/// Returns the transparent index, or 256 for none.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_transparent_index(document: i32) -> i32 {
    read(document, |doc| {
        doc.transparent_index().map_or(256, i32::from)
    })
}

/// Returns the number of frames.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_frame_count(document: i32) -> i32 {
    code(with(|state| {
        let count = state.document(document)?.frame_count();
        i32::try_from(count).map_err(|_| Code::OutOfMemory)
    }))
}

/// Returns 1 if there is a step to undo, 0 if not.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_can_undo(document: i32) -> i32 {
    code(with_any_memory(|state| state.document_can_undo(document)))
}

/// Returns 1 if there is a step to redo, 0 if not.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_can_redo(document: i32) -> i32 {
    code(with_any_memory(|state| state.document_can_redo(document)))
}

/// Puts the palette as RGBA bytes into the output and returns their length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_palette(document: i32) -> i32 {
    code(with(|state| state.document_palette(document)))
}

/// Puts the frame durations in milliseconds into the word output and returns their number.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_durations(document: i32) -> i32 {
    code(with(|state| state.document_durations(document)))
}

/// Puts every layer into the word output and the names into the output, and returns the
/// number of words: per layer id, parent or 0, kind (0 indexed, 1 RGBA, 2 group), flags (bit 0
/// visible, bit 1 locked), opacity, blend mode, child count and name length, then the child
/// ids.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_layers(document: i32) -> i32 {
    code(with(|state| state.document_layers(document)))
}

/// Puts one layer into the word output and its name into the output, as
/// `octo_document_layers` does, and returns the number of words.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_layer(document: i32, layer: u32) -> i32 {
    code(with(|state| state.document_layer(document, layer)))
}

/// Puts x, y (signed), width, height, opacity, bytes per pixel and the address of the image
/// bytes of a cel into the word output and returns 7, or 0 for no cel.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_cel(document: i32, layer: u32, frame: u32) -> i32 {
    code(with(|state| state.document_cel(document, layer, frame)))
}

/// Composites a rectangle of `frame`. Puts the address of the RGBA pixels into the word
/// output and returns their length.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_composite(
    document: i32,
    frame: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> i32 {
    code(with(|state| {
        state.document_composite(document, frame, [x, y, width, height])
    }))
}

/// Adds a layer of `kind` (0 indexed, 1 RGBA, 2 group) named by the first `name_len` bytes
/// of the byte input. Puts its id into the word output and returns 1.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_add_layer(
    document: i32,
    kind: u32,
    place: u32,
    at: u32,
    name_len: u32,
) -> i32 {
    code(with(|state| {
        state.document_add_layer(document, kind, [place, at], name_len)
    }))
}

/// Removes a layer and its children.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_remove_layer(document: i32, layer: u32) -> i32 {
    code(with(|state| state.document_remove_layer(document, layer)))
}

/// Renames a layer to the first `name_len` bytes of the byte input.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_rename_layer(document: i32, layer: u32, name_len: u32) -> i32 {
    code(with(|state| {
        state.document_rename_layer(document, layer, name_len)
    }))
}

/// Moves a layer to a place.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_move_layer(document: i32, layer: u32, place: u32, at: u32) -> i32 {
    code(with(|state| {
        state.document_move_layer(document, layer, [place, at])
    }))
}

/// Shows or hides a layer.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_set_visible(document: i32, layer: u32, visible: u32) -> i32 {
    code(with(|state| {
        state.document_set_visible(document, layer, visible)
    }))
}

/// Locks or unlocks a layer.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_set_locked(document: i32, layer: u32, locked: u32) -> i32 {
    code(with(|state| {
        state.document_set_locked(document, layer, locked)
    }))
}

/// Sets the opacity of a layer, 0 to 255.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_set_opacity(document: i32, layer: u32, opacity: u32) -> i32 {
    code(with(|state| {
        state.document_set_opacity(document, layer, opacity)
    }))
}

/// Sets the blend mode of a layer, its number in `.octo` (spec/octo.md, 5.3).
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_set_blend_mode(document: i32, layer: u32, mode: u32) -> i32 {
    code(with(|state| {
        state.document_set_blend_mode(document, layer, mode)
    }))
}

/// Inserts a frame at `index`.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_add_frame(document: i32, index: u32) -> i32 {
    code(with(|state| state.document_add_frame(document, index)))
}

/// Removes a frame.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_remove_frame(document: i32, index: u32) -> i32 {
    code(with(|state| state.document_remove_frame(document, index)))
}

/// Moves a frame from `from` to `to`.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_move_frame(document: i32, from: u32, to: u32) -> i32 {
    code(with(|state| state.document_move_frame(document, from, to)))
}

/// Sets how long a frame shows, 1 to 65535 milliseconds.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_set_frame_duration(
    document: i32,
    frame: u32,
    duration: u32,
) -> i32 {
    code(with(|state| {
        state.document_set_frame_duration(document, frame, duration)
    }))
}

/// Writes `width` x `height` palette indices from the byte input with the top left at (`x`,
/// `y`).
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_write_indexed(
    document: i32,
    layer: u32,
    frame: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> i32 {
    code(with(|state| {
        state.document_write(
            document,
            [layer, frame],
            [x, y, width, height],
            PixelFormat::Indexed,
        )
    }))
}

/// Writes `width` x `height` RGBA pixels from the byte input with the top left at (`x`, `y`).
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_write_rgba(
    document: i32,
    layer: u32,
    frame: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> i32 {
    code(with(|state| {
        state.document_write(
            document,
            [layer, frame],
            [x, y, width, height],
            PixelFormat::Rgba,
        )
    }))
}

/// Replaces the palette with the first `colors` RGBA colors of the byte input.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_set_palette(document: i32, colors: u32) -> i32 {
    code(with(|state| state.document_set_palette(document, colors)))
}

/// Resizes the canvas and moves every cel by the signed offset.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_resize_canvas(
    document: i32,
    width: u32,
    height: u32,
    offset_x: i32,
    offset_y: i32,
) -> i32 {
    code(with(|state| {
        state.document_resize_canvas(document, [width, height], [offset_x, offset_y])
    }))
}

/// Undoes the last step.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_undo(document: i32) -> i32 {
    code(with(|state| state.document_undo(document)))
}

/// Redoes the last undone step.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_redo(document: i32) -> i32 {
    code(with(|state| state.document_redo(document)))
}

/// Starts a step: edits until the matching `octo_document_end_step` undo together.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_begin_step(document: i32) -> i32 {
    code(with(|state| state.document_begin_step(document)))
}

/// Ends a step.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_end_step(document: i32) -> i32 {
    code(with(|state| state.document_end_step(document)))
}

/// Returns 1 if two documents are equal, 0 if not.
#[unsafe(no_mangle)]
pub extern "C" fn octo_document_equals(a: i32, b: i32) -> i32 {
    code(with_any_memory(|state| state.document_equals(a, b)))
}

/// Reads an `.octo` file from the first `len` bytes of the byte input. Puts the handles of
/// the document and its info into the word output and returns 2.
#[unsafe(no_mangle)]
pub extern "C" fn octo_read(len: u32, allow_draft: u32) -> i32 {
    code(with(|state| state.octo_read(len, allow_draft)))
}

/// Puts a document as a version 2 `.octo` file into the output and returns its length.
/// `info` is a handle from `octo_read`, or 0 for none. `history` is 0 to leave the history
/// log out and 1 to keep it.
#[unsafe(no_mangle)]
pub extern "C" fn octo_write(document: i32, info: i32, history: u32) -> i32 {
    code(with(|state| state.octo_write(document, info, history)))
}

/// Returns the version of the file an info was read from, 1 or 2, plus 4 if it has a history log.
#[unsafe(no_mangle)]
pub extern "C" fn octo_info_version(info: i32) -> i32 {
    code(with_any_memory(|state| state.octo_info_version(info)))
}

/// Frees an info. Its handle becomes invalid.
#[unsafe(no_mangle)]
pub extern "C" fn octo_info_free(info: i32) -> i32 {
    code(with_any_memory(|state| state.octo_info_free(info)))
}
