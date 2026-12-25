//! Reading and writing files: PNG images, palette files and `.octo` documents, chosen by
//! extension.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use octobit_core::octo::{self, OctoError, ReadOptions};
use octobit_core::{
    Document, IndexedBuffer, Palette, PixelFormat, Place, Rect, RgbaBuffer, palette_file, png,
};

use unicode_normalization::UnicodeNormalization;

use crate::error::{CliError, io_reason};

/// Largest PNG file read, in bytes. The decoder also rejects images above 64 Mi pixels.
const MAX_PNG_BYTES: u64 = 1 << 30;
/// Largest palette file read, in bytes. A palette holds at most 256 colors.
const MAX_PALETTE_BYTES: u64 = 1 << 20;
/// Largest `.octo` file read, in bytes. The reader has its own limits on what it allocates.
const MAX_OCTO_BYTES: u64 = 1 << 30;

/// A file format, from the file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `.png`.
    Png,
    /// A palette file: `.hex`, `.gpl` or `.pal`.
    Palette(PaletteKind),
    /// `.gif`.
    Gif,
    /// `.json`.
    Json,
    /// `.octo`, version 1 or 2.
    Octo,
    /// Any other extension, or none.
    Other,
}

/// A palette file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteKind {
    /// Lospec `.hex`.
    Hex,
    /// GIMP `.gpl`.
    Gpl,
    /// JASC `.pal`.
    Pal,
}

/// Returns the format of `path` from its extension, ignoring case.
pub fn kind(path: &Path) -> Kind {
    let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
        return Kind::Other;
    };
    match extension.to_ascii_lowercase().as_str() {
        "png" => Kind::Png,
        "hex" => Kind::Palette(PaletteKind::Hex),
        "gpl" => Kind::Palette(PaletteKind::Gpl),
        "pal" => Kind::Palette(PaletteKind::Pal),
        "gif" => Kind::Gif,
        "json" => Kind::Json,
        "octo" => Kind::Octo,
        _ => Kind::Other,
    }
}

/// The error for a file whose extension does not fit, with the extensions that do.
pub fn wrong_extension(path: &Path, expected: &str) -> CliError {
    CliError::file(path, format!("unsupported file type, expected {expected}"))
}

/// Checks that `path` is a PNG file by its extension.
pub fn expect_png(path: &Path) -> Result<(), CliError> {
    match kind(path) {
        Kind::Png => Ok(()),
        _ => Err(wrong_extension(path, ".png")),
    }
}

/// Reads at most `limit` bytes of a file, and fails if it is larger.
fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, CliError> {
    let file = File::open(path).map_err(|e| CliError::read(path, &e))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::read(path, &e))?;
    if bytes.len() as u64 > limit {
        return Err(CliError::file(
            path,
            format!("the file is larger than {limit} bytes"),
        ));
    }
    Ok(bytes)
}

/// Writes `bytes` to `path` as [`write_all`] does.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    write_all(&[(path, bytes)])
}

/// Writes every file or none, and never leaves one half written: the bytes go to a new file in
/// the same folder as each path, and only when all of them are on disk do they replace the
/// paths. If a file cannot be written, for example on a full disk or into a missing folder,
/// every path stays as it was and the new files are removed. Only a replacement that fails
/// after another one succeeded, which the checks before make unlikely, leaves some files
/// written.
///
/// A symbolic link is followed, so the file it points to is replaced. An existing file keeps
/// its permissions, but it is refused if it cannot be opened for writing, as a read-only file
/// cannot. The replacement is a new file: it breaks hard links to the old one and does not
/// keep its owner or extended attributes.
///
/// Two paths that lead to one file are an error, because one would replace the other.
///
/// A signal, such as SIGTERM, or SIGXFSZ from a file size limit, ends the process with no
/// message and can leave the new `.octo-*.tmp` files behind, because it cannot be caught
/// without `unsafe` code. While they are written, the paths stay as they were.
pub fn write_all(files: &[(&Path, &[u8])]) -> Result<(), CliError> {
    let mut targets = HashMap::new();
    for (path, _) in files {
        if let Some(first) = targets.insert(file_key(path)?, path) {
            let reason = format!("is the same file as {}", first.display());
            return Err(CliError::file(path, reason));
        }
    }
    let mut ready = Vec::new();
    let result = files
        .iter()
        .zip(0..)
        .try_for_each(|(&(path, bytes), number)| {
            prepare(path, bytes, number, &mut ready).map_err(|e| CliError::write(path, &e))
        })
        .and_then(|()| {
            ready.iter().try_for_each(|new| {
                fs::rename(&new.temp, &new.target).map_err(|e| CliError::write(new.path, &e))
            })
        });
    if result.is_err() {
        for new in &ready {
            // Only a leftover now, or already renamed; a failure to remove it changes nothing.
            let _ = fs::remove_file(&new.temp);
        }
    }
    result
}

/// A file with its new bytes on disk, ready to replace the old one.
struct Ready<'a> {
    /// The path as given, for errors.
    path: &'a Path,
    /// The new file.
    temp: PathBuf,
    /// The file to replace: `path`, or the file it links to.
    target: PathBuf,
}

/// Writes `bytes` to a new file next to `path` and adds it to `ready`, also when the write
/// fails, so that the caller can remove it. `number` makes its name differ from the others.
fn prepare<'a>(
    path: &'a Path,
    bytes: &[u8],
    number: u32,
    ready: &mut Vec<Ready<'a>>,
) -> io::Result<()> {
    // Only the replacement would notice the separator, after other files are replaced.
    if path.to_string_lossy().ends_with(std::path::is_separator) {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    let target = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    check_writable(&target)?;
    let (temp, file) = create_temp(&target, number)?;
    ready.push(Ready {
        path,
        temp,
        target: target.clone(),
    });
    fill(file, &target, bytes)
}

/// Fails if `target` is a folder or an existing file that cannot be opened for writing, for
/// example a read-only one. The rename would replace that file anyway, which a plain write
/// would not.
fn check_writable(target: &Path) -> io::Result<()> {
    match fs::metadata(target) {
        Ok(metadata) if metadata.is_dir() => Err(io::ErrorKind::IsADirectory.into()),
        // Opening without truncating changes nothing. Only regular files are opened,
        // because opening a FIFO for writing waits for a reader.
        Ok(metadata) if metadata.is_file() => OpenOptions::new().write(true).open(target).map(drop),
        _ => Ok(()),
    }
}

/// Creates a new file next to `target` that no other file has, with the first free number
/// from `number` on in its name. The name does not depend on the name of `target`, so a
/// target name near the system's length limit still works.
fn create_temp(target: &Path, number: u32) -> io::Result<(PathBuf, File)> {
    let dir = target.parent().unwrap_or(Path::new(""));
    let mut attempt = 0u32;
    loop {
        let number = u64::from(number) + u64::from(attempt);
        let temp = dir.join(format!(".octo-{}-{number}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Fails if two of `outputs`, pairs of an output path and its input, are the same file, also
/// through links and on a disk that ignores case or how accents are encoded. The check is the
/// same on every system, so a command that works on one does not lose files on another. Also
/// fails if one is a folder that another one needs, or the file of another input, which may
/// not be read yet.
pub fn check_collisions<'a>(
    outputs: impl IntoIterator<Item = (&'a Path, &'a Path)>,
) -> Result<(), CliError> {
    let mut outputs = outputs
        .into_iter()
        .map(|(output, input)| Ok((file_key(output)?, output, input)))
        .collect::<Result<Vec<(OsString, &Path, &Path)>, CliError>>()?;
    outputs.sort();
    for pair in outputs.windows(2) {
        if let [(a_key, a, first), (b_key, b, second)] = pair
            && a_key == b_key
        {
            let (first, second) = (first.display(), second.display());
            let reason = if a == b {
                format!("{first} and {second} would both be written here")
            } else {
                let systems = match resolved(a).ok() == resolved(b).ok() {
                    true => "",
                    false => " on some systems",
                };
                format!(
                    "{first} would be written here and {second} to {}, which is the same \
                     file{systems}; rename one or use another folder",
                    b.display()
                )
            };
            return Err(CliError::file(a, reason));
        }
    }
    let inputs = outputs
        .iter()
        .map(|&(_, _, input)| Ok((file_key(input)?, input)))
        .collect::<Result<HashMap<OsString, &Path>, CliError>>()?;
    let files: HashMap<&Path, (&Path, &Path)> = outputs
        .iter()
        .map(|(key, output, input)| (Path::new(key), (*output, *input)))
        .collect();
    for (key, output, input) in &outputs {
        if let Some(other) = inputs.get(key)
            && file_key(input)? != *key
        {
            let (input, other) = (input.display(), other.display());
            let reason = format!(
                "{input} would be written here and replace the input {other}; use another folder"
            );
            return Err(CliError::file(output, reason));
        }
        let mut folders = Path::new(key).ancestors().skip(1);
        if let Some((folder, first)) = folders.find_map(|folder| files.get(folder)) {
            let reason = format!(
                "{} would be written here, but {} needs a folder of this name; rename one",
                first.display(),
                input.display()
            );
            return Err(CliError::file(folder, reason));
        }
    }
    Ok(())
}

/// Fails if one of `outputs` is the file of one of `inputs`, which it would replace.
pub fn check_inputs<'a>(
    outputs: impl IntoIterator<Item = &'a Path>,
    inputs: impl IntoIterator<Item = &'a Path>,
) -> Result<(), CliError> {
    let inputs = inputs
        .into_iter()
        .map(file_key)
        .collect::<Result<HashSet<OsString>, CliError>>()?;
    for output in outputs {
        if inputs.contains(&file_key(output)?) {
            let reason = "is an input too and would be replaced; use another name or folder";
            return Err(CliError::file(output, reason));
        }
    }
    Ok(())
}

/// A key that is equal for two paths of one file, also when it does not exist yet.
fn file_key(path: &Path) -> Result<OsString, CliError> {
    let resolved = resolved(path).map_err(|e| CliError::file(path, io_reason(&e)))?;
    Ok(folded(&resolved))
}

/// The path without links, `.` and `..`, also where it does not exist yet: a link to a missing
/// file or folder counts as that one, because a write can create it later.
///
/// Fails if a part cannot be looked at for a reason that a write may not run into, such as a
/// path that is too long only as an absolute one.
fn resolved(path: &Path) -> io::Result<PathBuf> {
    // Windows leaves out `..`, and dots and spaces at the end of a name, before it looks at
    // links; other systems follow the links first.
    let path = match cfg!(windows) {
        true => &std::path::absolute(path)?,
        false => path,
    };
    let mut found = fs::canonicalize(".").unwrap_or_default();
    // The parts still to walk, the next one last.
    let mut rest: Vec<OsString> = parts(path);
    let mut links = 0;
    while let Some(part) = rest.pop() {
        if part == ".." {
            found.pop();
            continue;
        }
        found.push(&part);
        // A write fails on a circle of links, so what is left of one does not matter.
        if links < MAX_LINKS && is_link(&found)? {
            let target = fs::read_link(&found)?;
            links += 1;
            found.pop();
            rest.extend(parts(&target));
        }
    }
    // One folder can still have several names, such as short ones on Windows.
    for folder in found.ancestors() {
        if let (Ok(real), Ok(end)) = (fs::canonicalize(folder), found.strip_prefix(folder)) {
            return Ok(real.components().chain(end.components()).collect());
        }
    }
    Ok(found)
}

/// Whether `path` is a link. What does not exist or may not be looked at is none, because a
/// write cannot follow it either.
fn is_link(path: &Path) -> io::Result<bool> {
    use io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_symlink()),
        Err(error) if matches!(error.kind(), NotFound | NotADirectory | PermissionDenied) => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// How many links [`resolved`] follows in one path, as many as Linux.
const MAX_LINKS: u32 = 40;

/// The parts of a path without `.`, the last one first. The root is a part too, and pushing it
/// onto a path replaces that path.
fn parts(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter(|part| *part != Component::CurDir)
        .map(|part| part.as_os_str().to_owned())
        .collect()
}

/// A path in a form that is equal for two names that macOS or Windows takes for one: without
/// case, and with accents split from their letters. Upper case joins letters that lower case
/// alone keeps apart, such as the long s and s. In a name that is not Unicode, only ASCII
/// letters lose their case.
fn folded(path: &Path) -> OsString {
    match path.to_str() {
        Some(text) => {
            let split: String = text.nfd().collect();
            let folded = split.to_lowercase().to_uppercase().to_lowercase();
            folded.nfd().collect::<String>().into()
        }
        None => path.as_os_str().to_ascii_lowercase(),
    }
}

/// Writes `bytes` into `file`, gives it the permissions `target` has, if it exists, and
/// flushes it to disk.
fn fill(mut file: File, target: &Path, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    if let Ok(metadata) = fs::metadata(target) {
        // Best effort: some systems, WASI for one, have no permissions to copy, and the
        // bytes matter more than the mode.
        let _ = file.set_permissions(metadata.permissions());
    }
    file.sync_all()
}

/// A decoded PNG: its RGBA pixels, and for an indexed PNG also its indices and palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The pixels as RGBA, for every PNG.
    pub rgba: RgbaBuffer,
    /// The indices and palette of an indexed PNG.
    pub indexed: Option<(IndexedBuffer, Palette)>,
}

impl Image {
    /// An RGBA image.
    pub fn rgba(rgba: RgbaBuffer) -> Image {
        Image {
            rgba,
            indexed: None,
        }
    }

    /// An indexed image. Every index must be in the palette.
    pub fn indexed(pixels: IndexedBuffer, palette: Palette) -> Result<Image, String> {
        let rgba = expand(&pixels, &palette)?;
        Ok(Image {
            rgba,
            indexed: Some((pixels, palette)),
        })
    }
}

/// Turns indices into RGBA through `palette`. Fails on an index outside the palette.
pub fn expand(pixels: &IndexedBuffer, palette: &Palette) -> Result<RgbaBuffer, String> {
    let colors = palette.colors();
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(pixels.pixels().len().saturating_mul(4))
        .map_err(|_| "the image does not fit in memory".to_string())?;
    for &index in pixels.pixels() {
        let color = colors
            .get(usize::from(index))
            .ok_or_else(|| format!("index {index} is outside the palette"))?;
        bytes.extend_from_slice(&[color.r, color.g, color.b, color.a]);
    }
    RgbaBuffer::from_bytes(pixels.width(), pixels.height(), bytes).map_err(|e| e.to_string())
}

/// Reads and decodes a PNG file. Indexed PNGs keep their indices and palette.
pub fn read_png(path: &Path) -> Result<Image, CliError> {
    expect_png(path)?;
    let bytes = read_limited(path, MAX_PNG_BYTES)?;
    decode_png(&bytes).map_err(|reason| CliError::file(path, reason))
}

/// Decodes a PNG. The reason of an error is ready to print.
fn decode_png(bytes: &[u8]) -> Result<Image, String> {
    match png::decode_indexed(bytes) {
        Ok((pixels, palette)) => Image::indexed(pixels, palette),
        Err(png::PngError::NotIndexed) => png::decode_rgba(bytes)
            .map(Image::rgba)
            .map_err(|e| e.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// Reads a palette file in the format its extension names.
pub fn read_palette(path: &Path) -> Result<Palette, CliError> {
    let Kind::Palette(format) = kind(path) else {
        return Err(wrong_extension(path, ".hex, .gpl or .pal"));
    };
    let bytes = read_limited(path, MAX_PALETTE_BYTES)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| CliError::file(path, "the palette file is not UTF-8 text"))?;
    let palette = match format {
        PaletteKind::Hex => palette_file::read_hex(&text),
        PaletteKind::Gpl => palette_file::read_gpl(&text),
        PaletteKind::Pal => palette_file::read_pal(&text),
    };
    palette.map_err(|e| CliError::file(path, e))
}

/// Encodes a palette file in the format the extension of `path` names. A `.gpl` file gets
/// `name`.
pub fn encode_palette(path: &Path, palette: &Palette, name: &str) -> Result<Vec<u8>, CliError> {
    let Kind::Palette(format) = kind(path) else {
        return Err(wrong_extension(path, ".hex, .gpl or .pal"));
    };
    let text = match format {
        PaletteKind::Hex => palette_file::write_hex(palette),
        PaletteKind::Gpl => palette_file::write_gpl(palette, name),
        PaletteKind::Pal => {
            palette_file::write_pal(palette).map_err(|e| CliError::file(path, e))?
        }
    };
    Ok(text.into_bytes())
}

/// Encodes an image as PNG for `path`: indexed if it has a palette, RGBA otherwise.
pub fn encode_png(path: &Path, image: &Image) -> Result<Vec<u8>, CliError> {
    expect_png(path)?;
    match &image.indexed {
        Some((pixels, palette)) => png::encode_indexed(pixels, palette),
        None => png::encode_rgba(&image.rgba),
    }
    .map_err(|e| CliError::file(path, e))
}

/// Encodes an image as PNG and writes it.
pub fn write_png(path: &Path, image: &Image) -> Result<(), CliError> {
    write(path, &encode_png(path, image)?)
}

/// Reads an `.octo` file of version 1 or 2, with what version 2 keeps next to the document.
/// Version 2 files are drafts until the format is frozen, and open only with `allow_draft`.
pub fn read_octo(path: &Path, allow_draft: bool) -> Result<(Document, octo::Info), CliError> {
    if kind(path) != Kind::Octo {
        return Err(wrong_extension(path, ".octo"));
    }
    let bytes = read_limited(path, MAX_OCTO_BYTES)?;
    let mut options = ReadOptions::default();
    options.allow_draft = allow_draft;
    match octo::read(&bytes, &options) {
        Ok(file) => Ok(file.into_parts()),
        Err(OctoError::Draft) => Err(CliError::file(
            path,
            "the file is a draft of .octo version 2, which opens only with --allow-draft",
        )),
        Err(error) => Err(CliError::file(path, error)),
    }
}

/// The composite of one frame of a document.
pub fn composite(path: &Path, doc: &Document, frame: usize) -> Result<RgbaBuffer, CliError> {
    let whole = Rect {
        x: 0,
        y: 0,
        width: doc.width(),
        height: doc.height(),
    };
    doc.composite(frame, whole)
        .map_err(|e| CliError::file(path, e))
}

/// The composite of every frame of a document, with its duration in milliseconds.
pub fn frames(path: &Path, doc: &Document) -> Result<Vec<(RgbaBuffer, u32)>, CliError> {
    (0..doc.frame_count())
        .map(|frame| {
            // Every frame below the frame count has a duration.
            let duration = doc.frame_duration(frame).unwrap_or_default();
            Ok((composite(path, doc, frame)?, duration))
        })
        .collect()
}

/// A document with one layer, named `name`, that holds the image: an indexed layer with the
/// PNG's palette for an indexed image, an RGBA layer otherwise. The transparent index is the
/// first palette color with alpha 0, if there is one.
pub fn document(image: &Image, name: &str) -> Result<Document, String> {
    let (width, height) = (image.rgba.width(), image.rgba.height());
    let whole = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let fail = |e: octobit_core::DocumentError| e.to_string();
    match &image.indexed {
        Some((pixels, palette)) => {
            let transparent = palette.colors().iter().position(|c| c.a == 0);
            // A palette holds at most 256 colors, so a position fits in `u8`.
            let transparent = transparent.and_then(|i| u8::try_from(i).ok());
            let mut doc = Document::with_palette(width, height, palette.clone(), transparent)
                .map_err(fail)?;
            let layer = doc
                .add_layer(name, Place::Top, PixelFormat::Indexed)
                .map_err(fail)?;
            doc.write_indexed(layer, 0, whole, pixels.pixels(), None)
                .map_err(fail)?;
            doc.clear_history();
            Ok(doc)
        }
        None => {
            let mut doc = Document::new(width, height).map_err(fail)?;
            doc.set_color_mode(PixelFormat::Rgba);
            let layer = doc
                .add_layer(name, Place::Top, PixelFormat::Rgba)
                .map_err(fail)?;
            doc.write_rgba(layer, 0, whole, image.rgba.as_bytes(), None)
                .map_err(fail)?;
            doc.clear_history();
            Ok(doc)
        }
    }
}

/// Encodes a document as `.octo` version 2 for `path`.
pub fn encode_octo(path: &Path, doc: &Document, info: &octo::Info) -> Result<Vec<u8>, CliError> {
    if kind(path) != Kind::Octo {
        return Err(wrong_extension(path, ".octo"));
    }
    octo::write(doc, info).map_err(|e| CliError::file(path, e))
}

/// The name of a file without its directory and extension, for example `hero` for
/// `art/hero.png`, as text for names inside files. Empty if there is none.
pub fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The file name `stem` + `suffix` + `.` + `extension`, built from the bytes of `stem` and
/// `extension`, so a name that is not UTF-8 stays as it is.
pub fn file_name(stem: &OsStr, suffix: &str, extension: &OsStr) -> OsString {
    let mut name = stem.to_os_string();
    name.push(suffix);
    name.push(".");
    name.push(extension);
    name
}

#[cfg(test)]
mod tests {
    use octobit_core::Rgba8;

    use super::*;

    #[test]
    fn kinds_come_from_the_extension_in_any_case() {
        assert_eq!(kind(Path::new("a/b.PNG")), Kind::Png);
        assert_eq!(kind(Path::new("p.Hex")), Kind::Palette(PaletteKind::Hex));
        assert_eq!(kind(Path::new("p.gpl")), Kind::Palette(PaletteKind::Gpl));
        assert_eq!(kind(Path::new("p.pal")), Kind::Palette(PaletteKind::Pal));
        assert_eq!(kind(Path::new("a.gif")), Kind::Gif);
        assert_eq!(kind(Path::new("a.json")), Kind::Json);
        assert_eq!(kind(Path::new("a.octo")), Kind::Octo);
        assert_eq!(kind(Path::new("a.bmp")), Kind::Other);
        assert_eq!(kind(Path::new("png")), Kind::Other);
    }

    #[test]
    fn wrong_extensions_name_the_expected_ones() {
        assert_eq!(
            expect_png(Path::new("a.bmp")).unwrap_err().to_string(),
            "a.bmp: unsupported file type, expected .png"
        );
    }

    #[test]
    fn documents_keep_the_png_palette_and_transparent_index() {
        let palette = Palette::new(vec![
            Rgba8::opaque(1, 2, 3),
            Rgba8::TRANSPARENT,
            Rgba8::opaque(9, 8, 7),
        ])
        .unwrap();
        let mut pixels = IndexedBuffer::new(2, 2, 1).unwrap();
        pixels.set(0, 0, 0).unwrap();
        pixels.set(1, 1, 2).unwrap();
        let image = Image::indexed(pixels.clone(), palette.clone()).unwrap();
        let doc = document(&image, "sprite").unwrap();
        assert_eq!(
            (doc.palette(), doc.transparent_index()),
            (&palette, Some(1))
        );
        let layer = doc.roots()[0];
        assert_eq!(doc.layer(layer).unwrap().name(), "sprite");
        let whole = Rect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        };
        assert_eq!(doc.read_indexed(layer, 0, whole).unwrap(), pixels);
        assert_eq!(doc.composite(0, whole).unwrap(), image.rgba);
        assert!(!doc.can_undo());

        let rgba = RgbaBuffer::new(3, 1, Rgba8::new(4, 5, 6, 7)).unwrap();
        let doc = document(&Image::rgba(rgba.clone()), "").unwrap();
        assert_eq!(doc.color_mode(), PixelFormat::Rgba);
        let whole = Rect {
            x: 0,
            y: 0,
            width: 3,
            height: 1,
        };
        assert_eq!(doc.read_rgba(doc.roots()[0], 0, whole).unwrap(), rgba);
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn write_replaces_the_file_and_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("octo-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        write(&path, b"one").unwrap();
        write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.png"]);

        // A folder in the way: the rename fails and the new file is removed.
        let blocked = dir.join("b.png");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("x"), b"").unwrap();
        assert!(write(&blocked, b"three").is_err());
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["a.png", "b.png"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn write_handles_names_near_the_length_limit() {
        let dir = std::env::temp_dir().join(format!("octo-long-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 250 bytes, below the usual limit of 255; the temporary name is short.
        let path = dir.join(format!("{}.png", "a".repeat(246)));
        write(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn write_refuses_read_only_files() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("octo-read-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        fs::write(&path, b"one").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        // Root writes to read-only files too, so there is nothing to test.
        if OpenOptions::new().write(true).open(&path).is_err() {
            assert_eq!(
                write(&path, b"two").unwrap_err(),
                CliError::write(&path, &io::Error::from(io::ErrorKind::PermissionDenied))
            );
            assert_eq!(fs::read(&path).unwrap(), b"one");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolved_paths_may_end_in_folders_that_do_not_exist() {
        let here = fs::canonicalize(".").unwrap();
        for (path, expected) in [
            ("", ""),
            (".", ""),
            ("src", "src"),
            ("src/../src/files.rs", "src/files.rs"),
            ("none.png", "none.png"),
            ("./src/none/a/hero.png", "src/none/a/hero.png"),
            ("src/none/../a/./hero.png", "src/a/hero.png"),
        ] {
            assert_eq!(
                resolved(Path::new(path)).unwrap(),
                here.join(expected),
                "{path}"
            );
        }
        let outside = here.join("none/hero.png");
        assert_eq!(resolved(&outside).unwrap(), outside);
    }

    #[test]
    fn folded_paths_join_names_that_some_disks_join() {
        let same = |a: &str, b: &str| folded(Path::new(a)) == folded(Path::new(b));
        for (a, b) in [
            ("out/hero.png", "OUT/Hero.PNG"),
            ("\u{f3}", "O\u{301}"),
            ("\u{df}", "SS"),
            ("\u{df}", "\u{1e9e}"),
            ("\u{17f}", "s"),
            ("\u{3c2}", "\u{3c3}"),
            ("\u{212b}", "a\u{30a}"),
            ("\u{fb01}", "FI"),
            ("\u{130}", "i\u{307}"),
            ("\u{1fb3}", "\u{391}\u{399}"),
        ] {
            assert!(same(a, b), "{a} {b}");
        }
        for (a, b) in [
            ("a", "b"),
            ("o", "\u{f3}"),
            ("l", "\u{142}"),
            ("a/b", "a_b"),
        ] {
            assert!(!same(a, b), "{a} {b}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn folded_paths_keep_names_that_are_not_utf8_apart() {
        use std::os::unix::ffi::OsStrExt;
        let key = |bytes: &[u8]| folded(Path::new(OsStr::from_bytes(bytes)));
        assert_eq!(key(b"A\xff"), key(b"a\xff"));
        assert_ne!(key(b"a\xff"), key(b"a\xfe"));
    }

    #[test]
    fn collisions_name_both_inputs() {
        let check = |outputs: &[(&'static str, &'static str)]| {
            check_collisions(outputs.iter().map(|&(o, i)| (Path::new(o), Path::new(i))))
                .map_err(|e| e.to_string())
        };
        assert_eq!(
            check(&[("o/x.png", "a/x.png"), ("o/y.png", "b/y.png")]),
            Ok(())
        );
        assert_eq!(
            check(&[("o/x.png", "b/x.png"), ("o/x.png", "a/x.png")]).unwrap_err(),
            "o/x.png: a/x.png and b/x.png would both be written here"
        );
        assert_eq!(
            check(&[
                ("o/x.png", "a/x.png"),
                ("o/y.png", "y"),
                ("o/X.png", "b/X.png")
            ])
            .unwrap_err(),
            "o/X.png: b/X.png would be written here and a/x.png to o/x.png, which is the same \
             file on some systems; rename one or use another folder"
        );
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn write_all_writes_every_file_or_none() {
        let dir = std::env::temp_dir().join(format!("octo-write-all-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // More files than one name has numbers to try.
        let paths: Vec<PathBuf> = (0..150).map(|i| dir.join(format!("{i}.png"))).collect();
        let with = |bytes: &'static [u8]| paths.iter().map(move |p| (p.as_path(), bytes));
        write_all(&with(b"one").collect::<Vec<_>>()).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 150);

        let missing = dir.join("missing/x.png");
        let files: Vec<_> = with(b"two")
            .chain([(missing.as_path(), &b"two"[..])])
            .collect();
        assert_eq!(
            write_all(&files).unwrap_err(),
            CliError::write(&missing, &io::Error::from(io::ErrorKind::NotFound))
        );
        assert!(paths.iter().all(|p| fs::read(p).unwrap() == b"one"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 150);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn file_names_keep_bytes_that_are_not_utf8() {
        use std::os::unix::ffi::OsStrExt;

        let name = file_name(OsStr::from_bytes(b"n\xff"), "-2", OsStr::new("hex"));
        assert_eq!(name.as_bytes(), b"n\xff-2.hex");
    }

    #[test]
    fn file_names_join_stem_suffix_and_extension() {
        assert_eq!(
            file_name(OsStr::new("hero"), "", OsStr::new("gpl")),
            OsStr::new("hero.gpl")
        );
    }

    #[test]
    fn decode_keeps_indices_and_expands_them() {
        let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(9, 8, 7)]).unwrap();
        let mut pixels = IndexedBuffer::new(2, 1, 0).unwrap();
        pixels.set(1, 0, 1).unwrap();
        let bytes = png::encode_indexed(&pixels, &palette).unwrap();

        let image = decode_png(&bytes).unwrap();
        assert_eq!(image.indexed, Some((pixels, palette)));
        assert_eq!(image.rgba.as_bytes(), [0, 0, 0, 0, 9, 8, 7, 255]);
    }

    #[test]
    fn decode_reads_rgba_and_rejects_garbage() {
        let rgba = RgbaBuffer::new(1, 1, Rgba8::new(1, 2, 3, 4)).unwrap();
        let image = decode_png(&png::encode_rgba(&rgba).unwrap()).unwrap();
        assert_eq!((image.rgba, image.indexed), (rgba, None));

        let error = decode_png(b"not a png").unwrap_err();
        assert!(error.starts_with("PNG codec error"), "{error}");
    }

    #[test]
    fn expand_rejects_indices_outside_the_palette() {
        let palette = Palette::new(vec![Rgba8::TRANSPARENT]).unwrap();
        let pixels = IndexedBuffer::new(1, 1, 3).unwrap();
        assert_eq!(
            expand(&pixels, &palette).unwrap_err(),
            "index 3 is outside the palette"
        );
    }

    #[test]
    fn stem_drops_folder_and_extension() {
        assert_eq!(stem(Path::new("art/hero.png")), "hero");
        assert_eq!(stem(Path::new("")), "");
    }
}
