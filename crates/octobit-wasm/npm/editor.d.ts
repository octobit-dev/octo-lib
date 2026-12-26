// Types for @octobit-dev/lib/editor, written by hand next to editor.js.

import type {
  Change,
  Document,
  DocumentEdits,
  DocumentReader,
  LayerKind,
  OctoError,
  OctoInfo as FileInfo,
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
 * What a `.octo` file keeps next to the document, as in `@octobit-dev/lib/document`. Here
 * `OctoInfo.create()` also makes an empty one, for a new drawing whose history an `Editor`
 * records. Its `version` is 2, and `hasHistory` is false until the editor puts the history into
 * it. Free it with `free()`.
 *
 * ```js
 * const info = OctoInfo.create();
 * ```
 */
export const OctoInfo: typeof FileInfo & { create(): FileInfo };
export type OctoInfo = FileInfo;

/**
 * Writes a `.octo` version 2 file, as `writeOcto` of `@octobit-dev/lib/document` does. An
 * `Editor` is written like the document in it. Keep the info of an open editor and pass the
 * same one at every save.
 *
 * If the editor records, the info and the file get the history up to now. `info` is then the
 * one that `startRecording` got, and may be left out. Another one throws `RangeError`, with
 * every option, because it would get a history that is not its own. `history: false` leaves
 * the history out of this file, and neither the info nor the recording changes.
 *
 * Trouble with the history never stops a save: the file is good, but its history can lack
 * something. Look at `editor.recording` right after the call: `behind` says that steps are
 * missing in this file, and a higher number of `gaps` that they are missing for good. The next
 * `Events` tell it in `logTrouble` too.
 *
 * If the editor does not record and `info.hasHistory` is true, what was drawn in the editor is
 * missing in the history. The one in the file then has a marked gap and another copy of the
 * whole drawing, so for a large drawing every save takes about three times as long and the
 * file gets larger. Record, or pass `history: false`.
 *
 * Throws `stroke-in-progress` for an editor during a stroke, with every option, so a timer that
 * saves has to look at `editor.inStroke` first. Throws `invalid-handle` if the info of the
 * recording was freed.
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

/**
 * What went wrong with the history that an `Editor` records. The drawing is not affected.
 *
 * - `behind`: the last steps are not in the history yet, for example because memory ran out.
 *   The editor tries again at the next change and at the next save, so there is nothing to
 *   show yet. A step that is undone before that is never in the history, and no gap says so.
 *   If `recording.lost` is true, the steps are gone for good: show the notice of `gap` and save
 *   now, because nothing is recorded until a save works.
 * - `gap`: steps are missing for good, and the history says so in that place. Show a short
 *   notice: "Part of the history is missing."
 * - `restarted`: the history was full, which takes 4 GiB, and started over at the drawing as it
 *   is now. Only the file that was saved before has the old one, so offer to keep it: "The
 *   history was full and starts again. Keep the last saved file as a copy?"
 */
export type LogTrouble = 'behind' | 'gap' | 'restarted';

/** How the recording of an `Editor` goes. The counts start at 0 with `startRecording`. */
export interface Recording {
  /**
   * Something is not in the history yet: steps that could not be recorded, or what the last
   * `writeOcto` could not put into the file. It is false again after a save that works. That
   * save has the missing steps, unless `lost` is true.
   */
  readonly behind: boolean;
  /**
   * The missing steps are gone for good, and nothing is recorded until a `writeOcto` that can
   * save the history. It marks one gap for all of them.
   */
  readonly lost: boolean;
  /** How many gaps the history got: places where steps are missing for good. */
  readonly gaps: number;
  /** How often the history was full and started over. */
  readonly restarts: number;
}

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
  /**
   * What went wrong with the history since the last events, while the editor records. The call
   * did everything else. It also tells the trouble of a `writeOcto`, and of a call that threw.
   * If two things went wrong, the next events have the other one.
   *
   * `null` says that nothing new went wrong, not that the history is complete: see
   * `editor.recording`.
   */
  readonly logTrouble: LogTrouble | null;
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
   *
   * A recording ends as with `stopRecording()`, so the info has the history. Call that first to
   * learn whether it is complete. As there, `out-of-memory` says that memory does not suffice
   * to save the history: the editor stays open and records on. To keep the document without
   * the history since the last save, free the info and call `close()` again.
   */
  close(): Document;

  /**
   * Frees the editor with its document. `free()` again, or after `close()`, does nothing. The
   * info of a recording stays as the last save left it, so this gives up what came after.
   */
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

  /**
   * Records the history of the drawing from here on, for `.octo` files. The history holds
   * everything that is drawn, also what is erased or undone later, and everybody who gets the
   * file can see it. So ask the user first, and offer a copy without it for sharing:
   * `writeOcto(editor, info, { history: false })`. An editor that never calls this records
   * nothing.
   *
   * Each stroke, edit, undo and redo is in it, with the tool. Selections are not. A new history
   * starts with a copy of the drawing as it is now. For a new, empty drawing that costs almost
   * nothing. For any other, the call takes up to twice as long as a save without a history,
   * more than half a second for 8 layers of 2048x2048 pixels, and the file gets about twice as
   * large.
   *
   * A stroke takes about as long as without a recording, but now and then a few milliseconds
   * more to compress what was recorded. A call that changes millions of pixels at once
   * compresses them before it returns: about 0.1 seconds for a fill of 2048x2048 pixels.
   *
   * `info` is the one that `readOcto` returned with the document, and the recording goes on
   * with the history in it. For a new drawing take `OctoInfo.create()`. Keep it until the
   * editor is closed: `writeOcto(editor, info)`, `stopRecording()` and `close()` put the
   * history into it. An info takes the history of one editor at a time.
   *
   * `software` is the name of your program. `startedAt` is the time in Unix milliseconds, as
   * from `Date.now()`: pass it only if the user turned timing on. Without them the history has
   * neither; it always has the version of this library.
   *
   * Returns `gap` if the document changed since the file was read, or the file since it was
   * recorded, `restarted` if the history is also full, and `null` otherwise. The editor records
   * in each case. No later call fails because of the history: `logTrouble` in the events and
   * `recording` tell what went wrong.
   *
   * Throws `already-recording` if this editor records, or another one for this `info`,
   * `stroke-in-progress` during a stroke, `limit` for a document beyond the limits of the format
   * or a `software` above 64 KiB, and `invalid-octo` if the end of the history in `info` is
   * damaged. To start a new one then, write the file with `history: false` and read it again.
   *
   * ```js
   * const { document, info } = readOcto(bytes, { allowDraft: true });
   * const editor = Editor.open(document);
   * if (confirm('Record the history? The file will show everything you draw and erase.')) {
   *   editor.startRecording(info, { software: 'My Editor 1.2' });
   * }
   * editor.addLayer('ink');
   * const saved = writeOcto(editor, info);
   * ```
   */
  startRecording(info: OctoInfo, session?: { software?: string; startedAt?: number }): LogTrouble | null;

  /**
   * Puts the history into the info and stops recording. Without a recording it does nothing.
   * An info that was freed gets nothing, and the history since the last save is gone.
   *
   * Returns what went wrong with the history and no events told yet, or `null`. No other call
   * tries again, so here `behind` means that the last steps are missing for good, because a
   * file cannot hold them, such as a layer with a name above 64 KiB.
   *
   * What the info has stays in it and in the files written with it. Throws `stroke-in-progress`
   * during a stroke, and `out-of-memory` if memory does not suffice to save the history. Then
   * the editor records on: free something and call it again. To give the history up, free the
   * info first, or call `free()` if the document is not needed either.
   */
  stopRecording(): LogTrouble | null;

  /** How the recording goes, or `null` if the editor does not record. */
  readonly recording: Recording | null;

  /**
   * Adds whole milliseconds to the time before the next step in the history, which is 0 without
   * this. Call it only if the user turned timing on, before `pointerUp` and before every edit,
   * because they record their step before they return. Without a recording it does nothing.
   *
   * ```js
   * let last = performance.now();
   * function passTime() {
   *   const milliseconds = Math.floor(performance.now() - last);
   *   last += milliseconds;
   *   editor.addDelay(milliseconds);
   * }
   * ```
   */
  addDelay(milliseconds: number): void;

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
