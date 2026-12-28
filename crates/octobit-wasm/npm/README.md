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

// pixels() has one byte per pixel, row by row. The same bytes from a server make a canvas.
const copy = Canvas.fromPixels(64, 64, canvas.palette(), canvas.pixels());
copy.free();
```

`apply` returns one rectangle around all changes. When a batch has a few pixels far apart on a large canvas, draw each pixel instead.

A palette without a transparent color has no place for the transparent parts of an image, and `template` often turns them black. Draw such an image on a background color before `getImageData`.

## Bundlers and CSP

Vite 8 needs no configuration. The dev server of Vite 5, 6 and 7 does not find the `.wasm` file until the package is left out of dependency optimization, in `vite.config.ts`:

```ts
export default {
  optimizeDeps: { exclude: ['@octobit-dev/lib'] },
};
```

A page with a Content Security Policy needs `'wasm-unsafe-eval'` in `script-src`.

## More examples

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

canvas.free();
template.free();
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

A call that runs out of memory throws `OctoError` with the code `out-of-memory`, and nothing changes. The module itself can still crash: through a bug, when a call finds the JavaScript stack almost full, or when one of the few allocations that it cannot check fails with the memory full to the last few KiB. That call throws a `WebAssembly.RuntimeError`, or a `RangeError` for the stack, and every later one an `OctoError` with the code `crashed`. `await init()` then starts a new module without loading the file again. The canvases of the old one are lost, and nothing can be read from them any more, so save before that:

```js
try {
  canvas.apply(changes);
} catch (error) {
  if (!(error instanceof WebAssembly.RuntimeError) && error.code !== 'crashed') throw error;
  await init();
  canvas = Canvas.decodePng(lastSavedPng);
}
```

The types need TypeScript 5.7 or newer and the `DOM` lib, which TypeScript includes by default.

In Node, pass the module bytes to `init`:

```js
import { readFile } from 'node:fs/promises';

await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit.wasm'))));
```

## Documents and .octo

Layered documents and `.octo` files are in a second entry, `@octobit-dev/lib/document`, with its own module of about 240 KB gzipped, so pages that only draw on a canvas do not load it. It has its own `init`.

```js
import { readFile, writeFile } from 'node:fs/promises';
import { Document, init, readOcto, writeOcto } from '@octobit-dev/lib/document';

await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit-document.wasm'))));

// An 8x8 indexed document: transparent, red and blue, with index 0 as the transparent index.
const doc = Document.withPalette(8, 8, [0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255], 0);
const ink = doc.addLayer('ink', 'indexed');

// Every edit returns what to redraw and is one undo step.
const changes = doc.writeIndexed(ink, 0, 1, 2, { width: 2, height: 1, data: new Uint8Array([1, 2]) });
console.log(changes); // a cel change, then pixels in { x: 1, y: 2, width: 2, height: 1 }

// The composite of frame 0 as RGBA bytes, a view valid until the next call into the module.
const rgba = doc.composite(0, { x: 0, y: 2, width: 4, height: 1 });
console.log([...rgba]);

// Until the format is frozen, .octo files are drafts, which readOcto opens only on request.
await writeFile('sprite.octo', writeOcto(doc));
const { document, info } = readOcto(await readFile('sprite.octo'), { allowDraft: true });
console.log(document.layers().map((layer) => layer.name), info.version, document.equals(doc));

doc.free();
document.free();
info.free();
```

A `Document` and an `OctoInfo` live in WebAssembly memory, so free them. Layers come from `layers()` depth first, each list bottom to top, with ids that stay the same across undo, redo and saving. Pass the `info` from `readOcto` to `writeOcto` to keep the file's name, metadata, history and unknown chunks. The history of a file holds everything that was ever drawn while it was recorded, also what was erased since; `writeOcto(doc, info, { history: false })` leaves it out. The two modules do not share objects: a `Canvas` cannot go into a `Document`. They also crash and restart on their own, each with its own `init`. A crash of this one takes every `Document` with its undo history and every `OctoInfo`, so keep the bytes of the last `writeOcto`.

`document.d.ts` documents every function.

License: MIT OR Apache-2.0.
