# octobit-cli

`octo`, the command line tool of [octo-lib](https://github.com/octobit-dev/octo-lib), a deterministic pixel art engine written in Rust. It lints pixel art, converts PNG and palette files, and exports upscaled images, sprite sheets and animated GIFs.

## Install

From 0.6.0, every [GitHub release](https://github.com/octobit-dev/octo-lib/releases) has prebuilt binaries: `octo-<version>-<target>.tar.gz` for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin` and `aarch64-apple-darwin`, and `octo-<version>-x86_64-pc-windows-msvc.zip`. Each archive holds a folder of the same name with `octo`, this README and both licenses. `SHA256SUMS` lists the checksum of every archive. The Linux binaries need glibc 2.35 or newer, as on Ubuntu 22.04.

```
curl -LO https://github.com/octobit-dev/octo-lib/releases/download/v0.7.0/octo-0.7.0-x86_64-unknown-linux-gnu.tar.gz
tar -xzf octo-0.7.0-x86_64-unknown-linux-gnu.tar.gz
./octo-0.7.0-x86_64-unknown-linux-gnu/octo --version
```

With a Rust toolchain, build it from crates.io instead:

```
cargo install octobit-cli
```

This installs the `octo` binary.

## Lint

```
octo lint sprites/
octo lint --palette palette.hex hero.png enemy.png
octo lint --rules orphan-pixel,double-pixel --format json sprites/
octo lint --exclude sprites/old sprites/
```

`octo lint` checks PNG files and every `.png` file in the folders it gets. It skips hidden folders, whose names start with a dot, unless you name one, and every file or folder given with `--exclude`, however its path is written. An `--exclude` path that does not exist or lies outside of the checked files prints a warning on stderr. A file with several paths is checked once: a symbolic link to a checked file is skipped, and links to folders inside a folder are not followed. `--exclude` with a link leaves out only the link. Finding no PNG at all is an error. `.octo` files are not checked yet.

The rules are `orphan-pixel`, `double-pixel`, `off-palette`, `semi-transparent-pixel`, `unused-color` and `near-duplicate-color`. `off-palette` needs `--palette`, and naming it in `--rules` without one is an error. `unused-color` and `near-duplicate-color` check the palette of an indexed PNG, and `near-duplicate-color` also checks the `--palette` file. `--near-duplicate-distance` sets the OKLab distance for near duplicates, 0.02 by default. `orphan-pixel` and `double-pixel` need an RGBA PNG to have at most 256 colors; for a larger one the run fails with exit code 2 and says how to leave them out with `--rules`.

Text output has one line per finding, `path:line:column: rule message`, with line y + 1 and column x + 1, the order editors and problem matchers read. The message names the pixel with 0-based x and y:

```
sprites/hero.png:4:4: orphan-pixel pixel (3, 3): no neighbour has the same color
sprites/hero.png: unused-color palette color 4 (#ff004d) is not used
```

`--format json` writes every file with its findings. A pixel finding has `x` and `y`, a palette finding `index` and, for a pair, `other`. The `--palette` file gets an entry of its own for its near duplicates:

```json
{
  "files": [
    {
      "path": "palette.hex",
      "findings": [
        {
          "rule": "near-duplicate-color",
          "index": 1,
          "other": 2,
          "message": "palette colors 1 (#1d2b53) and 2 (#1e2b53) look almost the same"
        }
      ]
    },
    {
      "path": "sprites/hero.png",
      "findings": [
        {
          "rule": "orphan-pixel",
          "x": 3,
          "y": 3,
          "message": "no neighbour has the same color"
        }
      ]
    }
  ]
}
```

Files are sorted by path, findings by position and rule, and no format holds a timestamp, so the same files give the same output. Text, JSON and GitHub output show a path that is not valid UTF-8 with U+FFFD in place of its invalid bytes; SARIF keeps the exact bytes, percent-encoded.

An error that stops the whole run, such as a `--palette` file that cannot be read or no PNG files at all, still prints a document with `--format json` or `sarif`, next to the line on stderr and exit code 2. JSON is `{"error": "<path>: <reason>"}`; SARIF has no results, `executionSuccessful` false and a notification with the error. A mistake in the arguments themselves, such as an unknown option, prints only the line on stderr.

### GitHub

`--format github` prints workflow commands, which GitHub Actions shows as annotations in the run summary and in the pull request checks:

```yaml
- run: octo lint --format github sprites/
```

`--format sarif` writes SARIF 2.1.0 for GitHub code scanning. The findings show up as code scanning alerts, in the pull request check and in the Security tab. Code scanning on private repositories needs GitHub Advanced Security. The upload step runs even when `octo` exits with 1 or 2, so the job still fails on findings or broken files:

```yaml
permissions:
  contents: read
  security-events: write
steps:
  - uses: actions/checkout@v5
  - run: cargo install octobit-cli
  - run: octo lint --format sarif sprites/ > octo.sarif
  - uses: github/codeql-action/upload-sarif@v4
    if: ${{ !cancelled() }}
    with:
      sarif_file: octo.sarif
```

In SARIF a pixel at (x, y) is line y + 1, column x + 1. File URIs are relative to the folder `octo` runs in, and GitHub reads them relative to the repository root, so run `octo` there. A file that cannot be read or decoded sets `executionSuccessful` to false and gets a notification, so its alerts are not closed as fixed.

### Fixes

`--fix` fixes what it can, writes the files that changed and reports what is left. `--out-dir DIR` writes them into another folder instead of overwriting them. Indexed PNGs stay indexed and get fixes for orphan pixels, doubles, unused and near-duplicate colors. RGBA PNGs get fixes for semi-transparent pixels, off-palette colors, orphan pixels and doubles. The fixes run again until nothing changes, so one run is enough. On fine stripes that can take one pass per pixel of width, and in rare patterns almost one for every 2 pixels of the image, so later passes look only near the pixels that changed. No image is known where the fixes never end; if one turns up, `octo` stops after one pass per pixel, or when the same image comes back, writes it and prints a warning. With `--out-dir`, two files that would get the same name, or one that would replace another checked file, are an error, and nothing is written. A fixed file is written as an 8-bit indexed or RGBA PNG: 16-bit and grayscale depth and chunks such as pHYs, text and iCCP are not kept.

## Convert

```
octo convert palette.hex palette.gpl
octo convert sprite.png colors.hex
octo convert photo.png palette.gpl --colors 16
octo convert photo.png sprite.png --palette palette.hex --dither bayer
octo convert palette.gpl swatches.png
octo convert sprites/hero.png sprites/enemy.png --to hex --out-dir palettes
octo convert sprite.png sprite.octo
octo convert walk.octo frame.png --allow-draft
```

The extension picks the format: `.png`, `.hex` (Lospec), `.gpl` (GIMP), `.pal` (JASC) and `.octo`. PNG to a palette file takes the palette of an indexed PNG or the colors of an RGBA PNG; `--colors N` generates N colors instead. PNG to PNG maps the image to `--palette` or to `--colors N` generated colors, with `--dither none`, `bayer` or `floyd-steinberg`; `--dither` without one of them is an error. A palette file to PNG writes one pixel per color. `--name` sets the palette name of a `.gpl` file.

With `--to png|hex|gpl|pal|octo` and `--out-dir DIR`, every input is converted into the folder, and each output keeps the name of its input. Two inputs with the same name, or two outputs that are links to one file, are an error, and nothing is written. Names that differ only by case or by how an accent is encoded count as the same on every system, because macOS and Windows disks can take them for one file. If one of the outputs cannot be written, none is.

PNG to `.octo` writes a `.octo` version 2 file with one layer: indexed with the PNG's palette for an indexed PNG, RGBA otherwise. `.octo` to PNG writes the composite of each frame: `frame.png` for one frame, `frame-0.png`, `frame-1.png` and so on for more. `--frame N` writes only frame N, counted from 0. `.octo` to a palette file writes the palette of an indexed document, and for an RGBA document the exact colors of all frames, or of frame N with `--frame N`, at most 256. `octo` reads version 1 and 2 and writes only version 2. Version 2 files are drafts until the format is final, and `octo` opens them only with `--allow-draft`, so a `.octo` file that `octo convert` wrote needs `--allow-draft` to be read back:

```
octo convert sprite.png sprite.octo
octo convert sprite.octo sprite-copy.png --allow-draft
```

`.octo` to `.octo` writes a version 2 file with the name, metadata and history of the input. The history holds everything that was drawn while it was recorded, also what was erased since. `--no-history` leaves it out of a file that you want to share:

```
octo convert sprite.octo public.octo --allow-draft --no-history
```

## Export

```
octo export upscale sprite.png sprite-x4.png --scale 4
octo export sheet walk-*.png --out sheet.png --json sheet.json --layout rows --columns 4 --trim
octo export gif walk-*.png --out walk.gif --duration 100
octo export gif walk.octo --out walk.gif --allow-draft
```

`upscale` turns every pixel into an N x N block. `sheet` takes the layouts `horizontal`, `vertical`, `rows`, `columns` and `packed`, with `--spacing`, `--border`, `--padding`, `--trim`, `--merge-duplicates` and `--power-of-two`. `--json` writes the data Aseprite writes, and either both files are written or none; only with it do `--duration`, `--tag NAME:FROM-TO`, `--title` and `--json-style hash` or `array` apply. `gif` writes an animation that loops forever; GIF stores durations in steps of 10 ms. Frames that are indexed PNGs with one palette keep it, and a sheet adds a transparent color to the palette for its empty space if the palette has none. Other frames may have at most 256 colors and no semi-transparent pixels for `gif`.

`sheet` and `gif` also take one `.octo` file instead of PNG frames, and use its frames and their durations, rounded to 10 ms for `gif`. All frames together may have at most 64 Mi pixels for `sheet` and 256 Mi pixels for `gif`, which builds the GIF one frame at a time; a larger file is an error before any frame is drawn.

## Exit codes and errors

`octo` exits with 0 on success, 1 when lint finds something, and 2 on a usage, read, decode or write error. Each error is one line on stderr: `octo: <path>: <reason>`. A usage error can add a line with a tip, such as the name of a similar option. A line that starts with `octo: warning:` does not change the exit code. A run that checks many files reports each broken file and goes on, then exits with 2. Images above 64 Mi pixels are rejected, on input and output. When the reader of the output goes away, as with `octo lint sprites/ | head`, `octo` stops quietly.

### Writes

Files are written to a new file first, `.octo-<pid>-<n>.tmp` in the same folder, which then replaces the old one, so a failed write leaves the old file as it was. When `convert` or `export sheet` writes several files, the first is replaced only after all of them are on the disk. A file that exists but cannot be opened for writing, such as a read-only one, is an error and stays as it was. The new file keeps the permissions of the old one, but not its owner or extended attributes, and hard links to the old file keep the old content. A symbolic link is followed, and the file it points to is replaced. A signal such as SIGINT, SIGTERM or, from `ulimit -f`, SIGXFSZ ends `octo` without a message and can leave its `.tmp` files behind, one for every file it was writing; the old files stay as they were unless they were being replaced already.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
