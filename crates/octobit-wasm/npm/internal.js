// Helpers shared by index.js, documents.js and the entries that use it. Not part of the public API.
//
// Each entry loads its own WebAssembly module, so the helpers that touch memory come from
// bind(), which takes a function that returns the instance's exports. This file keeps no state
// of its own.

const ERRORS = {
  [-1]: ['invalid-handle', 'the object was freed'],
  [-2]: ['invalid-argument', 'a size, length or option is not allowed'],
  [-3]: ['out-of-memory', 'the result does not fit in memory'],
  [-4]: ['out-of-bounds', 'a pixel or rectangle lies outside the canvas'],
  [-5]: ['index-out-of-palette', 'a palette index is not in the palette'],
  [-6]: ['invalid-png', 'the bytes are not a PNG that this function can read'],
  [-7]: ['invalid-palette', 'a palette needs 1 to 256 colors'],
  [-8]: ['invalid-palette-file', 'the text is not a palette file'],
  [-9]: ['unknown-layer', 'no layer has this id'],
  [-10]: ['not-pixel-layer', 'the layer is a group, not a pixel layer'],
  [-11]: ['locked', 'the layer is locked'],
  [-12]: ['frame-out-of-range', 'the frame does not exist'],
  [-13]: ['invalid-move', 'a layer cannot be placed relative to itself or its subtree'],
  [-14]: ['too-deep', 'layers cannot be nested deeper than 32 levels'],
  [-15]: ['last-frame', 'the only frame cannot be removed'],
  [-16]: ['format-mismatch', 'the pixels have another format than the layer'],
  [-17]: ['no-transparent-index', 'empty indexed pixels need a transparent index'],
  [-18]: ['invalid-octo', 'the bytes are not a valid .octo file'],
  [-19]: ['unsupported-octo', 'the .octo file has a version or feature this library does not read'],
  [-20]: ['draft', 'the .octo file is a draft, and drafts are not allowed'],
  [-21]: ['limit', 'a limit of the .octo format is exceeded'],
  [-22]: ['crashed', 'the WebAssembly module crashed in an earlier call; await init() to start a new one; the old objects are lost'],
  [-23]: ['stroke-in-progress', 'a stroke is in progress'],
  [-24]: ['no-layer', 'there is no layer to draw on'],
  [-25]: ['interrupted', 'the undo step of the stroke ended before the stroke'],
  [-26]: ['already-recording', 'the editor records already'],
};
const CRASHED = -22;

// Keeps a leading byte order mark, which is part of the text here.
export const decoder = new TextDecoder('utf-8', { ignoreBOM: true });

export class OctoError extends Error {
  constructor(code, detail) {
    const [name, message] = ERRORS[code] ?? ['unknown', `error code ${code}`];
    super(detail ?? message);
    this.name = 'OctoError';
    this.code = name;
  }
}

// Loads and holds the module of one entry. `init` is the public function of the same name, and
// `current` returns the exports of the module, or null before the first load.
export function loader(file) {
  let module = null;
  let exports = null;
  let loading = null;
  let pending = false;

  // The exports of a crashed module stay until the new ones are there, so that every call
  // until then, also after a load that failed, says `crashed`.
  async function start(source) {
    try {
      const next = module ?? (await compile(source, file));
      ({ exports } = await WebAssembly.instantiate(next, {}));
      module = next;
    } finally {
      pending = false;
    }
  }

  return {
    current: () => exports,
    init(source) {
      if (!pending && (exports === null || crashed(exports))) {
        pending = true;
        loading = start(source);
      }
      return loading;
    },
  };
}

// Compiles a module from any source `init` takes.
async function compile(source, file) {
  if (source instanceof WebAssembly.Module) {
    return source;
  }
  if (source instanceof URL || typeof source === 'string') {
    return compileResponse(fetch(source), file);
  }
  if (source instanceof Response || source instanceof Promise) {
    return compileResponse(source, file);
  }
  return WebAssembly.compile(source);
}

// Whether an earlier call into the module crashed. A crash leaves the module's state open, so
// every later call returns this code; finding out needs no work on calls that do not crash.
export function crashed(exports) {
  return exports.octo_output_len() === CRASHED;
}

// Throws for an object that a module loaded before a crash made. Its handle could name another
// object in the module that is loaded now.
export function checkHome(home, exports) {
  if (home !== exports) {
    throw new OctoError(-1, 'the object is gone: the WebAssembly module was loaded again after a crash');
  }
}

async function compileResponse(pending, file) {
  const response = await pending;
  if (!response.ok) {
    throw new Error(`cannot load ${file}: HTTP ${response.status}`);
  }
  if (response.headers.get('content-type') === 'application/wasm') {
    return WebAssembly.compileStreaming(response);
  }
  return WebAssembly.compile(await response.arrayBuffer());
}

export function choose(options, value, what) {
  if (!Object.hasOwn(options, value)) {
    throw new RangeError(`unknown ${what} '${value}', use ${Object.keys(options).join(', ')}`);
  }
  return options[value];
}

// Returns `value` if it is an integer from `min` to `max`, the range of a u32 argument by
// default. The module would otherwise wrap it, so that 2 ** 32 + 1 or 1.9 acts as 1 and NaN
// as 0.
export function integer(value, what, min = 0, max = 0xffffffff) {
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
export function integers(values, what, max) {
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

// Returns a Uint8Array as it is and an ArrayBuffer as a Uint8Array. Looks at the tag, because
// `instanceof` is false for objects from another realm, such as an iframe or a test runner.
export function byteArray(value, what) {
  const tag = Object.prototype.toString.call(value);
  if (tag === '[object Uint8Array]') {
    return value;
  }
  if (tag === '[object ArrayBuffer]') {
    return new Uint8Array(value);
  }
  throw new TypeError(`${what} takes a Uint8Array or an ArrayBuffer`);
}

// Returns the size and the data of an image after checking them. Use only these: a getter of
// `image` could return something else the next time.
export function checkImage({ width, height, data }, bytesPerPixel) {
  integer(width, 'image width');
  integer(height, 'image height');
  if (data.length !== width * height * bytesPerPixel) {
    throw new RangeError(`image data must hold width * height * ${bytesPerPixel} bytes`);
  }
  integers(data, 'image data', 0xff);
  return { width, height, data };
}

export function rgbaBytes(colors) {
  if (colors.length % 4 !== 0) {
    throw new RangeError('colors must hold 4 bytes (RGBA) per color');
  }
  integers(colors, 'colors', 0xff);
  return colors;
}

// Returns the helpers that read and write the memory of one module. `lib` returns its
// exports, or throws before the module is loaded.
export function bind(lib) {
  function memory() {
    return lib().memory.buffer;
  }

  function address(value) {
    const unsigned = value >>> 0;
    if (unsigned === 0) {
      check(lib().octo_output_len()); // tells a crash from missing memory
      throw new OctoError(-3);
    }
    return unsigned;
  }

  function output(length) {
    return new Uint8Array(memory(), address(lib().octo_output()), length);
  }

  function words(length) {
    return new Uint32Array(memory(), address(lib().octo_word_output()), length);
  }

  function check(result) {
    if (result < 0) {
      // -8 and every code from -9 down but a crash put their message into the output.
      const detail = result <= -8 && result !== CRASHED ? decoder.decode(output(lib().octo_output_len())) : undefined;
      throw new OctoError(result, detail);
    }
    return result;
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

  return { memory, address, output, words, check, owned, input, wordInput };
}
