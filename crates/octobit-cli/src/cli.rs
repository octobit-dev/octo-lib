//! The command line: commands, arguments and their help text.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use octobit_lint::{NEAR_DUPLICATE_DISTANCE, Rule};

/// Lint, convert and export pixel art.
///
/// Exit codes: 0 on success with no lint findings, 1 when lint finds something, 2 on a usage,
/// read, decode or write error.
#[derive(Debug, Parser)]
#[command(name = "octo", version, propagate_version = true)]
pub struct Cli {
    /// The command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// The commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check PNG files for orphan pixels, doubles, off-palette and semi-transparent pixels,
    /// and unused and near-duplicate palette colors.
    ///
    /// Folders are searched for .png files, leaving out hidden folders, whose names start
    /// with a dot. Pixel positions in messages are 0-based, x from the left and y from the
    /// top. Exits with 1 if anything is found.
    Lint(LintArgs),
    /// Convert between PNG, palette and .octo files, chosen by extension.
    ///
    /// Palette files: .hex (Lospec), .gpl (GIMP) and .pal (JASC). PNG to palette extracts the
    /// colors; palette to PNG writes one pixel per color; PNG to PNG maps the image to a
    /// palette. PNG to .octo writes a .octo version 2 file with one layer; version 2 is a
    /// draft until the format is final, so reading that file back needs --allow-draft. .octo
    /// to PNG writes the composite of each frame, as OUT-0.png, OUT-1.png and so on when
    /// there are several. .octo to a palette file writes the palette of an indexed document,
    /// or the exact colors of an RGBA document's frames, at most 256.
    ///
    /// Give one input and one output, or several inputs with --to and --out-dir.
    Convert(ConvertArgs),
    /// Export upscaled images, sprite sheets and animated GIFs.
    Export {
        /// What to export.
        #[command(subcommand)]
        command: ExportCommand,
    },
}

/// Output formats of `octo lint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// One line per finding: `path:line:column: rule-id message`, where line is y + 1 and
    /// column is x + 1.
    Text,
    /// One JSON document with every file and its findings.
    Json,
    /// SARIF 2.1.0, for GitHub code scanning.
    Sarif,
    /// GitHub Actions workflow commands, which show findings as annotations.
    Github,
}

/// The lint rules, by their ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum RuleName {
    /// A pixel with no neighbour of its own color.
    OrphanPixel,
    /// The corner pixel of an L that makes a 1-pixel line look 2 pixels thick.
    DoublePixel,
    /// A pixel whose color is not in the palette given with --palette.
    OffPalette,
    /// A pixel with alpha between 0 and 255.
    SemiTransparentPixel,
    /// A color of an indexed PNG's palette that no pixel uses.
    UnusedColor,
    /// Two palette colors that look almost the same.
    NearDuplicateColor,
}

impl RuleName {
    /// Every rule, in the order the rules run and the SARIF output lists them.
    pub const ALL: [RuleName; 6] = [
        RuleName::OrphanPixel,
        RuleName::DoublePixel,
        RuleName::OffPalette,
        RuleName::SemiTransparentPixel,
        RuleName::UnusedColor,
        RuleName::NearDuplicateColor,
    ];

    /// The rule of the lint crate.
    pub fn rule(self) -> Rule {
        match self {
            RuleName::OrphanPixel => Rule::OrphanPixel,
            RuleName::DoublePixel => Rule::DoublePixel,
            RuleName::OffPalette => Rule::OffPalette,
            RuleName::SemiTransparentPixel => Rule::SemiTransparentPixel,
            RuleName::UnusedColor => Rule::UnusedColor,
            RuleName::NearDuplicateColor => Rule::NearDuplicateColor,
        }
    }
}

/// Arguments of `octo lint`.
#[derive(Debug, Args)]
pub struct LintArgs {
    /// PNG files and folders to check.
    #[arg(required = true, value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Skip this file, or every file below this folder. Repeat for more paths. A path that does
    /// not exist or lies outside of the checked files prints a warning.
    #[arg(long, value_name = "PATH")]
    pub exclude: Vec<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = Format::Text)]
    pub format: Format,

    /// Rules to run, separated by commas. All rules run by default; off-palette needs
    /// --palette.
    #[arg(long, value_enum, value_delimiter = ',', value_name = "RULES")]
    pub rules: Vec<RuleName>,

    /// The palette the images should use (.hex, .gpl or .pal). Enables the off-palette rule,
    /// and near-duplicate-color checks this file once.
    #[arg(long, value_name = "FILE")]
    pub palette: Option<PathBuf>,

    /// Two palette colors closer than this OKLab distance are near duplicates. 0 turns the
    /// check off.
    #[arg(long, value_name = "DISTANCE", default_value_t = NEAR_DUPLICATE_DISTANCE, value_parser = parse_distance)]
    pub near_duplicate_distance: f32,

    /// Fix what can be fixed and overwrite the files, then report what is left.
    ///
    /// Indexed PNGs get fixes for orphan pixels, doubles, unused and near-duplicate colors;
    /// RGBA PNGs for semi-transparent pixels, off-palette colors, orphan pixels and doubles.
    /// The fixes repeat until nothing changes. Only files that change are written, as 8-bit
    /// indexed or RGBA PNGs: 16-bit and grayscale depth and chunks such as pHYs, text and iCCP
    /// are not kept.
    #[arg(long)]
    pub fix: bool,

    /// With --fix, write fixed files into this folder instead of overwriting them. A file
    /// keeps its path below the folder argument it was found in, or its name.
    #[arg(long, value_name = "DIR", requires = "fix")]
    pub out_dir: Option<PathBuf>,
}

/// Dithering for `octo convert`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DitherName {
    /// Each pixel takes the nearest palette color.
    None,
    /// Ordered dithering with a 4x4 Bayer matrix.
    Bayer,
    /// Floyd-Steinberg error diffusion.
    FloydSteinberg,
}

/// Output formats of `octo convert --to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ConvertTo {
    /// PNG.
    Png,
    /// Lospec palette.
    Hex,
    /// GIMP palette.
    Gpl,
    /// JASC palette.
    Pal,
    /// .octo version 2.
    Octo,
}

impl ConvertTo {
    /// The file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            ConvertTo::Png => "png",
            ConvertTo::Hex => "hex",
            ConvertTo::Gpl => "gpl",
            ConvertTo::Pal => "pal",
            ConvertTo::Octo => "octo",
        }
    }
}

/// Arguments of `octo convert`.
#[derive(Debug, Args)]
pub struct ConvertArgs {
    /// The input and the output file, or with --to only inputs: .png, .hex, .gpl, .pal or
    /// .octo.
    #[arg(required = true, value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Convert every input to this format, into --out-dir. Each output keeps the name of its
    /// input.
    #[arg(long, value_enum, value_name = "FORMAT", requires = "out_dir")]
    pub to: Option<ConvertTo>,

    /// The folder for the outputs of --to.
    #[arg(long, value_name = "DIR", requires = "to")]
    pub out_dir: Option<PathBuf>,

    /// Use only this frame of a .octo file, 0-based: for PNG output, or for the colors of an
    /// RGBA document in a palette file.
    #[arg(long, value_name = "N")]
    pub frame: Option<u32>,

    /// Read .octo version 2 files, which are drafts until the format is final.
    #[arg(long)]
    pub allow_draft: bool,

    /// Leave the history out when a .octo file becomes another one. The history holds
    /// everything that was drawn while it was recorded, also what was erased since.
    #[arg(long)]
    pub no_history: bool,

    /// Map a PNG to the colors of this palette file.
    #[arg(long, value_name = "FILE", conflicts_with = "colors")]
    pub palette: Option<PathBuf>,

    /// Generate a palette of this many colors (1 to 256) from a PNG, with k-means in OKLab.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=256))]
    pub colors: Option<u16>,

    /// Dithering when a PNG is mapped to --palette or --colors.
    #[arg(long, value_enum, default_value_t = DitherName::None)]
    pub dither: DitherName,

    /// The palette name in a .gpl file. Defaults to the output file name without extension.
    #[arg(long)]
    pub name: Option<String>,
}

impl ConvertArgs {
    /// The input and output of the two-argument form, or `None` with --to.
    pub fn pair(&self) -> Option<(&PathBuf, &PathBuf)> {
        match (&self.to, self.paths.as_slice()) {
            (None, [input, output]) => Some((input, output)),
            _ => None,
        }
    }
}

/// What `octo export` writes.
#[derive(Debug, Subcommand)]
pub enum ExportCommand {
    /// Enlarge a PNG by a whole number: every pixel becomes a block of N x N pixels.
    Upscale(UpscaleArgs),
    /// Put PNG frames, or the frames of one .octo file, into one sprite sheet, optionally
    /// with Aseprite's JSON data.
    Sheet(SheetArgs),
    /// Write PNG frames, or the frames of one .octo file, as an animated GIF that loops
    /// forever.
    Gif(GifArgs),
}

/// Arguments of `octo export upscale`.
#[derive(Debug, Args)]
pub struct UpscaleArgs {
    /// The input PNG.
    pub input: PathBuf,
    /// The output PNG.
    pub output: PathBuf,
    /// The factor: 2 doubles the width and height.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub scale: u32,
}

/// Sheet layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LayoutName {
    /// One row, left to right.
    Horizontal,
    /// One column, top to bottom.
    Vertical,
    /// Rows of --columns frames.
    Rows,
    /// Columns of --rows frames.
    Columns,
    /// Frames packed onto a skyline, at most --max-width wide.
    Packed,
}

/// JSON shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum JsonStyleName {
    /// `frames` is an object keyed by frame name (Aseprite's json-hash).
    Hash,
    /// `frames` is an array (Aseprite's json-array).
    Array,
}

/// Arguments of `octo export sheet`.
#[derive(Debug, Args)]
pub struct SheetArgs {
    /// The frames, as PNG files in order, or one .octo file.
    #[arg(required = true, value_name = "FRAME")]
    pub frames: Vec<PathBuf>,

    /// Read a .octo version 2 file, which is a draft until the format is final.
    #[arg(long)]
    pub allow_draft: bool,

    /// The sheet PNG to write.
    #[arg(long, short, value_name = "PNG")]
    pub out: PathBuf,

    /// Also write Aseprite's JSON data to this file.
    #[arg(long, value_name = "FILE")]
    pub json: Option<PathBuf>,

    /// How frames are arranged.
    #[arg(long, value_enum, default_value_t = LayoutName::Horizontal)]
    pub layout: LayoutName,

    /// Frames per row, for --layout rows.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub columns: Option<u32>,

    /// Frames per column, for --layout columns.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub rows: Option<u32>,

    /// Widest sheet, border included, for --layout packed.
    #[arg(long, value_name = "PIXELS", value_parser = clap::value_parser!(u32).range(1..))]
    pub max_width: Option<u32>,

    /// Transparent pixels between frames.
    #[arg(long, value_name = "PIXELS", default_value_t = 0)]
    pub spacing: u32,

    /// Transparent pixels around the sheet.
    #[arg(long, value_name = "PIXELS", default_value_t = 0)]
    pub border: u32,

    /// Transparent pixels around each frame.
    #[arg(long, value_name = "PIXELS", default_value_t = 0)]
    pub padding: u32,

    /// Cut each frame down to its visible pixels.
    #[arg(long)]
    pub trim: bool,

    /// Store frames with identical pixels once.
    #[arg(long)]
    pub merge_duplicates: bool,

    /// Round the sheet's width and height up to powers of two.
    #[arg(long)]
    pub power_of_two: bool,

    /// How long each PNG frame shows in the JSON, in milliseconds [default: 100]. A .octo
    /// file has its own durations.
    #[arg(long, value_name = "MS", requires = "json")]
    pub duration: Option<u32>,

    /// A named frame range in the JSON, as NAME:FROM-TO with 0-based frame numbers, for
    /// example walk:0-3. Repeat for more tags.
    #[arg(long, value_name = "TAG", value_parser = parse_tag, requires = "json")]
    pub tag: Vec<TagArg>,

    /// The start of the frame names in the JSON. Without it, frames are named 0, 1, 2 and so on.
    #[arg(long, requires = "json")]
    pub title: Option<String>,

    /// The shape of the JSON [default: hash].
    #[arg(long, value_enum, requires = "json")]
    pub json_style: Option<JsonStyleName>,
}

/// A tag from the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagArg {
    /// The name.
    pub name: String,
    /// The first frame.
    pub from: u32,
    /// The last frame, inclusive.
    pub to: u32,
}

/// Arguments of `octo export gif`.
#[derive(Debug, Args)]
pub struct GifArgs {
    /// The frames, as PNG files of one size in order, or one .octo file.
    #[arg(required = true, value_name = "FRAME")]
    pub frames: Vec<PathBuf>,

    /// Read a .octo version 2 file, which is a draft until the format is final.
    #[arg(long)]
    pub allow_draft: bool,

    /// The GIF to write.
    #[arg(long, short, value_name = "GIF")]
    pub out: PathBuf,

    /// How long each PNG frame shows, in milliseconds [default: 100]. GIF stores steps of
    /// 10 ms. The durations of a .octo file are rounded to 10 ms.
    #[arg(long, value_name = "MS", value_parser = parse_gif_duration)]
    pub duration: Option<u32>,
}

/// Parses an OKLab distance: a finite number, 0 or more.
fn parse_distance(text: &str) -> Result<f32, String> {
    match text.parse::<f32>() {
        Ok(value) if value.is_finite() && value >= 0.0 => Ok(value),
        _ => Err("expected a number, 0 or more".to_string()),
    }
}

/// Parses a GIF frame duration: a multiple of 10 ms from 10 to 655350.
fn parse_gif_duration(text: &str) -> Result<u32, String> {
    match text.parse::<u32>() {
        Ok(ms) if ms > 0 && ms % 10 == 0 && ms / 10 <= u32::from(u16::MAX) => Ok(ms),
        _ => Err("expected a multiple of 10 from 10 to 655350".to_string()),
    }
}

/// Parses `NAME:FROM-TO`. The name may hold colons; the range follows the last one.
fn parse_tag(text: &str) -> Result<TagArg, String> {
    let error = || "expected NAME:FROM-TO, for example walk:0-3".to_string();
    let (name, range) = text.rsplit_once(':').ok_or_else(error)?;
    let (from, to) = range.split_once('-').ok_or_else(error)?;
    let number = |s: &str| {
        let digits = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| s.parse::<u32>().ok()).flatten()
    };
    match (name.is_empty(), number(from), number(to)) {
        (false, Some(from), Some(to)) => Ok(TagArg {
            name: name.to_string(),
            from,
            to,
        }),
        _ => Err(error()),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn rule_names_are_the_lint_ids() {
        for name in RuleName::ALL {
            let value = name.to_possible_value().unwrap();
            assert_eq!(value.get_name(), name.rule().id());
        }
    }

    #[test]
    fn distances_are_finite_and_not_negative() {
        assert_eq!(parse_distance("0.05"), Ok(0.05));
        assert_eq!(parse_distance("0"), Ok(0.0));
        for bad in ["-0.1", "NaN", "inf", "x", ""] {
            assert!(parse_distance(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn gif_durations_are_steps_of_10_ms() {
        assert_eq!(parse_gif_duration("100"), Ok(100));
        assert_eq!(parse_gif_duration("655350"), Ok(655_350));
        for bad in ["0", "15", "655360", "-10", "x"] {
            assert!(parse_gif_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tags_parse_name_and_range() {
        let tag = parse_tag("walk:0-3").unwrap();
        assert_eq!((tag.name.as_str(), tag.from, tag.to), ("walk", 0, 3));
        assert_eq!(parse_tag("a:b:2-2").unwrap().name, "a:b");
        for bad in [
            "walk",
            ":0-1",
            "walk:0",
            "walk:a-1",
            "walk:-1-2",
            "walk:0-+1",
            "walk:0-99999999999",
        ] {
            assert!(parse_tag(bad).is_err(), "{bad}");
        }
    }
}
