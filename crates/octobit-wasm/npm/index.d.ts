// Types for @octobit-dev/lib, written by hand next to index.js.

/** How `Canvas.template` handles colors between palette colors. */
export type Dither = 'none' | 'bayer' | 'floyd-steinberg';

/** A rectangle of pixels. */
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** RGBA pixels row by row, 4 bytes each, like the browser's `ImageData`. */
export interface RgbaImage {
  width: number;
  height: number;
  data: Uint8Array | Uint8ClampedArray;
}

export type ErrorCode =
  | 'invalid-handle'
  | 'invalid-argument'
  | 'out-of-memory'
  | 'out-of-bounds'
  | 'index-out-of-palette'
  | 'invalid-png'
  | 'invalid-palette'
  | 'unknown';

/** Every error from the engine. A failed call changes nothing. */
export class OctoError extends Error {
  readonly name: 'OctoError';
  readonly code: ErrorCode;
}

/**
 * Loads the WebAssembly module. Call it once and await it before anything else; later calls
 * return the same promise.
 *
 * Without an argument it fetches `octobit.wasm` next to this file, which works in browsers and
 * bundlers. In Node, pass the bytes:
 * `await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit.wasm'))))`.
 */
export function init(
  source?: URL | string | Response | Promise<Response> | BufferSource | WebAssembly.Module,
): Promise<void>;

/** Decodes any PNG to RGBA. Returns a copy. */
export function decodePng(png: Uint8Array): { width: number; height: number; data: Uint8ClampedArray };

/**
 * A canvas of palette indices and its palette, stored in WebAssembly memory. Free it with
 * `free()` when done; JavaScript's garbage collector does not see that memory.
 *
 * Methods that return `Uint8Array` or `Uint8ClampedArray` views say so. A view shows WebAssembly
 * memory directly and is valid only until the next call into the library. Copy it with
 * `.slice()` to keep it.
 */
export class Canvas {
  private constructor();

  /**
   * Creates a canvas filled with palette index 0.
   * @param palette 1 to 256 colors, 4 bytes (RGBA) each.
   */
  static create(width: number, height: number, palette: ArrayLike<number>): Canvas;

  /** Creates a canvas from an indexed PNG, with the PNG's palette. */
  static decodePng(png: Uint8Array): Canvas;

  readonly width: number;
  readonly height: number;

  /** Returns the palette index of one pixel. */
  get(x: number, y: number): number;

  /**
   * Sets pixels from a flat list of x, y and palette index for every pixel. Either every
   * change is valid and applied, or the call throws and nothing changes. Returns the rectangle
   * around the listed pixels, or `null` for an empty list.
   */
  apply(changes: ArrayLike<number>): Rect | null;

  /**
   * Returns the RGBA colors of a rectangle, the whole canvas by default, as a view. For a
   * browser canvas: `ctx.putImageData(new ImageData(canvas.rgba(rect), rect.width), rect.x, rect.y)`.
   */
  rgba(rect?: Rect): Uint8ClampedArray;

  /** Returns the palette indices, row by row, as a view. */
  pixels(): Uint8Array;

  /** Returns a copy of the palette, 4 bytes (RGBA) per color. */
  palette(): Uint8Array;

  /** Encodes the canvas as an indexed PNG. Returns a copy. */
  encodePng(): Uint8Array;

  /**
   * Turns an image, for example a photo, into a new canvas in this canvas's palette:
   * downscaled to `width` x `height` (at most the image size), then every pixel mapped to the
   * nearest palette color in OKLab, with optional dithering. The result is the same on every
   * device.
   */
  template(image: RgbaImage, width?: number, height?: number, dither?: Dither): Canvas;

  /** Frees the canvas. Later calls on it throw `invalid-handle`; `free()` again does nothing. */
  free(): void;
}
