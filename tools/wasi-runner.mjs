#!/usr/bin/env -S node --no-warnings
// Runs a program built for wasm32-wasip1 in Node's WASI, so `cargo test --target wasm32-wasip1`
// needs only Node. .cargo/config.toml makes this the runner for that target.
import { readFile } from 'node:fs/promises';
import { argv, env, exit } from 'node:process';
import { WASI } from 'node:wasi';

const [file, ...args] = argv.slice(2);
const wasi = new WASI({
  version: 'preview1',
  args: [file, ...args],
  env,
  preopens: { '/': '/' },
  returnOnExit: true,
});
const module = await WebAssembly.compile(await readFile(file));
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
exit(wasi.start(instance));
