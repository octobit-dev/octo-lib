// Tests of @octobit-dev/lib through its JavaScript API. Build first:
//
//   node crates/octobit-wasm/build.mjs
//   node --test 'crates/octobit-wasm/npm/test/*.test.mjs'

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import { gzipSync } from 'node:zlib';

import { Canvas, OctoError, decodePng, init } from '../index.js';

const npm = new URL('../', import.meta.url);
const root = new URL('../../../../', import.meta.url);
const golden = (name) => readFileSync(new URL(`tests/golden/${name}`, root));

const BLACK = [0, 0, 0, 255];
const WHITE = [255, 255, 255, 255];
const RED = [255, 0, 77, 255];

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

test('package version matches the crates', () => {
  const cargo = readFileSync(new URL('Cargo.toml', root), 'utf8');
  const version = cargo.match(/\[workspace\.package\][^[]*?version = "([^"]+)"/)[1];
  const pkg = JSON.parse(readFileSync(new URL('package.json', npm), 'utf8'));

  assert.equal(pkg.version, version);
});

test('package stays under 110 KB gzipped', () => {
  const size = ['octobit.wasm', 'index.js'].reduce(
    (sum, name) => sum + gzipSync(readFileSync(new URL(name, npm)), { level: 9 }).length,
    0,
  );
  assert.ok(size < 110 * 1024, `${size} bytes`);
});
