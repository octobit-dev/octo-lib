# Changelog

Notable changes to octo-lib. All packages (crates, npm and PyPI) share one version, see [Versioning](docs.md#versioning). Before 1.0, a new minor version (0.3 to 0.4) can break code or change the output of an algorithm.

## [Unreleased]

### Added

- `octobit-core`: `Oklch` color conversions, `Oklch::is_in_srgb_gamut` and `Oklch::map_to_srgb_gamut`, with the same bits on every target.
- `octobit-core`: `sheet::pack_rgba` and `sheet::pack_indexed` build sprite sheets as strips, rows, columns or packed, with trimming, merged duplicates, a maximum width and power-of-two sizes.
- `octobit-core`: `sheet::Meta::to_json` writes Aseprite's sprite sheet JSON, hash or array, behind the `json` feature, which is on by default.
- `octobit-core`: `animation::Tag` and `Direction` for named frame ranges with repeat and color.
- `@octobit-dev/lib`: `generatePalette`, `Canvas.outline`, every lint rule and fix, and `Canvas.setPalette` to apply palette fixes.
- `octobit` on PyPI: `generate_palette`, `Canvas.outline`, the lint rules for doubles, unused and near-duplicate colors and semi-transparent pixels, fixes for every rule, and `Canvas.set_palette`.
- `octobit-core`: `rectangle`, `ellipse` and `polygon` give the outline or fill of a shape as row spans, clipped to an area.
- `octobit-core`: `fill_spans` paints spans into an indexed or RGBA buffer, optionally through a mask, and returns the changed rectangle.
- `octobit-core`: selections on `Mask`: from spans, magic wand, union, intersection, subtraction, invert and bounds.

### Changed

- `line` takes and returns `i32` points in Rust, npm (`Int32Array`) and Python (`int32`).

### Fixed

- `@octobit-dev/lib`: a number argument or array value that is not an integer in range throws `RangeError` instead of wrapping, so NaN or 1.9 no longer act as 0 or 1.
- `@octobit-dev/lib`: `template`, `maskFromAlpha` and `damage` accept views such as `canvas.rgba()` when the call grows the memory.

## [0.4.0] - 2026-12-23

### Added

- `octobit-core`: `LinearRgb` and `Oklab` color conversions, with the same bits on every target.
- `octobit-core`: `line`, the pixels of a straight line.
- `octobit-core`: `Template` with `progress` and `damage`, and `IndexedBuffer::diff_rect`.
- `octobit-core`: `Mask` for square, circle and triangle canvases or an image's alpha.
- `octobit-core`: `palette_file` reads and writes `.hex`, `.gpl` and `.pal`.
- `octobit-core`: `Regions::find` for connected areas of one color.
- `octobit-core`: `Document` with layers, groups, frames, compositing and undo.
- `octobit-core`: `octo::read` and `octo::write` for `.octo` files from the current Studio (version 1).
- `octobit-pixel`, a new crate: downscaling, palette mapping with optional dithering, `upscale` and `scale2x`.
- `octobit-pixel`: `generate_palette` picks an n-color palette for an image with k-means in OKLab.
- `octobit-pixel`: `outline` draws a 1-pixel outline, outside or inside, with 4 or 8 neighbours.
- `octobit-lint`, a new crate with two rules: orphan pixels and off-palette colors.
- `octobit-lint`: rules for doubles, unused and near-duplicate colors and semi-transparent pixels, and fixes for every rule.
- `@octobit-dev/lib` on npm: canvas, PNG, photo to template, masks, palette files, template progress and lines.
- `octobit` on PyPI, with NumPy arrays and one abi3 wheel per platform for Python 3.10 and newer.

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

[Unreleased]: https://github.com/octobit-dev/octo-lib/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/octobit-dev/octo-lib/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/octobit-dev/octo-lib/compare/octobit-core-v0.2.0...v0.3.0
[0.2.0]: https://github.com/octobit-dev/octo-lib/compare/octobit-core-v0.1.0...octobit-core-v0.2.0
[0.1.0]: https://github.com/octobit-dev/octo-lib/tree/octobit-core-v0.1.0
