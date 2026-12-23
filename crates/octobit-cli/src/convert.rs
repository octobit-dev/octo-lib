//! `octo convert`: PNG, palette and `.octo` files, chosen by extension.

use std::ffi::OsStr;
use std::ops::Range;
use std::path::{Path, PathBuf};

use octobit_core::octo::Info;
use octobit_core::{Document, IndexedBuffer, MAX_COLORS, Palette, PixelFormat};
use octobit_pixel::{Dither, generate_palette, map_to_palette};

use crate::cli::{ConvertArgs, DitherName};
use crate::colors::{ColorTable, index_image, too_many_colors};
use crate::error::CliError;
use crate::files::{self, Image, Kind};

/// The extensions `octo convert` reads and writes.
const EXTENSIONS: &str = ".png, .hex, .gpl, .pal or .octo";

/// One input and the output it becomes.
struct Job<'a> {
    input: &'a Path,
    output: PathBuf,
}

/// A file to write: its path, its bytes and the input it came from.
struct Output<'a> {
    path: PathBuf,
    bytes: Vec<u8>,
    input: &'a Path,
}

/// Runs `octo convert`. Every input is converted in memory first, so a conversion error in
/// any of them, or two outputs with one path, leaves every file as it was.
pub fn run(args: &ConvertArgs) -> Result<(), CliError> {
    let jobs = jobs(args)?;
    check_options(args, &jobs)?;
    let mut outputs = Vec::new();
    for job in &jobs {
        outputs.extend(convert(args, job)?);
    }
    check_collisions(&outputs)?;
    if let Some(dir) = &args.out_dir {
        std::fs::create_dir_all(dir).map_err(|e| CliError::write(dir, &e))?;
    }
    for output in &outputs {
        files::write(&output.path, &output.bytes)?;
    }
    Ok(())
}

/// The inputs and outputs: the two paths of the two-argument form, or every input with an
/// output of its own name and the --to extension in --out-dir.
fn jobs(args: &ConvertArgs) -> Result<Vec<Job<'_>>, CliError> {
    if let Some((input, output)) = args.pair() {
        return Ok(vec![Job {
            input,
            output: output.clone(),
        }]);
    }
    let (Some(to), Some(dir)) = (args.to, &args.out_dir) else {
        return Err(CliError::usage(
            "give an input and an output file, or inputs with --to and --out-dir (see --help)",
        ));
    };
    args.paths
        .iter()
        .map(|input| {
            let Some(stem) = input.file_stem().filter(|s| !s.is_empty()) else {
                return Err(CliError::file(input, "has no file name to name the output"));
            };
            let name = files::file_name(stem, "", OsStr::new(to.extension()));
            Ok(Job {
                input,
                output: dir.join(name),
            })
        })
        .collect()
}

/// Fails on options that would do nothing for these files.
fn check_options(args: &ConvertArgs, jobs: &[Job<'_>]) -> Result<(), CliError> {
    if args.dither != DitherName::None && args.palette.is_none() && args.colors.is_none() {
        return Err(CliError::usage(
            "--dither needs --palette FILE or --colors N",
        ));
    }
    for job in jobs {
        let (input, output) = (supported(job.input)?, supported(&job.output)?);
        if args.name.is_some() && !matches!(output, Kind::Palette(files::PaletteKind::Gpl)) {
            return Err(CliError::usage("--name applies only to .gpl output"));
        }
        if args.frame.is_some() && (input != Kind::Octo || output == Kind::Octo) {
            return Err(CliError::usage(
                "--frame applies only to .octo input and PNG or palette output",
            ));
        }
        let mapping = args.palette.is_some() || args.dither != DitherName::None;
        if input != Kind::Png && (mapping || args.colors.is_some()) {
            return Err(CliError::usage(
                "--palette, --colors and --dither apply only to PNG input",
            ));
        }
        if input == Kind::Png && matches!(output, Kind::Palette(_)) && mapping {
            return Err(CliError::usage(
                "--palette and --dither apply only to PNG and .octo output",
            ));
        }
        if (input, output) == (Kind::Png, Kind::Png)
            && args.palette.is_none()
            && args.colors.is_none()
        {
            return Err(CliError::usage(
                "PNG to PNG needs --palette FILE or --colors N",
            ));
        }
        if matches!((input, output), (Kind::Palette(_), Kind::Octo)) {
            return Err(CliError::file(
                job.input,
                "a palette file converts only to .png, .hex, .gpl or .pal",
            ));
        }
    }
    Ok(())
}

/// Converts one input into the bytes of its outputs.
fn convert<'a>(args: &ConvertArgs, job: &Job<'a>) -> Result<Vec<Output<'a>>, CliError> {
    let (input, output) = (job.input, job.output.as_path());
    let one = |bytes: Vec<u8>| {
        Ok(vec![Output {
            path: output.to_path_buf(),
            bytes,
            input,
        }])
    };
    let name = args.name.clone().unwrap_or_else(|| files::stem(output));
    match (files::kind(input), files::kind(output)) {
        (Kind::Palette(_), Kind::Png) => {
            let palette = files::read_palette(input)?;
            one(files::encode_png(output, &swatches(&palette, output)?)?)
        }
        (Kind::Palette(_), _) => {
            let palette = files::read_palette(input)?;
            one(files::encode_palette(output, &palette, &name)?)
        }
        (Kind::Png, Kind::Palette(_)) => {
            let image = files::read_png(input)?;
            let palette = match args.colors {
                Some(colors) => generate_palette(&image.rgba, usize::from(colors))
                    .map_err(|e| CliError::file(input, e))?,
                None => extract(&image).map_err(|reason| CliError::file(input, reason))?,
            };
            one(files::encode_palette(output, &palette, &name)?)
        }
        (Kind::Png, Kind::Octo) => {
            let image = files::read_png(input)?;
            let image = match mapped(args, input, &image)? {
                Some(mapped) => mapped,
                None => image,
            };
            let doc = files::document(&image, &files::stem(input))
                .map_err(|reason| CliError::file(input, reason))?;
            one(files::encode_octo(output, &doc, &Info::default())?)
        }
        (Kind::Png, _) => {
            let image = files::read_png(input)?;
            // `check_options` made sure that --palette or --colors is there.
            let Some(mapped) = mapped(args, input, &image)? else {
                return Err(CliError::usage(
                    "PNG to PNG needs --palette FILE or --colors N",
                ));
            };
            one(files::encode_png(output, &mapped)?)
        }
        (_, Kind::Png) => {
            let (doc, _) = files::read_octo(input, args.allow_draft)?;
            let numbered = args.frame.is_none() && doc.frame_count() > 1;
            chosen_frames(args, input, &doc)?
                .map(|frame| {
                    let path = if numbered {
                        numbered_path(output, frame)
                    } else {
                        output.to_path_buf()
                    };
                    let image = Image::rgba(files::composite(input, &doc, frame)?);
                    let bytes = files::encode_png(&path, &image)?;
                    Ok(Output { path, bytes, input })
                })
                .collect()
        }
        (_, Kind::Octo) => {
            let (doc, info) = files::read_octo(input, args.allow_draft)?;
            one(files::encode_octo(output, &doc, &info)?)
        }
        _ => {
            let (doc, _) = files::read_octo(input, args.allow_draft)?;
            let palette = match doc.color_mode() {
                PixelFormat::Indexed if args.frame.is_some() => {
                    return Err(CliError::usage(
                        "--frame applies to palette output only for an RGBA document; an \
                         indexed document writes its palette",
                    ));
                }
                PixelFormat::Indexed => doc.palette().clone(),
                _ => document_colors(args, input, &doc)?,
            };
            one(files::encode_palette(output, &palette, &name)?)
        }
    }
}

/// The frames --frame picks: the one it names, or every frame.
fn chosen_frames(
    args: &ConvertArgs,
    input: &Path,
    doc: &Document,
) -> Result<Range<usize>, CliError> {
    let count = doc.frame_count();
    let Some(frame) = args.frame else {
        return Ok(0..count);
    };
    match usize::try_from(frame) {
        Ok(index) if index < count => Ok(index..index + 1),
        _ => Err(CliError::file(
            input,
            format!(
                "has no frame {frame}, its frames are 0 to {}",
                count.saturating_sub(1)
            ),
        )),
    }
}

/// The exact colors of the composite of the frames --frame picks, at most 256, in the order
/// they first appear, with every transparent pixel one color `#00000000`, as for an RGBA PNG.
/// One frame is composited at a time.
fn document_colors(args: &ConvertArgs, input: &Path, doc: &Document) -> Result<Palette, CliError> {
    let mut table = ColorTable::new(true);
    for frame in chosen_frames(args, input, doc)? {
        let image = files::composite(input, doc, frame)?;
        table.index(&image).map_err(|reason| {
            if reason != too_many_colors() {
                return CliError::file(input, format!("frame {frame}: {reason}"));
            }
            let what = match args.frame {
                Some(_) => format!("frame {frame} has"),
                None => "the frames have".to_string(),
            };
            CliError::file(
                input,
                format!(
                    "{what} more than {MAX_COLORS} colors, convert a frame to PNG and use \
                     --colors N on it to generate a palette"
                ),
            )
        })?;
    }
    // A document has at least one frame of at least one pixel.
    table
        .palette()
        .ok_or_else(|| CliError::file(input, "the document has no pixels"))
}

/// The image mapped to --palette or to --colors N generated colors, or `None` without them.
fn mapped(args: &ConvertArgs, input: &Path, image: &Image) -> Result<Option<Image>, CliError> {
    let palette = match (&args.palette, args.colors) {
        (Some(path), _) => files::read_palette(path)?,
        (None, Some(colors)) => generate_palette(&image.rgba, usize::from(colors))
            .map_err(|e| CliError::file(input, e))?,
        (None, None) => return Ok(None),
    };
    let pixels = map_to_palette(&image.rgba, &palette, dither(args.dither))
        .map_err(|e| CliError::file(input, e))?;
    Image::indexed(pixels, palette)
        .map(Some)
        .map_err(|reason| CliError::file(input, reason))
}

/// `out.png` becomes `out-3.png` for frame 3.
fn numbered_path(path: &Path, frame: usize) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default();
    let suffix = format!("-{frame}");
    let name = match path.extension() {
        Some(extension) => files::file_name(stem, &suffix, extension),
        None => {
            let mut name = stem.to_os_string();
            name.push(&suffix);
            name
        }
    };
    path.with_file_name(name)
}

/// Fails if two outputs have the same path.
fn check_collisions(outputs: &[Output<'_>]) -> Result<(), CliError> {
    let mut paths: Vec<(&Path, &Path)> = outputs
        .iter()
        .map(|o| (o.path.as_path(), o.input))
        .collect();
    paths.sort();
    for pair in paths.windows(2) {
        if let [(a, first), (b, second)] = pair
            && a == b
        {
            return Err(CliError::file(
                a,
                format!(
                    "{} and {} would both be written here",
                    first.display(),
                    second.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Returns the kind of a file `octo convert` handles, or the error for any other.
fn supported(path: &Path) -> Result<Kind, CliError> {
    match files::kind(path) {
        kind @ (Kind::Png | Kind::Palette(_) | Kind::Octo) => Ok(kind),
        _ => Err(files::wrong_extension(path, EXTENSIONS)),
    }
}

fn dither(name: DitherName) -> Dither {
    match name {
        DitherName::None => Dither::None,
        DitherName::Bayer => Dither::Bayer,
        DitherName::FloydSteinberg => Dither::FloydSteinberg,
    }
}

/// The palette of an indexed PNG, or the exact colors of an RGBA PNG in the order they first
/// appear, row by row, with every transparent pixel one color `#00000000`.
fn extract(image: &Image) -> Result<Palette, String> {
    match &image.indexed {
        Some((_, palette)) => Ok(palette.clone()),
        None => index_image(&image.rgba, true)
            .map(|(_, palette)| palette)
            .map_err(|reason| format!("{reason}, use --colors N to generate a palette")),
    }
}

/// One pixel per palette color, in a row.
fn swatches(palette: &Palette, output: &Path) -> Result<Image, CliError> {
    // A palette holds 1 to 256 colors, so indices 0 to 255 cover it and the width fits.
    let pixels: Vec<u8> = (0..=u8::MAX).take(palette.colors().len()).collect();
    let width = pixels.len() as u32;
    let buffer =
        IndexedBuffer::from_pixels(width, 1, pixels).map_err(|e| CliError::file(output, e))?;
    Image::indexed(buffer, palette.clone()).map_err(|reason| CliError::file(output, reason))
}

#[cfg(test)]
mod tests {
    use octobit_core::{Rgba8, RgbaBuffer};

    use super::*;

    #[test]
    fn swatches_have_one_pixel_per_color() {
        let palette = Palette::new(vec![Rgba8::opaque(1, 2, 3), Rgba8::TRANSPARENT]).unwrap();
        let image = swatches(&palette, Path::new("p.png")).unwrap();
        let (pixels, kept) = image.indexed.unwrap();
        assert_eq!(
            (pixels.width(), pixels.height(), pixels.pixels()),
            (2, 1, &[0, 1][..])
        );
        assert_eq!(kept, palette);

        let full = Palette::new((0..=255).map(|v| Rgba8::opaque(v, 0, 0)).collect()).unwrap();
        let image = swatches(&full, Path::new("p.png")).unwrap();
        assert_eq!(image.rgba.width(), 256);
    }

    #[test]
    fn frames_are_numbered_before_the_extension() {
        assert_eq!(
            numbered_path(Path::new("out/walk.png"), 3),
            Path::new("out/walk-3.png")
        );
        assert_eq!(numbered_path(Path::new("walk"), 0), Path::new("walk-0"));
    }

    #[test]
    #[cfg(unix)]
    fn numbered_paths_keep_bytes_that_are_not_utf8() {
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(OsStr::from_bytes(b"out/n\xff.p\xfeg"));
        assert_eq!(
            numbered_path(path, 1).as_os_str().as_bytes(),
            b"out/n\xff-1.p\xfeg"
        );
    }

    #[test]
    fn extract_lists_colors_in_order_of_appearance() {
        let mut rgba = RgbaBuffer::new(2, 2, Rgba8::new(5, 5, 5, 0)).unwrap();
        rgba.set(1, 0, Rgba8::opaque(9, 9, 9)).unwrap();
        let palette = extract(&Image::rgba(rgba)).unwrap();
        assert_eq!(
            palette.colors(),
            [Rgba8::TRANSPARENT, Rgba8::opaque(9, 9, 9)]
        );
    }

    #[test]
    fn extract_suggests_colors_for_large_images() {
        let bytes = (0..300u32)
            .flat_map(|i| [(i % 256) as u8, (i / 256) as u8, 0, 255])
            .collect();
        let rgba = RgbaBuffer::from_bytes(300, 1, bytes).unwrap();
        assert_eq!(
            extract(&Image::rgba(rgba)).unwrap_err(),
            "the image has more than 256 colors, use --colors N to generate a palette"
        );
    }
}
