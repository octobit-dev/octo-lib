"""Deterministic pixel art engine: palettes, indexed canvases, replay of pixel changes,
regions, lint rules and fixes, masks, templates, palette files, layered documents with undo
and .octo files."""

from collections.abc import Iterator, Sequence
from contextlib import AbstractContextManager
from typing import Literal

import numpy as np
from numpy.typing import ArrayLike, NDArray

ErrorCode = Literal[
    "invalid-argument",
    "out-of-memory",
    "out-of-bounds",
    "index-out-of-palette",
    "invalid-png",
    "invalid-palette",
    "invalid-palette-file",
    "unknown-layer",
    "not-pixel-layer",
    "locked",
    "frame-out-of-range",
    "invalid-move",
    "too-deep",
    "last-frame",
    "format-mismatch",
    "no-transparent-index",
    "invalid-octo",
    "unsupported-octo",
    "draft",
    "limit",
]

class OctoError(ValueError):
    """An invalid size, palette, coordinate, palette index, layer, frame, PNG, palette file
    or .octo file. An integer argument outside int64 raises it too, with the code
    invalid-argument. A call that raises it changes nothing.

    >>> try:
    ...     octobit.Document(4, 4).layer(7)
    ... except octobit.OctoError as e:
    ...     print(e.code)
    unknown-layer
    """

    code: ErrorCode | None
    """A stable code, the same as in the npm package. None only for an OctoError that
    Python code raises itself."""

class Palette:
    """An ordered list of 1 to 256 RGBA colors. Canvas pixels refer to colors by index."""

    def __init__(self, colors: Sequence[tuple[int, ...]] | ArrayLike) -> None:
        """Creates a palette from (r, g, b) or (r, g, b, a) tuples, or from a NumPy array of
        shape (n, 3) or (n, 4). Colors without alpha are opaque."""
    def __len__(self) -> int:
        """Returns the number of colors."""
    def colors(self) -> NDArray[np.uint8]:
        """Returns the colors as a new uint8 array of shape (n, 4)."""
    def index_of(self, color: Sequence[int]) -> int | None:
        """Returns the index of the first color equal to an (r, g, b) or (r, g, b, a) tuple,
        or None if the palette does not hold it."""
    @staticmethod
    def read(text: str) -> Palette:
        """Reads a palette file and detects the format from the first non-empty line:
        "GIMP Palette" reads GPL, "JASC-PAL" reads PAL, anything else reads HEX."""
    @staticmethod
    def read_hex(text: str) -> Palette:
        """Reads a Lospec .hex file: one RRGGBB or RRGGBBAA color per line, # optional."""
    @staticmethod
    def read_gpl(text: str) -> Palette:
        """Reads a GIMP .gpl file, with or without an alpha column. Names are ignored."""
    @staticmethod
    def read_pal(text: str) -> Palette:
        """Reads a JASC .pal file, as written by Paint Shop Pro."""
    def to_hex(self) -> str:
        """Returns the palette as a Lospec .hex file: one lowercase rrggbb line per color,
        rrggbbaa for colors that are not fully opaque."""
    def to_gpl(self, name: str) -> str:
        """Returns the palette as a GIMP .gpl file with name in its Name: line. A palette
        with a color that is not fully opaque gets an alpha column."""
    def to_pal(self) -> str:
        """Returns the palette as a JASC .pal file with \\r\\n line endings. Raises OctoError
        for a color that is not fully opaque."""
    def __eq__(self, other: object) -> bool: ...

class Canvas:
    """A grid of palette indices and the palette they refer to."""

    def __init__(self, width: int, height: int, palette: Palette, fill: int = 0) -> None:
        """Creates a canvas of width x height pixels, at most 64 Mi, all set to the palette
        index fill."""
    @staticmethod
    def from_array(array: ArrayLike, palette: Palette) -> Canvas:
        """Creates a canvas of at most 64 Mi pixels from a 2D integer array of palette
        indices, shape (height, width)."""
    @staticmethod
    def from_png(data: bytes) -> Canvas:
        """Reads an indexed PNG: its pixels and its palette, indices exactly as stored. At most
        64 Mi pixels."""
    @property
    def width(self) -> int:
        """Width in pixels."""
    @property
    def height(self) -> int:
        """Height in pixels."""
    @property
    def palette(self) -> Palette:
        """The palette of the canvas."""
    def pixels(self) -> NDArray[np.uint8]:
        """Returns a copy of the palette indices, a uint8 array of shape (height, width)."""
    def get(self, x: int, y: int) -> int:
        """Returns the palette index at column x and row y."""
    def apply(
        self, changes: Sequence[tuple[int, int, int]] | ArrayLike
    ) -> tuple[int, int, int, int] | None:
        """Sets pixels from (x, y, index) rows, all or nothing. Later rows win. Returns the
        rectangle (x, y, width, height) around the listed pixels, or None for an empty batch."""
    def diff(self, other: Canvas) -> NDArray[np.uint32]:
        """Returns the (x, y, index) rows that turn this canvas into other, in row order."""
    def diff_rect(
        self, other: Canvas, x: int, y: int, width: int, height: int
    ) -> NDArray[np.uint32]:
        """Returns the (x, y, index) rows inside the rectangle that turn this canvas into
        other, in row order. The rectangle must lie inside the canvas; an empty one gives
        no rows."""
    def regions(
        self, connectivity: Literal["four", "eight"] = "four"
    ) -> tuple[NDArray[np.uint32], NDArray[np.uint32]]:
        """Splits the canvas into connected areas of one palette index. "four" connects
        edge neighbours, "eight" also corner neighbours.

        Returns (labels, table). labels has the shape (height, width) and holds the region
        of every pixel. table has the shape (n, 6), row i for region i, with the columns
        index, size, x, y, width, height: the palette index, the pixel count and the
        bounding rectangle. Regions are numbered in the order a row-by-row scan meets their
        first pixel."""
    def upscale(self, factor: int) -> Canvas:
        """Returns a new canvas factor times as wide and high, with the same palette. Every
        pixel becomes a factor x factor block. At most 64 Mi pixels."""
    def scale2x(self) -> Canvas:
        """Returns a new canvas twice as wide and high, with the same palette, scaled with
        Scale2x: diagonal steps are rounded off and no new index appears. At most 64 Mi
        pixels."""
    def outline(
        self,
        index: int,
        transparent: int,
        side: Literal["outside", "inside"] = "outside",
        connectivity: Literal["four", "eight"] = "four",
    ) -> Canvas:
        """Returns a new canvas with a 1-pixel outline of palette index index around the
        shapes: every pixel whose index is not transparent. "outside" turns transparent
        pixels next to a shape into the outline, "inside" the shape's own edge pixels. "four"
        connects edge neighbours, "eight" also corner neighbours. The image border is not an
        edge. Both indices must be in the palette."""
    def set_palette(self, palette: Palette, remap: ArrayLike | None = None) -> None:
        """Replaces the palette. With remap, a 1D integer array of new indices by old index,
        every pixel first takes remap[index], as after fix_unused_colors or
        fix_near_duplicate_colors. remap must cover every index the canvas uses. A value
        outside 0 to 255 or the new palette is index-out-of-palette, and an integer outside
        int64 in a list is invalid-argument. Either every pixel ends
        up inside the new palette and the canvas changes, or the call raises OctoError and
        nothing changes."""
    def copy(self) -> Canvas:
        """Returns an independent copy of the canvas."""
    def to_png(self) -> bytes:
        """Encodes the canvas and its palette as an indexed PNG."""
    def template(
        self, image: NDArray[np.uint8], width: int, height: int, dither: str = "none"
    ) -> Canvas:
        """Turns an RGBA image of shape (h, w, 4) into a new width x height canvas, at most
        64 Mi pixels, in this canvas's palette. dither is "none", "bayer" (a 4x4 matrix) or
        "floyd-steinberg". A pixel with alpha below 128 takes the first fully transparent palette
        color. Without one, it takes the color nearest to its RGB, which is often black."""
    def __eq__(self, other: object) -> bool: ...

class Replay(Iterator[tuple[int, NDArray[np.uint8]]]):
    """Applies pixel changes to a copy of a canvas in chunks and yields (applied, pixels)."""

    def __iter__(self) -> Replay: ...
    def __next__(self) -> tuple[int, NDArray[np.uint8]]: ...

def replay(canvas: Canvas, changes: ArrayLike, every: int) -> Replay:
    """Applies (x, y, index) rows to a copy of canvas, every rows at a time, and yields the
    number of rows applied so far and a copy of the pixels after each chunk."""

def decode_png(data: bytes) -> NDArray[np.uint8]:
    """Decodes a PNG of any color type into a uint8 RGBA array of shape (h, w, 4). At most
    64 Mi pixels."""

def generate_palette(image: NDArray[np.uint8], colors: int) -> Palette:
    """Picks a palette of at most colors colors, 1 to 256, for an RGBA image of shape
    (h, w, 4), with k-means in OKLab and no randomness. Colors are opaque and sorted by
    lightness; if the image has pixels with alpha below 128, transparent black comes first and
    takes one of the slots. An image with few colors gets exactly those. Counting the colors
    needs up to 8 bytes of scratch memory per pixel."""

class Template:
    """An image of palette indices placed on a canvas at (x, y), to compare canvases with.
    Pixels with the skip index do not count; parts past the right or bottom edge of the
    canvas are clipped."""

    def __init__(
        self, image: Canvas | ArrayLike, x: int, y: int, skip: int | None = None
    ) -> None:
        """Places image, a Canvas or a 2D integer array of palette indices of shape
        (height, width) and at most 64 Mi pixels, with its top left corner at (x, y). An
        array value outside 0 to 255 raises OctoError invalid-argument."""
    @property
    def x(self) -> int:
        """Column of the top left corner on the canvas."""
    @property
    def y(self) -> int:
        """Row of the top left corner on the canvas."""
    @property
    def skip(self) -> int | None:
        """The palette index that does not count, or None."""
    def progress(self, canvas: Canvas) -> tuple[int, int, NDArray[np.uint32]]:
        """Returns (matched, total, remaining): template pixels the canvas matches, template
        pixels that count, and the (x, y, index) rows that still differ, in row order.
        canvas.apply(remaining) completes the template."""
    def damage(self, before: Canvas, after: Canvas) -> NDArray[np.uint32]:
        """Returns the (x, y, index) rows of template pixels that matched in before and
        differ in after, in row order. after.apply(damage) repairs them."""

ORPHAN_PIXEL: Literal["orphan-pixel"]
"""Stable id of the orphan pixel rule."""

OFF_PALETTE: Literal["off-palette"]
"""Stable id of the off-palette rule."""

DOUBLE_PIXEL: Literal["double-pixel"]
"""Stable id of the double pixel rule."""

UNUSED_COLOR: Literal["unused-color"]
"""Stable id of the unused color rule."""

NEAR_DUPLICATE_COLOR: Literal["near-duplicate-color"]
"""Stable id of the near-duplicate color rule."""

SEMI_TRANSPARENT_PIXEL: Literal["semi-transparent-pixel"]
"""Stable id of the semi-transparent pixel rule."""

NEAR_DUPLICATE_DISTANCE: float
"""The default threshold of near_duplicate_colors: an OKLab distance of 0.02, about the
smallest difference people see between two colors side by side."""

def orphan_pixels(canvas: Canvas) -> NDArray[np.uint32]:
    """Returns the (x, y) rows, in row order, of pixels with no neighbour of their own
    palette index among the up to 8 pixels around them. A 1x1 canvas has none."""

def off_palette(image: NDArray[np.uint8], palette: Palette) -> NDArray[np.uint32]:
    """Returns the (x, y) rows, in row order, of pixels of an RGBA image of shape (h, w, 4)
    whose exact color is not in palette. A fully transparent pixel is on the palette when
    the palette has any fully transparent color."""

def double_pixels(canvas: Canvas) -> NDArray[np.uint32]:
    """Returns the (x, y) rows, in row order, of doubles: the corner pixel of an L in a
    1-pixel line, which makes the line look 2 pixels thick."""

def semi_transparent_pixels(image: NDArray[np.uint8]) -> NDArray[np.uint32]:
    """Returns the (x, y) rows, in row order, of pixels of an RGBA image of shape (h, w, 4)
    with alpha between 1 and 254."""

def unused_colors(canvas: Canvas) -> NDArray[np.uint32]:
    """Returns the palette indices that no pixel of canvas uses, in order."""

def near_duplicate_colors(
    palette: Palette, threshold: float = NEAR_DUPLICATE_DISTANCE
) -> NDArray[np.uint32]:
    """Returns (index, other) rows, the lower index first and sorted, for pairs of palette
    colors with the same alpha and an OKLab distance below threshold. Two fully transparent
    colors and exact duplicates are always pairs when threshold is above 0, however small.
    Raises OctoError for a threshold below 0 or NaN."""

def fix_orphan_pixels(canvas: Canvas, findings: ArrayLike) -> NDArray[np.uint32]:
    """Returns the (x, y, index) rows, in row order, that fix the (x, y) findings of
    orphan_pixels. Orphans are fixed in row order, and each takes the most common index among
    its neighbours that are not orphans or are already fixed, or among all of them if there are
    none. Findings must lie inside the canvas; pixels that are not orphans are skipped."""

def fix_double_pixels(canvas: Canvas, findings: ArrayLike) -> NDArray[np.uint32]:
    """Returns the (x, y, index) rows, in row order, that fix the (x, y) findings of
    double_pixels: each double takes the most common other index among its neighbours.
    Findings must lie inside the canvas; pixels that are not doubles are skipped."""

def fix_off_palette(
    image: NDArray[np.uint8], palette: Palette, findings: ArrayLike
) -> NDArray[np.uint32]:
    """Returns the (x, y, r, g, b, a) rows, in row order, that fix the (x, y) findings of
    off_palette: each pixel takes the nearest palette color in OKLab. Findings must lie
    inside the image; pixels on the palette are skipped.
    image[rows[:, 1], rows[:, 0]] = rows[:, 2:] applies them."""

def fix_semi_transparent_pixels(
    image: NDArray[np.uint8], findings: ArrayLike
) -> NDArray[np.uint32]:
    """Returns the (x, y, r, g, b, a) rows, in row order, that fix the (x, y) findings of
    semi_transparent_pixels: alpha 128 and above becomes 255, below 128 becomes 0. Findings
    must lie inside the image; other pixels are skipped."""

def fix_unused_colors(
    palette: Palette, findings: ArrayLike
) -> tuple[Palette, NDArray[np.uint8]]:
    """Returns (palette, remap): the palette without the unused colors in findings, palette
    indices as unused_colors returns them, and 256 new indices, one per old index, so
    remap[canvas.pixels()] gives the new pixels. Later colors move down; a removed color maps
    to the nearest remaining one; if every color is listed, color 0 stays."""

def fix_near_duplicate_colors(
    palette: Palette, findings: ArrayLike
) -> tuple[Palette, NDArray[np.uint8]]:
    """Returns (palette, remap) as fix_unused_colors does, after merging every (index, other)
    pair in findings, in either order, into its lower index. Pairs that share a color merge
    into the lowest index among them."""

def mask(
    width: int, height: int, shape: Literal["full", "square", "circle", "triangle"]
) -> NDArray[np.uint8]:
    """Returns the usable pixels of a width x height canvas of shape as a uint8 array of
    shape (height, width), 1 for usable and 0 for not. "square" is the largest centered
    square, "circle" the circle inside it, "triangle" has its base along the bottom edge
    and its apex at the middle of the top edge. At most 64 Mi pixels."""

def mask_from_alpha(image: NDArray[np.uint8]) -> NDArray[np.uint8]:
    """Returns 1 where the alpha of an RGBA image of shape (h, w, 4) is 128 or more, else 0,
    as a uint8 array of shape (h, w). At most 64 Mi pixels."""

def line(x0: int, y0: int, x1: int, y1: int) -> NDArray[np.int32]:
    """Returns the pixels of a straight line from (x0, y0) to (x1, y1), both included, as
    int32 (x, y) rows in drawing order: max(|dx|, |dy|) + 1 Bresenham pixels. Points may be
    negative. Raises OctoError for a coordinate outside int32 or a line longer than 2**26
    pixels."""

ColorMode = Literal["indexed", "rgba"]
LayerKind = Literal["indexed", "rgba", "group"]
BlendMode = Literal[
    "normal",
    "multiply",
    "screen",
    "overlay",
    "darken",
    "lighten",
    "hard-light",
    "difference",
    "exclusion",
    "addition",
    "subtract",
]
ChangeKind = Literal[
    "pixels", "cel", "layer", "layers", "frames", "canvas", "palette", "color-mode"
]

class Change:
    """What a call changed, frozen and compared by value. layer is set for pixels, cel and
    layer; frame for pixels and cel; rect, (x, y, width, height) on the canvas, for pixels
    only. pixels means redraw rect, cel means read Document.cel again, the other kinds
    redraw everything."""

    kind: ChangeKind
    layer: int | None
    frame: int | None
    rect: tuple[int, int, int, int] | None

class Layer:
    """A layer at the time of the call, frozen and compared by value. Ids start at 1 and are
    never reused. parent is None at the root; children are ids bottom to top: the layers of a
    group, or the layers clipped to a pixel layer. opacity is 0 to 255. blend_mode says how
    the layer mixes with what is below it."""

    id: int
    name: str
    kind: LayerKind
    visible: bool
    locked: bool
    opacity: int
    blend_mode: BlendMode
    parent: int | None
    children: tuple[int, ...]

class Cel:
    """Where a cel's image lies on the canvas, frozen and compared by value. x and y may be
    negative; pixels off the canvas are kept."""

    x: int
    y: int
    width: int
    height: int
    opacity: int

class OctoInfo:
    """What a .octo file keeps next to the document (name, metadata, editor state,
    history log, unknown chunks that are safe to copy), carried from read_octo to
    write_octo unread."""

    @property
    def version(self) -> int:
        """The version of the file it was read from, 1 or 2. write_octo always writes 2."""

class Document:
    """A layered document with frames, a palette and undo history. Every edit is one undo
    step and returns a list of Change; an empty list means nothing changed and no step. A
    call that raises changes nothing. Use a document from one thread at a time: while
    composite or write_octo runs on it, an edit from another thread raises RuntimeError.
    Only the end of a step waits for them.

    >>> doc = octobit.Document(16, 16, "rgba")
    >>> ink = doc.add_layer("ink")
    >>> white = np.full((1, 2, 4), 255, dtype=np.uint8)
    >>> [c.rect for c in doc.write_rgba(ink, 0, 2, 3, white)]
    [None, (2, 3, 2, 1)]
    >>> [c.kind for c in doc.undo()]
    ['cel', 'pixels']
    """

    def __init__(self, width: int, height: int, color_mode: ColorMode = "indexed") -> None:
        """An empty document: one frame of 100 ms, no layers, a palette of one transparent
        color that is also the transparent index 0, and nothing to undo. Sides are 1 to
        65535 pixels with at most 64 Mi pixels."""
    @staticmethod
    def with_palette(
        width: int, height: int, palette: Palette, transparent_index: int | None
    ) -> Document:
        """An indexed document with a palette and a transparent index, or None if every
        index is a color.

        >>> pico = octobit.Palette([(0, 0, 0, 0), (255, 0, 77), (41, 173, 255)])
        >>> doc = octobit.Document.with_palette(32, 32, pico, 0)
        """
    @property
    def width(self) -> int: ...
    @property
    def height(self) -> int: ...
    @property
    def color_mode(self) -> ColorMode:
        """The format a UI offers for new layers and export. Layers keep their own."""
    @property
    def transparent_index(self) -> int | None:
        """The palette index that draws nothing, or None."""
    @property
    def frame_count(self) -> int: ...
    @property
    def can_undo(self) -> bool: ...
    @property
    def can_redo(self) -> bool: ...
    @property
    def palette(self) -> Palette: ...
    def frame_durations(self) -> list[int]:
        """How long each frame shows, in milliseconds."""
    def layers(self) -> list[Layer]:
        """Every layer, depth first: each list bottom to top, a group before its children."""
    def layer(self, id: int) -> Layer:
        """One layer. Raises OctoError unknown-layer."""
    def cel(self, layer: int, frame: int) -> Cel | None:
        """The cel of a layer in a frame, or None for no cel or a group. Raises OctoError
        frame-out-of-range for a missing frame."""
    def composite(
        self, frame: int = 0, rect: tuple[int, int, int, int] | None = None
    ) -> NDArray[np.uint8]:
        """The composite of frame inside rect, (x, y, width, height), the whole canvas by
        default, as a new uint8 array of shape (height, width, 4). An empty rectangle or one
        outside the canvas raises OctoError out-of-bounds, a missing frame
        frame-out-of-range.

        >>> doc.composite(0, (0, 0, 4, 2)).shape
        (2, 4, 4)
        """
    def cel_pixels(self, layer: int, frame: int) -> NDArray[np.uint8] | None:
        """A copy of the cel's whole image: shape (h, w) for an indexed layer, (h, w, 4) for
        RGBA. None for no cel or a group. Raises OctoError frame-out-of-range for a missing
        frame."""
    def add_layer(
        self,
        name: str,
        kind: LayerKind | None = None,
        *,
        above: int | None = None,
        below: int | None = None,
        inside: int | None = None,
    ) -> int:
        """Adds a layer of kind, the color mode by default, and returns its id. At most one
        of above, below and inside, each a layer id; none puts it on top of the root list.

        >>> fx = doc.add_layer("fx", "group")
        >>> glow = doc.add_layer("glow", "rgba", inside=fx)
        """
    def remove_layer(self, id: int) -> list[Change]:
        """Removes a layer and its children."""
    def rename_layer(self, id: int, name: str) -> list[Change]: ...
    def move_layer(
        self,
        id: int,
        *,
        above: int | None = None,
        below: int | None = None,
        inside: int | None = None,
    ) -> list[Change]:
        """Moves a layer as add_layer places one. Raises OctoError invalid-move for a place
        relative to the layer itself or inside its own subtree."""
    def set_visible(self, id: int, visible: bool) -> list[Change]: ...
    def set_locked(self, id: int, locked: bool) -> list[Change]:
        """A locked layer refuses pixel writes with OctoError locked."""
    def set_opacity(self, id: int, opacity: int) -> list[Change]:
        """Sets the layer opacity, 0 to 255."""
    def set_blend_mode(self, id: int, mode: BlendMode) -> list[Change]:
        """Sets how the layer mixes with what is below it, as spec/octo.md section 5.3
        defines. A layer clipped to a pixel layer mixes with that layer's pixels and never
        reaches outside them. A normal group draws its children onto the layers below it at
        every opacity; a group with another mode composites its children on their own
        first."""
    def add_frame(self, index: int | None = None) -> list[Change]:
        """Inserts a frame of 100 ms without cels at index, 0 to frame_count, the end by
        default."""
    def remove_frame(self, index: int) -> list[Change]:
        """Removes a frame and its cels. Raises OctoError last-frame for the only one."""
    def move_frame(self, src: int, dst: int) -> list[Change]: ...
    def set_frame_duration(self, frame: int, duration: int) -> list[Change]:
        """Sets how long a frame shows, 1 to 65535 milliseconds."""
    def write_indexed(
        self, layer: int, frame: int, x: int, y: int, pixels: ArrayLike
    ) -> list[Change]:
        """Writes a 2D integer array of palette indices, shape (h, w), with its top left at
        (x, y) on the canvas. The transparent index erases. Creates or grows the cel; linked
        cels change too. Raises OctoError frame-out-of-range for a missing frame.

        >>> ink = doc.add_layer("ink", "indexed")
        >>> changes = doc.write_indexed(ink, 0, x=4, y=4, pixels=[[1, 2], [2, 1]])
        """
    def write_rgba(
        self, layer: int, frame: int, x: int, y: int, image: NDArray[np.uint8]
    ) -> list[Change]:
        """Writes a uint8 RGBA array of shape (h, w, 4); alpha 0 erases. Otherwise as
        write_indexed."""
    def set_palette(self, palette: Palette) -> list[Change]:
        """Replaces the palette. Raises OctoError index-out-of-palette if a pixel uses an
        index the new palette lacks."""
    def resize_canvas(
        self, width: int, height: int, offset_x: int = 0, offset_y: int = 0
    ) -> list[Change]:
        """Resizes the canvas and moves every cel by the offset, which may be negative."""
    def undo(self) -> list[Change]: ...
    def redo(self) -> list[Change]: ...
    def begin_step(self) -> None:
        """Edits until end_step undo as one step. Steps nest; the outermost counts. Call
        end_step also after an error, or use step()."""
    def end_step(self) -> None:
        """Ends a step. Without an open one it does nothing. Waits while another thread runs
        composite or write_octo on the document."""
    def step(self) -> AbstractContextManager[None]:
        """with doc.step(): runs begin_step and end_step, also when the block raises. Edits
        made before an exception stay, as one undo step. Leaving the block waits while
        another thread runs composite or write_octo on the document.

        >>> with doc.step():
        ...     doc.set_opacity(ink, 128)
        ...     doc.rename_layer(ink, "line")
        """
    def __eq__(self, other: object) -> bool:
        """Same size, frames, palette, layers, cels, pixels and ids. History is not
        compared."""

def read_octo(
    data: bytes | bytearray | memoryview, allow_draft: bool = False
) -> tuple[Document, OctoInfo]:
    """Reads a .octo file of version 1 or 2 from bytes or any other C-contiguous buffer of
    bytes, without copying it. Version 2 drafts (every file until the format
    freezes) raise OctoError draft unless allow_draft is set.

    >>> doc, info = octobit.read_octo(open("hero.octo", "rb").read(), allow_draft=True)
    """

def write_octo(
    document: Document, info: OctoInfo | None = None, *, history: bool = True
) -> bytes:
    """Writes a version 2 .octo file, the same bytes for the same document and info on every
    platform. Pass the info from read_octo to keep the file's name, metadata, editor
    state and history.

    The history log holds everything that was ever drawn while it was recorded, also what
    was erased or undone since. If the document changed after read_octo, the log gets a
    marked gap and the new state. history=False leaves the log out, for example in a file
    to publish.

    >>> open("hero.octo", "wb").write(octobit.write_octo(doc, info))
    >>> open("public.octo", "wb").write(octobit.write_octo(doc, info, history=False))
    """
