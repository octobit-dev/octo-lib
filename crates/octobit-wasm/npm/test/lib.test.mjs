// Tests of @octobit-dev/lib through its JavaScript API. Build first:
//
//   node crates/octobit-wasm/build.mjs
//   node --test 'crates/octobit-wasm/npm/test/*.test.mjs'

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import { gzipSync } from 'node:zlib';

import {
  Canvas,
  OctoError,
  decodePng,
  init,
  line,
  mask,
  maskFromAlpha,
  readPalette,
  writeGpl,
  writeHex,
  writePal,
} from '../index.js';

const npm = new URL('../', import.meta.url);
const root = new URL('../../../../', import.meta.url);
const golden = (name) => readFileSync(new URL(`tests/golden/${name}`, root));

const BLACK = [0, 0, 0, 255];
const WHITE = [255, 255, 255, 255];
const RED = [255, 0, 77, 255];

// The palette of the core golden images.
const NAVY = [29, 43, 83, 255];
const CREAM = [255, 241, 232, 255];
const GREEN = [0, 228, 54, 255];

// Asserts that a canvas has the indices and palette of a golden PNG, decoded by this package.
function assertGolden(canvas, name) {
  const expected = Canvas.decodePng(golden(name));
  assert.equal(canvas.width, expected.width);
  assert.equal(canvas.height, expected.height);
  assert.deepEqual(canvas.pixels().slice(), expected.pixels().slice());
  assert.deepEqual(canvas.palette(), expected.palette());
  expected.free();
}

// Sets every pixel of a rectangle to one index.
function fill(canvas, x, y, width, height, index) {
  const changes = [];
  for (let row = y; row < y + height; row++) {
    for (let col = x; col < x + width; col++) {
      changes.push(col, row, index);
    }
  }
  canvas.apply(changes);
}

before(async () => {
  await init(readFileSync(new URL('octobit.wasm', npm)));
});

test('apply sets pixels and returns the rectangle around them', () => {
  const canvas = Canvas.create(8, 6, [...BLACK, ...WHITE, ...RED]);

  assert.deepEqual(canvas.apply([2, 1, 1, 5, 3, 2, 4, 4, 1]), { x: 2, y: 1, width: 4, height: 4 });
  assert.equal(canvas.get(5, 3), 2);
  assert.equal(canvas.apply([]), null);
  assert.equal(canvas.pixels()[1 * 8 + 2], 1);
  canvas.free();
});

test('an invalid batch throws and changes nothing', () => {
  const canvas = Canvas.create(4, 4, [...BLACK, ...WHITE]);

  assert.throws(() => canvas.apply([0, 0, 1, 4, 0, 1]), { name: 'OctoError', code: 'out-of-bounds' });
  assert.throws(() => canvas.apply([0, 0, 1, 1, 1, 2]), { code: 'index-out-of-palette' });
  assert.throws(() => canvas.apply([0, 0]), RangeError);
  assert.equal(canvas.get(0, 0), 0);
  canvas.free();
});

test('rgba returns the colors of a rectangle', () => {
  const canvas = Canvas.create(3, 2, [...BLACK, ...WHITE]);
  canvas.apply([1, 0, 1, 2, 1, 1]);

  assert.deepEqual([...canvas.rgba({ x: 1, y: 0, width: 2, height: 2 })], [...WHITE, ...BLACK, ...BLACK, ...WHITE]);
  assert.equal(canvas.rgba().length, 3 * 2 * 4);
  assert.throws(() => canvas.rgba({ x: 2, y: 0, width: 2, height: 1 }), { code: 'out-of-bounds' });
  canvas.free();
});

test('freed canvases throw invalid-handle', () => {
  const canvas = Canvas.create(2, 2, BLACK);
  canvas.free();
  canvas.free();

  assert.throws(() => canvas.get(0, 0), (error) => error instanceof OctoError && error.code === 'invalid-handle');
  assert.throws(() => canvas.pixels(), { code: 'invalid-handle' });
});

test('bad palettes and sizes throw', () => {
  assert.throws(() => Canvas.create(2, 2, []), { code: 'invalid-palette' });
  assert.throws(() => Canvas.create(0, 2, BLACK), { code: 'invalid-argument' });
  assert.throws(() => Canvas.create(2, 2, [0, 0, 0]), RangeError);
  assert.throws(() => Canvas.decodePng(new Uint8Array([1, 2, 3])), { code: 'invalid-png' });
});

test('views stay correct after the memory grows', () => {
  const canvas = Canvas.create(4, 4, [...BLACK, ...WHITE]);
  canvas.apply([3, 3, 1]);
  const pages = (buffer) => buffer.byteLength / 65536;
  const before = canvas.rgba();

  // 64 MiB of input forces the memory to grow, which detaches older views.
  const big = Canvas.create(8192, 8192, BLACK);
  assert.equal(before.length, 0, 'the old view is detached');
  assert.deepEqual([...canvas.rgba({ x: 3, y: 3, width: 1, height: 1 })], WHITE);
  assert.ok(pages(canvas.pixels().buffer) > 1024);
  big.free();
  canvas.free();
});

test('PNG round trip keeps indices and palette', () => {
  const canvas = Canvas.decodePng(golden('core/timelapse-frames.png'));
  const copy = Canvas.decodePng(canvas.encodePng());

  assert.equal(copy.width, 96);
  assert.deepEqual(copy.pixels().slice(), canvas.pixels().slice());
  assert.deepEqual(copy.palette(), canvas.palette());
  canvas.free();
  copy.free();
});

for (const dither of ['none', 'bayer', 'floyd-steinberg']) {
  test(`template matches the golden image with dither ${dither}`, () => {
    const photo = decodePng(golden('pixel/sweep.png'));
    const expected = Canvas.decodePng(golden(`pixel/sweep-48x32-${dither}.png`));

    const template = expected.template(photo, 48, 32, dither);

    assert.deepEqual(template.pixels().slice(), expected.pixels().slice());
    assert.deepEqual(template.palette(), expected.palette());
    template.free();
    expected.free();
  });
}

test('template rejects unknown dithering and upscaling', () => {
  const canvas = Canvas.create(1, 1, BLACK);
  const image = { width: 2, height: 2, data: new Uint8Array(16) };

  assert.throws(() => canvas.template(image, 1, 1, 'sierra'), RangeError);
  assert.throws(() => canvas.template(image, 4, 4), { code: 'invalid-argument' });
  canvas.free();
});

test('masks match the golden image', () => {
  // As crates/octobit-core/tests/golden.rs draws it: square, circle and triangle masks of a
  // 32x32 and a 48x27 canvas, side by side with a 1-pixel separator.
  const sizes = [[32, 32], [48, 27]];
  const width = sizes.reduce((sum, [w]) => sum + (w + 1) * 3, 0) - 1;
  const strip = Canvas.create(width, 32, [...NAVY, ...CREAM, ...RED]);
  fill(strip, 0, 0, width, 32, 2);
  let left = 0;
  for (const [w, h] of sizes) {
    for (const shape of ['square', 'circle', 'triangle']) {
      const bytes = mask(w, h, shape);
      assert.equal(bytes.length, w * h);
      const changes = [];
      bytes.forEach((usable, i) => changes.push(left + (i % w), Math.floor(i / w), usable));
      strip.apply(changes);
      left += w + 1;
    }
  }
  assertGolden(strip, 'core/masks.png');
  strip.free();
});

test('mask covers full canvases and alpha, and rejects bad shapes', () => {
  assert.deepEqual([...mask(3, 2, 'full')], [1, 1, 1, 1, 1, 1]);
  const data = new Uint8Array([...BLACK.slice(0, 3), 127, ...WHITE.slice(0, 3), 128, ...RED]);
  assert.deepEqual([...maskFromAlpha({ width: 3, height: 1, data })], [0, 1, 1]);
  assert.throws(() => mask(3, 2, 'hexagon'), RangeError);
  assert.throws(() => mask(3, 2, 'toString'), RangeError);
  assert.throws(() => mask(0, 2, 'full'), { code: 'invalid-argument' });
  assert.throws(() => maskFromAlpha({ width: 2, height: 1, data: new Uint8Array(4) }), {
    code: 'invalid-argument',
  });
});

test('template progress matches the golden image', () => {
  // As crates/octobit-core/tests/golden.rs draws it.
  const CLEAR = 4;
  const HIGHLIGHT = 5;
  const palette = [...NAVY, ...CREAM, ...RED, ...GREEN, 0, 0, 0, 0, 255, 236, 39, 255];
  const image = Canvas.create(16, 12, palette);
  fill(image, 0, 0, 16, 12, 1);
  fill(image, 1, 1, 14, 10, 2);
  fill(image, 4, 4, 8, 4, 3);
  image.apply([0, 0, CLEAR, 15, 0, CLEAR, 0, 11, CLEAR, 15, 11, CLEAR]);

  const canvas = Canvas.create(32, 24, palette);
  fill(canvas, 10, 8, 16, 6, 1);
  fill(canvas, 11, 9, 14, 5, 2);
  fill(canvas, 14, 12, 8, 2, 3);
  fill(canvas, 2, 2, 4, 3, 3);
  canvas.apply([12, 10, 0]);

  const progress = canvas.progress(image, 10, 8, CLEAR);
  assert.equal(progress.total, 16 * 12 - 4);
  assert.equal(progress.matched + progress.remaining.length / 3, progress.total);
  assert.ok(progress.remaining instanceof Uint32Array);

  const highlight = progress.remaining.slice();
  for (let i = 2; i < highlight.length; i += 3) highlight[i] = HIGHLIGHT;
  canvas.apply(highlight);
  assertGolden(canvas, 'core/template-progress.png');

  // Applying the remaining changes completes the template.
  canvas.apply(progress.remaining);
  const done = canvas.progress(image, 10, 8, CLEAR);
  assert.deepEqual([done.matched, done.total, done.remaining.length], [188, 188, 0]);
  image.free();
  canvas.free();
});

test('damage lists template pixels that a change broke', () => {
  const canvas = Canvas.create(4, 1, [...BLACK, ...WHITE]);
  const template = Canvas.create(2, 1, [...BLACK, ...WHITE]);
  template.apply([0, 0, 1, 1, 0, 1]);
  canvas.apply([1, 0, 1, 2, 0, 1]);
  const before = canvas.pixels().slice();
  canvas.apply([2, 0, 0, 3, 0, 1]);

  assert.deepEqual([...canvas.damage(template, 1, 0, before)], [2, 0, 1]);
  assert.deepEqual([...canvas.damage(template, 1, 0, canvas.pixels().slice())], []);
  assert.throws(() => canvas.damage(template, 1, 0, before.subarray(1)), { code: 'invalid-argument' });
  assert.throws(() => canvas.progress(template, 0, 0, 300), { code: 'invalid-argument' });
  assert.throws(() => canvas.progress({}, 0, 0), TypeError);
  template.free();
  assert.throws(() => canvas.progress(template, 0, 0), { code: 'invalid-handle' });
  canvas.free();
});

test('lines match the golden image', () => {
  // As crates/octobit-core/tests/golden.rs draws it: lines from the center of a 33x33 canvas
  // to every 4th pixel on its border, in three colors.
  const last = 32;
  const border = [];
  for (let x = 0; x < last; x++) border.push([x, 0]);
  for (let y = 0; y < last; y++) border.push([last, y]);
  for (let x = 0; x < last; x++) border.push([last - x, last]);
  for (let y = 0; y < last; y++) border.push([0, last - y]);

  const canvas = Canvas.create(33, 33, [...NAVY, ...CREAM, ...RED, ...GREEN]);
  for (let n = 0; n * 4 < border.length; n++) {
    const [x, y] = border[n * 4];
    const pixels = line(16, 16, x, y);
    const batch = [];
    for (let i = 0; i < pixels.length; i += 2) batch.push(pixels[i], pixels[i + 1], 1 + (n % 3));
    canvas.apply(batch);
  }
  assertGolden(canvas, 'core/lines.png');
  canvas.free();
});

test('line returns x, y pairs in drawing order', () => {
  assert.deepEqual([...line(4, 2, 0, 0)], [4, 2, 3, 1, 2, 1, 1, 0, 0, 0]);
  assert.deepEqual([...line(7, 7, 7, 7)], [7, 7]);
  assert.throws(() => line(0, 0, 0xffffffff, 0), { code: 'out-of-memory' });
});

test('palette files round trip in every format', () => {
  const colors = new Uint8Array([...NAVY, ...CREAM, ...RED]);

  assert.equal(writeHex(colors), '1d2b53\nfff1e8\nff004d\n');
  assert.equal(writePal(colors), 'JASC-PAL\r\n0100\r\n3\r\n29 43 83\r\n255 241 232\r\n255 0 77\r\n');
  const gpl = writeGpl(colors, 'Pico Zwölf');
  assert.ok(gpl.startsWith('GIMP Palette\nName: Pico Zwölf\n'), gpl);
  for (const text of [writeHex(colors), writeGpl(colors, 'p'), writePal(colors), gpl]) {
    assert.deepEqual(readPalette(text), colors);
  }

  const clear = [0, 0, 0, 0, ...WHITE];
  assert.equal(writeHex(clear), '00000000\nffffff\n');
  assert.deepEqual(readPalette(writeGpl(clear, 'a')), new Uint8Array(clear));

  const canvas = Canvas.create(1, 1, readPalette('#000000\n#ffffff\n'));
  assert.deepEqual(canvas.palette(), new Uint8Array([...BLACK, ...WHITE]));
  canvas.free();
});

test('palette file errors carry the line', () => {
  assert.throws(() => readPalette('000000\nnot a color\n'), {
    name: 'OctoError',
    code: 'invalid-palette-file',
    message: /^HEX line 2 is not valid/,
  });
  assert.throws(() => readPalette(''), { code: 'invalid-palette-file' });
  assert.throws(() => writePal([0, 0, 0, 128]), {
    code: 'invalid-palette-file',
    message: /^palette color 0 is not opaque/,
  });
  assert.throws(() => writeHex([]), { code: 'invalid-palette' });
  assert.throws(() => writeHex([0, 0, 0]), RangeError);
});

test('package version matches the crates', () => {
  const cargo = readFileSync(new URL('Cargo.toml', root), 'utf8');
  const version = cargo.match(/\[workspace\.package\][^[]*?version = "([^"]+)"/)[1];
  const pkg = JSON.parse(readFileSync(new URL('package.json', npm), 'utf8'));

  assert.equal(pkg.version, version);
});

test('package stays under 128 KB gzipped', () => {
  const size = ['octobit.wasm', 'index.js'].reduce(
    (sum, name) => sum + gzipSync(readFileSync(new URL(name, npm)), { level: 9 }).length,
    0,
  );
  assert.ok(size < 128 * 1024, `${size} bytes`);
});
