// Tests of @octobit-dev/lib/editor through its JavaScript API. Build first:
//
//   node crates/octobit-wasm/build.mjs
//   node --test 'crates/octobit-wasm/npm/test/*.test.mjs'
//
// The Rust tests in src/state/editor.rs compare long random sequences of calls with the editor.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import { gzipSync } from 'node:zlib';

import { Canvas, OctoError as MainOctoError, init as initMain } from '../index.js';
import * as documents from '../document.js';
import { Document, Editor, OctoError, OctoInfo, init, readOcto, writeOcto } from '../editor.js';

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

test('the example of the README runs', async () => {
  const readme = readFileSync(new URL('README.md', npm), 'utf8');
  const part = readme.split('## Editor')[1].split('\n## ')[0];
  const [code, ...rest] = [...part.matchAll(/```js\n([^]*?)```/g)].map((match) => match[1]);
  assert.equal(rest.length, 0);
  const AsyncFunction = (async () => {}).constructor;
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
  const run = new AsyncFunction(
    ...Object.keys(names),
    `${code.replace(/^import (\{.*\}) from ('.*');$/gm, 'const $1 = await import($2);')}\nreturn editor;`,
  );
  const editor = await run(...Object.values(names));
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

test('editor module stays under 320 KB gzipped', () => {
  const size = ['octobit-editor.wasm', 'editor.js', 'documents.js', 'internal.js'].reduce(
    (sum, name) => sum + gzipSync(readFileSync(new URL(name, npm)), { level: 9 }).length,
    0,
  );
  assert.ok(size < 320 * 1024, `${size} bytes`);
});
