// Types for @octobit-dev/lib/document, written by hand next to document.js.

import type { ErrorCode, Rect, RgbaImage } from './index.js';
export { OctoError } from './index.js';
export type { ErrorCode, Rect, RgbaImage };

/**
 * Loads `octobit-document.wasm`, as `init` of the main entry loads `octobit.wasm`. Call it once
 * and await it before anything else; later calls return the same promise. After a crash it starts
 * a new module, as for the main entry, and every `Document`, its undo history and every
 * `OctoInfo` are lost. The modules of the entries are separate: each has its own `init` and
 * crashes on its own, and objects do not pass between them. `@octobit-dev/lib/editor` has all
 * of this entry too, so a page that edits imports only that one.
 *
 * Without an argument it fetches `octobit-document.wasm` next to this file. In Node, pass the
 * bytes:
 * `await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit-document.wasm'))))`.
 */
export function init(
  source?: URL | string | Response | Promise<Response> | BufferSource | WebAssembly.Module,
): Promise<void>;

/** The format a UI offers for new layers and export. Layers keep their own format. */
export type ColorMode = 'indexed' | 'rgba';

/** What a layer holds: palette indices, RGBA pixels, or only child layers. */
export type LayerKind = 'indexed' | 'rgba' | 'group';

/** How a layer mixes with what is below it, as spec/octo.md section 5.3 defines. */
export type BlendMode =
  | 'normal'
  | 'multiply'
  | 'screen'
  | 'overlay'
  | 'darken'
  | 'lighten'
  | 'hard-light'
  | 'difference'
  | 'exclusion'
  | 'addition'
  | 'subtract';

/**
 * Where a layer goes: directly above or below a layer in the same parent, or on top of the
 * children of any layer. Give at most one key, or `RangeError` is thrown; `{}` or nothing puts
 * it on top of the root list.
 */
export interface Place {
  above?: number;
  below?: number;
  inside?: number;
}

/** Palette indices row by row, one byte each. */
export interface IndexedImage {
  width: number;
  height: number;
  data: Uint8Array | Uint8ClampedArray;
}

/**
 * A layer at the time of the call. Lists run bottom to top. Any layer can have children. A
 * group composites them inside itself; a pixel layer clips them to its own pixels, as in
 * Studio, so they show only where the layer is not transparent and take its alpha.
 */
export interface Layer {
  /** Opaque id, never reused, valid while the layer exists, also across undo and redo. */
  readonly id: number;
  readonly name: string;
  readonly kind: LayerKind;
  readonly visible: boolean;
  readonly locked: boolean;
  /** 0 to 255. */
  readonly opacity: number;
  /** How the layer mixes with what is below it. */
  readonly blendMode: BlendMode;
  /** The id of its parent layer, or `null` at the root. */
  readonly parent: number | null;
  /** Child ids bottom to top, empty if it has none. */
  readonly children: readonly number[];
}

/** Where a cel's image lies on the canvas. `x` and `y` may be negative; pixels off the canvas are kept. */
export interface Cel {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
  /** 0 to 255. It multiplies the layer opacity. */
  readonly opacity: number;
}

/**
 * What a call changed, once per kind, layer and frame. `pixels`: redraw `rect` of the frame.
 * `cel`: the cel appeared, disappeared, moved or changed size or opacity, so read `cel()`
 * again. `color-mode`: no pixel looks different. Every other kind: redraw the whole canvas of
 * every frame. `layer`: a name, visibility, lock, opacity or blend mode changed. `layers`: the
 * layer tree changed. `frames`: frames were added, removed or moved, or a duration changed.
 * `canvas`: the size changed. `palette`: the palette or the transparent index changed.
 *
 * An edit that worked but has no memory for its list returns one change of each of the last
 * five kinds: read and draw everything again.
 */
export type Change =
  | { kind: 'pixels'; layer: number; frame: number; rect: Rect }
  | { kind: 'cel'; layer: number; frame: number }
  | { kind: 'layer'; layer: number }
  | { kind: 'layers' | 'frames' | 'canvas' | 'palette' | 'color-mode' };

/** What can be read from a `Document`, and from an `Editor` of `@octobit-dev/lib/editor`. */
export interface DocumentReader {
  readonly width: number;
  readonly height: number;
  readonly colorMode: ColorMode;
  /** The index that draws nothing, or `null`. */
  readonly transparentIndex: number | null;
  readonly frameCount: number;
  readonly canUndo: boolean;
  readonly canRedo: boolean;

  /** The palette, 4 bytes (RGBA) per color. A copy. */
  palette(): Uint8Array<ArrayBuffer>;

  /** How long each frame shows, in milliseconds. A copy. */
  frameDurations(): Uint32Array<ArrayBuffer>;

  /**
   * Every layer, depth first: each list bottom to top, a layer before its children.
   *
   * ```js
   * for (const layer of document.layers()) console.log(layer.id, layer.name, layer.kind);
   * ```
   */
  layers(): Layer[];

  /** One layer. Throws `unknown-layer`. */
  layer(id: number): Layer;

  /**
   * The cel of a layer in a frame, or `null` for no cel or a group. Throws `unknown-layer`
   * and `frame-out-of-range`.
   */
  cel(layer: number, frame: number): Cel | null;

  /**
   * The composite of `frame`, 0 by default, inside `rect`, the whole canvas by default, as a
   * view: RGBA bytes row by row, valid until the next call into this module. An empty
   * rectangle or one outside the canvas throws `out-of-bounds`, a missing frame
   * `frame-out-of-range`. On a large canvas, ask for tiles instead of the whole picture.
   *
   * ```js
   * const rgba = doc.composite(0, rect);
   * ctx.putImageData(new ImageData(rgba, rect.width), rect.x, rect.y);
   * ```
   */
  composite(frame?: number, rect?: Rect): Uint8ClampedArray<ArrayBuffer>;

  /**
   * The pixels of a cel's whole image, `cel().width * cel().height` pixels, 1 byte each for an
   * indexed layer and 4 for RGBA. A copy: change pixels with `writeIndexed` or `writeRgba`.
   * `null` for no cel or a group.
   */
  celPixels(layer: number, frame: number): Uint8Array<ArrayBuffer> | null;

  /** Same size, frames, palette, layers, cels, pixels and ids. History is not compared. */
  equals(other: DocumentReader): boolean;
}

/**
 * The edits of a document, each one undo step. They return the changes on a `Document` and
 * `EditEvents` on an `Editor`.
 */
export interface DocumentEdits<Result> {
  /** Removes a layer and its children. */
  removeLayer(id: number): Result;

  renameLayer(id: number, name: string): Result;

  /** Throws `invalid-move` for a place relative to the layer itself or inside its own subtree. */
  moveLayer(id: number, place?: Place): Result;

  setVisible(id: number, visible: boolean): Result;

  /** A locked layer refuses pixel writes with `locked`. */
  setLocked(id: number, locked: boolean): Result;

  /** @param opacity 0 to 255. */
  setOpacity(id: number, opacity: number): Result;

  /**
   * Sets how the layer mixes with what is below it, as spec/octo.md section 5.3 defines. A
   * layer clipped to a pixel layer mixes with that layer's pixels and never reaches outside
   * them. A normal group draws its children onto the layers below it at every opacity; a
   * group with another mode composites its children on their own first. An unknown mode
   * throws `RangeError`.
   */
  setBlendMode(id: number, mode: BlendMode): Result;

  /** Inserts a frame of 100 ms without cels at `index`, 0 to `frameCount`, the end by default. */
  addFrame(index?: number): Result;

  /** Removes a frame and its cels. Throws `last-frame` for the only one. */
  removeFrame(index: number): Result;

  moveFrame(from: number, to: number): Result;

  /** @param duration 1 to 65535 milliseconds, or it throws `invalid-argument`. */
  setFrameDuration(frame: number, duration: number): Result;

  /**
   * Writes palette indices with the top left at (`x`, `y`); the transparent index erases.
   * Creates or grows the cel; linked cels change too. Throws `locked`, `not-pixel-layer` for a
   * group, `format-mismatch` for an RGBA layer, `index-out-of-palette` and `out-of-bounds`
   * for pixels outside the canvas.
   *
   * ```js
   * doc.writeIndexed(ink, 0, 4, 4, { width: 2, height: 2, data: new Uint8Array([1, 1, 1, 1]) });
   * ```
   */
  writeIndexed(layer: number, frame: number, x: number, y: number, image: IndexedImage): Result;

  /**
   * Writes RGBA pixels; alpha 0 erases. Otherwise as `writeIndexed`, with `format-mismatch`
   * for an indexed layer.
   */
  writeRgba(layer: number, frame: number, x: number, y: number, image: RgbaImage): Result;

  /**
   * Replaces the palette, 1 to 256 colors of 4 bytes. Throws `index-out-of-palette` if a pixel
   * uses an index the new palette lacks.
   */
  setPalette(palette: ArrayLike<number>): Result;

  /** Resizes the canvas and moves every cel by the offset, which may be negative. */
  resizeCanvas(width: number, height: number, offsetX?: number, offsetY?: number): Result;
}

export interface Document extends DocumentReader, DocumentEdits<Change[]> {}

/**
 * A layered document with frames, a palette and undo history, stored in WebAssembly memory.
 * Free it with `free()` when done; JavaScript's garbage collector does not see that memory.
 *
 * Every edit is one undo step and returns its `Change`s; an empty list means no change and no
 * step. A call that throws changes nothing.
 *
 * Arguments of the wrong form throw `RangeError` before the engine runs: an id, frame, size or
 * position that is not an integer from 0 to 2^32 - 1, an opacity outside 0 to 255, an offset
 * outside the signed 32-bit range, a boolean that is not a boolean or a `Place` with two keys.
 *
 * ```js
 * import { Document, init } from '@octobit-dev/lib/document';
 *
 * await init();
 * const doc = Document.withPalette(16, 16, [0, 0, 0, 0, 255, 0, 77, 255], 0);
 * const ink = doc.addLayer('ink');
 * doc.writeIndexed(ink, 0, 2, 3, { width: 2, height: 1, data: new Uint8Array([1, 1]) });
 * const pixels = doc.composite(0); // 16 * 16 * 4 RGBA bytes, a view
 * doc.undo();
 * doc.free();
 * ```
 */
export class Document {
  private constructor();

  /**
   * An empty document: one frame of 100 ms, no layers, a palette of one transparent color that
   * is also the transparent index 0. Sides are 1 to 65535 pixels and the canvas at most 64 Mi
   * pixels, or it throws `invalid-argument`.
   *
   * ```js
   * const doc = Document.create(64, 64, 'rgba');
   * ```
   */
  static create(width: number, height: number, colorMode?: ColorMode): Document;

  /**
   * An indexed document with `palette` (1 to 256 colors, 4 bytes each) and a transparent
   * index, or `null` if every index is a color. Throws `index-out-of-palette` if the index is
   * not in the palette.
   *
   * ```js
   * const doc = Document.withPalette(32, 32, [0, 0, 0, 0, 29, 43, 83, 255], 0);
   * ```
   */
  static withPalette(
    width: number,
    height: number,
    palette: ArrayLike<number>,
    transparentIndex: number | null,
  ): Document;

  /**
   * Adds a layer of `kind`, the color mode by default, and returns its id. Its change is
   * `layers`. Throws `unknown-layer` for a place next to a missing layer and `too-deep` past
   * 32 levels.
   *
   * ```js
   * const group = doc.addLayer('effects', 'group');
   * const glow = doc.addLayer('glow', 'rgba', { inside: group });
   * ```
   */
  addLayer(name: string, kind?: LayerKind, place?: Place): number;

  undo(): Change[];
  redo(): Change[];

  /**
   * Edits until `endStep()` undo as one step. Steps nest; the outermost counts. Always call
   * `endStep()`, also after an error, or use `step()`.
   */
  beginStep(): void;
  endStep(): void;

  /**
   * Runs `fn` as one undo step and returns its result. The step ends also when `fn` throws,
   * and the error goes on to the caller; edits made before the throw stay and undo together.
   *
   * ```js
   * doc.step(() => {
   *   for (const dot of stroke) doc.writeIndexed(ink, 0, dot.x, dot.y, one);
   * });
   * ```
   */
  step<T>(fn: () => T): T;

  /** Frees the document. Later calls throw `invalid-handle`; `free()` again does nothing. */
  free(): void;
}

/**
 * What a `.octo` file keeps next to the document, carried from `readOcto` to `writeOcto`
 * unread: its name, metadata, editor state, history log and unknown chunks. `version` is that
 * of the file, 1 or 2; `writeOcto` always writes 2. Free it with `free()`.
 */
export class OctoInfo {
  private constructor();
  readonly version: 1 | 2;
  /**
   * Whether it has a history: how the drawing was made, which a program recorded. It shows
   * everything that was drawn, also what was erased since, so ask before you publish the file.
   *
   * After an edit that nobody recorded, `writeOcto` marks a gap in the history and adds a copy
   * of the whole drawing. For a large drawing that takes about three times as long as a save
   * with `history: false`, which leaves the history out.
   */
  readonly hasHistory: boolean;
  /** Frees the info. Later calls throw `invalid-handle`; `free()` again does nothing. */
  free(): void;
}

/**
 * Reads a `.octo` file of version 1 or 2. Version 2 drafts (every file until the format
 * freezes) need `allowDraft: true`, or throw `draft`. A broken file throws `invalid-octo`, a
 * newer one `unsupported-octo` and one past the format's limits `limit`. `bytes` that are not a
 * `Uint8Array` or an `ArrayBuffer` throw `TypeError`.
 *
 * ```js
 * const { document, info } = readOcto(await file.arrayBuffer(), { allowDraft: true });
 * ```
 */
export function readOcto(
  bytes: Uint8Array | ArrayBuffer,
  options?: { allowDraft?: boolean },
): { document: Document; info: OctoInfo };

/**
 * Writes a version 2 `.octo` file, the same bytes for the same document and info on every
 * target. Pass the info from `readOcto` to keep what the file held next to the document. A
 * copy.
 *
 * The history log of a file is part of that. It holds everything that was ever drawn while it
 * was recorded, also what was erased or undone since. If the document changed after
 * `readOcto`, the log gets a marked gap and the new state. `history: false` leaves the log
 * out, for example in a file to publish.
 *
 * ```js
 * const bytes = writeOcto(document, info);
 * const toPublish = writeOcto(document, info, { history: false });
 * ```
 */
export function writeOcto(
  document: Document,
  info?: OctoInfo | null,
  options?: { history?: boolean },
): Uint8Array<ArrayBuffer>;
