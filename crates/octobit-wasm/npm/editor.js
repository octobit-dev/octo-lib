// @octobit-dev/lib/editor: an editor that owns a document, with everything of
// @octobit-dev/lib/document next to it. editor.d.ts documents the API.
//
// This entry loads its own module, octobit-editor.wasm, which holds documents too. A call that
// can change an editor puts an event record into the word output: the table at put_events in
// src/state/editor.rs has its layout.

import { CHANGE_WORDS, boolean, documents, isObject, rect } from './documents.js';
import { OctoError, bind, choose, decoder, integer, loader } from './internal.js';

const engine = loader('octobit-editor.wasm');

const { Document, OctoInfo, readOcto, writeOcto: write, shared } = documents(engine, '@octobit-dev/lib/editor');
const { lib, output, words, check, changeList, handleOf, moveHandle, makeDocument, edits, addLayer, foreign } = shared;
const { infoHandle, wrapInfo } = shared;
const { input } = bind(lib);

// Only a page that records needs an info without a file.
Object.defineProperty(OctoInfo, 'create', { value: () => wrapInfo(check(lib().octo_info_new())) });

export { Document, OctoError, OctoInfo, readOcto };

export function init(source = new URL('./octobit-editor.wasm', import.meta.url)) {
  return engine.init(source);
}

const HEADER = 10;
const LAYER_ID = 5;

// The tools in the order of their numbers in the module, and the options of each with their
// values in the order of the numbers. The module knows the defaults.
const FLAG = [false, true];
const CONNECTIVITY = ['four', 'eight'];
const MODES = ['replace', 'add', 'subtract', 'intersect'];
const TOOLS = [
  ['pencil', { pixelPerfect: FLAG }],
  ['eraser', { pixelPerfect: FLAG }],
  ['line', {}],
  ['rectangle', { filled: FLAG }],
  ['ellipse', { filled: FLAG }],
  ['fill', { contiguous: FLAG, connectivity: CONNECTIVITY }],
  ['select', { shape: ['rectangle', 'ellipse', 'lasso'], mode: MODES }],
  ['magic-wand', { contiguous: FLAG, connectivity: CONNECTIVITY, mode: MODES }],
];
const TOOL_NUMBERS = Object.fromEntries(TOOLS.map(([kind], number) => [kind, number]));
const DEFAULT = 0xffffffff;

const COLOR_KINDS = { indexed: 0, rgba: 1 };

// Phases of octo_editor_pointer and commands of octo_editor_command.
const [DOWN, MOVE, UP] = [0, 1, 2];
const [CANCEL, SELECT_ALL, DESELECT, INVERT, CLEAR] = [0, 1, 2, 3, 4];

// Trouble with the history log, by its number in the module.
const TROUBLES = [null, 'behind', 'gap', 'restarted'];
// Flags of octo_editor_recording.
const [BEHIND, LOST, INFO_GONE] = [1, 2, 4];

const wide = (low, high) => high * 2 ** 32 + low;

// Reads the event record a call put into the word output.
function events(length) {
  const list = words(length).slice();
  const [flags, changeCount, failedCount, low, high, , x, y, width, height] = list;
  const flag = (bit) => (flags & bit) !== 0;
  let at = HEADER + changeCount * CHANGE_WORDS;
  const changes = changeList(list.subarray(HEADER, at));
  const failed = [];
  const messages = failedCount > 0 ? output(check(lib().octo_output_len())).slice() : null;
  let offset = 0;
  for (let i = 0; i < failedCount; i++, at += 4) {
    const [editLow, editHigh, code, messageLength] = list.subarray(at, at + 4);
    const text = decoder.decode(messages.subarray(offset, offset + messageLength));
    offset += messageLength;
    failed.push({ edit: wide(editLow, editHigh), error: new OctoError(-code, text === '' ? undefined : text) });
  }
  const result = {
    redraw: width === 0 ? null : { x, y, width, height },
    changes,
    selection: flag(1),
    history: flag(2),
    tool: flag(4),
    activeLayer: flag(8),
    activeFrame: flag(16),
    color: flag(32),
    canUndo: flag(64),
    canRedo: flag(128),
    failed,
    logTrouble: TROUBLES[(flags >> 10) & 3],
  };
  if (flag(512)) {
    result.edit = wide(low, high);
    result.queued = flag(256);
  }
  return result;
}

function pointer(editor, phase, x, y, modifiers) {
  integer(x, 'x', -0x80000000, 0x7fffffff);
  integer(y, 'y', -0x80000000, 0x7fffffff);
  if (modifiers !== undefined && modifiers !== null && !isObject(modifiers)) {
    throw new RangeError(`modifiers must be an object, not ${String(modifiers)}`);
  }
  const constrain = boolean(modifiers?.constrain ?? false, 'constrain');
  const fromCenter = boolean(modifiers?.fromCenter ?? false, 'fromCenter');
  return events(check(lib().octo_editor_pointer(handleOf(editor), phase, x, y, constrain | (fromCenter << 1))));
}

function command(editor, number) {
  return events(check(lib().octo_editor_command(handleOf(editor), number)));
}

// Returns the numbers of a tool and its options. An option that is missing keeps the default
// of the tool.
function toolWords(tool) {
  const number = choose(TOOL_NUMBERS, tool?.kind, 'tool');
  const result = [number, 0, 0, 0];
  Object.entries(TOOLS[number][1]).forEach(([option, values], i) => {
    const value = tool[option];
    const index = values.indexOf(value);
    // A selection has no default shape.
    if (index < 0 && (value !== undefined || option === 'shape')) {
      throw new RangeError(`${option} of the ${tool.kind} tool must be one of ${values.join(', ')}, not ${String(value)}`);
    }
    result[i + 1] = index < 0 ? DEFAULT : index;
  });
  return result;
}

// Reads what an editor holds besides its document.
function state(editor) {
  const list = words(check(lib().octo_editor_state(handleOf(editor)))).slice();
  const [flags, layer, frame, index, rgba, limit, queued, x, y, width, height] = list;
  return {
    inStroke: (flags & 1) !== 0,
    selection: (flags & 2) === 0 ? null : { x: x | 0, y: y | 0, width, height },
    drawsRgba: (flags & 4) !== 0,
    layer: layer === 0 ? null : layer,
    frame,
    indexed: { kind: 'indexed', index },
    rgba: { kind: 'rgba', r: rgba & 0xff, g: (rgba >>> 8) & 0xff, b: (rgba >>> 16) & 0xff, a: rgba >>> 24 },
    limit,
    queued,
  };
}

// Reads how the recording of an editor goes, or returns null if it does not record.
function recordingOf(editor) {
  const length = check(lib().octo_editor_recording(handleOf(editor)));
  if (length === 0) {
    return null;
  }
  const [flags, gaps, restarts, info] = words(length);
  return { flags, gaps, restarts, info };
}

export function writeOcto(document, info = undefined, options = undefined) {
  const recording = document instanceof Editor ? recordingOf(document) : null;
  if (recording !== null) {
    if (info === undefined || info === null) {
      if (recording.flags & INFO_GONE) {
        throw new OctoError(-1, 'the info that the editor records for was freed');
      }
    } else if (![0, recording.info].includes(infoHandle(info))) {
      // A freed one has handle 0, and write() says so.
      throw new RangeError('the editor records for another info; pass that one or none');
    }
  }
  return write(document, info, options);
}

// Lets only Editor.open call the constructor.
const token = Symbol('token');

export class Editor extends edits(events) {
  /** @private Use Editor.open. */
  constructor(key, handle) {
    if (key !== token) {
      throw new TypeError('use Editor.open');
    }
    super(handle);
  }

  static open(document) {
    if (!(document instanceof Document)) {
      foreign('a Document');
    }
    return new Editor(token, moveHandle(document, lib().octo_editor_new));
  }

  close() {
    return makeDocument(moveHandle(this, lib().octo_editor_into_document));
  }

  pointerDown(x, y, modifiers = undefined) {
    return pointer(this, DOWN, x, y, modifiers);
  }

  pointerMove(x, y, modifiers = undefined) {
    return pointer(this, MOVE, x, y, modifiers);
  }

  pointerUp(x, y, modifiers = undefined) {
    return pointer(this, UP, x, y, modifiers);
  }

  cancel() {
    return command(this, CANCEL);
  }

  get inStroke() {
    return state(this).inStroke;
  }

  get queuedEdits() {
    return state(this).queued;
  }

  get tool() {
    const [number, ...options] = words(check(lib().octo_editor_tool(handleOf(this)))).slice();
    const [kind, names] = TOOLS[number];
    const tool = { kind };
    Object.entries(names).forEach(([option, values], i) => {
      tool[option] = values[options[i]];
    });
    return tool;
  }

  setTool(tool) {
    const [number, a, b, c] = toolWords(tool);
    return events(check(lib().octo_editor_set_tool(handleOf(this), number, a, b, c)));
  }

  get colors() {
    const { indexed, rgba } = state(this);
    return { indexed, rgba };
  }

  get color() {
    const { indexed, rgba, drawsRgba } = state(this);
    return drawsRgba ? rgba : indexed;
  }

  setColor(color) {
    const kind = choose(COLOR_KINDS, color?.kind, 'color kind');
    const byte = (what) => integer(color[what], what, 0, 255);
    const value = kind === 0 ? byte('index') : byte('r') | (byte('g') << 8) | (byte('b') << 16) | (byte('a') << 24);
    return events(check(lib().octo_editor_set_color(handleOf(this), kind, value)));
  }

  get activeLayer() {
    return state(this).layer;
  }

  setActiveLayer(layer) {
    integer(layer, 'layer id');
    return events(check(lib().octo_editor_set_layer(handleOf(this), layer)));
  }

  get activeFrame() {
    return state(this).frame;
  }

  setActiveFrame(frame) {
    integer(frame, 'frame');
    return events(check(lib().octo_editor_set_frame(handleOf(this), frame)));
  }

  addLayer(name, kind = undefined, where = undefined) {
    const length = addLayer(this, lib().octo_editor_add_layer, name, kind, where);
    const layer = words(length)[LAYER_ID];
    return { ...events(length), layer };
  }

  get historyLimit() {
    return state(this).limit;
  }

  setHistoryLimit(limit) {
    integer(limit, 'history limit');
    return events(check(lib().octo_editor_set_history_limit(handleOf(this), limit)));
  }

  startRecording(info, session = undefined) {
    const handle = infoHandle(info);
    const software = session?.software ?? '';
    if (typeof software !== 'string') {
      throw new RangeError(`software must be a string, not ${String(software)}`);
    }
    const started = integer(session?.startedAt ?? 0, 'startedAt', 0, Number.MAX_SAFE_INTEGER);
    const name = new TextEncoder().encode(software);
    input(name);
    const start = lib().octo_editor_start_recording;
    return TROUBLES[check(start(handleOf(this), handle, name.length, started >>> 0, Math.floor(started / 2 ** 32)))];
  }

  stopRecording() {
    return TROUBLES[check(lib().octo_editor_stop_recording(handleOf(this)))];
  }

  get recording() {
    const recording = recordingOf(this);
    if (recording === null) {
      return null;
    }
    const { flags, gaps, restarts } = recording;
    return { behind: (flags & BEHIND) !== 0, lost: (flags & LOST) !== 0, gaps, restarts };
  }

  addDelay(milliseconds) {
    integer(milliseconds, 'milliseconds', 0, Number.MAX_SAFE_INTEGER);
    // The log cuts a delay there too.
    check(lib().octo_editor_add_delay(handleOf(this), Math.min(milliseconds, 0xffffffff)));
  }

  selectAll() {
    return command(this, SELECT_ALL);
  }

  deselect() {
    return command(this, DESELECT);
  }

  invertSelection() {
    return command(this, INVERT);
  }

  clear() {
    return command(this, CLEAR);
  }

  get selectionBounds() {
    return state(this).selection;
  }

  selectionOutline(maxPoints = 65536) {
    integer(maxPoints, 'maxPoints');
    const length = check(lib().octo_editor_outline(handleOf(this), maxPoints));
    // A loop has 4 points or more, so one word says that there are too many points.
    return length === 1 ? null : new Int32Array(words(length).slice().buffer);
  }

  selectionMask(area = undefined) {
    const [x, y, width, height] = rect(area, this);
    return output(check(lib().octo_editor_mask(handleOf(this), x, y, width, height)));
  }
}
