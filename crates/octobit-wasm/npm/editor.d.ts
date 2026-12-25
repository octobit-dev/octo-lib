// Types for @octobit-dev/lib/editor, written by hand next to editor.js.

import type {
  Change,
  Document,
  DocumentEdits,
  DocumentReader,
  LayerKind,
  OctoError,
  OctoInfo,
  Place,
  Rect,
} from './document.js';
import type { Connectivity } from './index.js';

export * from './document.js';
export type { Connectivity };

/**
 * Loads `octobit-editor.wasm`, as `init` of the other entries loads their modules. This entry
 * has everything of `@octobit-dev/lib/document`, in a module of its own, so a page that edits
 * imports only this one. A `Document` or `OctoInfo` of the other entry throws `TypeError` here,
 * and the other way round. After a crash every `Document`, `Editor` and `OctoInfo` of this
 * entry is lost.
 *
 * Without an argument it fetches `octobit-editor.wasm` next to this file. In Node, pass the
 * bytes:
 *
 * ```js
 * import { readFile } from 'node:fs/promises';
 * import { init } from '@octobit-dev/lib/editor';
 *
 * await init(await readFile(new URL(import.meta.resolve('@octobit-dev/lib/octobit-editor.wasm'))));
 * ```
 */
export function init(
  source?: URL | string | Response | Promise<Response> | BufferSource | WebAssembly.Module,
): Promise<void>;

/**
 * Writes a `.octo` version 2 file, as `writeOcto` of `@octobit-dev/lib/document` does. An
 * `Editor` is written like the document in it.
 *
 * What was drawn in the editor can be missing in the history log, which then has a marked gap.
 * Keep the info of an open editor and pass the same one at every save.
 *
 * Throws `stroke-in-progress` for an editor during a stroke, with every option.
 *
 * ```js
 * const { document, info } = readOcto(bytes, { allowDraft: true });
 * const editor = Editor.open(document);
 * const saved = writeOcto(editor, info);
 * ```
 */
export function writeOcto(
  document: Document | Editor,
  info?: OctoInfo | null,
  options?: { history?: boolean },
): Uint8Array<ArrayBuffer>;

/** Keys held during a pointer event. A missing one is not held. */
export interface Modifiers {
  /** A rectangle becomes a square and an ellipse a circle. Usually Shift. */
  constrain?: boolean;
  /** The pointer down point is the center of a shape or the middle of a line. Usually Alt. */
  fromCenter?: boolean;
}

/** How new pixels combine with the selection there is. */
export type SelectionMode = 'replace' | 'add' | 'subtract' | 'intersect';

/** A palette index for indexed layers, or a color for RGBA layers. Each part is 0 to 255. */
export type Color =
  | { kind: 'indexed'; index: number }
  | { kind: 'rgba'; r: number; g: number; b: number; a: number };

/**
 * A tool with its options. Without one, `pixelPerfect` and `filled` are false, `contiguous` is
 * true, `connectivity` is `four` and `mode` is `replace`; `editor.tool` returns all of them.
 *
 * `pencil` and `eraser` draw 1 pixel wide, and `pixelPerfect` drops the corners of L shapes.
 * `line`, `rectangle` and `ellipse` show a preview while they are dragged. `fill` and
 * `magic-wand` take the area of one color, or every pixel of that color when it is not
 * `contiguous`. `select` and `magic-wand` change the selection, inside which the other tools
 * draw.
 */
export type Tool =
  | { kind: 'pencil' | 'eraser'; pixelPerfect?: boolean }
  | { kind: 'line' }
  | { kind: 'rectangle' | 'ellipse'; filled?: boolean }
  | { kind: 'fill'; contiguous?: boolean; connectivity?: Connectivity }
  | { kind: 'select'; shape: 'rectangle' | 'ellipse' | 'lasso'; mode?: SelectionMode }
  | { kind: 'magic-wand'; contiguous?: boolean; connectivity?: Connectivity; mode?: SelectionMode };

/** Everything one call changed. Plain data without views, so it is safe to keep. */
export interface Events {
  /**
   * The part of the active frame to draw again, on the canvas as it is now, or `null` if
   * nothing has to be drawn again. A change of a layer, even its name, gives the whole canvas.
   * When it is not `null`, pass it on: `composite(editor.activeFrame, redraw)`.
   */
  readonly redraw: Rect | null;
  /**
   * What changed in each layer and frame, for thumbnails and panels. A layer panel reads this:
   * `activeLayer` below does not tell of a new name or a hidden layer.
   */
  readonly changes: readonly Change[];
  /** The selection changed. */
  readonly selection: boolean;
  /** A step was added, undone, redone or dropped. */
  readonly history: boolean;
  /** The tool was set. */
  readonly tool: boolean;
  /** Another layer is active. */
  readonly activeLayer: boolean;
  /** Another frame is active, or the active one has a new index. */
  readonly activeFrame: boolean;
  /** `color` or one of `colors` changed. */
  readonly color: boolean;
  /**
   * Whether there is a step to undo. During a stroke it can be `true` too, although `undo()`
   * throws then.
   */
  readonly canUndo: boolean;
  /** Whether there is a step to redo, with the same exception. */
  readonly canRedo: boolean;
  /**
   * The edits from the queue that failed. Each left nothing behind, and the others ran all the
   * same. Only if memory ran out while one was taken back, what it did stays as a step, and
   * `changes` names everything.
   */
  readonly failed: readonly { readonly edit: number; readonly error: OctoError }[];
}

/** What an edit of the document changed. */
export interface EditEvents extends Events {
  /** The number of the edit, which `failed` of a later call names. */
  readonly edit: number;
  /** The edit waits for the stroke to end, so nothing has changed yet. */
  readonly queued: boolean;
}

export interface Editor extends DocumentReader, DocumentEdits<EditEvents> {}

/**
 * An editing session: a document with a tool, colors, a selection, an active layer and frame,
 * and one history for pixels and selections. It lives in WebAssembly memory, so end it with
 * `free()`, or with `close()` to go on with the document.
 *
 * Pass pointer events on in canvas pixels. From pointer down to pointer up they are a stroke,
 * which is one undo step. Every call that can change something returns `Events`: draw `redraw`
 * again and refresh what the flags and `changes` name.
 *
 * The methods of `Document` that edit work here too, each as one undo step. They are for edits
 * of this user and this program, such as hiding a layer: `undo()` takes them back like a
 * stroke. So they are not the way to apply the edits of another person who works on the same
 * document, which undo would take back too. During a stroke an edit waits until the stroke
 * ends. The call that ends the stroke reports what it changed, and its error in `failed`.
 *
 * Each edit is a step and the history keeps 50 by default, so call `setOpacity` when a slider
 * is released, not while it moves.
 *
 * Arguments of the wrong form throw `RangeError` before the engine runs, also for an edit that
 * would wait. A call that throws an `OctoError` changes nothing, except `pointerMove`,
 * `pointerUp` and `cancel()`, whose stroke stays: the next one that works reports what it
 * changed until then. `stroke-in-progress` says that a call cannot run during a stroke: end it
 * with `pointerUp` or `cancel` first.
 *
 * ```js
 * import { Document, Editor, init } from '@octobit-dev/lib/editor';
 *
 * await init();
 * const editor = Editor.open(Document.create(64, 64, 'rgba'));
 * editor.addLayer('ink');
 * editor.setColor({ kind: 'rgba', r: 255, g: 0, b: 77, a: 255 });
 * editor.pointerDown(2, 2);
 * const { redraw } = editor.pointerUp(9, 5);
 * if (redraw !== null) {
 *   const pixels = editor.composite(editor.activeFrame, redraw); // RGBA bytes, a view
 * }
 * editor.undo();
 * editor.free();
 * ```
 */
export class Editor {
  private constructor();

  /**
   * Starts to edit `document`, without a copy. The document moves into the editor: calls on
   * `document` throw `invalid-handle` from here on, and `free()` on it does nothing. Its undo
   * history is cleared, and a step that `beginStep` left open ends.
   *
   * The active layer is the topmost pixel layer, or `null` without one, and the active frame
   * 0. The tool is the pencil and nothing is selected. The RGBA color is black, and the index
   * the first one that is not transparent. It returns no events, so draw the whole canvas once.
   */
  static open(document: Document): Editor;

  /**
   * Ends the session and returns the document, without a copy and with its undo history
   * cleared. The document is yours again: free it, or call `free()` on the editor instead if
   * you do not need it. Calls on the editor throw `invalid-handle` from here on. Throws
   * `stroke-in-progress` during a stroke.
   */
  close(): Document;

  /** Frees the editor with its document. `free()` again, or after `close()`, does nothing. */
  free(): void;

  /**
   * Starts a stroke at a pixel, which may lie off the canvas. Use `Math.floor` to get the pixel
   * under the pointer, not `Math.trunc`: -0.5 is pixel -1. The stroke keeps the layer, frame
   * and color it starts with. `x` and `y` are signed 32-bit integers.
   *
   * Throws `stroke-in-progress` during a stroke, `no-layer` without an active layer unless the
   * tool is `select`, `not-pixel-layer` for a group, `locked`, and `no-transparent-index` for a
   * tool that needs one, such as the eraser on an indexed layer. Then no stroke has started.
   */
  pointerDown(x: number, y: number, modifiers?: Modifiers): Events;

  /** Moves the pointer. Without a stroke it does nothing. */
  pointerMove(x: number, y: number, modifiers?: Modifiers): Events;

  /**
   * Moves the pointer and ends the stroke, then runs the edits that waited for it. If it
   * throws, the stroke stays and the edits wait on. Without a stroke it does nothing.
   */
  pointerUp(x: number, y: number, modifiers?: Modifiers): Events;

  /**
   * Takes the stroke back, then runs the edits that waited for it: for Escape, `pointercancel`
   * and `lostpointercapture`. Without a stroke it does nothing.
   */
  cancel(): Events;

  readonly inStroke: boolean;
  /** How many edits wait for the stroke to end. */
  readonly queuedEdits: number;

  readonly tool: Tool;
  /** Throws `stroke-in-progress` during a stroke. */
  setTool(tool: Tool): Events;

  /** The color the active layer is drawn with, or the one for the color mode without a pixel layer. */
  readonly color: Color;
  /** The color for indexed and the one for RGBA layers. `setColor` takes both. */
  readonly colors: {
    readonly indexed: Extract<Color, { kind: 'indexed' }>;
    readonly rgba: Extract<Color, { kind: 'rgba' }>;
  };
  /**
   * Sets the color for layers of its kind. A stroke keeps the one it started with. Throws
   * `index-out-of-palette` for an index that is neither in the palette nor transparent.
   */
  setColor(color: Color): Events;

  readonly activeLayer: number | null;
  /** Makes a layer or group active. Throws `unknown-layer`. */
  setActiveLayer(id: number): Events;

  readonly activeFrame: number;
  /** Throws `frame-out-of-range`. */
  setActiveFrame(frame: number): Events;

  /**
   * Adds a layer of `kind`, the color mode by default, makes it active and returns its id as
   * `layer` next to the events. Throws as `addLayer` of a `Document`, and `stroke-in-progress`
   * during a stroke.
   */
  addLayer(name: string, kind?: LayerKind, place?: Place): Events & { readonly layer: number };

  /** Takes back the last step: a stroke, an edit or a change of the selection. Throws `stroke-in-progress` during a stroke. */
  undo(): Events;
  /** Throws `stroke-in-progress` during a stroke. */
  redo(): Events;

  /** How many steps the history keeps, 50 in a new editor. */
  readonly historyLimit: number;
  /**
   * Sets the limit, 0 to 2^32 - 1. The oldest steps above it are dropped, which sets `history`
   * in the events. Throws `stroke-in-progress` during a stroke.
   */
  setHistoryLimit(limit: number): Events;

  /** Selects the whole canvas. This and the next three throw `stroke-in-progress` during a stroke. */
  selectAll(): Events;
  deselect(): Events;
  /** Selects the rest of the canvas, or all of it without a selection. */
  invertSelection(): Events;
  /**
   * Erases the selected pixels of the active layer in the active frame, or all on the canvas
   * without a selection. The selection stays. Throws `no-layer`, `not-pixel-layer`, `locked`
   * and `no-transparent-index`.
   */
  clear(): Events;

  /**
   * The rectangle around the selected pixels, or `null` when nothing is selected.
   * `resizeCanvas` leaves the selection where it is, also when its offset moves the pixels, so
   * the rectangle can reach past the canvas.
   */
  readonly selectionBounds: Rect | null;

  /**
   * The border of the selection as closed loops along the corners of the pixels: for each loop
   * its number of points, then `x` and `y` of each. The corners of pixel (x, y) are (x, y) to
   * (x + 1, y + 1). Empty when nothing is selected, and `null` if there are more than
   * `maxPoints` points, 65536 by default; then draw `selectionMask` of the part on screen.
   *
   * A copy: keep it until `selection` of an event is set.
   *
   * ```js
   * const path = new Path2D();
   * const outline = editor.selectionOutline();
   * for (let i = 0; outline !== null && i < outline.length; ) {
   *   const end = i + 1 + 2 * outline[i];
   *   path.moveTo(outline[i + 1], outline[i + 2]);
   *   for (i += 3; i < end; i += 2) path.lineTo(outline[i], outline[i + 1]);
   *   path.closePath();
   * }
   * ```
   */
  selectionOutline(maxPoints?: number): Int32Array<ArrayBuffer> | null;

  /**
   * One byte per pixel of `rect`, the whole canvas by default: 1 for selected pixels and 0 for
   * the others. A view, valid until the next call into this module. An empty rectangle or one
   * outside the canvas throws `out-of-bounds`.
   */
  selectionMask(rect?: Rect): Uint8Array<ArrayBuffer>;
}
