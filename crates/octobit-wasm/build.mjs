// Builds the npm package in npm/: compiles the three WebAssembly modules, octobit.wasm for the
// main entry, octobit-document.wasm for @octobit-dev/lib/document and octobit-editor.wasm for
// @octobit-dev/lib/editor, and copies them and the license files next to index.js. Needs cargo
// with the wasm32-unknown-unknown target.
//
//   node crates/octobit-wasm/build.mjs

import { execFileSync } from 'node:child_process';
import { copyFileSync } from 'node:fs';

const root = new URL('../../', import.meta.url);
const npm = new URL('npm/', import.meta.url);
const built = new URL('target/wasm32-unknown-unknown/wasm/octobit_wasm.wasm', root);

// All builds write the same file, so each is copied before the next one starts.
for (const [file, features] of [
  ['octobit.wasm', []],
  ['octobit-document.wasm', ['--no-default-features', '--features', 'document']],
  ['octobit-editor.wasm', ['--no-default-features', '--features', 'editor']],
]) {
  execFileSync(
    'cargo',
    ['build', '-p', 'octobit-wasm', '--target', 'wasm32-unknown-unknown', '--profile', 'wasm', '--locked', ...features],
    { cwd: root, stdio: 'inherit' },
  );
  copyFileSync(built, new URL(file, npm));
}
for (const name of ['LICENSE-MIT', 'LICENSE-APACHE']) {
  copyFileSync(new URL(name, root), new URL(name, npm));
}
