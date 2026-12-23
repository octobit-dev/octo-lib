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
| `octobit-lint` | quality rules that return findings and optional fixes; output as an editor overlay, JSON or SARIF |
| `octobit-editor` | facade for UI shells: commands, input events, change events, state queries |
| `octobit-wasm` | own WebAssembly bindings with a thin JavaScript layer and TypeScript types, npm package `@octobit-dev/lib` |
| `octobit-py` | Python bindings (PyO3 + maturin), PyPI package `octobit`, returns NumPy arrays |
| `octobit-cli` | the `octo` binary: lint, convert, export |

Linter rules come in three tiers. Simple rules fix automatically: orphan pixels, doubles on outlines, off-palette colors, unused and near-duplicate colors, stray semi-transparent pixels. Medium rules fix sometimes: irregular jaggies, tile seams. Hard rules only advise: banding, pillow shading. SARIF output shows up as annotations directly in GitHub pull requests.

Files: `.octo` read and write with format versioning and full compatibility with files saved by the TypeScript Studio; `.aseprite` import through an existing crate; export to PNG (including indexed PNG), GIF and sprite sheets with JSON metadata; palettes in Lospec, `.gpl`, `.hex` and `.pal` formats.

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
| `octo` CLI and GitHub Action | this repository | lint with SARIF annotations in pull requests, batch conversion, export | binary |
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
| Own | M1 | document, layers, frames, history, compositing, `.octo` compatible with legacy files | opens every existing Studio file |
| Tessera | T3, end of stage 3 (Feb-Mar 2027) | first PyPI release, lint rules and color regions for ML features, print upscaling, canvas shapes, palette files | Tessera small-group test |
| Own | M2 | `octobit-tools` and the `octobit-editor` facade | engine ready for a UI |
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

## Non-goals

- Generative AI of any kind.
- Autotile generation, normal maps and color ramp generators (crowded market).
- An own `.aseprite` parser.
- Competing with Aseprite as a general-purpose editor.
- Multi-threaded WebAssembly.
- Anything specific to one consumer: event formats, networking, storage.

## Open decisions

1. Timelapse output: GIF only, or video as well.
2. Desktop UI toolkit: egui, iced or Slint.
3. Tiled pixel storage for large canvases, only when a consumer needs it.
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
| 2026-12-13 | Own WebAssembly bindings without wasm-bindgen: exported functions, handles into a table in Rust, buffers owned by Rust, a hand-written JavaScript layer and TypeScript types, tests with `node:test` | the API is numbers and byte buffers; no build tools beyond cargo and Node, no `unsafe` blocks, and one copy fewer per batch than wasm-bindgen slices |
| 2026-12-13 | Runtime dependencies only for complex file formats (PNG, GIF, later `.aseprite`), each behind a feature; Python bindings stay on PyO3 and maturin | own deflate or LZW code risks bugs and decompression bombs; building wheels for every platform is what maturin does |
| 2026-12-13 | Tessera uses octo-lib wherever it works on pixels; the Java backend, networking, Redis and viewport scaling stay without it | one engine gives identical results in the browser, the worker and Python; the backend check is one comparison, and JNI or WASM in the JVM would only add overhead |
| 2026-12-16 | octo-lib stays a general graphics library for many uses; the graphics library column of Tessera's MoSCoW board maps to the own track (M1, M2 and later), not to Tessera-specific code | one engine serves Studio, the CLI, Tessera and future projects; consumer glue stays in each consumer |
| 2026-12-16 | Tessera needs added from the board: canvas shapes as masks, palette files, color regions, premove lines and damage detection through the template diff | a comparison of the board with this document found them missing; each one is a general feature, not Tessera code |
| 2026-12-16 | One version for all crates, npm and PyPI, released from tags `v<version>`; replaces the per-crate tags from 2026-11-17 | the promise of identical output holds per engine version, and crates that depend on each other never mix versions |
| 2026-12-16 | A changed algorithm output is a breaking change; public error enums are `#[non_exhaustive]` from 0.3.0 | consumers store and compare results, for example ML features; new errors should not break callers |
| 2026-12-16 | `CHANGELOG.md` with an Unreleased section, GitHub releases from tags, 1.0 no earlier than M3 | one place to read what changed; the API needs a real UI before it is stable |
| 2026-12-17 | Color conversions use `f32` with basic arithmetic only: sRGB through lookup tables, the OKLab cube root through Newton steps, no `powf` or `cbrt` outside tests; a checksum test pins the output | `powf` and `cbrt` call the platform's math library, whose last bits differ; basic IEEE operations give the same bits on native and `wasm32` |
| 2026-12-17 | Tests also run on `wasm32-wasip1` in CI, with Node's WASI as the test runner (`tools/wasi-runner.mjs`); the JavaScript API of `octobit-wasm` gets its own `node:test` tests | basic floating-point arithmetic gives the same bits in every `wasm32` target, so the results on `wasip1` show what the browser build computes; only cargo and Node are needed |
| 2026-12-17 | Golden images are PNG files in `tests/golden/`, compared by decoded pixels and palette, never by file bytes; `OCTOBIT_BLESS=1` rewrites them; the harness is the unpublished crate `octobit-golden` | PNG bytes depend on encoder settings, pixels do not; PNG files open in any viewer, so pull requests can show before and after |
| 2026-12-17 | `downscale` averages the source area each output pixel covers, in linear light and weighted by alpha; partly covered pixels count with the covered part | averaging sRGB values darkens mixes; area weights handle any ratio, such as 2.5, not only whole numbers |
| 2026-12-17 | `map_to_palette` picks the nearest palette color in OKLab, the lower index on a tie; pixels with alpha below 128 take the first fully transparent palette color if there is one | OKLab distance matches how different colors look; a fixed tie rule keeps the output the same everywhere |
| 2026-12-17 | Bayer dithering uses Knoll's pattern method: 16 palette colors whose average in linear light is the pixel color, sorted by OKLab lightness and picked by a 4x4 Bayer matrix. Floyd-Steinberg moves the error in linear light, left to right | both work with any palette, not only evenly spaced ones, and keep the brightness of the original; Bayer is 16 times slower than no dithering (17 ms for 128x96 pixels and 32 colors) |
| 2026-12-17 | Crates depend on each other through `[workspace.dependencies]` with the shared version; the release workflow fails if a requirement does not match the tag | a crate published with an old requirement would pull in the previous version of another crate |
| 2026-12-17 | `octobit-wasm` is not published on crates.io; its product is the npm package, whose version is checked against the crates in CI | a crate of `extern "C"` functions has no Rust users, and every published crate adds a manual first release |
| 2026-12-17 | The npm API is a `Canvas` class over handles: a batch of changes is applied whole or not at all and returns the rectangle around the listed pixels; `rgba()` and `pixels()` return views valid until the next call; errors are `OctoError` with a string `code` | Tessera redraws only the changed rectangle with one `putImageData`; an all-or-nothing batch keeps the canvas consistent with the server's check |
| 2026-12-17 | `@octobit-dev/lib` ships one WebAssembly module with everything, no modules loaded on demand; closes open decision 1 | 99 KB gzipped in total; photo to template is 7 KB of it, so splitting it off saves little, and one `init()` keeps the API simple. PNG (80 KB) is the part to split off if size ever matters |
| 2026-12-23 | `line` computes every pixel directly as `round(i * d / n)` from the endpoint that is smaller by `(x, y)`, so `line(a, b)` is `line(b, a)` reversed | a premove line in Tessera must cover the same pixels whichever end the user starts from; no running error term means no overflow up to `u32::MAX` |
| 2026-12-23 | A `Template` is clipped against the canvas and never fails on its position; `IndexedBuffer::diff_rect` rejects a rectangle outside the canvas with `OutOfBounds` | a template partly off the canvas is a normal case in a Place; changes for pixels that do not exist are a caller bug |
| 2026-12-23 | A `Mask` stores one byte per pixel (0 or 1), not bits; the circle is inscribed in the square, and an odd leftover pixel goes to the right or the bottom; `from_alpha` uses the alpha threshold 128 of `octobit-pixel` | bytes are easy to read from Java and JavaScript and to expose as a view; a circle centered on the canvas instead of the square leaves stray pixels outside the square on canvases such as 4x3 |
| 2026-12-23 | Palette files are read from `&str` and written to `String`, the caller does the I/O; `read` detects the format from the first line; the `.pal` writer fails on colors with alpha instead of dropping it, and `.gpl` gets an alpha column only when a color needs one | no file system access in the core, which also runs in a browser; a silent loss of alpha would change the palette, and RGB-only `.gpl` files stay readable by GIMP 2 |
| 2026-12-23 | Connected regions use a scanline flood fill with an explicit stack, not union-find, and are numbered by their first pixel in row order; labels are `u32` | on 512x512 the fill is 2.4-3.9 times faster on flat areas, which is most pixel art, and 14% slower on noise; the numbering does not depend on fill order, so every target gives the same labels |
| 2026-12-23 | Scale2x compares palette indices, not colors; pixels outside the image count as the edge pixel | the result uses only indices of the input, so it stays in the palette, and the transparent index needs no special case |
| 2026-12-23 | Orphan pixels use 8 neighbours inside the image; off-palette compares exact RGBA, and alpha 0 matches any fully transparent palette color; rule ids are stable kebab-case strings and findings come in row order | 1-pixel diagonal lines are common in pixel art and are not orphans; the rule ids become JSON, SARIF and ML feature names, so they must not change |
| 2026-12-23 | The npm T3 functions return copies, not views; a template is a `Canvas` and compares indices; the npm size budget rises from 110 to 128 KB gzipped | a view passed back into `apply` would detach when memory grows; with masks, palette files, templates and lines the package is 109 KB (palette files 5.7 KB of it), and 110 KB left no room for a compiler update. PNG stays the part to split off if size matters |
| 2026-12-23 | Layer lists run bottom to top in the engine; `.octo` keeps Studio's top-to-bottom order | index order is drawing order; the file format stays compatible |
| 2026-12-23 | Layer opacity is a `u8`; legacy floats map by `round(clamp(f, 0, 1) * 255)` and are written back as the shortest decimal that reads the same | integer compositing; Studio's 2-decimal values round-trip unchanged |
| 2026-12-23 | Compositing is integer source-over on straight-alpha sRGB, rounded half up; a group below full opacity is composited on its own, and children of a pixel layer are clipped to its pixels, as in Studio | the same bits on native and `wasm32`, and the same picture as Studio, whose files can hold layers dropped inside a pixel layer |
| 2026-12-23 | History stores inverse edits: a pixel edit keeps only the changed rectangle, a structural edit the command plus the data it removed; 50 steps by default; a canvas resize can be undone | memory per step stays bounded; Studio's limit; Studio clears history on resize, which loses work |
| 2026-12-23 | The PyPI package `octobit` is built from `octobit-py` with PyO3 and maturin as abi3 wheels for CPython 3.10 and newer; `octobit-py` is not published on crates.io and is empty on wasm targets | one wheel per platform covers every Python version; a crate of PyO3 classes has no Rust users |
| 2026-12-23 | The Python API returns NumPy arrays: pixel changes as `(n, 3)` and positions as `(n, 2)` `uint32` rows, regions as a label image plus an `(n, 6)` table; invalid values raise `octobit.OctoError`, a `ValueError`, and wrong types `TypeError` | data and ML code works on whole arrays without Python code per pixel; one exception type is easy to catch |
| 2026-12-23 | `target-lexicon` (Apache-2.0 WITH LLVM-exception) is allowed as a cargo-deny exception for that crate only | PyO3 needs it at build time and cannot leave it out; the LLVM exception only adds permissions to Apache-2.0, and the crate is not part of any built package |
| 2026-12-23 | `octo` reads and writes only `.octo` version 1, the legacy Studio's format, for compatibility; `write` refuses a document without layers or with more than one frame and does not store the frame duration; reading caps a canvas at 64 Mi pixels (Studio has no cap), all pixel layers at 256 Mi pixels, metadata at 16 MiB and nesting at 32 levels | a new `.octo` format is being designed, so no other provisional version should exist in files; Studio cannot open a document without layers and has no frames or durations; a small hostile file cannot allocate gigabytes or overflow the stack |
| 2026-12-23 | `.octo` metadata goes through `serde` and `serde_json`, gzip through `flate2`, behind an `octo` feature that is on by default | `flate2` is already in the graph through `png`; `serde` is the standard for JSON |

## Links

- Organization: [github.com/octobit-dev](https://github.com/octobit-dev)
- OctoBit Studio: [octobit.studio](https://octobit.studio)
- Tessera: [github.com/gdg-pw/tessera](https://github.com/gdg-pw/tessera)
