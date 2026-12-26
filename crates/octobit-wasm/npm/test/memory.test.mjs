// Tests of every entry with little memory: a call that needs more than there is throws
// `out-of-memory` and changes nothing, and after a crash every call says so until init()
// starts the module again.
// Build first, as in lib.test.mjs.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import { crc32, deflateSync, gzipSync } from 'node:zlib';

import * as lib from '../index.js';
import * as documents from '../document.js';
import * as editors from '../editor.js';
import { steps } from './history.mjs';

const { Canvas, OctoError } = lib;
const { Document, readOcto, writeOcto } = documents;

const PAGE = 65536;

function leb(bytes, at) {
  let value = 0;
  for (let shift = 0; ; shift += 7) {
    const byte = bytes[at++];
    value += (byte & 0x7f) * 2 ** shift;
    if (byte < 0x80) return [value, at];
  }
}

function toLeb(value) {
  const bytes = [];
  for (; value > 0x7f; value >>>= 7) bytes.push((value & 0x7f) | 0x80);
  return [...bytes, value];
}

// Returns the module `file` with a memory that grows by at most `pages` pages of 64 KiB.
function limited(file, pages) {
  const bytes = readFileSync(new URL(`../${file}`, import.meta.url));
  let at = 8;
  while (at < bytes.length) {
    const start = at;
    const [size, body] = leb(bytes, at + 1);
    at = body + size;
    if (bytes[start] === 5) {
      // The memory section: one memory, no maximum, then its first size.
      assert.deepEqual([...bytes.subarray(body, body + 2)], [1, 0]);
      const [min] = leb(bytes, body + 2);
      const memory = [1, 1, ...toLeb(min), ...toLeb(min + pages)];
      return Buffer.concat([
        bytes.subarray(0, start),
        Buffer.from([5, ...toLeb(memory.length), ...memory]),
        bytes.subarray(at),
      ]);
    }
  }
  throw new Error('no memory section');
}

const PAGES = 256;
const PALETTE = Array.from({ length: 256 }, (_, i) => [i, 255 - i, (i * 7) % 256, i === 0 ? 0 : 255]).flat();
const SMALL = [0, 0, 0, 0, 255, 255, 255, 255];

const FILES = { canvas: 'octobit.wasm', document: 'octobit-document.wasm', editor: 'octobit-editor.wasm' };

before(async () => {
  await lib.init(limited(FILES.canvas, PAGES));
  await documents.init(limited(FILES.document, PAGES));
  await editors.init(limited(FILES.editor, PAGES));
});

const says = (code) => (error) => error instanceof OctoError && error.code === code;

// A canvas on which most pixels are orphans.
function noise(width, height) {
  const canvas = Canvas.create(width, height, PALETTE);
  const row = [];
  for (let y = 0; y < height; y++) {
    row.length = 0;
    for (let x = 0; x < width; x++) row.push(x, y, ((x * 31) ^ (y * 17)) & 0xff);
    canvas.apply(row);
  }
  return canvas;
}

// A canvas of 1-pixel diagonals with doubles on them.
function diagonals(size) {
  const canvas = Canvas.create(size, size, PALETTE);
  const changes = [];
  for (let y = 0; y < size; y++) {
    for (let x = y % 6; x < size; x += 6) {
      changes.push(x, y, 1);
      if (y % 3 === 0 && x + 1 < size) changes.push(x + 1, y, 1);
    }
  }
  canvas.apply(changes);
  return canvas;
}

// Objects of about `size` bytes that fill the memory of one entry.
const FILLERS = {
  canvas: (size) => Canvas.create(size + 1, 1, SMALL),
  document: (size) => painted(Document, size),
  editor: (size) => painted(editors.Document, size),
};

// A document whose only cel holds `size` bytes.
function painted(Document, size) {
  if (size === 0) return Document.create(1, 1);
  const document = Document.create(size / 4, 1, 'rgba');
  try {
    const layer = document.addLayer('');
    const data = new Uint8Array(size).fill(255);
    document.writeRgba(layer, 0, 0, 0, { width: size / 4, height: 1, data });
    return document;
  } catch (error) {
    document.free();
    throw error;
  }
}

// Fills the memory with objects of `block` bytes and then with smaller ones, until none fits.
function fill(entry, block) {
  return [block, 1024, 0].map((size) => {
    const list = [];
    try {
      for (;;) list.push(FILLERS[entry](size));
    } catch (error) {
      assert.ok(says('out-of-memory')(error), `filling the memory: ${error}`);
    }
    return list;
  });
}

// Runs `call` with more and more free memory, `block` bytes at a time, until it works, and
// checks that before that it only ever throws `out-of-memory`. Does so three times with a few
// KiB more, so that a small allocation that nobody checks does not slip between two steps.
// Returns how often it failed.
function sweep(entry, name, call, block = PAGE / 4) {
  let failed = 0;
  for (const extra of [0, 5, 11]) {
    const [large, small, empty] = fill(entry, block);
    for (const filler of small.splice(-extra, extra)) filler.free();
    for (;;) {
      try {
        call()?.free?.();
        break;
      } catch (error) {
        assert.ok(says('out-of-memory')(error), `${name} with ${large.length} blocks taken: ${error}`);
        failed += 1;
      }
      assert.ok(large.length > 0, `${name} never fits`);
      large.pop().free();
    }
    for (const filler of [...large, ...small, ...empty]) filler.free();
  }
  return failed;
}

// Sweeps the calls of one entry. A name starts with the function of the module it is about.
// Every function of the module must have a call here or be in `constant`, the functions that
// allocate nothing that grows with their input.
function sweepAll(entry, calls, constant) {
  const module = new WebAssembly.Module(limited(FILES[entry], PAGES));
  const exported = WebAssembly.Module.exports(module).map(({ name }) => name);
  const swept = Object.keys(calls).map((name) => name.split(' ')[0]);
  assert.deepEqual(
    [...new Set([...swept, ...constant])].sort(),
    exported.filter((name) => name.startsWith('octo_')).sort(),
  );
  for (const [name, call] of Object.entries(calls)) {
    assert.ok(sweep(entry, name, call) > 0, `${name} fits in every free block`);
  }
}

test('canvas calls without enough memory throw out-of-memory', () => {
  const canvas = noise(256, 256);
  const lines = diagonals(256);
  const tall = noise(1, 30000);
  const few = Canvas.create(512, 512, SMALL);
  const orphans = canvas.orphanPixels();
  const doubles = lines.doublePixels();
  assert.ok(orphans.length > 60000 && doubles.length > 4000);
  // Findings out of order take another path.
  const reversed = [];
  for (let i = orphans.length - 2; i >= 0; i -= 2) reversed.push(orphans[i], orphans[i + 1]);
  const image = { width: 128, height: 128, data: canvas.rgba({ x: 0, y: 0, width: 128, height: 128 }).slice() };
  for (let i = 3; i < image.data.length; i += 4) image.data[i] = 100;
  const wide = { width: 30000, height: 1, data: new Uint8Array(120000).fill(200) };
  const everywhere = lib.semiTransparentPixels(image);
  assert.equal(everywhere.length, 2 * 128 * 128);
  const remap = Array.from({ length: 256 }, (_, i) => i);
  const png = canvas.encodePng();
  const rgba = photo(200, 150);
  const fixed = canvas.fixOrphanPixels(orphans);
  const equal = new Array(1024).fill(255);
  const pairs = lib.nearDuplicateColors(equal);
  assert.equal(pairs.length, 256 * 255);
  const hex = 'ff004d\n'.repeat(256);

  const calls = {
    octo_input: () => lib.readPalette('\n'.repeat(100000) + hex),
    octo_words: () => void canvas.apply(new Uint32Array(600000)),
    octo_canvas_new: () => Canvas.create(256, 256, PALETTE),
    octo_canvas_rgba: () => void canvas.rgba(),
    octo_canvas_palette: () => canvas.palette(),
    octo_canvas_encode_png: () => canvas.encodePng(),
    'octo_canvas_encode_png few colors': () => few.encodePng(),
    'octo_canvas_encode_png narrow': () => tall.encodePng(),
    octo_canvas_decode_png: () => Canvas.decodePng(png),
    octo_decode_png: () => lib.decodePng(png),
    'octo_decode_png RGBA': () => lib.decodePng(rgba),
    octo_canvas_template: () => canvas.template(image),
    'octo_canvas_template smaller': () => canvas.template(image, 100, 100, 'bayer'),
    'octo_canvas_template wide': () => canvas.template(wide, 29999, 1, 'floyd-steinberg'),
    octo_mask: () => lib.mask(256, 256, 'circle'),
    octo_mask_from_alpha: () => lib.maskFromAlpha(image),
    octo_palette_read: () => lib.readPalette(hex),
    octo_palette_write: () => lib.writeGpl(PALETTE, 'n'.repeat(300000)),
    'octo_palette_write HEX': () => lib.writeHex(PALETTE),
    octo_canvas_progress: () => canvas.progress(lines, 0, 0),
    octo_canvas_damage: () => canvas.damage(lines, 0, 0, lines.pixels().slice()),
    octo_canvas_set_palette: () => canvas.setPalette(PALETTE, remap),
    octo_canvas_outline: () => canvas.outline(1, 0),
    octo_canvas_lint: () => canvas.orphanPixels(),
    'octo_canvas_lint narrow': () => tall.orphanPixels(),
    'octo_canvas_lint doubles': () => lines.doublePixels(),
    'octo_canvas_lint unused colors': () => canvas.unusedColors(),
    octo_canvas_fix: () => canvas.fixOrphanPixels([0, 0]),
    'octo_canvas_fix all orphans': () => canvas.fixOrphanPixels(orphans),
    'octo_canvas_fix in reverse': () => canvas.fixOrphanPixels(reversed),
    'octo_canvas_fix one double': () => lines.fixDoublePixels([doubles[0], doubles[1]]),
    'octo_canvas_fix all doubles': () => lines.fixDoublePixels(doubles),
    octo_line: () => lib.line(0, 0, 300000, 3),
    octo_generate_palette: () => lib.generatePalette(image, 16),
    octo_rgba_lint: () => lib.offPalette(image, SMALL),
    'octo_rgba_lint alpha': () => lib.semiTransparentPixels(image),
    octo_rgba_fix: () => lib.fixOffPalette(image, SMALL, everywhere),
    'octo_rgba_fix alpha': () => lib.fixSemiTransparentPixels(image, everywhere),
    octo_near_duplicate_colors: () => lib.nearDuplicateColors(equal),
    octo_palette_fix: () => lib.fixNearDuplicateColors(equal, pairs),
    'octo_palette_fix unused colors': () => lib.fixUnusedColors(PALETTE, new Array(50000).fill(9)),
  };
  sweepAll('canvas', calls, [
    'octo_output',
    'octo_output_len',
    'octo_word_output',
    'octo_canvas_free',
    'octo_canvas_width',
    'octo_canvas_height',
    'octo_canvas_get',
    'octo_canvas_pixels',
    'octo_canvas_apply', // the changes are in octo_words
  ]);

  assert.deepEqual(canvas.fixOrphanPixels(orphans), fixed);
  assert.deepEqual(canvas.encodePng(), png);
  for (const used of [canvas, lines, tall, few]) used.free();
});

// Returns an RGBA image whose pixels compress badly.
function pixels(width, height, bytesPerPixel) {
  const data = new Uint8Array(width * height * bytesPerPixel);
  let value = 1;
  for (let i = 0; i < data.length; i++) {
    value = (value * 75) % 65537;
    data[i] = value & 0xff;
  }
  return { width, height, data };
}

// Returns an RGBA PNG, which this package reads but does not write.
function photo(width, height) {
  const { data } = pixels(width, height, 4);
  const lines = [];
  for (let y = 0; y < height; y++) lines.push(Buffer.from([0]), data.subarray(y * width * 4, (y + 1) * width * 4));
  const chunk = (type, body) => {
    const bytes = Buffer.concat([Buffer.alloc(4), Buffer.from(type), body, Buffer.alloc(4)]);
    bytes.writeUInt32BE(body.length);
    bytes.writeUInt32BE(crc32(bytes.subarray(4, -4)), bytes.length - 4);
    return bytes;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width);
  header.writeUInt32BE(height, 4);
  header.set([8, 6], 8);
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  // An eXIf chunk is kept while the file is read, a text is not.
  const extra = [chunk('eXIf', Buffer.alloc(150000)), chunk('tEXt', Buffer.alloc(150000, 'a'))];
  const body = deflateSync(Buffer.concat(lines));
  return Buffer.concat([signature, chunk('IHDR', header), ...extra, chunk('IDAT', body), chunk('IEND', Buffer.alloc(0))]);
}

// Returns a version 1 file without layers and with `count` small objects and as many keys that
// this package keeps without knowing them.
function crowdedV1(count) {
  const objects = new Array(count).fill({ a: 0 });
  const keys = Object.fromEntries(objects.map((_, i) => [`k${i}`, i]));
  const json = gzipSync(JSON.stringify({ width: 1, height: 1, layers: [], objects, keys }));
  const head = Buffer.alloc(14);
  head.write('OCTO');
  head.writeUInt16BE(1, 4);
  head.writeUInt32BE(json.length, 6);
  return Buffer.concat([head, json]);
}

test('document calls without enough memory throw out-of-memory and change nothing', () => {
  const FRAMES = 3000;
  const long = 'n'.repeat(60000);
  const source = Document.withPalette(256, 256, PALETTE, 0);
  const group = source.addLayer(long, 'group');
  const rgba = source.addLayer('rgba', 'rgba', { inside: group });
  const indexed = source.addLayer('indexed', 'indexed');
  for (let i = 1; i < FRAMES; i++) source.addFrame();
  for (let i = 0; i < 400; i++) source.addLayer(`layer ${i}`, 'indexed', { inside: group });
  source.writeRgba(rgba, 0, 0, 0, pixels(256, 256, 4));
  source.writeIndexed(indexed, 0, 0, 0, pixels(200, 200, 1));
  for (let i = 1; i < FRAMES; i++) source.writeIndexed(indexed, i, i % 256, 0, pixels(1, 1, 1));
  source.setBlendMode(group, 'multiply');
  const saved = writeOcto(source);
  source.free();

  const { document, info } = readOcto(saved, { allowDraft: true });
  const layers = document.layers();
  const picture = document.composite(0).slice();
  const v1 = readFileSync(new URL('../../../../tests/octo/v1/studio.octo', import.meta.url));
  // A log of another document: writing adds a gap and this document after it.
  const history = readFileSync(new URL('../../../../tests/octo/history.octo', import.meta.url));
  const past = readOcto(history, { allowDraft: true });
  past.document.free();
  const painting = Document.create(256, 256);
  painting.writeRgba(painting.addLayer('paint', 'rgba'), 0, 0, 0, pixels(256, 256, 4));
  for (let i = 0; i < 300; i++) painting.addFrame();
  const recorded = writeOcto(painting, past.info);

  // Makes an edit and takes it back. An edit that throws must leave nothing to take back. The
  // undo can run out of memory too: then the next try, with more memory, goes on with it.
  let undo = false;
  const edit = (call) => () => {
    if (!undo) {
      try {
        call();
      } finally {
        undo = document.canUndo;
      }
      assert.ok(undo);
    }
    document.undo();
    undo = false;
  };
  // Some edits in one step, to undo and redo.
  const several = () =>
    document.step(() => {
      document.writeRgba(rgba, 0, 0, 0, pixels(256, 256, 4));
      document.removeFrame(5);
      document.removeLayer(group);
    });

  const calls = {
    octo_input: edit(() => document.addLayer('n'.repeat(200000), 'group')),
    octo_document_new: () => Document.create(9, 9),
    octo_document_with_palette: () => Document.withPalette(9, 9, PALETTE, 0),
    octo_document_palette: () => document.palette(),
    octo_document_durations: () => document.frameDurations(),
    octo_document_layers: () => document.layers(),
    octo_document_layer: () => document.layer(group),
    octo_document_cel: () => document.cel(rgba, 0),
    octo_document_composite: () => void document.composite(0),
    octo_document_add_layer: edit(() => document.addLayer(long, 'rgba')),
    octo_document_remove_layer: edit(() => document.removeLayer(group)),
    octo_document_rename_layer: edit(() => document.renameLayer(rgba, long)),
    octo_document_move_layer: edit(() => document.moveLayer(rgba)),
    octo_document_set_visible: edit(() => document.setVisible(group, false)),
    octo_document_set_locked: edit(() => document.setLocked(group, true)),
    octo_document_set_opacity: edit(() => document.setOpacity(group, 7)),
    octo_document_set_blend_mode: edit(() => document.setBlendMode(group, 'normal')),
    octo_document_add_frame: edit(() => document.addFrame(0)),
    octo_document_remove_frame: edit(() => document.removeFrame(0)),
    octo_document_move_frame: edit(() => document.moveFrame(0, FRAMES - 1)),
    octo_document_set_frame_duration: edit(() => document.setFrameDuration(3, 7)),
    octo_document_write_indexed: edit(() => document.writeIndexed(indexed, 1, 0, 0, pixels(256, 256, 1))),
    octo_document_write_rgba: edit(() => document.writeRgba(rgba, 0, 0, 0, pixels(200, 256, 4))),
    'octo_document_write_rgba new cel': edit(() => document.writeRgba(rgba, 1, 0, 0, pixels(256, 256, 4))),
    octo_document_set_palette: edit(() => document.setPalette(PALETTE.slice().reverse())),
    octo_document_resize_canvas: edit(() => document.resizeCanvas(300, 300, 1, 1)),
    octo_document_undo: edit(several),
    octo_document_redo: edit(() => {
      if (!document.canRedo) several();
      else document.redo();
    }),
    octo_document_begin_step: () => {
      document.beginStep();
      document.endStep();
    },
    octo_write: () => void writeOcto(document, info),
    'octo_write history with a gap': () => void writeOcto(painting, past.info),
    'octo_write without history': () => void writeOcto(painting, past.info, { history: false }),
    octo_read: () => {
      const read = readOcto(saved, { allowDraft: true });
      read.info.free();
      return read.document;
    },
    'octo_read history': () => {
      const read = readOcto(recorded, { allowDraft: true });
      read.info.free();
      return read.document;
    },
    'octo_read version 1': () => {
      const read = readOcto(v1);
      read.info.free();
      return read.document;
    },
  };
  sweepAll('document', calls, [
    'octo_words', // no call of this entry uses it
    'octo_output',
    'octo_output_len',
    'octo_word_output',
    'octo_document_free',
    'octo_document_width',
    'octo_document_height',
    'octo_document_color_mode',
    'octo_document_transparent_index',
    'octo_document_frame_count',
    'octo_document_can_undo',
    'octo_document_can_redo',
    'octo_document_end_step',
    'octo_document_equals',
    'octo_info_version',
    'octo_info_free',
  ]);

  assert.deepEqual(document.layers(), layers);
  assert.deepEqual(document.composite(0).slice(), picture);
  // The ids that failed calls took are gone, so the files differ and the documents do not.
  const read = readOcto(saved, { allowDraft: true });
  assert.ok(document.equals(read.document));
  assert.deepEqual(writeOcto(painting, past.info), recorded);
  for (const used of [document, info, painting, past.info, read.document, read.info]) used.free();
});

test('editor calls without enough memory throw out-of-memory and change nothing', () => {
  const { Editor } = editors;
  const SIDE = 512;
  const FRAMES = 300;
  const long = 'n'.repeat(60000);
  const source = editors.Document.withPalette(SIDE, SIDE, PALETTE, 0);
  const group = source.addLayer(long, 'group');
  const rgba = source.addLayer('rgba', 'rgba', { inside: group });
  const indexed = source.addLayer('indexed', 'indexed');
  for (let i = 1; i < FRAMES; i++) source.addFrame();
  for (let i = 0; i < 400; i++) source.addLayer(`layer ${i}`, 'indexed', { above: group });
  // Every other pixel is index 1, the worst selection for the wand.
  const dither = { width: SIDE, height: SIDE, data: new Uint8Array(SIDE * SIDE) };
  for (let i = 0; i < dither.data.length; i++) dither.data[i] = (i + Math.floor(i / SIDE)) % 2;
  source.writeIndexed(indexed, 0, 0, 0, dither);
  source.writeRgba(rgba, 0, 0, 0, pixels(256, 256, 4));
  const saved = editors.writeOcto(source);
  const editor = Editor.open(source);
  editor.setActiveLayer(indexed);
  editor.setColor({ kind: 'indexed', index: 3 });
  const picture = editor.composite(0).slice();
  const layers = editor.layers();

  // Runs a call that is one step and takes it back, over as many tries as that needs.
  let undo = false;
  const step = (call) => () => {
    if (!undo) {
      try {
        call();
      } finally {
        undo = editor.canUndo;
      }
      assert.ok(undo);
    }
    editor.undo();
    undo = false;
  };
  // Runs a stroke and takes it back. A move or lift that throws keeps the stroke, and the next
  // try goes on with the same event.
  const stroke = (tool, points, during = undefined) => {
    let next = 0;
    return () => {
      const last = points.length - 1;
      if (next === 0) {
        editor.setTool(tool);
        editor.pointerDown(...points[0]);
        next = 1;
      }
      for (; next <= last; next++) editor.pointerMove(...points[next]);
      during?.();
      if (next === last + 1) {
        editor.pointerUp(...points[last]);
        next += 1;
      }
      while (editor.canUndo) editor.undo();
      next = 0;
    };
  };
  const drag = [[3, 5], [500, 400], [400, 500]];

  // Edits that wait for the stroke. Each one that fails is reported once.
  const COUNT = 300;
  let waiting = [];
  const queue = () => {
    if (waiting === null) {
      while (editor.canUndo) editor.undo();
      waiting = [];
      return;
    }
    if (waiting.length === 0 && !editor.inStroke) {
      editor.setTool({ kind: 'pencil' });
      editor.pointerDown(1, 1);
    }
    while (waiting.length < COUNT) waiting.push(editor.addFrame(0).edit);
    const count = editor.frameCount;
    const { failed } = editor.pointerUp(9, 9);
    assert.equal(editor.queuedEdits, 0);
    assert.equal(editor.frameCount, count + COUNT - failed.length);
    assert.ok(failed.every(({ edit }) => waiting.includes(edit)));
    for (const { error } of failed) assert.ok(says('out-of-memory')(error), `${error}`);
    waiting = null;
    if (failed.length > 0) throw failed[0].error;
    queue();
  };

  const calls = {
    octo_editor_new: () => {
      const document = editors.Document.create(9, 9);
      try {
        return Editor.open(document);
      } finally {
        document.free();
      }
    },
    octo_editor_into_document: () => {
      const opened = Editor.open(editors.Document.create(9, 9));
      try {
        return opened.close();
      } finally {
        opened.free();
      }
    },
    octo_editor_start_recording: () => {
      const info = editors.OctoInfo.create();
      try {
        editor.startRecording(info, { software: long });
        editor.stopRecording();
      } finally {
        info.free();
      }
    },
    octo_editor_set_tool: () => void editor.setTool({ kind: 'fill' }),
    octo_editor_set_color: () => void editor.setColor({ kind: 'indexed', index: 3 }),
    octo_editor_set_layer: () => void editor.setActiveLayer(indexed),
    octo_editor_set_frame: () => void editor.setActiveFrame(0),
    octo_editor_set_history_limit: () => void editor.setHistoryLimit(1000),
    octo_editor_add_layer: step(() => editor.addLayer(long, 'rgba')),
    'octo_document_add_frame waiting': queue,
    'octo_editor_pointer pencil': stroke({ kind: 'pencil', pixelPerfect: true }, drag),
    'octo_editor_pointer eraser': stroke({ kind: 'eraser' }, drag),
    'octo_editor_pointer line': stroke({ kind: 'line' }, drag),
    'octo_editor_pointer rectangle': stroke({ kind: 'rectangle' }, drag),
    'octo_editor_pointer ellipse': stroke({ kind: 'ellipse' }, drag),
    'octo_editor_pointer filled ellipse': stroke({ kind: 'ellipse', filled: true }, drag),
    'octo_editor_pointer fill': stroke({ kind: 'fill', contiguous: false }, [[1, 0]]),
    'octo_editor_pointer select': stroke({ kind: 'select', shape: 'ellipse' }, drag),
    'octo_editor_pointer lasso': stroke({ kind: 'select', shape: 'lasso' }, [...drag, [3, 5], [7, 400]]),
    'octo_editor_pointer wand': stroke({ kind: 'magic-wand', contiguous: false }, [[1, 0]]),
    'octo_editor_pointer waiting edits': stroke({ kind: 'line' }, drag, () => {
      if (editor.queuedEdits === 0 && editor.inStroke) editor.writeRgba(rgba, 1, 0, 0, pixels(200, 200, 4));
    }),
    'octo_editor_command select all': step(() => editor.selectAll()),
    'octo_editor_command clear': step(() => editor.clear()),
    'octo_document_write_rgba': step(() => editor.writeRgba(rgba, 0, 0, 0, pixels(200, 256, 4))),
    'octo_document_rename_layer': step(() => editor.renameLayer(rgba, long)),
    'octo_document_remove_layer': step(() => editor.removeLayer(group)),
    'octo_document_add_frame': step(() => editor.addFrame(0)),
    'octo_document_set_palette': step(() => editor.setPalette(PALETTE.slice().reverse())),
    'octo_document_resize_canvas': step(() => editor.resizeCanvas(300, 300, 1, 1)),
    octo_document_redo: step(() => {
      if (!editor.canRedo) editor.removeLayer(group);
      else editor.redo();
    }),
    octo_write: () => void editors.writeOcto(editor),
  };
  // The other functions are those of the document entry, and work on a document in the same way.
  const module = new WebAssembly.Module(limited(FILES.editor, PAGES));
  const shared = WebAssembly.Module.exports(module)
    .map(({ name }) => name)
    .filter((name) => name.startsWith('octo_') && !name.startsWith('octo_editor_'));
  // The next test is about saving a log.
  const other = ['state', 'tool', 'outline', 'mask', 'recording', 'stop_recording', 'add_delay'].map(
    (name) => `octo_editor_${name}`,
  );
  sweepAll('editor', calls, [...shared, ...other]);

  // With a selection of every other pixel.
  const reset = () => {
    editor.setTool({ kind: 'magic-wand', contiguous: false });
    editor.pointerDown(1, 0);
    editor.pointerUp(1, 0);
  };
  reset();
  const mask = editor.selectionMask().slice();
  const pick = { kind: 'select', shape: 'rectangle' };
  for (const [name, call] of Object.entries({
    mask: () => void editor.selectionMask(),
    invert: () => {
      editor.invertSelection();
    },
    deselect: () => {
      editor.deselect();
    },
    'select in it': () => {
      if (editor.inStroke) editor.cancel();
      editor.setTool(pick);
      editor.pointerDown(0, 0);
      editor.pointerUp(9, 9);
    },
    'fill in it': () => {
      if (editor.inStroke) editor.cancel();
      editor.setTool({ kind: 'rectangle', filled: true });
      editor.pointerDown(0, 0);
      editor.pointerUp(200, 200);
    },
  })) {
    assert.ok(sweep('editor', name, call) > 0, `${name} fits in every free block`);
    while (editor.canUndo) editor.undo();
    reset();
    assert.deepEqual(editor.selectionMask().slice(), mask, name);
  }
  // One loop per pixel of a part of it.
  editor.setTool({ ...pick, mode: 'intersect' });
  editor.pointerDown(0, 0);
  editor.pointerUp(127, 127);
  assert.equal(editor.selectionOutline().length, (128 * 128) / 2 * 9);
  assert.ok(sweep('editor', 'outline', () => void editor.selectionOutline()) > 0);
  while (editor.canUndo) editor.undo();

  assert.deepEqual(editor.layers(), layers);
  assert.deepEqual(editor.composite(0).slice(), picture);
  const { document, info } = editors.readOcto(saved, { allowDraft: true });
  assert.ok(editor.equals(document));
  for (const used of [editor, document, info]) used.free();
});

// Edits, strokes and saves while the free memory goes up and down by a few KiB, and a picture of
// what must be there. Whatever happens to the log, the drawing is right and every file reads.
test('a recording with little memory never harms the drawing or a file', () => {
  const SIDE = 64;
  const FRAMES = 40;
  const { Document, Editor, OctoInfo } = editors;
  const source = Document.create(SIDE, SIDE, 'rgba');
  const layer = source.addLayer('a');
  for (let i = 1; i < FRAMES; i++) source.addFrame();
  const editor = Editor.open(source);
  const info = OctoInfo.create();
  assert.equal(editor.startRecording(info), null);
  editor.setTool({ kind: 'rectangle', filled: true });

  let seed = 7;
  const random = (limit) => {
    seed = (seed * 48271) % 2147483647;
    return seed % limit;
  };
  let expected = new Uint8ClampedArray(SIDE * SIDE * 4);
  let last = null;
  const count = { failed: 0, behind: 0, gap: 0, saved: 0, unsaved: 0 };
  // Returns whether the call had enough memory.
  const works = (call) => {
    try {
      const trouble = call()?.logTrouble ?? null;
      if (trouble !== null) count[trouble] += 1;
      return true;
    } catch (error) {
      assert.ok(says('out-of-memory')(error), `${error}`);
      count.failed += 1;
      return false;
    }
  };
  const paint = (x, y, width, height, pixel) => {
    const next = expected.slice();
    for (let row = y; row < y + height; row++) {
      for (let column = x; column < x + width; column++) next.set(pixel(row, column), (row * SIDE + column) * 4);
    }
    return next;
  };
  const same = (document) => Buffer.from(document.composite(0)).equals(Buffer.from(expected));
  const check = (bytes) => {
    const { document, info: read } = documents.readOcto(bytes, { allowDraft: true });
    assert.ok(same(document));
    document.free();
    read.free();
    assert.ok(!steps(bytes).includes('gap') || editor.recording.behind);
  };

  for (let round = 0; round < 12; round++) {
    const fillers = fill('editor', PAGE / 4).flat().reverse();
    for (let turn = 0; turn < 100; turn++) {
      // Up to 3 KiB more in small blocks, then up to 48 KiB, and now and then full again.
      for (let i = random(4); i > 0; i--) fillers.pop()?.free();
      if (random(30) === 0) fillers.push(...fill('editor', PAGE / 4).flat().reverse());
      const [x, y] = [random(SIDE), random(SIDE)];
      const [width, height] = [1 + random(SIDE - x), 1 + random(SIDE - y)];
      const kind = random(8);
      if (kind < 3) {
        const data = Uint8Array.from({ length: width * height * 4 }, (_, i) => (i % 4 === 3 ? 255 : random(256)));
        const next = paint(x, y, width, height, (row, column) => {
          const at = ((row - y) * width + column - x) * 4;
          return data.subarray(at, at + 4);
        });
        if (works(() => editor.writeRgba(layer, 0, x, y, { width, height, data }))) {
          [last, expected] = [expected, next];
        }
      } else if (kind < 6) {
        const [r, g, b] = [random(256), random(256), random(256)];
        const next = paint(x, y, width, height, () => [r, g, b, 255]);
        const [right, bottom] = [x + width - 1, y + height - 1];
        const drawn =
          works(() => editor.setColor({ kind: 'rgba', r, g, b, a: 255 })) &&
          works(() => editor.pointerDown(x, y)) &&
          works(() => editor.pointerMove(right, bottom)) &&
          works(() => editor.pointerUp(right, bottom));
        if (drawn) [last, expected] = [expected, next];
        else while (editor.inStroke && !works(() => editor.cancel())) fillers.pop().free();
      } else if (kind === 6 && last !== null) {
        if (works(() => editor.undo())) [last, expected] = [null, last];
      } else {
        let bytes = null;
        if (works(() => void (bytes = editors.writeOcto(editor)))) {
          count.saved += 1;
          check(bytes);
        } else {
          count.unsaved += 1;
        }
      }
    }
    for (const filler of fillers) filler.free();
    assert.ok(same(editor));
    const bytes = editors.writeOcto(editor);
    assert.equal(editor.recording.behind, false);
    assert.equal(editor.recording.restarts, 0);
    check(bytes);
  }
  for (const [name, times] of Object.entries(count)) {
    // Memory alone gives no gap: the log catches up.
    if (name !== 'gap') assert.ok(times > 0, `${name}: ${JSON.stringify(count)}`);
  }
  assert.equal(editor.recording.gaps, 0);
  const document = editor.close();
  assert.ok(same(document));
  document.free();
  info.free();
});

// Steps wait for a save to compress them, which takes much memory for a small drawing.
test('a save of a recording without enough memory loses no step', () => {
  const SIDE = 64;
  const { Document, Editor, OctoInfo } = editors;
  for (const block of [512, 1024, 4096]) {
    const document = Document.create(SIDE, SIDE, 'rgba');
    const layer = document.addLayer('a');
    const editor = Editor.open(document);
    const info = OctoInfo.create();
    editor.startRecording(info);
    let seed = 7;
    const data = new Uint8ClampedArray(SIDE * SIDE * 4);
    for (let round = 0; round < 12; round++) {
      for (let i = 0; i < data.length; i++) {
        seed = (seed * 48271) % 2147483647;
        data[i] = i % 4 === 3 ? 255 : seed % 256;
      }
      editor.writeRgba(layer, 0, 0, 0, { width: SIDE, height: SIDE, data });
    }
    const fillers = fill('editor', block).flat().reverse();
    let failed = 0;
    for (;;) {
      let bytes = null;
      try {
        bytes = editors.writeOcto(editor);
      } catch (error) {
        assert.ok(says('out-of-memory')(error), `${error}`);
        failed += 1;
      }
      if (bytes !== null) {
        const read = documents.readOcto(bytes, { allowDraft: true });
        assert.deepEqual(read.document.composite(0).slice(), data);
        read.document.free();
        read.info.free();
        // A file lacks something only if the page hears it.
        if (!editor.recording.behind) {
          assert.deepEqual(steps(bytes), Array(12).fill('script'));
          break;
        }
      }
      fillers.pop().free();
    }
    assert.ok(failed > 0);
    for (const filler of fillers) filler.free();
    assert.deepEqual(editor.recording, { behind: false, lost: false, gaps: 0, restarts: 0 });
    editor.free();
    info.free();
  }
});

// The log goes with the editor, so these calls work only once it is whole in the info.
test('the end of a recording without enough memory loses no step', () => {
  const { Document, Editor, OctoInfo } = editors;
  const calls = {
    close: (editor) => editor.close(),
    stopRecording: (editor) => {
      assert.equal(editor.stopRecording(), null);
      return editor.close();
    },
  };
  for (const [name, end] of Object.entries(calls)) {
    for (const [side, block] of [[16, 256], [64, 512], [64, 4096], [200, 1024]]) {
      const editor = Editor.open(Document.create(side, side, 'rgba'));
      const { layer } = editor.addLayer('a');
      const info = OctoInfo.create();
      editor.startRecording(info);
      let seed = 7;
      for (let round = 0; round < 10; round++) {
        const data = Uint8Array.from({ length: side * side * 4 }, () => (seed = (seed * 48271) % 2147483647) & 0xff);
        editor.writeRgba(layer, 0, 0, 0, { width: side, height: side, data });
      }
      const fillers = fill('editor', block).flat().reverse();
      let document = null;
      let failed = 0;
      while (document === null) {
        try {
          document = end(editor);
        } catch (error) {
          assert.ok(says('out-of-memory')(error), `${error}`);
          failed += 1;
          // The editor records on.
          assert.notEqual(editor.recording, null);
          fillers.pop().free();
        }
      }
      assert.ok(failed > 0);
      for (const filler of fillers) filler.free();
      const what = `${name}, ${side} pixels, blocks of ${block}`;
      assert.deepEqual(steps(editors.writeOcto(document, info)), Array(10).fill('script'), what);
      document.free();
      info.free();
    }
  }
});

test('the state of an editor can be read when the memory is full', () => {
  const { Document, Editor } = editors;
  const editor = Editor.open(Document.create(4, 4, 'rgba'));
  const { layer } = editor.addLayer('a');
  editor.selectAll();
  editor.setTool({ kind: 'line' });
  const info = editors.OctoInfo.create();
  editor.startRecording(info);
  editor.pointerDown(0, 0);
  const fillers = fill('editor', PAGE).flat();
  assert.throws(() => editor.setOpacity(layer, 1), says('out-of-memory'));
  assert.equal(editor.inStroke, true);
  assert.equal(editor.queuedEdits, 0);
  assert.equal(editor.activeLayer, layer);
  assert.equal(editor.activeFrame, 0);
  assert.deepEqual(editor.tool, { kind: 'line' });
  assert.deepEqual(editor.color, editor.colors.rgba);
  assert.equal(editor.historyLimit, 50);
  assert.deepEqual(editor.selectionBounds, { x: 0, y: 0, width: 4, height: 4 });
  assert.deepEqual(editor.recording, { behind: false, lost: false, gaps: 0, restarts: 0 });
  editor.addDelay(1);
  for (const filler of fillers) filler.free();
  editor.cancel();
  editor.free();
  info.free();
});

// Makes the module crash inside `call`: calls it deeper and deeper on the stack until the
// stack ends in the middle of the engine. That is the one way left to stop it halfway. `look`
// is any call that works on a sound module. Returns the error of the crash.
function crash(call, look) {
  const dive = (depth) => (depth === 0 ? call() : dive(depth - 1));
  const dead = () => {
    try {
      look();
      return false;
    } catch (error) {
      assert.ok(says('crashed')(error), `${error}`);
      return true;
    }
  };
  // The frames of a function get smaller when the runtime compiles it again, so one search can
  // miss the place.
  for (let round = 0; round < 20; round++) {
    let works = 0;
    let fails = 100000;
    while (fails - works > 1) {
      const depth = Math.floor((works + fails) / 2);
      try {
        dive(depth);
        works = depth;
      } catch (error) {
        assert.ok(error instanceof RangeError, `${error}`);
        if (dead()) return error;
        fails = depth;
      }
    }
  }
  throw new Error('the module did not crash');
}

test('after a crash every call says to start the module again', async () => {
  const canvas = noise(64, 64);
  const last = Canvas.create(1, 1, PALETTE);
  crash(() => canvas.encodePng(), () => canvas.width);
  const image = { width: 1, height: 1, data: [0, 0, 0, 255] };
  const calls = [
    () => canvas.width,
    () => last.get(0, 0),
    () => canvas.apply([0, 0, 1]),
    () => canvas.pixels(),
    () => canvas.palette(),
    () => canvas.encodePng(),
    () => canvas.progress(last, 0, 0),
    () => canvas.fixOrphanPixels([0, 0]),
    () => Canvas.create(1, 1, PALETTE),
    () => lib.decodePng(new Uint8Array(8)),
    () => lib.mask(1, 1, 'full'),
    () => lib.line(0, 0, 1, 1),
    () => lib.readPalette('ffffff'),
    () => lib.semiTransparentPixels(image),
  ];
  for (const call of calls) assert.throws(call, says('crashed'));
  assert.throws(calls[0], /await init\(\)/);
  // There is nothing left to free, and code that cleans up must not fail.
  last.free();

  // init() needs no source, because a Response, for example, can be read only once. Until the
  // module is there, calls keep saying what happened.
  const loading = lib.init();
  assert.equal(lib.init(), loading);
  for (const call of calls) assert.throws(call, says('crashed'));
  await loading;
  assert.equal(lib.init(), loading);
  const fresh = Canvas.create(2, 1, PALETTE);
  fresh.apply([1, 0, 3]);
  // The old canvas has the handle of the new one, but is not it.
  for (const call of [() => canvas.get(1, 0), () => fresh.progress(canvas, 0, 0), () => canvas.progress(fresh, 0, 0)]) {
    assert.throws(call, says('invalid-handle'));
  }
  canvas.free();
  assert.equal(fresh.get(1, 0), 3);
  fresh.free();
});

test('calls keep the crashed code when the module cannot start again', async () => {
  const canvas = noise(64, 64);
  crash(() => canvas.encodePng(), () => canvas.width);
  const { instantiate } = WebAssembly;
  WebAssembly.instantiate = async () => {
    throw new WebAssembly.RuntimeError('no memory');
  };
  try {
    await assert.rejects(lib.init(), /no memory/);
  } finally {
    WebAssembly.instantiate = instantiate;
  }
  assert.throws(() => canvas.width, says('crashed'));
  assert.throws(() => lib.mask(1, 1, 'full'), says('crashed'));
  await lib.init();
  assert.throws(() => canvas.width, says('invalid-handle'));
  assert.equal(lib.mask(1, 1, 'full').length, 1);
});

test('after a crash the document entry says so too', async () => {
  const saved = writeOcto(Document.create(1, 1));
  const { document: other, info } = readOcto(saved, { allowDraft: true });
  const document = Document.create(4, 4, 'rgba');
  document.addLayer('a');
  crash(() => writeOcto(document), () => document.width);
  for (const call of [
    () => document.width,
    () => document.layers(),
    () => document.addLayer('a'),
    () => document.composite(),
    () => document.undo(),
    () => document.equals(other),
    () => Document.create(1, 1),
    () => readOcto(saved, { allowDraft: true }),
    () => writeOcto(document),
    () => info.version,
  ]) {
    assert.throws(call, says('crashed'));
  }
  other.free();
  info.free();

  await documents.init();
  const fresh = Document.create(1, 1);
  const read = readOcto(saved, { allowDraft: true });
  for (const call of [() => document.width, () => fresh.equals(document), () => info.version, () => writeOcto(fresh, info)]) {
    assert.throws(call, says('invalid-handle'));
  }
  document.free();
  assert.ok(fresh.equals(read.document));
});

test('a crash inside a step throws the error of the crash', async () => {
  const document = Document.create(4, 4, 'rgba');
  document.addLayer('a');
  let error;
  const step = () =>
    document.step(() => {
      error = crash(() => writeOcto(document), () => document.width);
      throw error;
    });
  assert.throws(step, (thrown) => thrown === error);
  assert.throws(() => document.step(() => {}), says('crashed'));
  await documents.init();
  assert.equal(Document.create(3, 1).width, 3);
});

test('writing a large image without enough memory throws out-of-memory', () => {
  // An image above 256 pixels is stored in tiles, each compressed on its own. The test before
  // this one started a new module: a sweep leaves the memory in pieces, and that can hide a
  // missing check.
  const document = Document.create(1024, 1024, 'rgba');
  const data = new Uint8Array(4 << 20).fill(255);
  document.writeRgba(document.addLayer('tiles', 'rgba'), 0, 0, 0, { width: 1024, height: 1024, data });
  assert.ok(sweep('document', 'octo_write tiles', () => void writeOcto(document), 4096) > 0);
  document.free();
});

test('reading much metadata without enough memory throws out-of-memory', () => {
  const file = crowdedV1(1500);
  const read = () => {
    const { document, info } = readOcto(file);
    document.free();
    info.free();
  };
  assert.ok(sweep('document', 'octo_read version 1 with much metadata', read) > 0);
});

test('after a crash the editor entry says so too, and starts again', async () => {
  const { Document, Editor } = editors;
  const editor = Editor.open(Document.create(4, 4, 'rgba'));
  editor.addLayer('a');
  const info = editors.OctoInfo.create();
  editor.startRecording(info);
  editor.pointerDown(0, 0);
  editor.addFrame();
  crash(() => editor.resizeCanvas(5, 5), () => editor.width);
  for (const call of [
    () => editor.inStroke,
    () => editor.pointerUp(1, 1),
    () => editor.cancel(),
    () => editor.tool,
    () => editor.setTool({ kind: 'line' }),
    () => editor.selectionOutline(),
    () => editor.selectionMask({ x: 0, y: 0, width: 1, height: 1 }),
    () => editor.setHistoryLimit(1),
    () => editor.startRecording(info),
    () => editor.stopRecording(),
    () => editor.recording,
    () => editor.addDelay(1),
    () => editors.writeOcto(editor, info),
    () => editors.OctoInfo.create(),
    () => editor.close(),
    () => Document.create(1, 1),
  ]) {
    assert.throws(call, says('crashed'));
  }
  // The other entries go on.
  documents.Document.create(1, 1).free();
  await editors.init();
  const fresh = Editor.open(Document.create(1, 1));
  assert.throws(() => editor.pointerUp(1, 1), says('invalid-handle'));
  assert.throws(() => editor.close(), says('invalid-handle'));
  editor.free();
  assert.equal(fresh.width, 1);
  fresh.free();
});
