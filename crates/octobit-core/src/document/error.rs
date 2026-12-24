//! Errors of document operations.

use std::fmt;

use super::{LayerId, MAX_CANVAS_PIXELS, MAX_CANVAS_SIDE, MAX_DEPTH};
use crate::{BufferError, PixelFormat, Rect};

/// Errors from changing or reading a [`Document`](crate::Document).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentError {
    /// No layer has this id.
    UnknownLayer(LayerId),
    /// The operation needs a pixel layer, and this layer is a group.
    NotPixelLayer(LayerId),
    /// The layer is locked and does not accept pixel or cel changes.
    Locked(LayerId),
    /// The frame does not exist.
    FrameOutOfRange {
        /// The requested frame.
        frame: usize,
        /// Number of frames in the document.
        count: usize,
    },
    /// The rectangle reaches outside the canvas, or is empty where pixels are returned.
    RectOutOfBounds(Rect),
    /// The layer would be placed relative to itself or inside its own subtree.
    InvalidMove(LayerId),
    /// The layers would be nested deeper than 32 levels.
    TooDeep,
    /// The only frame of a document cannot be removed.
    LastFrame,
    /// Merging or grouping needs at least two different layers, none inside another.
    InvalidSelection,
    /// The layer has no sibling below it to merge into.
    NothingBelow(LayerId),
    /// A buffer could not be created, or pixel data or a mask has the wrong size.
    Buffer(BufferError),
    /// Every id up to `u32::MAX` has been handed out, so no new layer, cel or image can be
    /// added.
    IdsExhausted,
    /// The pixels have another format than the layer, which holds `format`.
    FormatMismatch {
        /// The pixel layer.
        layer: LayerId,
        /// The format of the layer.
        format: PixelFormat,
    },
    /// An index is not below the palette's color count where a color is needed: an indexed
    /// pixel that is not the transparent index, a palette slot to set, or a transparent
    /// index for a new document.
    IndexOutOfPalette {
        /// The smallest such index.
        index: u8,
        /// Number of colors in the palette.
        colors: usize,
    },
    /// The layer has no cel in this frame.
    NoCel {
        /// The pixel layer.
        layer: LayerId,
        /// The frame.
        frame: usize,
    },
    /// An indexed image would need empty pixels, and the document has no transparent index.
    NoTransparentIndex,
    /// A cel would reach past `i32` coordinates: its position does not fit in `i32`, or
    /// x + width or y + height of its image is above 2^31.
    PositionOutOfRange,
    /// Merging this layer into an indexed layer would need blended colors, which indices
    /// cannot hold: the layer is RGBA, its layer or cel opacity is below 255, or its blend
    /// mode is not normal.
    IndexedBlend(LayerId),
    /// The canvas would have a side of 0 or above 65535 pixels, or more than 64 Mi pixels.
    CanvasSize {
        /// The requested width.
        width: u32,
        /// The requested height.
        height: u32,
    },
    /// A frame duration is outside 1 to 65535 milliseconds.
    InvalidDuration(u32),
    /// A span of [`Document::write_spans`](crate::Document::write_spans) is empty or
    /// reaches outside the canvas, or the spans are not sorted by row and column or overlap.
    InvalidSpan(crate::Span),
}

impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownLayer(id) => write!(f, "no layer has id {id}"),
            Self::NotPixelLayer(id) => write!(f, "layer {id} is a group, not a pixel layer"),
            Self::Locked(id) => write!(f, "layer {id} is locked"),
            Self::FrameOutOfRange { frame, count } => {
                write!(f, "frame {frame} does not exist, the document has {count}")
            }
            Self::RectOutOfBounds(r) => write!(
                f,
                "rectangle {}x{} at ({}, {}) is outside the canvas or empty",
                r.width, r.height, r.x, r.y
            ),
            Self::InvalidMove(id) => {
                write!(
                    f,
                    "layer {id} cannot be placed relative to itself or its subtree"
                )
            }
            Self::TooDeep => write!(f, "layers cannot be nested deeper than {MAX_DEPTH} levels"),
            Self::LastFrame => write!(f, "the only frame cannot be removed"),
            Self::InvalidSelection => write!(
                f,
                "the operation needs at least two different layers, none inside another"
            ),
            Self::NothingBelow(id) => write!(f, "layer {id} has no layer below it"),
            Self::Buffer(error) => write!(f, "invalid pixels: {error}"),
            Self::IdsExhausted => write!(f, "every id has been used"),
            Self::FormatMismatch { layer, format } => {
                let name = match format {
                    PixelFormat::Indexed => "indexed",
                    PixelFormat::Rgba => "RGBA",
                };
                write!(f, "layer {layer} holds {name} pixels")
            }
            Self::IndexOutOfPalette { index, colors } => {
                write!(f, "index {index} is outside the palette of {colors} colors")
            }
            Self::NoCel { layer, frame } => {
                write!(f, "layer {layer} has no cel in frame {frame}")
            }
            Self::NoTransparentIndex => {
                write!(f, "empty indexed pixels need a transparent index")
            }
            Self::PositionOutOfRange => write!(f, "a cel would reach past i32 coordinates"),
            Self::IndexedBlend(id) => write!(
                f,
                "layer {id} cannot be merged into an indexed layer without blending colors"
            ),
            Self::CanvasSize { width, height } => write!(
                f,
                "a {width}x{height} canvas is not 1 to {MAX_CANVAS_SIDE} pixels on a side \
                 with at most {MAX_CANVAS_PIXELS} pixels"
            ),
            Self::InvalidDuration(duration) => write!(
                f,
                "a frame duration of {duration} ms is outside 1 to 65535 ms"
            ),
            Self::InvalidSpan(span) => write!(
                f,
                "span {}..={} of row {} is empty, outside the canvas, out of order or \
                 overlaps the span before it",
                span.left, span.right, span.y
            ),
        }
    }
}

impl std::error::Error for DocumentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Buffer(error) => Some(error),
            _ => None,
        }
    }
}

impl From<BufferError> for DocumentError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}
