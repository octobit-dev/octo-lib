//! Documents and `.octo` files: the entry `@octobit-dev/lib/document`. A function that reads a
//! document or runs an edit also takes an editor, see `editor.rs`.
//!
//! Layer ids cross as `u32` words, never as return values, because ids go up to
//! `u32::MAX - 1` and negative return values are error codes. Edits put their changes into
//! the word output, seven words each (see [`change_words`]).

use octobit_core::octo::{self, Info, OctoError, OctoFile, ReadOptions};
use octobit_core::png::PngError;
use octobit_core::{
    BlendMode, Change, Document, DocumentError, Layer, LayerId, Palette, PixelFormat, Place, Rect,
};
#[cfg(feature = "editor")]
use octobit_editor::Editor;

#[cfg(feature = "editor")]
use super::editor::Link;

use super::{State, address, output_len, put_palette, put_words, reserve, room};
use crate::Code;

/// What a handle stands for, besides an info.
#[cfg_attr(
    feature = "editor",
    expect(
        clippy::large_enum_variant,
        reason = "most objects are documents, which this keeps to one place in memory"
    )
)]
pub(crate) enum Object {
    Document(Document),
    #[cfg(feature = "editor")]
    Editor(Box<Editor>, Link),
}

impl Object {
    fn document(&self) -> &Document {
        match self {
            Self::Document(doc) => doc,
            #[cfg(feature = "editor")]
            Self::Editor(editor, _) => editor.document(),
        }
    }

    /// Writes a file. An editor that just saved its log does it without hashing the pixels again.
    fn write(&self, info: &Info) -> Result<Vec<u8>, OctoError> {
        match self {
            Self::Document(doc) => octo::write(doc, info),
            #[cfg(feature = "editor")]
            Self::Editor(editor, _) => editor.write_octo(info),
        }
    }

    /// The document, unless an editor owns it: that would no longer know its history.
    fn document_mut(&mut self) -> Result<&mut Document, Code> {
        match self {
            Self::Document(doc) => Ok(doc),
            #[cfg(feature = "editor")]
            Self::Editor(..) => Err(Code::InvalidHandle),
        }
    }
}

/// What `.octo` reading returns next to the document, for writing it back.
pub(crate) struct OctoInfo {
    /// The version of the file: 1 or 2.
    pub(super) version: u8,
    pub(super) info: Info,
}

/// An edit of a document. It owns what it needs, and one boxed type keeps the code that runs
/// edits from being compiled once per edit.
pub(crate) type Edit =
    Box<dyn FnOnce(&mut Document) -> Result<Vec<Change>, DocumentError> + Send + Sync>;

/// An [`Edit`] that also reads bytes from the byte input.
type InputEdit =
    Box<dyn FnOnce(&mut Document, &[u8]) -> Result<Vec<Change>, DocumentError> + Send + Sync>;

/// A transparent index of `None` crosses the boundary as this number.
const NO_TRANSPARENT_INDEX: u32 = 256;

/// Words per layer in [`State::document_layers`] before the child ids.
const LAYER_WORDS: usize = 8;

/// Words per change, see [`change_words`].
pub(crate) const CHANGE_WORDS: usize = 7;

impl State {
    /// Creates an empty document with one frame of 100 ms and a palette of one transparent
    /// color. `color_mode` is 0 for indexed and 1 for RGBA. Returns its handle.
    pub(crate) fn document_new(
        &mut self,
        width: u32,
        height: u32,
        color_mode: u32,
    ) -> Result<i32, Code> {
        let format = color_mode_from(color_mode)?;
        let mut doc = Document::new(width, height).map_err(|e| fail(&mut self.output, &e))?;
        if format != PixelFormat::Indexed {
            doc.set_color_mode(format);
            doc.clear_history();
        }
        self.objects.insert(Object::Document(doc))
    }

    /// Creates an indexed document with the first `colors` RGBA colors of the byte input as
    /// its palette. `transparent` is the transparent index, or 256 for none.
    pub(crate) fn document_with_palette(
        &mut self,
        width: u32,
        height: u32,
        colors: u32,
        transparent: u32,
    ) -> Result<i32, Code> {
        let palette = self.input_palette(colors)?;
        let transparent = transparent_from(transparent)?;
        let doc = Document::with_palette(width, height, palette, transparent)
            .map_err(|e| fail(&mut self.output, &e))?;
        self.objects.insert(Object::Document(doc))
    }

    /// Frees a document or an editor and, if it made the last composite, that too.
    pub(crate) fn document_free(&mut self, document: i32) -> Result<i32, Code> {
        self.take_object(document).map(|_| 0)
    }

    /// Takes an object out of the table and frees the last composite if it made that.
    pub(crate) fn take_object(&mut self, handle: i32) -> Result<Object, Code> {
        let object = self.objects.remove(handle)?;
        if self
            .picture
            .as_ref()
            .is_some_and(|(owner, _)| *owner == handle)
        {
            self.picture = None;
        }
        Ok(object)
    }

    pub(crate) fn document(&self, document: i32) -> Result<&Document, Code> {
        self.objects.get(document).map(Object::document)
    }

    pub(crate) fn document_can_undo(&self, document: i32) -> Result<i32, Code> {
        Ok(i32::from(match self.objects.get(document)? {
            Object::Document(doc) => doc.can_undo(),
            #[cfg(feature = "editor")]
            Object::Editor(editor, _) => editor.can_undo(),
        }))
    }

    pub(crate) fn document_can_redo(&self, document: i32) -> Result<i32, Code> {
        Ok(i32::from(match self.objects.get(document)? {
            Object::Document(doc) => doc.can_redo(),
            #[cfg(feature = "editor")]
            Object::Editor(editor, _) => editor.can_redo(),
        }))
    }

    /// Puts the palette as RGBA bytes into the output and returns their length.
    pub(crate) fn document_palette(&mut self, document: i32) -> Result<i32, Code> {
        let palette = self.objects.get(document)?.document().palette();
        put_palette(&mut self.output, palette)
    }

    /// Puts the duration of every frame in milliseconds into the word output and returns the
    /// number of words.
    pub(crate) fn document_durations(&mut self, document: i32) -> Result<i32, Code> {
        let doc = self.objects.get(document)?.document();
        let count = doc.frame_count();
        let durations = (0..count).map(|frame| doc.frame_duration(frame).unwrap_or(0));
        put_words(&mut self.word_output, durations, count)
    }

    /// Puts every layer into the word output, depth first: each list bottom to top, a layer
    /// before its children. Each layer is eight words, id, parent or 0, kind (0 indexed,
    /// 1 RGBA, 2 group), flags (bit 0 visible, bit 1 locked), opacity, blend mode (its
    /// `.octo` number), child count and the length of its name in bytes, followed by the
    /// child ids. The UTF-8 names go one after another into the output. Returns the number
    /// of words.
    pub(crate) fn document_layers(&mut self, document: i32) -> Result<i32, Code> {
        let doc = self.objects.get(document)?.document();
        let mut order = Vec::new();
        let mut stack: Vec<LayerId> = Vec::new();
        reserve(&mut stack, doc.roots().len())?;
        stack.extend(doc.roots().iter().rev());
        while let Some(id) = stack.pop() {
            let Some(layer) = doc.layer(id) else { continue };
            reserve(&mut order, 1)?;
            order.push(layer);
            reserve(&mut stack, layer.children().len())?;
            stack.extend(layer.children().iter().rev());
        }
        put_layers(&mut self.word_output, &mut self.output, &order)
    }

    /// Puts one layer into the word output and its name into the output, as
    /// [`Self::document_layers`] does, and returns the number of words.
    pub(crate) fn document_layer(&mut self, document: i32, id: u32) -> Result<i32, Code> {
        let doc = self.objects.get(document)?.document();
        let layer = layer(doc, id).map_err(|e| fail(&mut self.output, &e))?;
        put_layers(&mut self.word_output, &mut self.output, &[layer])
    }

    /// Puts the cel of a layer in a frame into the word output as x and y (signed), width,
    /// height, opacity, bytes per pixel and the address of the image bytes, and returns 7.
    /// Returns 0 for a group or a frame without a cel.
    pub(crate) fn document_cel(&mut self, document: i32, id: u32, frame: u32) -> Result<i32, Code> {
        let doc = self.objects.get(document)?.document();
        let layer = layer(doc, id).map_err(|e| fail(&mut self.output, &e))?;
        let frame = frame_in(doc, frame).map_err(|e| fail(&mut self.output, &e))?;
        let Some(cel) = layer.cel(frame) else {
            self.word_output.clear();
            return Ok(0);
        };
        let image = cel.image();
        let bytes_per_pixel = image.format().bytes_per_pixel() as u32;
        let words = [
            cel.x().cast_unsigned(),
            cel.y().cast_unsigned(),
            cel.width(),
            cel.height(),
            u32::from(cel.opacity()),
            bytes_per_pixel,
            address(image.bytes()),
        ];
        put_words(&mut self.word_output, words, words.len())
    }

    /// Composites `frame` inside a rectangle and keeps the RGBA pixels, without a copy, until
    /// the next composite. Puts their address into the word output and returns their length.
    pub(crate) fn document_composite(
        &mut self,
        document: i32,
        frame: u32,
        [x, y, width, height]: [u32; 4],
    ) -> Result<i32, Code> {
        // Free the last picture first, so two never live at once.
        self.picture = None;
        let doc = self.objects.get(document)?.document();
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        let picture = doc
            .composite(frame as usize, rect)
            .map_err(|e| fail(&mut self.output, &e))?;
        let (_, picture) = self.picture.insert((document, picture));
        let len = output_len(picture.as_bytes())?;
        let at = address(picture.as_bytes());
        put_words(&mut self.word_output, [at], 1)?;
        Ok(len)
    }

    /// Adds a layer named by the first `name_len` bytes of the byte input. `kind` is 0 for
    /// indexed, 1 for RGBA and 2 for a group; `place` is as in [`place_from`]. Puts the new id
    /// into the word output and returns 1.
    pub(crate) fn document_add_layer(
        &mut self,
        document: i32,
        kind: u32,
        [place, at]: [u32; 2],
        name_len: u32,
    ) -> Result<i32, Code> {
        let place = place_from(place, at)?;
        let name = text(&self.input, name_len)?;
        // A layer that is there must not end in an error.
        make_room_for_changes(&mut self.word_output)?;
        let doc = self.objects.get_mut(document)?.document_mut()?;
        let added = match kind {
            0 => doc.add_layer(name, place, PixelFormat::Indexed),
            1 => doc.add_layer(name, place, PixelFormat::Rgba),
            2 => doc.add_group(name, place),
            _ => return Err(Code::InvalidArgument),
        };
        let id = added.map_err(|e| fail(&mut self.output, &e))?;
        put_words(&mut self.word_output, [id.get()], 1)
    }

    pub(crate) fn document_remove_layer(&mut self, document: i32, id: u32) -> Result<i32, Code> {
        self.edit(
            document,
            Box::new(move |doc| doc.remove_layer(LayerId::new(id))),
        )
    }

    /// Renames a layer to the first `name_len` bytes of the byte input.
    pub(crate) fn document_rename_layer(
        &mut self,
        document: i32,
        id: u32,
        name_len: u32,
    ) -> Result<i32, Code> {
        text(&self.input, name_len)?;
        self.edit_with_input(
            document,
            name_len as usize,
            Box::new(move |doc, name| {
                // Checked above, so nothing is lost.
                doc.rename_layer(
                    LayerId::new(id),
                    std::str::from_utf8(name).unwrap_or_default(),
                )
            }),
        )
    }

    pub(crate) fn document_move_layer(
        &mut self,
        document: i32,
        id: u32,
        [place, at]: [u32; 2],
    ) -> Result<i32, Code> {
        let place = place_from(place, at)?;
        self.edit(
            document,
            Box::new(move |doc| doc.move_layer(LayerId::new(id), place)),
        )
    }

    pub(crate) fn document_set_visible(
        &mut self,
        document: i32,
        id: u32,
        visible: u32,
    ) -> Result<i32, Code> {
        let visible = flag(visible)?;
        self.edit(
            document,
            Box::new(move |doc| doc.set_visible(LayerId::new(id), visible)),
        )
    }

    pub(crate) fn document_set_locked(
        &mut self,
        document: i32,
        id: u32,
        locked: u32,
    ) -> Result<i32, Code> {
        let locked = flag(locked)?;
        self.edit(
            document,
            Box::new(move |doc| doc.set_locked(LayerId::new(id), locked)),
        )
    }

    pub(crate) fn document_set_opacity(
        &mut self,
        document: i32,
        id: u32,
        opacity: u32,
    ) -> Result<i32, Code> {
        let opacity = u8::try_from(opacity).map_err(|_| Code::InvalidArgument)?;
        self.edit(
            document,
            Box::new(move |doc| doc.set_opacity(LayerId::new(id), opacity)),
        )
    }

    /// Sets the blend mode of a layer from its `.octo` number.
    pub(crate) fn document_set_blend_mode(
        &mut self,
        document: i32,
        id: u32,
        mode: u32,
    ) -> Result<i32, Code> {
        let mode = u8::try_from(mode)
            .ok()
            .and_then(BlendMode::from_octo)
            .ok_or(Code::InvalidArgument)?;
        self.edit(
            document,
            Box::new(move |doc| doc.set_blend_mode(LayerId::new(id), mode)),
        )
    }

    pub(crate) fn document_add_frame(&mut self, document: i32, index: u32) -> Result<i32, Code> {
        self.edit(document, Box::new(move |doc| doc.add_frame(index as usize)))
    }

    pub(crate) fn document_remove_frame(&mut self, document: i32, index: u32) -> Result<i32, Code> {
        self.edit(
            document,
            Box::new(move |doc| doc.remove_frame(index as usize)),
        )
    }

    pub(crate) fn document_move_frame(
        &mut self,
        document: i32,
        from: u32,
        to: u32,
    ) -> Result<i32, Code> {
        self.edit(
            document,
            Box::new(move |doc| doc.move_frame(from as usize, to as usize)),
        )
    }

    pub(crate) fn document_set_frame_duration(
        &mut self,
        document: i32,
        frame: u32,
        duration: u32,
    ) -> Result<i32, Code> {
        self.edit(
            document,
            Box::new(move |doc| doc.set_frame_duration(frame as usize, duration)),
        )
    }

    /// Writes the pixels at the start of the byte input into a rectangle of a layer in one
    /// frame: palette indices, one byte each, or RGBA, four bytes each, as `format` says.
    pub(crate) fn document_write(
        &mut self,
        document: i32,
        [id, frame]: [u32; 2],
        [x, y, width, height]: [u32; 4],
        format: PixelFormat,
    ) -> Result<i32, Code> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|len| len.checked_mul(format.bytes_per_pixel()))
            .ok_or(Code::InvalidArgument)?;
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        let (layer, frame) = (LayerId::new(id), frame as usize);
        self.edit_with_input(
            document,
            len,
            Box::new(move |doc, pixels| {
                if format == PixelFormat::Indexed {
                    doc.write_indexed(layer, frame, rect, pixels, None)
                } else {
                    doc.write_rgba(layer, frame, rect, pixels, None)
                }
            }),
        )
    }

    /// Replaces the palette with the first `colors` RGBA colors of the byte input.
    pub(crate) fn document_set_palette(&mut self, document: i32, colors: u32) -> Result<i32, Code> {
        let palette: Palette = self.input_palette(colors)?;
        self.edit(document, Box::new(move |doc| doc.set_palette(palette)))
    }

    pub(crate) fn document_resize_canvas(
        &mut self,
        document: i32,
        [width, height]: [u32; 2],
        [offset_x, offset_y]: [i32; 2],
    ) -> Result<i32, Code> {
        self.edit(
            document,
            Box::new(move |doc| doc.resize_canvas(width, height, offset_x, offset_y)),
        )
    }

    pub(crate) fn document_undo(&mut self, document: i32) -> Result<i32, Code> {
        self.step(document, false)
    }

    pub(crate) fn document_redo(&mut self, document: i32) -> Result<i32, Code> {
        self.step(document, true)
    }

    pub(crate) fn document_begin_step(&mut self, document: i32) -> Result<i32, Code> {
        self.objects.get_mut(document)?.document_mut()?.begin_step();
        Ok(0)
    }

    pub(crate) fn document_end_step(&mut self, document: i32) -> Result<i32, Code> {
        self.objects.get_mut(document)?.document_mut()?.end_step();
        Ok(0)
    }

    /// Returns 1 if two documents are equal, 0 if not.
    pub(crate) fn document_equals(&self, a: i32, b: i32) -> Result<i32, Code> {
        let (a, b) = (self.document(a)?, self.document(b)?);
        Ok(i32::from(a == b))
    }

    /// Reads an `.octo` file of version 1 or 2 from the first `len` bytes of the byte input,
    /// which is used up. `allow_draft` is 0 or 1. Puts the handles of the document and of its
    /// info into the word output and returns 2.
    pub(crate) fn octo_read(&mut self, len: u32, allow_draft: u32) -> Result<i32, Code> {
        let mut options = ReadOptions::default();
        options.allow_draft = flag(allow_draft)?;
        let input = std::mem::take(&mut self.input);
        let bytes = input.get(..len as usize).ok_or(Code::InvalidArgument)?;
        let file = octo::read(bytes, &options).map_err(|e| octo_fail(&mut self.output, &e))?;
        drop(input);
        let version = match &file {
            OctoFile::V1(..) => 1,
            // Version 2 is the only other version this library reads.
            _ => 2,
        };
        make_room_for_changes(&mut self.word_output)?;
        // Version 1 turns up to 65535 recent colors into a new list.
        room(1 << 20)?;
        let (doc, info) = file.into_parts();
        let document = self.objects.insert(Object::Document(doc))?;
        let info = match self.infos.insert(OctoInfo { version, info }) {
            Ok(info) => info,
            Err(code) => {
                // Leave nothing behind for a call that fails.
                let _ = self.objects.remove(document);
                return Err(code);
            }
        };
        put_words(
            &mut self.word_output,
            [document.cast_unsigned(), info.cast_unsigned()],
            2,
        )
    }

    /// Writes a document as a version 2 `.octo` file into the output and returns its
    /// length. `info` is the handle from [`Self::octo_read`], or 0 for none. `history` is 0
    /// to leave the history log out and 1 to keep it. Fails on an editor during a stroke, whose
    /// document holds a preview. While an editor records, its info gets the log first, see
    /// `State::info_to_write` in `editor.rs`.
    pub(crate) fn octo_write(
        &mut self,
        document: i32,
        info: i32,
        history: u32,
    ) -> Result<i32, Code> {
        #[cfg(feature = "editor")]
        let info = if self.is_editor(document) {
            self.info_to_write(document, info, flag(history)?)?
        } else {
            info
        };
        let object = self.objects.get(document)?;
        let keep = flag(history)?;
        let result = if info == 0 {
            object.write(&Info::default())
        } else {
            let info = &mut self.infos.get_mut(info)?.info;
            // The log only leaves for the call: a copy of the rest could run out of memory.
            let log = if keep { None } else { info.history.take() };
            let result = object.write(info);
            if log.is_some() {
                info.history = log;
            }
            result
        };
        self.output = result.map_err(|e| octo_fail(&mut self.output, &e))?;
        output_len(&self.output)
    }

    /// Returns the version of the file an info was read from, 1 or 2, plus 4 if it has a history
    /// log. One function for both keeps the module of documents small.
    pub(crate) fn octo_info_version(&self, info: i32) -> Result<i32, Code> {
        let OctoInfo { version, info } = self.infos.get(info)?;
        Ok(i32::from(*version) + 4 * i32::from(info.history.is_some()))
    }

    pub(crate) fn octo_info_free(&mut self, info: i32) -> Result<i32, Code> {
        self.infos.remove(info)?;
        #[cfg(feature = "editor")]
        self.unlink(info);
        Ok(0)
    }

    /// Undoes a step, or redoes one if `forward`.
    fn step(&mut self, document: i32, forward: bool) -> Result<i32, Code> {
        make_room_for_changes(&mut self.word_output)?;
        #[cfg(feature = "editor")]
        if self.is_editor(document) {
            return self.editor_step(document, forward);
        }
        let doc = self.objects.get_mut(document)?.document_mut()?;
        let result = if forward { doc.redo() } else { doc.undo() };
        changes(&mut self.word_output, &mut self.output, result)
    }

    /// Runs an edit on a document and puts its changes into the word output. On an editor it is
    /// [`State::editor_edit`].
    fn edit(&mut self, document: i32, edit: Edit) -> Result<i32, Code> {
        make_room_for_changes(&mut self.word_output)?;
        #[cfg(feature = "editor")]
        if self.is_editor(document) {
            return self.editor_edit(document, edit);
        }
        let doc = self.objects.get_mut(document)?.document_mut()?;
        changes(&mut self.word_output, &mut self.output, edit(doc))
    }

    /// Runs an edit with the first `len` bytes of the byte input, as [`Self::edit`] does. For
    /// an editor the edit takes the input with it, because it may have to wait.
    fn edit_with_input(&mut self, document: i32, len: usize, edit: InputEdit) -> Result<i32, Code> {
        #[cfg(feature = "editor")]
        if self.is_editor(document) {
            let input = self.take_input(len)?;
            return self.editor_edit(document, Box::new(move |doc| edit(doc, &input)));
        }
        let input = self.input.get(..len).ok_or(Code::InvalidArgument)?;
        make_room_for_changes(&mut self.word_output)?;
        let doc = self.objects.get_mut(document)?.document_mut()?;
        changes(&mut self.word_output, &mut self.output, edit(doc, input))
    }
}

/// The changes of an edit that may have changed everything.
pub(crate) const EVERYTHING: [Change; 5] = [
    Change::Layers,
    Change::Frames,
    Change::Canvas,
    Change::Palette,
    Change::ColorMode,
];

/// Makes room for [`EVERYTHING`] before an edit, so that afterwards it always fits.
fn make_room_for_changes(words: &mut Vec<u32>) -> Result<(), Code> {
    words.clear();
    reserve(words, EVERYTHING.len() * CHANGE_WORDS)
}

/// Puts the changes of a successful edit into `words`, or the message of an error into
/// `output`, as [`fail`] does.
fn changes(
    words: &mut Vec<u32>,
    output: &mut Vec<u8>,
    result: Result<Vec<Change>, DocumentError>,
) -> Result<i32, Code> {
    match result {
        // The edit is done, so it cannot fail any more. Without memory for the list, the
        // changes say to read and draw everything again.
        Ok(changes) => put_changes(words, &changes).or_else(|_| put_changes(words, &EVERYTHING)),
        Err(error) => Err(fail(output, &error)),
    }
}

/// Replaces `words` with the [`change_words`] of every change and returns the number of words.
fn put_changes(words: &mut Vec<u32>, changes: &[Change]) -> Result<i32, Code> {
    let len = changes.len().saturating_mul(CHANGE_WORDS);
    put_words(words, changes.iter().flat_map(change_words), len)
}

/// The seven words of a change: kind, layer, frame, x, y, width and height, 0 where a kind has
/// no such field. Kinds are 0 pixels, 1 cel, 2 layer, 3 layers, 4 frames, 5 canvas, 6 palette
/// and 7 color mode.
pub(crate) fn change_words(change: &Change) -> [u32; CHANGE_WORDS] {
    let frame_word = |frame: usize| u32::try_from(frame).unwrap_or(u32::MAX);
    match *change {
        Change::Pixels { layer, frame, rect } => [
            0,
            layer.get(),
            frame_word(frame),
            rect.x,
            rect.y,
            rect.width,
            rect.height,
        ],
        Change::Cel { layer, frame } => [1, layer.get(), frame_word(frame), 0, 0, 0, 0],
        Change::Layer(layer) => [2, layer.get(), 0, 0, 0, 0, 0],
        Change::Frames => [4, 0, 0, 0, 0, 0, 0],
        Change::Canvas => [5, 0, 0, 0, 0, 0, 0],
        Change::Palette => [6, 0, 0, 0, 0, 0, 0],
        Change::ColorMode => [7, 0, 0, 0, 0, 0, 0],
        // `Layers` and any kind a later core adds: redraw everything.
        _ => [3, 0, 0, 0, 0, 0, 0],
    }
}

/// Replaces `words` and `bytes` with the layers in the format of
/// [`State::document_layers`] and returns the number of words.
fn put_layers(words: &mut Vec<u32>, bytes: &mut Vec<u8>, layers: &[&Layer]) -> Result<i32, Code> {
    let word_len = layers.iter().fold(0usize, |sum, layer| {
        sum.saturating_add(LAYER_WORDS + layer.children().len())
    });
    let byte_len = layers
        .iter()
        .fold(0usize, |sum, layer| sum.saturating_add(layer.name().len()));
    words.clear();
    words
        .try_reserve_exact(word_len)
        .map_err(|_| Code::OutOfMemory)?;
    bytes.clear();
    bytes
        .try_reserve_exact(byte_len)
        .map_err(|_| Code::OutOfMemory)?;
    for layer in layers {
        let kind = match layer.format() {
            Some(PixelFormat::Indexed) => 0,
            // RGBA, the only other pixel format.
            Some(_) => 1,
            None => 2,
        };
        let flags = u32::from(layer.visible()) | (u32::from(layer.locked()) << 1);
        let children = layer.children();
        let name = layer.name().as_bytes();
        words.extend_from_slice(&[
            layer.id().get(),
            layer.parent().map_or(0, LayerId::get),
            kind,
            flags,
            u32::from(layer.opacity()),
            u32::from(layer.blend_mode().octo()),
            u32::try_from(children.len()).map_err(|_| Code::OutOfMemory)?,
            u32::try_from(name.len()).map_err(|_| Code::OutOfMemory)?,
        ]);
        words.extend(children.iter().map(|child| child.get()));
        bytes.extend_from_slice(name);
    }
    output_len(words)
}

/// The layer with id `id`, or [`DocumentError::UnknownLayer`].
fn layer(doc: &Document, id: u32) -> Result<&Layer, DocumentError> {
    let id = LayerId::new(id);
    doc.layer(id).ok_or(DocumentError::UnknownLayer(id))
}

/// `frame` as an index, or [`DocumentError::FrameOutOfRange`] if the document does not have
/// it.
fn frame_in(doc: &Document, frame: u32) -> Result<usize, DocumentError> {
    let (frame, count) = (frame as usize, doc.frame_count());
    if frame < count {
        Ok(frame)
    } else {
        Err(DocumentError::FrameOutOfRange { frame, count })
    }
}

/// The first `len` bytes of `input` as UTF-8 text.
pub(crate) fn text(input: &[u8], len: u32) -> Result<&str, Code> {
    let bytes = input.get(..len as usize).ok_or(Code::InvalidArgument)?;
    std::str::from_utf8(bytes).map_err(|_| Code::InvalidArgument)
}

/// 0 for false, 1 for true.
pub(crate) fn flag(value: u32) -> Result<bool, Code> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Code::InvalidArgument),
    }
}

/// 0 for indexed, 1 for RGBA.
fn color_mode_from(code: u32) -> Result<PixelFormat, Code> {
    match code {
        0 => Ok(PixelFormat::Indexed),
        1 => Ok(PixelFormat::Rgba),
        _ => Err(Code::InvalidArgument),
    }
}

/// A palette index from 0 to 255, or [`NO_TRANSPARENT_INDEX`] for none.
fn transparent_from(index: u32) -> Result<Option<u8>, Code> {
    if index == NO_TRANSPARENT_INDEX {
        return Ok(None);
    }
    u8::try_from(index)
        .map(Some)
        .map_err(|_| Code::InvalidArgument)
}

/// Where a layer goes: 0 on top of the root list, 1 above, 2 below and 3 inside the layer
/// `id`, which 0 ignores.
pub(crate) fn place_from(code: u32, id: u32) -> Result<Place, Code> {
    let id = LayerId::new(id);
    match code {
        0 => Ok(Place::Top),
        1 => Ok(Place::Above(id)),
        2 => Ok(Place::Below(id)),
        3 => Ok(Place::Inside(id)),
        _ => Err(Code::InvalidArgument),
    }
}

/// Returns the code of a document error and, for the codes from -9 down, puts its message
/// into `output`.
fn fail(output: &mut Vec<u8>, error: &DocumentError) -> Code {
    with_message(output, document_code(error), error)
}

/// Returns the code of an `.octo` error and, for the codes from -9 down, puts its message
/// into `output`.
fn octo_fail(output: &mut Vec<u8>, error: &OctoError) -> Code {
    with_message(output, octo_code(error), error)
}

pub(crate) fn with_message(
    output: &mut Vec<u8>,
    code: Code,
    error: &dyn std::fmt::Display,
) -> Code {
    if let Some(text) = message(code, error) {
        *output = text.into_bytes();
    }
    code
}

/// The message of an error, for the codes from -9 down that carry one.
pub(crate) fn message(code: Code, error: &dyn std::fmt::Display) -> Option<String> {
    ((code as i32) <= Code::UnknownLayer as i32).then(|| error.to_string())
}

/// The code of a document error (section 4 of the bindings spec).
pub(crate) fn document_code(error: &DocumentError) -> Code {
    match error {
        DocumentError::UnknownLayer(_) => Code::UnknownLayer,
        DocumentError::NotPixelLayer(_) => Code::NotPixelLayer,
        DocumentError::Locked(_) => Code::Locked,
        DocumentError::FrameOutOfRange { .. } => Code::FrameOutOfRange,
        DocumentError::InvalidMove(_) => Code::InvalidMove,
        DocumentError::TooDeep => Code::TooDeep,
        DocumentError::LastFrame => Code::LastFrame,
        DocumentError::FormatMismatch { .. } => Code::FormatMismatch,
        DocumentError::NoTransparentIndex => Code::NoTransparentIndex,
        DocumentError::IdsExhausted => Code::Limit,
        DocumentError::RectOutOfBounds(_) | DocumentError::PositionOutOfRange => Code::OutOfBounds,
        DocumentError::IndexOutOfPalette { .. } => Code::IndexOutOfPalette,
        DocumentError::Buffer(error) => error.clone().into(),
        // Sizes and durations, and errors of operations the bindings do not offer.
        _ => Code::InvalidArgument,
    }
}

/// The code of an `.octo` error (section 4 of the bindings spec).
pub(crate) fn octo_code(error: &OctoError) -> Code {
    match error {
        OctoError::Document(error) => document_code(error),
        OctoError::Png(PngError::Buffer(error)) => error.clone().into(),
        OctoError::TooDeep => Code::TooDeep,
        OctoError::Draft => Code::Draft,
        OctoError::Limit(_) => Code::Limit,
        OctoError::OutOfMemory => Code::OutOfMemory,
        OctoError::UnsupportedVersion(_)
        | OctoError::UnknownCriticalChunk(_)
        | OctoError::UnsupportedValue { .. }
        | OctoError::Unsupported(_) => Code::UnsupportedOcto,
        // Errors of version 1 writing, which the bindings do not offer.
        OctoError::NoLayers
        | OctoError::TooManyFrames { .. }
        | OctoError::IndexedLayer(_)
        | OctoError::CelOpacity(_)
        | OctoError::BlendMode(_)
        | OctoError::OffCanvas(_) => Code::InvalidArgument,
        _ => Code::InvalidOcto,
    }
}

#[cfg(test)]
mod tests {
    use octobit_core::BufferError;
    use octobit_core::octo::Limit;

    use super::*;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    fn set_input(state: &mut State, bytes: &[u8]) {
        state.input(bytes.len() as u32).unwrap();
        state.input.copy_from_slice(bytes);
    }

    /// A state with an 8x8 document of three colors, transparent index 0.
    fn state_with_document() -> (State, i32) {
        let mut state = State::new();
        set_input(&mut state, &[[0; 4], RED, BLUE].concat());
        let doc = state.document_with_palette(8, 8, 3, 0).unwrap();
        (state, doc)
    }

    fn add_layer(state: &mut State, doc: i32, name: &str, kind: u32, place: [u32; 2]) -> u32 {
        set_input(state, name.as_bytes());
        assert_eq!(
            state.document_add_layer(doc, kind, place, name.len() as u32),
            Ok(1)
        );
        state.word_output[0]
    }

    fn message(state: &State) -> String {
        String::from_utf8(state.output.clone()).unwrap()
    }

    #[test]
    fn every_document_error_has_its_code() {
        let id = LayerId::new(3);
        let rect = Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let cases = [
            (DocumentError::UnknownLayer(id), Code::UnknownLayer),
            (DocumentError::NotPixelLayer(id), Code::NotPixelLayer),
            (DocumentError::Locked(id), Code::Locked),
            (
                DocumentError::FrameOutOfRange { frame: 2, count: 1 },
                Code::FrameOutOfRange,
            ),
            (DocumentError::RectOutOfBounds(rect), Code::OutOfBounds),
            (DocumentError::InvalidMove(id), Code::InvalidMove),
            (DocumentError::TooDeep, Code::TooDeep),
            (DocumentError::LastFrame, Code::LastFrame),
            (DocumentError::InvalidSelection, Code::InvalidArgument),
            (DocumentError::NothingBelow(id), Code::InvalidArgument),
            (
                DocumentError::Buffer(BufferError::TooLarge {
                    width: 1,
                    height: 1,
                }),
                Code::OutOfMemory,
            ),
            (
                DocumentError::Buffer(BufferError::LengthMismatch {
                    expected: 4,
                    actual: 3,
                }),
                Code::InvalidArgument,
            ),
            (DocumentError::IdsExhausted, Code::Limit),
            (
                DocumentError::FormatMismatch {
                    layer: id,
                    format: PixelFormat::Rgba,
                },
                Code::FormatMismatch,
            ),
            (
                DocumentError::IndexOutOfPalette {
                    index: 4,
                    colors: 2,
                },
                Code::IndexOutOfPalette,
            ),
            (
                DocumentError::NoCel {
                    layer: id,
                    frame: 0,
                },
                Code::InvalidArgument,
            ),
            (DocumentError::NoTransparentIndex, Code::NoTransparentIndex),
            (DocumentError::PositionOutOfRange, Code::OutOfBounds),
            (DocumentError::IndexedBlend(id), Code::InvalidArgument),
            (
                DocumentError::CanvasSize {
                    width: 0,
                    height: 1,
                },
                Code::InvalidArgument,
            ),
            (DocumentError::InvalidDuration(0), Code::InvalidArgument),
        ];
        for (error, code) in cases {
            assert_eq!(document_code(&error), code, "{error:?}");
            assert_eq!(octo_code(&OctoError::Document(error.clone())), code);
            // Only the codes from -9 down carry a message.
            let mut output = b"old".to_vec();
            fail(&mut output, &error);
            let expected = if (code as i32) <= -9 {
                error.to_string().into_bytes()
            } else {
                b"old".to_vec()
            };
            assert_eq!(output, expected, "{error:?}");
        }
    }

    #[test]
    fn every_octo_error_has_its_code() {
        let tag = *b"teST";
        let invalid = [
            OctoError::NotOcto,
            OctoError::Truncated,
            OctoError::Gzip("bad".into()),
            OctoError::Json("bad".into()),
            OctoError::DuplicateLayerId("a".into()),
            OctoError::InvalidBlobId,
            OctoError::DuplicateBlob("a".into()),
            OctoError::UnknownBlob("a".into()),
            OctoError::BlobSize {
                id: "a".into(),
                width: 1,
                height: 1,
            },
            OctoError::Png(PngError::NotIndexed),
            OctoError::InvalidChunkType(tag),
            OctoError::Crc(tag),
            OctoError::Zlib(tag),
            OctoError::ChunkOrder(tag),
            OctoError::InvalidId(0),
            OctoError::BadReference { chunk: tag, id: 9 },
            OctoError::Malformed {
                chunk: tag,
                reason: "short",
            },
        ];
        let unsupported = [
            OctoError::UnsupportedVersion(3),
            OctoError::UnknownCriticalChunk(tag),
            OctoError::UnsupportedValue {
                chunk: tag,
                field: "blend mode",
                value: 99,
            },
            OctoError::Unsupported("tilesets"),
        ];
        let v1_writes = [
            OctoError::NoLayers,
            OctoError::TooManyFrames { frames: 2 },
            OctoError::IndexedLayer(LayerId::new(2)),
            OctoError::CelOpacity(LayerId::new(2)),
            OctoError::BlendMode(LayerId::new(2)),
            OctoError::OffCanvas(LayerId::new(2)),
        ];
        let memory = BufferError::TooLarge {
            width: 9,
            height: 9,
        };
        let cases = invalid
            .into_iter()
            .map(|e| (e, Code::InvalidOcto))
            .chain(unsupported.into_iter().map(|e| (e, Code::UnsupportedOcto)))
            .chain(v1_writes.into_iter().map(|e| (e, Code::InvalidArgument)))
            .chain([
                (OctoError::Png(PngError::Buffer(memory)), Code::OutOfMemory),
                (OctoError::TooDeep, Code::TooDeep),
                (OctoError::Draft, Code::Draft),
                (OctoError::Limit(Limit::Layers), Code::Limit),
            ]);
        for (error, code) in cases {
            assert_eq!(octo_code(&error), code, "{error:?}");
            let mut output = Vec::new();
            assert_eq!(octo_fail(&mut output, &error), code);
            assert_eq!(output.is_empty(), (code as i32) > -9, "{error:?}");
        }
    }

    #[test]
    fn layers_come_depth_first_with_names_after_each_other() {
        let (mut state, doc) = state_with_document();
        let ink = add_layer(&mut state, doc, "ink", 0, [0, 0]);
        let group = add_layer(&mut state, doc, "fx", 2, [0, 0]);
        let glow = add_layer(&mut state, doc, "glöw", 1, [3, group]);
        state.document_set_locked(doc, glow, 1).unwrap();
        state.document_set_visible(doc, ink, 0).unwrap();
        state.document_set_blend_mode(doc, group, 1).unwrap();

        assert_eq!(state.document_layers(doc), Ok(8 + 9 + 8));
        assert_eq!(
            state.word_output,
            [
                [ink, 0, 0, 0, 255, 0, 0, 3].as_slice(),
                &[group, 0, 2, 1, 255, 1, 1, 2, glow],
                &[glow, group, 1, 3, 255, 0, 0, 5],
            ]
            .concat()
        );
        assert_eq!(message(&state), "inkfxglöw");

        assert_eq!(state.document_layer(doc, glow), Ok(8));
        assert_eq!(state.word_output, [glow, group, 1, 3, 255, 0, 0, 5]);
        assert_eq!(state.document_layer(doc, 99), Err(Code::UnknownLayer));
        assert_eq!(message(&state), "no layer has id 99");
    }

    #[test]
    fn edits_return_changes_as_seven_words() {
        let (mut state, doc) = state_with_document();
        let ink = add_layer(&mut state, doc, "ink", 0, [0, 0]);
        set_input(&mut state, &[1, 2]);
        assert_eq!(
            state.document_write(doc, [ink, 0], [1, 2, 2, 1], PixelFormat::Indexed),
            Ok(14)
        );
        assert_eq!(
            state.word_output,
            [1, ink, 0, 0, 0, 0, 0, 0, ink, 0, 1, 2, 2, 1]
        );
        assert_eq!(state.document_set_opacity(doc, ink, 128), Ok(7));
        assert_eq!(state.word_output, [2, ink, 0, 0, 0, 0, 0]);
        // A no-op returns no change.
        assert_eq!(state.document_set_opacity(doc, ink, 128), Ok(0));
        assert_eq!(
            state.document_set_opacity(doc, ink, 256),
            Err(Code::InvalidArgument)
        );
        assert_eq!(state.document_set_blend_mode(doc, ink, 8), Ok(7));
        assert_eq!(state.word_output, [2, ink, 0, 0, 0, 0, 0]);
        assert_eq!(state.document_set_blend_mode(doc, ink, 8), Ok(0));
        // Reserved, unknown and too large values.
        for mode in [6, 64, 200, 256 + 8] {
            assert_eq!(
                state.document_set_blend_mode(doc, ink, mode),
                Err(Code::InvalidArgument)
            );
        }
        assert_eq!(state.document_layer(doc, ink), Ok(8));
        assert_eq!(state.word_output, [ink, 0, 0, 1, 128, 8, 0, 3]);
        assert_eq!(state.document_add_frame(doc, 1), Ok(7));
        assert_eq!(state.word_output, [4, 0, 0, 0, 0, 0, 0]);
        assert_eq!(state.document_undo(doc), Ok(7));
        assert_eq!(state.document_remove_layer(doc, ink), Ok(7));
        assert_eq!(state.word_output, [3, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn every_blend_mode_goes_through_by_its_number() {
        let (mut state, doc) = state_with_document();
        let ink = add_layer(&mut state, doc, "ink", 0, [0, 0]);
        for &mode in BlendMode::ALL {
            let number = u32::from(mode.octo());
            state.document_set_blend_mode(doc, ink, number).unwrap();
            assert_eq!(state.document_layer(doc, ink), Ok(8));
            assert_eq!(state.word_output[5], number);
        }
    }

    #[test]
    fn cels_and_composites_are_views() {
        let (mut state, doc) = state_with_document();
        let ink = add_layer(&mut state, doc, "ink", 0, [0, 0]);
        assert_eq!(state.document_cel(doc, ink, 0), Ok(0));
        set_input(&mut state, &[1, 2]);
        state
            .document_write(doc, [ink, 0], [1, 2, 2, 1], PixelFormat::Indexed)
            .unwrap();

        assert_eq!(state.document_cel(doc, ink, 0), Ok(7));
        let image = {
            let layer = state.document(doc).unwrap().layer(LayerId::new(ink));
            layer.unwrap().cel(0).unwrap().image().bytes().to_vec()
        };
        assert_eq!(image, [1, 2]);
        assert_eq!(state.word_output[..6], [1, 2, 2, 1, 255, 1]);
        assert_ne!(state.word_output[6], 0);
        assert_eq!(state.document_cel(doc, ink, 1), Err(Code::FrameOutOfRange));
        assert_eq!(state.document_cel(doc, 7, 0), Err(Code::UnknownLayer));

        assert_eq!(state.document_composite(doc, 0, [0, 2, 4, 1]), Ok(16));
        let picture = state.picture.as_ref().unwrap().1.as_bytes();
        assert_eq!(state.word_output, [address(picture)]);
        assert_eq!(picture, [[0; 4], RED, BLUE, [0; 4]].concat());
        assert_eq!(
            state.document_composite(doc, 0, [0, 0, 0, 1]),
            Err(Code::OutOfBounds)
        );
        assert!(state.picture.is_none());
        assert_eq!(
            state.document_composite(doc, 1, [0, 0, 1, 1]),
            Err(Code::FrameOutOfRange)
        );
    }

    #[test]
    fn freeing_a_document_frees_its_composite() {
        let (mut state, doc) = state_with_document();
        let other = state.document_new(2, 2, 0).unwrap();
        assert_eq!(state.document_composite(doc, 0, [0, 0, 4, 4]), Ok(64));
        assert_eq!(state.document_free(other), Ok(0));
        assert!(state.picture.is_some());
        assert_eq!(state.document_free(doc), Ok(0));
        assert!(state.picture.is_none());
        assert_eq!(state.document_free(doc), Err(Code::InvalidHandle));
    }

    #[test]
    fn negative_cel_positions_cross_as_twos_complement() {
        let (mut state, doc) = state_with_document();
        let ink = add_layer(&mut state, doc, "ink", 0, [0, 0]);
        set_input(&mut state, &[1]);
        state
            .document_write(doc, [ink, 0], [0, 0, 1, 1], PixelFormat::Indexed)
            .unwrap();
        state.document_resize_canvas(doc, [8, 8], [-3, -1]).unwrap();
        assert_eq!(state.document_cel(doc, ink, 0), Ok(7));
        assert_eq!(state.word_output[..2], [(-3i32).cast_unsigned(), u32::MAX]);
    }

    #[test]
    fn octo_files_round_trip_with_their_info() {
        let (mut state, doc) = state_with_document();
        let ink = add_layer(&mut state, doc, "ink", 1, [0, 0]);
        set_input(&mut state, &RED);
        state
            .document_write(doc, [ink, 0], [3, 3, 1, 1], PixelFormat::Rgba)
            .unwrap();
        let len = state.octo_write(doc, 0, 1).unwrap();
        let file = state.output.clone();
        assert_eq!(file.len(), len as usize);

        set_input(&mut state, &file);
        assert_eq!(state.octo_read(len as u32, 0), Err(Code::Draft));
        assert_eq!(
            message(&state),
            "the .octo file is a draft, and drafts are not allowed"
        );
        set_input(&mut state, &file);
        assert_eq!(state.octo_read(len as u32, 1), Ok(2));
        let [copy, info] = [state.word_output[0], state.word_output[1]].map(u32::cast_signed);
        assert_eq!(state.document_equals(doc, copy), Ok(1));
        assert_eq!(state.octo_info_version(info), Ok(2));
        assert_eq!(state.octo_write(copy, info, 1), Ok(len));
        assert_eq!(state.output, file);

        assert_eq!(state.octo_info_free(info), Ok(0));
        assert_eq!(state.octo_info_version(info), Err(Code::InvalidHandle));
        assert_eq!(state.octo_write(copy, info, 1), Err(Code::InvalidHandle));
        assert_eq!(state.octo_write(copy, 0, 2), Err(Code::InvalidArgument));
        // The input was used up.
        assert_eq!(state.octo_read(len as u32, 1), Err(Code::InvalidArgument));
        set_input(&mut state, b"hello");
        assert_eq!(state.octo_read(5, 1), Err(Code::InvalidOcto));
        assert_eq!(state.octo_read(0, 2), Err(Code::InvalidArgument));
    }

    #[test]
    fn version_1_files_read_as_version_1() {
        let mut doc = Document::new(4, 4).unwrap();
        doc.set_color_mode(PixelFormat::Rgba);
        doc.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap();
        let file = octo::write_v1(&doc, &octo::V1Info::default()).unwrap();

        let mut state = State::new();
        set_input(&mut state, &file);
        assert_eq!(state.octo_read(file.len() as u32, 0), Ok(2));
        let info = state.word_output[1].cast_signed();
        assert_eq!(state.octo_info_version(info), Ok(1));
    }

    #[test]
    fn creation_checks_its_arguments() {
        let mut state = State::new();
        let rgba = state.document_new(4, 4, 1).unwrap();
        let doc = state.document(rgba).unwrap();
        assert_eq!(doc.color_mode(), PixelFormat::Rgba);
        assert!(!doc.can_undo());
        assert_eq!(state.document_new(4, 4, 2), Err(Code::InvalidArgument));
        assert_eq!(state.document_new(0, 4, 0), Err(Code::InvalidArgument));

        set_input(&mut state, &RED);
        assert_eq!(
            state.document_with_palette(4, 4, 1, 1),
            Err(Code::IndexOutOfPalette)
        );
        assert_eq!(
            state.document_with_palette(4, 4, 1, 257),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.document_with_palette(4, 4, 0, 256),
            Err(Code::InvalidPalette)
        );
        let opaque = state.document_with_palette(4, 4, 1, 256).unwrap();
        assert_eq!(state.document(opaque).unwrap().transparent_index(), None);
    }

    #[test]
    fn bad_handles_places_and_flags_are_errors() {
        let (mut state, doc) = state_with_document();
        let ink = add_layer(&mut state, doc, "ink", 0, [0, 0]);
        set_input(&mut state, b"x");
        assert_eq!(
            state.document_add_layer(doc, 3, [0, 0], 1),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.document_add_layer(doc, 0, [4, ink], 1),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.document_add_layer(doc, 0, [1, 0], 1),
            Err(Code::UnknownLayer)
        );
        assert_eq!(
            state.document_add_layer(doc, 0, [0, 0], 2),
            Err(Code::InvalidArgument)
        );
        set_input(&mut state, &[0xff]);
        assert_eq!(
            state.document_rename_layer(doc, ink, 1),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.document_set_visible(doc, ink, 2),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.document_move_layer(doc, ink, [3, ink]),
            Err(Code::InvalidMove)
        );
        // A write longer than the input.
        assert_eq!(
            state.document_write(doc, [ink, 0], [0, 0, 2, 2], PixelFormat::Indexed),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.document_write(doc, [ink, 0], [0, 0, u32::MAX, u32::MAX], PixelFormat::Rgba),
            Err(Code::InvalidArgument)
        );

        assert_eq!(state.document_free(doc), Ok(0));
        assert_eq!(state.document_free(doc), Err(Code::InvalidHandle));
        assert_eq!(state.document_layers(doc), Err(Code::InvalidHandle));
        assert_eq!(state.document_undo(doc), Err(Code::InvalidHandle));
        assert_eq!(state.document_equals(doc, doc), Err(Code::InvalidHandle));
        assert_eq!(state.octo_write(doc, 0, 1), Err(Code::InvalidHandle));
    }
}
