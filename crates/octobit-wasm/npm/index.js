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
const NO_SKIP = 256; // no template index is skipped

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

function input(data) {
  const at = address(lib().octo_input(data.length));
  new Uint8Array(memory(), at, data.length).set(data);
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
    return check(lib().octo_canvas_get(this.#handle, x, y));
  }

  apply(changes) {
    if (changes.length % 3 !== 0) {
      throw new RangeError('changes must hold x, y and index for every pixel');
    }
    if (changes.length > 0) {
      const at = address(lib().octo_words(changes.length));
      new Uint32Array(memory(), at, changes.length).set(changes);
    }
    if (check(lib().octo_canvas_apply(this.#handle, changes.length / 3)) === 0) {
      return null;
    }
    const view = new DataView(memory(), address(lib().octo_output()), 16);
    const word = (i) => view.getUint32(i * 4, true);
    return { x: word(0), y: word(1), width: word(2), height: word(3) };
  }

  rgba(rect) {
    const { x, y, width, height } = rect ?? { x: 0, y: 0, width: this.width, height: this.height };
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
    input(image.data);
    const handle = lib().octo_canvas_template(this.#handle, image.width, image.height, width, height, mode);
    return new Canvas(created, check(handle));
  }

  progress(template, x, y, skip = NO_SKIP) {
    const length = check(lib().octo_canvas_progress(this.#handle, template.#handle, x, y, skip));
    const result = words(length);
    return { matched: result[0], total: result[1], remaining: result.slice(2) };
  }

  damage(template, x, y, before, skip = NO_SKIP) {
    const handle = template.#handle;
    input(before);
    return words(check(lib().octo_canvas_damage(this.#handle, handle, x, y, skip))).slice();
  }

  free() {
    if (this.#handle !== 0) {
      check(lib().octo_canvas_free(this.#handle));
      this.#handle = 0;
    }
  }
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
  return output(check(lib().octo_mask(width, height, code))).slice();
}

export function maskFromAlpha(image) {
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
  const length = rgbaBytes(colors).length;
  const at = address(lib().octo_input(length + bytes.length));
  const view = new Uint8Array(memory(), at, length + bytes.length);
  view.set(colors);
  view.set(bytes, length);
  return decoder.decode(output(check(lib().octo_palette_write(format, length / 4, bytes.length))));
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
  return words(check(lib().octo_line(x0, y0, x1, y1))).slice();
}
