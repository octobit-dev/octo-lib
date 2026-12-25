// @octobit-dev/lib/document: documents and .octo files. document.d.ts documents the API.
//
// This entry loads its own module, octobit-document.wasm, so pages that only draw on a canvas
// do not download it. It works like index.js: handles for objects in Rust, buffers for bytes
// and words, OctoError for negative return values.

import {
  OctoError,
  bind,
  byteArray,
  checkHome,
  checkImage,
  choose,
  crashed,
  decoder,
  integer,
  loader,
  rgbaBytes,
} from './internal.js';

export { OctoError };

const engine = loader('octobit-document.wasm');

const COLOR_MODES = { indexed: 0, rgba: 1 };
const LAYER_KINDS = { indexed: 0, rgba: 1, group: 2 };
const KIND_NAMES = ['indexed', 'rgba', 'group'];
// Blend modes by name, with their numbers in .octo (spec/octo.md, 5.3).
const BLEND_MODES = {
  normal: 0,
  multiply: 1,
  screen: 2,
  overlay: 3,
  darken: 4,
  lighten: 5,
  'hard-light': 8,
  difference: 10,
  exclusion: 11,
  addition: 16,
  subtract: 17,
};
const BLEND_NAMES = Object.fromEntries(Object.entries(BLEND_MODES).map(([name, mode]) => [mode, name]));
const CHANGE_KINDS = ['pixels', 'cel', 'layer', 'layers', 'frames', 'canvas', 'palette', 'color-mode'];
const PLACES = ['above', 'below', 'inside'];
const NO_TRANSPARENT_INDEX = 256;
const LAYER_WORDS = 8;
const CHANGE_WORDS = 7;

const encoder = new TextEncoder();

export function init(source = new URL('./octobit-document.wasm', import.meta.url)) {
  return engine.init(source);
}

function lib() {
  const wasm = engine.current();
  if (wasm === null) {
    throw new Error('@octobit-dev/lib/document: await init() before the first call');
  }
  return wasm;
}

const { memory, address, output, words, check, input } = bind(lib);

function id(value, what = 'layer id') {
  return integer(value, what);
}

function boolean(value, what) {
  if (typeof value !== 'boolean') {
    throw new RangeError(`${what} must be a boolean, not ${String(value)}`);
  }
  return value ? 1 : 0;
}

// Returns the place code and layer id the module takes: 0 for on top of the root list, then
// 1 above, 2 below and 3 inside.
function place(value) {
  const keys = PLACES.filter((key) => value?.[key] !== undefined);
  if (keys.length > 1) {
    throw new RangeError(`a place takes at most one of above, below and inside, not ${keys.join(' and ')}`);
  }
  if (keys.length === 0) {
    return [0, 0];
  }
  return [PLACES.indexOf(keys[0]) + 1, id(value[keys[0]], keys[0])];
}

// Reads the changes an edit put into the word output.
function changes(length) {
  const list = words(length);
  const result = [];
  for (let at = 0; at < length; at += CHANGE_WORDS) {
    const [code, layer, frame, x, y, width, height] = list.subarray(at, at + CHANGE_WORDS);
    const kind = CHANGE_KINDS[code];
    if (kind === 'pixels') {
      result.push({ kind, layer, frame, rect: { x, y, width, height } });
    } else if (kind === 'cel') {
      result.push({ kind, layer, frame });
    } else if (kind === 'layer') {
      result.push({ kind, layer });
    } else {
      result.push({ kind });
    }
  }
  return result;
}

// Reads the layers the module put into the word output and their names from the output.
function layerList(length) {
  const list = words(length).slice();
  const names = output(lib().octo_output_len()).slice();
  const result = [];
  let at = 0;
  let offset = 0;
  while (at < list.length) {
    const [layer, parent, kind, flags, opacity, blend, count, nameLength] = list.subarray(at, at + LAYER_WORDS);
    at += LAYER_WORDS;
    result.push({
      id: layer,
      name: decoder.decode(names.subarray(offset, offset + nameLength)),
      kind: KIND_NAMES[kind],
      visible: (flags & 1) !== 0,
      locked: (flags & 2) !== 0,
      opacity,
      blendMode: BLEND_NAMES[blend],
      parent: parent === 0 ? null : parent,
      children: Array.from(list.subarray(at, at + count)),
    });
    at += count;
    offset += nameLength;
  }
  return result;
}

function rect(value, document) {
  const { x, y, width, height } = value ?? { x: 0, y: 0, width: document.width, height: document.height };
  for (const [part, what] of [[x, 'x'], [y, 'y'], [width, 'width'], [height, 'height']]) {
    integer(part, what);
  }
  return [x, y, width, height];
}

const created = Symbol('created');

// Gives readOcto and writeOcto the private handles.
let wrapDocument;
let documentHandle;
let wrapInfo;
let infoHandle;

export class Document {
  #handle;
  #home = engine.current(); // the module that has the object

  /** @private Use Document.create, Document.withPalette or readOcto. */
  constructor(token, handle) {
    if (token !== created) {
      throw new TypeError('use Document.create, Document.withPalette or readOcto');
    }
    this.#handle = handle;
  }

  get #id() {
    checkHome(this.#home, engine.current());
    return this.#handle;
  }

  static {
    wrapDocument = (handle) => new Document(created, handle);
    documentHandle = (document) => document.#id;
  }

  static create(width, height, colorMode = 'indexed') {
    const mode = choose(COLOR_MODES, colorMode, 'color mode');
    integer(width, 'width');
    integer(height, 'height');
    return new Document(created, check(lib().octo_document_new(width, height, mode)));
  }

  static withPalette(width, height, palette, transparentIndex) {
    integer(width, 'width');
    integer(height, 'height');
    const transparent = transparentIndex === null ? NO_TRANSPARENT_INDEX : integer(transparentIndex, 'transparent index', 0, 255);
    input(rgbaBytes(palette));
    const handle = lib().octo_document_with_palette(width, height, palette.length / 4, transparent);
    return new Document(created, check(handle));
  }

  get width() {
    return check(lib().octo_document_width(this.#id));
  }

  get height() {
    return check(lib().octo_document_height(this.#id));
  }

  get colorMode() {
    return check(lib().octo_document_color_mode(this.#id)) === 0 ? 'indexed' : 'rgba';
  }

  get transparentIndex() {
    const index = check(lib().octo_document_transparent_index(this.#id));
    return index === NO_TRANSPARENT_INDEX ? null : index;
  }

  get frameCount() {
    return check(lib().octo_document_frame_count(this.#id));
  }

  get canUndo() {
    return check(lib().octo_document_can_undo(this.#id)) === 1;
  }

  get canRedo() {
    return check(lib().octo_document_can_redo(this.#id)) === 1;
  }

  palette() {
    return output(check(lib().octo_document_palette(this.#id))).slice();
  }

  frameDurations() {
    return words(check(lib().octo_document_durations(this.#id))).slice();
  }

  layers() {
    return layerList(check(lib().octo_document_layers(this.#id)));
  }

  layer(layer) {
    return layerList(check(lib().octo_document_layer(this.#id, id(layer))))[0];
  }

  cel(layer, frame) {
    const cel = this.#cel(layer, frame);
    if (cel === null) {
      return null;
    }
    const [x, y, width, height, opacity] = cel;
    return { x: x | 0, y: y | 0, width, height, opacity };
  }

  celPixels(layer, frame) {
    const cel = this.#cel(layer, frame);
    if (cel === null) {
      return null;
    }
    const [, , width, height, , bytesPerPixel, at] = cel;
    // A copy: writes through a view would skip the palette, lock and history checks.
    return new Uint8Array(memory(), address(at), width * height * bytesPerPixel).slice();
  }

  // Returns the words of a cel, x, y, width, height, opacity, bytes per pixel and the
  // address of its image, or null.
  #cel(layer, frame) {
    id(layer);
    integer(frame, 'frame');
    const length = check(lib().octo_document_cel(this.#id, layer, frame));
    return length === 0 ? null : words(length).slice();
  }

  composite(frame = 0, area = undefined) {
    integer(frame, 'frame');
    const [x, y, width, height] = rect(area, this);
    const length = check(lib().octo_document_composite(this.#id, frame, x, y, width, height));
    return new Uint8ClampedArray(memory(), address(words(1)[0]), length);
  }

  addLayer(name, kind = this.colorMode, where = undefined) {
    const code = choose(LAYER_KINDS, kind, 'layer kind');
    const [placeCode, target] = place(where);
    const bytes = encoder.encode(name);
    input(bytes);
    check(lib().octo_document_add_layer(this.#id, code, placeCode, target, bytes.length));
    return words(1)[0];
  }

  removeLayer(layer) {
    return changes(check(lib().octo_document_remove_layer(this.#id, id(layer))));
  }

  renameLayer(layer, name) {
    id(layer);
    const bytes = encoder.encode(name);
    input(bytes);
    return changes(check(lib().octo_document_rename_layer(this.#id, layer, bytes.length)));
  }

  moveLayer(layer, where = undefined) {
    id(layer);
    const [placeCode, target] = place(where);
    return changes(check(lib().octo_document_move_layer(this.#id, layer, placeCode, target)));
  }

  setVisible(layer, visible) {
    id(layer);
    const flag = boolean(visible, 'visible');
    return changes(check(lib().octo_document_set_visible(this.#id, layer, flag)));
  }

  setLocked(layer, locked) {
    id(layer);
    const flag = boolean(locked, 'locked');
    return changes(check(lib().octo_document_set_locked(this.#id, layer, flag)));
  }

  setOpacity(layer, opacity) {
    id(layer);
    integer(opacity, 'opacity', 0, 255);
    return changes(check(lib().octo_document_set_opacity(this.#id, layer, opacity)));
  }

  setBlendMode(layer, mode) {
    id(layer);
    const code = choose(BLEND_MODES, mode, 'blend mode');
    return changes(check(lib().octo_document_set_blend_mode(this.#id, layer, code)));
  }

  addFrame(index = this.frameCount) {
    integer(index, 'index');
    return changes(check(lib().octo_document_add_frame(this.#id, index)));
  }

  removeFrame(index) {
    integer(index, 'index');
    return changes(check(lib().octo_document_remove_frame(this.#id, index)));
  }

  moveFrame(from, to) {
    integer(from, 'from');
    integer(to, 'to');
    return changes(check(lib().octo_document_move_frame(this.#id, from, to)));
  }

  setFrameDuration(frame, duration) {
    integer(frame, 'frame');
    integer(duration, 'duration');
    return changes(check(lib().octo_document_set_frame_duration(this.#id, frame, duration)));
  }

  writeIndexed(layer, frame, x, y, image) {
    return this.#write(lib().octo_document_write_indexed, 1, layer, frame, x, y, image);
  }

  writeRgba(layer, frame, x, y, image) {
    return this.#write(lib().octo_document_write_rgba, 4, layer, frame, x, y, image);
  }

  #write(write, bytesPerPixel, layer, frame, x, y, image) {
    id(layer);
    integer(frame, 'frame');
    integer(x, 'x');
    integer(y, 'y');
    checkImage(image, bytesPerPixel);
    input(image.data);
    return changes(check(write(this.#id, layer, frame, x, y, image.width, image.height)));
  }

  setPalette(palette) {
    input(rgbaBytes(palette));
    return changes(check(lib().octo_document_set_palette(this.#id, palette.length / 4)));
  }

  resizeCanvas(width, height, offsetX = 0, offsetY = 0) {
    integer(width, 'width');
    integer(height, 'height');
    integer(offsetX, 'offsetX', -0x80000000, 0x7fffffff);
    integer(offsetY, 'offsetY', -0x80000000, 0x7fffffff);
    return changes(check(lib().octo_document_resize_canvas(this.#id, width, height, offsetX, offsetY)));
  }

  undo() {
    return changes(check(lib().octo_document_undo(this.#id)));
  }

  redo() {
    return changes(check(lib().octo_document_redo(this.#id)));
  }

  beginStep() {
    check(lib().octo_document_begin_step(this.#id));
  }

  endStep() {
    check(lib().octo_document_end_step(this.#id));
  }

  step(fn) {
    this.beginStep();
    let result;
    try {
      result = fn();
    } catch (error) {
      try {
        this.endStep();
      } catch {
        // The document is freed or the module crashed. The callback's error says more.
      }
      throw error;
    }
    this.endStep();
    return result;
  }

  equals(other) {
    return check(lib().octo_document_equals(this.#id, other.#id)) === 1;
  }

  free() {
    const handle = this.#handle;
    this.#handle = 0;
    // A crash took the object with it, so there is nothing left to free.
    if (handle !== 0 && this.#home === engine.current() && !crashed(this.#home)) {
      check(lib().octo_document_free(handle));
    }
  }
}

export class OctoInfo {
  #handle;
  #home = engine.current(); // the module that has the object

  /** @private readOcto returns it. */
  constructor(token, handle) {
    if (token !== created) {
      throw new TypeError('readOcto returns an OctoInfo');
    }
    this.#handle = handle;
  }

  get #id() {
    checkHome(this.#home, engine.current());
    return this.#handle;
  }

  static {
    wrapInfo = (handle) => new OctoInfo(created, handle);
    infoHandle = (info) => info.#id;
  }

  get version() {
    return check(lib().octo_info_version(this.#id));
  }

  free() {
    const handle = this.#handle;
    this.#handle = 0;
    // A crash took the object with it, so there is nothing left to free.
    if (handle !== 0 && this.#home === engine.current() && !crashed(this.#home)) {
      check(lib().octo_info_free(handle));
    }
  }
}

export function readOcto(data, options = undefined) {
  const bytes = byteArray(data, 'readOcto');
  const allowDraft = boolean(options?.allowDraft ?? false, 'allowDraft');
  input(bytes);
  check(lib().octo_read(bytes.length, allowDraft));
  const [document, info] = words(2);
  return { document: wrapDocument(document), info: wrapInfo(info) };
}

export function writeOcto(document, info = undefined, options = undefined) {
  const handle = documentHandle(document);
  const history = boolean(options?.history ?? true, 'history');
  // 0 means no info. A freed info has handle 0 too, so check it first.
  let infoCode = 0;
  if (info !== undefined && info !== null) {
    infoCode = infoHandle(info);
    if (infoCode === 0) {
      throw new OctoError(-1);
    }
  }
  return output(check(lib().octo_write(handle, infoCode, history))).slice();
}
