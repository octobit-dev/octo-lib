// Tests that document.d.ts and editor.d.ts, written by hand, say what the code does: their
// examples run, and their classes have the members of the real ones. Build first, as in
// lib.test.mjs.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';

import * as documents from '../document.js';
import * as editors from '../editor.js';

const npm = new URL('../', import.meta.url);
const source = (name) => readFileSync(new URL(name, npm), 'utf8');

before(async () => {
  await documents.init(readFileSync(new URL('octobit-document.wasm', npm)));
  await editors.init(readFileSync(new URL('octobit-editor.wasm', npm)));
});

// The `js` examples in the comments of a file.
function examples(name) {
  const text = source(name).replace(/^ *\* ?/gm, '');
  return [...text.matchAll(/^```js\n([^]*?)^```$/gm)].map((match) => match[1]);
}

// Runs an example with the entry and the names it uses but does not define. Its own names may
// be the same, so it is a block of its own.
async function run(code, names) {
  const AsyncFunction = (async () => {}).constructor;
  const body = code
    .replace(/^import (\{.*\}) from ('.*');$/gm, 'const $1 = await import($2);')
    .replaceAll('import.meta.resolve', 'resolve');
  const all = { resolve: (name) => import.meta.resolve(name), ...names };
  try {
    await new AsyncFunction(...Object.keys(all), `{\n${body}\n}`)(...Object.values(all));
  } catch (error) {
    throw new Error(`this example fails:\n${code}`, { cause: error });
  }
}

// What the examples take from the page around them.
function page(entry) {
  const doc = entry.Document.withPalette(16, 16, [0, 0, 0, 0, 255, 0, 77, 255], 0);
  const ink = doc.addLayer('ink');
  const saved = entry.writeOcto(doc);
  const { document, info } = entry.readOcto(saved, { allowDraft: true });
  return {
    ...entry,
    doc,
    ink,
    document,
    info,
    bytes: saved,
    rect: { x: 1, y: 2, width: 3, height: 4 },
    stroke: [{ x: 1, y: 1 }, { x: 2, y: 1 }],
    one: { width: 1, height: 1, data: new Uint8Array([1]) },
    file: { arrayBuffer: async () => saved.slice().buffer },
    ctx: { putImageData: ({ data, width }) => assert.equal(data.length % (width * 4), 0) },
    ImageData: class {
      constructor(data, width) {
        Object.assign(this, { data, width });
      }
    },
    console: { log: () => {} },
  };
}

test('the examples of document.d.ts run', async () => {
  const codes = examples('document.d.ts');
  assert.equal(codes.length, 10);
  for (const code of codes) await run(code, page(documents));
  for (const code of codes) await run(code.replace('/document', '/editor'), page(editors));
});

test('the examples of editor.d.ts run', async () => {
  const codes = examples('editor.d.ts');
  assert.equal(codes.length, 7);
  for (const code of codes) {
    const names = page(editors);
    const editor = editors.Editor.open(names.doc);
    editor.selectAll();
    const drawn = [];
    const Path2D = class {
      moveTo = (x, y) => drawn.push([x, y]);
      lineTo = this.moveTo;
      closePath = () => drawn.push('close');
    };
    await run(code, { ...names, editor, Path2D, confirm: () => true });
    if (code.includes('Path2D')) assert.deepEqual(drawn, [[0, 0], [16, 0], [16, 16], [0, 16], 'close']);
  }
});

// The members in the body of a class or interface, as name -> 'static', 'get' or 'method'.
function declared(text, head) {
  const start = text.indexOf(`export ${head} {`);
  assert.ok(start >= 0, head);
  const body = text.slice(text.indexOf('{\n', start), text.indexOf('\n}', start));
  const members = body.matchAll(/^  (static |readonly |private )?(\w+)(?:<\w+>)?([(:])/gm);
  return [...members]
    .filter(([, , name]) => name !== 'constructor')
    .map(([line, modifier, name, mark]) => {
      if (mark === ':') assert.equal(modifier, 'readonly ', line);
      return [name, modifier === 'static ' ? 'static' : mark === ':' ? 'get' : 'method'];
    });
}

// The members a class really has, with the ones it inherits.
function real(type) {
  const members = Object.getOwnPropertyNames(type)
    .filter((name) => !['length', 'name', 'prototype'].includes(name))
    .map((name) => [name, 'static']);
  for (let at = type.prototype; at !== Object.prototype; at = Object.getPrototypeOf(at)) {
    for (const [name, { get, set }] of Object.entries(Object.getOwnPropertyDescriptors(at))) {
      assert.equal(set, undefined, name);
      if (name !== 'constructor') members.push([name, get === undefined ? 'method' : 'get']);
    }
  }
  return members;
}

const sorted = (members) => [...new Map(members)].sort(([a], [b]) => (a < b ? -1 : 1));

test('the declared classes have the members of the real ones', () => {
  const text = source('document.d.ts');
  const shared = [...declared(text, 'interface DocumentReader'), ...declared(text, 'interface DocumentEdits<Result>')];
  const document = sorted([...shared, ...declared(text, 'class Document')]);
  const editor = sorted([...shared, ...declared(source('editor.d.ts'), 'class Editor')]);
  assert.ok(document.length > 30 && editor.length > 50);
  for (const entry of [documents, editors]) {
    assert.deepEqual(sorted(real(entry.Document)), document);
    // Only the entry that records has a use for an info without a file.
    const more = entry === editors ? [['create', 'static']] : [];
    assert.deepEqual(sorted(real(entry.OctoInfo)), sorted([...declared(text, 'class OctoInfo'), ...more]));
  }
  assert.deepEqual(sorted(real(editors.Editor)), editor);
});
