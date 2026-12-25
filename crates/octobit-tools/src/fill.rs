//! Flood fill, and the area of one color that it and the magic wand share.

use octobit_core::{
    BufferError, Connectivity, Document, IndexedBuffer, LayerId, Mask, PixelFormat, Rect,
    Selection, StepToken,
};

use crate::freehand::{abandon, active, in_progress};
use crate::paint::{Ink, Target, canvas, copy, on_canvas, pixel_format};
use crate::{Context, Modifiers, Point, Tool, ToolError, Update};

/// Fills the area of the clicked pixel's value with the color of the [`Context`].
///
/// The area is the pixels of the layer with the same palette index, on an indexed layer, or
/// the same four RGBA bytes, on an RGBA layer, as the pixel under pointer down. Contiguous
/// fill takes the pixels connected to it through [`connectivity`](Self::connectivity);
/// global fill takes every such pixel on the canvas. Only the layer's own pixels count,
/// and pixels without a cel are transparent. The fill stays inside the selection, and a
/// click outside the canvas fills nothing.
///
/// The fill happens on pointer down. Pointer up ends its undo step, and
/// [`cancel`](Tool::cancel) takes it back.
///
/// ```
/// use octobit_core::{Connectivity, Document, PixelFormat, Place, Rect, Rgba8};
/// use octobit_tools::{Color, Context, FloodFill, Modifiers, Tool};
///
/// let mut doc = Document::new(4, 4)?;
/// let layer = doc.add_layer("ink", Place::Top, PixelFormat::Rgba)?;
/// let mut selection = None;
/// let green = Color::Rgba(Rgba8::opaque(0, 128, 0));
/// let mut ctx = Context::new(&mut doc, layer, 0, green, &mut selection);
///
/// let mut fill = FloodFill::new();
/// fill.pointer_down(&mut ctx, (1, 1), Modifiers::new())?;
/// fill.pointer_up(&mut ctx, (1, 1), Modifiers::new())?;
///
/// let cel = doc.layer(layer).and_then(|l| l.cel(0)).expect("a cel");
/// assert_eq!((cel.width(), cel.height()), (4, 4));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct FloodFill {
    /// Whether to fill only pixels connected to the clicked one. Read on pointer down.
    pub contiguous: bool,
    /// Which neighbours connect pixels in a contiguous fill. Read on pointer down.
    pub connectivity: Connectivity,
    /// The step a fill in progress began on pointer down.
    active: Option<Option<StepToken>>,
}

impl FloodFill {
    /// Creates a contiguous fill with 4 neighbours.
    #[must_use]
    pub fn new() -> Self {
        Self {
            contiguous: true,
            connectivity: Connectivity::Four,
            active: None,
        }
    }
}

impl Default for FloodFill {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns a canvas-sized mask of the pixels of `layer` in `frame` with the value of the
/// pixel at `point`, connected to it or anywhere. `point` lies on the canvas.
pub(crate) fn area(
    doc: &Document,
    layer: LayerId,
    frame: usize,
    point: Point,
    contiguous: bool,
    connectivity: Connectivity,
) -> Result<Mask, ToolError> {
    let format = pixel_format(doc, layer, frame)?;
    let rect = canvas(doc);
    let (x, y) = (
        u32::try_from(point.0).map_err(|_| BufferError::OutOfBounds { x: 0, y: 0 })?,
        u32::try_from(point.1).map_err(|_| BufferError::OutOfBounds { x: 0, y: 0 })?,
    );
    let buffer = match format {
        PixelFormat::Indexed => doc.read_indexed(layer, frame, rect)?,
        _ => same_color(doc.read_rgba(layer, frame, rect)?, x, y)?,
    };
    let index = buffer.get(x, y).ok_or(BufferError::OutOfBounds { x, y })?;
    let mask = if contiguous {
        Mask::from_flood(&buffer, x, y, connectivity)?
    } else {
        Mask::from_index(&buffer, index)?
    };
    Ok(mask)
}

/// Returns a buffer with 1 for every pixel of `image` with the color at (`x`, `y`) and 0
/// for the others.
fn same_color(image: octobit_core::RgbaBuffer, x: u32, y: u32) -> Result<IndexedBuffer, ToolError> {
    let seed = image.get(x, y).ok_or(BufferError::OutOfBounds { x, y })?;
    let seed = [seed.r, seed.g, seed.b, seed.a];
    let (width, height) = (image.width(), image.height());
    let bytes = image.as_bytes();
    let mut classes = Vec::new();
    classes
        .try_reserve_exact(bytes.len() / 4)
        .map_err(|_| BufferError::TooLarge { width, height })?;
    classes.extend(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| u8::from(*pixel == seed)),
    );
    Ok(IndexedBuffer::from_pixels(width, height, classes)?)
}

impl FloodFill {
    fn fill(
        &self,
        ctx: &mut Context<'_>,
        target: &Target,
        point: Point,
    ) -> Result<Update, ToolError> {
        let doc = &mut *ctx.document;
        if !on_canvas(point, doc.width(), doc.height()) {
            return Ok(Update::default());
        }
        let mask = area(
            doc,
            target.layer,
            target.frame,
            point,
            self.contiguous,
            self.connectivity,
        )?;
        let mut filled = Selection::from_mask(mask, 0, 0)?;
        if let Some(selection) = ctx.selection.as_ref() {
            filled.intersect(selection)?;
        }
        // The area lies on the canvas, so its bounds are not negative.
        let Some((x, y, width, height)) = filled.bounds() else {
            return Ok(Update::default());
        };
        let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
            return Ok(Update::default());
        };
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        let coverage = copy(filled.to_mask(rect)?.as_bytes())?;
        Ok(Update::from_changes(
            target.paint(doc, None, rect, coverage)?,
        ))
    }
}

impl Tool for FloodFill {
    fn pointer_down(
        &mut self,
        ctx: &mut Context<'_>,
        point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        if in_progress(&mut self.active, ctx.document, |&step| step) {
            return Err(ToolError::InProgress);
        }
        let target = Target::new(ctx, Ink::Color)?;
        ctx.document.begin_step();
        match self.fill(ctx, &target, point) {
            Ok(update) => {
                self.active = Some(ctx.document.step_token());
                Ok(update)
            }
            Err(error) => {
                abandon(ctx.document);
                Err(error)
            }
        }
    }

    fn pointer_move(
        &mut self,
        ctx: &mut Context<'_>,
        _point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        active(&mut self.active, ctx.document, |&step| step)?;
        Ok(Update::default())
    }

    fn pointer_up(
        &mut self,
        ctx: &mut Context<'_>,
        _point: Point,
        _modifiers: Modifiers,
    ) -> Result<Update, ToolError> {
        if active(&mut self.active, ctx.document, |&step| step)?.is_some() {
            self.active = None;
            ctx.document.end_step();
        }
        Ok(Update::default())
    }

    fn cancel(&mut self, ctx: &mut Context<'_>) -> Result<Update, ToolError> {
        if active(&mut self.active, ctx.document, |&step| step)?.is_none() {
            return Ok(Update::default());
        }
        let changes = ctx.document.cancel_step()?;
        self.active = None;
        Ok(Update::from_changes(changes))
    }

    fn is_active(&self) -> bool {
        self.active.is_some()
    }
}
