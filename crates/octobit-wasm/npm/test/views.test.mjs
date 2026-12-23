// Views of the WebAssembly memory passed back into the library. Every test loads its own
// module instance, so the memory starts small and the call has to grow it, which detaches the
// view while the call runs.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const bytes = readFileSync(new URL('../octobit.wasm', import.meta.url));
let instances = 0;

// Returns the package bound to a new module instance.
async function fresh() {
  instances += 1;
  const lib = await import(`../index.js?instance=${instances}`);
  await lib.init(bytes);
  return lib;
}

const SIZE = 1024;
const BLACK = [0, 0, 0, 255];
const GLASS = [90, 160, 220, 100];

// x and y of the half-transparent pixels of the checkerboard, in row order.
function glass() {
  const positions = [];
  for (let y = 0; y < SIZE; y++) {
    for (let x = y % 2; x < SIZE; x += 2) {
      positions.push(x, y);
    }
  }
  return new Uint32Array(positions);
}

// A 1024x1024 canvas with a checkerboard of opaque black and half-transparent blue. It is
// drawn row by row, so the word input stays small.
function checkerboard(lib) {
  const canvas = lib.Canvas.create(SIZE, SIZE, [...BLACK, ...GLASS]);
  for (let y = 0; y < SIZE; y++) {
    const changes = [];
    for (let x = y % 2; x < SIZE; x += 2) {
      changes.push(x, y, 1);
    }
    canvas.apply(changes);
  }
  return canvas;
}

// Runs `call` on a view of the canvas colors and on a copy, checks that the call detached the
// view and that both give the same result.
async function sameAsCopy(call) {
  const lib = await fresh();
  const canvas = checkerboard(lib);
  const view = { width: SIZE, height: SIZE, data: canvas.rgba() };
  const copy = { width: SIZE, height: SIZE, data: view.data.slice() };

  const fromView = call(lib, view, canvas);
  assert.equal(view.data.length, 0, 'the call grew the memory');
  assert.deepEqual(fromView, call(lib, copy, canvas));
  canvas.free();
}

test('generatePalette reads a view', () => sameAsCopy((lib, image) => lib.generatePalette(image, 8)));

test('semiTransparentPixels reads a view', () => sameAsCopy((lib, image) => lib.semiTransparentPixels(image)));

test('offPalette reads a view', () => sameAsCopy((lib, image) => lib.offPalette(image, BLACK)));

// The findings fill 4 MiB of word input, which grows the memory too.
test('fixSemiTransparentPixels reads a view', () =>
  sameAsCopy((lib, image) => lib.fixSemiTransparentPixels(image, glass())));

test('fixOffPalette reads a view', () => sameAsCopy((lib, image) => lib.fixOffPalette(image, BLACK, glass())));

test('maskFromAlpha reads a view', () => sameAsCopy((lib, image) => lib.maskFromAlpha(image)));

test('template reads a view', () =>
  sameAsCopy((lib, image, canvas) => {
    const template = canvas.template(image, 64, 64);
    const pixels = template.pixels().slice();
    template.free();
    return pixels;
  }));

test('damage reads a view', async () => {
  const lib = await fresh();
  const canvas = checkerboard(lib);
  const other = lib.Canvas.create(SIZE, SIZE, [...BLACK, ...GLASS]);
  const before = other.pixels();

  // Every pixel of the template at index 1 matched in `before` and differs now.
  const damaged = canvas.damage(canvas, 0, 0, before);
  assert.equal(before.length, 0, 'the call grew the memory');
  assert.deepEqual(damaged, canvas.damage(canvas, 0, 0, other.pixels().slice()));
  other.free();
  canvas.free();
});

// Findings that are a view of the memory, here the pixels of a 2x1 canvas: x 0, y 0. The
// 2048x2048 image grows the memory before the findings are read.
for (const [name, call] of [
  ['fixSemiTransparentPixels', (lib, image, findings) => lib.fixSemiTransparentPixels(image, findings)],
  ['fixOffPalette', (lib, image, findings) => lib.fixOffPalette(image, BLACK, findings)],
]) {
  test(`${name} reads findings from a view`, async () => {
    const lib = await fresh();
    const tiny = lib.Canvas.create(2, 1, BLACK);
    const findings = tiny.pixels();
    const image = { width: 2048, height: 2048, data: new Uint8Array(2048 * 2048 * 4).fill(128) };

    const fixed = call(lib, image, findings);
    assert.equal(findings.length, 0, 'the call grew the memory');
    assert.equal(fixed.length, 6);
    assert.deepEqual(fixed, call(lib, image, new Uint8Array([0, 0])));
    tiny.free();
  });
}
