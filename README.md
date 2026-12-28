# octo-lib

[![crates.io](https://img.shields.io/crates/v/octobit-core?label=crates.io)](https://crates.io/crates/octobit-core)
[![npm](https://img.shields.io/npm/v/@octobit-dev/lib)](https://www.npmjs.com/package/@octobit-dev/lib)
[![PyPI](https://img.shields.io/pypi/v/octobit)](https://pypi.org/project/octobit/)
[![docs.rs](https://img.shields.io/docsrs/octobit-core?label=docs.rs)](https://docs.rs/octobit-core)

A deterministic pixel art engine in Rust. One codebase for the browser (WebAssembly), Python, native apps and the `octo` command-line tool.

Status: early development, milestone M2. The design document, roadmap and decision log are in [docs.md](https://github.com/octobit-dev/octo-lib/blob/main/docs.md), and changes in [CHANGELOG.md](https://github.com/octobit-dev/octo-lib/blob/main/CHANGELOG.md).

## Crates

| Crate | What it holds |
| --- | --- |
| [`octobit-core`](https://crates.io/crates/octobit-core) | document, pixel buffers, palettes, color, history, files |
| [`octobit-tools`](https://crates.io/crates/octobit-tools) | drawing tools as state machines over a document: pencil, eraser, shapes, flood fill, selections |
| [`octobit-editor`](https://crates.io/crates/octobit-editor) | the facade a UI shell drives: pointer events, commands, undo for pixels and selections, rectangles to redraw |
| [`octobit-pixel`](https://crates.io/crates/octobit-pixel) | image to pixel art: downscaling, palette generation and mapping, dithering, outline, upscaling for print |
| [`octobit-lint`](https://crates.io/crates/octobit-lint) | lint rules for pixel art: orphan pixels, off-palette colors |
| [`octobit-cli`](https://crates.io/crates/octobit-cli) | the `octo` command line tool: lint, convert and export |
| `octobit-wasm` | WebAssembly bindings, built into the npm package [`@octobit-dev/lib`](https://www.npmjs.com/package/@octobit-dev/lib); not published as a crate |
| `octobit-py` | Python bindings, built into the PyPI package [`octobit`](https://pypi.org/project/octobit/); not published as a crate |

Other crates join the workspace when they have real code.

## Install

Add the core crate to a Rust project:

```
cargo add octobit-core
```

It holds colors with sRGB, linear RGB, OKLab and OKLCH conversions, palettes, indexed and RGBA pixel buffers, snapshots and diffs, lines, shapes and selection masks, documents with indexed and RGBA layers, cels and undo, PNG read and write, animated GIF write, sprite sheets with the JSON data Aseprite writes, and `.octo` files: version 2, and version 1 from OctoBit Studio. API docs are on [docs.rs](https://docs.rs/octobit-core).

`octobit-pixel` turns a photo or any image into pixel art in a given or generated palette: downscaling, palette mapping in OKLab, outlines, and Bayer or Floyd-Steinberg dithering. `octobit-lint` finds orphan pixels, doubles, off-palette, unused and near-duplicate colors and semi-transparent pixels, and can fix them. Both are on crates.io too: `cargo add octobit-pixel octobit-lint`.

`octobit-tools` holds the drawing tools an editor drives with pointer events: pencil and eraser with a pixel-perfect mode, line, rectangle and ellipse with a preview in the document, flood fill, and rectangle, ellipse, lasso and magic wand selections. Each stroke is one undo step: `cargo add octobit-tools`.

`octobit-editor` puts the document, the tools, the color, the active layer and frame and the selection behind one `Editor`. A shell forwards pointer events and commands such as undo or select all, and redraws the rectangles each call returns. Selection changes are undo steps too: `cargo add octobit-editor`.

The `octo` command line tool lints PNG files with text, JSON, SARIF or GitHub Actions output, converts PNG, palette and `.octo` files, and exports upscaled images, sprite sheets and GIFs: `cargo install octobit-cli`. See [its README](https://github.com/octobit-dev/octo-lib/blob/main/crates/octobit-cli/README.md).

For browsers and Node, the npm package `@octobit-dev/lib` holds canvas buffers, PNG, photo to template, canvas masks, palette files, template progress and lines, and in `@octobit-dev/lib/document` layered documents and `.octo` files: `npm install @octobit-dev/lib`. See [its README](https://github.com/octobit-dev/octo-lib/blob/main/crates/octobit-wasm/npm/README.md).

For Python, the package `octobit` holds palettes and canvases as NumPy arrays, replay of pixel change streams, color regions, lint rules, masks and templates: `pip install octobit`. See [its README](https://github.com/octobit-dev/octo-lib/blob/main/crates/octobit-py/README.md).

## Build

```
cargo build
cargo test
```

The same tests run on WebAssembly with Node 20 or later as the runner:

```
rustup target add wasm32-wasip1
cargo test --target wasm32-wasip1
```

The npm package builds with cargo and Node, without other tools:

```
rustup target add wasm32-unknown-unknown
node crates/octobit-wasm/build.mjs
node --test 'crates/octobit-wasm/npm/test/*.test.mjs'
```

The `.octo` reader has a fuzz target in `fuzz/`, outside the workspace. It needs the nightly toolchain and cargo-fuzz:

```
rustup toolchain install nightly
cargo install cargo-fuzz --locked
cd fuzz
mkdir -p corpus/octo_read
cargo +nightly fuzz run octo_read corpus/octo_read ../tests/octo ../tests/octo/bad -- -dict=octo.dict
```

Golden-image tests compare results with PNG files in `tests/golden/`. When a change to an image is intended, `OCTOBIT_BLESS=1 cargo test` rewrites the expected files; the pull request then shows before and after.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/octobit-dev/octo-lib/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/octobit-dev/octo-lib/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
