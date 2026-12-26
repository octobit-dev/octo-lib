# octo-lib

A deterministic pixel art engine in Rust. One codebase for the browser (WebAssembly), Python, native apps and the command line.

Status: 2026-12-16, M0 in progress. This document replaces the vision document from September 2026.

## What it is

octo-lib holds all pixel art editor logic in one Rust engine:

- the document: layers, frames, cels, palettes and history,
- drawing tools, selections and transforms,
- pixel art algorithms: image to pixel art, dithering, scaling,
- a quality linter with automatic fixes,
- file formats.

Apps that use it are thin shells. They render the engine's state and forward user input. The same logic runs in the browser through WebAssembly, in Python through native bindings, in native Rust apps and in the `octo` command-line tool.

OctoBit Studio, the web editor at [octobit.studio](https://octobit.studio), is the reason the library exists. Studio is written in TypeScript with its own layer engine and `.octo` file format. A desktop app, a live event canvas and asset tooling for games all need the same logic. Written three times in three languages, the versions would drift apart. Written once in Rust, they cannot.

octo-lib aims to be a complete graphics library. OctoBit competes through it and through the programs built on it: Studio, and later others, possibly a general graphics editor beyond pixel art.

A market survey in September 2026 showed that almost every single feature already exists somewhere: as a small itch.io app, an Aseprite script, a Godot plugin or a GPL-licensed crate. octo-lib differs in form, not in features:

- **One library instead of islands.** One data model, with the indexed image and the palette as first-class objects, available from Rust, npm, Python and a CLI under a permissive license.
- **A linter as an embeddable rule engine.** Existing pixel art linters are standalone apps that only point out problems. `octobit-lint` runs inside an editor, a game engine plugin or CI, and proposes deterministic fixes.
- **No generative AI.** Many pixel art communities and contests ban AI-generated art. octo-lib is fully deterministic and the artist stays in control.

## Principles

1. **The engine owns the logic.** Logic that appears in a UI shell belongs in the engine.
2. **Deterministic.** No generative AI and no hidden randomness. Randomized algorithms take an explicit seed. Native and WebAssembly builds produce identical output.
3. **Indexed first.** Operations respect the palette: they do not invent colors, blur edges or add anti-aliasing nobody asked for.
4. **Single-threaded core.** The web build needs no special headers (COOP/COEP). Parallelism is an optional, native-only feature.
5. **Rewrite the engine, not the product.** The current Studio keeps running until the new engine reaches feature parity.
6. **Users early.** Every milestone puts something in front of real people.
7. **Do not rebuild what works, and depend on little.** Use existing crates for complex file formats such as PNG, GIF and `.aseprite`, each behind a feature. Write simple glue, such as the WebAssembly bindings, in this repository instead of adding a framework.
8. **Permissive dependencies only.** No GPL or AGPL, so anyone, including closed-source game studios, can use the library.

## Architecture

```mermaid
flowchart TB
    editor["octobit-editor<br/>facade: commands, input events, change events"]
    tools["octobit-tools<br/>drawing tools as state machines"]
    pixel["octobit-pixel<br/>conversion, dithering, scaling"]
    lint["octobit-lint<br/>rules, findings, fixes"]
    core["octobit-core<br/>document, buffers, palettes, history, files"]
    wasm["octobit-wasm<br/>npm @octobit-dev/lib"]
    py["octobit-py<br/>PyPI octobit"]
    cli["octobit-cli<br/>octo binary"]

    wasm --> editor
    wasm --> pixel
    editor --> tools
    editor --> pixel
    editor --> lint
    tools --> core
    pixel --> core
    lint --> core
    py --> pixel
    py --> lint
    cli --> pixel
    cli --> lint
```

Everything rests on `octobit-core`. UI shells talk only to the `octobit-editor` facade, while bindings and the CLI may also call stateless algorithms directly, because a converter or a linter in CI does not need an editor.

UI shells send intents ("select tool", "pointer moved to (x, y)", "undo"). The engine answers with change events ("rectangle R changed on layer L") and exposes read-only state for rendering. On the web, pixel buffers live in WebAssembly memory. The canvas reads them through a view into that memory and redraws only changed rectangles.

The WebAssembly bindings are written by hand, without wasm-bindgen. Rust exports plain functions that take and return numbers. JavaScript refers to objects by handle, an index into a table in Rust, so a wrong or freed handle returns an error code and never touches freed memory. Input buffers belong to Rust: JavaScript writes a batch into a buffer that Rust allocated, then makes one call for the whole batch. Output is a view into WebAssembly memory, which the JavaScript layer recreates when the memory grows. The only `unsafe` code is the export attribute; there are no `unsafe` blocks. TypeScript types are written by hand, and tests on `wasm32` run through the JavaScript API with `node:test`.

History lives in the engine, so undo behaves the same everywhere. Raster operations store pixel patches: the changed rectangle before and after. Structural operations (add, reorder or rename a layer) store a command and its inverse.

## Crates

| Crate | Responsibility |
| --- | --- |
| `octobit-core` | document model, pixel buffers, palettes, color spaces (sRGB, linear RGB, OKLab, OKLCH), selections, compositing, history, snapshots and diffs, file formats |
| `octobit-tools` | drawing tools as state machines: pencil with pixel-perfect mode, eraser, line, rectangle, ellipse, flood fill, selections, transforms |
| `octobit-pixel` | image to pixel art (downscaling, palette generation with k-means in OKLab, palette mapping), dithering (Bayer, Floyd-Steinberg), outline, upscaling for print |
| `octobit-lint` | quality rules that return findings and optional fixes, shown as an editor overlay or as the CLI's JSON, SARIF or workflow commands |
| `octobit-editor` | facade for UI shells: commands, input events, change events, state queries |
| `octobit-wasm` | own WebAssembly bindings with a thin JavaScript layer and TypeScript types, npm package `@octobit-dev/lib`: three modules, canvases in the main entry, documents in `@octobit-dev/lib/document`, and documents with the editor in `@octobit-dev/lib/editor` |
| `octobit-py` | Python bindings (PyO3 + maturin), PyPI package `octobit`, returns NumPy arrays |
| `octobit-cli` | the `octo` binary: lint with text, JSON, SARIF or GitHub Actions output, convert, export |

Linter rules come in three tiers. Simple rules fix automatically: orphan pixels, doubles on outlines, off-palette colors, unused and near-duplicate colors, stray semi-transparent pixels. Medium rules fix sometimes: irregular jaggies, tile seams. Hard rules only advise: banding, pillow shading. SARIF output shows up as code scanning alerts in the pull request check and in the Security tab; on private repositories code scanning needs GitHub Advanced Security. `--format github` prints workflow commands, which GitHub shows as annotations without code scanning.

Files: the new `.octo` format, version 2, specified in [spec/octo.md](spec/octo.md); legacy version 1 from the TypeScript Studio stays readable and writable; `.aseprite` import through an existing crate; export to PNG (including indexed PNG), GIF and sprite sheets with JSON metadata; palettes in Lospec, `.gpl`, `.hex` and `.pal` formats.

## Where it is used

```mermaid
flowchart LR
    lib["octo-lib<br/>octobit-dev/octo-lib"]

    subgraph products["OctoBit products (octobit-dev)"]
        studio["Studio web<br/>React + WASM"]
        desktop["Studio desktop<br/>native Rust, later"]
        cli["octo CLI and GitHub Action<br/>lint and export in CI"]
    end

    subgraph tessera["Tessera (gdg-pw/tessera, team project)"]
        play["Participant app<br/>photo to template in the browser"]
        worker["Rust worker<br/>snapshots, timelapse, print"]
        ml["Data and ML pipeline<br/>lint rules as features"]
    end

    lib --> studio
    lib --> desktop
    lib --> cli
    lib -- "npm @octobit-dev/lib" --> play
    lib -- "crates.io" --> worker
    lib -- "PyPI octobit" --> ml
```

The same engine serves two kinds of consumers: OctoBit products, which use the whole editor, and Tessera, which uses a few stateless pieces through three different channels.

| Consumer | Where | What it uses | Through |
| --- | --- | --- | --- |
| OctoBit Studio, web | octobit.studio | the whole editor, linter, image import | `@octobit-dev/lib` |
| OctoBit Studio, desktop | later | the same, plus native files | crates |
| `octo` CLI and GitHub Action | this repository | lint in CI with SARIF for code scanning or workflow annotations, batch conversion, export | binary |
| Tessera | [gdg-pw/tessera](https://github.com/gdg-pw/tessera) | see the next section | npm, crates, PyPI |
| Future projects | not started | palette variants and lint in CI for games, pixel maps, event graphics | crates or npm |

## Tessera

Tessera is a shared r/place-style pixel canvas for events and communities. An organizer creates a Place, one canvas with its own size, shape and palette, and participants join it with a code or a QR code. They place pixels from their phones, the canvas grows live on a projector, and every pixel becomes an event for a data and ML pipeline. A six-person university team builds it in 2026/27 as a group project, hosted in the GDG on Campus PW organization. It uses octo-lib like any other library.

Rules at the boundary:

- **Tessera belongs to its contributors** and lives in `gdg-pw/tessera`. octo-lib is a dependency, not the owner.
- **octo-lib knows nothing about Tessera.** No event format, Redis, network or Spring code here. That glue lives in the Tessera repository, in its Rust worker.
- **Tessera installs published versions:** npm in the browser, crates.io in the worker, PyPI in the data pipeline. Team members never need a Rust toolchain.
- **Tessera uses octo-lib wherever it works on pixels:** the canvas buffer, canvas shapes, palette files, PNG export and photo to template in the browser, snapshots, timelapse and print export in the worker, replay, color regions and lint features in the data pipeline.
- **The Java backend does not use octo-lib.** It checks colors against the palette and pixels against the canvas shape itself, one lookup each. No JVM bindings are planned. Networking, Redis and viewport scaling, which the browser does on the GPU, stay without octo-lib as well.
- **The browser needs functions, not an editor.** Tessera keeps its canvas in an octo-lib buffer and converts a photo to a template with one call. `@octobit-dev/lib` exposes these functions next to the editor facade and must stay small enough for phones on event Wi-Fi.
- **Photos never leave the phone.** Conversion runs in WebAssembly in the participant's browser.

What Tessera needs, with priorities from the team's MoSCoW board (2026-10-29):

| Need | Crate | Channel | Used by | Priority | Needed by |
| --- | --- | --- | --- | --- | --- |
| Canvas palette and color check | core | crates.io | worker | Must | Demo 1, end of stage 1 (Oct-Nov 2026) |
| Indexed canvas buffer | core | crates.io | worker | Must | Demo 1 |
| Snapshots and diffs | core | crates.io | worker | Must | Demo 1 |
| Timelapse: frames from snapshots, GIF export | core | crates.io | worker | Must | Demo 2, end of stage 2 (Dec 2026-Jan 2027) |
| PNG export of the canvas | core | crates.io | worker | Must | Demo 2 |
| Canvas buffer in the browser: apply a batch of changes, colors of the changed rectangle for drawing, PNG | core | npm | participant app, projector | Must | Demo 2 |
| Photo to template in the canvas palette: downscaling, palette mapping, optional dithering | pixel | npm | participant app | Should | Demo 2 |
| Python bindings returning NumPy arrays, replay of events onto a canvas | py | PyPI | data and ML | Should | small-group test, end of stage 3 (Feb-Mar 2027) |
| Lint rules as ML features: orphan pixels, off-palette colors | lint | PyPI | ML | Should | small-group test |
| Print export: integer upscaling, Scale2x as an option | pixel | crates.io | worker | Should | small-group test |
| Canvas shape: a mask of usable pixels, built from a square, circle or triangle | core | npm | Place creator, participant app | Should | small-group test |
| Default palettes for a new Place: read Lospec, `.gpl` and `.hex` palette files | core | npm | Place creator | Should | small-group test |
| Color regions: connected areas of one color with their size and bounding box | core | PyPI | data and ML | Should | small-group test |
| Template progress and damage detection: diff of a template against the canvas | core | npm, PyPI | participant app, data and ML | Could | small-group test |
| Canvas shape from an image: a mask from its alpha channel | core | npm | Place creator | Could | small-group test |
| Premoves as lines: the pixels of a line between two points | core | npm | participant app | Could | small-group test |
| Restore a damaged area from a snapshot: diff within a rectangle | core | crates.io | worker | Could | small-group test |

When a Tessera date and an own milestone collide, the Tessera item goes first: five people wait for it.

The board also has a graphics library column, which describes octo-lib itself. octo-lib stays a general graphics library for many uses, and Tessera is one of them. The Must items there (simple tools such as brush, shape, eraser and fill, a fully working canvas, palettes and colors, layers, animation and history) are M1 and M2, which the roadmap puts before T4. The Should items (dithering and lint, photo to template, export to several formats, an own file format) and the Could items (photos to pixel art by downscaling, reading other formats) are spread over T2, T3, M1 and M4, plus `.aseprite` import.

## Roadmap

There are two tracks. Tessera dates are set by the group project. The own track is defined by scope, not by dates. Rows are in the suggested order.

| Track | Milestone | Scope | Visible result |
| --- | --- | --- | --- |
| Both | M0 | workspace, CI, indexed and RGBA buffers, palettes, OKLab, PNG, golden-image tests | first `octobit-core` release |
| Tessera | T1, end of stage 1 (Oct-Nov 2026) | canvas buffer, palette check, snapshots and diffs | Tessera Demo 1: a pixel from a phone reaches the database |
| Tessera | T2, end of stage 2 (Dec 2026-Jan 2027) | first npm release with the canvas buffer and PNG, photo to template, timelapse, PNG export | Tessera Demo 2 |
| Own | M1 | document, layers, frames, history, compositing, `.octo` compatible with legacy files, the new `.octo` container with tiles | documents save and open in the new `.octo` |
| Tessera | T3, end of stage 3 (Feb-Mar 2027) | first PyPI release, lint rules and color regions for ML features, print upscaling, canvas shapes, palette files | Tessera small-group test |
| Own | M2 | `octobit-tools` and the `octobit-editor` facade, a selection type with an `i32` offset, history with a hash chain and signatures in `.octo` | engine ready for a UI |
| Tessera | T4, stage 4 (Apr-Jun 2027) | fixes and performance | Tessera at the GDG on Campus event |
| Own | M3 | Studio Beta: React UI on the WASM engine, parity checklist against the current Studio | first real users of the engine |
| Own | M4 | full linter with fixes, demo site | public demo |
| Own | M5 | native desktop shell | second platform |

The first npm release moves from M4 in the original vision to T2, and the first PyPI release to T3, because Tessera needs them earlier.

M0 checklist:

- [x] Cargo workspace (edition 2024) with `octobit-core`; other crates join when they have real code
- [x] `LICENSE-MIT`, `LICENSE-APACHE`, README and CONTRIBUTING (the organization default from `.github`)
- [x] CI on every pull request: format, clippy, tests on native and `wasm32`, license check with cargo-deny
- [x] Indexed and RGBA buffers, a palette type, sRGB, linear RGB and OKLab conversions
- [x] PNG read and write, including indexed PNG
- [x] Golden-image test harness with the first inputs
- [x] Ruleset on `main`: pull request, green CI, no force push. No required approvals while you work alone, because GitHub does not let authors approve their own pull requests
- [ ] A second owner of the octobit-dev organization, so the organization does not depend on one account

## Distribution and naming

| Where | Name |
| --- | --- |
| GitHub | `octobit-dev/octo-lib`, later `octobit-dev/studio` |
| crates.io | `octobit-core`, `octobit-tools`, `octobit-pixel`, `octobit-lint`, `octobit-editor`, `octobit-cli` |
| npm | `@octobit-dev/lib` |
| PyPI | `octobit`, built from `octobit-py` (still free on 2026-12-23) |
| CLI binary | `octo` |
| License | MIT OR Apache-2.0 |

Crates are published only when they contain real functionality. crates.io prohibits name squatting.

## Versioning

- **One version for everything.** All crates, the npm package and the PyPI package share the version in the root `Cargo.toml`. A release is the tag `v<version>`, for example `v0.3.0`. The same version gives the same output in the browser, in Python and in Rust.
- **SemVer as Cargo reads it.** Before 1.0, a new minor version (0.3 to 0.4) may break, and a new patch version (0.3.0 to 0.3.1) only adds features or fixes bugs. After 1.0 the major version takes that role.
- **Breaking means:** removing or changing public API, a new variant in an enum that is not `#[non_exhaustive]`, removing a default feature, and any change in the output of an algorithm, which shows up as a changed golden file. Public error enums are `#[non_exhaustive]`, so new errors are not breaking.
- **The minimum supported Rust version** rises only in a minor release. Its value is open decision 4.
- **Changelog.** Every pull request that changes behavior adds a line to `CHANGELOG.md` under Unreleased. The release pull request turns Unreleased into the new version, and the release workflow publishes that section as the GitHub release.
- **1.0** comes no earlier than M3, when Studio runs on the engine and the API has met a real UI.
- **A release per milestone part.** Unreleased stays under about 20 lines. Fixes and features Tessera needs in between go out as patch releases.
- **Planned versions:** 0.5.0 closes M1 with the document model and `.octo` version 2. 0.6.0 adds `octobit-tools`, the `octo` CLI, and documents in npm and Python. 0.7.0 adds the `octobit-editor` facade and undoable selections. 0.8.0 adds history in `.octo` with the hash chain and the place for signatures; signing and checking them come later. Selection undo steps live only in the editor's history; the `.octo` history does not store them, because a selection belongs to one person. 0.9.x holds fixes from moving Studio onto the engine. 1.0.0 comes with M3 and freezes `.octo` 2.0.

## Non-goals

- Generative AI of any kind.
- Autotile generation, normal maps and color ramp generators (crowded market).
- An own `.aseprite` parser.
- Multi-threaded WebAssembly.
- Anything specific to one consumer: event formats, networking, storage.

## Open decisions

1. Timelapse output: GIF only, or video as well.
2. Desktop UI toolkit: egui, iced or Slint.
3. Tiled pixel storage in the engine's memory for large canvases. The file already stores tiles.
4. Minimum supported Rust version.
5. Weekly time budget, which sets dates for the own track.
6. Whether a separate OctoBit Live product will ever exist. The live event canvas is now Tessera, owned by its team.
7. Registering the OctoBit trademark before any paid product.

## Decision log

| Date | Decision | Why |
| --- | --- | --- |
| 2026-09-22 | No generative AI | many communities and contests ban it; the artist stays in control |
| 2026-09-22 | GitHub organization `octobit-dev`, crates `octobit-*`, npm scope `@octobit-dev` | `octo-core`, `octo-tools`, `octo-cli` on crates.io and the `@octobit` npm scope are taken |
| 2026-09-28 | Rust core with Python bindings through PyO3 and maturin | the library must be fast; Python users install it with pip, like Polars or pydantic-core |
| 2026-10-24 | Tessera lives in `gdg-pw`, octo-lib stays in `octobit-dev` | the team owns its project; Tessera uses octo-lib like any other library |
| 2026-11-17 | A diff between two buffers is a list of changed pixels `(x, y, index)`; how a consumer stores snapshots is up to the consumer | matches pixel events in Tessera; storage is a non-goal |
| 2026-11-17 | PNG through the `png` crate, behind a `png` feature that is on by default | an existing crate; a slim WASM build can leave PNG out, so open decision 1 stays open |
| 2026-11-17 | PNG decoders reject images above 64 Mi pixels | protects against small files that expand to gigabytes |
| 2026-11-17 | `RgbaBuffer` stores raw RGBA bytes, not `Rgba8` values | the WASM binding can expose a view of memory without a copy or `unsafe` |
| 2026-11-17 | Crates are released from tags `<crate>-v<version>` through crates.io trusted publishing; a crate's first version is published by hand | no stored token; crates.io sets up trusted publishing only for an existing crate |
| 2026-12-13 | Own WebAssembly bindings instead of wasm-bindgen, with a hand-written JavaScript layer and TypeScript types | the API is only numbers and byte buffers, so we skip extra build tools and `unsafe` blocks and save a copy per batch |
| 2026-12-13 | Runtime dependencies only for complex file formats (PNG, GIF, later `.aseprite`), each behind a feature; Python bindings stay on PyO3 and maturin | own deflate or LZW code risks bugs and decompression bombs; building wheels for every platform is what maturin does |
| 2026-12-13 | Tessera uses octo-lib wherever it touches pixels; the Java backend, networking and Redis do not | the same results in the browser, the worker and Python; on the JVM the engine would only add overhead |
| 2026-12-16 | octo-lib stays a general graphics library; the graphics column of Tessera's MoSCoW board goes to the own track (M1, M2 and later) | one engine for Studio, the CLI, Tessera and later projects, with consumer glue kept in each consumer |
| 2026-12-16 | Tessera needs added from the board: canvas shapes as masks, palette files, color regions, premove lines and damage detection through the template diff | a comparison of the board with this document found them missing; each one is a general feature, not Tessera code |
| 2026-12-16 | One version for all crates, npm and PyPI, released from tags `v<version>`; replaces the per-crate tags from 2026-11-17 | the promise of identical output holds per engine version, and crates that depend on each other never mix versions |
| 2026-12-16 | A changed algorithm output is a breaking change; public error enums are `#[non_exhaustive]` from 0.3.0 | consumers store and compare results, for example ML features; new errors should not break callers |
| 2026-12-16 | `CHANGELOG.md` with an Unreleased section, GitHub releases from tags, 1.0 no earlier than M3 | one place to read what changed; the API needs a real UI before it is stable |
| 2026-12-17 | Color conversions use only basic `f32` arithmetic: lookup tables for sRGB, Newton steps for the OKLab cube root, a checksum test on the output | `powf` and `cbrt` come from the platform math library and differ in the last bits between native and `wasm32` |
| 2026-12-17 | CI also runs the tests on `wasm32-wasip1`, with Node's WASI as the runner; the npm package gets its own `node:test` tests | basic float math gives the same bits on every `wasm32` target, so this checks what the browser build computes |
| 2026-12-17 | Golden images are PNGs in `tests/golden/`, compared by decoded pixels and palette, not by bytes | PNG bytes depend on encoder settings, and PNGs open in any viewer, so a pull request can show before and after |
| 2026-12-17 | `downscale` averages the source area each output pixel covers, in linear light and weighted by alpha; partly covered pixels count with the covered part | averaging sRGB values darkens mixes; area weights handle any ratio, such as 2.5, not only whole numbers |
| 2026-12-17 | `map_to_palette` picks the nearest color in OKLab, the lower index on a tie; pixels with alpha under 128 go to the first transparent color | OKLab distance follows how different colors look, and a fixed tie rule keeps the output identical everywhere |
| 2026-12-17 | Bayer dithering uses Knoll's pattern method with a 4x4 matrix; Floyd-Steinberg spreads the error in linear light | both work with any palette and keep the original brightness; Bayer is 16 times slower than no dithering (17 ms for 128x96 and 32 colors) |
| 2026-12-17 | Crates depend on each other through `[workspace.dependencies]` with the shared version; the release workflow fails if a requirement does not match the tag | a crate published with an old requirement would pull in the previous version of another crate |
| 2026-12-17 | `octobit-wasm` is not published on crates.io; its product is the npm package, whose version is checked against the crates in CI | a crate of `extern "C"` functions has no Rust users, and every published crate adds a manual first release |
| 2026-12-17 | The npm API is a `Canvas` class over handles; a batch applies whole or not at all and returns the changed rectangle; reads return views; errors are `OctoError` with a `code` | Tessera redraws only that rectangle, and all-or-nothing keeps the canvas in line with the server's check |
| 2026-12-17 | `@octobit-dev/lib` is one WebAssembly module with everything; closes open decision 1 | 99 KB gzipped, of which photo to template is 7 KB, so splitting saves little; if size ever matters, PNG (80 KB) is the part to split off |
| 2026-12-23 | `line` computes each pixel directly from the smaller endpoint, so `line(a, b)` is `line(b, a)` reversed | a Tessera premove line must cover the same pixels from either end, and without a running error term nothing overflows for any point |
| 2026-12-23 | A `Template` is clipped against the canvas and never fails on its position; `IndexedBuffer::diff_rect` rejects a rectangle outside the canvas with `OutOfBounds` | a template partly off the canvas is a normal case in a Place; changes for pixels that do not exist are a caller bug |
| 2026-12-23 | `Mask` is one byte per pixel; the circle is inscribed in the centered square | bytes are easy to read from Java and JavaScript; a circle centered on the canvas sticks out of the square on canvases like 4x3 |
| 2026-12-23 | Palette files are text in, text out, and the caller does the I/O; `.pal` refuses colors with alpha, `.gpl` adds an alpha column only when needed | the core also runs in a browser; dropping alpha silently would change the palette, and plain `.gpl` files stay readable in GIMP 2 |
| 2026-12-23 | Connected regions use a scanline flood fill, not union-find, numbered by first pixel in row order | on 512x512 it is 2.4-3.9 times faster on flat areas, which is most pixel art, and 14% slower on noise; the numbering does not depend on fill order |
| 2026-12-23 | Scale2x compares palette indices, not colors; pixels outside the image count as the edge pixel | the result uses only indices of the input, so it stays in the palette, and the transparent index needs no special case |
| 2026-12-23 | Orphan pixels look at all 8 neighbours; off-palette compares exact RGBA; rule ids are stable kebab-case names | 1-pixel diagonal lines are common and are not orphans; the ids end up in JSON, SARIF and ML features |
| 2026-12-23 | The npm T3 functions return copies, not views; the npm size budget goes from 110 to 128 KB gzipped | a view passed back into `apply` would detach when memory grows; the package is now 109 KB, which left no room under 110 |
| 2026-12-23 | Layer lists run bottom to top in the engine; `.octo` keeps Studio's top-to-bottom order | index order is drawing order; the file format stays compatible |
| 2026-12-23 | Layer opacity is a `u8`; legacy floats map by `round(clamp(f, 0, 1) * 255)` and are written back as the shortest decimal that reads the same | integer compositing; Studio's 2-decimal values round-trip unchanged |
| 2026-12-23 | Compositing is integer source-over on straight-alpha sRGB, rounded half up; group opacity and clipped children work as in Studio | the same bits on native and `wasm32`, and the same picture Studio shows |
| 2026-12-23 | History stores inverse edits, only the changed rectangle for pixel edits, 50 steps by default; a canvas resize can be undone | memory per step stays small; 50 is Studio's limit; Studio clears history on resize, which loses work |
| 2026-12-23 | The PyPI package `octobit` is built with PyO3 and maturin as abi3 wheels for CPython 3.10 and newer; `octobit-py` is not on crates.io | one wheel per platform covers every Python version, and a crate of PyO3 classes has no Rust users |
| 2026-12-23 | The Python API returns NumPy arrays and raises `octobit.OctoError`, a `ValueError` | data and ML code works on whole arrays without Python per pixel, and one exception type is easy to catch |
| 2026-12-23 | `target-lexicon` (Apache-2.0 WITH LLVM-exception) is allowed as a cargo-deny exception for that crate only | PyO3 needs it at build time and cannot leave it out; the LLVM exception only adds permissions to Apache-2.0, and the crate is not part of any built package |
| 2026-12-23 | `octo` reads and writes only `.octo` version 1, the legacy Studio format; reading caps a canvas at 64 Mi pixels | a new format is being designed, so no stopgap version should end up in files; Studio has no cap, but a small hostile file must not allocate gigabytes |
| 2026-12-23 | `.octo` metadata goes through `serde` and `serde_json`, gzip through `flate2`, behind an `octo` feature that is on by default | `flate2` is already in the graph through `png`; `serde` is the standard for JSON |
| 2026-12-23 | The new `.octo` follows `spec/octo.md`: a chunked container, indexed first, everything `.aseprite` holds, PSD blend modes, masks, adjustment layers and history | one documented format that imports from both without loss |
| 2026-12-23 | Competing with Aseprite as an editor is no longer a non-goal; octo-lib aims to be a complete graphics library | OctoBit competes through the library and the programs built on it |
| 2026-12-23 | `.octo` stores images larger than 256x256 as 256x256 tiles; smaller ones stay in one piece | readers load only visible tiles; small sprites pay nothing, large files grow about 1-3% |
| 2026-12-23 | Saved files keep history, with "save a copy without history" and a size cap; recording time is off by default | undo and evidence survive reopening; time stamps only when the user asks |
| 2026-12-23 | History is a SHA-256 chain; sessions can be signed with Ed25519, opt-in, keys passed in by the program | CRC-32 catches damage, not swaps; a shared key links files, so signing stays opt-in |
| 2026-12-23 | Extension `.octo` for both versions, MIME type `application/vnd.octobit.octo`; IANA registration after M3 | the signature bytes tell versions apart; registering puts the name in a public registry |
| 2026-12-23 | `.octo` 2.0 has 11 blend modes, at most 256 colors, one mask per layer and no ZIP variant | each mode has an integer formula; indices are `u8`; clipped layers animate masks |
| 2026-12-23 | `generate_palette` runs k-means in OKLab on a color histogram, seeded with the most common color, then the farthest by pixel count; if the image has transparent pixels, index 0 is transparent and counts toward n | no randomness, so one image always gives one palette; `map_to_palette` picks up the transparent color without options |
| 2026-12-23 | `outline` ignores pixels outside the image: they are neither transparent nor part of a shape | a sprite cut by the canvas edge gets no outline along that edge |
| 2026-12-23 | A double is the corner of an L whose only two same-index neighbours sit left or right and above or below, unless both arms run on straight or the L stands alone | that pixel can go without breaking the line, and rectangle corners stay |
| 2026-12-23 | Palette rules return `PaletteFinding`; `Finding` stays as it is | unused and near-duplicate colors have no pixel position |
| 2026-12-23 | Fixes return changes for the caller to apply and never add a color; off-palette pixels snap like `map_to_palette`, near duplicates merge into the lower index | the editor puts each fix into history; one nearest-color rule everywhere |
| 2026-12-23 | OKLCH uses own sine, cosine and arctangent in degrees: range reduction, exact for sine and cosine, and Taylor series in `f64`, checked against the standard library in tests | `sin`, `cos` and `atan2` come from the platform math library and differ in the last bits between native and `wasm32` |
| 2026-12-23 | OKLCH colors with chroma under 1e-5 are gray, with chroma 0 and hue 0 | grays from 8-bit sRGB have rounding noise under 3e-7, so their hue would be random |
| 2026-12-23 | `Oklch::map_to_srgb_gamut` lowers chroma at fixed lightness and hue to the largest chroma inside, found from where each cubic channel leaves 0 to 1 | a shifted hue stays put, where clipping bends it; inside chroma can have gaps, so plain bisection lands on the wrong edge |
| 2026-12-23 | `Oklch::is_in_srgb_gamut` checks the linear channels in `f64`, within 1e-5 of 0 to 1 | the same answer on every target; 8-bit colors converted to OKLCH land up to 1.8e-6 outside |
| 2026-12-23 | Sprite sheet JSON follows Aseprite's `--sheet --data`, hash and array; `frame` leaves out inner padding | game engines and their importers already read it; with padding inside, a sprite would shift by the padding |
| 2026-12-23 | Sheet JSON is behind a `json` feature, on by default; the layout needs no feature | the layout has no dependencies; `json` names what `serde` adds and can serve other JSON output |
| 2026-12-23 | Packed sheets use a bottom-left skyline over 13 widths and prefer a squarer sheet | no randomness; GPUs limit the longer side |
| 2026-12-23 | `pack_indexed` takes the transparent index; with `None` nothing is trimmed and gaps get index 0 | a document has one transparent index, as in Aseprite and `.octo`, and a color with alpha 0 may still be drawn |
| 2026-12-23 | Sheet frames are named `0`, `1`, ... without a title, `<title> <i>` with one, and a single frame just `<title>` | Phaser looks frames up by index; Aseprite names frames this way |
| 2026-12-23 | `Tag` lives in `animation`, with repeat and color as in `.octo` | sheets use it now and `Document` will |
| 2026-12-23 | Bindings return lint findings and fixes as flat rows, and palette fixes as a palette plus a remap table | the shapes `apply` and NumPy indexing use |
| 2026-12-23 | Binding fixes reject findings outside the image or palette and NaN or negative thresholds, where the engine skips or finds nothing | as in `apply`, such input is a caller bug |
| 2026-12-23 | npm throws `RangeError` for a number argument or array value that is not an integer in range | the module would wrap it, so NaN, 1.9 and 2^32 + 1 acted as 0 or 1 |
| 2026-12-23 | The npm size budget goes from 128 to 136 KB gzipped | the lint rules, fixes, palette generation and outlines add 18 KB; the package is now 127 KB |
| 2026-12-23 | Short lists in lint and palette code sort with an insertion sort, and `generate_palette` counts colors with a radix sort, not a hash map | each `slice::sort` costs several KB of WebAssembly; the radix sort is also faster, at 8 bytes per pixel while counting |
| 2026-12-23 | An ellipse holds the pixels nearest to the ideal ellipse along each row and column, minus corners that would double its outline | circles up to 64 pixels match Zingl's `plotEllipseRect`; rows have a closed form, and thin ellipses still reach every side |
| 2026-12-23 | Set operations for selections work on `Mask` of equal size and change it in place; M2 adds a selection type with an `i32` offset | a selection moved past the canvas edge and back must keep its pixels |
| 2026-12-23 | `line` and shapes take and give `i32` points; shapes take two corners in any order | a drag past the top or left edge has negative points, as cel and mask positions in `spec/octo.md` do |
| 2026-12-23 | Shapes are span iterators with `clip`; `fill_spans` paints them and returns the changed rectangle | a shape far larger than the canvas costs only its visible rows; the rectangle feeds damage and history |
| 2026-12-23 | A filled polygon is its outline lines plus the pixel centers inside by the nonzero rule | a lasso that loops or crosses itself keeps its area, and traced pixels stay selected |
| 2026-12-23 | A document has one palette and a transparent index; new documents are indexed and start with one transparent color, the transparent index 0 | the format is indexed first (spec 4.2); one transparent index per document, as in `.aseprite` |
| 2026-12-23 | A smaller palette that leaves an index in use without a color is an error, never a clamp | clamping would change pixels the user did not touch |
| 2026-12-23 | Each cel has its own `i32` position and size and grows when written outside it; `crop_cel` shrinks it to its visible pixels | an empty frame costs nothing, and sprites far from the origin stay small |
| 2026-12-23 | Linked cels share one image and stay within one layer; images belong to their layer | as in Aseprite; removing a layer cannot leave a cel of another layer without pixels |
| 2026-12-23 | The palette, layers, cels and images take ids from one counter, never reused; a new document's palette has id 1 | the same id space as `.octo` objects (spec 3.6), so a file keeps its ids |
| 2026-12-23 | Pixel layer opacity in compositing is `mul255(layer opacity, cel opacity)`, also for a layer with clipped children | one rule for both cases; with cel opacity 255 the result is the same as before |
| 2026-12-23 | The canvas is 1 to 65535 pixels on a side and at most 64 Mi pixels | the `.octo` limits (spec 8), so every document can be saved |
| 2026-12-23 | RGBA pixels with alpha 0 are stored as `[0, 0, 0, 0]` | empty pixels compare equal, so cropping and linking need no color rules |
| 2026-12-23 | `Document` edits return `Vec<Change>`, empty when nothing changed, and then record no undo step; edits that create a layer return its id instead | a UI redraws from the returned changes, and a no-op does not fill the history |
| 2026-12-23 | A cel image holds at most four times the canvas pixels or 16 Mi pixels, whichever is more, and never more than 64 Mi pixels; the relative limit is checked only when an image grows | a one-pixel write far from a cel would otherwise allocate gigabytes, and on Linux the process is killed instead of getting an error; shrinking the canvas must not break existing cels |
| 2026-12-23 | Inside a step a growing image takes a margin of its own size, at least 64 pixels, within the canvas, and the outermost step crops it to the old and written area | a 2000-pixel stroke copies its image a few times instead of 2000 times |
| 2026-12-23 | Undo and redo allocate everything a step needs before they apply it, and on error leave the document and history as they were | a step either applies fully or not at all |
| 2026-12-23 | One call reports each change once per layer and frame, with the rectangles joined | undoing a long stroke returns a few changes, not one per pixel |
| 2026-12-23 | `Document::step` takes back the edits of a closure that returns an error; `begin_step` and `end_step` stay for strokes across events | a failed tool leaves no half-done step; pointer events cannot sit in one closure |
| 2026-12-23 | `with_palette` takes the transparent index explicitly | a palette without a transparent color is valid, so the index cannot be guessed |
| 2026-12-23 | `octo::write` writes the document palette and keeps swatch ids and names where the color did not change | Studio shows the palette the user edited |
| 2026-12-23 | `octo::read` reads both versions into `OctoFile`; `octo::write` writes version 2 and `write_v1` the legacy one | one call opens any file; new files are version 2, and Studio still opens only version 1 |
| 2026-12-23 | The M1 reader refuses version 2 features a document cannot show and drops editor-only data it cannot hold | a file must never look wrong; M2 adds the dropped parts |
| 2026-12-23 | A pixel layer keeps its cels in a map by frame, not one slot per frame | memory follows the cels; 65535 layers and frames would need about 100 GB |
| 2026-12-23 | A cel's image ends within `i32` coordinates: x + width and y + height at most 2^31 | a writer can crop and offset any cel without overflow |
| 2026-12-23 | Unknown ancillary chunks that are safe to copy stay in `Info` and are written back; unsafe ones are dropped | spec 3.5; the library cannot tell whether an edit broke what an unsafe chunk refers to |
| 2026-12-23 | CI fuzzes `octo::read` with cargo-fuzz; `libfuzzer-sys` alone may use NCSA | spec section 8 asks for it; NCSA is permissive, and the fuzz crate is never published |
| 2026-12-23 | A release follows each part of a milestone, with the planned versions 0.5 to 1.0 in Versioning | Unreleased had grown to 43 lines with two breaking changes; smaller releases are easier to adopt and check |
| 2026-12-23 | `octo` parses arguments with clap and its derive macros, without color output | it is the most used parser, MIT OR Apache-2.0, and gives help, suggestions and `--version` for little code |
| 2026-12-23 | `octo` exits with 0 when done and clean, 1 on lint findings, 2 on usage or file errors; every error is one line `octo: <path>: <reason>`, plus clap's tip line for a usage error | CI can tell findings from a broken run, as with ESLint |
| 2026-12-23 | Lint JSON and SARIF are written by `octobit-cli`, not `octobit-lint` | they describe a run over files, with paths and a tool version; the lint crate stays free of I/O and `serde`, so the npm package does not grow |
| 2026-12-23 | `octo lint --format github` prints workflow commands next to SARIF | annotations without code scanning, which private repositories get only with GitHub Advanced Security |
| 2026-12-23 | `octo` reads `.octo` version 2 only with `--allow-draft` and writes only version 2 | spec 11: release readers open drafts only on request; new files should not be version 1 |
| 2026-12-23 | `octo lint --format sarif` and `json` print a document even when an error stops the run | a CI upload step fails on an empty file |
| 2026-12-23 | Tools implement a `Tool` trait: `pointer_down`, `pointer_move`, `pointer_up` and `cancel` take a `Context` and return an `Update` | the editor owns the current tool and lends it the document, layer, color and selection for each event |
| 2026-12-23 | A stroke is one step from pointer down to pointer up; `cancel` uses the new `Document::cancel_step` | undo would leave a redo step, and after a stroke that changed nothing it would take back an older step |
| 2026-12-23 | Shape previews are drawn into the document in one step per drag; each move writes only the pixels that differ from the last preview with `Document::write_spans`, and pointer up leaves what one draw would | layer order and opacity stay right, a move costs its changed pixels instead of the whole shape, and undo sees one step |
| 2026-12-23 | Pixel-perfect drops the middle of three kept pixels in a row that form an L and gives it back its value from before the stroke | pixels show under the pointer at once instead of one pixel late |
| 2026-12-23 | Pencil and fill mask each write with `Selection::to_mask` of the written rectangle, shapes cut their spans with the selection's; selection tools clip to the canvas, and an empty result is no selection | no canvas-sized mask per pointer event; an empty selection would block every tool |
| 2026-12-23 | Selection changes become undoable in the `octobit-editor` pull request, where the editor owns the selection; `Context.selection` and `Update.selection` may change then | the tools crate has no place to keep them, and the editor will |
| 2026-12-23 | A `Selection` mask is cropped to its pixels and covers at most 64 Mi pixels | equal pixel sets compare equal, and a union of two selections far apart fails instead of allocating gigabytes |
| 2026-12-23 | During a stroke only the tool writes to the document; other edits wait for pointer up | a preview gives back pixels it read at pointer down, and the editor queues edits the program makes then |
| 2026-12-23 | Every Python `OctoError` carries the npm error `code`, the older API included | scripts can tell errors apart without parsing messages, the same way in both languages |
| 2026-12-23 | Python `Document.step()` ends the step when its block raises and keeps the edits made so far | matching npm's begin and end |
| 2026-12-23 | Documents ship as a second module, `@octobit-dev/lib/document` (replaces the 2026-12-17 row) | the document entry is 205 KB gzipped against a 224 KB budget, and Tessera phones load only the canvas module |
| 2026-12-24 | Editor history is a list of steps that each name a document step, a selection to swap back as row spans or one bit per pixel, whichever is smaller, or both; `Document::recorded_steps` tells the editor whether a call made a document step | pixels stay only in the document's history, one limit covers both kinds of step, a rectangle selection costs 12 bytes per row, and a dithered magic wand pick at most 1/8 byte per pixel |
| 2026-12-24 | During a stroke, undo, redo, a new tool and selection commands fail with `StrokeInProgress`; a new color, layer or frame applies from the next stroke | undo would end the tool's step, and cancelling the stroke on its own would drop what the user is still drawing |
| 2026-12-24 | Every editor call returns its `Events`; there is no queue to drain | each binding call can return what to redraw, and nothing piles up when a shell forgets to drain |
| 2026-12-24 | `Editor::edit` takes a `Send + Sync` closure over the document and returns an id; during a stroke it waits and runs after the stroke as its own step, and failures come back in `Events::failed` with their ids | the editor stays free of any consumer's event format, a failed edit leaves nothing behind, a binding can tell which edit failed, and the editor stays `Send` and `Sync` |
| 2026-12-24 | The active frame follows its frame through edits, undo and redo by `Document::frame_key`; if the frame is removed, the frame that takes its index becomes active, and undo of that step makes it active again, as for a removed active layer. A removed frame keeps its key through undo, redo and a failed step | `Change::Frames` does not say which frames moved, and silently drawing on another frame is worse than one new public function |
| 2026-12-24 | The editor keeps one indexed and one RGBA color and draws with the one matching the active layer | switching between an indexed and an RGBA layer must not make every stroke fail with `ColorMismatch` |
| 2026-12-24 | `set_tool` refuses a tool in the middle of a stroke; a stroke whose tool fails stays until pointer up or cancel | a copied active tool wedged the editor, and ending the stroke inside a failing call would drop the queued edits' events |
| 2026-12-24 | Blend modes have the same kebab-case names in npm and Python, such as `hard-light` | they match `color-mode`, and scripts move between the two unchanged |
| 2026-12-24 | Merging draws each layer with its blend mode, and an indexed layer refuses a layer whose mode is not normal | the picture can stay only over an opaque normal receiving layer, with sources not clipped to pixels below full alpha (needed, not enough), which is the usual case; indices cannot hold mixed colors |
| 2026-12-24 | Clipped layers draw onto their parent's pixels with their own modes, alpha times the parent's alpha (replaces the clipping part of the 2026-12-23 compositing row) | a multiply shadow or screen light on a base color is what clipping is for; normal clipped layers on opaque pixels keep their picture, but stacked ones raise a half-transparent base's alpha more than Studio did (224 against 192 for two opaque children over alpha 128), so anti-aliased base edges look different |
| 2026-12-24 | A normal group passes through at every opacity and mixes with the backdrop by its opacity, weighted by alpha; other modes isolate (replaces the group part of the 2026-12-23 compositing row) | no jump between opacity 254 and 255; the alpha weights keep a half-transparent group over empty pixels from turning dark |
| 2026-12-24 | All strings of a version 2 `.octo` file together hold at most 64 MiB; `hIST` does not count, and each keyframe has its own total | layer names in small compressed chunks could fill 4 GiB from an 8 MB file; the cap leaves room for 65535 layers with names of 1 KiB |
| 2026-12-24 | The JSON of a version 1 `.octo` file holds at most 1 Mi values, counted before parsing as 1 plus each `[`, `{` and `,` outside strings | a 60 KB file could need 2.8 GiB once parsed; the cap keeps that below 1 GiB, and 65535 layers from Studio count about 655,000 |
| 2026-12-24 | PNG lines above 256 MiB are refused | the `png` crate keeps whole lines outside its memory limit; only 16-bit images wider than 32 Mi pixels have such lines |
| 2026-12-24 | In npm and Python, `out-of-memory` covers PNG pixels that do not fit in memory; in npm a canvas too large to encode is `invalid-argument` | `invalid-png` is about the bytes a caller passes, and these errors are not |
| 2026-12-24 | `Events::redraw` returns the rectangle to draw again for a frame: the whole canvas for every kind of change except `Pixels`, `Cel` and `ColorMode` | the rule is easy to get wrong in each shell, and a kind of change added later must not leave old pixels on the screen |
| 2026-12-24 | When the palette loses the indexed color, its last color that is not transparent takes the place; undo and redo bring the old one back unless a color was set since | the next stroke must not fail with `IndexOutOfPalette` because of an earlier palette edit |
| 2026-12-24 | `Editor::clear` without a selection clears the canvas area of the active cel | GIMP and Aseprite do the same, and without a selection tools paint everywhere too |
| 2026-12-24 | An ellipse also drops doubled corners at its top and bottom, not only at its sides | 5x7 had 27 pixels and 7x5 had 23; now swapping width and height turns the shape, and circles stay as they are |
| 2026-12-24 | The pixel rules and fixes of `octobit-lint`, `near_duplicate_colors` and `Template::progress` return `BufferError::TooLarge` when memory runs out | an abort takes the whole WebAssembly module with it, and a list of findings can be many times larger than the image |
| 2026-12-24 | On WebAssembly, code that makes small allocations nobody can check, such as map nodes, names and the buffers of the PNG and zlib encoders, first checks that this much memory is free | saving must fail with `out-of-memory` and keep the canvas; on other systems the check would say little, because they hand out memory they may not have |
| 2026-12-24 | The npm package finds a crash by the module's state, which a crash leaves borrowed, and `init()` then starts a new one from the compiled file it kept; objects from before are invalid | calls that work pay almost nothing for it, and the page can go on without a reload |
| 2026-12-24 | Canvases and masks in Python hold at most 64 Mi pixels, and a larger one is `out-of-memory`; npm has no such limit | the system promises more memory than it has, so a huge canvas would be killed later instead of failing, while a WebAssembly module ends at 4 GiB |
| 2026-12-24 | The end of a Python step waits for reads in other threads, for which the module keeps the GIL on free-threaded Python, and new reads wait for it; other edits still raise `RuntimeError` | a failed end would leave the step open, and a thread that reads in a loop must not block it forever |
| 2026-12-24 | `octo` compares output names without case and with accents split from their letters (`unicode-normalization`), on every system | macOS and Windows disks take such names for one file, and a script must not lose files only there; the rare pair a disk keeps apart is an error too |
| 2026-12-24 | `octo lint --fix` runs every fix again until nothing changes, at most one pass per pixel and 32 more, and stops when an image comes back | a fixed pixel can make a new double, which can travel along stripes; a search on 24 sizes from 3x3 to 64x6 and 32x32 found images that need almost one pass for every 2 pixels, such as 62 on 32x4, and none that never ends |
| 2026-12-24 | The history log of `.octo` keeps its stored bytes and is checked only by `octo::history` | a broken log must not keep a file from opening |
| 2026-12-24 | A document that changed without a record keeps its history with a marked gap and a keyframe; a gap right after a gap replaces it | one edit by a script should not cost the whole history, and 100 of them should not add 100 keyframes |
| 2026-12-24 | A history log whose end cannot be read is written back unchanged | the writer cannot continue it, and throwing it away would lose what a later version may read |
| 2026-12-24 | State hashes of the `.octo` history have the frozen form of 2.0, and take `HEAD.next_id` as 0 | later fields join only when used, so old checkpoints match in every version; a cancelled stroke uses up ids without a step |
| 2026-12-24 | Checkpoints, gaps and keyframes carry the lowest minor version of their state; the file header covers only the document | an older reader says "newer version" and not "diverged" |
| 2026-12-24 | Edits of the `.octo` history carry their length, and unknown ops from 0x8000 are skipped because they never touch critical chunks | tags, slices and user data can come in a minor version without stopping the replay of older readers |
| 2026-12-24 | `.octo` history chunks use codecs 0 and 1 in all of 2.x | every 2.x editor must read the end of a log to continue it |
| 2026-12-24 | History keyframes keep images uncropped and come in parts of about 16 MiB | recording goes on with the live document and its undo, and 1 GiB of pixels does not fit one chunk of 256 MiB |
| 2026-12-24 | A history segment may have the 256 MiB of any chunk and a log 4 GiB; a larger step becomes a gap | a step above 256 MiB is rare, and a log holds more than three keyframes of the largest document |
| 2026-12-24 | The undo limit of a history replay counts step entries and removed images by a formula in the format | an undo past the limit is an error, so 32-bit and 64-bit readers must agree on it |
| 2026-12-24 | An undo that the log cannot reach is a step with the source "undo" | undo in an editor goes on over keyframes and gaps |
| 2026-12-24 | `.octo` history has a resize-image edit in place of remove-image | a stroke that grows its cel stores its own pixels, 9 KB against 147 KB for 200 strokes; images leave with their last cel |
| 2026-12-24 | Entries of the `.octo` history carry their length, kinds from 128 never change the document, and selection steps are left out | logs with several people can come in a minor version |
| 2026-12-24 | The npm document entry may have 240 KB gzipped | history adds 15 KB, mostly SHA-256 and keyframes, and the npm editor will need it in the same module |
| 2026-12-24 | Going on with the `.octo` history of a file adds a "reopened" entry; a keyframe comes only after 1 MiB of entries, or more for large documents | a keyframe of the document for every opening cost more than the edits |
| 2026-12-24 | One step of the `.octo` history may take 512 Mi of work, counted by a formula in the format | a short entry could keep a reader busy for minutes |
| 2026-12-24 | A history signature covers the segment before it, and one in a wrong place is reported and never stops a replay (replaces "sessions can be signed") | several people can sign one file, and a signature says nothing about whether a log replays |
| 2026-12-24 | `history::Recorder` is the only public way to record history in `octobit-core`; `octo::write` only adds a gap and a keyframe | it compares the document with the log, so a wrong call gives a gap and never a broken log |
| 2026-12-24 | A `.octo` file holds at most 1 Mi history and unknown chunks together | a file that opens can also be saved after an edit |
| 2026-12-24 | `sha2` (MIT OR Apache-2.0), without default features, hashes the history | the most used implementation, and `no_std` |
| 2026-12-25 | A replay of `.octo` history ignores color locks and the layer flags 3 to 5, which state hashes of version 0 leave out | a file of a later version that keeps them must not lose its history in 0.8.0 |
| 2026-12-25 | The editor records `.octo` history only when a program asks, and trouble with the log never stops the drawing | a log shows everything that was erased, and a stroke is worth more than its history |
| 2026-12-25 | An edit reserves what ending its step takes, and fails if that does not fit | `end_step` returns no error, and an abort takes the whole WebAssembly module with it |
| 2026-12-25 | The npm editor ships as a third module, `@octobit-dev/lib/editor`, which holds documents too, with a limit of 320 KB gzipped | the editor adds over 70 KB gzipped, too much for pages that only read and write documents |
| 2026-12-26 | The `.octo` history is compressed every 256 KiB of entries, not every 1 MiB | the stroke that ends a segment took 16 ms in a browser module, and files grow by about 1% in drawing sessions and by up to 25% with large flat areas |
| 2026-12-26 | The npm editor entry may have 336 KB gzipped | recording the history takes 26 KB, and smaller code elsewhere gave 9 KB of that back |
| 2026-12-26 | `close()` and `stopRecording()` of the npm editor fail when memory does not suffice to save the history | it would be gone with the editor, and `free()` is there to give it up |

## Links

- Organization: [github.com/octobit-dev](https://github.com/octobit-dev)
- OctoBit Studio: [octobit.studio](https://octobit.studio)
- Tessera: [github.com/gdg-pw/tessera](https://github.com/gdg-pw/tessera)
