// @octobit-dev/lib: the octo-lib engine in WebAssembly. index.d.ts documents the API.
//
// The module exports functions that take and return numbers (crates/octobit-wasm/src). This
// file turns them into classes: it writes input into buffers that Rust owns, reads results
// through views of the WebAssembly memory and turns negative return values into OctoError.
// Views are created for every read, because growing the memory detaches the old ones. The
// helpers both entries share are in internal.js.

import { OctoError, bind, choose, integer, integers, load, rgbaBytes } from './internal.js';

export { OctoError };

let wasm = null;
let loading = null;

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

export function init(source = new URL('./octobit.wasm', import.meta.url)) {
  loading ??= load(source, 'octobit.wasm').then(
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
    throw new Error('@octobit-dev/lib: await init() before the first call');
  }
  return wasm;
}

const { memory, address, output, words, check, owned, input, wordInput } = bind(lib);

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
