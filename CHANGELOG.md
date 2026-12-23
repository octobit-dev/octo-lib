# Changelog

Notable changes to octo-lib. All packages (crates, npm and PyPI) share one version, see [Versioning](docs.md#versioning). Before 1.0, a new minor version (0.3 to 0.4) can break code or change the output of an algorithm.

## [Unreleased]

### Added

- `octobit-core`: `LinearRgb` and `Oklab`, with conversions from and to `Rgba8` and `Oklab::distance_squared`. They use lookup tables and basic arithmetic only, so every target gives the same bits.
- `octobit-pixel`, a new crate for turning images into pixel art: `downscale` averages the covered area in linear light, and `map_to_palette` picks the nearest palette color in OKLab, with optional Bayer or Floyd-Steinberg dithering.
- `@octobit-dev/lib`, the npm package, built from the new `octobit-wasm` bindings: `Canvas` with batches of pixel changes that return the changed rectangle, RGBA of a rectangle for drawing, indexed PNG read and write, and photo to template in the canvas palette; `decodePng` for any PNG. 109 KB gzipped, with TypeScript types.
- `octobit-core`: `line` returns the pixels of a straight line between two points (Bresenham) in drawing order, the same pixels in both directions.
- `octobit-core`: `Template` compares an image placed on a canvas with the canvas: `progress` lists the pixels still missing and `damage` the ones lost between two snapshots. `IndexedBuffer::diff_rect` lists the changes inside one rectangle, for example to bring it back to a snapshot.
- `octobit-core`: `Mask` and `Shape` mark the usable pixels of a square, circle or triangle canvas, or of an image's alpha channel, as one byte per pixel.
- `octobit-core`: the `palette_file` module reads and writes Lospec `.hex`, GIMP `.gpl` and JASC `.pal` palette files.
- `octobit-core`: `Regions::find` finds connected areas of one palette index, with 4 or 8 neighbours, and returns each area's index, size and bounding rectangle plus a label per pixel.
- `octobit-pixel`: `upscale` turns every pixel into an n x n block and `scale2x` doubles an indexed image with Scale2x (EPX), both without new palette indices, for print export.
- `octobit-lint`, a new crate with the first lint rules: orphan pixels and off-palette colors, as findings with positions and stable rule ids.
- `@octobit-dev/lib`: `mask` and `maskFromAlpha` for canvas shapes, `readPalette`, `writeHex`, `writeGpl` and `writePal` for palette files, `canvas.progress` and `canvas.damage` for templates, and `line` for the pixels of a line. Palette file errors have the code `invalid-palette-file` and the engine's message.
- `octobit-core`: `Document`, a canvas with frames and a tree of pixel layers and groups: add, remove, move, rename, visibility, lock, opacity, merge, group, flip and canvas resize. `composite` blends any rectangle of a frame with integer source-over, layer and group opacity and clipped children, as OctoBit Studio shows them. Every change can be undone and redone, strokes group into one step, and each change reports what to redraw.
- `octobit` on PyPI, the Python package built from the new `octobit-py` bindings: `Palette` and `Canvas` with NumPy pixels, all-or-nothing batches, diffs, PNG and photo to template; `replay` of a stream of pixel changes in chunks; color regions, orphan pixel and off-palette lint, canvas masks, template progress and damage, palette files, upscaling and lines. One abi3 wheel per platform covers CPython 3.10 and newer.
- `octobit-core`: `octo::read` and `octo::write` for OctoBit Studio's `.octo` files, behind the default `octo` feature. They hold version 1, the format of the legacy TypeScript Studio, with one frame; a new `.octo` format is being designed.

## [0.3.0] - 2026-12-16

### Added

- `octobit-core`: animated GIF export with `gif::AnimationEncoder`, behind the `gif` feature, which is on by default. With an opaque palette, every frame after the first stores only the rectangle that changed.
- `octobit-core`: `Rect` and `IndexedBuffer::changed_rect`, the smallest rectangle around the pixels that differ between two buffers.

### Changed

- `octobit-core`: `BufferError`, `PaletteError`, `PngError` and `GifError` are `#[non_exhaustive]`. A `match` on them outside the crate needs a `_` arm.
- All packages share one version, and release tags are `v<version>`.

## [0.2.0] - 2026-11-17

### Added

- `octobit-core`: indexed PNG read and write, `png::encode_indexed` and `png::decode_indexed`, behind the `png` feature, which is on by default.
- `octobit-core`: `RgbaBuffer`, `png::encode_rgba` and `png::decode_rgba`, which reads every kind of PNG.

### Changed

- `octobit-core`: `BufferError` covers both buffers, and `LengthMismatch` counts bytes.

## [0.1.0] - 2026-11-17

### Added

- `octobit-core`: `Rgba8`, `Palette` with 1 to 256 colors, and `IndexedBuffer` with snapshots, `diff` and `apply`.

[Unreleased]: https://github.com/octobit-dev/octo-lib/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/octobit-dev/octo-lib/compare/octobit-core-v0.2.0...v0.3.0
[0.2.0]: https://github.com/octobit-dev/octo-lib/compare/octobit-core-v0.1.0...octobit-core-v0.2.0
[0.1.0]: https://github.com/octobit-dev/octo-lib/tree/octobit-core-v0.1.0
