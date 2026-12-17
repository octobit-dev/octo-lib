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

Canvases live in WebAssembly memory, so free them with `free()`. Views returned by `rgba()` and `pixels()` are valid until the next call; copy them with `.slice()` to keep them. `index.d.ts` documents every function.

In Node, pass the module bytes to `init`:

```js
import { readFile } from 'node:fs/promises';

await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit.wasm'))));
```

License: MIT OR Apache-2.0.
