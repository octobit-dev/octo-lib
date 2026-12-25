//! Tests that run the `octo` binary on the files in `tests/golden/cli/` at the workspace root.
//! Expected outputs are in `tests/golden/cli/expected/`; the `octobit-golden` crate explains
//! how to update them.
//!
//! WASI has no processes, so these tests run on native targets only.

#![cfg(not(target_family = "wasm"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use octobit_core::octo::{self, ReadOptions};
use octobit_core::{IndexedBuffer, Palette, PixelFormat, Rect, Rgba8, png};

/// The input files, and the folder every command runs in.
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/golden/cli");

/// Runs `octo` in the fixture folder.
fn octo(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_octo"))
        .current_dir(FIXTURES)
        .args(args)
        .output()
        .expect("cannot run octo")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

/// Asserts the exit code and an empty stderr.
fn assert_ok(output: &Output, code: i32) {
    assert_eq!(stderr(output), "", "stderr");
    assert_eq!(output.status.code(), Some(code), "exit code");
}

/// Asserts exit code 2 and exactly one stderr line.
fn assert_error(output: &Output, line: &str) {
    assert_eq!(stderr(output), format!("{line}\n"));
    assert_eq!(output.status.code(), Some(2), "exit code");
}

/// An empty folder for the outputs of one test.
fn out_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("cannot create the output folder");
    dir
}

fn arg(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// Checks a written PNG against `tests/golden/cli/expected/<name>`: indexed PNGs by indices
/// and palette, RGBA PNGs by pixels.
fn check_png(name: &str, path: &Path) {
    let bytes = read(path);
    let name = format!("cli/expected/{name}");
    match png::decode_indexed(&bytes) {
        Ok((pixels, palette)) => octobit_golden::check_indexed(&name, &pixels, &palette),
        Err(png::PngError::NotIndexed) => {
            let rgba = png::decode_rgba(&bytes).expect("a valid PNG");
            octobit_golden::check_rgba(&name, &rgba);
        }
        Err(error) => panic!("{}: {error}", path.display()),
    }
}

fn check_text(name: &str, text: &str) {
    octobit_golden::check_text(&format!("cli/expected/{name}"), text);
}

/// A GIF as a viewer shows it: every frame as palette indices of the whole canvas, the
/// palette with alpha 0 for the transparent color, the delays and the loop count.
struct ShownGif {
    frames: Vec<IndexedBuffer>,
    palette: Palette,
    delays: Vec<u16>,
    repeat: gif::Repeat,
}

fn decode_gif(path: &Path) -> ShownGif {
    let bytes = read(path);
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    let mut decoder = options.read_info(bytes.as_slice()).expect("a valid GIF");
    let (width, height) = (usize::from(decoder.width()), usize::from(decoder.height()));
    let rgb = decoder.global_palette().expect("a global palette").to_vec();
    let mut transparent = None;
    let mut screen = vec![0u8; width * height];
    let mut clear: Option<(usize, usize, usize, usize, u8)> = None;
    let (mut frames, mut delays) = (Vec::new(), Vec::new());
    while let Some(frame) = decoder.read_next_frame().expect("a valid frame") {
        if let Some((left, top, w, h, index)) = clear.take() {
            for y in top..top + h {
                screen[y * width + left..y * width + left + w].fill(index);
            }
        }
        let (left, top) = (usize::from(frame.left), usize::from(frame.top));
        let w = usize::from(frame.width);
        for (i, &index) in frame.buffer.iter().enumerate() {
            if Some(index) != frame.transparent {
                screen[(top + i / w) * width + left + i % w] = index;
            }
        }
        transparent = transparent.or(frame.transparent);
        if frame.dispose == gif::DisposalMethod::Background {
            let h = usize::from(frame.height);
            clear = Some((left, top, w, h, frame.transparent.unwrap_or(0)));
        }
        frames
            .push(IndexedBuffer::from_pixels(width as u32, height as u32, screen.clone()).unwrap());
        delays.push(frame.delay);
    }
    let (triples, _) = rgb.as_chunks::<3>();
    let colors = triples
        .iter()
        .enumerate()
        .map(|(i, &[r, g, b])| {
            let alpha = if transparent == Some(i as u8) { 0 } else { 255 };
            Rgba8::new(r, g, b, alpha)
        })
        .collect();
    ShownGif {
        frames,
        palette: Palette::new(colors).unwrap(),
        delays,
        repeat: decoder.repeat(),
    }
}

/// Checks each shown frame of a GIF against `<name>-<n>.png` and returns the delays.
fn check_gif(name: &str, path: &Path) -> Vec<u16> {
    let shown = decode_gif(path);
    assert_eq!(shown.repeat, gif::Repeat::Infinite);
    for (n, frame) in shown.frames.iter().enumerate() {
        octobit_golden::check_indexed(
            &format!("cli/expected/{name}-{n}.png"),
            frame,
            &shown.palette,
        );
    }
    shown.delays
}

/// Writes an indexed PNG for a test.
fn write_indexed(path: &Path, pixels: &IndexedBuffer, palette: &Palette) {
    fs::write(path, png::encode_indexed(pixels, palette).unwrap()).unwrap();
}

/// Asserts exit code 2 and a stderr that starts with `line`, followed by tip lines.
fn assert_usage(output: &Output, line: &str) {
    let error = stderr(output);
    let mut lines = error.lines();
    assert_eq!(lines.next(), Some(line), "{error}");
    assert!(lines.all(|l| l.starts_with("  tip: ")), "{error}");
    assert_eq!(output.status.code(), Some(2), "exit code");
}

/// SARIF and sheet JSON name the version; the expected files have `VERSION` instead.
fn without_version(sarif: &str) -> String {
    let version = format!("\"version\": \"{}\"", env!("CARGO_PKG_VERSION"));
    sarif.replace(&version, "\"version\": \"VERSION\"")
}

// octo lint

#[test]
fn lint_lists_findings_as_text_and_exits_with_1() {
    let output = octo(&["lint", "lint"]);
    assert_ok(&output, 1);
    check_text("lint.txt", &stdout(&output));
}

#[test]
fn lint_writes_json() {
    let output = octo(&["lint", "--format", "json", "--palette", "close.hex", "lint"]);
    assert_ok(&output, 1);
    check_text("lint.json", &stdout(&output));
}

#[test]
fn lint_writes_sarif() {
    let output = octo(&["lint", "--format=sarif", "--palette", "palette.hex", "lint"]);
    assert_ok(&output, 1);
    let sarif = stdout(&output);
    assert!(sarif.contains(&format!("\"version\": \"{}\"", env!("CARGO_PKG_VERSION"))));
    check_text("lint.sarif", &without_version(&sarif));
}

#[test]
fn lint_output_does_not_depend_on_argument_order() {
    let a = octo(&[
        "lint",
        "--format",
        "json",
        "lint/sprite.png",
        "lint/rgba.png",
    ]);
    let b = octo(&[
        "lint",
        "--format",
        "json",
        "lint/rgba.png",
        "lint/sprite.png",
        "lint/rgba.png",
    ]);
    assert_eq!(stdout(&a), stdout(&b));
}

#[test]
fn lint_exits_with_0_when_clean() {
    let output = octo(&["lint", "lint/more"]);
    assert_ok(&output, 0);
    assert_eq!(stdout(&output), "");

    let output = octo(&["lint", "--format", "json", "lint/more/clean.png"]);
    assert_ok(&output, 0);
    check_text("lint-clean.json", &stdout(&output));
}

#[test]
fn lint_runs_only_the_named_rules() {
    let output = octo(&[
        "lint",
        "--rules",
        "unused-color,double-pixel",
        "lint/sprite.png",
    ]);
    assert_ok(&output, 1);
    assert_eq!(
        stdout(&output),
        "lint/sprite.png:6:7: double-pixel pixel (6, 5): corner pixel makes the line 2 pixels thick\n\
         lint/sprite.png: unused-color palette color 4 (#ff004d) is not used\n"
    );
}

#[test]
fn lint_takes_a_near_duplicate_distance() {
    let rules = ["lint", "--rules", "near-duplicate-color"];
    let found = octo(
        &[
            &rules[..],
            &["--near-duplicate-distance", "0.01", "lint/sprite.png"],
        ]
        .concat(),
    );
    assert_ok(&found, 1);
    let off = octo(
        &[
            &rules[..],
            &["--near-duplicate-distance", "0", "lint/sprite.png"],
        ]
        .concat(),
    );
    assert_ok(&off, 0);
    let bad = octo(
        &[
            &rules[..],
            &["--near-duplicate-distance", "-1", "lint/sprite.png"],
        ]
        .concat(),
    );
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn lint_fix_writes_fixed_files_to_out() {
    let dir = out_dir("lint-fix-out");
    let output = octo(&[
        "lint",
        "--fix",
        "--out-dir",
        arg(&dir),
        "--palette",
        "palette.hex",
        "lint",
    ]);
    // Every finding has a fix here.
    assert_ok(&output, 0);
    assert_eq!(stdout(&output), "");
    check_png("fixed-sprite.png", &dir.join("sprite.png"));
    check_png("fixed-rgba.png", &dir.join("rgba.png"));
    // Unchanged files are not written.
    assert!(!dir.join("more").exists());
}

#[test]
fn lint_fix_overwrites_files_in_place() {
    let dir = out_dir("lint-fix-in-place");
    let sprite = dir.join("sprite.png");
    fs::copy(Path::new(FIXTURES).join("lint/sprite.png"), &sprite).unwrap();
    let output = octo(&["lint", "--fix", arg(&sprite)]);
    assert_ok(&output, 0);
    assert_eq!(stdout(&output), "");
    check_png("fixed-sprite.png", &sprite);
}

#[test]
fn lint_fix_refuses_outputs_that_collide() {
    let dir = out_dir("lint-fix-collide");
    let (input, out) = (dir.join("in"), dir.join("out"));
    fs::create_dir(&input).unwrap();
    fs::copy(
        Path::new(FIXTURES).join("lint/sprite.png"),
        input.join("sprite.png"),
    )
    .unwrap();
    let output = octo(&[
        "lint",
        "--fix",
        "--out-dir",
        arg(&out),
        "lint/sprite.png",
        arg(&input),
    ]);
    assert_error(
        &output,
        &format!(
            "octo: {}: {} and lint/sprite.png would both be written here",
            out.join("sprite.png").display(),
            input.join("sprite.png").display()
        ),
    );
    assert!(!out.exists());
}

#[test]
fn lint_reports_a_missing_file() {
    let output = octo(&["lint", "missing.png"]);
    assert_error(
        &output,
        "octo: missing.png: cannot read: no such file or directory",
    );
    assert_eq!(stdout(&output), "");
}

#[test]
fn lint_reports_a_wrong_extension() {
    let output = octo(&["lint", "palette.hex"]);
    assert_error(
        &output,
        "octo: palette.hex: unsupported file type, expected .png",
    );
}

#[test]
fn lint_reports_an_invalid_png_and_checks_the_rest() {
    let output = octo(&["lint", "invalid.png", "lint/sprite.png"]);
    let error = stderr(&output);
    assert!(
        error.starts_with("octo: invalid.png: PNG codec error: "),
        "{error}"
    );
    assert_eq!(error.lines().count(), 1);
    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).starts_with("lint/sprite.png:4:4: orphan-pixel pixel (3, 3): "));
}

#[test]
fn lint_reports_a_broken_palette_file() {
    let dir = out_dir("lint-broken-palette");
    let palette = dir.join("broken.hex");
    fs::write(&palette, "12345\n").unwrap();
    let output = octo(&["lint", "--palette", arg(&palette), "lint"]);
    assert_error(
        &output,
        &format!(
            "octo: {}: HEX line 1 is not valid, expected a color `RRGGBB` or `RRGGBBAA`",
            palette.display()
        ),
    );
}

#[test]
fn usage_errors_print_one_line_and_tips_and_exit_with_2() {
    for args in [
        &["lint"][..],
        &["lint", "--format", "xml", "lint"],
        &["lint", "--out-dir", "x", "lint"],
        &["lint", "--rules", "no-such-rule", "lint"],
        &["frobnicate"],
        &[],
    ] {
        let output = octo(args);
        let error = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let mut lines = error.lines();
        let first = lines.next().unwrap_or_default();
        assert!(first.starts_with("octo: "), "{args:?}: {error}");
        assert!(first.ends_with(" (see --help)"), "{args:?}: {error}");
        assert!(lines.all(|l| l.starts_with("  tip: ")), "{args:?}: {error}");
    }
}

#[test]
fn usage_errors_keep_clap_suggestions() {
    assert_usage(
        &octo(&["lnt", "lint"]),
        "octo: unrecognized subcommand 'lnt' (see --help)",
    );
    assert!(stderr(&octo(&["lnt"])).contains("\n  tip: a similar subcommand exists: 'lint'\n"));
    let output = octo(&["lint", "--frmat", "json", "lint"]);
    assert_usage(
        &output,
        "octo: unexpected argument '--frmat' found (see --help)",
    );
    assert!(stderr(&output).contains("\n  tip: a similar argument exists: '--format'\n"));
}

#[test]
fn help_and_version_exit_with_0() {
    let version = octo(&["--version"]);
    assert_ok(&version, 0);
    assert_eq!(
        stdout(&version),
        format!("octo {}\n", env!("CARGO_PKG_VERSION"))
    );

    for args in [
        &["--help"][..],
        &["lint", "--help"],
        &["export", "sheet", "--help"],
    ] {
        let help = octo(args);
        assert_ok(&help, 0);
        assert!(stdout(&help).contains("Usage: octo"), "{args:?}");
    }
}

// octo convert

#[test]
fn convert_writes_palette_files() {
    let dir = out_dir("convert-palettes");
    let gpl = dir.join("palette.gpl");
    assert_ok(&octo(&["convert", "palette.hex", arg(&gpl)]), 0);
    check_text("palette.gpl", &String::from_utf8(read(&gpl)).unwrap());

    let pal = dir.join("opaque.pal");
    assert_ok(&octo(&["convert", "opaque.gpl", arg(&pal)]), 0);
    // JASC files end lines in `\r\n`; the expected file is compared with `\n`, as git may
    // check it out either way.
    let text = String::from_utf8(read(&pal)).unwrap();
    assert_eq!(text.matches("\r\n").count(), text.lines().count());
    check_text("opaque.pal", &text.replace("\r\n", "\n"));

    let hex = dir.join("opaque.hex");
    assert_ok(&octo(&["convert", arg(&pal), arg(&hex)]), 0);
    check_text("opaque.hex", &String::from_utf8(read(&hex)).unwrap());
}

#[test]
fn convert_names_gpl_palettes() {
    let dir = out_dir("convert-name");
    let gpl = dir.join("x.gpl");
    assert_ok(
        &octo(&["convert", "opaque.gpl", arg(&gpl), "--name", "Four colors"]),
        0,
    );
    assert!(
        String::from_utf8(read(&gpl))
            .unwrap()
            .contains("\nName: Four colors\n")
    );
}

#[test]
fn convert_writes_a_palette_as_a_png_row() {
    let dir = out_dir("convert-swatches");
    let png = dir.join("palette.png");
    assert_ok(&octo(&["convert", "palette.hex", arg(&png)]), 0);
    check_png("palette.png", &png);
}

#[test]
fn convert_extracts_palettes_from_pngs() {
    let dir = out_dir("convert-extract");
    let rgba = dir.join("rgba.hex");
    assert_ok(&octo(&["convert", "lint/rgba.png", arg(&rgba)]), 0);
    check_text("rgba.hex", &String::from_utf8(read(&rgba)).unwrap());

    let indexed = dir.join("sprite.hex");
    assert_ok(&octo(&["convert", "lint/sprite.png", arg(&indexed)]), 0);
    check_text("sprite.hex", &String::from_utf8(read(&indexed)).unwrap());

    let generated = dir.join("gradient-4.gpl");
    assert_ok(
        &octo(&["convert", "gradient.png", arg(&generated), "--colors", "4"]),
        0,
    );
    check_text(
        "gradient-4.gpl",
        &String::from_utf8(read(&generated)).unwrap(),
    );
}

#[test]
fn convert_maps_pngs_to_a_palette() {
    let dir = out_dir("convert-map");
    for dither in ["none", "bayer", "floyd-steinberg"] {
        let out = dir.join(format!("gradient-{dither}.png"));
        let args = [
            "convert",
            "gradient.png",
            arg(&out),
            "--palette",
            "opaque.gpl",
            "--dither",
            dither,
        ];
        assert_ok(&octo(&args), 0);
        check_png(&format!("gradient-{dither}.png"), &out);
    }
    let out = dir.join("gradient-3.png");
    assert_ok(
        &octo(&["convert", "gradient.png", arg(&out), "--colors", "3"]),
        0,
    );
    check_png("gradient-3.png", &out);
}

#[test]
fn convert_reports_errors() {
    let dir = out_dir("convert-errors");
    let pal = dir.join("palette.pal");
    assert_error(
        &octo(&["convert", "palette.hex", arg(&pal)]),
        &format!(
            "octo: {}: palette color 0 is not opaque, which the format cannot store",
            pal.display()
        ),
    );
    assert!(!pal.exists());

    let out = arg(&dir.join("x.png")).to_string();
    assert_error(
        &octo(&["convert", "gradient.png", &out]),
        "octo: PNG to PNG needs --palette FILE or --colors N",
    );
    assert_error(
        &octo(&["convert", "gradient.png", "x.bmp"]),
        "octo: x.bmp: unsupported file type, expected .png, .hex, .gpl, .pal or .octo",
    );
    assert_error(
        &octo(&["convert", "palette.hex", "x.octo"]),
        "octo: palette.hex: a palette file converts only to .png, .hex, .gpl or .pal",
    );
    assert_error(
        &octo(&["convert", "palette.hex", "x.hex", "--name", "x"]),
        "octo: --name applies only to .gpl output",
    );
    assert_error(
        &octo(&["convert", "a.png", "b.png", "c.png"]),
        "octo: give an input and an output file, or inputs with --to and --out-dir (see --help)",
    );
    assert_usage(
        &octo(&["convert", "a.png", "--to", "hex"]),
        "octo: the following required arguments were not provided: --out-dir <DIR> (see --help)",
    );
    assert_error(
        &octo(&["convert", "missing.hex", &out]),
        "octo: missing.hex: cannot read: no such file or directory",
    );
    assert_error(
        &octo(&["convert", "palette.hex", &out, "--colors", "4"]),
        "octo: --palette, --colors and --dither apply only to PNG input",
    );
    let out = arg(&dir.join("x.hex")).to_string();
    assert_error(
        &octo(&["convert", "gradient.png", &out]),
        "octo: gradient.png: the image has more than 256 colors, use --colors N to generate a palette",
    );
    let colors = octo(&["convert", "gradient.png", &out, "--colors", "0"]);
    assert_eq!(colors.status.code(), Some(2));
    for out in [arg(&dir.join("x.png")), &out] {
        assert_error(
            &octo(&["convert", "gradient.png", out, "--dither", "bayer"]),
            "octo: --dither needs --palette FILE or --colors N",
        );
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn convert_keeps_file_names_that_are_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = out_dir("convert-not-utf8");
    let names = [
        OsStr::from_bytes(b"n\xff.png"),
        OsStr::from_bytes(b"n\xfe.png"),
    ];
    for name in names {
        // Some file systems, such as APFS, refuse names that are not UTF-8.
        if fs::copy(Path::new(FIXTURES).join("lint/rgba.png"), dir.join(name)).is_err() {
            return;
        }
    }
    let out = dir.join("out");
    let output = Command::new(env!("CARGO_BIN_EXE_octo"))
        .arg("convert")
        .args(names.map(|name| dir.join(name)))
        .args(["--to", "hex", "--out-dir"])
        .arg(&out)
        .output()
        .unwrap();
    assert_ok(&output, 0);
    let mut written: Vec<Vec<u8>> = fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().as_bytes().to_vec())
        .collect();
    written.sort();
    assert_eq!(written, [b"n\xfe.hex".to_vec(), b"n\xff.hex".to_vec()]);
}

#[test]
fn convert_writes_names_near_the_length_limit() {
    let dir = out_dir("convert-long-name");
    // 250 bytes, below the usual limit of 255.
    let out = dir.join(format!("{}.hex", "a".repeat(246)));
    assert_ok(&octo(&["convert", "palette.hex", arg(&out)]), 0);
    assert_eq!(read(&out), read(&Path::new(FIXTURES).join("palette.hex")));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn convert_refuses_to_replace_a_read_only_file() {
    use std::os::unix::fs::PermissionsExt;

    let dir = out_dir("convert-read-only");
    let out = dir.join("palette.gpl");
    fs::write(&out, b"old").unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o444)).unwrap();
    // Root writes to read-only files too, so there is nothing to test.
    if fs::OpenOptions::new().write(true).open(&out).is_ok() {
        return;
    }
    assert_error(
        &octo(&["convert", "palette.hex", arg(&out)]),
        &format!("octo: {}: cannot write: permission denied", out.display()),
    );
    assert_eq!(read(&out), b"old");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

// octo export

#[test]
fn export_upscales_indexed_and_rgba_pngs() {
    let dir = out_dir("export-upscale");
    let indexed = dir.join("sprite-x3.png");
    assert_ok(
        &octo(&[
            "export",
            "upscale",
            "lint/sprite.png",
            arg(&indexed),
            "--scale",
            "3",
        ]),
        0,
    );
    check_png("sprite-x3.png", &indexed);

    let rgba = dir.join("rgba-x2.png");
    assert_ok(
        &octo(&[
            "export",
            "upscale",
            "lint/rgba.png",
            arg(&rgba),
            "--scale",
            "2",
        ]),
        0,
    );
    check_png("rgba-x2.png", &rgba);
}

#[test]
fn export_upscale_respects_the_size_limit() {
    let dir = out_dir("export-upscale-limit");
    let out = arg(&dir.join("big.png")).to_string();
    assert_error(
        &octo(&[
            "export",
            "upscale",
            "lint/sprite.png",
            &out,
            "--scale",
            "1025",
        ]),
        "octo: lint/sprite.png: a 8200x8200 result has more than 67108864 pixels",
    );
    let zero = octo(&["export", "upscale", "lint/sprite.png", &out, "--scale", "0"]);
    assert_eq!(zero.status.code(), Some(2));
    assert!(!dir.join("big.png").exists());
}

#[test]
fn export_writes_rgba_sheets_with_json() {
    let dir = out_dir("export-sheet-rgba");
    let (png, json) = (dir.join("walk.png"), dir.join("walk.json"));
    let args = [
        "export",
        "sheet",
        "walk-0.png",
        "walk-1.png",
        "walk-2.png",
        "--out",
        arg(&png),
        "--json",
        arg(&json),
        "--layout",
        "rows",
        "--columns",
        "2",
        "--spacing",
        "1",
        "--trim",
        "--duration",
        "120",
        "--tag",
        "walk:0-2",
        "--title",
        "walk",
    ];
    assert_ok(&octo(&args), 0);
    check_png("walk-sheet.png", &png);
    check_text(
        "walk-sheet.json",
        &without_version(&String::from_utf8(read(&json)).unwrap()),
    );
}

#[test]
fn export_writes_indexed_sheets() {
    let dir = out_dir("export-sheet-indexed");
    let (png, json) = (dir.join("blink.png"), dir.join("blink.json"));
    let args = [
        "export",
        "sheet",
        "blink-0.png",
        "blink-1.png",
        "blink-0.png",
        "--out",
        arg(&png),
        "--json",
        arg(&json),
        "--layout",
        "packed",
        "--merge-duplicates",
        "--border",
        "1",
        "--json-style",
        "array",
    ];
    assert_ok(&octo(&args), 0);
    check_png("blink-sheet.png", &png);
    check_text(
        "blink-sheet.json",
        &without_version(&String::from_utf8(read(&json)).unwrap()),
    );
}

#[test]
fn export_sheet_checks_layout_options() {
    let dir = out_dir("export-sheet-errors");
    let png = arg(&dir.join("s.png")).to_string();
    assert_error(
        &octo(&[
            "export",
            "sheet",
            "walk-0.png",
            "--out",
            &png,
            "--layout",
            "rows",
        ]),
        "octo: --layout rows needs --columns N",
    );
    assert_error(
        &octo(&[
            "export",
            "sheet",
            "walk-0.png",
            "--out",
            &png,
            "--rows",
            "2",
        ]),
        "octo: --rows applies only to --layout columns",
    );
    assert_error(
        &octo(&[
            "export",
            "sheet",
            "walk-0.png",
            "--out",
            &png,
            "--json",
            "x.json",
            "--tag",
            "x:0-1",
        ]),
        "octo: tag x:0-1 needs frames 0 to 1, but there is 1 frame",
    );
    assert_error(
        &octo(&[
            "export",
            "sheet",
            "walk-0.png",
            "walk-1.png",
            "--out",
            &png,
            "--json",
            "x.json",
            "--tag",
            "x:1-0",
        ]),
        "octo: tag x:1-0 ends before it starts",
    );
    for option in [
        &["--title", "x"][..],
        &["--tag", "x:0-0"],
        &["--duration", "50"],
        &["--json-style", "array"],
    ] {
        let args = [
            &["export", "sheet", "walk-0.png", "--out", &png][..],
            option,
        ]
        .concat();
        assert_usage(
            &octo(&args),
            "octo: the following required arguments were not provided: --json <FILE> (see --help)",
        );
    }
    assert!(!dir.join("s.png").exists());
    assert_error(
        &octo(&[
            "export",
            "sheet",
            "walk-0.png",
            "--out",
            &png,
            "--json",
            "x.txt",
        ]),
        "octo: x.txt: unsupported file type, expected .json",
    );
}

#[test]
fn export_writes_gifs() {
    let dir = out_dir("export-gif");
    let rgba = dir.join("walk.gif");
    let args = [
        "export",
        "gif",
        "walk-0.png",
        "walk-1.png",
        "walk-2.png",
        "--out",
        arg(&rgba),
        "--duration",
        "120",
    ];
    assert_ok(&octo(&args), 0);
    assert_eq!(check_gif("walk-gif", &rgba), [12, 12, 12]);

    let indexed = dir.join("blink.gif");
    assert_ok(
        &octo(&[
            "export",
            "gif",
            "blink-0.png",
            "blink-1.png",
            "-o",
            arg(&indexed),
        ]),
        0,
    );
    assert_eq!(check_gif("blink-gif", &indexed), [10, 10]);
}

#[test]
fn export_gif_reports_errors() {
    let dir = out_dir("export-gif-errors");
    let gif = arg(&dir.join("x.gif")).to_string();
    assert_error(
        &octo(&["export", "gif", "walk-0.png", "blink-0.png", "--out", &gif]),
        "octo: blink-0.png: invalid GIF frame: buffers have different sizes",
    );
    assert_error(
        &octo(&["export", "gif", "lint/rgba.png", "--out", &gif]),
        "octo: lint/rgba.png: pixel (2, 2) is semi-transparent, which GIF cannot store",
    );
    assert_error(
        &octo(&["export", "gif", "gradient.png", "--out", &gif]),
        "octo: gradient.png: the image has more than 256 colors in all frames together, which GIF cannot store",
    );
    assert_error(
        &octo(&["export", "gif", "walk-0.png", "--out", "x.png"]),
        "octo: x.png: unsupported file type, expected .gif",
    );
    let duration = octo(&[
        "export",
        "gif",
        "walk-0.png",
        "--out",
        &gif,
        "--duration",
        "15",
    ]);
    assert_eq!(duration.status.code(), Some(2));
    assert!(!dir.join("x.gif").exists());
}

#[test]
fn lint_writes_github_workflow_commands() {
    let output = octo(&[
        "lint",
        "--format",
        "github",
        "--palette",
        "close.hex",
        "lint",
    ]);
    assert_ok(&output, 1);
    check_text("lint.github", &stdout(&output));
}

#[test]
fn lint_sarif_reports_files_that_failed() {
    let output = octo(&[
        "lint",
        "--format",
        "sarif",
        "invalid.png",
        "lint/sprite.png",
    ]);
    assert_eq!(output.status.code(), Some(2));
    let sarif: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    let invocation = &sarif["runs"][0]["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], false);
    let notification = &invocation["toolExecutionNotifications"][0];
    let uri = &notification["locations"][0]["physicalLocation"]["artifactLocation"]["uri"];
    assert_eq!(uri, "invalid.png");
    assert!(
        sarif["runs"][0]["results"]
            .as_array()
            .is_some_and(|r| !r.is_empty())
    );
}

#[test]
fn lint_sarif_and_json_report_errors_that_stop_the_run() {
    let sarif = octo(&[
        "lint",
        "--format",
        "sarif",
        "--palette",
        "missing.hex",
        "lint",
    ]);
    assert_error(
        &sarif,
        "octo: missing.hex: cannot read: no such file or directory",
    );
    let value: serde_json::Value = serde_json::from_str(&stdout(&sarif)).unwrap();
    let run = &value["runs"][0];
    assert_eq!(run["results"], serde_json::json!([]));
    assert_eq!(run["tool"]["driver"]["rules"].as_array().unwrap().len(), 6);
    let invocation = &run["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], false);
    let notification = &invocation["toolExecutionNotifications"][0];
    assert_eq!(
        notification["message"]["text"],
        "Cannot read: no such file or directory."
    );
    let uri = &notification["locations"][0]["physicalLocation"]["artifactLocation"]["uri"];
    assert_eq!(uri, "missing.hex");

    let sarif = octo(&["lint", "--format", "sarif", "--exclude", "lint", "lint"]);
    assert_error(&sarif, "octo: no PNG files found");
    let value: serde_json::Value = serde_json::from_str(&stdout(&sarif)).unwrap();
    let notification = &value["runs"][0]["invocations"][0]["toolExecutionNotifications"][0];
    assert_eq!(notification["message"]["text"], "No PNG files found.");
    assert!(notification["locations"].is_null());

    let json = octo(&["lint", "--format", "json", "--exclude", "lint", "lint"]);
    assert_error(&json, "octo: no PNG files found");
    let value: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(value, serde_json::json!({"error": "no PNG files found"}));

    // Text and GitHub output print nothing.
    for format in ["text", "github"] {
        let output = octo(&["lint", "--format", format, "--exclude", "lint", "lint"]);
        assert_error(&output, "octo: no PNG files found");
        assert_eq!(stdout(&output), "");
    }
}

/// A folder with PNGs in a hidden folder, in a subfolder and at the top.
fn tree(test: &str) -> PathBuf {
    let dir = out_dir(test);
    for folder in [".git", "sub", "old"] {
        fs::create_dir(dir.join(folder)).unwrap();
    }
    let sprite = Path::new(FIXTURES).join("lint/sprite.png");
    for file in [".git/a.png", "sub/b.png", "old/c.png", "d.png"] {
        fs::copy(&sprite, dir.join(file)).unwrap();
    }
    dir
}

/// The files a lint run reported, from its JSON.
fn linted(output: &Output) -> Vec<String> {
    let json: serde_json::Value = serde_json::from_str(&stdout(output)).unwrap();
    json["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn lint_skips_hidden_folders_and_excluded_paths() {
    let dir = tree("lint-walk");
    let root = arg(&dir);
    let output = octo(&["lint", "--format", "json", root]);
    assert_ok(&output, 1);
    assert_eq!(
        linted(&output),
        [
            format!("{root}/d.png"),
            format!("{root}/old/c.png"),
            format!("{root}/sub/b.png")
        ]
    );

    let old = dir.join("old");
    let d = dir.join("d.png");
    let output = octo(&[
        "lint",
        "--format",
        "json",
        "--exclude",
        arg(&old),
        "--exclude",
        arg(&d),
        root,
    ]);
    assert_ok(&output, 1);
    assert_eq!(linted(&output), [format!("{root}/sub/b.png")]);

    // A hidden folder given by name is checked.
    let hidden = dir.join(".git");
    let output = octo(&["lint", "--format", "json", arg(&hidden)]);
    assert_ok(&output, 1);
    assert_eq!(linted(&output), [format!("{root}/.git/a.png")]);
}

#[test]
fn lint_needs_a_png_to_check() {
    let dir = out_dir("lint-nothing");
    fs::create_dir(dir.join("x.png")).unwrap();
    fs::create_dir(dir.join("empty")).unwrap();
    assert_error(
        &octo(&["lint", arg(&dir.join("empty"))]),
        "octo: no PNG files found",
    );
    assert_error(
        &octo(&["lint", arg(&dir.join("x.png")), "lint"]),
        &format!(
            "octo: {}: is a folder with no PNG files in it",
            dir.join("x.png").display()
        ),
    );
    assert_error(
        &octo(&["lint", "--exclude", "lint", "lint"]),
        "octo: no PNG files found",
    );
}

#[cfg(unix)]
#[test]
fn lint_reports_an_unreadable_folder_and_checks_the_rest() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tree("lint-unreadable");
    let locked = dir.join("old");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads any folder, so there is nothing to test.
    if fs::read_dir(&locked).is_ok() {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let output = octo(&["lint", "--format", "json", arg(&dir)]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_error(
        &output,
        &format!("octo: {}: cannot read: permission denied", locked.display()),
    );
    assert_eq!(linted(&output).len(), 2);
}

#[cfg(unix)]
#[test]
fn lint_fix_keeps_the_file_when_writing_fails() {
    use std::os::unix::fs::PermissionsExt;

    let dir = out_dir("lint-fix-fails");
    let sprite = dir.join("sprite.png");
    fs::copy(Path::new(FIXTURES).join("lint/sprite.png"), &sprite).unwrap();
    let before = read(&sprite);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(dir.join("probe"), b"").is_ok() {
        // Root writes anywhere, so there is nothing to test.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let output = octo(&["lint", "--fix", arg(&sprite)]);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_error(
        &output,
        &format!(
            "octo: {}: cannot write: permission denied",
            sprite.display()
        ),
    );
    assert_eq!(read(&sprite), before);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn lint_explains_images_with_too_many_colors() {
    assert_error(
        &octo(&["lint", "gradient.png"]),
        "octo: gradient.png: the image has more than 256 colors, and orphan-pixel and \
         double-pixel need at most 256; skip them with --rules, for example --rules \
         semi-transparent-pixel,unused-color,near-duplicate-color",
    );
    let output = octo(&["lint", "--rules", "semi-transparent-pixel", "gradient.png"]);
    assert_ok(&output, 0);
}

#[test]
fn lint_does_not_check_octo_files_yet() {
    assert_error(
        &octo(&["lint", "animation.octo"]),
        "octo: animation.octo: octo lint does not check .octo files yet",
    );
}

#[test]
fn lint_ends_quietly_when_the_reader_goes_away() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_octo"))
        .current_dir(FIXTURES)
        .args(["lint", "lint"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert_ok(&output, 1);
}

#[test]
fn export_upscales_rgba_pngs_with_many_colors() {
    let dir = out_dir("export-upscale-rgba");
    let out = dir.join("gradient-x2.png");
    assert_ok(
        &octo(&[
            "export",
            "upscale",
            "gradient.png",
            arg(&out),
            "--scale",
            "2",
        ]),
        0,
    );
    check_png("gradient-x2.png", &out);
}

/// Two 2x2 frames in an opaque palette of two colors.
fn opaque_frames(dir: &Path) -> [PathBuf; 2] {
    let palette = Palette::new(vec![Rgba8::opaque(255, 0, 77), Rgba8::opaque(0, 0, 0)]).unwrap();
    let mut second = IndexedBuffer::new(2, 2, 0).unwrap();
    second.set(1, 1, 1).unwrap();
    let paths = [dir.join("a.png"), dir.join("b.png")];
    write_indexed(&paths[0], &IndexedBuffer::new(2, 2, 1).unwrap(), &palette);
    write_indexed(&paths[1], &second, &palette);
    paths
}

#[test]
fn export_sheet_gaps_are_transparent_with_an_opaque_palette() {
    let dir = out_dir("export-sheet-gaps");
    let [a, b] = opaque_frames(&dir);
    let png = dir.join("sheet.png");
    let args = [
        "export",
        "sheet",
        arg(&a),
        arg(&b),
        "--out",
        arg(&png),
        "--spacing",
        "1",
    ];
    assert_ok(&octo(&args), 0);
    check_png("opaque-sheet.png", &png);
    let (pixels, palette) = png::decode_indexed(&read(&png)).unwrap();
    // The gap between the frames is column 2.
    let gap = pixels.get(2, 0).unwrap();
    assert_eq!(palette.get(gap), Some(Rgba8::TRANSPARENT));
    assert_eq!(palette.colors().len(), 3);
}

#[test]
fn export_gif_names_the_frame_with_a_semi_transparent_palette() {
    let dir = out_dir("export-gif-palette");
    let palette = Palette::new(vec![Rgba8::opaque(1, 2, 3), Rgba8::new(0, 0, 0, 128)]).unwrap();
    let frame = dir.join("f.png");
    write_indexed(&frame, &IndexedBuffer::new(2, 2, 0).unwrap(), &palette);
    let gif = dir.join("x.gif");
    assert_error(
        &octo(&["export", "gif", arg(&frame), arg(&frame), "-o", arg(&gif)]),
        &format!(
            "octo: {}: palette color 1 is semi-transparent, which GIF cannot store",
            frame.display()
        ),
    );
}

// octo convert, many files

#[test]
fn convert_converts_many_files_into_a_folder() {
    let dir = out_dir("convert-batch");
    let output = octo(&[
        "convert",
        "lint/sprite.png",
        "lint/rgba.png",
        "--to",
        "hex",
        "--out-dir",
        arg(&dir),
    ]);
    assert_ok(&output, 0);
    check_text(
        "sprite.hex",
        &String::from_utf8(read(&dir.join("sprite.hex"))).unwrap(),
    );
    check_text(
        "rgba.hex",
        &String::from_utf8(read(&dir.join("rgba.hex"))).unwrap(),
    );
}

#[test]
fn convert_refuses_outputs_that_collide_before_writing() {
    let dir = out_dir("convert-batch-collide");
    let other = dir.join("other");
    fs::create_dir(&other).unwrap();
    fs::copy(
        Path::new(FIXTURES).join("lint/rgba.png"),
        other.join("sprite.png"),
    )
    .unwrap();
    let out = dir.join("out");
    fs::create_dir(&out).unwrap();
    let output = octo(&[
        "convert",
        "palette.hex",
        "lint/sprite.png",
        arg(&other.join("sprite.png")),
        "--to",
        "gpl",
        "--out-dir",
        arg(&out),
    ]);
    assert_error(
        &output,
        &format!(
            "octo: {}: {} and lint/sprite.png would both be written here",
            out.join("sprite.gpl").display(),
            other.join("sprite.png").display()
        ),
    );
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
}

// .octo files

#[test]
fn convert_reads_octo_drafts_only_on_request() {
    let dir = out_dir("convert-octo-draft");
    let out = dir.join("a.png");
    assert_error(
        &octo(&["convert", "animation.octo", arg(&out)]),
        "octo: animation.octo: the file is a draft of .octo version 2, which opens only with \
         --allow-draft",
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
}

#[test]
fn convert_writes_each_frame_of_an_octo_file() {
    let dir = out_dir("convert-octo-frames");
    let out = dir.join("animation.png");
    assert_ok(
        &octo(&["convert", "animation.octo", arg(&out), "--allow-draft"]),
        0,
    );
    assert!(!out.exists());
    for n in 0..3 {
        let frame = dir.join(format!("animation-{n}.png"));
        check_png(&format!("animation-{n}.png"), &frame);
        // The corpus has the expected composites.
        let expected = Path::new(FIXTURES).join(format!("../../octo/animation-{n}.png"));
        assert_eq!(
            png::decode_rgba(&read(&frame)).unwrap(),
            png::decode_rgba(&read(&expected)).unwrap()
        );
    }

    let one = dir.join("one.png");
    let args = [
        "convert",
        "animation.octo",
        arg(&one),
        "--allow-draft",
        "--frame",
        "1",
    ];
    assert_ok(&octo(&args), 0);
    check_png("animation-1.png", &one);

    let args = [
        "convert",
        "animation.octo",
        arg(&one),
        "--allow-draft",
        "--frame",
        "3",
    ];
    assert_error(
        &octo(&args),
        "octo: animation.octo: has no frame 3, its frames are 0 to 2",
    );
    let args = [
        "convert",
        "gradient.png",
        arg(&one),
        "--colors",
        "3",
        "--frame",
        "0",
    ];
    assert_error(
        &octo(&args),
        "octo: --frame applies only to .octo input and PNG or palette output",
    );
}

/// Reads a `.octo` file that `octo` wrote and returns its only layer's id with the document.
fn read_octo(path: &Path) -> (octobit_core::Document, octobit_core::LayerId) {
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    let bytes = read(path);
    assert_eq!(bytes.first(), Some(&0x89), "version 2");
    let doc = octo::read(&bytes, &options).unwrap().into_document();
    assert_eq!(doc.roots().len(), 1);
    let layer = doc.roots()[0];
    (doc, layer)
}

#[test]
fn convert_writes_pngs_as_octo_version_2() {
    let dir = out_dir("convert-to-octo");
    let indexed = dir.join("sprite.octo");
    assert_ok(&octo(&["convert", "lint/sprite.png", arg(&indexed)]), 0);
    let (doc, layer) = read_octo(&indexed);
    let whole = Rect {
        x: 0,
        y: 0,
        width: doc.width(),
        height: doc.height(),
    };
    let (pixels, palette) =
        png::decode_indexed(&read(&Path::new(FIXTURES).join("lint/sprite.png"))).unwrap();
    assert_eq!(
        doc.layer(layer).unwrap().format(),
        Some(PixelFormat::Indexed)
    );
    assert_eq!(doc.layer(layer).unwrap().name(), "sprite");
    assert_eq!(doc.palette(), &palette);
    assert_eq!(doc.transparent_index(), Some(0));
    assert_eq!(doc.read_indexed(layer, 0, whole).unwrap(), pixels);
    octobit_golden::check_indexed(
        "cli/expected/sprite-octo.png",
        &doc.read_indexed(layer, 0, whole).unwrap(),
        doc.palette(),
    );

    let rgba = dir.join("rgba.octo");
    assert_ok(&octo(&["convert", "lint/rgba.png", arg(&rgba)]), 0);
    let (doc, layer) = read_octo(&rgba);
    let whole = Rect {
        x: 0,
        y: 0,
        width: doc.width(),
        height: doc.height(),
    };
    assert_eq!(doc.layer(layer).unwrap().format(), Some(PixelFormat::Rgba));
    octobit_golden::check_rgba(
        "cli/expected/rgba-octo.png",
        &doc.read_rgba(layer, 0, whole).unwrap(),
    );

    // Back to PNG, one frame: the same pixels.
    let back = dir.join("back.png");
    assert_ok(
        &octo(&["convert", arg(&rgba), arg(&back), "--allow-draft"]),
        0,
    );
    check_png("rgba-octo.png", &back);
}

#[test]
fn convert_leaves_the_history_out_on_request() {
    let dir = out_dir("convert_leaves_the_history_out_on_request");
    let source = "../../octo/history.octo";
    let (kept, bare) = (dir.join("kept.octo"), dir.join("bare.octo"));
    let options = |path| ["convert", source, path, "--allow-draft", "--no-history"];
    assert_ok(&octo(&options(arg(&kept))[..4]), 0);
    assert_ok(&octo(&options(arg(&bare))), 0);
    let open = |path: &Path| {
        let mut options = ReadOptions::default();
        options.allow_draft = true;
        octo::read(&read(path), &options).unwrap().into_parts()
    };
    let (doc, mut info) = open(&kept);
    assert!(info.history.as_ref().unwrap().verify(&doc, &info).is_ok());
    assert_eq!(read(&kept), read(&Path::new(FIXTURES).join(source)));
    info.history = None;
    assert_eq!(open(&bare), (doc, info));
    assert_error(
        &octo(&options(arg(&dir.join("frame.png")))),
        "octo: --no-history applies only to .octo input and .octo output",
    );
}

#[test]
fn convert_reads_octo_version_1_without_allow_draft() {
    let dir = out_dir("convert-octo-v1");
    let mut doc = octobit_core::Document::new(2, 1).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    let layer = doc
        .add_layer("ink", octobit_core::Place::Top, PixelFormat::Rgba)
        .unwrap();
    let whole = Rect {
        x: 0,
        y: 0,
        width: 2,
        height: 1,
    };
    doc.write_rgba(layer, 0, whole, &[255, 0, 77, 255, 0, 0, 0, 0], None)
        .unwrap();
    let v1 = dir.join("legacy.octo");
    fs::write(&v1, octo::write_v1(&doc, &octo::V1Info::default()).unwrap()).unwrap();

    let png = dir.join("legacy.png");
    assert_ok(&octo(&["convert", arg(&v1), arg(&png)]), 0);
    check_png("legacy.png", &png);

    // Saving it again gives version 2.
    let v2 = dir.join("v2.octo");
    assert_ok(&octo(&["convert", arg(&v1), arg(&v2)]), 0);
    let (saved, _) = read_octo(&v2);
    assert_eq!(
        saved.composite(0, whole).unwrap(),
        doc.composite(0, whole).unwrap()
    );

    // An RGBA document gives the colors of its pixels.
    let hex = dir.join("legacy.hex");
    assert_ok(&octo(&["convert", arg(&v1), arg(&hex)]), 0);
    assert_eq!(String::from_utf8(read(&hex)).unwrap(), "ff004d\n00000000\n");
}

#[test]
fn export_sheet_takes_the_frames_and_durations_of_an_octo_file() {
    let dir = out_dir("export-sheet-octo");
    let (png, json) = (dir.join("animation.png"), dir.join("animation.json"));
    let args = [
        "export",
        "sheet",
        "animation.octo",
        "--allow-draft",
        "--out",
        arg(&png),
        "--json",
        arg(&json),
        "--tag",
        "all:0-2",
    ];
    assert_ok(&octo(&args), 0);
    check_png("animation-sheet.png", &png);
    let text = String::from_utf8(read(&json)).unwrap();
    for ms in [100, 200, 300] {
        assert!(text.contains(&format!("\"duration\": {ms}")), "{text}");
    }
    check_text("animation-sheet.json", &without_version(&text));
}

/// Writes `walk.octo`, version 2, with the walk frames in one RGBA layer, shown for 100,
/// 120 and 255 ms.
fn walk_octo(dir: &Path) -> PathBuf {
    let mut doc = octobit_core::Document::new(6, 6).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    let layer = doc
        .add_layer("walk", octobit_core::Place::Top, PixelFormat::Rgba)
        .unwrap();
    let whole = Rect {
        x: 0,
        y: 0,
        width: 6,
        height: 6,
    };
    for (frame, ms) in [100, 120, 255].into_iter().enumerate() {
        if frame > 0 {
            doc.add_frame(frame).unwrap();
        }
        doc.set_frame_duration(frame, ms).unwrap();
        let png = read(&Path::new(FIXTURES).join(format!("walk-{frame}.png")));
        let rgba = png::decode_rgba(&png).unwrap();
        doc.write_rgba(layer, frame, whole, rgba.as_bytes(), None)
            .unwrap();
    }
    let path = dir.join("walk.octo");
    fs::write(&path, octo::write(&doc, &octo::Info::default()).unwrap()).unwrap();
    path
}

#[test]
fn export_gif_takes_the_frames_and_durations_of_an_octo_file() {
    let dir = out_dir("export-gif-octo");
    let source = walk_octo(&dir);
    let gif = dir.join("walk.gif");
    assert_ok(
        &octo(&[
            "export",
            "gif",
            arg(&source),
            "--allow-draft",
            "-o",
            arg(&gif),
        ]),
        0,
    );
    // The frames are those of the PNGs, and 255 ms rounds to 26 hundredths.
    assert_eq!(check_gif("walk-gif", &gif), [10, 12, 26]);
}

/// Writes `huge.octo`: an empty RGBA canvas of 8192x8192 with 200 frames, a small file
/// whose frames would take about 51 GB as RGBA.
fn huge_octo(dir: &Path) -> PathBuf {
    let mut doc = octobit_core::Document::new(8192, 8192).unwrap();
    doc.set_color_mode(PixelFormat::Rgba);
    doc.add_layer("empty", octobit_core::Place::Top, PixelFormat::Rgba)
        .unwrap();
    for frame in 1..200 {
        doc.add_frame(frame).unwrap();
    }
    let path = dir.join("huge.octo");
    fs::write(&path, octo::write(&doc, &octo::Info::default()).unwrap()).unwrap();
    path
}

#[test]
fn export_refuses_octo_files_with_too_many_pixels() {
    let dir = out_dir("export-octo-huge");
    let source = huge_octo(&dir);
    assert!(read(&source).len() < 4096);
    let sheet = dir.join("huge.png");
    let gif = dir.join("huge.gif");
    let args = ["--allow-draft", "-o"];
    assert_error(
        &octo(
            &[
                &["export", "sheet", arg(&source)],
                &args[..],
                &[arg(&sheet)],
            ]
            .concat(),
        ),
        &format!(
            "octo: {}: 200 frames of 8192x8192 have more than 67108864 pixels, the limit for a \
             sheet",
            source.display()
        ),
    );
    assert_error(
        &octo(&[&["export", "gif", arg(&source)], &args[..], &[arg(&gif)]].concat()),
        &format!(
            "octo: {}: 200 frames of 8192x8192 have more than 268435456 pixels, the limit for a \
             GIF",
            source.display()
        ),
    );
    assert!(!sheet.exists() && !gif.exists());
}

#[test]
fn convert_writes_the_colors_of_octo_documents() {
    let dir = out_dir("convert-octo-colors");
    let source = walk_octo(&dir);
    let all = dir.join("all.hex");
    assert_ok(
        &octo(&["convert", arg(&source), arg(&all), "--allow-draft"]),
        0,
    );
    check_text("walk-colors.hex", &String::from_utf8(read(&all)).unwrap());

    // One frame has the colors of its PNG.
    let one = dir.join("one.hex");
    let args = [
        "convert",
        arg(&source),
        arg(&one),
        "--allow-draft",
        "--frame",
        "0",
    ];
    assert_ok(&octo(&args), 0);
    let png = dir.join("walk-0.hex");
    assert_ok(&octo(&["convert", "walk-0.png", arg(&png)]), 0);
    assert_eq!(read(&one), read(&png));

    // More than 256 colors.
    let gradient = dir.join("gradient.octo");
    assert_ok(&octo(&["convert", "gradient.png", arg(&gradient)]), 0);
    let hex = dir.join("gradient.hex");
    assert_error(
        &octo(&["convert", arg(&gradient), arg(&hex), "--allow-draft"]),
        &format!(
            "octo: {}: the frames have more than 256 colors, convert a frame to PNG and use \
             --colors N on it to generate a palette",
            gradient.display()
        ),
    );

    // An indexed document writes its palette, and --frame does not apply.
    let sprite = dir.join("sprite.octo");
    assert_ok(&octo(&["convert", "lint/sprite.png", arg(&sprite)]), 0);
    let (from_octo, from_png) = (dir.join("octo.hex"), dir.join("png.hex"));
    assert_ok(
        &octo(&["convert", arg(&sprite), arg(&from_octo), "--allow-draft"]),
        0,
    );
    assert_ok(&octo(&["convert", "lint/sprite.png", arg(&from_png)]), 0);
    assert_eq!(read(&from_octo), read(&from_png));
    let args = [
        "convert",
        arg(&sprite),
        arg(&from_octo),
        "--allow-draft",
        "--frame",
        "0",
    ];
    assert_error(
        &octo(&args),
        "octo: --frame applies to palette output only for an RGBA document; an indexed \
         document writes its palette",
    );
}

#[test]
fn export_checks_octo_sources() {
    let dir = out_dir("export-octo-errors");
    let gif = arg(&dir.join("x.gif")).to_string();
    assert_error(
        &octo(&["export", "gif", "animation.octo", "walk-0.png", "-o", &gif]),
        "octo: a .octo file must be the only frame source",
    );
    assert_error(
        &octo(&["export", "gif", "animation.octo", "-o", &gif]),
        "octo: animation.octo: the file is a draft of .octo version 2, which opens only with \
         --allow-draft",
    );
    assert_error(
        &octo(&[
            "export",
            "gif",
            "animation.octo",
            "--allow-draft",
            "--duration",
            "100",
            "-o",
            &gif,
        ]),
        "octo: --duration applies only to PNG frames; a .octo file has its own durations",
    );
    assert_error(
        &octo(&[
            "export",
            "gif",
            "animation.octo",
            "--allow-draft",
            "-o",
            &gif,
        ]),
        "octo: animation.octo: frame 1: pixel (1, 3) is semi-transparent, which GIF cannot store",
    );
    assert!(!dir.join("x.gif").exists());
}

// Several names for one file, and writes that do all or nothing.

/// Copies `lint/sprite.png` to every path below `dir`, with the folders it needs.
fn copies(dir: &Path, names: &[&str]) {
    for name in names {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(Path::new(FIXTURES).join("lint/sprite.png"), path).unwrap();
    }
}

/// Runs `octo` in `dir`.
fn octo_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_octo"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("cannot run octo")
}

#[test]
fn outputs_that_differ_only_by_case_collide() {
    let dir = out_dir("case-collide");
    // Upper and lower case, one letter with two lower cases, and composed and decomposed.
    let names = [
        ("hero", "Hero"),
        ("ma\u{df}", "MASS"),
        ("\u{f3}smy", "o\u{301}smy"),
    ];
    for (first, second) in names {
        copies(
            &dir,
            &[&format!("a/{first}.png"), &format!("b/{second}.png")],
        );
        let (a, b) = (format!("a/{first}.png"), format!("b/{second}.png"));
        for args in [
            ["convert", "--to", "hex", "--out-dir", "out", &a, &b],
            [
                "lint",
                "--rules=unused-color",
                "--fix",
                "--out-dir",
                "out",
                &a,
                &b,
            ],
        ] {
            let output = octo_in(&dir, &args);
            let message = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{args:?}: {message}");
            assert!(
                message.contains(
                    "which is the same file on some systems; rename one or use another folder"
                ),
                "{message}"
            );
            assert!(message.contains(&a) && message.contains(&b), "{message}");
            assert!(!dir.join("out").exists());
        }
    }
    let output = octo_in(
        &dir,
        &[
            "convert",
            "--to",
            "hex",
            "--out-dir",
            "out",
            "a/hero.png",
            "b/MASS.png",
        ],
    );
    assert_ok(&output, 0);
}

#[test]
fn lint_excludes_a_path_however_it_is_written() {
    let dir = out_dir("exclude-styles");
    copies(
        &dir,
        &["a/hero.png", "a/x.png", "b/old/y.png", "b/ol/z.png"],
    );
    let whole = dir.join("a/hero.png");
    let whole_folder = dir.join("a");
    for (path, exclude, expected) in [
        ("a", arg(&whole), "a/x.png".to_string()),
        (
            arg(&whole_folder),
            "a/hero.png",
            format!("{}/x.png", arg(&whole_folder)),
        ),
        ("a", "b/../a/hero.png", "a/x.png".to_string()),
        // Only whole names count, not the start of one.
        ("b", "b/ol", "b/old/y.png".to_string()),
        ("b/../a", "./a//hero.png", "b/../a/x.png".to_string()),
    ] {
        let output = octo_in(&dir, &["lint", "--format=json", path, "--exclude", exclude]);
        assert_ok(&output, 1);
        assert_eq!(linted(&output), [expected], "{path} without {exclude}");
    }
}

#[test]
fn lint_warns_about_an_exclude_that_matches_nothing() {
    let dir = out_dir("exclude-nothing");
    copies(
        &dir,
        &["a/hero.png", "a/old/x.png", "a/.git/y.png", "b/y.png"],
    );
    let missing = ["lint", "a", "--exclude", "a/her.png", "--exclude", "b"];
    let output = octo_in(&dir, &missing);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "octo: warning: --exclude a/her.png: no such file or directory\n\
         octo: warning: --exclude b matches nothing that is checked\n"
    );
    // Below another excluded folder, below a hidden one, and around the checked folder.
    for exclude in [["a/old", "a/old/x.png"], ["a/.git", "a/.git/y.png"]] {
        let [first, second] = exclude;
        let output = octo_in(
            &dir,
            &["lint", "a", "--exclude", first, "--exclude", second],
        );
        assert_ok(&output, 1);
    }
    assert_error(
        &octo_in(&dir, &["lint", "a/old", "--exclude", "a"]),
        "octo: no PNG files found",
    );
}

#[test]
fn lint_reports_a_file_once() {
    let dir = out_dir("lint-once");
    copies(&dir, &["a/hero.png"]);
    let whole = dir.join("a/hero.png");
    let paths = [
        "a",
        "./a",
        "a/hero.png",
        "./a/hero.png",
        "a/../a",
        arg(&whole),
    ];
    let output = octo_in(&dir, &[&["lint", "--format=json"][..], &paths].concat());
    assert_ok(&output, 1);
    assert_eq!(linted(&output).len(), 1);
    let output = octo_in(
        &dir,
        &[&["lint", "--fix", "--out-dir=out"][..], &paths].concat(),
    );
    assert_ok(&output, 0);
    check_png("fixed-sprite.png", &dir.join("out/hero.png"));
}

#[cfg(unix)]
#[test]
fn lint_follows_links_to_files_once() {
    let dir = out_dir("lint-links");
    copies(&dir, &["a/hero.png", "a/x.png"]);
    std::os::unix::fs::symlink("hero.png", dir.join("a/link.png")).unwrap();
    let files = |args: &[&str]| {
        let output = octo_in(&dir, &[&["lint", "--format=json", "a"], args].concat());
        assert_ok(&output, 1);
        linted(&output)
    };
    assert_eq!(files(&[]), ["a/hero.png", "a/x.png"]);
    // Leaving out the link keeps the file it points to; leaving out the file drops both.
    assert_eq!(
        files(&["--exclude", "a/link.png"]),
        ["a/hero.png", "a/x.png"]
    );
    assert_eq!(files(&["--exclude", "a/hero.png"]), ["a/x.png"]);
}

/// A link to a folder is left out like a link to a file: what it points to stays.
#[cfg(unix)]
#[test]
fn lint_excludes_a_link_to_a_folder_and_not_the_folder() {
    let dir = out_dir("exclude-folder-link");
    copies(&dir, &["art/hero.png", "other/x.png"]);
    std::os::unix::fs::symlink("../other", dir.join("art/link")).unwrap();
    for link in ["art/link", "art/link/", "./art/link/."] {
        let args = ["lint", "--format=json", "art", "other", "--exclude", link];
        let output = octo_in(&dir, &args);
        assert_ok(&output, 1);
        assert_eq!(linted(&output), ["art/hero.png", "other/x.png"], "{link}");
    }
    let output = octo_in(&dir, &["lint", "other", "--exclude", "art/link"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "octo: warning: --exclude art/link matches nothing that is checked\n"
    );
    // The link as the folder to check, and a path below it.
    let output = octo_in(&dir, &["lint", "art/link", "--exclude", "art/link"]);
    assert_error(&output, "octo: no PNG files found");
    let output = octo_in(&dir, &["lint", "art/link", "--exclude", "art/link/x.png"]);
    assert_error(&output, "octo: no PNG files found");
}

#[cfg(unix)]
#[test]
fn lint_names_the_file_and_not_a_link_to_it() {
    let dir = out_dir("lint-link-first");
    copies(&dir, &["a/hero.png"]);
    std::os::unix::fs::symlink("hero.png", dir.join("a/alias.png")).unwrap();
    std::os::unix::fs::symlink("a", dir.join("Link")).unwrap();
    for paths in [&["a"][..], &["Link", "a"], &["a/alias.png", "a/hero.png"]] {
        let output = octo_in(&dir, &[&["lint", "--format=json"][..], paths].concat());
        assert_ok(&output, 1);
        assert_eq!(linted(&output), ["a/hero.png"], "{paths:?}");
    }
    assert_ok(&octo_in(&dir, &["lint", "a", "--fix", "--out-dir=out"]), 0);
    let written: Vec<_> = fs::read_dir(dir.join("out"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(written, ["hero.png"]);
}

#[cfg(unix)]
#[test]
fn outputs_below_folders_that_link_to_one_are_an_error() {
    let dir = out_dir("linked-output-folders");
    for folder in ["in/p/new", "in/q/new", "out/real"] {
        fs::create_dir_all(dir.join(folder)).unwrap();
    }
    copies(&dir, &["in/p/new/a.png", "in/q/new/a.png"]);
    for link in ["p", "q"] {
        std::os::unix::fs::symlink("real", dir.join("out").join(link)).unwrap();
    }
    let output = octo_in(&dir, &["lint", "in", "--fix", "--out-dir", "out"]);
    assert_error(
        &output,
        "octo: out/p/new/a.png: in/p/new/a.png would be written here and in/q/new/a.png to \
         out/q/new/a.png, which is the same file; rename one or use another folder",
    );
    assert_eq!(fs::read_dir(dir.join("out/real")).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn outputs_through_links_to_missing_files_are_an_error() {
    let dir = out_dir("linked-missing-outputs");
    copies(
        &dir,
        &["in/a.png", "in/b.png", "in/new/c.png", "in/p/c.png"],
    );
    fs::create_dir(dir.join("out")).unwrap();
    std::os::unix::fs::symlink("a.png", dir.join("out/b.png")).unwrap();
    std::os::unix::fs::symlink("new", dir.join("out/p")).unwrap();
    for (inputs, first, second) in [
        (["in/a.png", "in/b.png"], "a.png", "b.png"),
        (["in/new", "in/p"], "new/c.png", "p/c.png"),
    ] {
        let mut args = vec!["lint", "in", "--fix", "--out-dir", "none/../out"];
        for other in ["in/a.png", "in/b.png", "in/new", "in/p"] {
            if !inputs.contains(&other) {
                args.extend(["--exclude", other]);
            }
        }
        let error = format!(
            "octo: none/../out/{first}: in/{first} would be written here and in/{second} to \
             none/../out/{second}, which is the same file; rename one or use another folder"
        );
        assert_error(&octo_in(&dir, &args), &error);
        assert_eq!(fs::read_dir(dir.join("out")).unwrap().count(), 2);
        assert!(!dir.join("none").exists());
    }
}

#[test]
fn lint_fix_refuses_a_file_where_another_output_needs_a_folder() {
    let dir = out_dir("file-and-folder");
    copies(&dir, &["one/x.png", "two/x.png/y.png"]);
    let output = octo_in(&dir, &["lint", "one", "two", "--fix", "--out-dir", "out"]);
    assert_error(
        &output,
        "octo: out/x.png: one/x.png would be written here, but two/x.png/y.png needs a folder \
         of this name; rename one",
    );
    assert!(!dir.join("out").exists());
}

#[test]
fn exports_refuse_to_replace_their_frames() {
    let dir = out_dir("exports-over-frames");
    copies(&dir, &["a.png", "b.png"]);
    let before = fs::read(dir.join("b.png")).unwrap();
    for out in ["b.png", "./none/../b.png", "B.png"] {
        let error = format!(
            "octo: {out}: is an input too and would be replaced; use another name or folder"
        );
        let args = ["export", "sheet", "a.png", "b.png", "--out", out];
        assert_error(&octo_in(&dir, &args), &error);
    }
    assert_eq!(fs::read(dir.join("b.png")).unwrap(), before);
}

#[test]
fn a_json_path_that_ends_like_a_folder_keeps_the_old_sheet() {
    let dir = out_dir("json-folder");
    copies(&dir, &["a.png"]);
    fs::write(dir.join("s.png"), b"old").unwrap();
    let args = [
        "export", "sheet", "a.png", "--out", "s.png", "--json", "s.json/",
    ];
    assert_error(
        &octo_in(&dir, &args),
        "octo: s.json/: cannot write: is a directory",
    );
    assert_eq!(fs::read(dir.join("s.png")).unwrap(), b"old");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn outputs_that_link_to_the_palette_are_an_error() {
    let dir = out_dir("linked-palette");
    copies(&dir, &["a.png"]);
    fs::write(dir.join("pal.hex"), "ff0000\n").unwrap();
    fs::create_dir(dir.join("out")).unwrap();
    std::os::unix::fs::symlink("../pal.hex", dir.join("out/a.png")).unwrap();
    let error =
        "octo: out/a.png: is an input too and would be replaced; use another name or folder";
    for command in [
        &["lint", "a.png", "--fix"][..],
        &["convert", "a.png", "--to", "png"],
    ] {
        let mut args = command.to_vec();
        args.extend(["--palette", "pal.hex", "--out-dir", "out"]);
        assert_error(&octo_in(&dir, &args), error);
    }
    assert_eq!(fs::read(dir.join("pal.hex")).unwrap(), b"ff0000\n");
}

/// A path can be too long only as an absolute one, and then its links cannot be looked at.
#[cfg(target_os = "macos")]
#[test]
fn outputs_in_a_very_deep_folder_are_not_lost() {
    let dir = fs::canonicalize(out_dir("deep")).unwrap();
    let mut deep = dir.clone();
    while deep.as_os_str().len() < 960 {
        deep.push("d".repeat(40.min(965 - deep.as_os_str().len())));
        fs::create_dir(&deep).unwrap();
    }
    copies(&deep, &["i/p/a.png", "i/q/a.png"]);
    // Made from inside, because the absolute paths of the links are too long.
    let out = "o".repeat(100);
    let script = format!("mkdir -p {out}/real && ln -s real {out}/p && ln -s real {out}/q");
    let made = Command::new("sh")
        .current_dir(&deep)
        .args(["-c", &script])
        .status();
    assert!(made.unwrap().success());
    let output = octo_in(&deep, &["lint", "i", "--fix", "--out-dir", &out]);
    assert_eq!(output.status.code(), Some(2));
    let real = Command::new("ls")
        .current_dir(&deep)
        .arg(format!("{out}/real"))
        .output();
    assert!(real.unwrap().stdout.is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lint_fix_refuses_outputs_that_replace_other_inputs() {
    let dir = out_dir("outputs-over-inputs");
    copies(&dir, &["in/a.png", "in/sub/a.png"]);
    let before = fs::read(dir.join("in/sub/a.png")).unwrap();
    let output = octo_in(&dir, &["lint", "in", "--fix", "--out-dir", "in/sub"]);
    assert_error(
        &output,
        "octo: in/sub/a.png: in/a.png would be written here and replace the input in/sub/a.png; \
         use another folder",
    );
    assert_eq!(fs::read(dir.join("in/sub/a.png")).unwrap(), before);
    // A file that replaces itself is fine.
    let output = octo_in(&dir, &["lint", "in", "--fix", "--out-dir", "in"]);
    assert_ne!(output.status.code(), Some(2));
    assert_ne!(fs::read(dir.join("in/sub/a.png")).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn outputs_that_link_to_one_file_are_an_error() {
    let dir = out_dir("linked-outputs");
    copies(&dir, &["a.png", "b.png"]);
    fs::create_dir(dir.join("out")).unwrap();
    fs::write(dir.join("out/z"), b"old").unwrap();
    for link in ["a.hex", "b.hex", "a.png", "b.png"] {
        std::os::unix::fs::symlink("z", dir.join("out").join(link)).unwrap();
    }
    let reason = |kind: &str| {
        format!(
            "octo: out/a.{kind}: a.png would be written here and b.png to out/b.{kind}, which is \
             the same file; rename one or use another folder"
        )
    };
    let convert = [
        "convert",
        "a.png",
        "b.png",
        "--to",
        "hex",
        "--out-dir",
        "out",
    ];
    assert_error(&octo_in(&dir, &convert), &reason("hex"));
    let fix = ["lint", "a.png", "b.png", "--fix", "--out-dir", "out"];
    assert_error(&octo_in(&dir, &fix), &reason("png"));
    assert_eq!(read(&dir.join("out/z")), b"old");

    fs::write(dir.join("s.png"), b"old").unwrap();
    std::os::unix::fs::symlink("s.png", dir.join("s.json")).unwrap();
    let export = [
        "export", "sheet", "a.png", "--out", "s.png", "--json", "s.json",
    ];
    assert_error(
        &octo_in(&dir, &export),
        "octo: s.json: is the same file as s.png",
    );
    assert_eq!(read(&dir.join("s.png")), b"old");
}

/// Stripes on which a double moves by one pixel per pass.
#[test]
fn lint_fix_follows_a_double_along_stripes() {
    let path = out_dir("lint-fix-stripes").join("stripes.png");
    for width in [64u32, 200] {
        let mut image = IndexedBuffer::new(width, 2, 0).unwrap();
        for x in 0..width {
            image.set(x, 0, (x % 2) as u8).unwrap();
            image.set(x, 1, (x % 2) as u8).unwrap();
        }
        image.set(width - 1, 0, 0).unwrap();
        image.set(width - 2, 1, 1).unwrap();
        let palette =
            Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::opaque(255, 255, 255)]).unwrap();
        write_indexed(&path, &image, &palette);
        assert_ok(&octo(&["lint", "--fix", arg(&path)]), 0);
    }
}

#[test]
fn export_sheet_writes_both_files_or_none() {
    let dir = out_dir("sheet-all-or-nothing");
    copies(&dir, &["hero.png"]);
    fs::create_dir(dir.join("folder.json")).unwrap();
    fs::write(dir.join("old.png"), b"old").unwrap();
    for (json, reason) in [
        ("missing/s.json", "cannot write: no such file or directory"),
        ("folder.json", "cannot write: is a directory"),
    ] {
        for out in ["sheet.png", "old.png"] {
            let args = ["export", "sheet", "hero.png", "--out", out, "--json", json];
            assert_error(&octo_in(&dir, &args), &format!("octo: {json}: {reason}"));
        }
    }
    assert!(!dir.join("sheet.png").exists());
    assert_eq!(read(&dir.join("old.png")), b"old");
    // Nothing is left behind either.
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
}

#[test]
fn convert_writes_every_file_or_none() {
    let dir = out_dir("convert-all-or-nothing");
    copies(&dir, &["a.png", "b.png"]);
    fs::create_dir_all(dir.join("out/b.hex")).unwrap();
    let args = [
        "convert",
        "a.png",
        "b.png",
        "--to",
        "hex",
        "--out-dir",
        "out",
    ];
    assert_error(
        &octo_in(&dir, &args),
        &format!(
            "octo: {}: cannot write: is a directory",
            Path::new("out").join("b.hex").display()
        ),
    );
    assert_eq!(fs::read_dir(dir.join("out")).unwrap().count(), 1);
}

#[test]
fn lint_needs_a_palette_for_off_palette() {
    for args in [
        &["--rules", "off-palette"][..],
        &["--rules", "orphan-pixel,off-palette"],
        &["--rules", "off-palette", "--format", "json"],
        &["--rules", "off-palette", "--format", "sarif"],
    ] {
        let output = octo(&[&["lint", "lint"][..], args].concat());
        assert_error(&output, "octo: --rules off-palette needs --palette FILE");
        let document = stdout(&output);
        assert_eq!(document.is_empty(), !args.contains(&"--format"));
        assert_eq!(
            document.contains("needs --palette FILE"),
            !document.is_empty()
        );
    }
}

#[test]
fn lint_fix_needs_only_one_run() {
    let dir = out_dir("lint-fix-again");
    let path = dir.join("noise.png");
    let mut state = 7u32;
    let mut again = 0;
    for _ in 0..10 {
        let pixels = (0..13 * 7)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 31) as u8
            })
            .collect();
        let palette =
            Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::opaque(255, 255, 255)]).unwrap();
        write_indexed(
            &path,
            &IndexedBuffer::from_pixels(13, 7, pixels).unwrap(),
            &palette,
        );
        octo(&["lint", "--fix", arg(&path)]);
        let first = read(&path);
        octo(&["lint", "--fix", arg(&path)]);
        again += usize::from(read(&path) != first);
    }
    assert_eq!(again, 0, "files that a second run changed");
}
