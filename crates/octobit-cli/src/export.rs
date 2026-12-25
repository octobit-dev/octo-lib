//! `octo export`: upscaled images, sprite sheets and animated GIFs.

use std::borrow::Cow;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use octobit_core::animation::Tag;
use octobit_core::gif::AnimationEncoder;
use octobit_core::sheet::{self, Frame, JsonOptions, JsonStyle, Layout, Options};
use octobit_core::{Document, IndexedBuffer, Palette, Rgba8, RgbaBuffer};
use octobit_pixel::upscale as upscale_indexed;

use crate::cli::{GifArgs, JsonStyleName, LayoutName, SheetArgs, TagArg, UpscaleArgs};
use crate::colors::ColorTable;
use crate::error::CliError;
use crate::files::{self, Image, Kind};

/// How long a PNG frame shows when --duration is not given, in milliseconds.
const DEFAULT_DURATION: u32 = 100;
/// Most pixels in all frames of a .octo file together for `octo export gif`: 256 Mi, four
/// times [`sheet::MAX_PIXELS`]. The GIF is built one frame at a time, so this bounds the
/// time and the size of the file, not the memory.
const MAX_GIF_PIXELS: u64 = 256 * 1024 * 1024;

/// Runs `octo export upscale`. An indexed PNG stays indexed; an RGBA PNG is scaled pixel
/// by pixel, with any number of colors.
pub fn upscale(args: &UpscaleArgs) -> Result<(), CliError> {
    files::expect_png(&args.output)?;
    let image = files::read_png(&args.input)?;
    let fail = |reason: String| CliError::file(&args.input, reason);
    let (width, height) = (image.rgba.width(), image.rgba.height());
    check_size(
        u64::from(width) * u64::from(args.scale),
        u64::from(height) * u64::from(args.scale),
    )
    .map_err(fail)?;

    let scaled = match image.indexed {
        Some((pixels, palette)) => {
            let pixels = upscale_indexed(&pixels, args.scale).map_err(|e| fail(e.to_string()))?;
            Image::indexed(pixels, palette).map_err(fail)?
        }
        None => Image::rgba(upscale_rgba(&image.rgba, args.scale).map_err(fail)?),
    };
    files::write_png(&args.output, &scaled)
}

/// Turns every pixel into a block of `factor` x `factor` pixels with the same RGBA bytes.
fn upscale_rgba(image: &RgbaBuffer, factor: u32) -> Result<RgbaBuffer, String> {
    let too_large = || "the result does not fit in memory".to_string();
    let width = image.width().checked_mul(factor).ok_or_else(too_large)?;
    let height = image.height().checked_mul(factor).ok_or_else(too_large)?;
    let row_bytes = usize::try_from(u64::from(width) * 4).map_err(|_| too_large())?;
    let total = row_bytes
        .checked_mul(usize::try_from(height).map_err(|_| too_large())?)
        .ok_or_else(too_large)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(total).map_err(|_| too_large())?;
    let source_row = usize::try_from(u64::from(image.width()) * 4).map_err(|_| too_large())?;
    for row in image.as_bytes().chunks_exact(source_row) {
        let start = bytes.len();
        let (pixels, _) = row.as_chunks::<4>();
        for pixel in pixels {
            for _ in 0..factor {
                bytes.extend_from_slice(pixel);
            }
        }
        for _ in 1..factor {
            bytes.extend_from_within(start..start + row_bytes);
        }
    }
    RgbaBuffer::from_bytes(width, height, bytes).map_err(|e| e.to_string())
}

/// Fails if an output would have more pixels than the PNG decoders read back.
fn check_size(width: u64, height: u64) -> Result<(), String> {
    let limit = sheet::MAX_PIXELS as u64;
    match width.checked_mul(height) {
        Some(pixels) if pixels <= limit => Ok(()),
        _ => Err(format!(
            "a {width}x{height} result has more than {limit} pixels"
        )),
    }
}

/// One frame to export.
struct Source {
    /// The file it came from.
    path: PathBuf,
    /// Its number in a .octo file, `None` for a PNG.
    frame: Option<usize>,
    /// The pixels.
    image: Image,
    /// Its duration in milliseconds from a .octo file, `None` for a PNG.
    duration: Option<u32>,
}

impl Source {
    /// An error about this frame: about the PNG, or about the frame of the .octo file.
    fn error(&self, reason: impl std::fmt::Display) -> CliError {
        match self.frame {
            Some(frame) => CliError::file(&self.path, format!("frame {frame}: {reason}")),
            None => CliError::file(&self.path, reason),
        }
    }
}

/// The one .octo file among the frame sources, or `None` for PNG frames. A .octo file must
/// be the only source.
fn octo_source(paths: &[PathBuf]) -> Result<Option<&PathBuf>, CliError> {
    if !paths.iter().any(|path| files::kind(path) == Kind::Octo) {
        return Ok(None);
    }
    match paths {
        [path] => Ok(Some(path)),
        _ => Err(CliError::usage(
            "a .octo file must be the only frame source",
        )),
    }
}

/// Reads PNG frames in order.
fn read_pngs(paths: &[PathBuf]) -> Result<Vec<Source>, CliError> {
    paths
        .iter()
        .map(|path| {
            Ok(Source {
                path: path.clone(),
                frame: None,
                image: files::read_png(path)?,
                duration: None,
            })
        })
        .collect()
}

/// Reads the frames: PNG files in order, or the composite of every frame of one .octo file,
/// if all of them together have at most [`sheet::MAX_PIXELS`] pixels.
fn read_sources(paths: &[PathBuf], allow_draft: bool) -> Result<Vec<Source>, CliError> {
    let Some(path) = octo_source(paths)? else {
        return read_pngs(paths);
    };
    let (doc, _) = files::read_octo(path, allow_draft)?;
    check_frames(path, &doc, sheet::MAX_PIXELS as u64, "sheet")?;
    let frames = files::frames(path, &doc)?;
    Ok(frames
        .into_iter()
        .enumerate()
        .map(|(frame, (image, duration))| Source {
            path: path.clone(),
            frame: Some(frame),
            image: Image::rgba(image),
            duration: Some(duration),
        })
        .collect())
}

/// Fails before any compositing if the frames of `doc` together have more than `limit`
/// pixels, so a small file with a large canvas and many frames cannot ask for gigabytes.
fn check_frames(path: &Path, doc: &Document, limit: u64, what: &str) -> Result<(), CliError> {
    let count = doc.frame_count();
    let (width, height) = (doc.width(), doc.height());
    let pixels = u64::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(u64::from(width) * u64::from(height)));
    match pixels {
        Some(pixels) if pixels <= limit => Ok(()),
        _ => Err(CliError::file(
            path,
            format!(
                "{count} frames of {width}x{height} have more than {limit} pixels, the limit \
                 for a {what}"
            ),
        )),
    }
}

/// Fails if --duration is given for a .octo file, which has its own durations.
fn check_duration(paths: &[PathBuf], duration: Option<u32>) -> Result<(), CliError> {
    let octo = paths.iter().any(|path| files::kind(path) == Kind::Octo);
    if octo && duration.is_some() {
        return Err(CliError::usage(
            "--duration applies only to PNG frames; a .octo file has its own durations",
        ));
    }
    Ok(())
}

/// Fails on a tag whose range is reversed or reaches past the last of `count` frames.
fn check_tags(tags: &[TagArg], count: usize) -> Result<(), CliError> {
    for tag in tags {
        let name = format!("tag {}:{}-{}", tag.name, tag.from, tag.to);
        if tag.from > tag.to {
            return Err(CliError::usage(format!("{name} ends before it starts")));
        }
        if usize::try_from(tag.to).ok().is_none_or(|to| to >= count) {
            let frames = if count == 1 {
                "is 1 frame".to_string()
            } else {
                format!("are {count} frames")
            };
            return Err(CliError::usage(format!(
                "{name} needs frames {} to {}, but there {frames}",
                tag.from, tag.to
            )));
        }
    }
    Ok(())
}

/// Runs `octo export sheet`. Frames that are all indexed PNGs with the same palette give an
/// indexed sheet, with the first fully transparent palette color as the empty space. A
/// palette without one gets a transparent color appended, and a full palette of 256 opaque
/// colors gives an RGBA sheet. Any other frames give an RGBA sheet. Either the sheet and its
/// JSON are both written or neither is.
pub fn sheet(args: &SheetArgs) -> Result<(), CliError> {
    files::expect_png(&args.out)?;
    if let Some(json) = &args.json
        && files::kind(json) != Kind::Json
    {
        return Err(files::wrong_extension(json, ".json"));
    }
    let options = Options {
        layout: layout(args)?,
        spacing: args.spacing,
        border: args.border,
        padding: args.padding,
        trim: args.trim,
        merge_duplicates: args.merge_duplicates,
        power_of_two: args.power_of_two,
    };
    check_duration(&args.frames, args.duration)?;
    let sources = read_sources(&args.frames, args.allow_draft)?;
    check_tags(&args.tag, sources.len())?;
    let tags: Vec<Tag> = args
        .tag
        .iter()
        .map(|t| Tag::new(t.name.clone(), t.from, t.to))
        .collect();
    let duration = |source: &Source| {
        source
            .duration
            .unwrap_or(args.duration.unwrap_or(DEFAULT_DURATION))
    };
    let fail = |e: sheet::SheetError| CliError::file(&args.out, e);

    let indexed = shared_palette(&sources).and_then(sheet_palette);
    let (image, meta) = match indexed {
        Some((palette, transparent)) => {
            let frames: Vec<Frame<'_, IndexedBuffer>> = sources
                .iter()
                .filter_map(|source| {
                    let (pixels, _) = source.image.indexed.as_ref()?;
                    Some(Frame {
                        image: pixels,
                        duration: duration(source),
                    })
                })
                .collect();
            let sheet = sheet::pack_indexed(&frames, &palette, Some(transparent), &tags, &options)
                .map_err(fail)?;
            let image = Image::indexed(sheet.image, palette)
                .map_err(|reason| CliError::file(&args.out, reason))?;
            (image, sheet.meta)
        }
        None => {
            let frames: Vec<_> = sources
                .iter()
                .map(|source| Frame {
                    image: &source.image.rgba,
                    duration: duration(source),
                })
                .collect();
            let sheet = sheet::pack_rgba(&frames, &tags, &options).map_err(fail)?;
            (Image::rgba(sheet.image), sheet.meta)
        }
    };
    let png = files::encode_png(&args.out, &image)?;
    files::check_inputs(
        [Some(&args.out), args.json.as_ref()]
            .into_iter()
            .flatten()
            .map(PathBuf::as_path),
        args.frames.iter().map(PathBuf::as_path),
    )?;

    if let Some(json_path) = &args.json {
        let file_name = args
            .out
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        let options = JsonOptions {
            title: args.title.as_deref().unwrap_or_default(),
            image: file_name.as_deref(),
            style: match args.json_style.unwrap_or(JsonStyleName::Hash) {
                JsonStyleName::Hash => JsonStyle::Hash,
                JsonStyleName::Array => JsonStyle::Array,
            },
        };
        let json = meta
            .to_json(&options)
            .map_err(|e| CliError::file(json_path, e))?;
        return files::write_all(&[(&args.out, &png), (json_path, json.as_bytes())]);
    }
    files::write(&args.out, &png)
}

/// The palette of an indexed sheet and its transparent index: the first color with alpha 0,
/// or a transparent color appended to a palette without one. `None` for a full palette with
/// no transparent color, which needs an RGBA sheet.
fn sheet_palette(palette: &Palette) -> Option<(Palette, u8)> {
    if let Some(index) = palette.colors().iter().position(|c| c.a == 0) {
        // A palette holds at most 256 colors, so a position fits in `u8`.
        return Some((palette.clone(), u8::try_from(index).ok()?));
    }
    let index = u8::try_from(palette.colors().len()).ok()?;
    let mut colors = palette.colors().to_vec();
    colors.push(Rgba8::TRANSPARENT);
    Some((Palette::new(colors).ok()?, index))
}

/// The sheet layout, with the option that only one layout takes checked against the others.
fn layout(args: &SheetArgs) -> Result<Layout, CliError> {
    let unused = |option: &str, layout: &str| {
        Err(CliError::usage(format!(
            "{option} applies only to --layout {layout}"
        )))
    };
    if args.columns.is_some() && args.layout != LayoutName::Rows {
        return unused("--columns", "rows");
    }
    if args.rows.is_some() && args.layout != LayoutName::Columns {
        return unused("--rows", "columns");
    }
    if args.max_width.is_some() && args.layout != LayoutName::Packed {
        return unused("--max-width", "packed");
    }
    let count = |value: Option<u32>, option: &str| {
        value.and_then(NonZeroU32::new).ok_or_else(|| {
            CliError::usage(format!(
                "--layout {} needs {option}",
                layout_id(args.layout)
            ))
        })
    };
    Ok(match args.layout {
        LayoutName::Horizontal => Layout::Horizontal,
        LayoutName::Vertical => Layout::Vertical,
        LayoutName::Rows => Layout::Rows {
            columns: count(args.columns, "--columns N")?,
        },
        LayoutName::Columns => Layout::Columns {
            rows: count(args.rows, "--rows N")?,
        },
        LayoutName::Packed => Layout::Packed {
            max_width: args.max_width.and_then(NonZeroU32::new),
        },
    })
}

fn layout_id(layout: LayoutName) -> &'static str {
    match layout {
        LayoutName::Horizontal => "horizontal",
        LayoutName::Vertical => "vertical",
        LayoutName::Rows => "rows",
        LayoutName::Columns => "columns",
        LayoutName::Packed => "packed",
    }
}

/// The palette of the frames if all of them are indexed PNGs with the same palette.
fn shared_palette(sources: &[Source]) -> Option<&Palette> {
    let mut palettes = sources
        .iter()
        .map(|s| s.image.indexed.as_ref().map(|(_, p)| p));
    let first = palettes.next()??;
    palettes.all(|p| p == Some(first)).then_some(first)
}

/// Runs `octo export gif`. Frames that are all indexed PNGs with the same palette keep it;
/// otherwise the GIF palette is the frames' exact colors in the order they first appear,
/// with every transparent pixel one transparent color, at most 256 of them.
pub fn gif(args: &GifArgs) -> Result<(), CliError> {
    if files::kind(&args.out) != Kind::Gif {
        return Err(files::wrong_extension(&args.out, ".gif"));
    }
    check_duration(&args.frames, args.duration)?;
    let bytes = match octo_source(&args.frames)? {
        Some(path) => {
            let (doc, _) = files::read_octo(path, args.allow_draft)?;
            octo_gif(path, &doc, &args.out)?
        }
        None => png_gif(&read_pngs(&args.frames)?, args)?,
    };
    files::check_inputs(
        [args.out.as_path()],
        args.frames.iter().map(PathBuf::as_path),
    )?;
    files::write(&args.out, &bytes)
}

/// Encodes PNG frames as a GIF.
fn png_gif(sources: &[Source], args: &GifArgs) -> Result<Vec<u8>, CliError> {
    // A PNG duration is a multiple of 10 ms that fits in `u16` hundredths, so it stays exact.
    let delay = gif_delay(args.duration.unwrap_or(DEFAULT_DURATION));
    let (frames, palette) = gif_frames(sources)?;
    let fail = |e: octobit_core::gif::GifError| CliError::file(&args.out, e);

    // `frames` is not empty, because clap requires at least one frame.
    let Some(first) = frames.first() else {
        return Err(CliError::usage("no frames"));
    };
    let mut encoder =
        AnimationEncoder::new(Vec::new(), first.width(), first.height(), &palette).map_err(fail)?;
    for (frame, source) in frames.iter().zip(sources) {
        encoder
            .add_frame(frame, delay)
            .map_err(|e| source.error(e))?;
    }
    encoder.finish().map_err(fail)
}

/// Encodes the frames of a document as a GIF, if all of them together have at most
/// [`MAX_GIF_PIXELS`] pixels. Only one composite frame is in memory at a time: a first pass
/// collects the colors for the palette, which the encoder needs before the first frame, and
/// a second pass composites each frame again and encodes it.
fn octo_gif(path: &Path, doc: &Document, out: &Path) -> Result<Vec<u8>, CliError> {
    check_frames(path, doc, MAX_GIF_PIXELS, "GIF")?;
    let frame_error =
        |frame: usize, reason: String| CliError::file(path, format!("frame {frame}: {reason}"));
    let mut table = ColorTable::new(true);
    for frame in 0..doc.frame_count() {
        let image = Image::rgba(files::composite(path, doc, frame)?);
        if let Some(reason) = semi_transparent(&image) {
            return Err(frame_error(frame, reason));
        }
        table.index(&image.rgba).map_err(|reason| {
            frame_error(
                frame,
                format!("{reason} in all frames together, which GIF cannot store"),
            )
        })?;
    }
    // A document has at least one frame, so the table has a color.
    let palette = table
        .palette()
        .ok_or_else(|| CliError::file(path, "the document has no frames"))?;
    let fail = |e: octobit_core::gif::GifError| CliError::file(out, e);
    let mut encoder =
        AnimationEncoder::new(Vec::new(), doc.width(), doc.height(), &palette).map_err(fail)?;
    for frame in 0..doc.frame_count() {
        let image = files::composite(path, doc, frame)?;
        // Every color is in the table already, so this adds none.
        let pixels = table
            .index(&image)
            .map_err(|reason| frame_error(frame, reason))?;
        // Every frame below the frame count has a duration.
        let delay = gif_delay(doc.frame_duration(frame).unwrap_or_default());
        encoder
            .add_frame(&pixels, delay)
            .map_err(|e| frame_error(frame, e.to_string()))?;
    }
    encoder.finish().map_err(fail)
}

/// A duration in hundredths of a second, rounded to the nearest, at least 1.
fn gif_delay(ms: u32) -> u16 {
    let hundredths = ms / 10 + u32::from(ms % 10 >= 5);
    u16::try_from(hundredths.max(1)).unwrap_or(u16::MAX)
}

/// The frames as indices into one palette: the PNGs' own indices when they share a palette.
fn gif_frames(sources: &[Source]) -> Result<(Vec<Cow<'_, IndexedBuffer>>, Palette), CliError> {
    if let (Some(palette), Some(first)) = (shared_palette(sources), sources.first()) {
        if let Some(index) = palette
            .colors()
            .iter()
            .position(|c| c.a != 0 && c.a != u8::MAX)
        {
            return Err(first.error(format!(
                "palette color {index} is semi-transparent, which GIF cannot store"
            )));
        }
        let frames = sources
            .iter()
            .filter_map(|s| s.image.indexed.as_ref().map(|(p, _)| Cow::Borrowed(p)))
            .collect();
        return Ok((frames, palette.clone()));
    }
    let mut table = ColorTable::new(true);
    let mut frames = Vec::with_capacity(sources.len());
    for source in sources {
        if let Some(reason) = semi_transparent(&source.image) {
            return Err(source.error(reason));
        }
        let pixels = table.index(&source.image.rgba).map_err(|reason| {
            source.error(format!(
                "{reason} in all frames together, which GIF cannot store"
            ))
        })?;
        frames.push(Cow::Owned(pixels));
    }
    let palette = table
        .palette()
        .ok_or_else(|| CliError::usage("no frames"))?;
    Ok((frames, palette))
}

/// Names the first pixel that is neither opaque nor fully transparent.
fn semi_transparent(image: &Image) -> Option<String> {
    let width = image.rgba.width() as usize;
    let (pixels, _) = image.rgba.as_bytes().as_chunks::<4>();
    let position = pixels.iter().position(|p| p[3] != 0 && p[3] != u8::MAX)?;
    Some(format!(
        "pixel ({}, {}) is semi-transparent, which GIF cannot store",
        position % width,
        position / width
    ))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn sizes_stop_at_64_mi_pixels() {
        assert!(check_size(8192, 8192).is_ok());
        assert_eq!(
            check_size(8192, 8193).unwrap_err(),
            "a 8192x8193 result has more than 67108864 pixels"
        );
        assert!(check_size(u64::MAX, 2).is_err());
    }

    #[test]
    fn shared_palette_needs_equal_indexed_frames() {
        let a = Palette::new(vec![Rgba8::opaque(1, 1, 1)]).unwrap();
        let b = Palette::new(vec![Rgba8::opaque(2, 2, 2)]).unwrap();
        let source = |image: Image| Source {
            path: PathBuf::from("f.png"),
            frame: None,
            image,
            duration: None,
        };
        let indexed = |p: &Palette| {
            source(Image::indexed(IndexedBuffer::new(1, 1, 0).unwrap(), p.clone()).unwrap())
        };
        let rgba = || {
            source(Image::rgba(
                RgbaBuffer::new(1, 1, Rgba8::TRANSPARENT).unwrap(),
            ))
        };

        assert_eq!(shared_palette(&[indexed(&a), indexed(&a)]), Some(&a));
        assert_eq!(shared_palette(&[indexed(&a), indexed(&b)]), None);
        assert_eq!(shared_palette(&[indexed(&a), rgba()]), None);
        assert_eq!(shared_palette(&[rgba()]), None);
    }

    #[test]
    fn sheet_palettes_get_a_transparent_color() {
        let clear = Palette::new(vec![Rgba8::opaque(1, 1, 1), Rgba8::new(5, 5, 5, 0)]).unwrap();
        assert_eq!(sheet_palette(&clear), Some((clear.clone(), 1)));

        let opaque = Palette::new(vec![Rgba8::opaque(1, 1, 1)]).unwrap();
        let (palette, index) = sheet_palette(&opaque).unwrap();
        assert_eq!(
            palette.colors(),
            [Rgba8::opaque(1, 1, 1), Rgba8::TRANSPARENT]
        );
        assert_eq!(index, 1);

        let full = Palette::new((0..=255).map(|v| Rgba8::opaque(v, 0, 0)).collect()).unwrap();
        assert_eq!(sheet_palette(&full), None);
    }

    #[test]
    fn tags_must_fit_the_frames() {
        let tag = |from, to| TagArg {
            name: "walk".to_string(),
            from,
            to,
        };
        assert!(check_tags(&[tag(0, 2)], 3).is_ok());
        assert_eq!(
            check_tags(&[tag(0, 3)], 3).unwrap_err().to_string(),
            "tag walk:0-3 needs frames 0 to 3, but there are 3 frames"
        );
        assert_eq!(
            check_tags(&[tag(0, 1)], 1).unwrap_err().to_string(),
            "tag walk:0-1 needs frames 0 to 1, but there is 1 frame"
        );
        assert_eq!(
            check_tags(&[tag(2, 1)], 3).unwrap_err().to_string(),
            "tag walk:2-1 ends before it starts"
        );
    }

    #[test]
    fn gif_delays_round_to_hundredths() {
        assert_eq!(gif_delay(100), 10);
        assert_eq!(gif_delay(104), 10);
        assert_eq!(gif_delay(105), 11);
        assert_eq!(gif_delay(0), 1);
        assert_eq!(gif_delay(4), 1);
        assert_eq!(gif_delay(u32::MAX), u16::MAX);
    }

    #[test]
    fn upscale_rgba_copies_blocks() {
        let mut image = RgbaBuffer::new(2, 1, Rgba8::new(1, 2, 3, 0)).unwrap();
        image.set(1, 0, Rgba8::new(9, 8, 7, 6)).unwrap();
        let scaled = upscale_rgba(&image, 2).unwrap();
        assert_eq!((scaled.width(), scaled.height()), (4, 2));
        for y in 0..2 {
            assert_eq!(scaled.get(1, y), Some(Rgba8::new(1, 2, 3, 0)));
            assert_eq!(scaled.get(2, y), Some(Rgba8::new(9, 8, 7, 6)));
        }
        assert_eq!(upscale_rgba(&image, 1).unwrap(), image);
        assert!(upscale_rgba(&image, u32::MAX).is_err());
    }

    proptest! {
        #[test]
        fn upscale_rgba_matches_indexed_upscaling(
            width in 1u32..6,
            height in 1u32..6,
            factor in 1u32..5,
            seed in any::<u64>(),
        ) {
            // Up to 36 pixels, so at most 36 colors, which index exactly.
            let bytes: Vec<u8> = (0..width * height * 4)
                .map(|i| (seed.rotate_left(i % 64) as u8) ^ (i as u8))
                .collect();
            let image = RgbaBuffer::from_bytes(width, height, bytes).unwrap();
            let (pixels, palette) = crate::colors::index_image(&image, false).unwrap();
            let expected = files::expand(&upscale_indexed(&pixels, factor).unwrap(), &palette)
                .unwrap();
            prop_assert_eq!(upscale_rgba(&image, factor).unwrap(), expected);
        }
    }

    #[test]
    fn semi_transparent_pixels_are_named() {
        let mut rgba = RgbaBuffer::new(3, 2, Rgba8::TRANSPARENT).unwrap();
        assert_eq!(semi_transparent(&Image::rgba(rgba.clone())), None);
        rgba.set(2, 1, Rgba8::new(0, 0, 0, 7)).unwrap();
        assert_eq!(
            semi_transparent(&Image::rgba(rgba)).unwrap(),
            "pixel (2, 1) is semi-transparent, which GIF cannot store"
        );
    }
}
