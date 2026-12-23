// @octobit-dev/lib: the octo-lib engine in WebAssembly. index.d.ts documents the API.
//
// The module exports functions that take and return numbers (crates/octobit-wasm/src). This
// file turns them into classes: it writes input into buffers that Rust owns, reads results
// through views of the WebAssembly memory and turns negative return values into OctoError.
// Views are created for every read, because growing the memory detaches the old ones.

let wasm = null;
let loading = null;

const ERRORS = {
  [-1]: ['invalid-handle', 'the canvas was freed'],
  [-2]: ['invalid-argument', 'a size, length or option is not allowed'],
  [-3]: ['out-of-memory', 'the result does not fit in memory'],
  [-4]: ['out-of-bounds', 'a pixel or rectangle lies outside the canvas'],
  [-5]: ['index-out-of-palette', 'a palette index is not in the palette'],
  [-6]: ['invalid-png', 'the bytes are not a PNG that this function can read'],
  [-7]: ['invalid-palette', 'a palette needs 1 to 256 colors'],
  [-8]: ['invalid-palette-file', 'the text is not a palette file'],
};

const DITHER = { none: 0, bayer: 1, 'floyd-steinberg': 2 };
const SHAPES = { full: 0, square: 1, circle: 2, triangle: 3 };
const SIDES = { outside: 0, inside: 1 };
const CONNECTIVITY = { four: 0, eight: 1 };
const NO_SKIP = 256; // no template index is skipped

// Lint rules by the number the module uses for them.
const ORPHAN_PIXEL = 0;
const OFF_PALETTE = 1;
const DOUBLE_PIXEL = 2;
const UNUSED_COLOR = 3;
const NEAR_DUPLICATE_COLOR = 4;
const SEMI_TRANSPARENT_PIXEL = 5;

export const RULES = Object.freeze({
  orphanPixel: 'orphan-pixel',
  offPalette: 'off-palette',
  doublePixel: 'double-pixel',
  unusedColor: 'unused-color',
  nearDuplicateColor: 'near-duplicate-color',
  semiTransparentPixel: 'semi-transparent-pixel',
});

export const NEAR_DUPLICATE_DISTANCE = 0.02;

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export class OctoError extends Error {
  constructor(code, detail) {
    const [name, message] = ERRORS[code] ?? ['unknown', `error code ${code}`];
    super(detail ?? message);
    this.name = 'OctoError';
    this.code = name;
  }
}

export function init(source = new URL('./octobit.wasm', import.meta.url)) {
  loading ??= load(source).catch((error) => {
    loading = null;
    throw error;
  });
  return loading;
}

async function load(source) {
  let module;
  if (source instanceof WebAssembly.Module) {
    module = source;
  } else if (source instanceof URL || typeof source === 'string') {
    module = await compileResponse(fetch(source));
  } else if (source instanceof Response || source instanceof Promise) {
    module = await compileResponse(source);
  } else {
    module = await WebAssembly.compile(source);
  }
  const instance = await WebAssembly.instantiate(module, {});
  wasm = instance.exports;
}

async function compileResponse(pending) {
  const response = await pending;
  if (!response.ok) {
    throw new Error(`cannot load octobit.wasm: HTTP ${response.status}`);
  }
  if (response.headers.get('content-type') === 'application/wasm') {
    return WebAssembly.compileStreaming(response);
  }
  return WebAssembly.compile(await response.arrayBuffer());
}

function lib() {
  if (wasm === null) {
    throw new Error('@octobit-dev/lib: await init() before the first call');
  }
  return wasm;
}

function check(result) {
  if (result < 0) {
    // -8 puts its message into the output.
    const detail = result === -8 ? decoder.decode(output(lib().octo_output_len())) : undefined;
    throw new OctoError(result, detail);
  }
  return result;
}

function choose(options, value, what) {
  if (!Object.hasOwn(options, value)) {
    throw new RangeError(`unknown ${what} '${value}', use ${Object.keys(options).join(', ')}`);
  }
  return options[value];
}

function memory() {
  return lib().memory.buffer;
}

function address(value) {
  const unsigned = value >>> 0;
  if (unsigned === 0) {
    throw new OctoError(-3);
  }
  return unsigned;
}

// Returns `value` if it is an integer from `min` to `max`, the range of a u32 argument by
// default. The module would otherwise wrap it, so that 2 ** 32 + 1 or 1.9 acts as 1 and NaN
// as 0.
function integer(value, what, min = 0, max = 0xffffffff) {
  if (!Number.isInteger(value) || value < min || value > max) {
    throw new RangeError(`${what} must be an integer from ${min} to ${max}, not ${String(value)}`);
  }
  return value;
}

// Typed arrays whose every value is an integer from 0 to the given maximum.
const UNSIGNED = [
  [Uint8Array, 0xff],
  [Uint8ClampedArray, 0xff],
  [Uint16Array, 0xffff],
  [Uint32Array, 0xffffffff],
];

// Throws RangeError unless every value of `values` is an integer from 0 to `max`, which the
// module would otherwise wrap like a single argument.
function integers(values, what, max) {
  if (UNSIGNED.some(([type, limit]) => values instanceof type && limit <= max)) {
    return;
  }
  for (let i = 0; i < values.length; i++) {
    const value = values[i];
    if (!Number.isInteger(value) || value < 0 || value > max) {
      throw new RangeError(`${what} must hold integers from 0 to ${max}, not ${String(value)}`);
    }
  }
}

// Returns `part`, or a copy if it is a view of the WebAssembly memory: the next call can grow
// the memory, which detaches every view of it.
function owned(part) {
  return part.buffer === memory() ? part.slice() : part;
}

// Writes the parts one after another into the byte input.
function input(...parts) {
  const copies = parts.map(owned);
  const length = copies.reduce((sum, part) => sum + part.length, 0);
  // Ask for the address first: the call can grow the memory and detach older buffers.
  const at = address(lib().octo_input(length));
  const view = new Uint8Array(memory(), at, length);
  let offset = 0;
  for (const part of copies) {
    view.set(part, offset);
    offset += part.length;
  }
}

// Writes a flat list of numbers into the word input and returns the number of items. Call it
// after input(); a view of the memory passed to both must go through owned() before input().
function wordInput(values, columns, what) {
  if (values.length % columns !== 0) {
    throw new RangeError(`${what} must hold ${columns} numbers per item`);
  }
  integers(values, what, 0xffffffff);
  if (values.length > 0) {
    const copy = owned(values);
    const at = address(lib().octo_words(copy.length));
    new Uint32Array(memory(), at, copy.length).set(copy);
  }
  return values.length / columns;
}

// Checks the size of an RGBA image.
function imageSize(image) {
  integer(image.width, 'image width');
  integer(image.height, 'image height');
}

// Writes an RGBA image and, after it, palette colors into the byte input. Returns the number
// of colors.
function imageInput(image, palette = []) {
  imageSize(image);
  if (image.data.length !== image.width * image.height * 4) {
    throw new RangeError('image data must hold width * height * 4 bytes');
  }
  const colors = rgbaBytes(palette);
  input(image.data, colors);
  return colors.length / 4;
}

function output(length) {
  return new Uint8Array(memory(), address(lib().octo_output()), length);
}

function words(length) {
  return new Uint32Array(memory(), address(lib().octo_word_output()), length);
}

function rgbaBytes(colors) {
  if (colors.length % 4 !== 0) {
    throw new RangeError('colors must hold 4 bytes (RGBA) per color');
  }
  integers(colors, 'colors', 0xff);
  return colors;
}

const created = Symbol('created');

export class Canvas {
  #handle;

  /** @private Use Canvas.create, Canvas.decodePng or canvas.template. */
  constructor(token, handle) {
    if (token !== created) {
      throw new TypeError('use Canvas.create or Canvas.decodePng');
    }
    this.#handle = handle;
  }

  static create(width, height, palette) {
    integer(width, 'width');
    integer(height, 'height');
    input(rgbaBytes(palette));
    return new Canvas(created, check(lib().octo_canvas_new(width, height, palette.length / 4)));
  }

  static decodePng(png) {
    input(png);
    return new Canvas(created, check(lib().octo_canvas_decode_png(png.length)));
  }

  get width() {
    return check(lib().octo_canvas_width(this.#handle));
  }

  get height() {
    return check(lib().octo_canvas_height(this.#handle));
  }

  get(x, y) {
    integer(x, 'x');
    integer(y, 'y');
    return check(lib().octo_canvas_get(this.#handle, x, y));
  }

  apply(changes) {
    const count = wordInput(changes, 3, 'changes');
    if (check(lib().octo_canvas_apply(this.#handle, count)) === 0) {
      return null;
    }
    const view = new DataView(memory(), address(lib().octo_output()), 16);
    const word = (i) => view.getUint32(i * 4, true);
    return { x: word(0), y: word(1), width: word(2), height: word(3) };
  }

  rgba(rect) {
    const { x, y, width, height } = rect ?? { x: 0, y: 0, width: this.width, height: this.height };
    for (const [value, what] of [[x, 'x'], [y, 'y'], [width, 'width'], [height, 'height']]) {
      integer(value, what);
    }
    const length = check(lib().octo_canvas_rgba(this.#handle, x, y, width, height));
    return new Uint8ClampedArray(memory(), address(lib().octo_output()), length);
  }

  pixels() {
    const length = this.width * this.height;
    return new Uint8Array(memory(), address(lib().octo_canvas_pixels(this.#handle)), length);
  }

  palette() {
    return output(check(lib().octo_canvas_palette(this.#handle))).slice();
  }

  encodePng() {
    return output(check(lib().octo_canvas_encode_png(this.#handle))).slice();
  }

  template(image, width = image.width, height = image.height, dither = 'none') {
    const mode = choose(DITHER, dither, 'dither');
    imageSize(image);
    integer(width, 'width');
    integer(height, 'height');
    input(image.data);
    const handle = lib().octo_canvas_template(this.#handle, image.width, image.height, width, height, mode);
    return new Canvas(created, check(handle));
  }

  progress(template, x, y, skip = NO_SKIP) {
    placement(x, y, skip);
    const length = check(lib().octo_canvas_progress(this.#handle, template.#handle, x, y, skip));
    const result = words(length);
    return { matched: result[0], total: result[1], remaining: result.slice(2) };
  }

  damage(template, x, y, before, skip = NO_SKIP) {
    const handle = template.#handle;
    placement(x, y, skip);
    input(before);
    return words(check(lib().octo_canvas_damage(this.#handle, handle, x, y, skip))).slice();
  }

  setPalette(palette, remap = []) {
    const colors = rgbaBytes(palette);
    integers(remap, 'remap', 0xffffffff);
    // An index past 255 is outside every palette, and would wrap in the byte input.
    if (Array.prototype.some.call(remap, (index) => index > 0xff)) {
      throw new OctoError(-5, 'remap must hold palette indices from 0 to 255');
    }
    input(colors, remap);
    check(lib().octo_canvas_set_palette(this.#handle, colors.length / 4, remap.length));
  }

  outline(index, transparent, side = 'outside', connectivity = 'four') {
    const sideCode = choose(SIDES, side, 'side');
    const neighbours = choose(CONNECTIVITY, connectivity, 'connectivity');
    integer(index, 'index');
    integer(transparent, 'transparent');
    const handle = lib().octo_canvas_outline(this.#handle, index, transparent, sideCode, neighbours);
    return new Canvas(created, check(handle));
  }

  orphanPixels() {
    return words(check(lib().octo_canvas_lint(this.#handle, ORPHAN_PIXEL))).slice();
  }

  doublePixels() {
    return words(check(lib().octo_canvas_lint(this.#handle, DOUBLE_PIXEL))).slice();
  }

  unusedColors() {
    return words(check(lib().octo_canvas_lint(this.#handle, UNUSED_COLOR))).slice();
  }

  fixOrphanPixels(findings) {
    return this.#fix(ORPHAN_PIXEL, findings);
  }

  fixDoublePixels(findings) {
    return this.#fix(DOUBLE_PIXEL, findings);
  }

  #fix(rule, findings) {
    const count = wordInput(findings, 2, 'findings');
    return words(check(lib().octo_canvas_fix(this.#handle, rule, count))).slice();
  }

  free() {
    if (this.#handle !== 0) {
      check(lib().octo_canvas_free(this.#handle));
      this.#handle = 0;
    }
  }
}

// Checks where a template goes and which index it skips.
function placement(x, y, skip) {
  integer(x, 'x');
  integer(y, 'y');
  integer(skip, 'skip');
}

export function decodePng(png) {
  input(png);
  const length = check(lib().octo_decode_png(png.length));
  const bytes = output(length);
  const view = new DataView(bytes.buffer, bytes.byteOffset, 8);
  return {
    width: view.getUint32(0, true),
    height: view.getUint32(4, true),
    data: new Uint8ClampedArray(bytes.subarray(8)),
  };
}

export function mask(width, height, shape) {
  const code = choose(SHAPES, shape, 'shape');
  integer(width, 'width');
  integer(height, 'height');
  return output(check(lib().octo_mask(width, height, code))).slice();
}

export function maskFromAlpha(image) {
  imageSize(image);
  input(image.data);
  return output(check(lib().octo_mask_from_alpha(image.width, image.height))).slice();
}

export function readPalette(text) {
  const bytes = encoder.encode(text);
  input(bytes);
  return output(check(lib().octo_palette_read(bytes.length))).slice();
}

function writePalette(format, colors, name = '') {
  const bytes = encoder.encode(name);
  input(rgbaBytes(colors), bytes);
  return decoder.decode(output(check(lib().octo_palette_write(format, colors.length / 4, bytes.length))));
}

export function writeHex(colors) {
  return writePalette(0, colors);
}

export function writeGpl(colors, name) {
  return writePalette(1, colors, name);
}

export function writePal(colors) {
  return writePalette(2, colors);
}

export function line(x0, y0, x1, y1) {
  for (const [value, what] of [[x0, 'x0'], [y0, 'y0'], [x1, 'x1'], [y1, 'y1']]) {
    integer(value, what, -0x80000000, 0x7fffffff);
  }
  const length = check(lib().octo_line(x0, y0, x1, y1));
  return new Int32Array(memory(), address(lib().octo_word_output()), length).slice();
}

export function generatePalette(image, colors) {
  integer(colors, 'colors');
  imageInput(image);
  return output(check(lib().octo_generate_palette(image.width, image.height, colors))).slice();
}

export function offPalette(image, palette) {
  const colors = imageInput(image, palette);
  return words(check(lib().octo_rgba_lint(image.width, image.height, colors, OFF_PALETTE))).slice();
}

export function semiTransparentPixels(image) {
  imageInput(image);
  return words(check(lib().octo_rgba_lint(image.width, image.height, 0, SEMI_TRANSPARENT_PIXEL))).slice();
}

function fixRgba(image, palette, rule, findings) {
  // imageInput() can grow the memory, which detaches a view of it.
  const list = owned(findings);
  const colors = imageInput(image, palette);
  const count = wordInput(list, 2, 'findings');
  return words(check(lib().octo_rgba_fix(image.width, image.height, colors, rule, count))).slice();
}

export function fixOffPalette(image, palette, findings) {
  return fixRgba(image, palette, OFF_PALETTE, findings);
}

export function fixSemiTransparentPixels(image, findings) {
  return fixRgba(image, [], SEMI_TRANSPARENT_PIXEL, findings);
}

export function nearDuplicateColors(palette, threshold = NEAR_DUPLICATE_DISTANCE) {
  input(rgbaBytes(palette));
  return words(check(lib().octo_near_duplicate_colors(palette.length / 4, threshold))).slice();
}

function fixPalette(palette, rule, findings, columns) {
  // input() can grow the memory, which detaches a view of it.
  const list = owned(findings);
  input(rgbaBytes(palette));
  const count = wordInput(list, columns, 'findings');
  const bytes = output(check(lib().octo_palette_fix(palette.length / 4, rule, count)));
  return { palette: bytes.slice(256), remap: bytes.slice(0, 256) };
}

export function fixUnusedColors(palette, findings) {
  return fixPalette(palette, UNUSED_COLOR, findings, 1);
}

export function fixNearDuplicateColors(palette, findings) {
  return fixPalette(palette, NEAR_DUPLICATE_COLOR, findings, 2);
}
