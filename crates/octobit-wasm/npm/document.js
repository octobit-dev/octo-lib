// @octobit-dev/lib/document: documents and .octo files. document.d.ts documents the API.
//
// This entry loads its own module, octobit-document.wasm, so pages that only draw on a canvas
// do not download it. It works like index.js: handles for objects in Rust, buffers for bytes
// and words, OctoError for negative return values.

import { OctoError, bind, choose, integer, load, rgbaBytes } from './internal.js';

export { OctoError };

let wasm = null;
let loading = null;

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
const decoder = new TextDecoder();

export function init(source = new URL('./octobit-document.wasm', import.meta.url)) {
  loading ??= load(source, 'octobit-document.wasm').then(
    (exports) => {
      wasm = exports;
    },
    (error) => {
      loading = null;
      throw error;
    },
  );
  return loading;
}

function lib() {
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

// Checks the size and length of an image for writeIndexed or writeRgba.
function pixels(image, bytesPerPixel) {
  integer(image.width, 'image width');
  integer(image.height, 'image height');
  if (image.data.length !== image.width * image.height * bytesPerPixel) {
    throw new RangeError(`image data must hold width * height * ${bytesPerPixel} bytes`);
  }
  input(image.data);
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

  /** @private Use Document.create, Document.withPalette or readOcto. */
  constructor(token, handle) {
    if (token !== created) {
      throw new TypeError('use Document.create, Document.withPalette or readOcto');
    }
    this.#handle = handle;
  }

  static {
    wrapDocument = (handle) => new Document(created, handle);
    documentHandle = (document) => document.#handle;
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
    return check(lib().octo_document_width(this.#handle));
  }

  get height() {
    return check(lib().octo_document_height(this.#handle));
  }

  get colorMode() {
    return check(lib().octo_document_color_mode(this.#handle)) === 0 ? 'indexed' : 'rgba';
  }

  get transparentIndex() {
    const index = check(lib().octo_document_transparent_index(this.#handle));
    return index === NO_TRANSPARENT_INDEX ? null : index;
  }

  get frameCount() {
    return check(lib().octo_document_frame_count(this.#handle));
  }

  get canUndo() {
    return check(lib().octo_document_can_undo(this.#handle)) === 1;
  }

  get canRedo() {
    return check(lib().octo_document_can_redo(this.#handle)) === 1;
  }

  palette() {
    return output(check(lib().octo_document_palette(this.#handle))).slice();
  }

  frameDurations() {
    return words(check(lib().octo_document_durations(this.#handle))).slice();
  }

  layers() {
    return layerList(check(lib().octo_document_layers(this.#handle)));
  }

  layer(layer) {
    return layerList(check(lib().octo_document_layer(this.#handle, id(layer))))[0];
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
    const length = check(lib().octo_document_cel(this.#handle, layer, frame));
    return length === 0 ? null : words(length).slice();
  }

  composite(frame = 0, area = undefined) {
    integer(frame, 'frame');
    const [x, y, width, height] = rect(area, this);
    const length = check(lib().octo_document_composite(this.#handle, frame, x, y, width, height));
    return new Uint8ClampedArray(memory(), address(words(1)[0]), length);
  }

  addLayer(name, kind = this.colorMode, where = undefined) {
    const code = choose(LAYER_KINDS, kind, 'layer kind');
    const [placeCode, target] = place(where);
    const bytes = encoder.encode(name);
    input(bytes);
    check(lib().octo_document_add_layer(this.#handle, code, placeCode, target, bytes.length));
    return words(1)[0];
  }

  removeLayer(layer) {
    return changes(check(lib().octo_document_remove_layer(this.#handle, id(layer))));
  }

  renameLayer(layer, name) {
    id(layer);
    const bytes = encoder.encode(name);
    input(bytes);
    return changes(check(lib().octo_document_rename_layer(this.#handle, layer, bytes.length)));
  }

  moveLayer(layer, where = undefined) {
    id(layer);
    const [placeCode, target] = place(where);
    return changes(check(lib().octo_document_move_layer(this.#handle, layer, placeCode, target)));
  }

  setVisible(layer, visible) {
    id(layer);
    const flag = boolean(visible, 'visible');
    return changes(check(lib().octo_document_set_visible(this.#handle, layer, flag)));
  }

  setLocked(layer, locked) {
    id(layer);
    const flag = boolean(locked, 'locked');
    return changes(check(lib().octo_document_set_locked(this.#handle, layer, flag)));
  }

  setOpacity(layer, opacity) {
    id(layer);
    integer(opacity, 'opacity', 0, 255);
    return changes(check(lib().octo_document_set_opacity(this.#handle, layer, opacity)));
  }

  setBlendMode(layer, mode) {
    id(layer);
    const code = choose(BLEND_MODES, mode, 'blend mode');
    return changes(check(lib().octo_document_set_blend_mode(this.#handle, layer, code)));
  }

  addFrame(index = this.frameCount) {
    integer(index, 'index');
    return changes(check(lib().octo_document_add_frame(this.#handle, index)));
  }

  removeFrame(index) {
    integer(index, 'index');
    return changes(check(lib().octo_document_remove_frame(this.#handle, index)));
  }

  moveFrame(from, to) {
    integer(from, 'from');
    integer(to, 'to');
    return changes(check(lib().octo_document_move_frame(this.#handle, from, to)));
  }

  setFrameDuration(frame, duration) {
    integer(frame, 'frame');
    integer(duration, 'duration');
    return changes(check(lib().octo_document_set_frame_duration(this.#handle, frame, duration)));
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
    pixels(image, bytesPerPixel);
    return changes(check(write(this.#handle, layer, frame, x, y, image.width, image.height)));
  }

  setPalette(palette) {
    input(rgbaBytes(palette));
    return changes(check(lib().octo_document_set_palette(this.#handle, palette.length / 4)));
  }

  resizeCanvas(width, height, offsetX = 0, offsetY = 0) {
    integer(width, 'width');
    integer(height, 'height');
    integer(offsetX, 'offsetX', -0x80000000, 0x7fffffff);
    integer(offsetY, 'offsetY', -0x80000000, 0x7fffffff);
    return changes(check(lib().octo_document_resize_canvas(this.#handle, width, height, offsetX, offsetY)));
  }

  undo() {
    return changes(check(lib().octo_document_undo(this.#handle)));
  }

  redo() {
    return changes(check(lib().octo_document_redo(this.#handle)));
  }

  beginStep() {
    check(lib().octo_document_begin_step(this.#handle));
  }

  endStep() {
    check(lib().octo_document_end_step(this.#handle));
  }

  step(fn) {
    this.beginStep();
    try {
      return fn();
    } finally {
      this.endStep();
    }
  }

  equals(other) {
    return check(lib().octo_document_equals(this.#handle, other.#handle)) === 1;
  }

  free() {
    if (this.#handle !== 0) {
      check(lib().octo_document_free(this.#handle));
      this.#handle = 0;
    }
  }
}

export class OctoInfo {
  #handle;

  /** @private readOcto returns it. */
  constructor(token, handle) {
    if (token !== created) {
      throw new TypeError('readOcto returns an OctoInfo');
    }
    this.#handle = handle;
  }

  static {
    wrapInfo = (handle) => new OctoInfo(created, handle);
    infoHandle = (info) => info.#handle;
  }

  get version() {
    return check(lib().octo_info_version(this.#handle));
  }

  free() {
    if (this.#handle !== 0) {
      check(lib().octo_info_free(this.#handle));
      this.#handle = 0;
    }
  }
}

export function readOcto(bytes, options = {}) {
  if (bytes instanceof ArrayBuffer) {
    bytes = new Uint8Array(bytes);
  } else if (!(bytes instanceof Uint8Array)) {
    throw new TypeError('readOcto takes a Uint8Array or an ArrayBuffer');
  }
  const allowDraft = boolean(options.allowDraft ?? false, 'allowDraft');
  input(bytes);
  check(lib().octo_read(bytes.length, allowDraft));
  const [document, info] = words(2);
  return { document: wrapDocument(document), info: wrapInfo(info) };
}

export function writeOcto(document, info = undefined) {
  const handle = documentHandle(document);
  // 0 means no info. A freed info has handle 0 too, so check it first.
  let infoCode = 0;
  if (info !== undefined && info !== null) {
    infoCode = infoHandle(info);
    if (infoCode === 0) {
      throw new OctoError(-1);
    }
  }
  return output(check(lib().octo_write(handle, infoCode))).slice();
}
