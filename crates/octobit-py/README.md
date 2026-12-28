# octobit

Python bindings of [octo-lib](https://github.com/octobit-dev/octo-lib), a deterministic pixel art engine written in Rust. Pixels go in and out as NumPy arrays.

## Install

```
pip install octobit
```

Wheels need Python 3.10 or newer and NumPy 1.24 or newer. They exist for Linux with glibc 2.28 or newer (x86_64 and ARM64), macOS (Intel and Apple silicon) and Windows (x64). There are none for Alpine or a free-threaded Python; pip then tries to build the package from source, which needs Rust.

## Example

Replay a stream of pixel events and take a snapshot every 1000 events:

```python
import numpy as np
import octobit

palette = octobit.Palette([(255, 255, 255), (0, 0, 0), (230, 40, 40)])
canvas = octobit.Canvas(64, 64, palette)

# One row per event: x, y, palette index.
events = np.array([[3, 4, 1], [5, 6, 2], [3, 4, 2]] * 1000)

for applied, pixels in octobit.replay(canvas, events, every=1000):
    print(applied, np.count_nonzero(pixels))
```

Changes must be integers. A pandas column of type `Int64` becomes an array of objects, so convert it: `df[["x", "y", "color"]].to_numpy(dtype="int64")`. Coordinates come back as `uint32`, so cast them before you subtract.

Find connected regions, lint findings and the pixels a template still needs, all as NumPy arrays:

```python
labels, table = canvas.regions("eight")  # table columns: index, size, x, y, width, height
large = table[table[:, 1] >= 10]

orphans = octobit.orphan_pixels(canvas)  # (x, y) rows
off = octobit.off_palette(octobit.decode_png(data), palette)

template = octobit.Template(np.array([[1, 2], [2, 1]]), x=10, y=10)
matched, total, remaining = template.progress(canvas)
canvas.apply(remaining)  # completes the template

usable = octobit.mask(64, 64, "circle")  # 1 for usable pixels, 0 for the rest
points = octobit.line(0, 0, 63, 20)  # (x, y) int32 rows
```

Palette files are read and written as text, so the caller does the file I/O:

```python
palette = octobit.Palette.read(open("pico-8.hex").read())  # .hex, .gpl or .pal
gpl = palette.to_gpl("PICO-8")
```

`Canvas.upscale(4)` and `Canvas.scale2x()` return enlarged canvases with the same palette.

Generate a palette, draw an outline and fix lint findings:

```python
palette = octobit.generate_palette(photo, 16)  # photo: uint8 array of shape (h, w, 4)
sprite = octobit.Canvas(1, 1, palette).template(photo, 64, 64)
outlined = sprite.outline(1, 0, "outside", "eight")  # index 1 around everything but index 0

outlined.apply(octobit.fix_orphan_pixels(outlined, octobit.orphan_pixels(outlined)))

# Palette fixes return the new palette and a table of 256 new indices.
palette, remap = octobit.fix_unused_colors(outlined.palette, octobit.unused_colors(outlined))
outlined.set_palette(palette, remap)

# RGBA fixes return (x, y, r, g, b, a) rows.
rows = octobit.fix_semi_transparent_pixels(photo, octobit.semi_transparent_pixels(photo))
photo[rows[:, 1], rows[:, 0]] = rows[:, 2:]
```

`Canvas.apply` applies a batch at once, `Canvas.diff` and `Canvas.diff_rect` list the changes between two canvases, and `Canvas.to_png` and `Canvas.from_png` read and write indexed PNG.

## Documents and .octo

A `Document` has layers, groups, frames, a palette and undo history, and reads and writes `.octo` files, the format of OctoBit Studio:

```python
import numpy as np
import octobit

palette = octobit.Palette([(0, 0, 0, 0), (255, 0, 77), (41, 173, 255)])
doc = octobit.Document.with_palette(32, 32, palette, 0)  # index 0 is transparent

ground = doc.add_layer("ground", "indexed")
doc.write_indexed(ground, 0, x=0, y=28, pixels=np.full((4, 32), 2))
fx = doc.add_layer("fx", "group")
glow = doc.add_layer("glow", "rgba", inside=fx)
doc.write_rgba(glow, 0, x=10, y=10, image=np.full((4, 4, 4), 255, dtype=np.uint8))

with doc.step():  # one undo step
    doc.set_opacity(fx, 128)
    doc.rename_layer(glow, "light")
doc.undo()

doc.add_frame()
doc.set_frame_duration(1, 250)
picture = doc.composite(0)  # uint8 array of shape (32, 32, 4)

data = octobit.write_octo(doc)
again, info = octobit.read_octo(data, allow_draft=True)
assert again == doc
print([(layer.id, layer.name, layer.kind) for layer in again.layers()])
```

Every edit returns a list of `Change` that tells a UI what to redraw. A layer's `children` are the layers of a group or the layers clipped to a pixel layer, and `remove_layer` removes them with it. `cel`, `cel_pixels`, `composite` and the `write_` methods raise `OctoError` with the code `frame-out-of-range` for a frame the document lacks. Version 2 files are drafts until the format is frozen, so `read_octo` opens them only with `allow_draft=True`. Pass the `info` from `read_octo` back to `write_octo` to keep the file's name, metadata, editor state and history. The history of a file holds everything that was ever drawn while it was recorded, also what was erased since; `write_octo(doc, info, history=False)` leaves it out.

## Errors

Invalid sizes, palettes, coordinates, indices, layers, frames, PNG data, palette files and `.octo` files, and integers outside int64, raise `octobit.OctoError`, a subclass of `ValueError`. Its `code` is a stable string, the same as in the npm package, for example `unknown-layer`, `locked` or `draft`. Arguments of the wrong type raise `TypeError`.

A canvas, a mask and a line hold at most 64 Mi pixels (67108864), as documents and PNG files do. A larger one raises `OctoError` with the code `out-of-memory`, also when it would be the result of `upscale` or `template`. Images that a function only reads, such as the photo for `generate_palette` and `template` or the input of the lint rules, have no limit.

The module needs the GIL: a free-threaded Python turns it on when it imports `octobit`.

## License

MIT OR Apache-2.0, at your option.
