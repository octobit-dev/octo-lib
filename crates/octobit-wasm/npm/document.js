// @octobit-dev/lib/document: documents and .octo files. document.d.ts documents the API and
// documents.js has the code.
//
// This entry loads its own module, octobit-document.wasm, so pages that only draw on a canvas
// do not download it.

import { documents } from './documents.js';
import { loader } from './internal.js';

export { OctoError } from './internal.js';

const engine = loader('octobit-document.wasm');

export const { Document, OctoInfo, readOcto, writeOcto } = documents(engine, '@octobit-dev/lib/document');

export function init(source = new URL('./octobit-document.wasm', import.meta.url)) {
  return engine.init(source);
}
