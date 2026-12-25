//! Palette files: Lospec `.hex`, GIMP `.gpl` and JASC `.pal`.
//!
//! The functions read from and write to text. Callers do the file I/O. [`read`] detects the
//! format from the first non-empty line: `GIMP Palette` means GPL, `JASC-PAL` means PAL,
//! anything else is read as HEX. Lines end in `\n` or `\r\n`, or in `\r` in a
//! file without any `\n`.
//!
//! ```
//! use octobit_core::{Rgba8, palette_file};
//!
//! let palette = palette_file::read("000000\n#1D2B53\n")?;
//! assert_eq!(palette.colors(), [Rgba8::opaque(0, 0, 0), Rgba8::opaque(29, 43, 83)]);
//! assert_eq!(palette_file::write_hex(&palette), "000000\n1d2b53\n");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::fmt;

use crate::{MAX_COLORS, Palette, PaletteError, Rgba8};

const HEX: &str = "HEX";
const GPL: &str = "GPL";
const PAL: &str = "PAL";

const GPL_HEADER: &str = "GIMP Palette";
const PAL_HEADER: &str = "JASC-PAL";
const PAL_VERSION: &str = "0100";

/// Errors from reading and writing palette files.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PaletteFileError {
    /// A line does not have the expected content.
    Syntax {
        /// The file format: `"HEX"`, `"GPL"` or `"PAL"`.
        format: &'static str,
        /// The 1-based line number. A missing line has the number it would have.
        line: usize,
        /// What the line should hold, for example `"a color line"`.
        expected: &'static str,
    },
    /// A PAL file has fewer color lines than its header declares.
    MissingColors {
        /// The color count from the header.
        declared: usize,
        /// The number of color lines in the file.
        found: usize,
    },
    /// The palette has a color that is not fully opaque, which the format cannot store.
    NotOpaque {
        /// Index of the color in the palette.
        index: u8,
    },
    /// The file has no colors or more than [`MAX_COLORS`].
    Palette(PaletteError),
}

impl fmt::Display for PaletteFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax {
                format,
                line,
                expected,
            } => write!(f, "{format} line {line} is not valid, expected {expected}"),
            Self::MissingColors { declared, found } => write!(
                f,
                "PAL file declares {declared} colors but has {found} color lines"
            ),
            Self::NotOpaque { index } => write!(
                f,
                "palette color {index} is not opaque, which the format cannot store"
            ),
            Self::Palette(error) => write!(f, "invalid palette file: {error}"),
        }
    }
}

impl std::error::Error for PaletteFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Palette(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PaletteError> for PaletteFileError {
    fn from(error: PaletteError) -> Self {
        Self::Palette(error)
    }
}

fn syntax(format: &'static str, line: usize, expected: &'static str) -> PaletteFileError {
    PaletteFileError::Syntax {
        format,
        line,
        expected,
    }
}

/// Numbered, trimmed lines of `text`, without a leading UTF-8 byte order mark. Lines end in
/// `\n` or `\r\n`, or in `\r` in a text without any `\n`, as classic Mac programs wrote.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let end = if text.contains('\n') { '\n' } else { '\r' };
    text.split_terminator(end)
        .enumerate()
        .map(|(index, line)| (index + 1, line.trim()))
}

/// Reads a palette file and detects its format from the first non-empty line.
///
/// `GIMP Palette` reads the text as GPL, `JASC-PAL` as PAL, anything else as HEX.
///
/// # Errors
///
/// Returns the errors of [`read_hex`], [`read_gpl`] or [`read_pal`].
pub fn read(text: &str) -> Result<Palette, PaletteFileError> {
    match lines(text)
        .map(|(_, line)| line)
        .find(|line| !line.is_empty())
    {
        Some(GPL_HEADER) => read_gpl(text),
        Some(PAL_HEADER) => read_pal(text),
        _ => read_hex(text),
    }
}

/// The colors of a file. A palette holds at most [`MAX_COLORS`], so more are only counted and a
/// long file takes no memory.
#[derive(Default)]
struct Colors {
    list: Vec<Rgba8>,
    count: usize,
}

impl Colors {
    fn push(&mut self, color: Rgba8) {
        if self.list.len() < MAX_COLORS {
            self.list.push(color);
        }
        self.count += 1;
    }

    fn into_palette(self) -> Result<Palette, PaletteFileError> {
        if self.count > MAX_COLORS {
            return Err(PaletteError::TooManyColors(self.count).into());
        }
        Ok(Palette::new(self.list)?)
    }
}

/// Reads a Lospec `.hex` file: one color per line as `RRGGBB` or `RRGGBBAA`.
///
/// A leading `#` is optional, digits are case-insensitive, and blank lines are skipped.
///
/// # Errors
///
/// Returns [`PaletteFileError::Syntax`] for a line that is not a color and
/// [`PaletteFileError::Palette`] for no colors or more than [`MAX_COLORS`].
pub fn read_hex(text: &str) -> Result<Palette, PaletteFileError> {
    let mut colors = Colors::default();
    for (line, content) in lines(text) {
        if content.is_empty() {
            continue;
        }
        let color = parse_hex_color(content)
            .ok_or_else(|| syntax(HEX, line, "a color `RRGGBB` or `RRGGBBAA`"))?;
        colors.push(color);
    }
    colors.into_palette()
}

pub(crate) fn parse_hex_color(text: &str) -> Option<Rgba8> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |start: usize| {
        let pair = digits.get(start..start + 2)?;
        u8::from_str_radix(pair, 16).ok()
    };
    match digits.len() {
        6 => Some(Rgba8::opaque(channel(0)?, channel(2)?, channel(4)?)),
        8 => Some(Rgba8::new(
            channel(0)?,
            channel(2)?,
            channel(4)?,
            channel(6)?,
        )),
        _ => None,
    }
}

/// Reads a GIMP `.gpl` file.
///
/// The first line is `GIMP Palette`. Before the first color, the header lines `Name:`,
/// `Columns:` and `Channels: RGB` or `Channels: RGBA` may follow. Lines starting with `#`
/// are comments. Each color line holds `R G B` (or `R G B A` after `Channels: RGBA`) as
/// numbers from 0 to 255, optionally followed by a name. Names are ignored.
///
/// # Errors
///
/// Returns [`PaletteFileError::Syntax`] for a missing header or an invalid line and
/// [`PaletteFileError::Palette`] for no colors or more than [`MAX_COLORS`].
pub fn read_gpl(text: &str) -> Result<Palette, PaletteFileError> {
    let mut lines = lines(text).skip_while(|(_, line)| line.is_empty());
    match lines.next() {
        Some((_, GPL_HEADER)) => {}
        Some((line, _)) => return Err(syntax(GPL, line, "the header `GIMP Palette`")),
        None => return Err(syntax(GPL, 1, "the header `GIMP Palette`")),
    }

    let mut has_alpha = false;
    let mut colors = Colors::default();
    for (line, content) in lines {
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        if colors.count == 0 {
            if let Some(value) = content.strip_prefix("Channels:") {
                has_alpha = match value.trim() {
                    "RGB" => false,
                    "RGBA" => true,
                    _ => return Err(syntax(GPL, line, "`Channels: RGB` or `Channels: RGBA`")),
                };
                continue;
            }
            if content.starts_with("Name:") || content.starts_with("Columns:") {
                continue;
            }
        }
        let expected = if has_alpha {
            "a color line `R G B A [name]`"
        } else {
            "a color line `R G B [name]`"
        };
        let color =
            parse_gpl_color(content, has_alpha).ok_or_else(|| syntax(GPL, line, expected))?;
        colors.push(color);
    }
    colors.into_palette()
}

fn parse_gpl_color(text: &str, has_alpha: bool) -> Option<Rgba8> {
    let mut tokens = text.split_whitespace();
    let mut channel = || number::<u8>(tokens.next()?);
    let (r, g, b) = (channel()?, channel()?, channel()?);
    let a = if has_alpha { channel()? } else { u8::MAX };
    Some(Rgba8::new(r, g, b, a))
}

/// Reads a JASC `.pal` file, as written by Paint Shop Pro.
///
/// Line 1 is `JASC-PAL`, line 2 is `0100`, line 3 is the color count, and that many
/// `R G B` lines follow. Blank lines are skipped.
///
/// # Errors
///
/// Returns [`PaletteFileError::Syntax`] for an invalid header or color line, or for a
/// non-blank line after the declared colors; [`PaletteFileError::MissingColors`] for fewer
/// color lines than declared; and [`PaletteFileError::Palette`] for a count of 0 or more
/// than [`MAX_COLORS`].
pub fn read_pal(text: &str) -> Result<Palette, PaletteFileError> {
    let mut lines = lines(text).skip_while(|(_, line)| line.is_empty());

    let (line, content) = lines.next().unwrap_or((1, ""));
    if content != PAL_HEADER {
        return Err(syntax(PAL, line, "the header `JASC-PAL`"));
    }
    let (line, content) = lines.next().unwrap_or((line + 1, ""));
    if content != PAL_VERSION {
        return Err(syntax(PAL, line, "the version `0100`"));
    }
    let (line, content) = lines.next().unwrap_or((line + 1, ""));
    let declared: usize = number(content).ok_or_else(|| syntax(PAL, line, "the color count"))?;
    if declared == 0 {
        return Err(PaletteError::Empty.into());
    }
    if declared > MAX_COLORS {
        return Err(PaletteError::TooManyColors(declared).into());
    }

    let mut colors = Vec::with_capacity(declared);
    for (line, content) in lines {
        if content.is_empty() {
            continue;
        }
        if colors.len() == declared {
            return Err(syntax(PAL, line, "the end of the file"));
        }
        let color =
            parse_pal_color(content).ok_or_else(|| syntax(PAL, line, "a color line `R G B`"))?;
        colors.push(color);
    }
    if colors.len() < declared {
        return Err(PaletteFileError::MissingColors {
            declared,
            found: colors.len(),
        });
    }
    Ok(Palette::new(colors)?)
}

/// Parses a decimal number of ASCII digits only. `str::parse` also takes a leading `+`.
fn number<T: std::str::FromStr>(token: &str) -> Option<T> {
    let digits = !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| token.parse().ok()).flatten()
}

fn parse_pal_color(text: &str) -> Option<Rgba8> {
    let mut tokens = text.split_whitespace();
    let mut channel = || number::<u8>(tokens.next()?);
    let color = Rgba8::opaque(channel()?, channel()?, channel()?);
    tokens.next().is_none().then_some(color)
}

/// Writes a Lospec `.hex` file.
///
/// Each color is one line of lowercase digits without `#`: `rrggbb` for opaque colors and
/// `rrggbbaa` for the others. Lines end in `\n`, including the last.
pub fn write_hex(palette: &Palette) -> String {
    let mut text = String::with_capacity(palette.colors().len() * 9);
    for color in palette.colors() {
        text.push_str(&format!("{:02x}{:02x}{:02x}", color.r, color.g, color.b));
        if color.a != u8::MAX {
            text.push_str(&format!("{:02x}", color.a));
        }
        text.push('\n');
    }
    text
}

/// Writes a GIMP `.gpl` file the way GIMP does, with `name` in the `Name:` line.
///
/// A palette with a color that is not fully opaque gets a `Channels: RGBA` line and an
/// alpha column, as GIMP 3 and Aseprite write it; older GIMP versions cannot read that.
/// Line breaks in `name` are removed. Lines end in `\n`.
pub fn write_gpl(palette: &Palette, name: &str) -> String {
    let name: String = name.chars().filter(|&c| c != '\n' && c != '\r').collect();
    let mut text = format!("{GPL_HEADER}\nName: {name}\nColumns: 0\n");
    let rgba = palette.colors().iter().any(|color| color.a != u8::MAX);
    if rgba {
        text.push_str("Channels: RGBA\n");
    }
    text.push_str("#\n");
    for color in palette.colors() {
        let (r, g, b, a) = (color.r, color.g, color.b, color.a);
        text.push_str(&format!("{r:>3} {g:>3} {b:>3}"));
        if rgba {
            text.push_str(&format!(" {a:>3}"));
        }
        text.push_str(&format!("\t#{r:02x}{g:02x}{b:02x}\n"));
    }
    text
}

/// Writes a JASC `.pal` file with `\r\n` line endings, as Paint Shop Pro does.
///
/// # Errors
///
/// Returns [`PaletteFileError::NotOpaque`] for a color that is not fully opaque, because
/// the format has no alpha.
pub fn write_pal(palette: &Palette) -> Result<String, PaletteFileError> {
    check_opaque(palette)?;
    let colors = palette.colors();
    let mut text = format!("{PAL_HEADER}\r\n{PAL_VERSION}\r\n{}\r\n", colors.len());
    for color in colors {
        text.push_str(&format!("{} {} {}\r\n", color.r, color.g, color.b));
    }
    Ok(text)
}

fn check_opaque(palette: &Palette) -> Result<(), PaletteFileError> {
    match palette.colors().iter().position(|color| color.a != u8::MAX) {
        // A palette has at most 256 colors, so the position always fits in a u8.
        Some(position) => Err(PaletteFileError::NotOpaque {
            index: u8::try_from(position).unwrap_or(u8::MAX),
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    const PICO8: [Rgba8; 16] = [
        Rgba8::opaque(0x00, 0x00, 0x00),
        Rgba8::opaque(0x1d, 0x2b, 0x53),
        Rgba8::opaque(0x7e, 0x25, 0x53),
        Rgba8::opaque(0x00, 0x87, 0x51),
        Rgba8::opaque(0xab, 0x52, 0x36),
        Rgba8::opaque(0x5f, 0x57, 0x4f),
        Rgba8::opaque(0xc2, 0xc3, 0xc7),
        Rgba8::opaque(0xff, 0xf1, 0xe8),
        Rgba8::opaque(0xff, 0x00, 0x4d),
        Rgba8::opaque(0xff, 0xa3, 0x00),
        Rgba8::opaque(0xff, 0xec, 0x27),
        Rgba8::opaque(0x00, 0xe4, 0x36),
        Rgba8::opaque(0x29, 0xad, 0xff),
        Rgba8::opaque(0x83, 0x76, 0x9c),
        Rgba8::opaque(0xff, 0x77, 0xa8),
        Rgba8::opaque(0xff, 0xcc, 0xaa),
    ];

    const PICO8_HEX: &str = "000000\n1d2b53\n7e2553\n008751\nab5236\n5f574f\nc2c3c7\nfff1e8\n\
                             ff004d\nffa300\nffec27\n00e436\n29adff\n83769c\nff77a8\nffccaa\n";

    const PICO8_GPL: &str = "GIMP Palette\n\
                             Name: PICO-8\n\
                             Columns: 4\n\
                             #\n\
                             # From https://lospec.com/palette-list/pico-8\n\
                             \x20 0   0   0\tblack\n\
                             \x2029  43  83\tdark-blue\n\
                             126  37  83\tdark-purple\n\
                             \x20 0 135  81\tdark-green\n\
                             171  82  54\tbrown\n\
                             \x2095  87  79\tdark-grey\n\
                             194 195 199\tlight-grey\n\
                             255 241 232\twhite\n\
                             255   0  77\tred\n\
                             255 163   0\torange\n\
                             255 236  39\tyellow\n\
                             \x20 0 228  54\tgreen\n\
                             \x2041 173 255\tblue\n\
                             131 118 156\tlavender\n\
                             255 119 168\tpink\n\
                             255 204 170\tlight peach\n";

    const PICO8_PAL: &str = "JASC-PAL\r\n0100\r\n16\r\n0 0 0\r\n29 43 83\r\n126 37 83\r\n\
                             0 135 81\r\n171 82 54\r\n95 87 79\r\n194 195 199\r\n255 241 232\r\n\
                             255 0 77\r\n255 163 0\r\n255 236 39\r\n0 228 54\r\n41 173 255\r\n\
                             131 118 156\r\n255 119 168\r\n255 204 170\r\n";

    fn pico8() -> Palette {
        Palette::new(PICO8.to_vec()).unwrap()
    }

    #[test]
    fn reads_pico8_in_every_format() {
        assert_eq!(read_hex(PICO8_HEX), Ok(pico8()));
        assert_eq!(read_gpl(PICO8_GPL), Ok(pico8()));
        assert_eq!(read_pal(PICO8_PAL), Ok(pico8()));
    }

    #[test]
    fn read_detects_the_format() {
        assert_eq!(read(PICO8_HEX), Ok(pico8()));
        assert_eq!(read(PICO8_GPL), Ok(pico8()));
        assert_eq!(read(PICO8_PAL), Ok(pico8()));
        assert_eq!(read(&format!("\n\n{PICO8_GPL}")), Ok(pico8()));
        assert_eq!(read(&format!("\u{feff}{PICO8_PAL}")), Ok(pico8()));
    }

    #[test]
    fn writes_pico8_hex_exactly() {
        assert_eq!(write_hex(&pico8()), PICO8_HEX);
    }

    #[test]
    fn writes_gpl_like_gimp() {
        let palette = Palette::new(vec![PICO8[0], PICO8[1], PICO8[7]]).unwrap();
        assert_eq!(
            write_gpl(&palette, "PICO-8\r\nsubset"),
            "GIMP Palette\nName: PICO-8subset\nColumns: 0\n#\n  \
             0   0   0\t#000000\n 29  43  83\t#1d2b53\n255 241 232\t#fff1e8\n"
        );
    }

    #[test]
    fn writes_pico8_pal_exactly() {
        assert_eq!(write_pal(&pico8()).unwrap(), PICO8_PAL);
    }

    #[test]
    fn hex_accepts_hash_case_whitespace_bom_and_alpha() {
        let text = "\u{feff}  #FFccAA \r\n\n\t1d2b5380\n";
        assert_eq!(
            read_hex(text).unwrap().colors(),
            [
                Rgba8::opaque(0xff, 0xcc, 0xaa),
                Rgba8::new(0x1d, 0x2b, 0x53, 0x80)
            ]
        );
    }

    #[test]
    fn hex_writes_alpha_only_for_non_opaque_colors() {
        let palette = Palette::new(vec![Rgba8::opaque(1, 2, 3), Rgba8::new(255, 0, 0, 0)]).unwrap();
        assert_eq!(write_hex(&palette), "010203\nff000000\n");
    }

    #[test]
    fn hex_reports_the_line_of_a_bad_digit() {
        let error = read_hex("000000\n\n00g000\n").unwrap_err();
        assert_eq!(
            error,
            PaletteFileError::Syntax {
                format: "HEX",
                line: 3,
                expected: "a color `RRGGBB` or `RRGGBBAA`"
            }
        );
        assert_eq!(
            error.to_string(),
            "HEX line 3 is not valid, expected a color `RRGGBB` or `RRGGBBAA`"
        );
    }

    #[test]
    fn hex_rejects_wrong_lengths_and_non_ascii() {
        for line in ["fff", "0000000", "#", "ff\u{e9}fff", "000000000"] {
            assert!(
                matches!(
                    read_hex(line),
                    Err(PaletteFileError::Syntax { line: 1, .. })
                ),
                "{line:?}"
            );
        }
    }

    #[test]
    fn empty_files_have_no_colors() {
        assert_eq!(read(""), Err(PaletteError::Empty.into()));
        assert_eq!(read_hex(" \n\n"), Err(PaletteError::Empty.into()));
        assert_eq!(
            read_gpl("GIMP Palette\nName: x\n"),
            Err(PaletteError::Empty.into())
        );
        assert_eq!(
            read_pal("JASC-PAL\n0100\n0\n"),
            Err(PaletteError::Empty.into())
        );
    }

    #[test]
    fn rejects_257_colors() {
        let hex = "000000\n".repeat(257);
        assert_eq!(read_hex(&hex), Err(PaletteError::TooManyColors(257).into()));
        let gpl = format!("GIMP Palette\n{}", "0 0 0\n".repeat(257));
        assert_eq!(read_gpl(&gpl), Err(PaletteError::TooManyColors(257).into()));
        let pal = format!("JASC-PAL\n0100\n257\n{}", "0 0 0\n".repeat(257));
        assert_eq!(read_pal(&pal), Err(PaletteError::TooManyColors(257).into()));
    }

    #[test]
    fn missing_headers_are_errors() {
        assert_eq!(
            read_gpl("0 0 0\n"),
            Err(syntax(GPL, 1, "the header `GIMP Palette`"))
        );
        assert_eq!(
            read_gpl(""),
            Err(syntax(GPL, 1, "the header `GIMP Palette`"))
        );
        assert_eq!(
            read_pal("0 0 0\n"),
            Err(syntax(PAL, 1, "the header `JASC-PAL`"))
        );
        assert_eq!(
            read_pal("JASC-PAL\n"),
            Err(syntax(PAL, 2, "the version `0100`"))
        );
        assert_eq!(
            read_pal("JASC-PAL\r\n0100\r\nmany\r\n"),
            Err(syntax(PAL, 3, "the color count"))
        );
    }

    #[test]
    fn gpl_reports_the_line_of_a_bad_color() {
        let error = read_gpl("GIMP Palette\nName: x\n0 0 256 too bright\n").unwrap_err();
        assert_eq!(error, syntax(GPL, 3, "a color line `R G B [name]`"));
        assert_eq!(
            read_gpl("GIMP Palette\n0 0\n"),
            Err(syntax(GPL, 2, "a color line `R G B [name]`"))
        );
        assert_eq!(
            read_gpl("GIMP Palette\n0 0 0\nName: late\n"),
            Err(syntax(GPL, 3, "a color line `R G B [name]`"))
        );
    }

    #[test]
    fn gpl_reads_rgba_channels() {
        let text = "GIMP Palette\nChannels: RGBA\n10 20 30 40 glass\n1 2 3 255\n";
        assert_eq!(
            read_gpl(text).unwrap().colors(),
            [Rgba8::new(10, 20, 30, 40), Rgba8::opaque(1, 2, 3)]
        );
        assert_eq!(
            read_gpl("GIMP Palette\nChannels: RGBA\n1 2 3\n"),
            Err(syntax(GPL, 3, "a color line `R G B A [name]`"))
        );
        assert_eq!(
            read_gpl("GIMP Palette\nChannels: CMYK\n"),
            Err(syntax(GPL, 2, "`Channels: RGB` or `Channels: RGBA`"))
        );
    }

    #[test]
    fn pal_with_wrong_count_is_an_error() {
        assert_eq!(
            read_pal("JASC-PAL\r\n0100\r\n3\r\n0 0 0\r\n1 1 1\r\n\r\n"),
            Err(PaletteFileError::MissingColors {
                declared: 3,
                found: 2
            })
        );
        assert_eq!(
            read_pal("JASC-PAL\r\n0100\r\n1\r\n0 0 0\r\n1 1 1\r\n"),
            Err(syntax(PAL, 5, "the end of the file"))
        );
        assert_eq!(
            read_pal("JASC-PAL\n0100\n2\n0 0 0\n1 1\n"),
            Err(syntax(PAL, 5, "a color line `R G B`"))
        );
        assert_eq!(
            read_pal("JASC-PAL\n0100\n1\n0 0 0 0\n"),
            Err(syntax(PAL, 4, "a color line `R G B`"))
        );
    }

    #[test]
    fn lone_carriage_returns_end_lines() {
        assert_eq!(read_hex("ff0000\r00ff00\r"), read_hex("ff0000\n00ff00\n"));
        assert_eq!(
            read_hex("ff0000\r\rnope\r"),
            Err(syntax(HEX, 3, "a color `RRGGBB` or `RRGGBBAA`"))
        );
        let palette = read(PICO8_PAL).unwrap();
        assert_eq!(read(&PICO8_PAL.replace('\n', "")), Ok(palette.clone()));
        let gpl = write_gpl(&palette, "PICO-8").replace('\n', "\r");
        assert_eq!(read(&gpl), Ok(palette));
    }

    #[test]
    fn pal_accepts_trailing_blank_lines() {
        let text = format!("{PICO8_PAL}\r\n\r\n");
        assert_eq!(read_pal(&text), Ok(pico8()));
    }

    #[test]
    fn gpl_writes_alpha_when_needed() {
        let palette = Palette::new(vec![PICO8[1], Rgba8::new(1, 2, 3, 254)]).unwrap();
        let text = write_gpl(&palette, "x");
        assert_eq!(
            text,
            "GIMP Palette\nName: x\nColumns: 0\nChannels: RGBA\n#\n \
             29  43  83 255\t#1d2b53\n  1   2   3 254\t#010203\n"
        );
        assert_eq!(read(&text), Ok(palette));
    }

    #[test]
    fn numbers_are_plain_digits() {
        assert!(read_gpl("GIMP Palette\n+5 0 0\n").is_err());
        assert!(read_pal("JASC-PAL\n0100\n1\n1 2 +3\n").is_err());
        assert!(read_pal("JASC-PAL\n0100\n+1\n1 2 3\n").is_err());
        assert_eq!(
            read_pal("JASC-PAL\n0100\n01\n1 2 003\n").map(|p| p.colors().len()),
            Ok(1)
        );
    }

    #[test]
    fn pal_refuses_transparent_colors() {
        let palette = Palette::new(vec![PICO8[0], Rgba8::new(1, 2, 3, 254)]).unwrap();
        assert_eq!(
            write_pal(&palette),
            Err(PaletteFileError::NotOpaque { index: 1 })
        );
    }

    #[test]
    fn palette_errors_are_the_source() {
        let error = PaletteFileError::from(PaletteError::Empty);
        assert_eq!(
            error.to_string(),
            "invalid palette file: palette has no colors"
        );
        assert!(error.source().is_some());
        assert!(syntax(HEX, 1, "x").source().is_none());
    }

    fn any_palette() -> impl Strategy<Value = Palette> {
        vec(any::<[u8; 4]>(), 1..=MAX_COLORS).prop_map(|colors| {
            let colors = colors
                .into_iter()
                .map(|[r, g, b, a]| Rgba8::new(r, g, b, a))
                .collect();
            Palette::new(colors).unwrap()
        })
    }

    fn opaque_palette() -> impl Strategy<Value = Palette> {
        vec(any::<[u8; 3]>(), 1..=MAX_COLORS).prop_map(|colors| {
            let colors = colors
                .into_iter()
                .map(|[r, g, b]| Rgba8::opaque(r, g, b))
                .collect();
            Palette::new(colors).unwrap()
        })
    }

    /// Text that is often close to a valid palette file, so the parsers get past the header.
    fn palette_like_text() -> impl Strategy<Value = String> {
        let prefix = prop_oneof![
            Just(""),
            Just("GIMP Palette\n"),
            Just("GIMP Palette\nChannels: RGBA\n"),
            Just("JASC-PAL\r\n0100\r\n"),
            Just("JASC-PAL\n0100\n3\n"),
        ];
        (prefix, "[0-9a-fA-F# \t\r\n:]{0,64}", any::<String>())
            .prop_map(|(prefix, body, tail)| format!("{prefix}{body}{tail}"))
    }

    proptest! {
        #[test]
        fn hex_round_trip_keeps_any_palette(palette in any_palette()) {
            prop_assert_eq!(read_hex(&write_hex(&palette)), Ok(palette.clone()));
            prop_assert_eq!(read(&write_hex(&palette)), Ok(palette));
        }

        #[test]
        fn gpl_round_trip_keeps_any_palette(palette in any_palette(), name in any::<String>()) {
            let text = write_gpl(&palette, &name);
            prop_assert_eq!(read_gpl(&text), Ok(palette.clone()));
            prop_assert_eq!(read(&text), Ok(palette));
        }

        #[test]
        fn pal_round_trip_keeps_opaque_palettes(palette in opaque_palette()) {
            let text = write_pal(&palette).unwrap();
            prop_assert_eq!(read_pal(&text), Ok(palette.clone()));
            prop_assert_eq!(read(&text), Ok(palette));
        }

        #[test]
        fn readers_never_panic(text in prop_oneof![any::<String>(), palette_like_text()]) {
            let _ = read(&text);
            let _ = read_hex(&text);
            let _ = read_gpl(&text);
            let _ = read_pal(&text);
        }
    }
}
