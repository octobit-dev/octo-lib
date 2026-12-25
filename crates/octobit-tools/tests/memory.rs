//! Tools with little memory: an event that needs more than there is fails with a typed error
//! instead of ending the program, and works when it is sent again with more.
//!
//! The limits lie in the middle of a list of 90 KB or more that has to fail, so small changes
//! in what else is allocated do not matter.
//!
//! One test, because the limit holds for the whole process.

use std::alloc::System;

use cap::Cap;
use octobit_core::{
    BufferError, Document, DocumentError, Mask, Palette, PixelFormat, Place, Rect, Rgba8,
    Selection, Style,
};
use octobit_tools::{
    Color, Context, FloodFill, MagicWand, Modifiers, Point, SelectShape, SelectTool, SelectionMode,
    ShapeKind, ShapeTool, Tool, ToolError, Update,
};

#[global_allocator]
static MEMORY: Cap<System> = Cap::new(System, usize::MAX);

/// Tall, so that a shape has many rows of spans.
const CANVAS: Rect = Rect {
    x: 0,
    y: 0,
    width: 64,
    height: 4096,
};

struct Scene {
    doc: Document,
    selection: Option<Selection>,
}

impl Scene {
    fn new(selection: Option<Selection>, height: u32, format: PixelFormat) -> Self {
        let mut doc = Document::new(CANVAS.width, height).unwrap();
        doc.set_palette(Palette::new(vec![Rgba8::new(0, 0, 0, 0); 2]).unwrap())
            .unwrap();
        doc.add_layer("ink", Place::Top, format).unwrap();
        Self { doc, selection }
    }

    fn event(
        &mut self,
        event: impl FnOnce(&mut Context<'_>) -> Result<Update, ToolError>,
    ) -> Result<(), ToolError> {
        let ink = self.doc.roots()[0];
        let color = match self.doc.layer(ink).unwrap().format() {
            Some(PixelFormat::Indexed) => Color::Index(1),
            _ => Color::Rgba(Rgba8::new(255, 0, 77, 255)),
        };
        let mut ctx = Context::new(&mut self.doc, ink, 0, color, &mut self.selection);
        event(&mut ctx).map(|_| ())
    }

    fn pixels(&self) -> Vec<u8> {
        let height = self.doc.height();
        let all = Rect { height, ..CANVAS };
        self.doc.composite(0, all).unwrap().as_bytes().to_vec()
    }
}

/// Every other pixel of the canvas.
fn dither() -> Option<Selection> {
    let (width, height) = (CANVAS.width, CANVAS.height);
    let bytes = (0..width * height)
        .map(|i| u8::from((i / width + i).is_multiple_of(2)))
        .collect();
    let mask = Mask::from_bytes(width, height, bytes).unwrap();
    Some(Selection::from_mask(mask, 0, 0).unwrap())
}

fn out_of_memory(error: &ToolError) -> bool {
    matches!(
        error,
        ToolError::Buffer(BufferError::TooLarge { .. })
            | ToolError::Document(DocumentError::Buffer(BufferError::TooLarge { .. }))
    )
}

/// A stroke along `path` on a canvas of `height` rows.
struct Case<T> {
    tool: T,
    selection: Option<Selection>,
    height: u32,
    format: PixelFormat,
    path: Vec<Point>,
}

impl<T: Tool + Clone> Case<T> {
    fn new(tool: T, selection: Option<Selection>, path: &[Point]) -> Self {
        Self {
            tool,
            selection,
            height: CANVAS.height,
            format: PixelFormat::Rgba,
            path: path.to_vec(),
        }
    }

    /// Runs the stroke. Before event `short` it sends the same event with only `free` bytes
    /// left, which must fail.
    fn run(&self, short: Option<(usize, usize)>) -> (Vec<u8>, Option<Selection>) {
        let none = Modifiers::new();
        let mut scene = Scene::new(self.selection.clone(), self.height, self.format);
        let mut tool = self.tool.clone();
        let last = self.path.len();
        let mut send = |i: usize| {
            scene.event(|ctx| match i {
                0 => tool.pointer_down(ctx, self.path[0], none),
                i if i < last => tool.pointer_move(ctx, self.path[i], none),
                _ => tool.pointer_up(ctx, self.path[last - 1], none),
            })
        };
        for i in 0..=last {
            if let Some((_, free)) = short.filter(|&(at, _)| at == i) {
                MEMORY.set_limit(MEMORY.allocated() + free).unwrap();
                let result = send(i);
                MEMORY.set_limit(usize::MAX).unwrap();
                let error = result.expect_err("fits in memory");
                assert!(out_of_memory(&error), "{error}");
            }
            send(i).unwrap();
        }
        (scene.pixels(), scene.selection)
    }

    /// Checks that a stroke whose event `at` fails once with `free` bytes left ends as one
    /// without the failure.
    fn fails_once(&self, at: usize, free: usize) {
        assert!(self.run(Some((at, free))) == self.run(None));
    }
}

#[test]
fn events_without_enough_memory_fail_and_can_be_sent_again() {
    let drag = [(3, 5), (50, 4000), (60, 4090)];
    let copy = 160_000; // the mask of the dither takes 256 KiB
    for mode in [
        SelectionMode::Replace,
        SelectionMode::Add,
        SelectionMode::Subtract,
        SelectionMode::Intersect,
    ] {
        for shape in [
            SelectShape::Rectangle,
            SelectShape::Ellipse,
            SelectShape::Lasso,
        ] {
            let case = Case::new(SelectTool::new(shape, mode), dither(), &drag);
            // The copy of the selection from before, and the new shape in the last move,
            // after which pointer up comes at the same point.
            case.fails_once(0, copy);
            case.fails_once(2, copy);
            if mode != SelectionMode::Replace {
                case.fails_once(2, 370_000); // combining the two
            }
        }
        // A selection larger than the canvas, whose own lists are small.
        let mut wand = MagicWand::new();
        wand.mode = mode;
        let mut case = Case::new(wand, dither(), &drag[..1]);
        case.height = 8;
        if matches!(mode, SelectionMode::Add | SelectionMode::Subtract) {
            case.fails_once(0, copy); // the other modes need no memory for the old selection
        }
    }

    let mut fill = FloodFill::new();
    fill.contiguous = false;
    let mut case = Case::new(fill, None, &drag[..1]);
    case.format = PixelFormat::Indexed;
    case.fails_once(0, 670_000); // the filled pixels

    for kind in [ShapeKind::Rectangle, ShapeKind::Ellipse] {
        let tool = || ShapeTool::new(kind, Style::Outline);
        let case = Case::new(tool(), None, &drag);
        case.fails_once(1, 85_000); // the spans
        for free in (300_000..1_000_000).step_by(40_000) {
            case.fails_once(1, free); // the pixels below, row by row
        }
        // A smaller shape at the end is drawn again on pointer up.
        let case = Case::new(tool(), None, &[(3, 5), (60, 4090), (50, 4000)]);
        case.fails_once(3, 80_000);
    }
}
