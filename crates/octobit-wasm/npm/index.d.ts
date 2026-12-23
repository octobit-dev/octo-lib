// Types for @octobit-dev/lib, written by hand next to index.js.

/** How `Canvas.template` handles colors between palette colors. */
export type Dither = 'none' | 'bayer' | 'floyd-steinberg';

/** A canvas outline for `mask`. Every shape is as large as the canvas allows. */
export type Shape = 'full' | 'square' | 'circle' | 'triangle';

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
  | 'invalid-palette-file'
  | 'unknown';

/**
 * Every error from the engine. A failed call changes nothing. For `invalid-palette-file` the
 * message names the format and line, for example `HEX line 2 is not valid, expected a color line`.
 */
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
 * How much of a template a canvas already shows. `Canvas.progress` returns it.
 */
export interface Progress {
  /** Template pixels that the canvas already matches. */
  matched: number;
  /** Template pixels that count: not skipped and inside the canvas. */
  total: number;
  /**
   * The canvas pixels that still differ, in row order, as x, y and template index for every
   * pixel: the format `Canvas.apply` takes. Applying them completes the template. A copy.
   */
  remaining: Uint32Array;
}

/**
 * Returns the usable pixels of a `width` x `height` canvas with the outline `shape`, one byte
 * per pixel row by row: 1 for usable, 0 for not. A pixel is usable when its center lies inside
 * the shape or on its edge. `square` is the largest centered square, with an extra free pixel
 * on the right or bottom when the space does not split evenly; `circle` is inscribed in it;
 * `triangle` has its base along the bottom edge and its apex at the middle of the top edge.
 * Returns a copy.
 */
export function mask(width: number, height: number, shape: Shape): Uint8Array;

/**
 * Returns the mask of an image, in the format of `mask`: a pixel is usable when its alpha is
 * 128 or more. Returns a copy.
 */
export function maskFromAlpha(image: RgbaImage): Uint8Array;

/**
 * Reads a palette file: GIMP `.gpl` if the first non-empty line is `GIMP Palette`, JASC `.pal`
 * if it is `JASC-PAL`, otherwise Lospec `.hex`. Returns the colors, 4 bytes (RGBA) each, in
 * the form `Canvas.create` takes. Throws `invalid-palette-file` with the line in the message.
 */
export function readPalette(text: string): Uint8Array;

/**
 * Writes a Lospec `.hex` file: one line per color, `rrggbb`, or `rrggbbaa` for colors that are
 * not opaque.
 * @param colors 1 to 256 colors, 4 bytes (RGBA) each.
 */
export function writeHex(colors: ArrayLike<number>): string;

/**
 * Writes a GIMP `.gpl` file with `name` in its `Name:` line. Colors that are not opaque add an
 * alpha column, which GIMP 3 and Aseprite read and older GIMP versions do not.
 * @param colors 1 to 256 colors, 4 bytes (RGBA) each.
 */
export function writeGpl(colors: ArrayLike<number>, name: string): string;

/**
 * Writes a JASC `.pal` file with `\r\n` line endings. Throws `invalid-palette-file` for a
 * color that is not opaque, because the format has no alpha.
 * @param colors 1 to 256 colors, 4 bytes (RGBA) each.
 */
export function writePal(colors: ArrayLike<number>): string;

/**
 * Returns the pixels of a straight line from (`x0`, `y0`) to (`x1`, `y1`), both included, as
 * x and y for every pixel in drawing order. The line is Bresenham's: one pixel per step along
 * the longer axis, and the reverse line has the same pixels. Returns a copy.
 */
export function line(x0: number, y0: number, x1: number, y1: number): Uint32Array;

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

  /**
   * Compares this canvas with `template` placed with its top left corner at (`x`, `y`).
   * Indices are compared, not colors, so the template should use this canvas's palette, as
   * `template()` makes it. Template pixels outside this canvas and template pixels with index
   * `skip` do not count.
   * @param skip a palette index of the template, 0 to 255, for example a transparent one.
   */
  progress(template: Canvas, x: number, y: number, skip?: number): Progress;

  /**
   * Returns the pixels that matched `template` at (`x`, `y`) in `before` and differ now, as x,
   * y and template index for every pixel, in row order: the format `apply` takes. Applying
   * them repairs the damage. Returns a copy.
   * @param before an earlier snapshot of this canvas, `width * height` palette indices, for
   * example from `pixels().slice()`. Pass a copy, not a view.
   * @param skip a palette index of the template, 0 to 255, that does not count.
   */
  damage(template: Canvas, x: number, y: number, before: Uint8Array, skip?: number): Uint32Array;

  /** Frees the canvas. Later calls on it throw `invalid-handle`; `free()` again does nothing. */
  free(): void;
}
