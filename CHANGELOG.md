# Changelog

Notable changes to octo-lib. All packages (crates, npm and PyPI) share one version, see [Versioning](docs.md#versioning). Before 1.0, a new minor version (0.3 to 0.4) can break code or change the output of an algorithm.

## [Unreleased]

### Added

- `octobit-editor`: `Editor`, driven by pointer events and commands such as `clear` and `add_group`, with undo for pixels and selections, edits queued during a stroke, and the rectangle to redraw.
- `octobit-core`: `Selection::outline` returns the border of a selection as closed loops, up to a limit of points.
- `octobit-core`: `Document::recorded_steps` counts the undo steps a document has recorded.
- `octobit-core`: `Document::frame_key` follows a frame while frames are added, removed and moved.
- `octobit-core`: `BlendMode` with the 11 blend modes of `.octo` 2.0, `Document::set_blend_mode` and `Layer::blend_mode`; `.octo` files keep them.
- `@octobit-dev/lib/document` and `octobit` on PyPI: `setBlendMode` and `set_blend_mode`, and `blendMode` and `blend_mode` on layers.
- `octobit-core`: `write_v1` refuses a layer with a blend mode other than normal with `OctoError::BlendMode`.

### Changed

- `octobit-core`: clipped layers blend with their parent's pixels, and a normal group mixes its children with the layers below it at every opacity.
- All packages: `.octo` version 2 files hold at most 64 MiB of names, keys and texts together (`Limit::Strings`).
- All packages: the metadata of version 1 `.octo` files holds at most 1 Mi JSON values (`Limit::MetadataValues`), since a small file could use up memory.
- `octobit-core`: `octo::write` and `write_v1` refuse documents past the limits of `octo::read`.
- All packages: PNG decoding refuses palettes whose length is not a multiple of 3, which could panic, and `decode_rgba` refuses indices outside the palette, also in version 1 `.octo` files.
- `octobit-core`: some narrow, tall ellipses, such as 5x7, lose 4 corner pixels, so swapping width and height gives the same shape on its side.
- All packages: PNG encoding refuses images above 64 Mi pixels, which decoding does not accept, with `invalid-argument` in npm.
- All packages: encoded PNG files have other bytes and are about 20 bytes larger, with the same pixels.
- `octobit-core`: `LayerId` and `ImageId` promise only that ids are unique and never reused, not their order.
- `octobit-lint`: the pixel fixes, `PaletteFix::pixel_changes` and every rule but `unused_colors` return a `Result`, with `BufferError::TooLarge` when memory runs out.
- `octobit-core`: `Template::progress` returns a `Result`, with `BufferError::TooLarge` when memory runs out.
- `@octobit-dev/lib`: after a crash of the WebAssembly module every call throws `OctoError` with the new code `crashed`; `init()` starts a new module, and canvases and documents from before are lost.
- `@octobit-dev/lib`: `template` and `maskFromAlpha` throw `RangeError` for image data of the wrong length, and all image data and `before` in `damage` must hold integers from 0 to 255.
- `@octobit-dev/lib`: the types need TypeScript 5.7, and returned arrays fit `new ImageData()` and `new Blob()` in TypeScript 5.9 and newer.
- `octobit` on PyPI: canvases, masks and the images `Template` and the `write_` methods take raise `OctoError` with the code `out-of-memory` above 64 Mi pixels; a size such as 1000000x1000000 filled the memory.
- `octobit` on PyPI: a `remap` value outside 0 to 255 has the code `index-out-of-palette`.
- `octobit-cli`: `octo lint --rules off-palette` without `--palette` is an error with exit code 2; it checked nothing and passed.
- `octobit-cli`: two outputs in one folder whose names differ only by case or by how an accent is encoded are an error on every system; on macOS one file replaced the other.
- `octobit-cli`: an output that would replace another input or a palette is an error, as with `octo lint art --fix --out-dir art/sub`, which replaced files before reading them, or `octo export sheet a.png b.png --out b.png`.
- `octobit-cli`: `octo lint --fix` repeats its fixes until nothing changes, so a second run finds nothing more to fix.
- `octobit-cli`: `octo lint` checks a file once, however many paths and symbolic links lead to it.
- `octobit-cli`: `octo lint --exclude` works for every way to write a path, and warns when the path does not exist or lies outside of the checked files.

### Fixed

- All packages: version 1 `.octo` layers without pixels no longer count towards the pixel limit.
- `octobit-core`: numbers in version 1 `.octo` files, such as `V1Info::scale`, survive a round trip exactly; the last digit could change.
- All packages: PNG decoding reads lines longer than 16 Mi pixels, up to 256 MiB in the file, and ignores a `tRNS` chunk longer than the palette.
- All packages: when the pixel buffers of a PNG do not fit in memory, decoding returns an error, `out-of-memory` in npm and Python, instead of aborting.
- All packages: lint rules, fixes, scaling, dithering, `diff`, `damage` and `Template::progress` return an error instead of aborting when memory runs out.
- `@octobit-dev/lib`: PNG and `.octo` files, palette texts, document edits and long names throw `out-of-memory` when memory runs out; they crashed the module or reported a broken file.
- `octobit-core`: `.octo` functions return the new `OctoError::OutOfMemory` when memory runs out, not `Limit` or a broken chunk.
- `@octobit-dev/lib`: PNG functions take an `ArrayBuffer`, bytes from another realm such as an iframe work, and anything else throws `TypeError`.
- `@octobit-dev/lib`: names and texts keep a leading byte order mark, and `step()` throws the error of its callback even when the step cannot end.
- `octobit` on PyPI: `end_step` and leaving a `step` block wait while another thread runs `composite` or `write_octo`, instead of raising and leaving the step open.
- `octobit` on PyPI: misaligned arrays work, and lists with integers outside int64 raise `OctoError`.
- `octobit-cli`: when one output cannot be written, or two are links to one file, `octo convert` and `octo export sheet` write none; they left the earlier ones behind.
- All packages: palette files with lone `\r` line ends are read.
- `octobit-tools`: a pointer move that fails keeps the last corner of a pixel-perfect stroke and the last preview of a shape.

## [0.6.0] - 2026-12-24

### Added

- `octobit-cli`: the `octo` binary. `octo lint` checks PNG files, writes text, JSON, SARIF or GitHub workflow commands, and fixes with `--fix`.
- `octobit-cli`: `octo convert` between PNG, palette and `.octo` files, one file or many with `--to` and `--out-dir`.
- `octobit-cli`: `octo export` of upscaled PNGs, sprite sheets with JSON and animated GIFs, from PNG frames or a `.octo` file.
- `octo` binaries for Linux, macOS and Windows on every GitHub release, with SHA-256 sums.
- `octobit-tools`: drawing tools driven by pointer events: pencil and eraser with a pixel-perfect mode, line, rectangle, ellipse and flood fill.
- `octobit-tools`: shape previews write only the pixels that change between moves and end as one draw of the final shape.
- `octobit-tools`: rectangle, ellipse, lasso and magic wand selections that replace, add to, subtract from or intersect the selection; a click deselects.
- `octobit-tools`: `Modifiers::from_center` draws shapes and selection shapes from their center.
- `octobit-core`: `Selection`, a mask with an `i32` offset, with set operations, invert, translate and `to_mask` for masked writes.
- `octobit-core`: `Document::cancel_step` takes back the open step without recording it, and `step_token` names the open step.
- `octobit-core`: `Document::write_spans` writes scattered row spans as one edit that records only those pixels.
- `octobit` on PyPI: `Document` with layers, frames, pixel writes and undo, and `read_octo` and `write_octo` for `.octo` files.
- `octobit` on PyPI: every `OctoError` has a stable `code`, the same as in the npm package, and an integer outside int64 raises `OctoError` instead of `OverflowError`.
- `octobit-core`: `RgbaBuffer::into_bytes` returns the pixels without a copy.
- `@octobit-dev/lib/document`: layered documents with undo and `.octo` read and write, in a second WebAssembly module.

## [0.5.0] - 2026-12-23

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
- `octobit-core`: a document palette; changing a color recolors every indexed pixel that uses it.
- `octobit-core`: `Document::with_palette` starts a document from a palette and a transparent index.
- `octobit-core`: cels with their own position, size and opacity, linked cels, and `crop_cel`.
- `octobit-core`: `read_indexed` and `read_rgba` return a layer's pixels in canvas coordinates.
- `octobit-core`: `Document::step` runs edits as one undo step and takes them back on error; `is_step_open` tells whether a step is open.
- `octobit-core`: `octo::write` writes `.octo` version 2, canonically, with 256x256 tiles for larger images.
- `octobit-core`: `octo::read` reads `.octo` version 1 and 2; version 2 drafts open only with `ReadOptions::allow_draft`.
- `octobit-core`: `octo::Info` holds a version 2 file's name, grid, color names, metadata, editor state and unknown chunks that are safe to copy.
- `octobit-core`: `OctoFile::into_parts` turns a version 1 file's Studio state into an `Info` for saving as version 2.
- `tests/octo/`: version 2 test files with the expected composite of every frame, and invalid files in `bad/`, for other readers.

### Changed

- `line` takes and returns `i32` points in Rust, npm (`Int32Array`) and Python (`int32`).
- `octobit-core`: layers hold indexed or RGBA pixels, and new documents are indexed. `add_layer` takes a `PixelFormat`; `write_indexed` and `write_rgba` replace `write_pixels`.
- `octobit-core`: `Document` edits return every change as `Vec<Change>`, and `Layer::cel` returns a `Cel`.
- `octobit-core`: `resize_canvas` moves cels and keeps the pixels that end up outside the canvas.
- `octobit-core`: `octo::write_v1` refuses indexed layers, more than one frame, linked cels and cel opacity, which version 1 cannot store.
- `octobit-core`: `write_indexed` and `write_rgba` take an optional `Mask`; only pixels inside it are written.
- `octobit-core`: `undo` and `redo` return `Result<Vec<Change>, DocumentError>`, empty with nothing to undo, and change nothing on error.
- `octobit-core`: one call reports each change once per layer and frame, with one joined rectangle.
- `octobit-core`: edits that change nothing record no undo step, also writes of the pixels already there.
- `octobit-core`: the canvas is at most 65535 pixels on a side and 64 Mi pixels, as in `.octo`; larger sizes are `DocumentError::CanvasSize`.
- `octobit-core`: a cel image holds at most four times the canvas pixels or 16 Mi pixels, and never more than 64 Mi pixels.
- `octobit-core`: `set_frame_duration` takes 1 to 65535 ms and returns `DocumentError::InvalidDuration` otherwise.
- `octobit-core`: `write_rgba` stores pixels with alpha 0 as `[0, 0, 0, 0]`.
- `octobit-core`: the palette and cels take ids from the counter of layers and images, so new layer ids start at 2.
- `octobit-core`: `octo::read` crops cels to their pixels, stores colors with alpha 0 as zeros and gives the palette, images and cels ids of their own.
- `octobit-core`: `octo::write_v1` writes the document palette and keeps swatch ids and names where the color did not change.
- `octobit-core`: `Place` and `Flip` are `#[non_exhaustive]`.
- `octobit-core`: `octo::read` takes `ReadOptions` and returns `OctoFile`.
- `octobit-core`: `octo::write` writes version 2; the version 1 writer is `octo::write_v1`, and `OctoInfo` is `V1Info`.
- `octobit-core`: `OctoError::Limit` holds a `Limit` and replaces `TooLarge`, `TooManyPixels`, `MetadataTooLarge` and `TooLargeToWrite`.
- `octobit-core`: a document never hands out the id `u32::MAX`, so its next id fits in a `.octo` file.
- `octobit-core`: a cel's image must end within `i32` coordinates; edits past that return `DocumentError::PositionOutOfRange`.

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

[Unreleased]: https://github.com/octobit-dev/octo-lib/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/octobit-dev/octo-lib/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/octobit-dev/octo-lib/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/octobit-dev/octo-lib/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/octobit-dev/octo-lib/compare/octobit-core-v0.2.0...v0.3.0
[0.2.0]: https://github.com/octobit-dev/octo-lib/compare/octobit-core-v0.1.0...octobit-core-v0.2.0
[0.1.0]: https://github.com/octobit-dev/octo-lib/tree/octobit-core-v0.1.0
