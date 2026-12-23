//! Golden-image tests for `octobit-tools`: strokes and shapes drawn through the tools, as
//! composites. Expected images are in `tests/golden/tools/` at the workspace root; the
//! `octobit-golden` crate explains how to update them.

use octobit_core::{Document, LayerId, Palette, PixelFormat, Place, Rect, Rgba8, Selection, Style};
use octobit_tools::{
    Color, Context, Eraser, FloodFill, Modifiers, Pencil, SelectShape, SelectTool, SelectionMode,
    ShapeKind, ShapeTool, Tool,
};

const NONE: Modifiers = Modifiers::new();
const SQUARE: Modifiers = Modifiers::new().with_constrain(true);
const W: u32 = 64;
const H: u32 = 40;

fn palette() -> Palette {
    Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 241, 232),
        Rgba8::opaque(255, 0, 77),
        Rgba8::opaque(0, 228, 54),
        Rgba8::opaque(41, 173, 255),
        Rgba8::opaque(255, 236, 39),
    ])
    .unwrap()
}

struct Canvas {
    doc: Document,
    ink: LayerId,
    selection: Option<Selection>,
}

impl Canvas {
    /// A document with a dark RGBA background, filled through the fill tool, and an
    /// indexed layer above it.
    fn new() -> Self {
        let mut doc = Document::with_palette(W, H, palette(), Some(0)).unwrap();
        let background = doc
            .add_layer("background", Place::Top, PixelFormat::Rgba)
            .unwrap();
        let ink = doc
            .add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap();
        let mut canvas = Self {
            doc,
            ink,
            selection: None,
        };
        let dark = Color::Rgba(Rgba8::opaque(29, 43, 83));
        canvas.stroke(&mut FloodFill::new(), background, dark, NONE, &[(0, 0)]);
        canvas
    }

    /// Drags `tool` through `points`: down at the first, a move to each, up at the last.
    fn stroke(
        &mut self,
        tool: &mut dyn Tool,
        layer: LayerId,
        color: Color,
        modifiers: Modifiers,
        points: &[(i32, i32)],
    ) {
        let mut ctx = Context::new(&mut self.doc, layer, 0, color, &mut self.selection);
        let (&first, rest) = points.split_first().unwrap();
        tool.pointer_down(&mut ctx, first, modifiers).unwrap();
        for &p in rest {
            tool.pointer_move(&mut ctx, p, modifiers).unwrap();
        }
        let last = *points.last().unwrap();
        tool.pointer_up(&mut ctx, last, modifiers).unwrap();
        assert!(!self.doc.is_step_open());
    }

    fn draw(&mut self, tool: &mut dyn Tool, color: u8, points: &[(i32, i32)]) {
        self.stroke(tool, self.ink, Color::Index(color), NONE, points);
    }

    fn composite(&self) -> octobit_core::RgbaBuffer {
        let rect = Rect {
            x: 0,
            y: 0,
            width: W,
            height: H,
        };
        self.doc.composite(0, rect).unwrap()
    }
}

/// A slow curve: one pixel right per move, and down whenever the parabola says so, which
/// gives L corners at every step down.
fn curve(x: i32, y: i32) -> Vec<(i32, i32)> {
    let mut points = Vec::new();
    for t in 0..=26 {
        let (px, py) = (x + t, y + t * t / 50);
        if let Some(&(lx, ly)) = points.last()
            && py != ly
        {
            points.push((lx, py));
        }
        points.push((px, py));
    }
    points
}

#[test]
fn strokes() {
    let mut canvas = Canvas::new();
    // The same curve with and without pixel-perfect mode, and fast strokes with long lines.
    canvas.draw(&mut Pencil::new(), 1, &curve(2, 2));
    let mut perfect = Pencil::new();
    perfect.pixel_perfect = true;
    canvas.draw(&mut perfect, 3, &curve(2, 18));
    canvas.draw(
        &mut Pencil::new(),
        4,
        &[(34, 2), (44, 14), (58, 4), (62, 16)],
    );
    // An eraser, plain and pixel-perfect, through a filled block.
    let mut block = ShapeTool::new(ShapeKind::Rectangle, Style::Fill);
    canvas.draw(&mut block, 2, &[(34, 18), (60, 28)]);
    canvas.draw(&mut Eraser::new(), 0, &curve(33, 19));
    let mut eraser = Eraser::new();
    eraser.pixel_perfect = true;
    canvas.draw(&mut eraser, 0, &curve(33, 23));
    // A stroke that leaves the canvas and comes back.
    canvas.draw(
        &mut Pencil::new(),
        5,
        &[(34, 36), (20, 46), (48, 30), (70, 38)],
    );
    octobit_golden::check_rgba("tools/strokes.png", &canvas.composite());
}

#[test]
fn shapes() {
    let mut canvas = Canvas::new();
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Outline);
    // Dragged around before it settles, as a preview would be.
    canvas.draw(&mut rect, 1, &[(1, 1), (30, 30), (12, 3), (12, 10)]);
    rect.style = Style::Fill;
    canvas.draw(&mut rect, 2, &[(14, 1), (20, 10)]);
    let mut ellipse = ShapeTool::new(ShapeKind::Ellipse, Style::Outline);
    canvas.draw(&mut ellipse, 3, &[(22, 1), (40, 10)]);
    ellipse.style = Style::Fill;
    canvas.draw(&mut ellipse, 4, &[(42, 1), (62, 10)]);
    // A circle and a square from a drag that is wider than tall.
    let ink = canvas.ink;
    let mut circle = ShapeTool::new(ShapeKind::Ellipse, Style::Outline);
    canvas.stroke(
        &mut circle,
        ink,
        Color::Index(5),
        SQUARE,
        &[(1, 13), (13, 16)],
    );
    let mut square = ShapeTool::new(ShapeKind::Rectangle, Style::Outline);
    canvas.stroke(
        &mut square,
        ink,
        Color::Index(5),
        SQUARE,
        &[(16, 13), (26, 15)],
    );
    // Lines in eight directions from one point.
    let mut line = ShapeTool::new(ShapeKind::Line, Style::Outline);
    for &(dx, dy) in &[
        (9, 0),
        (9, 4),
        (9, 9),
        (4, 9),
        (0, 9),
        (-4, 9),
        (-9, 9),
        (-9, 4),
    ] {
        canvas.draw(&mut line, 1, &[(40, 14), (40 + dx, 14 + dy)]);
    }
    // A filled ellipse painted through a lasso selection.
    let mut lasso = SelectTool::new(SelectShape::Lasso, SelectionMode::Replace);
    let triangle = [(1, 39), (14, 27), (27, 39), (2, 38)];
    canvas.stroke(&mut lasso, ink, Color::Index(0), NONE, &triangle);
    canvas.draw(&mut ellipse, 2, &[(0, 26), (28, 39)]);
    canvas.selection = None;
    // The inside of an outlined circle filled, and another one filled through a selection
    // of its left half.
    canvas.draw(&mut circle, 1, &[(50, 26), (62, 38)]);
    canvas.draw(&mut FloodFill::new(), 4, &[(56, 32)]);
    canvas.draw(&mut circle, 1, &[(32, 26), (44, 38)]);
    let mut select = SelectTool::new(SelectShape::Rectangle, SelectionMode::Replace);
    canvas.stroke(
        &mut select,
        ink,
        Color::Index(0),
        NONE,
        &[(30, 24), (38, 39)],
    );
    canvas.draw(&mut FloodFill::new(), 3, &[(38, 32)]);
    canvas.selection = None;
    octobit_golden::check_rgba("tools/shapes.png", &canvas.composite());
}

#[test]
fn shapes_from_the_center() {
    let mut canvas = Canvas::new();
    let ink = canvas.ink;
    let center = Modifiers::new().with_from_center(true);
    let both = center.with_constrain(true);
    // Each shape is dragged out past its final size and back, as a preview would be.
    let mut rect = ShapeTool::new(ShapeKind::Rectangle, Style::Outline);
    canvas.stroke(
        &mut rect,
        ink,
        Color::Index(1),
        center,
        &[(10, 10), (30, 30), (18, 15)],
    );
    let mut ellipse = ShapeTool::new(ShapeKind::Ellipse, Style::Fill);
    canvas.stroke(
        &mut ellipse,
        ink,
        Color::Index(2),
        center,
        &[(10, 10), (14, 13)],
    );
    canvas.stroke(
        &mut ellipse,
        ink,
        Color::Index(4),
        both,
        &[(32, 12), (60, 2), (40, 14)],
    );
    let mut circle = ShapeTool::new(ShapeKind::Ellipse, Style::Outline);
    canvas.stroke(
        &mut circle,
        ink,
        Color::Index(5),
        both,
        &[(32, 12), (42, 13)],
    );
    let mut square = ShapeTool::new(ShapeKind::Rectangle, Style::Fill);
    canvas.stroke(
        &mut square,
        ink,
        Color::Index(3),
        both,
        &[(10, 30), (14, 38), (13, 33)],
    );
    // A line through its pointer down point, and one that leaves the canvas.
    let mut line = ShapeTool::new(ShapeKind::Line, Style::Outline);
    canvas.stroke(
        &mut line,
        ink,
        Color::Index(1),
        center,
        &[(32, 31), (45, 25)],
    );
    canvas.stroke(
        &mut line,
        ink,
        Color::Index(5),
        center,
        &[(56, 30), (70, 40), (63, 36)],
    );
    // A selection from the center, then a fill through it.
    let mut select = SelectTool::new(SelectShape::Ellipse, SelectionMode::Replace);
    canvas.stroke(
        &mut select,
        ink,
        Color::Index(0),
        both,
        &[(24, 31), (29, 35)],
    );
    canvas.draw(&mut FloodFill::new(), 4, &[(24, 31)]);
    canvas.selection = None;
    octobit_golden::check_rgba("tools/from_center.png", &canvas.composite());
}
