// Tests of @octobit-dev/lib through its JavaScript API. Build first:
//
//   node crates/octobit-wasm/build.mjs
//   node --test 'crates/octobit-wasm/npm/test/*.test.mjs'

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import { runInNewContext } from 'node:vm';
import { gzipSync } from 'node:zlib';

import {
  Canvas,
  NEAR_DUPLICATE_DISTANCE,
  OctoError,
  RULES,
  decodePng,
  fixNearDuplicateColors,
  fixOffPalette,
  fixSemiTransparentPixels,
  fixUnusedColors,
  generatePalette,
  init,
  line,
  mask,
  maskFromAlpha,
  nearDuplicateColors,
  offPalette,
  readPalette,
  semiTransparentPixels,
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

test('fromPixels restores the pixels and palette of a canvas', () => {
  const source = Canvas.decodePng(golden('core/timelapse-frames.png'));
  const { width, height } = source;
  const same = (canvas) => {
    assert.deepEqual([canvas.width, canvas.height], [width, height]);
    assert.deepEqual(canvas.pixels().slice(), source.pixels().slice());
    assert.deepEqual(canvas.palette(), source.palette());
    assert.deepEqual(canvas.encodePng(), source.encodePng());
    canvas.free();
  };
  const bytes = source.pixels().slice();
  // A view of the module's memory, a copy, a buffer, and a palette as a plain array.
  same(Canvas.fromPixels(width, height, source.palette(), source.pixels()));
  same(Canvas.fromPixels(width, height, source.palette(), bytes));
  same(Canvas.fromPixels(width, height, [...source.palette()], bytes.buffer));

  // The canvas has its own copy.
  const copy = Canvas.fromPixels(width, height, source.palette(), bytes);
  bytes.fill(0);
  same(copy);
  source.free();
});

test('fromPixels keeps a view valid while the memory grows', () => {
  const source = Canvas.create(2048, 2048, [...BLACK, ...WHITE]);
  source.apply([0, 0, 1, 2047, 2047, 1]);
  const copies = [];
  for (let i = 0; i < 8; i++) {
    copies.push(Canvas.fromPixels(2048, 2048, source.palette(), source.pixels()));
  }
  for (const copy of copies) {
    assert.deepEqual([copy.get(0, 0), copy.get(1, 0), copy.get(2047, 2047)], [1, 0, 1]);
    copy.free();
  }
  source.free();
});

test('fromPixels checks its input', () => {
  const colors = [...BLACK, ...WHITE];
  const bytes = (...values) => new Uint8Array(values);
  assert.throws(() => Canvas.fromPixels(2, 1, colors, bytes(0, 2)), { code: 'index-out-of-palette' });
  assert.throws(() => Canvas.fromPixels(2, 1, colors, bytes(255, 0)), { code: 'index-out-of-palette' });
  assert.throws(() => Canvas.fromPixels(2, 1, [], bytes(0, 0)), { code: 'invalid-palette' });
  assert.throws(() => Canvas.fromPixels(0, 0, colors, bytes()), { code: 'invalid-argument' });
  assert.throws(() => Canvas.fromPixels(0, 5, colors, bytes()), { code: 'invalid-argument' });
  for (const pixels of [bytes(), bytes(0), bytes(0, 0, 0)]) {
    assert.throws(() => Canvas.fromPixels(2, 1, colors, pixels), RangeError);
  }
  for (const size of [-1, 1.5, NaN, 2 ** 32]) {
    assert.throws(() => Canvas.fromPixels(size, 1, colors, bytes(0)), RangeError, String(size));
    assert.throws(() => Canvas.fromPixels(1, size, colors, bytes(0)), RangeError, String(size));
  }
  assert.throws(() => Canvas.fromPixels(1, 1, [0, 0, 0], bytes(0)), RangeError);
  for (const pixels of [[0, 0], 'ab', null, undefined, new Uint16Array(2)]) {
    assert.throws(() => Canvas.fromPixels(2, 1, colors, pixels), TypeError);
  }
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

test('encodePng refuses more than 64 Mi pixels', () => {
  const canvas = Canvas.create(8193, 8192, BLACK);
  assert.throws(() => canvas.encodePng(), { code: 'invalid-argument' });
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
  assert.throws(() => maskFromAlpha({ width: 2, height: 1, data: new Uint8Array(4) }), RangeError);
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
  const offCanvas = line(-2, 1, 1, -1);
  assert.ok(offCanvas instanceof Int32Array);
  assert.deepEqual([...offCanvas], [-2, 1, -1, 0, 0, 0, 1, -1]);
  assert.throws(() => line(-0x80000000, 0, 0x7fffffff, 0), { code: 'out-of-memory' });
  for (const bad of [0x80000000, -0x80000001, 1.5, NaN]) {
    assert.throws(() => line(0, 0, bad, 0), RangeError);
  }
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

test('generated palettes match the golden images', () => {
  const photo = decodePng(golden('pixel/sweep.png'));
  for (const colors of [8, 16]) {
    const expected = Canvas.decodePng(golden(`pixel/sweep-palette-${colors}.png`));

    const palette = generatePalette(photo, colors);

    assert.deepEqual(palette, expected.palette());
    const holder = Canvas.create(1, 1, palette);
    const template = holder.template(photo);
    assertGolden(template, `pixel/sweep-palette-${colors}.png`);
    template.free();
    holder.free();
    expected.free();
  }
});

test('generatePalette checks the image and the color count', () => {
  const data = new Uint8Array([...RED, ...RED, ...WHITE, 9, 9, 9, 0]);
  const image = { width: 2, height: 2, data };

  assert.deepEqual(generatePalette(image, 8), new Uint8Array([0, 0, 0, 0, ...RED, ...WHITE]));
  assert.equal(generatePalette(image, 1).length, 4);
  assert.throws(() => generatePalette(image, 0), { code: 'invalid-argument' });
  assert.throws(() => generatePalette(image, 257), { code: 'invalid-argument' });
  assert.throws(() => generatePalette({ width: 3, height: 2, data }, 4), RangeError);
  assert.throws(() => generatePalette({ width: 0, height: 0, data: new Uint8Array() }, 4), {
    code: 'invalid-argument',
  });
});

for (const side of ['outside', 'inside']) {
  for (const connectivity of ['four', 'eight']) {
    test(`outline ${side} with ${connectivity} neighbours matches the golden image`, () => {
      const neighbours = connectivity === 'four' ? 4 : 8;
      const name = `pixel/sprite-outline-${side}-${neighbours}.png`;
      const expected = Canvas.decodePng(golden(name));
      const sprite = Canvas.decodePng(golden('pixel/sprite.png'));
      // The sprite palette plus the outline color at index 4.
      sprite.setPalette(expected.palette());

      const outlined = sprite.outline(4, 0, side, connectivity);

      assertGolden(outlined, name);
      outlined.free();
      sprite.free();
      expected.free();
    });
  }
}

test('outline checks its indices and options', () => {
  const canvas = Canvas.create(3, 3, [...BLACK, ...WHITE, ...RED]);
  canvas.apply([1, 1, 1]);

  const outlined = canvas.outline(2, 0);
  assert.deepEqual([...outlined.pixels()], [0, 2, 0, 2, 1, 2, 0, 2, 0]);
  assert.deepEqual(outlined.palette(), canvas.palette());
  outlined.free();
  assert.throws(() => canvas.outline(3, 0), { code: 'index-out-of-palette' });
  assert.throws(() => canvas.outline(2, 3), { code: 'index-out-of-palette' });
  assert.throws(() => canvas.outline(2, 0, 'around'), RangeError);
  assert.throws(() => canvas.outline(2, 0, 'outside', 'six'), RangeError);
  canvas.free();
  assert.throws(() => canvas.outline(2, 0), { code: 'invalid-handle' });
});

test('setPalette remaps all or nothing', () => {
  const canvas = Canvas.create(3, 1, [...BLACK, ...WHITE, ...RED]);
  canvas.apply([1, 0, 1, 2, 0, 2]);

  assert.throws(() => canvas.setPalette([...BLACK, ...RED]), { code: 'index-out-of-palette' });
  assert.throws(() => canvas.setPalette([...BLACK, ...RED], [0, 1, 2]), { code: 'index-out-of-palette' });
  assert.throws(() => canvas.setPalette([...BLACK, ...RED], [0, 0]), { code: 'invalid-argument' });
  assert.throws(() => canvas.setPalette([]), { code: 'invalid-palette' });
  assert.throws(() => canvas.setPalette([0, 0, 0]), RangeError);
  assert.deepEqual([...canvas.pixels()], [0, 1, 2]);
  assert.equal(canvas.palette().length, 12);

  canvas.setPalette([...BLACK, ...RED], [0, 0, 1]);
  assert.deepEqual([...canvas.pixels()], [0, 0, 1]);
  assert.deepEqual([...canvas.rgba()], [...BLACK, ...BLACK, ...RED]);
  // The table only has to cover the indices in use.
  canvas.setPalette([...RED, ...BLACK], new Uint8Array([1, 0]));
  assert.deepEqual([...canvas.pixels()], [1, 1, 0]);
  canvas.free();
});

test('setPalette rejects remap values that are not indices', () => {
  const canvas = Canvas.create(3, 1, [...BLACK, ...WHITE, ...RED]);
  canvas.apply([1, 0, 1, 2, 0, 2]);
  const two = [...BLACK, ...RED];

  // Each of these would wrap to a valid index in a byte array.
  for (const bad of [256, 257, 2 ** 32 - 1]) {
    assert.throws(() => canvas.setPalette(two, [0, 0, bad]), { code: 'index-out-of-palette' }, String(bad));
    assert.throws(() => canvas.setPalette(two, [bad, 0, 1]), { code: 'index-out-of-palette' }, String(bad));
  }
  for (const bad of [-1, -255, 0.9, NaN, '1', null, 2 ** 32]) {
    assert.throws(() => canvas.setPalette(two, [0, 0, bad]), RangeError, String(bad));
    assert.throws(() => canvas.setPalette(two, [bad, 0, 1]), RangeError, String(bad));
  }
  assert.throws(() => canvas.setPalette(two, new Int16Array([0, 0, 256])), { code: 'index-out-of-palette' });
  assert.throws(() => canvas.setPalette(two, new Int16Array([0, 0, -1])), RangeError);
  assert.deepEqual([...canvas.pixels()], [0, 1, 2]);
  assert.deepEqual(canvas.palette(), new Uint8Array([...BLACK, ...WHITE, ...RED]));
  canvas.free();
});

test('numbers that would wrap in the module throw RangeError', () => {
  const canvas = Canvas.create(3, 3, [...BLACK, ...WHITE, ...RED]);
  canvas.apply([1, 1, 1]);
  const image = { width: 2, height: 1, data: new Uint8Array([...RED, 9, 9, 9, 100]) };
  const palette = [...BLACK, ...WHITE, ...RED];
  const wrapping = [NaN, 1.9, -1, 2 ** 32, 2 ** 32 + 1, Infinity, '1', null];

  for (const bad of wrapping) {
    const name = String(bad);
    assert.throws(() => canvas.outline(bad, 0), RangeError, name);
    assert.throws(() => canvas.outline(2, bad), RangeError, name);
    assert.throws(() => canvas.get(bad, 0), RangeError, name);
    assert.throws(() => canvas.apply([0, 0, bad]), RangeError, name);
    assert.throws(() => canvas.apply([bad, 0, 1]), RangeError, name);
    assert.throws(() => canvas.rgba({ x: 0, y: bad, width: 1, height: 1 }), RangeError, name);
    assert.throws(() => canvas.progress(canvas, bad, 0), RangeError, name);
    assert.throws(() => canvas.damage(canvas, 0, 0, canvas.pixels().slice(), bad), RangeError, name);
    assert.throws(() => canvas.template(image, bad, 1), RangeError, name);
    assert.throws(() => canvas.fixOrphanPixels([bad, 1]), RangeError, name);
    assert.throws(() => Canvas.create(bad, 2, BLACK), RangeError, name);
    assert.throws(() => generatePalette(image, bad), RangeError, name);
    assert.throws(() => generatePalette({ ...image, width: bad }, 4), RangeError, name);
    assert.throws(() => maskFromAlpha({ ...image, height: bad }), RangeError, name);
    assert.throws(() => mask(bad, 2, 'full'), RangeError, name);
    assert.throws(() => fixUnusedColors(palette, [bad]), RangeError, name);
    assert.throws(() => fixNearDuplicateColors(palette, [0, bad]), RangeError, name);
    assert.throws(() => fixSemiTransparentPixels(image, [bad, 0]), RangeError, name);
    assert.throws(() => fixOffPalette(image, palette, [0, bad]), RangeError, name);
  }
  // Color bytes must fit a byte.
  for (const bad of [256, -1, 0.5, NaN]) {
    assert.throws(() => Canvas.create(1, 1, [bad, 0, 0, 255]), RangeError, String(bad));
    assert.throws(() => offPalette(image, [0, 0, 0, bad]), RangeError, String(bad));
  }
  // Typed arrays of unsigned integers need no check, others do.
  assert.deepEqual(canvas.apply(new Uint32Array([0, 0, 2])), { x: 0, y: 0, width: 1, height: 1 });
  assert.throws(() => canvas.apply(new Float64Array([0, 0, 0.5])), RangeError);
  assert.throws(() => canvas.apply(new Int32Array([0, -1, 0])), RangeError);
  assert.deepEqual([...canvas.pixels()], [2, 0, 0, 0, 1, 0, 0, 0, 0]);
  canvas.free();
});

// The palette of crates/octobit-lint/tests/golden.rs for the outline sprite, and the colors it
// uses that are not in the palette.
const LINT_PALETTE = [0, 0, 0, 0, ...NAVY, 41, 173, 255, 255, ...CREAM, ...GREEN, 42, 173, 255, 255];
const LINT_EXTRAS = [...NAVY.slice(0, 3), 200, 126, 37, 83, 255, 41, 173, 255, 60];

test('lint rules and fixes reproduce the golden images', () => {
  // As crates/octobit-lint/tests/golden.rs fixes it: palette first, then the indexed rules,
  // then the RGBA rules.
  const input = decodePng(golden('lint/outline.png'));
  const extended = [...LINT_PALETTE, ...LINT_EXTRAS];
  const canvas = Canvas.create(input.width, input.height, extended);
  const changes = [];
  for (let i = 0; i < input.width * input.height; i++) {
    const pixel = input.data.subarray(i * 4, i * 4 + 4);
    let index = 0;
    while (extended.slice(index * 4, index * 4 + 4).some((v, c) => v !== pixel[c])) index++;
    changes.push(i % input.width, Math.floor(i / input.width), index);
  }
  canvas.apply(changes);

  assert.deepEqual([...canvas.orphanPixels()], [12, 9, 0, 15]);
  assert.deepEqual([...canvas.doublePixels()], [4, 2, 15, 13]);
  assert.deepEqual([...offPalette(input, LINT_PALETTE)], [10, 11, 11, 11, 9, 14, 10, 14, 0, 15]);
  assert.deepEqual([...semiTransparentPixels(input)], [9, 14, 10, 14, 0, 15]);
  // Index 4 of the palette is unused; the extras after it are used.
  assert.deepEqual([...canvas.unusedColors()], [4]);
  const near = nearDuplicateColors(LINT_PALETTE);
  assert.deepEqual([...near], [2, 5]);

  const merge = fixNearDuplicateColors(LINT_PALETTE, near);
  assert.equal(merge.remap.length, 256);
  assert.deepEqual([...merge.remap.slice(0, 9)], [0, 1, 2, 3, 4, 2, 5, 6, 7]);
  canvas.setPalette([...merge.palette, ...LINT_EXTRAS], merge.remap);
  const removal = fixUnusedColors(merge.palette, canvas.unusedColors());
  canvas.setPalette([...removal.palette, ...LINT_EXTRAS], removal.remap);
  const palette = removal.palette;
  assert.deepEqual(palette, new Uint8Array([0, 0, 0, 0, ...NAVY, 41, 173, 255, 255, ...CREAM]));

  canvas.apply(canvas.fixOrphanPixels(canvas.orphanPixels()));
  canvas.apply(canvas.fixDoublePixels(canvas.doublePixels()));

  const output = { width: canvas.width, height: canvas.height, data: canvas.rgba().slice() };
  const setRgba = (rows) => {
    for (let i = 0; i < rows.length; i += 6) {
      output.data.set(rows.subarray(i + 2, i + 6), (rows[i + 1] * output.width + rows[i]) * 4);
    }
  };
  setRgba(fixSemiTransparentPixels(output, semiTransparentPixels(output)));
  setRgba(fixOffPalette(output, palette, offPalette(output, palette)));
  assert.deepEqual(output.data, decodePng(golden('lint/outline-fixed.png')).data);

  assert.equal(canvas.orphanPixels().length, 0);
  assert.equal(canvas.doublePixels().length, 0);
  assert.equal(offPalette(output, palette).length, 0);
  assert.equal(semiTransparentPixels(output).length, 0);
  assert.equal(nearDuplicateColors(palette).length, 0);
  canvas.free();
});

test('lint fixes check their findings', () => {
  const canvas = Canvas.create(4, 3, [...BLACK, ...WHITE, ...RED]);
  canvas.apply([1, 1, 1, 3, 2, 1]);
  const image = { width: 2, height: 1, data: new Uint8Array([...RED, 9, 9, 9, 100]) };

  // Findings that the rule does not report are skipped.
  assert.deepEqual([...canvas.fixOrphanPixels([0, 0, 3, 2])], [3, 2, 0]);
  assert.deepEqual([...canvas.fixDoublePixels([3, 2])], []);
  assert.deepEqual([...fixSemiTransparentPixels(image, [0, 0, 1, 0])], [1, 0, 9, 9, 9, 0]);
  assert.deepEqual([...fixOffPalette(image, [...RED, 9, 9, 9, 100], [0, 0, 1, 0])], []);

  assert.throws(() => canvas.fixOrphanPixels([4, 0]), { code: 'out-of-bounds' });
  assert.throws(() => canvas.fixDoublePixels([0, -1]), RangeError);
  assert.throws(() => canvas.fixOrphanPixels([1]), RangeError);
  assert.throws(() => fixSemiTransparentPixels(image, [2, 0]), { code: 'out-of-bounds' });
  assert.throws(() => fixOffPalette(image, BLACK, [0, 1]), { code: 'out-of-bounds' });
  assert.throws(() => fixOffPalette(image, [], [0, 0]), { code: 'invalid-palette' });
  assert.throws(() => offPalette(image, [0, 0]), RangeError);
  assert.throws(() => semiTransparentPixels({ width: 3, height: 1, data: image.data }), RangeError);
  assert.throws(() => offPalette({ width: 0, height: 0, data: new Uint8Array() }, BLACK), {
    code: 'invalid-argument',
  });

  const palette = [...BLACK, ...WHITE, ...RED];
  assert.throws(() => fixUnusedColors(palette, [3]), { code: 'index-out-of-palette' });
  assert.throws(() => fixNearDuplicateColors(palette, [0, 3]), { code: 'index-out-of-palette' });
  assert.throws(() => fixNearDuplicateColors(palette, [0]), RangeError);
  // A pair merges into its lower index in either order.
  assert.deepEqual(fixNearDuplicateColors(palette, [2, 0]), fixNearDuplicateColors(palette, [0, 2]));
  // Removing every color keeps color 0.
  assert.deepEqual(fixUnusedColors(palette, [0, 1, 2]).palette, new Uint8Array(BLACK));
  canvas.free();
});

test('near duplicates take a threshold', () => {
  const palette = [...BLACK, ...RED, 254, 0, 77, 255, 0, 0, 0, 0, 9, 9, 9, 0];

  assert.equal(NEAR_DUPLICATE_DISTANCE, 0.02);
  assert.deepEqual([...nearDuplicateColors(palette)], [1, 2, 3, 4]);
  assert.deepEqual(nearDuplicateColors(palette), nearDuplicateColors(palette, NEAR_DUPLICATE_DISTANCE));
  assert.deepEqual([...nearDuplicateColors(palette, 0)], []);
  assert.deepEqual([...nearDuplicateColors(palette, Infinity)], [0, 1, 0, 2, 1, 2, 3, 4]);
  // Exact duplicates stay pairs for thresholds too small for a 32-bit float.
  for (const tiny of [1e-50, 7e-46, Number.MIN_VALUE]) {
    assert.deepEqual([...nearDuplicateColors([...BLACK, ...BLACK, ...RED], tiny)], [0, 1]);
  }
  assert.throws(() => nearDuplicateColors(palette, NaN), { code: 'invalid-argument' });
  assert.throws(() => nearDuplicateColors(palette, -0.1), { code: 'invalid-argument' });
  assert.throws(() => nearDuplicateColors([]), { code: 'invalid-palette' });
});

test('rule ids are stable', () => {
  assert.deepEqual(Object.values(RULES), [
    'orphan-pixel',
    'off-palette',
    'double-pixel',
    'unused-color',
    'near-duplicate-color',
    'semi-transparent-pixel',
  ]);
  assert.ok(Object.isFrozen(RULES));
});

test('package version matches the crates', () => {
  const cargo = readFileSync(new URL('Cargo.toml', root), 'utf8');
  const version = cargo.match(/\[workspace\.package\][^[]*?version = "([^"]+)"/)[1];
  const pkg = JSON.parse(readFileSync(new URL('package.json', npm), 'utf8'));

  assert.equal(pkg.version, version);
});

test('images with too much data or values above 255 throw', () => {
  const canvas = Canvas.create(1, 1, [...BLACK, ...WHITE]);
  for (const call of [
    (image) => canvas.template(image),
    (image) => maskFromAlpha(image),
    (image) => generatePalette(image, 2),
    (image) => offPalette(image, BLACK),
    (image) => semiTransparentPixels(image),
  ]) {
    assert.throws(() => call({ width: 1, height: 1, data: new Uint8Array(8) }), RangeError);
    for (const data of [[0, 0, 0, 256], [0, -1, 0, 255], [0, 0, 0.5, 255], new Float32Array([NaN, 0, 0, 255])]) {
      assert.throws(() => call({ width: 1, height: 1, data }), RangeError);
    }
    call({ width: 1, height: 1, data: [0, 0, 0, 255] });
    call({ width: 1, height: 1, data: new Float32Array([0, 0, 0, 255]) });
  }
  assert.throws(() => canvas.damage(canvas, 0, 0, [257]), RangeError);
  assert.deepEqual([...canvas.damage(canvas, 0, 0, [0])], []);
  canvas.free();
});

test('PNG decoding takes a Uint8Array or an ArrayBuffer', () => {
  const file = golden('core/timelapse-frames.png');
  const foreign = runInNewContext('Uint8Array').from(file);
  assert.ok(!(foreign instanceof Uint8Array));
  assert.deepEqual(decodePng(foreign), decodePng(file));
  const buffer = file.buffer.slice(file.byteOffset, file.byteOffset + file.length);
  assert.deepEqual(decodePng(buffer), decodePng(file));
  const [a, b] = [Canvas.decodePng(buffer), Canvas.decodePng(new Uint8Array(buffer))];
  assert.deepEqual(a.encodePng(), b.encodePng());
  a.free();
  b.free();
  for (const value of [undefined, null, 'png', [137, 80], new Uint16Array(4), {}]) {
    assert.throws(() => decodePng(value), TypeError);
    assert.throws(() => Canvas.decodePng(value), TypeError);
  }
});

test('the code blocks of the README run in order', async () => {
  const readme = readFileSync(new URL('README.md', npm), 'utf8');
  const [canvasPart] = readme.split('## Documents and .octo');
  const blocks = [...canvasPart.matchAll(/```js\n([^]*?)```/g)].map((match) => match[1]);
  assert.equal(blocks.length, 5);
  // The fourth one goes on after a crash; the last one loads the module in Node, as `before` did.
  const code = blocks.slice(0, 3).join('\n').replace(/^import (\{.*\}) from ('.*');$/gm, 'const $1 = await import($2);');
  const photo = { width: 128, height: 128, data: new Uint8ClampedArray(128 * 128 * 4) };
  for (let i = 0; i < photo.data.length; i++) photo.data[i] = (i * 37) % 251;
  let drawn = 0;
  const names = {
    ctx: { putImageData: () => (drawn += 1) },
    ImageData: class {
      constructor(data, width) {
        assert.equal(data.length % (width * 4), 0);
      }
    },
    photoImageData: photo,
    file: { text: async () => 'ff0000\n00ff00\n' },
  };
  const AsyncFunction = (async () => {}).constructor;
  await new AsyncFunction(...Object.keys(names), code)(...Object.values(names));
  assert.equal(drawn, 1);

  const saved = Canvas.create(3, 2, [0, 0, 0, 255]);
  const crash = {
    canvas: { apply: () => { throw new WebAssembly.RuntimeError('unreachable'); } },
    changes: [],
    lastSavedPng: saved.encodePng(),
    Canvas,
    init,
  };
  const after = new AsyncFunction(...Object.keys(crash), `${blocks[3]}\nreturn canvas;`);
  assert.deepEqual((await after(...Object.values(crash))).pixels(), saved.pixels());
});

test('package stays under 136 KB gzipped', () => {
  const size = ['octobit.wasm', 'index.js', 'internal.js'].reduce(
    (sum, name) => sum + gzipSync(readFileSync(new URL(name, npm)), { level: 9 }).length,
    0,
  );
  assert.ok(size < 136 * 1024, `${size} bytes`);
});
