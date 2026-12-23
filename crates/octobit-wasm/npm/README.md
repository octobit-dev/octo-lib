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

// A premove from (0, 0) to (5, 2) as a batch in palette index 1.
const pixels = line(0, 0, 5, 2);
const batch = [];
for (let i = 0; i < pixels.length; i += 2) batch.push(pixels[i], pixels[i + 1], 1);
canvas.apply(batch);
```

Canvases live in WebAssembly memory, so free them with `free()`. Views returned by `rgba()` and `pixels()` are valid until the next call; copy them with `.slice()` to keep them. Every other function returns a copy. `index.d.ts` documents every function.

In Node, pass the module bytes to `init`:

```js
import { readFile } from 'node:fs/promises';

await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit.wasm'))));
```

License: MIT OR Apache-2.0.
