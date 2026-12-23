"""Deterministic pixel art engine: palettes, indexed canvases and replay of pixel changes."""

from collections.abc import Iterator, Sequence

import numpy as np
from numpy.typing import ArrayLike, NDArray

class OctoError(ValueError):
    """An invalid size, palette, coordinate, palette index or PNG file."""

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
    def __eq__(self, other: object) -> bool: ...

class Canvas:
    """A grid of palette indices and the palette they refer to."""

    def __init__(self, width: int, height: int, palette: Palette, fill: int = 0) -> None:
        """Creates a canvas of width x height pixels, all set to the palette index fill."""
    @staticmethod
    def from_array(array: ArrayLike, palette: Palette) -> Canvas:
        """Creates a canvas from a 2D integer array of palette indices, shape (height, width)."""
    @staticmethod
    def from_png(data: bytes) -> Canvas:
        """Reads an indexed PNG: its pixels and its palette, indices exactly as stored."""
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
    def copy(self) -> Canvas:
        """Returns an independent copy of the canvas."""
    def to_png(self) -> bytes:
        """Encodes the canvas and its palette as an indexed PNG."""
    def template(
        self, image: NDArray[np.uint8], width: int, height: int, dither: str = "none"
    ) -> Canvas:
        """Turns an RGBA image of shape (h, w, 4) into a new width x height canvas in this
        canvas's palette. dither is "none", "bayer" or "floyd-steinberg"."""
    def __eq__(self, other: object) -> bool: ...

class Replay(Iterator[tuple[int, NDArray[np.uint8]]]):
    """Applies pixel changes to a copy of a canvas in chunks and yields (applied, pixels)."""

    def __iter__(self) -> Replay: ...
    def __next__(self) -> tuple[int, NDArray[np.uint8]]: ...

def replay(canvas: Canvas, changes: ArrayLike, every: int) -> Replay:
    """Applies (x, y, index) rows to a copy of canvas, every rows at a time, and yields the
    number of rows applied so far and a copy of the pixels after each chunk."""

def decode_png(data: bytes) -> NDArray[np.uint8]:
    """Decodes a PNG of any color type into a uint8 RGBA array of shape (h, w, 4)."""
