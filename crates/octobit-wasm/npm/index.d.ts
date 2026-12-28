// Types for @octobit-dev/lib, written by hand next to index.js.

/** How `Canvas.template` handles colors between palette colors. */
export type Dither = 'none' | 'bayer' | 'floyd-steinberg';

/** A canvas outline for `mask`. Every shape is as large as the canvas allows. */
export type Shape = 'full' | 'square' | 'circle' | 'triangle';

/** Which side of a shape's edge `Canvas.outline` draws on. */
export type OutlineSide = 'outside' | 'inside';

/**
 * Which pixels are next to each other: `four` for left, right, above and below, `eight` with
 * the diagonal ones too.
 */
export type Connectivity = 'four' | 'eight';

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
  | 'crashed'
  | 'unknown-layer'
  | 'not-pixel-layer'
  | 'locked'
  | 'frame-out-of-range'
  | 'invalid-move'
  | 'too-deep'
  | 'last-frame'
  | 'format-mismatch'
  | 'no-transparent-index'
  | 'invalid-octo'
  | 'unsupported-octo'
  | 'draft'
  | 'limit'
  | 'unknown';

/**
 * Every error from the engine. A failed call changes nothing. For `invalid-palette-file` the
 * message names the format and line, for example `HEX line 2 is not valid, expected a color line`.
 * The codes from `unknown-layer` on come from `@octobit-dev/lib/document`, whose messages
 * name the layer, frame or chunk.
 *
 * A call in which the WebAssembly module crashes throws `WebAssembly.RuntimeError`, or
 * `RangeError` when the JavaScript stack was full. Every later call into that module throws
 * `crashed`, also while `init()` starts a new one and after an `init()` that failed. Objects
 * from before the crash are lost: with the new module they throw `invalid-handle`, and
 * `free()` does nothing. The two entries have a module each and crash separately.
 *
 * Arguments of the wrong form throw `RangeError` before the engine runs: a size, coordinate,
 * index or count, or a value in a list of them, that is not an integer from 0 to 2^32 - 1,
 * image or color bytes that are not integers from 0 to 255, image data of the wrong length, a
 * list with the wrong number of values per item or an unknown option name.
 */
export class OctoError extends Error {
  readonly name: 'OctoError';
  readonly code: ErrorCode;
}

/**
 * Loads the WebAssembly module. Call it once and await it before anything else; later calls
 * return the same promise. After a crash (see `OctoError`) it starts a new module from the file
 * it has already loaded, so `await init()` is enough, whatever the first call took.
 *
 * Without an argument it fetches `octobit.wasm` next to this file, which works in browsers and
 * bundlers. In Node, pass the bytes:
 * `await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit.wasm'))))`.
 */
export function init(
  source?: URL | string | Response | Promise<Response> | BufferSource | WebAssembly.Module,
): Promise<void>;

/**
 * The stable ids of the lint rules, for naming them in JSON or SARIF. Ids never change once
 * released.
 */
export const RULES: {
  readonly orphanPixel: 'orphan-pixel';
  readonly offPalette: 'off-palette';
  readonly doublePixel: 'double-pixel';
  readonly unusedColor: 'unused-color';
  readonly nearDuplicateColor: 'near-duplicate-color';
  readonly semiTransparentPixel: 'semi-transparent-pixel';
};

/** A lint rule id. */
export type RuleId = (typeof RULES)[keyof typeof RULES];

/**
 * The default threshold of `nearDuplicateColors`: an OKLab distance of 0.02, about the
 * smallest difference people see between two colors side by side.
 */
export const NEAR_DUPLICATE_DISTANCE: number;

/**
 * A palette edit from `fixUnusedColors` or `fixNearDuplicateColors`. `canvas.setPalette(palette,
 * remap)` applies it to a canvas.
 */
export interface PaletteFix {
  /** The new palette, 4 bytes (RGBA) per color. A copy. */
  palette: Uint8Array<ArrayBuffer>;
  /**
   * 256 bytes: the new index for every old index. Removed colors map to the nearest or merged
   * remaining color. A copy.
   */
  remap: Uint8Array<ArrayBuffer>;
}

/** Decodes any PNG of at most 64 Mi pixels to RGBA. Returns a copy. */
export function decodePng(png: Uint8Array | ArrayBuffer): {
  width: number;
  height: number;
  data: Uint8ClampedArray<ArrayBuffer>;
};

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
  remaining: Uint32Array<ArrayBuffer>;
}

/**
 * Returns the usable pixels of a `width` x `height` canvas with the outline `shape`, one byte
 * per pixel row by row: 1 for usable, 0 for not. A pixel is usable when its center lies inside
 * the shape or on its edge. `square` is the largest centered square, with an extra free pixel
 * on the right or bottom when the space does not split evenly; `circle` is inscribed in it;
 * `triangle` has its base along the bottom edge and its apex at the middle of the top edge.
 * Returns a copy.
 */
export function mask(width: number, height: number, shape: Shape): Uint8Array<ArrayBuffer>;

/**
 * Returns the mask of an image, in the format of `mask`: a pixel is usable when its alpha is
 * 128 or more. Returns a copy.
 */
export function maskFromAlpha(image: RgbaImage): Uint8Array<ArrayBuffer>;

/**
 * Reads a palette file: GIMP `.gpl` if the first non-empty line is `GIMP Palette`, JASC `.pal`
 * if it is `JASC-PAL`, otherwise Lospec `.hex`. Returns the colors, 4 bytes (RGBA) each, in
 * the form `Canvas.create` takes. Throws `invalid-palette-file` with the line in the message.
 */
export function readPalette(text: string): Uint8Array<ArrayBuffer>;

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
 * the longer axis, and the reverse line has the same pixels. Points are 32-bit signed
 * integers and may be negative, for a line that starts or ends off the canvas; other numbers
 * throw `RangeError`. Returns a copy.
 */
export function line(x0: number, y0: number, x1: number, y1: number): Int32Array<ArrayBuffer>;

/**
 * A canvas of palette indices and its palette, stored in WebAssembly memory. Free it with
 * `free()` when done; JavaScript's garbage collector does not see that memory.
 *
 * Methods that return `Uint8Array` or `Uint8ClampedArray` views say so. A view shows WebAssembly
 * memory directly and is valid only until the next call into the library, which may take it
 * as an argument. Copy it with `.slice()` to keep it.
 */
export class Canvas {
  private constructor();

  /**
   * Creates a canvas filled with palette index 0.
   * @param palette 1 to 256 colors, 4 bytes (RGBA) each.
   */
  static create(width: number, height: number, palette: ArrayLike<number>): Canvas;

  /**
   * Creates a canvas from palette indices, one byte per pixel, row by row: the format of
   * `pixels()`. The bytes are copied. Throws `index-out-of-palette` for an index the palette
   * does not have, and `RangeError` unless there are exactly `width * height` bytes.
   * @param palette 1 to 256 colors, 4 bytes (RGBA) each.
   */
  static fromPixels(
    width: number,
    height: number,
    palette: ArrayLike<number>,
    pixels: Uint8Array | ArrayBuffer,
  ): Canvas;

  /** Creates a canvas from an indexed PNG, with the PNG's palette. At most 64 Mi pixels. */
  static decodePng(png: Uint8Array | ArrayBuffer): Canvas;

  readonly width: number;
  readonly height: number;

  /** Returns the palette index of one pixel. */
  get(x: number, y: number): number;

  /**
   * Sets pixels from a flat list of x, y and palette index for every pixel. Either every
   * change is valid and applied, or the call throws and nothing changes. Returns the rectangle
   * around the listed pixels, or `null` for an empty list. For a few pixels far apart on a
   * large canvas, drawing each pixel is faster than drawing that rectangle.
   */
  apply(changes: ArrayLike<number>): Rect | null;

  /**
   * Returns the RGBA colors of a rectangle, the whole canvas by default, as a view. For a
   * browser canvas: `ctx.putImageData(new ImageData(canvas.rgba(rect), rect.width), rect.x, rect.y)`.
   */
  rgba(rect?: Rect): Uint8ClampedArray<ArrayBuffer>;

  /** Returns the palette indices, row by row, as a view. Only read it: writes are not checked. */
  pixels(): Uint8Array<ArrayBuffer>;

  /** Returns a copy of the palette, 4 bytes (RGBA) per color. */
  palette(): Uint8Array<ArrayBuffer>;

  /**
   * Encodes the canvas as an indexed PNG. Returns a copy. Throws `invalid-argument` for a
   * canvas of more than 64 Mi pixels, such as 8193x8192, which no function here would read
   * back.
   */
  encodePng(): Uint8Array<ArrayBuffer>;

  /**
   * Turns an image, for example a photo, into a new canvas in this canvas's palette:
   * downscaled to `width` x `height` (at most the image size), then every pixel mapped to the
   * nearest palette color in OKLab, with optional dithering; `bayer` uses a 4x4 matrix. The
   * result is the same on every device. A pixel with alpha below 128 takes the first fully
   * transparent palette color. Without one, it takes the color nearest to its RGB, which is
   * often black, so draw the image on a background first.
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
  damage(template: Canvas, x: number, y: number, before: Uint8Array, skip?: number): Uint32Array<ArrayBuffer>;

  /**
   * Replaces the palette. With `remap`, every pixel first takes `remap[index]`, as after
   * `fixUnusedColors` or `fixNearDuplicateColors`. Either every pixel ends up inside the new
   * palette and the canvas changes, or the call throws and nothing changes. It throws
   * `invalid-argument` if `remap` does not cover an index the canvas uses, and
   * `index-out-of-palette` if a pixel would end up outside the new palette or `remap` holds an
   * index above 255. A `remap` value that is not an integer from 0 to 2^32 - 1 throws
   * `RangeError`.
   * @param palette 1 to 256 colors, 4 bytes (RGBA) each.
   * @param remap the new index for every old index. It must cover every index the canvas
   * uses, not the whole old palette. Empty or left out, the indices stay as they are.
   */
  setPalette(palette: ArrayLike<number>, remap?: ArrayLike<number>): void;

  /**
   * Draws a 1-pixel outline of palette index `index` around the shapes: every pixel whose
   * index is not `transparent`. `outside` turns transparent pixels next to a shape into the
   * outline, `inside` the shape's own edge pixels. The image border is not an edge. Returns a
   * new canvas with the same palette. Both indices must be in the palette.
   */
  outline(index: number, transparent: number, side?: OutlineSide, connectivity?: Connectivity): Canvas;

  /**
   * Finds orphan pixels: pixels with no neighbour of their own index among the 8 around them.
   * Returns x and y for every pixel, in row order. A copy. Rule id `orphan-pixel`.
   */
  orphanPixels(): Uint32Array<ArrayBuffer>;

  /**
   * Finds doubles: the corner pixel of an L in a 1-pixel line, which makes the line look 2
   * pixels thick. Returns x and y for every pixel, in row order. A copy. Rule id `double-pixel`.
   */
  doublePixels(): Uint32Array<ArrayBuffer>;

  /** Returns the palette indices no pixel uses, in order. A copy. Rule id `unused-color`. */
  unusedColors(): Uint32Array<ArrayBuffer>;

  /**
   * Returns the changes that fix orphan findings. Orphans are fixed in row order, and each
   * takes the most common index among its neighbours that are not orphans or are already
   * fixed, or among all of them if there are none. Returns x, y and index for every changed
   * pixel, in row order: the format `apply` takes. A copy.
   * @param findings x and y for every pixel, as `orphanPixels` returns them. Each must lie
   * inside the canvas; pixels that are not orphans are skipped.
   */
  fixOrphanPixels(findings: ArrayLike<number>): Uint32Array<ArrayBuffer>;

  /**
   * Returns the changes that fix double findings: each double takes the most common other
   * index among its neighbours, so the line stays connected. Returns x, y and index for every changed pixel,
   * in row order: the format `apply` takes. A copy.
   * @param findings x and y for every pixel, as `doublePixels` returns them. Each must lie
   * inside the canvas; pixels that are not doubles are skipped.
   */
  fixDoublePixels(findings: ArrayLike<number>): Uint32Array<ArrayBuffer>;

  /** Frees the canvas. Later calls on it throw `invalid-handle`; `free()` again does nothing. */
  free(): void;
}

/**
 * Picks a palette of at most `colors` colors, 1 to 256, for an image with k-means in OKLab,
 * with no randomness. Colors are opaque and sorted by lightness; if the image has pixels with
 * alpha below 128, transparent black comes first and takes one of the slots. An image with
 * few colors gets exactly those. Counting the colors needs up to 8 bytes of scratch memory
 * per pixel. Returns the colors, 4 bytes (RGBA) each, in the form `Canvas.create` takes. A
 * copy.
 */
export function generatePalette(image: RgbaImage, colors: number): Uint8Array<ArrayBuffer>;

/**
 * Finds pixels of an image whose exact RGBA color is not in `palette`. A fully transparent
 * pixel is on the palette when the palette has any fully transparent color. Returns x and y
 * for every pixel, in row order. A copy. Rule id `off-palette`.
 * @param palette 1 to 256 colors, 4 bytes (RGBA) each.
 */
export function offPalette(image: RgbaImage, palette: ArrayLike<number>): Uint32Array<ArrayBuffer>;

/**
 * Finds pixels with alpha between 1 and 254. Returns x and y for every pixel, in row order.
 * A copy. Rule id `semi-transparent-pixel`.
 */
export function semiTransparentPixels(image: RgbaImage): Uint32Array<ArrayBuffer>;

/**
 * Returns the changes that fix off-palette findings: each pixel takes the nearest palette
 * color in OKLab, as `Canvas.template` maps colors without dithering. Returns x, y, red,
 * green, blue and alpha for every changed pixel, in row order. A copy.
 * @param findings x and y for every pixel, as `offPalette` returns them. Each must lie inside
 * the image; pixels that are not off the palette are skipped.
 */
export function fixOffPalette(
  image: RgbaImage,
  palette: ArrayLike<number>,
  findings: ArrayLike<number>,
): Uint32Array<ArrayBuffer>;

/**
 * Returns the changes that fix semi-transparent findings: alpha 128 and above becomes 255,
 * below 128 becomes 0. Returns x, y, red, green, blue and alpha for every changed pixel, in row
 * order. A copy.
 * @param findings x and y for every pixel, as `semiTransparentPixels` returns them. Each must
 * lie inside the image; pixels that are not semi-transparent are skipped.
 */
export function fixSemiTransparentPixels(image: RgbaImage, findings: ArrayLike<number>): Uint32Array<ArrayBuffer>;

/**
 * Finds pairs of palette colors with the same alpha and an OKLab distance below `threshold`.
 * Two fully transparent colors and exact duplicates are always pairs when `threshold` is
 * above 0, however small. Returns the lower and the higher index of every pair, sorted. A copy. Rule id
 * `near-duplicate-color`. Throws `invalid-argument` for a threshold below 0 or NaN.
 * @param palette 1 to 256 colors, 4 bytes (RGBA) each.
 */
export function nearDuplicateColors(palette: ArrayLike<number>, threshold?: number): Uint32Array<ArrayBuffer>;

/**
 * Returns the palette without the unused colors in `findings`. Later colors move down to fill
 * the gaps; if every color is listed, color 0 stays. Throws `index-out-of-palette` for an index
 * outside the palette.
 * @param findings one palette index per color, as `Canvas.unusedColors` returns them.
 */
export function fixUnusedColors(palette: ArrayLike<number>, findings: ArrayLike<number>): PaletteFix;

/**
 * Merges every pair in `findings` into its lower index and removes the higher color. Pairs
 * that share a color merge into the lowest index among them. Throws `index-out-of-palette` for
 * an index outside the palette.
 * @param findings two palette indices per pair, in either order, as `nearDuplicateColors`
 * returns them.
 */
export function fixNearDuplicateColors(
  palette: ArrayLike<number>,
  findings: ArrayLike<number>,
): PaletteFix;
