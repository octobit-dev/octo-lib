// Builds the npm package in npm/: compiles the WebAssembly module and copies it and the
// license files next to index.js. Needs cargo with the wasm32-unknown-unknown target.
//
//   node crates/octobit-wasm/build.mjs

import { execFileSync } from 'node:child_process';
import { copyFileSync } from 'node:fs';

const root = new URL('../../', import.meta.url);
const npm = new URL('npm/', import.meta.url);

execFileSync(
  'cargo',
  ['build', '-p', 'octobit-wasm', '--target', 'wasm32-unknown-unknown', '--profile', 'wasm', '--locked'],
  { cwd: root, stdio: 'inherit' },
);
copyFileSync(new URL('target/wasm32-unknown-unknown/wasm/octobit_wasm.wasm', root), new URL('octobit.wasm', npm));
for (const name of ['LICENSE-MIT', 'LICENSE-APACHE']) {
  copyFileSync(new URL(name, root), new URL(name, npm));
}
