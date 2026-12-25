// Tests of @octobit-dev/lib/document through its JavaScript API, with the cases and values of
// the Python tests in crates/octobit-py/tests/test_document.py. Build first:
//
//   node crates/octobit-wasm/build.mjs
//   node --test 'crates/octobit-wasm/npm/test/*.test.mjs'

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import { gzipSync } from 'node:zlib';

import { Document, OctoError, OctoInfo, init, readOcto, writeOcto } from '../document.js';
import { OctoError as MainOctoError, decodePng, init as initMain } from '../index.js';

const npm = new URL('../', import.meta.url);
const root = new URL('../../../../', import.meta.url);
const octo = (name) => new URL(`tests/octo/${name}`, root);
const file = (name) => new Uint8Array(readFileSync(octo(name)));

const draft = { allowDraft: true };

before(async () => {
  await init(readFileSync(new URL('octobit-document.wasm', npm)));
  await initMain(readFileSync(new URL('octobit.wasm', npm)));
});

// Asserts that `call` throws OctoError with `code`.
function throwsCode(call, code) {
  assert.throws(call, (error) => error instanceof OctoError && error.code === code, code);
}

// Changes as tuples (kind, layer, frame, x, y, width, height), null where unused.
function tuples(changes) {
  return changes.map((c) => [
    c.kind,
    c.layer ?? null,
    c.frame ?? null,
    c.rect?.x ?? null,
    c.rect?.y ?? null,
    c.rect?.width ?? null,
    c.rect?.height ?? null,
  ]);
}

const pixels = (kind, layer, frame, x, y, w, h) => [kind, layer, frame, x, y, w, h];
const cel = (layer, frame) => ['cel', layer, frame, null, null, null, null];
const layerChange = (layer) => ['layer', layer, null, null, null, null, null];
const whole = (kind) => [kind, null, null, null, null, null, null];

function assertComposites(doc, name) {
  for (let frame = 0; frame < doc.frameCount; frame++) {
    const expected = decodePng(file(`${name}-${frame}.png`));
    assert.equal(doc.width, expected.width);
    assert.equal(doc.height, expected.height);
    assert.deepEqual(new Uint8Array(doc.composite(frame)), new Uint8Array(expected.data), `${name} frame ${frame}`);
  }
}

const CORPUS = ['layers', 'animation', 'tiles', 'opaque', 'tiles-2d', 'stored-images', 'unknown-chunks', 'minor-version', 'ramps', 'meta-values', 'blend'];

test('the corpus reads and composites as its PNGs', () => {
  for (const name of CORPUS) {
    const { document, info } = readOcto(file(`${name}.octo`), draft);
    assert.equal(info.version, 2, name);
    assertComposites(document, name);
    document.free();
    info.free();
  }
});

test('layers.octo has its structure', () => {
  const { document: doc, info } = readOcto(file('layers.octo'), draft);
  assert.deepEqual([doc.width, doc.height, doc.colorMode, doc.transparentIndex], [16, 12, 'indexed', 0]);
  assert.equal(doc.palette().length, 8 * 4);
  assert.deepEqual([...doc.frameDurations()], [100]);
  const layers = doc.layers();
  assert.deepEqual(layers.map((l) => l.id), [2, 5, 8, 11, 12, 15, 18]);
  const byName = Object.fromEntries(layers.map((l) => [l.name, l]));
  const celOf = (l) => {
    const c = doc.cel(l.id, 0);
    return c && [c.x, c.y, c.width, c.height, c.opacity];
  };
  const { ground, body, stripes, effects, glow, shade, hidden } = byName;
  assert.deepEqual([ground.kind, celOf(ground)], ['indexed', [0, 8, 16, 4, 255]]);
  assert.deepEqual([body.kind, body.children, celOf(body)], ['indexed', [8], [-2, -1, 4, 6, 255]]);
  assert.deepEqual([stripes.kind, stripes.parent, celOf(stripes)], ['rgba', 5, [0, 1, 7, 2, 255]]);
  assert.deepEqual([effects.kind, effects.opacity, effects.children, celOf(effects)], ['group', 200, [12, 15], null]);
  assert.deepEqual([glow.kind, glow.parent, celOf(glow)], ['rgba', 11, [9, 2, 5, 5, 255]]);
  assert.deepEqual([shade.kind, shade.parent, celOf(shade)], ['indexed', 11, [10, 4, 4, 4, 128]]);
  assert.deepEqual([hidden.kind, hidden.visible, celOf(hidden)], ['rgba', false, [0, 0, 16, 1, 255]]);
  assert.deepEqual(doc.layer(11), effects);
  assert.equal(ground.parent, null);
  doc.free();
  info.free();
});

test('blend.octo has a blend mode on every layer', () => {
  const { document: doc, info } = readOcto(file('blend.octo'), draft);
  assert.deepEqual(doc.layers().map((l) => [l.name, l.blendMode]), [
    ['back', 'normal'],
    ['Normal', 'normal'],
    ['Multiply', 'multiply'],
    ['Screen', 'screen'],
    ['Overlay', 'overlay'],
    ['Darken', 'darken'],
    ['Lighten', 'lighten'],
    ['HardLight', 'hard-light'],
    ['Difference', 'difference'],
    ['Exclusion', 'exclusion'],
    ['Addition', 'addition'],
    ['Subtract', 'subtract'],
    ['dots', 'difference'],
    ['group', 'multiply'],
    ['base', 'normal'],
    ['light', 'screen'],
    ['fade', 'normal'],
    ['patch', 'normal'],
    ['shadow', 'multiply'],
  ]);
  // The file has a layer in every mode of the engine, and each one has a name that
  // setBlendMode takes back.
  const names = [...new Set(doc.layers().map((l) => l.blendMode))];
  assert.equal(names.length, 11);
  const back = doc.layers()[0].id;
  for (const name of names) {
    assert.equal(typeof name, 'string');
    doc.setBlendMode(back, name);
    assert.equal(doc.layer(back).blendMode, name);
  }
  doc.free();
  info.free();
});

test('a normal group mixes with the layers below it by its opacity', () => {
  const doc = Document.create(1, 1, 'rgba');
  const rgba = (data) => ({ width: 1, height: 1, data: new Uint8Array(data) });
  const back = doc.addLayer('back');
  doc.writeRgba(back, 0, 0, 0, rgba([200, 100, 0, 255]));
  const group = doc.addLayer('group', 'group');
  const gray = doc.addLayer('gray', 'rgba', { inside: group });
  doc.writeRgba(gray, 0, 0, 0, rgba([128, 128, 128, 255]));
  doc.setBlendMode(gray, 'multiply');
  assert.deepEqual([...doc.composite()], [100, 50, 0, 255]);
  doc.setOpacity(group, 128);
  assert.deepEqual([...doc.composite()], [150, 75, 0, 255]);
  // A clipped layer mixes with its parent: darken of red over gray.
  const child = doc.addLayer('child', 'rgba', { inside: gray });
  doc.writeRgba(child, 0, 0, 0, rgba([255, 0, 0, 255]));
  doc.setBlendMode(child, 'darken');
  doc.setBlendMode(gray, 'normal');
  doc.setOpacity(group, 255);
  assert.deepEqual([...doc.composite()], [128, 0, 0, 255]);
  doc.free();
});

test('setBlendMode changes the picture and undoes', () => {
  const doc = Document.create(1, 1, 'rgba');
  const rgba = (data) => ({ width: 1, height: 1, data: new Uint8Array(data) });
  const back = doc.addLayer('back');
  doc.writeRgba(back, 0, 0, 0, rgba([200, 100, 0, 255]));
  const top = doc.addLayer('top');
  doc.writeRgba(top, 0, 0, 0, rgba([128, 128, 128, 255]));
  assert.equal(doc.layer(top).blendMode, 'normal');
  assert.deepEqual(tuples(doc.setBlendMode(top, 'multiply')), [layerChange(top)]);
  assert.deepEqual(tuples(doc.setBlendMode(top, 'multiply')), []);
  assert.equal(doc.layer(top).blendMode, 'multiply');
  assert.deepEqual([...doc.composite()], [100, 50, 0, 255]);
  doc.setBlendMode(top, 'hard-light');
  assert.equal(doc.layer(top).blendMode, 'hard-light');
  doc.undo();
  doc.undo();
  assert.equal(doc.layer(top).blendMode, 'normal');
  assert.deepEqual([...doc.composite()], [128, 128, 128, 255]);
  doc.free();
});

test('animation.octo and opaque.octo have their structure', () => {
  const { document: doc } = readOcto(file('animation.octo'), draft);
  assert.deepEqual([doc.width, doc.height, doc.colorMode], [12, 8, 'rgba']);
  assert.deepEqual([...doc.frameDurations()], [100, 200, 300]);
  assert.deepEqual(doc.layers().map((l) => [l.id, l.name, l.kind]), [[7, 'trail', 'rgba'], [2, 'ball', 'indexed']]);
  assert.deepEqual(doc.cel(2, 2), { x: 8, y: 2, width: 4, height: 4, opacity: 96 });
  assert.equal(doc.cel(7, 0), null);
  doc.free();

  const { document: opaque } = readOcto(file('opaque.octo'), draft);
  assert.equal(opaque.transparentIndex, null);
  assert.equal(opaque.palette().length, 2 * 4);
  opaque.free();
});

test('canonical files rewrite byte for byte', () => {
  for (const name of ['layers', 'animation', 'tiles', 'opaque', 'tiles-2d', 'blend']) {
    const bytes = file(`${name}.octo`);
    const { document, info } = readOcto(bytes, draft);
    assert.deepEqual(writeOcto(document, info), bytes, name);
    document.free();
    info.free();
  }
});

// The chunks of a version 2 file, after its 16-byte header, as type and stored payload. A
// chunk is length, type, codec, 3 reserved bytes, raw length, payload and CRC (spec/octo.md 3).
function chunks(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const result = [];
  let at = 16;
  while (at + 20 <= bytes.length) {
    const length = view.getUint32(at, true);
    const type = new TextDecoder().decode(bytes.subarray(at + 4, at + 8));
    result.push([type, bytes.subarray(at + 16, at + 16 + length)]);
    at += 20 + length;
  }
  return result;
}

test('unknown chunks that are safe to copy survive with the info', () => {
  const { document, info } = readOcto(file('unknown-chunks.octo'), draft);
  const kept = writeOcto(document, info);
  const types = chunks(kept).map(([type]) => type);
  assert.ok(types.includes('teSt'), types.join(' '));
  assert.ok(!types.includes('teST'));
  const [, payload] = chunks(kept).find(([type]) => type === 'teSt');
  assert.equal(new TextDecoder().decode(payload), 'kept');
  const plain = chunks(writeOcto(document)).map(([type]) => type);
  assert.ok(!plain.includes('teSt') && !plain.includes('teST'), plain.join(' '));

  const { document: again, info: againInfo } = readOcto(kept, draft);
  assert.ok(document.equals(again));
  for (const object of [document, info, again, againInfo]) object.free();
});

test('the history log stays with the info, gets a gap, or is left out', () => {
  const bytes = file('history.octo');
  const log = (data) => chunks(data).filter(([type]) => type.startsWith('h'));
  const types = (data) => log(data).map(([type]) => type);
  const { document, info } = readOcto(bytes, draft);
  assert.deepEqual(writeOcto(document, info), bytes);
  assert.deepEqual(writeOcto(document, info, { history: true }), bytes);
  assert.deepEqual(types(bytes), ['hKEY', 'hIST', 'hKEY', 'hIST']);
  const bare = writeOcto(document, info, { history: false });
  assert.deepEqual(types(bare), []);
  assert.deepEqual(types(writeOcto(document)), []);
  assert.throws(() => writeOcto(document, info, { history: 'no' }), RangeError);

  // An edit that is not in the log.
  document.setOpacity(document.layers()[0].id, 9);
  const changed = writeOcto(document, info);
  assert.deepEqual(types(changed), [...types(bytes), 'hIST', 'hKEY']);
  assert.deepEqual(log(changed).slice(0, 4), log(bytes));
  // The same info writes the same log again.
  assert.deepEqual(writeOcto(document, info), changed);
  const { document: again, info: marked } = readOcto(changed, draft);
  assert.ok(document.equals(again));
  // A gap right after a gap replaces it.
  again.setOpacity(again.layers()[0].id, 10);
  assert.deepEqual(types(writeOcto(again, marked)), types(changed));
  for (const object of [document, info, again, marked]) object.free();
});

test('bad files throw their codes', () => {
  for (const [name, code] of [
    ['crc', 'invalid-octo'],
    ['truncated', 'invalid-octo'],
    ['after-end', 'invalid-octo'],
    ['tile-order', 'invalid-octo'],
    ['reference', 'invalid-octo'],
    ['unknown-critical', 'unsupported-octo'],
    ['limit', 'limit'],
  ]) {
    throwsCode(() => readOcto(file(`bad/${name}.octo`), draft), code);
  }
  throwsCode(() => readOcto(file('bad/draft.octo')), 'draft');
  throwsCode(() => readOcto(file('layers.octo')), 'draft');
  throwsCode(() => readOcto(new Uint8Array()), 'invalid-octo');
  throwsCode(() => readOcto(new TextEncoder().encode('hello')), 'invalid-octo');
  for (const bad of [[1, 2, 3], 'hello', null, undefined, new Uint8ClampedArray(4), new DataView(new ArrayBuffer(4))]) {
    assert.throws(() => readOcto(bad), TypeError);
  }
  // The message comes from the engine.
  assert.throws(() => readOcto(file('bad/crc.octo'), draft), /CRC/);
});

test('an edit session gives the values of the core', () => {
  const doc = Document.withPalette(8, 8, [0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255], 0);
  const indexed = (width, data) => ({ width, height: data.length / width, data: new Uint8Array(data) });
  const rgba = (data) => ({ width: 1, height: 1, data: new Uint8Array(data) });

  assert.equal(doc.addLayer('ink', 'indexed'), 2);
  assert.deepEqual(tuples(doc.writeIndexed(2, 0, 1, 2, indexed(2, [1, 2]))), [cel(2, 0), pixels('pixels', 2, 0, 1, 2, 2, 1)]);
  assert.deepEqual([...doc.composite(0, { x: 0, y: 2, width: 4, height: 1 })], [0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0]);
  assert.deepEqual(doc.cel(2, 0), { x: 1, y: 2, width: 2, height: 1, opacity: 255 });
  assert.deepEqual([...doc.celPixels(2, 0)], [1, 2]);

  assert.equal(doc.addLayer('paint', 'rgba', { below: 2 }), 5);
  assert.deepEqual(tuples(doc.writeRgba(5, 0, 0, 0, rgba([0, 255, 0, 255]))), [cel(5, 0), pixels('pixels', 5, 0, 0, 0, 1, 1)]);
  assert.deepEqual(tuples(doc.setOpacity(2, 128)), [layerChange(2)]);
  assert.deepEqual([...doc.composite(0, { x: 1, y: 2, width: 1, height: 1 })], [255, 0, 0, 128]);

  assert.equal(doc.addLayer('group', 'group'), 8);
  assert.deepEqual(tuples(doc.moveLayer(2, { inside: 8 })), [whole('layers')]);
  throwsCode(() => doc.moveLayer(8, { inside: 2 }), 'invalid-move');
  throwsCode(() => doc.moveLayer(8, { inside: 8 }), 'invalid-move');

  assert.deepEqual(tuples(doc.addFrame()), [whole('frames')]);
  assert.deepEqual(tuples(doc.setFrameDuration(1, 250)), [whole('frames')]);
  throwsCode(() => doc.setFrameDuration(1, 0), 'invalid-argument');
  assert.deepEqual(tuples(doc.undo()), [whole('frames')]);
  assert.equal(doc.canUndo, true);
  assert.equal(doc.canRedo, true);
  assert.deepEqual(tuples(doc.redo()), [whole('frames')]);

  assert.deepEqual(tuples(doc.setLocked(2, true)), [layerChange(2)]);
  throwsCode(() => doc.writeIndexed(2, 0, 0, 0, indexed(1, [1])), 'locked');
  throwsCode(() => doc.writeRgba(2, 0, 0, 0, rgba([1, 2, 3, 255])), 'locked');
  throwsCode(() => doc.writeRgba(8, 0, 0, 0, rgba([1, 2, 3, 255])), 'not-pixel-layer');
  throwsCode(() => doc.writeIndexed(5, 0, 0, 0, indexed(1, [1])), 'format-mismatch');
  doc.setLocked(2, false);
  throwsCode(() => doc.writeIndexed(2, 0, 0, 0, indexed(1, [5])), 'index-out-of-palette');
  throwsCode(() => doc.writeIndexed(2, 0, 7, 7, indexed(2, [1, 1])), 'out-of-bounds');

  assert.deepEqual(tuples(doc.resizeCanvas(10, 10, 1, 1)), [whole('canvas')]);
  assert.deepEqual([doc.cel(2, 0).x, doc.cel(2, 0).y], [2, 3]);

  throwsCode(() => doc.setPalette([0, 0, 0, 0, 1, 2, 3, 255]), 'index-out-of-palette');
  assert.deepEqual(tuples(doc.setPalette([0, 0, 0, 0, 1, 2, 3, 255, 4, 5, 6, 255])), [whole('palette')]);

  assert.deepEqual(tuples(doc.renameLayer(2, 'line')), [layerChange(2)]);
  assert.deepEqual(tuples(doc.setVisible(5, false)), [layerChange(5)]);
  assert.deepEqual(tuples(doc.moveFrame(0, 1)), [whole('frames')]);
  assert.deepEqual(tuples(doc.removeFrame(0)), [whole('frames')]);
  throwsCode(() => doc.removeFrame(0), 'last-frame');

  assert.deepEqual(tuples(doc.removeLayer(2)), [whole('layers')]);
  throwsCode(() => doc.removeLayer(2), 'unknown-layer');
  assert.deepEqual(tuples(doc.undo()), [whole('layers')]);
  assert.equal(doc.layer(2).name, 'line');

  doc.beginStep();
  doc.setOpacity(5, 10);
  doc.setOpacity(2, 20);
  doc.endStep();
  assert.deepEqual(tuples(doc.undo()), [layerChange(2), layerChange(5)]);

  throwsCode(() => doc.composite(0, { x: 5, y: 5, width: 6, height: 1 }), 'out-of-bounds');
  throwsCode(() => doc.composite(0, { x: 0, y: 0, width: 0, height: 1 }), 'out-of-bounds');
  throwsCode(() => doc.composite(3, { x: 0, y: 0, width: 1, height: 1 }), 'frame-out-of-range');
  throwsCode(() => doc.setVisible(999, true), 'unknown-layer');
  assert.throws(() => doc.setVisible(999, true), { message: 'no layer has id 999' });

  const { document: copy, info } = readOcto(writeOcto(doc), draft);
  assert.ok(copy.equals(doc));
  assert.deepEqual(copy.layers(), doc.layers());
  for (const object of [doc, copy, info]) object.free();
});

test('readOcto takes an ArrayBuffer', () => {
  const bytes = file('layers.octo');
  const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
  const { document, info } = readOcto(buffer, draft);
  const { document: same, info: sameInfo } = readOcto(bytes, draft);
  assert.ok(document.equals(same));
  for (const object of [document, info, same, sameInfo]) object.free();
});

test('celPixels is a copy, so writes to it leave the document unchanged', () => {
  const doc = Document.withPalette(4, 1, [0, 0, 0, 0, 255, 0, 0, 255], 0);
  const ink = doc.addLayer('ink');
  doc.writeIndexed(ink, 0, 0, 0, { width: 2, height: 1, data: new Uint8Array([1, 1]) });
  doc.setLocked(ink, true);
  const before = writeOcto(doc);
  const pixels = doc.celPixels(ink, 0);
  pixels.fill(200);
  assert.deepEqual([...doc.celPixels(ink, 0)], [1, 1]);
  assert.deepEqual(writeOcto(doc), before);
  assert.equal(doc.canUndo, true);
  doc.free();
});

test('composite takes frame 0 by default', () => {
  const doc = Document.withPalette(2, 1, [0, 0, 0, 0, 255, 0, 0, 255], 0);
  const ink = doc.addLayer('ink');
  doc.writeIndexed(ink, 0, 1, 0, { width: 1, height: 1, data: new Uint8Array([1]) });
  doc.addFrame();
  assert.deepEqual([...doc.composite()], [0, 0, 0, 0, 255, 0, 0, 255]);
  assert.deepEqual([...doc.composite(undefined, { x: 1, y: 0, width: 1, height: 1 })], [255, 0, 0, 255]);
  assert.deepEqual([...doc.composite(1)], [0, 0, 0, 0, 0, 0, 0, 0]);
  doc.free();
});

test('children of a pixel layer are clipped to its pixels', () => {
  const doc = Document.create(3, 1, 'rgba');
  const base = doc.addLayer('base');
  const child = doc.addLayer('child', 'rgba', { inside: base });
  assert.deepEqual(doc.layer(base).children, [child]);
  assert.equal(doc.layer(child).parent, base);
  const red = [255, 0, 0, 255];
  doc.writeRgba(child, 0, 0, 0, { width: 3, height: 1, data: new Uint8Array([...red, ...red, ...red]) });
  // An empty base hides the child.
  assert.deepEqual([...doc.composite()], new Array(12).fill(0));

  // Each child pixel takes the alpha of the base pixel under it: 255, 128 and 0.
  const blue = [0, 0, 255, 255];
  const halfBlue = [0, 0, 255, 128];
  doc.writeRgba(base, 0, 0, 0, { width: 3, height: 1, data: new Uint8Array([...blue, ...halfBlue, 0, 0, 0, 0]) });
  const clipped = [...doc.composite()];

  // The same picture from two root layers, with red at alpha 255, 128 and 0 over the base.
  const plain = Document.create(3, 1, 'rgba');
  plain.writeRgba(plain.addLayer('base'), 0, 0, 0, { width: 2, height: 1, data: new Uint8Array([...blue, ...halfBlue]) });
  plain.writeRgba(plain.addLayer('red'), 0, 0, 0, { width: 2, height: 1, data: new Uint8Array([...red, 255, 0, 0, 128]) });
  assert.deepEqual(clipped, [...plain.composite()]);
  assert.deepEqual(clipped.slice(0, 4), red);
  assert.deepEqual(clipped.slice(8), [0, 0, 0, 0]);
  plain.free();
  doc.free();
});

test('step runs a function as one undo step', () => {
  const doc = Document.create(2, 2);
  const ink = doc.addLayer('ink');
  assert.equal(doc.step(() => {
    doc.setOpacity(ink, 10);
    doc.setOpacity(ink, 20);
    return 'done';
  }), 'done');
  assert.deepEqual(tuples(doc.undo()), [layerChange(ink)]);
  assert.equal(doc.layer(ink).opacity, 255);

  const error = new Error('stop');
  assert.throws(() => doc.step(() => {
    doc.setOpacity(ink, 30);
    doc.setVisible(ink, false);
    throw error;
  }), (thrown) => thrown === error);
  // The step ended: the next edit is a step of its own.
  doc.renameLayer(ink, 'line');
  doc.undo();
  assert.deepEqual([doc.layer(ink).name, doc.layer(ink).opacity, doc.layer(ink).visible], ['ink', 30, false]);
  doc.undo();
  assert.deepEqual([doc.layer(ink).opacity, doc.layer(ink).visible], [255, true]);
  doc.free();
});

test('creation', () => {
  const doc = Document.create(4, 4);
  assert.deepEqual([...doc.palette()], [0, 0, 0, 0]);
  assert.deepEqual([doc.transparentIndex, doc.colorMode, doc.canUndo], [0, 'indexed', false]);
  assert.deepEqual([...doc.frameDurations()], [100]);
  assert.deepEqual(doc.layers(), []);
  doc.free();
  const rgba = Document.create(4, 4, 'rgba');
  assert.deepEqual([rgba.colorMode, rgba.canUndo], ['rgba', false]);
  rgba.free();
  throwsCode(() => Document.create(0, 4), 'invalid-argument');
  throwsCode(() => Document.create(8193, 8193), 'invalid-argument');
  throwsCode(() => Document.withPalette(4, 4, [0, 0, 0, 255], 1), 'index-out-of-palette');
  throwsCode(() => Document.withPalette(4, 4, [], null), 'invalid-palette');
  assert.throws(() => Document.create(4, 4, 'cmyk'), RangeError);
});

test('version 1 reads as version 1 and saves as version 2', () => {
  const { document: doc, info } = readOcto(file('v1/studio.octo'));
  assert.equal(info.version, 1);
  assert.equal(doc.colorMode, 'rgba');
  assert.deepEqual([...doc.frameDurations()], [100]);
  assertComposites(doc, 'v1/studio');
  const { document: copy, info: copyInfo } = readOcto(writeOcto(doc, info), draft);
  assert.equal(copyInfo.version, 2);
  assert.ok(copy.equals(doc));
  for (const object of [doc, info, copy, copyInfo]) object.free();
});

test('freed documents and infos throw invalid-handle', () => {
  const { document: doc, info } = readOcto(file('layers.octo'), draft);
  doc.free();
  doc.free();
  info.free();
  info.free();
  throwsCode(() => doc.width, 'invalid-handle');
  throwsCode(() => doc.layers(), 'invalid-handle');
  throwsCode(() => doc.undo(), 'invalid-handle');
  throwsCode(() => info.version, 'invalid-handle');
  const other = Document.create(2, 2);
  throwsCode(() => writeOcto(doc), 'invalid-handle');
  throwsCode(() => writeOcto(other, info), 'invalid-handle');
  throwsCode(() => other.equals(doc), 'invalid-handle');
  other.free();
});

test('views passed back into writes survive a memory growth', async () => {
  // A fresh instance, so the memory starts small and the writes grow it.
  const lib = await import('../document.js?instance=views');
  await lib.init(readFileSync(new URL('octobit-document.wasm', npm)));
  const doc = lib.Document.create(2048, 2048, 'rgba');
  const paint = doc.addLayer('paint', 'rgba');
  doc.writeRgba(paint, 0, 0, 0, { width: 1, height: 1, data: new Uint8Array([9, 8, 7, 255]) });
  const view = doc.composite(0, { x: 0, y: 0, width: 1, height: 1 });
  const copy = doc.addLayer('copy', 'rgba');
  doc.writeRgba(copy, 0, 2040, 2040, { width: 1, height: 1, data: view });
  assert.deepEqual([...doc.composite(0, { x: 2040, y: 2040, width: 1, height: 1 })], [9, 8, 7, 255]);

  // A whole-canvas composite grows the memory by 16 MiB while the view is passed in.
  const big = doc.composite(0);
  doc.writeRgba(copy, 0, 0, 0, { width: 2048, height: 2048, data: big });
  assert.equal(big.length, 0, 'the call grew the memory');
  assert.deepEqual([...doc.composite(0, { x: 0, y: 0, width: 1, height: 1 })], [9, 8, 7, 255]);

  const cells = lib.Document.withPalette(4, 1, [1, 2, 3, 255, 4, 5, 6, 255], null);
  const line = cells.addLayer('line');
  cells.writeIndexed(line, 0, 0, 0, { width: 4, height: 1, data: new Uint8Array([1, 0, 1, 1]) });
  const current = cells.celPixels(line, 0);
  cells.writeIndexed(line, 0, 0, 0, { width: 4, height: 1, data: current });
  assert.deepEqual([...cells.celPixels(line, 0)], [1, 0, 1, 1]);
  cells.free();
  doc.free();
});

test('arguments of the wrong form throw RangeError', () => {
  const doc = Document.create(4, 4);
  const ink = doc.addLayer('ink');
  for (const bad of [1.5, -1, 2 ** 32]) {
    assert.throws(() => doc.layer(bad), RangeError);
    assert.throws(() => doc.setVisible(bad, true), RangeError);
  }
  assert.throws(() => doc.setOpacity(ink, 256), RangeError);
  for (const bad of ['color-dodge', 'Multiply', 1, undefined, 'toString']) {
    assert.throws(() => doc.setBlendMode(ink, bad), RangeError);
  }
  assert.throws(() => doc.setVisible(ink, 1), RangeError);
  assert.throws(() => doc.addLayer('x', 'indexed', { above: ink, below: ink }), RangeError);
  assert.throws(() => doc.moveLayer(ink, { inside: ink, above: ink }), RangeError);
  assert.throws(() => doc.resizeCanvas(4, 4, 2 ** 31, 0), RangeError);
  assert.throws(() => doc.writeIndexed(ink, 0, 0, 0, { width: 2, height: 1, data: new Uint8Array(1) }), RangeError);
  assert.throws(() => readOcto(file('layers.octo'), { allowDraft: 1 }), RangeError);
  throwsCode(() => doc.layer(0), 'unknown-layer');
  doc.free();
});

test('OctoError is one class in both entries', () => {
  assert.equal(OctoError, MainOctoError);
  assert.equal(typeof OctoInfo, 'function');
});

test('names keep a leading byte order mark', () => {
  const doc = Document.create(1, 1);
  const layer = doc.addLayer('\uFEFFabc');
  assert.equal(doc.layer(layer).name, '\uFEFFabc');
  doc.renameLayer(layer, '\uFEFF');
  assert.equal(doc.layers()[0].name, '\uFEFF');
  doc.free();
});

test('step throws the error of its callback, whatever happened to the document', () => {
  const freed = Document.create(1, 1);
  const error = new Error('mine');
  const fail = (doc) => () =>
    doc.step(() => {
      doc.free();
      throw error;
    });
  assert.throws(fail(freed), (thrown) => thrown === error);
  // Without an error of its own, the callback still gets to know that the step cannot end.
  const gone = Document.create(1, 1);
  assert.throws(() => gone.step(() => gone.free()), (thrown) => thrown.code === 'invalid-handle');
  const doc = Document.create(1, 1);
  assert.equal(doc.step(() => 5), 5);
  doc.free();
});

test('pixel data must be bytes, and options may be null', () => {
  const doc = Document.create(1, 1);
  const ink = doc.addLayer('ink');
  const paint = doc.addLayer('paint', 'rgba');
  for (const value of [257, -1, 0.5, NaN]) {
    assert.throws(() => doc.writeIndexed(ink, 0, 0, 0, { width: 1, height: 1, data: [value] }), RangeError);
    assert.throws(() => doc.writeRgba(paint, 0, 0, 0, { width: 1, height: 1, data: [value, 0, 0, 255] }), RangeError);
  }
  doc.writeRgba(paint, 0, 0, 0, { width: 1, height: 1, data: [9, 0, 0, 255] });
  const bytes = writeOcto(doc, null);
  assert.throws(() => readOcto(bytes, null), (error) => error.code === 'draft');
  const { document, info } = readOcto(bytes, { allowDraft: true });
  assert.ok(document.equals(doc));
  for (const object of [doc, document, info]) object.free();
});

test('document module stays under 240 KB gzipped', () => {
  const size = ['octobit-document.wasm', 'document.js', 'documents.js', 'internal.js'].reduce(
    (sum, name) => sum + gzipSync(readFileSync(new URL(name, npm)), { level: 9 }).length,
    0,
  );
  assert.ok(size < 240 * 1024, `${size} bytes`);
});
