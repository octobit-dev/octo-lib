# octobit

Python bindings of [octo-lib](https://github.com/octobit-dev/octo-lib), a deterministic pixel art engine written in Rust. Pixels go in and out as NumPy arrays.

## Install

```
pip install octobit
```

Wheels need Python 3.10 or newer and NumPy 1.24 or newer.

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

`Canvas.apply` applies a batch at once, `Canvas.diff` lists the changes between two canvases, and `Canvas.to_png` and `Canvas.from_png` read and write indexed PNG. Invalid sizes, palettes, coordinates, indices and PNG data raise `octobit.OctoError`, a subclass of `ValueError`.

## License

MIT OR Apache-2.0, at your option.
