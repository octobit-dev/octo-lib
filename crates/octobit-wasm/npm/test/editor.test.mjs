// Tests of @octobit-dev/lib/editor through its JavaScript API. Build first:
//
//   node crates/octobit-wasm/build.mjs
//   node --test 'crates/octobit-wasm/npm/test/*.test.mjs'
//
// The Rust tests in src/state/editor.rs compare long random sequences of calls with the editor.

import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import { Worker } from 'node:worker_threads';
import { crc32, gzipSync } from 'node:zlib';

import { Canvas, OctoError as MainOctoError, init as initMain } from '../index.js';
import * as documents from '../document.js';
import { Document, Editor, OctoError, OctoInfo, init, readOcto, writeOcto } from '../editor.js';
import { history, steps } from './history.mjs';

const npm = new URL('../', import.meta.url);
const octo = (name) => new Uint8Array(readFileSync(new URL(`../../../../tests/octo/${name}`, import.meta.url)));
const draft = { allowDraft: true };

const PALETTE = [0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255];
const RED = [255, 0, 0, 255];
const EMPTY = [0, 0, 0, 0];

before(async () => {
  await init(readFileSync(new URL('octobit-editor.wasm', npm)));
  await documents.init(readFileSync(new URL('octobit-document.wasm', npm)));
  await initMain(readFileSync(new URL('octobit.wasm', npm)));
});

function throwsCode(call, code) {
  assert.throws(call, (error) => error instanceof OctoError && error.code === code, code);
}

// An editor over an indexed 8x8 document of three colors with one layer, drawing in red.
function open(width = 8, height = 8) {
  const document = Document.withPalette(width, height, PALETTE, 0);
  const ink = document.addLayer('ink');
  const editor = Editor.open(document);
  editor.setColor({ kind: 'indexed', index: 1 });
  return { editor, ink };
}

// The picture of the active frame as rows of palette-like characters: . for empty, # for red
// and o for anything else.
function picture(editor) {
  const pixels = editor.composite(editor.activeFrame);
  const rows = [];
  for (let y = 0; y < editor.height; y++) {
    let row = '';
    for (let x = 0; x < editor.width; x++) {
      const pixel = String(pixels.subarray((y * editor.width + x) * 4, (y * editor.width + x) * 4 + 4));
      row += pixel === String(EMPTY) ? '.' : pixel === String(RED) ? '#' : 'o';
    }
    rows.push(row);
  }
  return rows;
}

// The selected pixels as rows, x for selected ones.
function selected(editor) {
  const mask = editor.selectionMask();
  return Array.from({ length: editor.height }, (_, y) =>
    Array.from(mask.subarray(y * editor.width, (y + 1) * editor.width), (on) => (on ? 'x' : '.')).join(''),
  );
}

function drag(editor, ...points) {
  const last = points.at(-1);
  editor.pointerDown(...points[0]);
  for (const point of points.slice(1)) editor.pointerMove(...point);
  return editor.pointerUp(...last);
}

const NOTHING = {
  redraw: null,
  changes: [],
  selection: false,
  history: false,
  tool: false,
  activeLayer: false,
  activeFrame: false,
  color: false,
  canUndo: false,
  canRedo: false,
  failed: [],
  logTrouble: null,
};

test('a pencil stroke is one undo step and says what to draw again', () => {
  const { editor, ink } = open();
  const down = editor.pointerDown(1, 1);
  assert.deepEqual(down.redraw, { x: 1, y: 1, width: 1, height: 1 });
  assert.equal(down.history, false);
  assert.ok(editor.inStroke);
  assert.deepEqual(editor.pointerMove(1, 1), NOTHING);
  assert.deepEqual(editor.pointerMove(4, 1), {
    ...NOTHING,
    redraw: { x: 2, y: 1, width: 3, height: 1 },
    changes: [
      { kind: 'cel', layer: ink, frame: 0 }, // it grew
      { kind: 'pixels', layer: ink, frame: 0, rect: { x: 2, y: 1, width: 3, height: 1 } },
    ],
  });
  const up = editor.pointerUp(4, 2);
  assert.deepEqual(up.redraw, { x: 4, y: 2, width: 1, height: 1 });
  assert.ok(up.history && up.canUndo && !up.canRedo && !editor.inStroke);
  assert.deepEqual(picture(editor).slice(0, 4), ['........', '.####...', '....#...', '........']);

  const undone = editor.undo();
  assert.deepEqual(undone.redraw, { x: 1, y: 1, width: 4, height: 2 });
  assert.ok(undone.history && !undone.canUndo && undone.canRedo);
  assert.ok(picture(editor).every((row) => row === '........'));
  editor.redo();
  assert.equal(picture(editor)[1], '.####...');
  assert.deepEqual(editor.composite(0, up.redraw), new Uint8ClampedArray(RED));
  // Without a stroke, moving and lifting the pointer do nothing.
  assert.deepEqual(editor.pointerMove(0, 0), { ...NOTHING, canUndo: true });
  assert.deepEqual(editor.pointerUp(0, 0), { ...NOTHING, canUndo: true });
  editor.free();
});

test('open a file, pick with the wand, clear, undo and save', () => {
  const { document, info } = readOcto(octo('layers.octo'), draft);
  const before = readOcto(octo('layers.octo'), draft);
  const editor = Editor.open(document);
  const layer = editor.layers().find(({ kind, children }) => kind === 'indexed' && children.length === 0);
  assert.ok(layer);
  editor.setActiveLayer(layer.id);
  editor.setTool({ kind: 'magic-wand', contiguous: false });
  const cel = editor.cel(layer.id, 0);
  const point = [Math.max(cel.x, 0), Math.max(cel.y, 0)];
  assert.ok(editor.pointerDown(...point).selection);
  assert.ok(editor.pointerUp(...point).history);
  assert.ok(editor.selectionBounds !== null);
  editor.clear();
  editor.undo();
  assert.ok(editor.selectionBounds !== null, 'the selection is a step of its own');
  assert.ok(editor.equals(before.document));

  const saved = writeOcto(editor, info);
  const read = readOcto(saved, draft);
  assert.ok(editor.equals(read.document) && read.document.equals(editor));
  // Closing gives the document back, and it writes the same bytes.
  const closed = editor.close();
  assert.ok(closed instanceof Document);
  assert.deepEqual(writeOcto(closed, info), saved);
  for (const object of [closed, info, before.document, before.info, read.document, read.info]) object.free();
});

test('edits of the program wait for the end of a stroke', () => {
  const { editor, ink } = open();
  editor.pointerDown(0, 0);
  const hide = editor.setVisible(ink, false);
  assert.ok(hide.queued);
  assert.deepEqual(hide, { ...NOTHING, edit: 0, queued: true });
  const image = { width: 1, height: 1, data: new Uint8Array([2]) };
  assert.equal(editor.writeIndexed(ink, 0, 7, 7, image).edit, 1);
  const bad = editor.writeIndexed(ink, 0, 9, 9, image);
  const named = editor.renameLayer(ink, 'wstęp');
  const gone = editor.renameLayer(99, 'gone');
  const unknown = editor.removeLayer(77);
  assert.equal(editor.queuedEdits, 6);
  assert.deepEqual([bad.edit, named.edit, gone.edit, unknown.edit], [2, 3, 4, 5]);
  assert.ok(editor.layer(ink).visible);

  const up = editor.pointerUp(2, 0);
  assert.equal(editor.queuedEdits, 0);
  assert.equal(editor.layer(ink).name, 'wstęp');
  assert.deepEqual(up.failed.map(({ edit, error }) => [edit, error.code]), [
    [bad.edit, 'out-of-bounds'],
    [gone.edit, 'unknown-layer'],
    [unknown.edit, 'unknown-layer'],
  ]);
  assert.ok(up.failed.every(({ error }) => error instanceof OctoError));
  assert.match(up.failed[1].error.message, /99/);
  assert.match(up.failed[2].error.message, /77/);
  assert.equal(up.failed[0].error.message, 'a pixel or rectangle lies outside the canvas');
  assert.equal(editor.activeLayer, ink);
  assert.ok(!editor.layer(ink).visible);
  // The stroke and three edits, each a step.
  let steps = 0;
  while (editor.canUndo) {
    editor.undo();
    steps += 1;
  }
  assert.equal(steps, 4);
  assert.deepEqual(editor.layers().map(({ name }) => name), ['ink']);

  // An edit whose stroke is cancelled still runs.
  editor.pointerDown(0, 0);
  editor.setOpacity(ink, 9);
  assert.ok(editor.cancel().history);
  assert.equal(editor.layer(ink).opacity, 9);
  assert.equal(editor.cel(ink, 0), null);
  editor.free();
});

test('an edit outside a stroke runs at once', () => {
  const { editor, ink } = open();
  const events = editor.setOpacity(ink, 7);
  assert.equal(events.queued, false);
  assert.deepEqual(events.changes, [{ kind: 'layer', layer: ink }]);
  assert.equal(editor.setOpacity(ink, 8).edit, 1);
  const added = editor.addLayer('three', undefined, { above: ink });
  assert.ok(added.activeLayer);
  assert.ok(!('edit' in added));
  assert.equal(editor.activeLayer, added.layer);
  assert.equal(editor.layer(added.layer).kind, 'indexed', 'the color mode is the default');
  editor.free();
});

test('a new name redraws the canvas and is no change of the active layer', () => {
  const { editor, ink } = open();
  const { redraw, changes, activeLayer } = editor.renameLayer(ink, 'line art');
  assert.deepEqual(redraw, { x: 0, y: 0, width: 8, height: 8 });
  assert.deepEqual(changes, [{ kind: 'layer', layer: ink }]);
  assert.equal(activeLayer, false);
  editor.free();
});

test('every tool takes every option and returns it', () => {
  const { editor } = open();
  const flags = [undefined, false, true];
  const near = [undefined, 'four', 'eight'];
  const modes = [undefined, 'replace', 'add', 'subtract', 'intersect'];
  const tools = [
    ...['pencil', 'eraser'].flatMap((kind) => flags.map((pixelPerfect) => ({ kind, pixelPerfect }))),
    { kind: 'line' },
    ...['rectangle', 'ellipse'].flatMap((kind) => flags.map((filled) => ({ kind, filled }))),
    ...flags.flatMap((contiguous) => near.map((connectivity) => ({ kind: 'fill', contiguous, connectivity }))),
    ...['rectangle', 'ellipse', 'lasso'].flatMap((shape) => modes.map((mode) => ({ kind: 'select', shape, mode }))),
    ...flags.flatMap((contiguous) =>
      near.flatMap((connectivity) => modes.map((mode) => ({ kind: 'magic-wand', contiguous, connectivity, mode }))),
    ),
  ];
  const defaults = {
    pixelPerfect: false,
    filled: false,
    contiguous: true,
    connectivity: 'four',
    mode: 'replace',
  };
  for (const tool of tools) {
    const events = editor.setTool(tool);
    assert.deepEqual(events, { ...NOTHING, tool: true, canUndo: editor.canUndo });
    const expected = Object.entries(tool).map(([key, value]) => [key, value ?? defaults[key]]);
    assert.deepEqual(editor.tool, Object.fromEntries(expected));
    drag(editor, [1, 1], [5, 4], [6, 6]);
  }
  assert.equal(tools.length, 6 + 1 + 6 + 9 + 15 + 45);
  editor.free();
  // The tool of a new editor is one that can be set.
  const { editor: fresh } = open();
  assert.deepEqual(fresh.tool, { kind: 'pencil', pixelPerfect: false });
  fresh.free();
});

test('the tools draw', () => {
  const cases = [
    [{ kind: 'pencil' }, [[0, 0], [1, 0], [1, 1]], ['##..', '.#..', '....', '....']],
    [{ kind: 'pencil', pixelPerfect: true }, [[0, 0], [1, 0], [1, 1]], ['#...', '.#..', '....', '....']],
    [{ kind: 'line' }, [[0, 0], [3, 3]], ['#...', '.#..', '..#.', '...#']],
    [{ kind: 'rectangle' }, [[0, 0], [2, 2]], ['###.', '#.#.', '###.', '....']],
    [{ kind: 'rectangle', filled: true }, [[0, 0], [2, 2]], ['###.', '###.', '###.', '....']],
    [{ kind: 'ellipse' }, [[0, 0], [3, 3]], ['.##.', '#..#', '#..#', '.##.']],
    [{ kind: 'ellipse', filled: true }, [[0, 0], [3, 3]], ['.##.', '####', '####', '.##.']],
    [{ kind: 'fill' }, [[2, 2]], ['####', '####', '####', '####']],
  ];
  for (const [tool, points, rows] of cases) {
    const { editor } = open(4, 4);
    editor.setTool(tool);
    drag(editor, ...points);
    assert.deepEqual(picture(editor), rows, JSON.stringify(tool));
    editor.setTool({ kind: 'eraser' });
    drag(editor, [0, 0], [3, 3]);
    assert.ok(picture(editor).every((row, i) => row[i] === '.'));
    editor.free();
  }
  // The keys held: a square, and from the center.
  const { editor } = open(8, 8);
  editor.setTool({ kind: 'rectangle', filled: true });
  editor.pointerDown(3, 3);
  editor.pointerUp(5, 4, { constrain: true, fromCenter: true });
  assert.deepEqual(picture(editor), ['........', ...Array(5).fill('.#####..'), '........', '........']);
  editor.undo();
  editor.pointerDown(3, 3);
  editor.pointerUp(5, 4, { constrain: true });
  assert.deepEqual(picture(editor).slice(2, 7), ['........', ...Array(3).fill('...###..'), '........']);
  editor.free();
});

test('selections', () => {
  const { editor } = open(4, 3);
  assert.equal(editor.selectionBounds, null);
  assert.deepEqual(editor.selectionOutline(), new Int32Array(0));
  assert.deepEqual(selected(editor), ['....', '....', '....']);
  const all = editor.selectAll();
  assert.ok(all.selection && all.history && all.redraw === null);
  assert.deepEqual(editor.selectionBounds, { x: 0, y: 0, width: 4, height: 3 });
  assert.deepEqual([...editor.selectionOutline()], [4, 0, 0, 4, 0, 4, 3, 0, 3]);
  editor.invertSelection();
  assert.equal(editor.selectionBounds, null);

  editor.setTool({ kind: 'select', shape: 'rectangle' });
  drag(editor, [0, 0], [0, 1]);
  editor.setTool({ kind: 'select', shape: 'rectangle', mode: 'add' });
  drag(editor, [2, 1], [3, 1]);
  assert.deepEqual(selected(editor), ['x...', 'x.xx', '....']);
  assert.deepEqual([...editor.selectionMask({ x: 1, y: 1, width: 3, height: 1 })], [0, 1, 1]);
  const outline = editor.selectionOutline();
  assert.ok(outline instanceof Int32Array);
  assert.equal(outline.length, 2 * 9);
  // One point too few for both loops.
  assert.equal(editor.selectionOutline(7), null);
  assert.equal(editor.selectionOutline(0), null);
  assert.deepEqual(editor.selectionOutline(8), outline);
  editor.invertSelection();
  assert.deepEqual(selected(editor), ['.xxx', '.x..', 'xxxx']);

  // Tools draw and clear erases inside it.
  editor.setTool({ kind: 'fill' });
  drag(editor, [3, 2]);
  assert.deepEqual(picture(editor), ['.###', '.#..', '####']);
  editor.setTool({ kind: 'select', shape: 'rectangle' });
  drag(editor, [0, 2], [1, 2]);
  editor.clear();
  assert.deepEqual(picture(editor), ['.###', '.#..', '..##']);
  // A click deselects.
  assert.ok(drag(editor, [0, 0]).selection);
  assert.equal(editor.selectionBounds, null);
  editor.selectAll();
  assert.ok(editor.deselect().selection);
  assert.equal(editor.deselect().selection, false);
  editor.clear();
  assert.ok(picture(editor).every((row) => row === '....'));

  // A resize keeps the selection, also outside the canvas.
  editor.selectAll();
  editor.resizeCanvas(2, 2, 0, 0);
  assert.deepEqual(editor.selectionBounds, { x: 0, y: 0, width: 4, height: 3 });
  assert.deepEqual(selected(editor), ['xx', 'xx']);
  // Also when the pixels move.
  editor.resizeCanvas(6, 6, 2, 2);
  assert.deepEqual(editor.selectionBounds, { x: 0, y: 0, width: 4, height: 3 });
  editor.free();
});

test('each shape selects its own pixels', () => {
  const rows = {
    rectangle: ['xxxxx', 'xxxxx', 'xxxxx', 'xxxxx', 'xxxxx'],
    ellipse: ['.xxx.', 'xxxxx', 'xxxxx', 'xxxxx', '.xxx.'],
    lasso: ['x....', 'xx...', 'xxx..', 'xxxx.', 'xxxxx'],
  };
  for (const [shape, expected] of Object.entries(rows)) {
    const { editor } = open(5, 5);
    editor.setTool({ kind: 'select', shape });
    drag(editor, [0, 0], [0, 4], [4, 4]);
    assert.deepEqual(selected(editor), expected, shape);
    editor.free();
  }
});

test('each selection mode combines in its own way', () => {
  const rows = {
    replace: ['.xx'],
    add: ['xxx'],
    subtract: ['x..'],
    intersect: ['.x.'],
  };
  for (const [mode, expected] of Object.entries(rows)) {
    const { editor } = open(3, 1);
    editor.setTool({ kind: 'select', shape: 'rectangle' });
    drag(editor, [0, 0], [1, 0]);
    editor.setTool({ kind: 'select', shape: 'rectangle', mode });
    drag(editor, [1, 0], [2, 0]);
    assert.deepEqual(selected(editor), expected, mode);
    editor.free();
  }
});

test('colors follow the layer', () => {
  const { editor, ink } = open();
  const rgba = { kind: 'rgba', r: 1, g: 2, b: 3, a: 254 };
  const other = editor.setColor(rgba);
  assert.ok(other.color);
  assert.deepEqual(editor.color, { kind: 'indexed', index: 1 });
  assert.deepEqual(editor.colors, { indexed: { kind: 'indexed', index: 1 }, rgba });
  assert.equal(editor.setColor(rgba).color, false);
  const { layer } = editor.addLayer('paint', 'rgba');
  assert.deepEqual(editor.color, rgba);
  drag(editor, [3, 2]);
  assert.deepEqual([...editor.celPixels(layer, 0)], [1, 2, 3, 254]);
  const back = editor.setActiveLayer(ink);
  assert.ok(back.activeLayer && back.color);
  const group = editor.addLayer('group', 'group', { above: ink });
  throwsCode(() => editor.pointerDown(0, 0), 'not-pixel-layer');
  assert.equal(editor.activeLayer, group.layer);
  editor.free();
});

test('frames', () => {
  const { editor } = open();
  editor.addFrame();
  drag(editor, [0, 0]);
  const events = editor.setActiveFrame(1);
  assert.ok(events.activeFrame);
  assert.deepEqual(events.redraw, { x: 0, y: 0, width: 8, height: 8 });
  drag(editor, [5, 5]);
  assert.equal(editor.activeFrame, 1);
  // The active frame moves, and the picture of frame 0 is not redrawn.
  assert.ok(editor.addFrame(0).activeFrame);
  assert.equal(editor.activeFrame, 2);
  assert.equal(picture(editor)[5], '.....#..');
  throwsCode(() => editor.setActiveFrame(3), 'frame-out-of-range');
  editor.free();
});

test('the history limit', () => {
  const { editor } = open();
  assert.equal(editor.historyLimit, 50);
  assert.deepEqual(editor.setHistoryLimit(2), NOTHING);
  assert.equal(editor.historyLimit, 2);
  for (const x of [0, 2, 4]) drag(editor, [x, 0]);
  editor.undo();
  editor.undo();
  assert.equal(editor.canUndo, false);
  assert.equal(picture(editor)[0], '#.......');
  drag(editor, [6, 6]);
  const none = editor.setHistoryLimit(0);
  assert.ok(none.history && !none.canUndo && !editor.canUndo);
  assert.equal(drag(editor, [6, 6]).canUndo, false);
  for (const limit of [-1, 1.5, 2 ** 32, '1', undefined]) {
    assert.throws(() => editor.setHistoryLimit(limit), RangeError);
  }
  assert.throws(() => (editor.historyLimit = 1), TypeError);
  editor.setHistoryLimit(0xffffffff);
  assert.equal(editor.historyLimit, 0xffffffff);
  editor.free();
});

test('the errors of the editor', () => {
  const { editor, ink } = open();
  editor.pointerDown(0, 0);
  for (const call of [
    () => editor.pointerDown(1, 1),
    () => editor.setTool({ kind: 'line' }),
    () => editor.undo(),
    () => editor.redo(),
    () => editor.selectAll(),
    () => editor.deselect(),
    () => editor.invertSelection(),
    () => editor.clear(),
    () => editor.addLayer('a'),
    () => editor.setHistoryLimit(1),
    () => editor.close(),
  ]) {
    throwsCode(call, 'stroke-in-progress');
  }
  assert.ok(editor.inStroke, 'the stroke goes on');
  editor.pointerUp(3, 0);
  assert.equal(picture(editor)[0], '####....');

  editor.setLocked(ink, true);
  throwsCode(() => editor.pointerDown(0, 0), 'locked');
  throwsCode(() => editor.clear(), 'locked');
  assert.ok(!editor.inStroke);
  editor.removeLayer(ink);
  assert.equal(editor.activeLayer, null);
  throwsCode(() => editor.pointerDown(0, 0), 'no-layer');
  throwsCode(() => editor.clear(), 'no-layer');
  assert.throws(() => editor.pointerDown(0, 0), /layer/);
  // A selection needs no layer.
  editor.setTool({ kind: 'select', shape: 'ellipse' });
  drag(editor, [0, 0], [3, 3]);
  assert.ok(editor.selectionBounds !== null);
  throwsCode(() => editor.setActiveLayer(ink), 'unknown-layer');
  throwsCode(() => editor.setColor({ kind: 'indexed', index: 3 }), 'index-out-of-palette');
  throwsCode(() => editor.selectionMask({ x: 0, y: 0, width: 0, height: 1 }), 'out-of-bounds');
  throwsCode(() => editor.selectionMask({ x: 1, y: 0, width: 8, height: 1 }), 'out-of-bounds');
  editor.free();
  const opaque = Editor.open(Document.withPalette(2, 2, PALETTE, null));
  opaque.addLayer('ink');
  opaque.setTool({ kind: 'eraser' });
  throwsCode(() => opaque.pointerDown(0, 0), 'no-transparent-index');
  assert.ok(!opaque.inStroke);
  opaque.free();
  // Only a bug in the editor gives this one.
  assert.equal(new OctoError(-25).code, 'interrupted');
});

test('saving during a stroke throws, with every option', () => {
  const { document, info } = readOcto(octo('history.octo'), draft);
  const editor = Editor.open(document);
  const { layer } = editor.addLayer('new', 'rgba');
  editor.pointerDown(0, 0);
  for (const [used, options] of [
    [undefined, undefined],
    [info, undefined],
    [null, { history: false }],
    [info, { history: true }],
    [info, { history: false }],
  ]) {
    throwsCode(() => writeOcto(editor, used, options), 'stroke-in-progress');
  }
  editor.pointerUp(1, 0);
  const saved = readOcto(writeOcto(editor, info), draft);
  assert.ok(saved.document.equals(editor));
  assert.ok(saved.document.cel(layer, 0) !== null);
  // The info is still the caller's.
  assert.equal(info.version, 2);
  editor.free();
  assert.equal(info.version, 2);
  for (const object of [info, saved.document, saved.info]) object.free();
});

test('arguments of the wrong form throw RangeError, also for edits that would wait', () => {
  const { editor, ink } = open();
  const wrong = () => {
    const image = { width: 1, height: 1, data: new Uint8Array([1]) };
    for (const value of [1.5, NaN, Infinity, 2 ** 31, -(2 ** 31) - 1, '1', null, undefined]) {
      for (const event of ['pointerDown', 'pointerMove', 'pointerUp']) {
        assert.throws(() => editor[event](value, 0), RangeError, `${event} ${value}`);
        assert.throws(() => editor[event](0, value), RangeError, `${event} ${value}`);
      }
    }
    for (const value of [-1, 1.5, 2 ** 32, 2 ** 32 + ink, NaN, String(ink), null]) {
      for (const call of [
        () => editor.setActiveLayer(value),
        () => editor.setActiveFrame(value),
        () => editor.removeLayer(value),
        () => editor.setVisible(value, true),
        () => editor.addFrame(value),
        () => editor.moveFrame(value, 0),
        () => editor.writeIndexed(value, 0, 0, 0, image),
        () => editor.writeIndexed(ink, 0, value, 0, image),
        () => editor.moveLayer(ink, { above: value }),
        () => editor.addLayer('a', 'rgba', { inside: value }),
        () => editor.selectionOutline(value),
        () => editor.selectionMask({ x: value, y: 0, width: 1, height: 1 }),
        () => editor.setColor({ kind: 'rgba', r: value, g: 0, b: 0, a: 0 }),
      ]) {
        assert.throws(call, RangeError, `${call} ${value}`);
      }
    }
    for (const call of [
      ...[true, false, 'shift', 0, NaN, 1n, Symbol('shift'), () => {}].flatMap((modifiers) => [
        () => editor.pointerDown(0, 0, modifiers),
        () => editor.pointerMove(0, 0, modifiers),
        () => editor.pointerUp(0, 0, modifiers),
      ]),
      () => editor.pointerMove(0, 0, { constrain: 1 }),
      () => editor.pointerMove(0, 0, { fromCenter: 'yes' }),
      () => editor.setColor({ kind: 'rgba', r: 0, g: 0, b: 0 }),
      () => editor.setColor({ kind: 'indexed', index: 256 }),
      () => editor.setColor({ kind: 'rgb', r: 0, g: 0, b: 0, a: 0 }),
      () => editor.setColor(undefined),
      () => editor.setColor(1),
      () => editor.setTool('pencil'),
      () => editor.setTool({ kind: 'brush' }),
      () => editor.setTool({ kind: 'toString' }),
      () => editor.setTool({}),
      () => editor.setTool(null),
      () => editor.setTool({ kind: 'select' }),
      () => editor.setTool({ kind: 'select', shape: 'circle' }),
      () => editor.setTool({ kind: 'select', shape: 'lasso', mode: 1 }),
      () => editor.setTool({ kind: 'pencil', pixelPerfect: 1 }),
      () => editor.setTool({ kind: 'fill', connectivity: 8 }),
      () => editor.setTool({ kind: 'fill', contiguous: null }),
      () => editor.setOpacity(ink, 256),
      () => editor.setVisible(ink, 1),
      () => editor.setBlendMode(ink, 'burn'),
      () => editor.resizeCanvas(4, 4, 2 ** 31),
      () => editor.writeIndexed(ink, 0, 0, 0, { width: 2, height: 1, data: [1] }),
      () => editor.addLayer('a', 'text'),
      () => editor.moveLayer(ink, { above: ink, below: ink }),
    ]) {
      assert.throws(call, RangeError, `${call}`);
    }
  };
  wrong();
  assert.equal(editor.canUndo, false);
  editor.pointerDown(0, 0);
  wrong();
  assert.equal(editor.queuedEdits, 0);
  assert.ok(editor.inStroke);
  // The largest coordinates are fine, and so are no modifiers.
  editor.pointerMove(0x7fffffff, 0, null);
  editor.pointerUp(-0x80000000, 0);
  assert.equal(picture(editor)[0], '########');
  editor.free();
});

test('an editor and its document are gone after open, close and free', () => {
  const document = Document.create(4, 4);
  document.addLayer('a');
  const editor = Editor.open(document);
  const gone = (object) => {
    for (const call of [
      () => object.width,
      () => object.layers(),
      () => object.composite(),
      () => object.undo(),
      () => object.addLayer('a'),
      () => object.addFrame(0),
      () => writeOcto(object),
    ]) {
      throwsCode(call, 'invalid-handle');
    }
    object.free();
  };
  gone(document);
  throwsCode(() => Editor.open(document), 'invalid-handle');
  assert.equal(editor.width, 4, 'free() on the document left the editor alone');
  const closed = editor.close();
  gone(editor);
  for (const call of [
    () => editor.pointerDown(0, 0),
    () => editor.inStroke,
    () => editor.tool,
    () => editor.setTool({ kind: 'line' }),
    () => editor.selectionOutline(),
    () => editor.selectionMask({ x: 0, y: 0, width: 1, height: 1 }),
    () => editor.setHistoryLimit(1),
    () => editor.close(),
  ]) {
    throwsCode(call, 'invalid-handle');
  }
  // The document goes on, without the history of the session.
  assert.equal(closed.canUndo, false);
  closed.addFrame();
  const again = Editor.open(closed);
  assert.equal(again.canUndo, false);
  again.free();
  gone(again);
  gone(closed);
});

test('open ends a step that was left open', () => {
  const document = Document.create(4, 4);
  document.beginStep();
  const layer = document.addLayer('a', 'rgba');
  const editor = Editor.open(document);
  assert.equal(editor.canUndo, false);
  assert.equal(editor.activeLayer, layer);
  editor.setOpacity(layer, 1);
  editor.setOpacity(layer, 2);
  editor.undo();
  assert.equal(editor.layer(layer).opacity, 1);
  editor.free();
});

test('Editor has no steps and no info', () => {
  const { editor } = open();
  for (const name of ['beginStep', 'endStep', 'step', 'info', 'name', 'grid', 'metadata']) {
    assert.equal(editor[name], undefined, name);
    assert.ok(!(name in editor), name);
  }
  assert.throws(() => new Editor(1, 1), TypeError);
  assert.equal(Editor.create, undefined);
  editor.free();
});

test('the entries do not share objects', () => {
  const { editor } = open();
  const mine = Document.create(2, 2);
  const { document: read, info } = readOcto(writeOcto(mine), draft);
  const other = documents.Document.create(2, 2);
  const theirs = documents.readOcto(documents.writeOcto(other), draft);
  const canvas = Canvas.create(2, 2, PALETTE);
  const here = /made by @octobit-dev\/lib\/editor; objects of another entry do not work here/;
  const there = /made by @octobit-dev\/lib\/document; objects of another entry do not work here/;
  for (const foreign of [other, canvas, info, {}, null, undefined, 7, 'editor', Object.create(Document.prototype)]) {
    for (const call of [() => Editor.open(foreign), () => writeOcto(foreign), () => editor.equals(foreign)]) {
      assert.throws(call, (error) => error instanceof TypeError && here.test(error.message), String(call));
    }
  }
  for (const foreign of [theirs.info, mine, {}, 5]) {
    assert.throws(() => writeOcto(mine, foreign), (error) => error instanceof TypeError && here.test(error.message));
  }
  for (const foreign of [editor, mine]) {
    assert.throws(() => other.equals(foreign), (error) => error instanceof TypeError && there.test(error.message));
    assert.throws(() => documents.writeOcto(foreign), (error) => error instanceof TypeError && there.test(error.message));
  }
  assert.throws(() => documents.writeOcto(other, info), (error) => error instanceof TypeError && there.test(error.message));
  assert.throws(() => Editor.open(editor), TypeError);
  // Nothing was taken or freed.
  assert.equal(other.width + mine.width, 4);
  assert.equal(editor.width, 8);
  for (const object of [editor, mine, read, info, other, theirs.document, theirs.info, canvas]) object.free();
  assert.equal(OctoError, MainOctoError);
  assert.equal(OctoError, documents.OctoError);
  assert.ok(info instanceof OctoInfo);
  assert.notEqual(Document, documents.Document);
});

test('an image whose size changes while it is read is written as it was checked', () => {
  const { editor, ink } = open();
  let reads = 0;
  const image = {
    get width() {
      reads += 1;
      return reads === 1 ? 2 : 2 ** 32 + 1;
    },
    height: 1,
    data: [1, 1],
  };
  editor.writeIndexed(ink, 0, 0, 0, image);
  assert.equal(picture(editor)[0], '##......');
  assert.equal(reads, 1);
  editor.free();
});

test('events hold no views', () => {
  const { editor, ink } = open();
  editor.pointerDown(0, 0);
  editor.setOpacity(ink, 9);
  editor.removeLayer(99);
  const events = editor.pointerUp(3, 3);
  const copy = structuredClone({ ...events, failed: events.failed.map(({ edit }) => edit) });
  const message = events.failed[0].error.message;
  // Other calls use the same buffers, and the memory grows.
  editor.addLayer('n'.repeat(3000000));
  editor.setVisible(ink, false);
  assert.deepEqual({ ...events, failed: events.failed.map(({ edit }) => edit) }, copy);
  assert.equal(events.failed[0].error.message, message);
  const plain = (value) =>
    value === null ||
    typeof value !== 'object' ||
    value instanceof Error ||
    ([Object.prototype, Array.prototype].includes(Object.getPrototypeOf(value)) && Object.values(value).every(plain));
  assert.ok(plain(events));
  editor.free();
});

test('an outline is a copy and a mask a view', () => {
  const { editor } = open(300, 300);
  editor.selectAll();
  const outline = editor.selectionOutline();
  const mask = editor.selectionMask();
  assert.equal(mask.length, 90000);
  assert.ok(mask.every((on) => on === 1));
  editor.invertSelection();
  assert.deepEqual([...outline], [4, 0, 0, 300, 0, 300, 300, 0, 300]);
  // A view passed back in survives the memory it is a view of.
  editor.selectAll();
  const view = editor.selectionMask({ x: 0, y: 0, width: 300, height: 1 });
  editor.writeIndexed(editor.activeLayer, 0, 0, 0, { width: 300, height: 1, data: view });
  assert.equal(picture(editor)[0], '#'.repeat(300));
  editor.free();
});

test('the documents of this entry read and write the same bytes as the other one', () => {
  for (const name of ['layers', 'animation', 'tiles', 'blend', 'history', 'unknown-chunks']) {
    const bytes = octo(`${name}.octo`);
    const here = readOcto(bytes, draft);
    const there = documents.readOcto(bytes, draft);
    assert.deepEqual(here.document.layers(), there.document.layers(), name);
    assert.deepEqual(here.document.composite(0).slice(), there.document.composite(0).slice(), name);
    const editor = Editor.open(here.document);
    assert.deepEqual(writeOcto(editor, here.info), documents.writeOcto(there.document, there.info), name);
    for (const object of [editor, here.info, there.document, there.info]) object.free();
  }
});

// Runs the one example of a section of the README with `names`, or the part before `end`, and
// returns `result`.
function example(section, names, result, end = undefined) {
  const readme = readFileSync(new URL('README.md', npm), 'utf8');
  const part = readme.split(`\n## ${section}\n`)[1].split('\n## ')[0];
  const [code, ...rest] = [...part.matchAll(/```js\n([^]*?)```/g)].map((match) => match[1]);
  assert.equal(rest.length, 0);
  const AsyncFunction = (async () => {}).constructor;
  assert.ok(end === undefined || code.includes(end));
  const body = code.split(end)[0].replace(/^import (\{.*\}) from ('.*');$/gm, 'const $1 = await import($2);');
  return new AsyncFunction(...Object.keys(names), `${body}\nreturn ${result};`)(...Object.values(names));
}

test('the example of the README runs', async () => {
  const listeners = {};
  const drawn = [];
  const captured = [];
  const names = {
    canvas: {
      addEventListener: (type, listener) => (listeners[type] = listener),
      setPointerCapture: (id) => captured.push(id),
    },
    ctx: { putImageData: (image, x, y) => drawn.push([x, y, image.data.length]) },
    ImageData: class {
      constructor(data, width) {
        assert.equal(data.length % (width * 4), 0);
        this.data = data;
      }
    },
  };
  // The module is loaded, so init() returns at once.
  const editor = await example('Editor', names, 'editor');
  assert.deepEqual(drawn[0], [0, 0, 64 * 64 * 4], 'the first picture');
  const send = (type, x, y, pointerId = 1) =>
    listeners[type]({ offsetX: x, offsetY: y, pointerId, isPrimary: pointerId === 1 });
  const count = drawn.length;
  send('pointerdown', 17, 9);
  assert.deepEqual(captured, [1]);
  send('pointermove', 41, 9);
  // A second finger changes nothing, and the first one lifts outside the canvas.
  for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel']) send(type, 90, 90, 2);
  assert.ok(editor.inStroke);
  send('pointerup', -20, 9);
  assert.ok(drawn.length >= count + 2);
  assert.ok(editor.canUndo && !editor.inStroke);
  send('pointerdown', 60, 60);
  send('pointercancel');
  assert.ok(!editor.inStroke);
  editor.free();
});

// An editor that records, with its info.
function recording(session = undefined) {
  const { editor, ink } = open();
  const info = OctoInfo.create();
  assert.equal(editor.startRecording(info, session), null);
  return { editor, ink, info };
}

const FINE = { behind: false, lost: false, gaps: 0, restarts: 0 };
// One byte more than a name in a file can have.
const TOO_LONG = 'n'.repeat(65537);

test('record, save, read, go on and save again', () => {
  const { editor, ink, info } = recording({ software: 'page ł', startedAt: 1766700000123 });
  assert.deepEqual(editor.recording, FINE);
  drag(editor, [1, 1], [4, 1]);
  editor.addDelay(250);
  editor.addDelay(2 ** 40);
  editor.writeIndexed(ink, 0, 0, 0, { width: 1, height: 1, data: [2] });
  editor.undo();
  editor.redo();
  editor.selectAll();
  editor.clear();
  const first = writeOcto(editor);
  assert.deepEqual(steps(first), ['pencil', 'script', 'undo', 'redo', 'clear']);
  const session = history(first).find(({ kind }) => kind === 'session');
  assert.equal(session.software, 'page ł');
  assert.equal(session.start, 1766700000123);
  const delays = history(first).filter(({ kind }) => kind === 'step').map(({ delay }) => delay);
  assert.deepEqual(delays, [0, 2 ** 32 - 1, 0]);
  editor.free();
  info.free();

  const file = readOcto(first, draft);
  const again = Editor.open(file.document);
  assert.equal(again.startRecording(file.info), null);
  drag(again, [2, 2], [2, 6]);
  const second = writeOcto(again, file.info);
  assert.deepEqual(steps(second), [...steps(first), 'pencil']);
  assert.deepEqual(again.recording, FINE);
  // Without a session there is no name and no time.
  const last = history(second).filter(({ kind }) => kind === 'session').at(-1);
  assert.deepEqual([last.software, last.start], ['', 0]);
  // A second save without an edit adds nothing.
  assert.deepEqual(writeOcto(again), second);
  // The other entry reads the file.
  const other = documents.readOcto(second, draft);
  assert.deepEqual(other.document.composite(0).slice(), again.composite(0).slice());
  for (const object of [again, file.info, other.document, other.info]) object.free();
});

// tests/octo/history-editor.octo comes from the same session in crates/octobit-editor.
test('a session in a page has the log of the same session in Rust', () => {
  const colors = [[0, 0, 0, 0], [29, 43, 83, 255], [255, 0, 77, 255], [0, 228, 54, 255], [255, 236, 39, 255]];
  const editor = Editor.open(Document.withPalette(24, 16, colors.flat(), 0));
  const info = OctoInfo.create();
  editor.startRecording(info, { software: 'octobit-editor tests' });
  const draw = (tool, index, ...points) => {
    editor.setTool(tool);
    editor.setColor({ kind: 'indexed', index });
    drag(editor, ...points);
  };
  const { layer } = editor.addLayer('ink', 'indexed');
  draw({ kind: 'pencil' }, 1, [1, 14], [6, 9], [11, 14], [16, 9], [22, 14]);
  draw({ kind: 'rectangle' }, 2, [1, 1], [10, 7]);
  editor.setTool({ kind: 'ellipse' });
  editor.setColor({ kind: 'indexed', index: 3 });
  editor.pointerDown(13, 1);
  editor.writeIndexed(layer, 0, 17, 4, { width: 2, height: 2, data: [4, 4, 4, 4] });
  editor.pointerUp(22, 8);
  draw({ kind: 'fill' }, 3, [3, 3]);
  editor.undo();
  editor.redo();
  draw({ kind: 'line' }, 4, [0, 0], [23, 15]);
  draw({ kind: 'eraser' }, 4, [0, 12], [23, 12]);
  draw({ kind: 'select', shape: 'rectangle' }, 4, [8, 0], [14, 15]);
  editor.clear();
  const got = history(writeOcto(editor, info));
  const expected = history(octo('history-editor.octo'));
  const plain = ({ kind, body }) => {
    const bytes = body.slice();
    // An edit of a page is a script, and the Rust session says "generated".
    if (kind === 'step' && bytes[4] === 2) bytes[4] = 3;
    return [kind, bytes];
  };
  const drawn = ({ kind }) => ['step', 'undo', 'redo'].includes(kind);
  assert.equal(got.filter(drawn).length, 11);
  assert.deepEqual(got.filter(drawn).map(plain), expected.filter(drawn).map(plain));
  assert.deepEqual(got.map(({ kind }) => kind), expected.map(({ kind }) => kind));
  editor.free();
  info.free();
});

test('without a recording nothing is recorded', () => {
  const { editor } = open();
  const info = OctoInfo.create();
  assert.equal(info.version, 2);
  assert.equal(editor.recording, null);
  assert.equal(editor.stopRecording(), null);
  editor.addDelay(5);
  assert.deepEqual(editor.pointerUp(0, 0), NOTHING);
  drag(editor, [1, 1], [4, 1]);
  const saved = writeOcto(editor, info);
  assert.deepEqual(history(saved), []);
  assert.deepEqual(saved, writeOcto(editor));
  // The bytes of an editor are those of its document.
  const document = editor.close();
  assert.deepEqual(writeOcto(document), saved);
  document.free();
  info.free();
});

test('a save while recording takes the info of the recording', () => {
  const { editor, ink, info } = recording();
  const other = OctoInfo.create();
  drag(editor, [1, 1], [4, 1]);
  for (const options of [undefined, { history: true }, { history: false }]) {
    assert.throws(() => writeOcto(editor, other, options), RangeError);
  }
  // Without the history the file has none, and the info and the recording stay as they are.
  const bare = editor.close();
  const plain = writeOcto(bare, info, { history: false });
  assert.deepEqual(history(plain), []);
  assert.deepEqual(steps(writeOcto(bare, info)), ['pencil']);

  const next = Editor.open(bare);
  assert.equal(next.startRecording(info), null);
  drag(next, [1, 3], [4, 3]);
  for (const from of [undefined, null, info]) {
    assert.deepEqual(history(writeOcto(next, from, { history: false })), []);
  }
  for (const from of [undefined, null, info]) {
    assert.deepEqual(steps(writeOcto(next, from)), ['pencil', 'pencil']);
  }
  // Any other document takes any info.
  const document = Document.create(2, 2);
  assert.deepEqual(history(writeOcto(document, other)), []);
  // After the recording any info is right again.
  next.stopRecording();
  assert.ok(writeOcto(next, other).length > 0);
  assert.equal(next.layer(ink).name, 'ink');
  for (const object of [next, info, other, document]) object.free();
});

test('close and stopRecording put the history into the info, and free does not', () => {
  for (const [end, expected] of [
    ['close', ['pencil', 'line']],
    ['stopRecording', ['pencil', 'line']],
    ['free', ['pencil', 'gap']],
  ]) {
    const { editor, info } = recording();
    drag(editor, [1, 1], [4, 1]);
    writeOcto(editor);
    editor.setTool({ kind: 'line' });
    drag(editor, [1, 3], [4, 3]);
    // The same document without the recording.
    const twin = readOcto(writeOcto(editor, info, { history: false }), draft);
    const result = editor[end]();
    if (end === 'stopRecording') {
      assert.equal(result, null);
      assert.equal(editor.recording, null);
    }
    assert.deepEqual(steps(writeOcto(twin.document, info)), expected, end);
    for (const object of [editor, result, twin.document, twin.info, info]) object?.free();
  }
});

test('a recording whose info was freed', () => {
  const { editor, info } = recording();
  info.free();
  const next = OctoInfo.create();
  assert.equal(drag(editor, [1, 1], [4, 1]).logTrouble, null);
  for (const from of [undefined, info]) {
    for (const history of [true, false]) {
      throwsCode(() => writeOcto(editor, from, { history }), 'invalid-handle');
    }
  }
  assert.throws(() => writeOcto(editor), /the info that the editor records for was freed/);
  // Another info in the same slot is not the one of the recording.
  assert.throws(() => writeOcto(editor, next), RangeError);
  assert.equal(editor.stopRecording(), null);
  assert.deepEqual(history(writeOcto(editor, next)), []);
  assert.equal(picture(editor)[1], '.####...');

  const last = OctoInfo.create();
  editor.startRecording(last);
  last.free();
  const document = editor.close();
  assert.equal(document.width, 8);
  document.free();
  next.free();
});

test('recording does not start or stop during a stroke, and starts once', () => {
  const { editor } = open();
  const info = OctoInfo.create();
  editor.pointerDown(1, 1);
  throwsCode(() => editor.startRecording(info), 'stroke-in-progress');
  throwsCode(() => editor.stopRecording(), 'stroke-in-progress');
  editor.pointerUp(1, 1);
  assert.equal(editor.recording, null);
  assert.equal(editor.startRecording(info), null);
  throwsCode(() => editor.startRecording(info), 'already-recording');
  throwsCode(() => editor.startRecording(OctoInfo.create()), 'already-recording');
  editor.pointerDown(3, 3);
  throwsCode(() => editor.stopRecording(), 'stroke-in-progress');
  throwsCode(() => editor.close(), 'stroke-in-progress');
  for (const history of [true, false]) {
    throwsCode(() => writeOcto(editor, info, { history }), 'stroke-in-progress');
  }
  assert.deepEqual(editor.recording, FINE);
  editor.pointerUp(3, 3);
  assert.deepEqual(steps(writeOcto(editor)), ['pencil']);
  editor.free();
  throwsCode(() => editor.startRecording(info), 'invalid-handle');
  throwsCode(() => editor.stopRecording(), 'invalid-handle');
  throwsCode(() => editor.recording, 'invalid-handle');
  throwsCode(() => editor.addDelay(1), 'invalid-handle');
  info.free();
  const { editor: other } = open();
  throwsCode(() => other.startRecording(info), 'invalid-handle');
  other.free();
});

test('arguments of a recording of the wrong form throw RangeError', () => {
  const { editor } = open();
  const info = OctoInfo.create();
  const wrong = [
    () => editor.startRecording(info, { software: 5 }),
    ...[-1, 1.5, NaN, '5', 2 ** 53, new Date()].flatMap((time) => [
      () => editor.startRecording(info, { startedAt: time }),
      () => editor.addDelay(time),
    ]),
    () => editor.addDelay(),
  ];
  for (const call of wrong) assert.throws(call, RangeError, `${call}`);
  assert.equal(editor.recording, null);
  throwsCode(() => editor.startRecording(info, { software: TOO_LONG }), 'limit');
  assert.throws(() => editor.startRecording());
  assert.throws(() => editor.startRecording({}));
  assert.throws(() => editor.startRecording(documents.readOcto(octo('layers.octo'), draft).info));
  assert.equal(editor.recording, null);
  editor.free();
  info.free();
});

test('a step that the log cannot hold is behind, and then a gap', () => {
  const { editor, ink, info } = recording();
  const named = editor.renameLayer(ink, TOO_LONG);
  assert.equal(named.logTrouble, 'behind');
  assert.equal(editor.recording.behind, true);
  // The file cannot hold that name either.
  throwsCode(() => writeOcto(editor), 'limit');
  assert.equal(editor.recording.behind, true);
  assert.equal(editor.selectAll().logTrouble, 'behind');
  assert.equal(editor.deselect().logTrouble, null);
  editor.renameLayer(ink, 'ink');
  const saved = writeOcto(editor, info);
  assert.deepEqual(editor.recording, { ...FINE, gaps: 1 });
  assert.equal(steps(saved).filter((step) => step === 'gap').length, 1);
  assert.equal(editor.selectAll().logTrouble, 'gap');
  assert.equal(editor.deselect().logTrouble, null);
  // The next strokes are in the log again.
  drag(editor, [1, 1], [4, 1]);
  assert.equal(steps(writeOcto(editor)).at(-1), 'pencil');
  // Nobody tells it later, so the last call does.
  editor.renameLayer(ink, TOO_LONG);
  assert.equal(editor.stopRecording(), 'behind');
  editor.free();
  info.free();
});

test('drawing before the recording gives a gap', () => {
  const { document, info } = readOcto(octo('history-editor.octo'), draft);
  const editor = Editor.open(document);
  drag(editor, [1, 1], [4, 1]);
  assert.equal(editor.startRecording(info), 'gap');
  assert.deepEqual(editor.recording, { ...FINE, gaps: 1 });
  // It was told already.
  assert.equal(drag(editor, [1, 5], [4, 5]).logTrouble, null);
  assert.deepEqual(steps(writeOcto(editor)).slice(-2), ['gap', 'pencil']);
  editor.free();
  info.free();
});

test('a history whose end is damaged does not go on, and a file without it does', () => {
  const session = recording();
  drag(session.editor, [1, 1], [4, 1]);
  const bytes = writeOcto(session.editor);
  // The stored bytes of the only segment, with a CRC that fits them.
  const at = Buffer.from(bytes).lastIndexOf('hIST');
  const view = new DataView(bytes.buffer, bytes.byteOffset);
  const end = at + 12 + view.getUint32(at - 4, true);
  bytes.fill(0xff, at + 12, end);
  view.setUint32(end, crc32(bytes.subarray(at, end)), true);

  const { document, info } = readOcto(bytes, draft);
  const editor = Editor.open(document);
  throwsCode(() => editor.startRecording(info), 'invalid-octo');
  assert.equal(editor.recording, null);
  assert.ok(drag(editor, [1, 5], [4, 5]).history);
  const fresh = readOcto(writeOcto(editor, info, { history: false }), draft);
  const again = Editor.open(fresh.document);
  assert.equal(again.startRecording(fresh.info), null);
  for (const object of [session.editor, session.info, editor, info, again, fresh.info]) object.free();
});

test('the example of the README about recording runs', async () => {
  for (const answer of [true, false]) {
    const asked = [];
    const message = {};
    const names = { confirm: (text) => asked.push(text) && answer, message };
    const { file, toShare } = await example('Recording the history', names, '{ file, toShare }');
    assert.equal(asked.length, 1);
    assert.deepEqual(steps(file), answer ? ['script'] : []);
    assert.deepEqual(steps(toShare), []);
    assert.deepEqual(message, {});
  }
});

test('the example of the README tells every trouble', async () => {
  const message = { textContent: '' };
  const names = { confirm: () => true, message };
  const result = '{ editor, info, tell, save }';
  const { editor, info, tell, save } = await example('Recording the history', names, result, 'const file = save();');
  const told = () => {
    const text = message.textContent;
    message.textContent = '';
    return text;
  };
  editor.pointerDown(1, 1);
  assert.equal(save(), null);
  editor.pointerUp(1, 1);
  const layer = editor.activeLayer;
  tell(editor.renameLayer(layer, TOO_LONG).logTrouble);
  assert.match(told(), /missing\. Save now/);
  editor.renameLayer(layer, 'a');
  assert.deepEqual(steps(save()).filter((step) => step === 'gap'), ['gap']);
  assert.equal(told(), 'Part of the history is missing.');
  assert.deepEqual(steps(save()).filter((step) => step === 'gap'), ['gap']);
  assert.equal(told(), '');
  tell('restarted');
  assert.match(told(), /starts again/);
  editor.selectAll(); // tells the gap of the save
  editor.renameLayer(layer, TOO_LONG);
  tell(editor.stopRecording());
  assert.equal(told(), 'Part of the history is missing.');
  editor.free();
  info.free();
});

test('two editors do not record for one info', () => {
  const [a, b] = [open().editor, open().editor];
  const info = OctoInfo.create();
  a.startRecording(info);
  assert.throws(() => b.startRecording(info), {
    code: 'already-recording',
    message: 'an editor records for this info already',
  });
  assert.equal(b.recording, null);
  drag(a, [1, 1], [4, 1]);
  assert.equal(a.stopRecording(), null);
  assert.deepEqual(steps(writeOcto(a, info)), ['pencil']);
  // Now it is free, and the history in it belongs to the other drawing.
  assert.equal(b.startRecording(info), 'gap');
  for (const object of [a, b, info]) object.free();
});

test('an info says whether it has a history', () => {
  for (const entry of [documents, { readOcto, writeOcto }]) {
    for (const [name, version, expected] of [
      ['history-editor.octo', 2, true],
      ['layers.octo', 2, false],
    ]) {
      const { document, info } = entry.readOcto(octo(name), draft);
      assert.deepEqual([info.version, info.hasHistory], [version, expected]);
      const bare = entry.readOcto(entry.writeOcto(document, info, { history: false }), draft);
      assert.equal(bare.info.hasHistory, false);
      assert.equal(info.hasHistory, expected);
      for (const object of [document, info, bare.document, bare.info]) object.free();
      throwsCode(() => info.hasHistory, 'invalid-handle');
    }
  }
  const { editor, info } = recording();
  assert.deepEqual([info.version, info.hasHistory], [2, false]);
  writeOcto(editor, info, { history: false });
  assert.equal(info.hasHistory, false);
  writeOcto(editor);
  assert.equal(info.hasHistory, true);
  editor.free();
  info.free();
});

test('a layer name that no file can hold does not keep an editor open', () => {
  for (const end of ['close', 'stopRecording']) {
    const { editor, ink, info } = recording();
    drag(editor, [1, 1], [4, 1]);
    editor.renameLayer(ink, TOO_LONG);
    const result = editor[end]();
    if (end === 'close') result.free();
    else assert.equal(result, 'behind');
    editor.free();
    info.free();
  }
});

// The README says that an editor works in a Web Worker. Its thread has no document and no
// window, like one of Node.
test('an editor works in a worker', async () => {
  const code = `
    import { parentPort, workerData } from 'node:worker_threads';
    const { Document, Editor, OctoInfo, init, writeOcto } = await import(workerData.entry);
    await init(workerData.module);
    const editor = Editor.open(Document.create(8, 8, 'rgba'));
    editor.addLayer('ink');
    editor.startRecording(OctoInfo.create());
    parentPort.on('message', ({ type, at }) => {
      if (type === 'save') {
        const bytes = writeOcto(editor);
        parentPort.postMessage(bytes, [bytes.buffer]);
        return;
      }
      const { redraw } = editor[type](...at);
      if (redraw === null) return parentPort.postMessage(null);
      const pixels = editor.composite(0, redraw).slice();
      parentPort.postMessage({ redraw, pixels }, [pixels.buffer]);
    });
  `;
  const module = await WebAssembly.compile(readFileSync(new URL('octobit-editor.wasm', npm)));
  const worker = new Worker(new URL(`data:text/javascript,${encodeURIComponent(code)}`), {
    workerData: { entry: new URL('editor.js', npm).href, module },
  });
  const send = async (message) => {
    const answer = once(worker, 'message');
    worker.postMessage(message);
    return (await answer)[0];
  };
  await send({ type: 'pointerDown', at: [1, 1] });
  await send({ type: 'pointerMove', at: [4, 1] });
  const { redraw, pixels } = await send({ type: 'pointerMove', at: [4, 2] });
  assert.equal(pixels.length, redraw.width * redraw.height * 4);
  await send({ type: 'pointerUp', at: [4, 2] });
  const file = await send({ type: 'save' });
  await worker.terminate();
  assert.deepEqual(steps(file), ['pencil']);
  const { document, info } = readOcto(file, draft);
  assert.equal(document.composite(0).filter((value, i) => i % 4 === 3 && value === 255).length, 5);
  document.free();
  info.free();
});

test('editor module stays under 336 KB gzipped', () => {
  const size = ['octobit-editor.wasm', 'editor.js', 'documents.js', 'internal.js'].reduce(
    (sum, name) => sum + gzipSync(readFileSync(new URL(name, npm)), { level: 9 }).length,
    0,
  );
  assert.ok(size < 336 * 1024, `${size} bytes`);
});
