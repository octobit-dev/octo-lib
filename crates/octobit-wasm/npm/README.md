# @octobit-dev/lib

[octo-lib](https://github.com/octobit-dev/octo-lib), a deterministic pixel art engine, in WebAssembly for browsers and Node. It gives the same results as the Rust crates, bit for bit.

```js
import { Canvas, init } from '@octobit-dev/lib';

await init();

// A 64x64 canvas with a palette of RGBA colors, filled with index 0.
const canvas = Canvas.create(64, 64, [255, 255, 255, 255, 0, 0, 0, 255]);

// Pixels arrive as x, y and palette index. Redraw only the changed rectangle.
const rect = canvas.apply([3, 4, 1, 5, 6, 1]);
ctx.putImageData(new ImageData(canvas.rgba(rect), rect.width), rect.x, rect.y);

// A photo becomes a 64x64 template in the canvas palette.
const template = canvas.template(photoImageData, 64, 64, 'floyd-steinberg');

const png = canvas.encodePng();
canvas.free();
template.free();
```

Templates, masks, palette files and lines:

```js
import { line, mask, readPalette, writeGpl } from '@octobit-dev/lib';

// How much of a template placed at (10, 8) the canvas shows. remaining is in the format of
// apply, so one call completes the template. Index 4 of the template does not count.
const { matched, total, remaining } = canvas.progress(template, 10, 8, 4);
canvas.apply(remaining);

// Pixels that matched the template in a snapshot and differ after other changes.
const before = canvas.pixels().slice();
// ... more batches arrive ...
const damaged = canvas.damage(template, 10, 8, before, 4);

// 1 for usable pixels, 0 for the rest, row by row.
const circle = mask(64, 64, 'circle');

// .hex, .gpl and .pal files; colors are RGBA bytes, as Canvas.create takes them.
const colors = readPalette(await file.text());
const gpl = writeGpl(colors, 'My palette');

// A premove from (-2, 0) to (5, 2) as a batch in palette index 1. line returns an
// Int32Array, because points may be negative; apply takes only pixels on the canvas.
const pixels = line(-2, 0, 5, 2);
const batch = [];
for (let i = 0; i < pixels.length; i += 2) {
  const [x, y] = [pixels[i], pixels[i + 1]];
  if (x >= 0 && y >= 0 && x < canvas.width && y < canvas.height) batch.push(x, y, 1);
}
canvas.apply(batch);
```

Generated palettes, outlines and lint:

```js
import { fixSemiTransparentPixels, fixUnusedColors, generatePalette, semiTransparentPixels } from '@octobit-dev/lib';

// A 16-color palette for a photo, then the photo in that palette.
const blank = Canvas.create(1, 1, generatePalette(photoImageData, 16));
const sprite = blank.template(photoImageData, 64, 64);
blank.free();

// A new canvas with an outline of index 1 around everything that is not index 0.
const outlined = sprite.outline(1, 0, 'outside', 'eight');

// Rules return x, y pairs; fixes return changes in the format of apply.
outlined.apply(outlined.fixOrphanPixels(outlined.orphanPixels()));

// Palette fixes return the new palette and a table of new indices.
const { palette, remap } = fixUnusedColors(outlined.palette(), outlined.unusedColors());
outlined.setPalette(palette, remap);
sprite.free();
outlined.free();

// RGBA fixes return x, y, r, g, b and a for every changed pixel.
const { data, width } = photoImageData;
const rows = fixSemiTransparentPixels(photoImageData, semiTransparentPixels(photoImageData));
for (let i = 0; i < rows.length; i += 6) data.set(rows.subarray(i + 2, i + 6), (rows[i + 1] * width + rows[i]) * 4);
```

A function whose input is a canvas is a `Canvas` method here, such as `orphanPixels()`; the Python and Rust APIs have module functions for these.

Canvases live in WebAssembly memory, so free them with `free()`. Views returned by `rgba()` and `pixels()` are valid until the next call, which may take them as input; copy them with `.slice()` to keep them. Every other function returns a copy. `index.d.ts` documents every function.

In Node, pass the module bytes to `init`:

```js
import { readFile } from 'node:fs/promises';

await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit.wasm'))));
```

License: MIT OR Apache-2.0.
