// Reads the history log of a `.octo` file for the tests, as spec/octo.md says in sections 3.4
// and 6.2.

import { inflateSync } from 'node:zlib';

const KINDS = ['session', 'step', 'undo', 'redo', 'checkpoint', 'gap', 'reopened'];
const SOURCES = ['tool', 'import', 'generated', 'script', 'compaction', 'undo'];

const view = (bytes) => new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);

// The entries of all segments in order: `kind`, the raw `body`, and the fields of a session or
// a step without its edits.
export function history(file) {
  const entries = [];
  const chunks = view(file);
  for (let at = 16; at < file.length; ) {
    const length = chunks.getUint32(at, true);
    const type = String.fromCharCode(...file.subarray(at + 4, at + 8));
    if (type === 'hIST') {
      const stored = file.subarray(at + 16, at + 16 + length);
      entries.push(...segment(new Uint8Array(file[at + 8] === 1 ? inflateSync(stored) : stored)));
    }
    at += length + 20;
  }
  return entries;
}

function segment(bytes) {
  const entries = [];
  const head = view(bytes);
  // After the first step, the count, the flags and the hash of the segment before.
  let at = 48;
  for (let left = head.getUint32(8, true); left > 0; left--) {
    const length = head.getUint32(at + 1, true);
    entries.push(entry(KINDS[bytes[at]], bytes.slice(at + 5, at + 5 + length)));
    at += 5 + length;
  }
  return entries;
}

function entry(kind, body) {
  const fields = view(body);
  let at = 0;
  const text = () => {
    const length = fields.getUint32(at, true);
    at += 4 + length;
    return new TextDecoder().decode(body.subarray(at - length, at));
  };
  if (kind === 'session') {
    const [engine, software] = [text(), text()];
    return { kind, body, engine, software, start: Number(fields.getBigUint64(at, true)) };
  }
  if (kind === 'step') {
    at = 5;
    return { kind, body, delay: fields.getUint32(0, true), source: SOURCES[body[4]], tool: text() };
  }
  return { kind, body };
}

// The steps, undos, redos and gaps of a file, as one word each: a tool, or a source.
export function steps(file) {
  return history(file)
    .filter(({ kind }) => ['step', 'undo', 'redo', 'gap'].includes(kind))
    .map((entry) => (entry.kind === 'step' ? entry.tool || entry.source : entry.kind));
}
