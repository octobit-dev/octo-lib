//! The tool an editor holds.

use octobit_tools::{Eraser, FloodFill, MagicWand, Pencil, SelectTool, ShapeTool, Tool};

/// One of the tools of `octobit-tools`, with its options.
///
/// The editor holds one at a time. A shell builds it with the options it shows, for example
/// `ShapeTool::new(ShapeKind::Ellipse, Style::Fill)`, and passes it to
/// [`Editor::set_tool`](crate::Editor::set_tool); `From` turns each tool into this type.
/// The variant names are stable, so bindings can map them to their own ids.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum AnyTool {
    /// The [`Pencil`].
    Pencil(Pencil),
    /// The [`Eraser`].
    Eraser(Eraser),
    /// A line, rectangle or ellipse: [`ShapeTool`].
    Shape(ShapeTool),
    /// The [`FloodFill`].
    FloodFill(FloodFill),
    /// A rectangle, ellipse or lasso selection: [`SelectTool`].
    Select(SelectTool),
    /// The [`MagicWand`].
    MagicWand(MagicWand),
}

impl AnyTool {
    /// Returns the id of the tool for the history log. The ids are in files, so they never
    /// change, and spec/octo.md lists them. Selection tools make no step in the log.
    pub(crate) fn id(&self) -> &'static str {
        match self {
            Self::Pencil(_) => "pencil",
            Self::Eraser(_) => "eraser",
            Self::Shape(tool) => tool.kind.id(),
            Self::FloodFill(_) => "fill",
            Self::Select(_) => "select",
            Self::MagicWand(_) => "magic-wand",
        }
    }

    pub(crate) fn as_tool(&mut self) -> &mut dyn Tool {
        match self {
            Self::Pencil(tool) => tool,
            Self::Eraser(tool) => tool,
            Self::Shape(tool) => tool,
            Self::FloodFill(tool) => tool,
            Self::Select(tool) => tool,
            Self::MagicWand(tool) => tool,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        match self {
            Self::Pencil(tool) => tool.is_active(),
            Self::Eraser(tool) => tool.is_active(),
            Self::Shape(tool) => tool.is_active(),
            Self::FloodFill(tool) => tool.is_active(),
            Self::Select(tool) => tool.is_active(),
            Self::MagicWand(tool) => tool.is_active(),
        }
    }

    /// Returns whether the tool changes the selection, so a stroke needs the selection from
    /// before it for undo.
    pub(crate) fn selects(&self) -> bool {
        matches!(self, Self::Select(_) | Self::MagicWand(_))
    }
}

impl Default for AnyTool {
    fn default() -> Self {
        Self::Pencil(Pencil::new())
    }
}

impl From<Pencil> for AnyTool {
    fn from(tool: Pencil) -> Self {
        Self::Pencil(tool)
    }
}

impl From<Eraser> for AnyTool {
    fn from(tool: Eraser) -> Self {
        Self::Eraser(tool)
    }
}

impl From<ShapeTool> for AnyTool {
    fn from(tool: ShapeTool) -> Self {
        Self::Shape(tool)
    }
}

impl From<FloodFill> for AnyTool {
    fn from(tool: FloodFill) -> Self {
        Self::FloodFill(tool)
    }
}

impl From<SelectTool> for AnyTool {
    fn from(tool: SelectTool) -> Self {
        Self::Select(tool)
    }
}

impl From<MagicWand> for AnyTool {
    fn from(tool: MagicWand) -> Self {
        Self::MagicWand(tool)
    }
}
