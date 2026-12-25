//! Entries of the log and their bytes (spec/octo.md, section 6.2).

use super::super::container::{Fields, Out};
use super::super::read::{
    format, read_cel, read_layer, read_mode, read_palette, read_props, read_shape,
};
use super::super::tag::HIST;
use super::super::write::{
    format_code, write_cel, write_layer, write_mode, write_palette, write_props, write_shape,
};
use super::super::{Grid, Info, MAX_IMAGE_PIXELS};
use super::{HistoryFault, StateHash, caps};
use crate::document::{CelData, Props};
use crate::memory::{self, push};
use crate::octo::{Limit, OctoError};
use crate::{Document, DocumentError, Image, ImageId, LayerId, Palette, PixelFormat, Rect};

/// Most edits of one step, 1 Mi.
const MAX_EDITS: usize = 1 << 20;

const ENTRY_SESSION: u8 = 0;
pub(super) const ENTRY_STEP: u8 = 1;
const ENTRY_UNDO: u8 = 2;
const ENTRY_REDO: u8 = 3;
pub(super) const ENTRY_CHECKPOINT: u8 = 4;
pub(super) const ENTRY_GAP: u8 = 5;
pub(super) const ENTRY_REOPENED: u8 = 6;
/// Entries of this kind and above never change the document, so a reader skips those it
/// does not know.
pub(super) const FIRST_NOTE: u8 = 128;

/// One entry of a history log.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Entry {
    /// A session starts. It runs from creating or opening the document to closing it. Always
    /// the first entry of a segment.
    Session(Session),
    /// One user action, such as a stroke or a layer move.
    Step(Step),
    /// Undoes the newest step that is not undone.
    Undo,
    /// Redoes the step that was undone last.
    Redo,
    /// The state of the document after the previous entry. The last entry of a session.
    Checkpoint(StateHash),
    /// Something changed the document here that is not in the log. The keyframe that
    /// follows has this state.
    Gap(StateHash),
    /// The document was saved and read again, and the log goes on with it. A file crops
    /// images to their visible pixels and leaves out cels without one, so from here on the
    /// document is like that, and there is nothing to undo. The state is the same as before,
    /// so its hash is that of the last checkpoint.
    Reopened(StateHash),
}

/// The start of a session in a history log.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Session {
    /// The version of octo-lib that recorded the session, for example `0.8.0`. At most
    /// 64 KiB.
    pub engine: String,
    /// The program that recorded the session, empty if it does not say. At most 64 KiB.
    pub software: String,
    /// When the session started in Unix milliseconds, 0 unless the user turned timing on.
    pub start: u64,
}

impl Default for Session {
    /// The version of this library, no program and no time.
    fn default() -> Self {
        Self {
            engine: env!("CARGO_PKG_VERSION").to_owned(),
            software: String::new(),
            start: 0,
        }
    }
}

/// One user action in a history log.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Step {
    /// Milliseconds since the previous step, 0 unless the user turned timing on.
    pub delay: u32,
    /// What made the step.
    pub source: Source,
    /// The id of the tool, for example `pencil`, empty when no tool made the step. At most
    /// 64 KiB.
    pub tool: String,
    /// What the step changed, in order. At most 1 Mi edits.
    pub edits: Vec<Edit>,
}

impl Step {
    pub(super) fn new(source: Source, edits: Vec<Edit>) -> Self {
        Self {
            delay: 0,
            source,
            tool: String::new(),
            edits,
        }
    }
}

/// What made a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Source {
    /// A tool in the user's hand.
    Tool,
    /// An import or paste.
    Import,
    /// An algorithm of the library, such as dithering.
    Generated,
    /// A script or a call of the library.
    Script,
    /// History compaction, which rewrites steps.
    Compaction,
    /// An undo or redo written as a step, because [`Entry::Undo`] cannot reach the step it
    /// takes back.
    Undo,
    /// A source that a later version of the format defines, by its number.
    Unknown(u8),
}

/// One change of the document inside a [`Step`]. Edits hold results, never the call of an
/// algorithm, so a log replays the same on every version of the library.
///
/// A [`Recorder`](super::Recorder) makes them, and a [`Replay`](super::Replay) applies them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit(pub(super) Op);

/// What an [`Edit`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Op {
    /// Changes pixels of an image, so of every cel that shows it.
    Pixels {
        image: ImageId,
        /// The changed rectangle in the image's own coordinates.
        rect: Rect,
        /// The old bytes of the rectangle XOR the new ones, row by row. Only the replay
        /// knows how many bytes a pixel has; what follows them is from a later version.
        delta: Vec<u8>,
    },
    SetLayer {
        layer: LayerId,
        props: Props,
    },
    /// Adds a layer without cels.
    AddLayer {
        layer: LayerId,
        parent: Option<LayerId>,
        /// The place in the parent's list, 0 at the bottom.
        index: usize,
        /// The pixel format, or `None` for a group.
        format: Option<PixelFormat>,
        props: Props,
    },
    /// Removes a layer with its children and their cels.
    RemoveLayer {
        layer: LayerId,
    },
    /// Moves a layer with its children.
    MoveLayer {
        layer: LayerId,
        parent: Option<LayerId>,
        /// The place in the parent's list, counted without the layer itself.
        index: usize,
    },
    /// Inserts a frame without cels.
    InsertFrame {
        index: usize,
        duration: u32,
    },
    /// Removes a frame and its cels.
    RemoveFrame {
        index: usize,
    },
    /// Moves a frame and its cels.
    MoveFrame {
        from: usize,
        /// The index it ends up at.
        to: usize,
    },
    SetFrameDuration {
        frame: usize,
        duration: u32,
    },
    /// Sets the canvas size and moves every cel by (`dx`, `dy`).
    ResizeCanvas {
        width: u32,
        height: u32,
        dx: i32,
        dy: i32,
    },
    /// Adds the cel of a layer in a frame or replaces it. The image is one the layer already
    /// shows, or one added earlier in the step.
    SetCel {
        layer: LayerId,
        frame: usize,
        cel: CelData,
    },
    RemoveCel {
        cel: u32,
    },
    /// Adds an image. A later edit of the same step must show it in a cel.
    AddImage {
        image: ImageId,
        pixels: Image,
    },
    /// Grows or crops an image to a rectangle in its old coordinates and moves the cels
    /// that show it, so its pixels stay where they are on the canvas.
    ResizeImage {
        image: ImageId,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    /// Replaces the palette.
    SetPalette {
        id: u32,
        name: String,
        palette: Palette,
        color_names: Vec<Option<String>>,
    },
    /// Sets the fields of `HEAD` that are neither a size nor an id.
    SetHeader {
        color_mode: PixelFormat,
        transparent: Option<u8>,
        pixel_width: u8,
        pixel_height: u8,
        grid: Grid,
        name: String,
    },
    /// An edit of a later version, kept as it is stored. A replay skips it if its op says
    /// that it leaves the picture alone, and stops otherwise.
    Unknown {
        op: u16,
        body: Vec<u8>,
    },
}

/// Ops from here on never change the critical chunks, so a reader skips those it does not
/// know.
pub(super) const FIRST_SKIPPED_OP: u16 = 0x8000;

impl Edit {
    /// Returns the edit that sets the palette, its name and its color names to those of a
    /// document and its info.
    pub(super) fn set_palette(doc: &Document, info: &Info) -> Self {
        Self(Op::SetPalette {
            id: doc.model().palette_id,
            name: info.palette_name.clone(),
            palette: doc.palette().clone(),
            color_names: info.color_names.clone(),
        })
    }

    /// Returns the edit that sets the color mode, transparent index, pixel shape, grid and
    /// name to those of a document and its info.
    pub(super) fn set_header(doc: &Document, info: &Info) -> Self {
        Self::header(doc.color_mode(), doc.transparent_index(), info)
    }

    pub(super) fn header(color_mode: PixelFormat, transparent: Option<u8>, info: &Info) -> Self {
        Self(Op::SetHeader {
            color_mode,
            transparent,
            pixel_width: info.pixel_width,
            pixel_height: info.pixel_height,
            grid: info.grid,
            name: info.name.clone(),
        })
    }
}

impl Source {
    /// The known sources; the index is the number in the file.
    const ALL: [Self; 6] = [
        Self::Tool,
        Self::Import,
        Self::Generated,
        Self::Script,
        Self::Compaction,
        Self::Undo,
    ];

    fn number(self) -> u8 {
        match self {
            Self::Tool => 0,
            Self::Import => 1,
            Self::Generated => 2,
            Self::Script => 3,
            Self::Compaction => 4,
            Self::Undo => 5,
            Self::Unknown(number) => number,
        }
    }
}

impl Entry {
    /// Writes the entry: its kind, the length of its body and the body.
    pub(super) fn write(&self, out: &mut Out) -> Result<(), OctoError> {
        out.reserve(0)?;
        out.u8(match self {
            Self::Session(_) => ENTRY_SESSION,
            Self::Step(_) => ENTRY_STEP,
            Self::Undo => ENTRY_UNDO,
            Self::Redo => ENTRY_REDO,
            Self::Checkpoint(_) => ENTRY_CHECKPOINT,
            Self::Gap(_) => ENTRY_GAP,
            Self::Reopened(_) => ENTRY_REOPENED,
        });
        out.framed(|out| {
            match self {
                Self::Session(session) => {
                    out.name(&session.engine)?;
                    out.name(&session.software)?;
                    out.u64(session.start);
                }
                Self::Step(step) => step.write(out)?,
                Self::Undo | Self::Redo => {}
                Self::Checkpoint(hash) | Self::Gap(hash) | Self::Reopened(hash) => {
                    hash.write(out);
                }
            }
            Ok(())
        })
    }

    /// Reads the body of an entry. Bytes past the known fields belong to a later minor
    /// version and are ignored.
    pub(super) fn read(kind: u8, body: &[u8]) -> Result<Self, HistoryFault> {
        // Strings take no more room than the body, which its segment limits.
        let f = &mut Fields::new(HIST, body).with_strings(body.len());
        Ok(match kind {
            ENTRY_SESSION => Self::Session(Session {
                engine: f.name()?,
                software: f.name()?,
                start: f.u64()?,
            }),
            ENTRY_STEP => Self::Step(Step::read(f)?),
            ENTRY_UNDO => Self::Undo,
            ENTRY_REDO => Self::Redo,
            ENTRY_CHECKPOINT => Self::Checkpoint(StateHash::read(f)?),
            ENTRY_GAP => Self::Gap(StateHash::read(f)?),
            ENTRY_REOPENED => Self::Reopened(StateHash::read(f)?),
            kind => return Err(HistoryFault::UnknownEntry(kind)),
        })
    }
}

impl Step {
    fn write(&self, out: &mut Out) -> Result<(), OctoError> {
        out.u32(self.delay);
        out.u8(self.source.number());
        out.name(&self.tool)?;
        if self.edits.len() > MAX_EDITS {
            return Err(OctoError::Limit(Limit::StepEdits));
        }
        out.count(self.edits.len())?;
        for edit in &self.edits {
            // The fields of an edit take at most 44 bytes, besides those with a length.
            out.reserve(0)?;
            out.u16(edit.0.number());
            out.framed(|out| edit.0.write(out))?;
            if out.bytes.len() > caps().segment {
                return Err(OctoError::Limit(Limit::HistorySegment));
            }
        }
        Ok(())
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, HistoryFault> {
        let delay = f.u32()?;
        let number = f.u8()?;
        let known = Source::ALL.get(usize::from(number));
        let source = known.copied().unwrap_or(Source::Unknown(number));
        let tool = f.name()?;
        // The smallest edit is an op and a length.
        let count = f.count(6, MAX_EDITS, Limit::StepEdits)?;
        let mut edits = Vec::new();
        for _ in 0..count {
            let op = f.u16()?;
            let len = f.u32()? as usize;
            let body = f.take(len)?;
            push(&mut edits, Edit(Op::read(op, body)?))?;
        }
        Ok(Self {
            delay,
            source,
            tool,
            edits,
        })
    }
}

impl Op {
    /// Writes the body of the edit.
    fn write(&self, out: &mut Out) -> Result<(), OctoError> {
        match self {
            Self::Pixels { image, rect, delta } => {
                out.u32(image.get());
                out.u32(rect.x);
                out.u32(rect.y);
                out.u32(rect.width);
                out.u32(rect.height);
                pixel_bytes(out, delta)?;
            }
            Self::SetLayer { layer, props } => {
                out.u32(layer.get());
                write_props(out, props)?;
            }
            Self::AddLayer {
                layer,
                parent,
                index,
                format,
                props,
            } => {
                out.count(*index)?;
                write_layer(out, *layer, *parent, *format, props)?;
            }
            Self::RemoveLayer { layer } => {
                out.u32(layer.get());
            }
            Self::MoveLayer {
                layer,
                parent,
                index,
            } => {
                out.u32(layer.get());
                out.u32(parent.map_or(0, LayerId::get));
                out.count(*index)?;
            }
            Self::InsertFrame { index, duration } => {
                out.count(*index)?;
                out.u32(*duration);
            }
            Self::RemoveFrame { index } => {
                out.count(*index)?;
            }
            Self::MoveFrame { from, to } => {
                out.count(*from)?;
                out.count(*to)?;
            }
            Self::SetFrameDuration { frame, duration } => {
                out.count(*frame)?;
                out.u32(*duration);
            }
            Self::ResizeCanvas {
                width,
                height,
                dx,
                dy,
            } => {
                out.u32(*width);
                out.u32(*height);
                out.i32(*dx);
                out.i32(*dy);
            }
            Self::SetCel { layer, frame, cel } => write_cel(out, *layer, *frame, *cel)?,
            Self::RemoveCel { cel } => {
                out.u32(*cel);
            }
            Self::AddImage { image, pixels } => {
                out.u32(image.get());
                out.u8(format_code(pixels.format()));
                // Storage 0, tile size 0.
                out.u8(0);
                out.u16(0);
                out.u32(pixels.width());
                out.u32(pixels.height());
                pixel_bytes(out, pixels.bytes())?;
            }
            Self::ResizeImage {
                image,
                x,
                y,
                width,
                height,
            } => {
                out.u32(image.get());
                out.i32(*x);
                out.i32(*y);
                out.u32(*width);
                out.u32(*height);
            }
            Self::SetPalette {
                id,
                name,
                palette,
                color_names,
            } => {
                write_palette(out, *id, name, palette, color_names)?;
            }
            Self::SetHeader {
                color_mode,
                transparent,
                pixel_width,
                pixel_height,
                grid,
                name,
            } => {
                write_mode(out, *color_mode, *transparent);
                write_shape(out, *pixel_width, *pixel_height, *grid);
                out.name(name)?;
            }
            Self::Unknown { body, .. } => {
                out.reserve(body.len())?;
                out.bytes.extend_from_slice(body);
            }
        }
        Ok(())
    }

    /// Returns whether the edit changes the numbers of the frames after a place.
    pub(super) fn moves_frames(&self) -> bool {
        matches!(
            self,
            Self::InsertFrame { .. } | Self::RemoveFrame { .. } | Self::MoveFrame { .. }
        )
    }

    fn number(&self) -> u16 {
        match self {
            Self::Pixels { .. } => 1,
            Self::SetLayer { .. } => 2,
            Self::AddLayer { .. } => 3,
            Self::RemoveLayer { .. } => 4,
            Self::MoveLayer { .. } => 5,
            Self::InsertFrame { .. } => 6,
            Self::RemoveFrame { .. } => 7,
            Self::MoveFrame { .. } => 8,
            Self::SetFrameDuration { .. } => 9,
            Self::ResizeCanvas { .. } => 10,
            Self::SetCel { .. } => 11,
            Self::RemoveCel { .. } => 12,
            Self::AddImage { .. } => 13,
            Self::ResizeImage { .. } => 14,
            Self::SetPalette { .. } => 15,
            Self::SetHeader { .. } => 17,
            Self::Unknown { op, .. } => *op,
        }
    }

    /// Reads the body of an edit. Bytes past the known fields belong to a later minor
    /// version and are ignored.
    fn read(op: u16, body: &[u8]) -> Result<Self, OctoError> {
        let f = &mut Fields::new(HIST, body).with_strings(body.len());
        Ok(match op {
            1 => {
                let image = ImageId::new(f.u32()?);
                let rect = Rect {
                    x: f.u32()?,
                    y: f.u32()?,
                    width: f.u32()?,
                    height: f.u32()?,
                };
                let delta = memory::copy(f.take(f.remaining())?)?;
                Self::Pixels { image, rect, delta }
            }
            2 => {
                let layer = LayerId::new(f.u32()?);
                let props = read_props(f)?;
                Self::SetLayer { layer, props }
            }
            3 => {
                let index = f.u32()? as usize;
                let record = read_layer(f)?;
                Self::AddLayer {
                    layer: LayerId::new(record.id),
                    parent: parent(record.parent),
                    index,
                    format: record.format,
                    props: record.props,
                }
            }
            4 => Self::RemoveLayer {
                layer: LayerId::new(f.u32()?),
            },
            5 => Self::MoveLayer {
                layer: LayerId::new(f.u32()?),
                parent: parent(f.u32()?),
                index: f.u32()? as usize,
            },
            6 => Self::InsertFrame {
                index: f.u32()? as usize,
                duration: f.u32()?,
            },
            7 => Self::RemoveFrame {
                index: f.u32()? as usize,
            },
            8 => Self::MoveFrame {
                from: f.u32()? as usize,
                to: f.u32()? as usize,
            },
            9 => Self::SetFrameDuration {
                frame: f.u32()? as usize,
                duration: f.u32()?,
            },
            10 => Self::ResizeCanvas {
                width: f.u32()?,
                height: f.u32()?,
                dx: f.i32()?,
                dy: f.i32()?,
            },
            11 => {
                let (layer, frame, cel) = read_cel(f)?;
                Self::SetCel { layer, frame, cel }
            }
            12 => Self::RemoveCel { cel: f.u32()? },
            13 => read_image(f)?,
            14 => Self::ResizeImage {
                image: ImageId::new(f.u32()?),
                x: f.i32()?,
                y: f.i32()?,
                width: f.u32()?,
                height: f.u32()?,
            },
            15 => {
                let record = read_palette(f)?;
                if record.has_ramps {
                    return Err(OctoError::Unsupported("palette ramps"));
                }
                Self::SetPalette {
                    id: record.id,
                    name: record.name,
                    palette: record.palette,
                    color_names: record.color_names,
                }
            }
            17 => {
                let (color_mode, transparent) = read_mode(f)?;
                let (pixel_width, pixel_height, grid) = read_shape(f)?;
                Self::SetHeader {
                    color_mode,
                    transparent,
                    pixel_width,
                    pixel_height,
                    grid,
                    name: f.name()?,
                }
            }
            op => Self::Unknown {
                op,
                body: memory::copy(body)?,
            },
        })
    }
}

/// Reads the `IMAG` payload of an added image, which always has storage 0.
fn read_image(f: &mut Fields<'_>) -> Result<Op, OctoError> {
    let id = f.u32()?;
    let value = f.u8()?;
    let format = match value {
        2 => return Err(OctoError::Unsupported("tilemap images")),
        3 => return Err(OctoError::Unsupported("mask images")),
        value => format(f, value, "pixel format")?,
    };
    if (f.u8()?, f.u16()?) != (0, 0) {
        return Err(f.error("an added image is not stored in one piece"));
    }
    let (width, height) = (f.u32()?, f.u32()?);
    let count = u64::from(width) * u64::from(height);
    if count == 0 {
        return Err(f.error("an image is empty"));
    }
    if count > MAX_IMAGE_PIXELS {
        return Err(OctoError::Limit(Limit::ImagePixels));
    }
    // At most 64 Mi pixels of 4 bytes, so this does not overflow. The bytes are taken
    // before the image is allocated.
    let bytes = f.take(count as usize * format.bytes_per_pixel())?;
    let mut pixels = Image::filled(format, width, height, 0).map_err(DocumentError::from)?;
    pixels.bytes_mut().copy_from_slice(bytes);
    Ok(Op::AddImage {
        image: ImageId::new(id),
        pixels,
    })
}

/// Appends the pixels of an edit, if the segment has room for them.
fn pixel_bytes(out: &mut Out, bytes: &[u8]) -> Result<(), OctoError> {
    if out.bytes.len().saturating_add(bytes.len()) > caps().segment {
        return Err(OctoError::Limit(Limit::HistorySegment));
    }
    out.reserve(bytes.len())?;
    out.bytes.extend_from_slice(bytes);
    Ok(())
}

fn parent(raw: u32) -> Option<LayerId> {
    (raw != 0).then_some(LayerId::new(raw))
}
