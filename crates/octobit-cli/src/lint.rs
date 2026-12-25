//! `octo lint`: run the lint rules on PNG files, report the findings and optionally fix them.

use std::borrow::Cow;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use octobit_core::{BufferError, IndexedBuffer, Palette, PixelChange, Rgba8, RgbaBuffer};
use octobit_lint::{self as lint, Finding, PaletteFinding, Rule};

use crate::cli::{Format, LintArgs, RuleName};
use crate::colors::{index_image, too_many_colors};
use crate::error::CliError;
use crate::files::{self, Image, Kind};
use crate::report;

/// How a command ended, for the exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Done, and lint found nothing.
    Clean,
    /// Lint found something.
    Findings,
    /// Some files failed; their errors are printed and the others are reported.
    Failed,
}

/// Where a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// A pixel, 0-based from the top left.
    Pixel {
        /// Row, first so that pixels sort in row-major order.
        y: u32,
        /// Column.
        x: u32,
    },
    /// A palette color, or a pair of them.
    Palette {
        /// The palette index, the lower one for a pair.
        index: u8,
        /// The higher index of a pair.
        other: Option<u8>,
    },
}

/// One finding, ready to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The rule.
    pub rule: Rule,
    /// Where.
    pub place: Place,
    /// What is wrong, in a few words.
    pub message: String,
}

/// The findings of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReport {
    /// The file as given or found.
    pub path: PathBuf,
    /// The findings, sorted by place and then rule id.
    pub items: Vec<Item>,
}

/// What the rules need to know besides the image.
#[derive(Debug, Clone, Copy)]
struct Config<'a> {
    /// The enabled rules.
    rules: &'a [RuleName],
    /// The palette from `--palette`.
    palette: Option<&'a Palette>,
    /// The OKLab distance for near duplicates.
    distance: f32,
}

impl Config<'_> {
    fn has(&self, rule: RuleName) -> bool {
        self.rules.contains(&rule)
    }
}

/// The rules that index an RGBA image by exact color, so they need at most 256 colors.
const INDEX_RULES: [RuleName; 2] = [RuleName::OrphanPixel, RuleName::DoublePixel];

/// A PNG to check, and its path below the folder argument it was found in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Input {
    path: PathBuf,
    relative: PathBuf,
}

/// Runs `octo lint`. With `--format sarif` or `json`, an error that stops the whole run still
/// prints a document on stdout, so a CI step that reads it gets the error and not an empty
/// file.
pub fn run(args: &LintArgs) -> Result<Outcome, CliError> {
    let rules = selected_rules(&args.rules);
    let (output, outcome) = match check(args, &rules) {
        Ok(done) => done,
        Err(error) => {
            let document = match args.format {
                Format::Sarif => report::sarif(&[], &rules, std::slice::from_ref(&error)),
                Format::Json => report::json_error(&error),
                Format::Text | Format::Github => return Err(error),
            };
            // The error matters more than a failure to print the document.
            let _ = print(&document);
            return Err(error);
        }
    };
    print(&output)?;
    Ok(outcome)
}

/// Checks the files and returns the report in the chosen format with the outcome. Errors in
/// single files are printed and reported; the error returned stops the whole run.
fn check(args: &LintArgs, rules: &[RuleName]) -> Result<(String, Outcome), CliError> {
    let palette = args
        .palette
        .as_deref()
        .map(files::read_palette)
        .transpose()?;
    let config = Config {
        rules,
        palette: palette.as_ref(),
        distance: args.near_duplicate_distance,
    };
    let (inputs, mut errors) = collect(&args.paths, &args.exclude)?;
    for error in &errors {
        crate::report_error(error);
    }
    if inputs.is_empty() {
        return Err(CliError::usage("no PNG files found"));
    }
    if let Some(out) = &args.out_dir {
        check_out_paths(&inputs, out)?;
    }

    let mut reports = Vec::new();
    for input in inputs {
        let target = args.fix.then(|| {
            args.out_dir
                .as_ref()
                .map_or_else(|| input.path.clone(), |dir| dir.join(&input.relative))
        });
        let result = files::read_png(&input.path)
            .and_then(|image| check_file(&input.path, image, &config, target.as_deref()));
        match result {
            Ok(report) => reports.push(report),
            Err(error) => {
                crate::report_error(&error);
                errors.push(error);
            }
        }
    }
    if let (Some(path), Some(palette)) = (&args.palette, &palette)
        && config.has(RuleName::NearDuplicateColor)
    {
        let items = lint::near_duplicate_colors(palette, config.distance)
            .map_err(|error| CliError::file(path, error))?
            .iter()
            .map(|finding| palette_item(finding, palette))
            .collect();
        reports.push(FileReport {
            path: path.clone(),
            items,
        });
    }
    reports.sort_by(|a, b| a.path.cmp(&b.path));

    let output = match args.format {
        Format::Text => report::text(&reports),
        Format::Json => report::json(&reports),
        Format::Sarif => report::sarif(&reports, rules, &errors),
        Format::Github => report::github(&reports),
    };
    let outcome = if !errors.is_empty() {
        Outcome::Failed
    } else if reports.iter().any(|r| !r.items.is_empty()) {
        Outcome::Findings
    } else {
        Outcome::Clean
    };
    Ok((output, outcome))
}

/// Writes the report to stdout. A reader that went away, as `head` does, is not an error:
/// the exit code still tells how the run went.
fn print(output: &str) -> Result<(), CliError> {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(output.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            Err(CliError::write(Path::new("<stdout>"), &error))
        }
        _ => Ok(()),
    }
}

/// The rules to run, in the order of [`RuleName::ALL`]: all of them if none are named.
fn selected_rules(named: &[RuleName]) -> Vec<RuleName> {
    RuleName::ALL
        .into_iter()
        .filter(|rule| named.is_empty() || named.contains(rule))
        .collect()
}

/// Lints one image, and with `fix_target` fixes it first and writes it there if it changed.
/// Returns the findings that are left.
fn check_file(
    path: &Path,
    image: Image,
    config: &Config<'_>,
    fix_target: Option<&Path>,
) -> Result<FileReport, CliError> {
    let fail = |reason: String| CliError::file(path, reason);
    let image = match fix_target {
        None => image,
        Some(target) => {
            let (fixed, changed) = fix_image(image, config).map_err(fail)?;
            if changed {
                if let Some(dir) = target.parent().filter(|d| !d.as_os_str().is_empty()) {
                    fs::create_dir_all(dir).map_err(|e| CliError::write(dir, &e))?;
                }
                files::write_png(target, &fixed)?;
            }
            fixed
        }
    };
    let items = lint_image(&image, config).map_err(fail)?;
    Ok(FileReport {
        path: path.to_path_buf(),
        items,
    })
}

/// Runs the enabled rules on one image. The error is a reason ready to print.
fn lint_image(image: &Image, config: &Config<'_>) -> Result<Vec<Item>, String> {
    let rgba = &image.rgba;
    let mut items = Vec::new();
    if config.has(RuleName::OrphanPixel) || config.has(RuleName::DoublePixel) {
        let indexed = indices(image, config)?;
        if config.has(RuleName::OrphanPixel) {
            items.extend(pixel_items(
                &lint::orphan_pixels(&indexed).map_err(reason)?,
                rgba,
            ));
        }
        if config.has(RuleName::DoublePixel) {
            items.extend(pixel_items(
                &lint::double_pixels(&indexed).map_err(reason)?,
                rgba,
            ));
        }
    }
    if let (true, Some(palette)) = (config.has(RuleName::OffPalette), config.palette) {
        items.extend(pixel_items(
            &lint::off_palette(rgba, palette).map_err(reason)?,
            rgba,
        ));
    }
    if config.has(RuleName::SemiTransparentPixel) {
        items.extend(pixel_items(
            &lint::semi_transparent_pixels(rgba).map_err(reason)?,
            rgba,
        ));
    }
    if let Some((pixels, palette)) = &image.indexed {
        let mut findings = Vec::new();
        if config.has(RuleName::UnusedColor) {
            findings.extend(lint::unused_colors(pixels, palette));
        }
        if config.has(RuleName::NearDuplicateColor) {
            findings.extend(lint::near_duplicate_colors(palette, config.distance).map_err(reason)?);
        }
        items.extend(findings.iter().map(|f| palette_item(f, palette)));
    }
    items.sort_by(|a, b| (a.place, a.rule.id()).cmp(&(b.place, b.rule.id())));
    Ok(items)
}

/// The palette indices the pixel rules look at: an indexed PNG's own indices, or for an RGBA
/// PNG one index per exact color, with every transparent pixel the same color.
fn indices<'a>(image: &'a Image, config: &Config<'_>) -> Result<Cow<'a, IndexedBuffer>, String> {
    match &image.indexed {
        Some((pixels, _)) => Ok(Cow::Borrowed(pixels)),
        None => index_rgba(&image.rgba, config).map(|(pixels, _)| Cow::Owned(pixels)),
    }
}

/// Indexes an RGBA image by exact color for the index rules. With more than 256 colors the
/// error names the rules that need at most 256 and the `--rules` that skip them.
fn index_rgba(rgba: &RgbaBuffer, config: &Config<'_>) -> Result<(IndexedBuffer, Palette), String> {
    index_image(rgba, true).map_err(|reason| {
        if reason != too_many_colors() {
            return reason;
        }
        let needs: Vec<&str> = INDEX_RULES
            .into_iter()
            .filter(|&rule| config.has(rule))
            .map(|rule| rule.rule().id())
            .collect();
        let mut others: Vec<&str> = config
            .rules
            .iter()
            .filter(|rule| !INDEX_RULES.contains(rule))
            .map(|rule| rule.rule().id())
            .collect();
        if others.is_empty() {
            others = RuleName::ALL
                .into_iter()
                .filter(|rule| !INDEX_RULES.contains(rule))
                .map(|rule| rule.rule().id())
                .collect();
        }
        format!(
            "{reason}, and {} {} at most 256; skip {} with --rules, for example --rules {}",
            needs.join(" and "),
            if needs.len() == 1 { "needs" } else { "need" },
            if needs.len() == 1 { "it" } else { "them" },
            others.join(",")
        )
    })
}

/// The reason a rule or fix gives when its result does not fit in memory.
fn reason(error: BufferError) -> String {
    error.to_string()
}

fn pixel_items(findings: &[Finding], rgba: &RgbaBuffer) -> Vec<Item> {
    findings
        .iter()
        .map(|finding| {
            let color = rgba.get(finding.x, finding.y).unwrap_or(Rgba8::TRANSPARENT);
            Item {
                rule: finding.rule,
                place: Place::Pixel {
                    x: finding.x,
                    y: finding.y,
                },
                message: pixel_message(finding.rule, color),
            }
        })
        .collect()
}

fn pixel_message(rule: Rule, color: Rgba8) -> String {
    match rule {
        Rule::OrphanPixel => "no neighbour has the same color".to_string(),
        Rule::DoublePixel => "corner pixel makes the line 2 pixels thick".to_string(),
        Rule::OffPalette => format!("color {} is not in the palette", hex(color)),
        Rule::SemiTransparentPixel => format!("alpha {} is neither 0 nor 255", color.a),
        _ => "breaks the rule".to_string(),
    }
}

fn palette_item(finding: &PaletteFinding, palette: &Palette) -> Item {
    let color = |index: u8| {
        palette
            .get(index)
            .map_or_else(String::new, |c| format!(" ({})", hex(c)))
    };
    let message = match (finding.rule, finding.other) {
        (Rule::UnusedColor, _) => format!(
            "palette color {}{} is not used",
            finding.index,
            color(finding.index)
        ),
        (Rule::NearDuplicateColor, Some(other)) => format!(
            "palette colors {}{} and {}{} look almost the same",
            finding.index,
            color(finding.index),
            other,
            color(other)
        ),
        _ => "breaks the rule".to_string(),
    };
    Item {
        rule: finding.rule,
        place: Place::Palette {
            index: finding.index,
            other: finding.other,
        },
        message,
    }
}

/// `#rrggbb` for an opaque color, `#rrggbbaa` otherwise.
fn hex(color: Rgba8) -> String {
    let rgb = format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b);
    match color.a {
        u8::MAX => rgb,
        alpha => format!("{rgb}{alpha:02x}"),
    }
}

/// Applies the fixes of the enabled rules, and tells whether anything changed. An indexed
/// image keeps its indices and gets a new palette only from the palette fixes; an RGBA image
/// gets new colors only from the pixel fixes. Each fix runs on the result of the one before.
fn fix_image(image: Image, config: &Config<'_>) -> Result<(Image, bool), String> {
    match image.indexed {
        Some((pixels, palette)) => fix_indexed(pixels, palette, config),
        None => fix_rgba(image.rgba, config),
    }
}

fn fix_indexed(
    mut pixels: IndexedBuffer,
    mut palette: Palette,
    config: &Config<'_>,
) -> Result<(Image, bool), String> {
    let mut changed = false;
    let mut apply = |pixels: &mut IndexedBuffer, changes: &[PixelChange]| {
        changed |= changes
            .iter()
            .any(|c| pixels.get(c.x, c.y) != Some(c.index));
        pixels.apply(changes).map_err(|e| e.to_string())
    };
    if config.has(RuleName::OrphanPixel) {
        let changes =
            lint::fix_orphan_pixels(&pixels, &lint::orphan_pixels(&pixels).map_err(reason)?)
                .map_err(reason)?;
        apply(&mut pixels, &changes)?;
    }
    if config.has(RuleName::DoublePixel) {
        let changes =
            lint::fix_double_pixels(&pixels, &lint::double_pixels(&pixels).map_err(reason)?)
                .map_err(reason)?;
        apply(&mut pixels, &changes)?;
    }
    let mut palette_changed = false;
    if config.has(RuleName::UnusedColor) {
        let findings = lint::unused_colors(&pixels, &palette);
        if !findings.is_empty() {
            let fix = lint::fix_unused_colors(&palette, &findings);
            let changes = fix.pixel_changes(&pixels).map_err(reason)?;
            apply(&mut pixels, &changes)?;
            palette = fix.palette;
            palette_changed = true;
        }
    }
    if config.has(RuleName::NearDuplicateColor) {
        let findings = lint::near_duplicate_colors(&palette, config.distance).map_err(reason)?;
        if !findings.is_empty() {
            let fix = lint::fix_near_duplicate_colors(&palette, &findings);
            let changes = fix.pixel_changes(&pixels).map_err(reason)?;
            apply(&mut pixels, &changes)?;
            palette = fix.palette;
            palette_changed = true;
        }
    }
    Ok((Image::indexed(pixels, palette)?, changed || palette_changed))
}

fn fix_rgba(mut rgba: RgbaBuffer, config: &Config<'_>) -> Result<(Image, bool), String> {
    let mut changed = false;
    let mut set = |rgba: &mut RgbaBuffer, changes: &[lint::RgbaChange]| {
        changes.iter().try_for_each(|c| {
            changed |= rgba.get(c.x, c.y) != Some(c.color);
            rgba.set(c.x, c.y, c.color).map_err(|e| e.to_string())
        })
    };
    if config.has(RuleName::SemiTransparentPixel) {
        let changes = lint::fix_semi_transparent_pixels(
            &rgba,
            &lint::semi_transparent_pixels(&rgba).map_err(reason)?,
        )
        .map_err(reason)?;
        set(&mut rgba, &changes)?;
    }
    if let (true, Some(palette)) = (config.has(RuleName::OffPalette), config.palette) {
        let changes = lint::fix_off_palette(
            &rgba,
            palette,
            &lint::off_palette(&rgba, palette).map_err(reason)?,
        )
        .map_err(reason)?;
        set(&mut rgba, &changes)?;
    }
    type RuleFn = fn(&IndexedBuffer) -> Result<Vec<Finding>, BufferError>;
    type FixFn = fn(&IndexedBuffer, &[Finding]) -> Result<Vec<PixelChange>, BufferError>;
    let index_rules: [(RuleName, RuleFn, FixFn); 2] = [
        (
            RuleName::OrphanPixel,
            lint::orphan_pixels,
            lint::fix_orphan_pixels,
        ),
        (
            RuleName::DoublePixel,
            lint::double_pixels,
            lint::fix_double_pixels,
        ),
    ];
    for (name, rule, fix) in index_rules {
        if !config.has(name) {
            continue;
        }
        let (pixels, colors) = index_rgba(&rgba, config)?;
        let changes: Vec<lint::RgbaChange> = fix(&pixels, &rule(&pixels).map_err(reason)?)
            .map_err(reason)?
            .iter()
            .filter_map(|c| {
                let color = colors.get(c.index)?;
                Some(lint::RgbaChange {
                    x: c.x,
                    y: c.y,
                    color,
                })
            })
            .collect();
        set(&mut rgba, &changes)?;
    }
    Ok((Image::rgba(rgba), changed))
}

/// Finds the PNG files to check: files as given, and `.png` files in folders and their
/// subfolders, leaving out hidden folders, whose names start with a dot, and everything
/// `exclude` names. Symbolic links to folders are not followed. Sorted by path, without
/// duplicates.
///
/// A path that cannot be read, a file that is not a PNG and a folder named like a PNG with
/// no PNG in it stop the run. A subfolder that cannot be read is returned as an error, and
/// the search goes on.
fn collect(
    paths: &[PathBuf],
    exclude: &[PathBuf],
) -> Result<(Vec<Input>, Vec<CliError>), CliError> {
    let exclude: Vec<PathBuf> = exclude.iter().map(|p| normal(p)).collect();
    let mut inputs = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        let metadata = fs::metadata(path).map_err(|e| CliError::read(path, &e))?;
        if excluded(path, &exclude) {
            continue;
        }
        if metadata.is_dir() {
            let before = inputs.len();
            walk(path, path, &exclude, &mut inputs, &mut errors);
            if inputs.len() == before && files::kind(path) == Kind::Png {
                return Err(CliError::file(path, "is a folder with no PNG files in it"));
            }
        } else if files::kind(path) == Kind::Octo {
            return Err(CliError::file(
                path,
                "octo lint does not check .octo files yet",
            ));
        } else {
            files::expect_png(path)?;
            let relative = path.file_name().map(PathBuf::from).unwrap_or_default();
            inputs.push(Input {
                path: path.clone(),
                relative,
            });
        }
    }
    inputs.sort();
    inputs.dedup_by(|a, b| a.path == b.path);
    Ok((inputs, errors))
}

fn walk(
    root: &Path,
    dir: &Path,
    exclude: &[PathBuf],
    inputs: &mut Vec<Input>,
    errors: &mut Vec<CliError>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => return errors.push(CliError::read(dir, &error)),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return errors.push(CliError::read(dir, &error)),
        };
        let path = entry.path();
        if excluded(&path, exclude) {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                errors.push(CliError::read(&path, &error));
                continue;
            }
        };
        if file_type.is_dir() {
            if !entry.file_name().as_encoded_bytes().starts_with(b".") {
                walk(root, &path, exclude, inputs, errors);
            }
        } else if files::kind(&path) == Kind::Png && path.is_file() {
            let relative = path
                .strip_prefix(root)
                .map(Path::to_path_buf)
                .unwrap_or_default();
            inputs.push(Input { path, relative });
        }
    }
}

/// A path without `.` parts, so that `./art/x.png` and `art/x.png` compare equal.
fn normal(path: &Path) -> PathBuf {
    path.components()
        .filter(|c| *c != Component::CurDir)
        .collect()
}

/// Whether `path` is one of `exclude` or lies below one of them.
fn excluded(path: &Path, exclude: &[PathBuf]) -> bool {
    let path = normal(path);
    exclude.iter().any(|e| path.starts_with(e))
}

/// Fails if two inputs would be written to the same file below `out`.
fn check_out_paths(inputs: &[Input], out: &Path) -> Result<(), CliError> {
    let mut targets: Vec<(&Path, &Path)> = inputs
        .iter()
        .map(|i| (i.relative.as_path(), i.path.as_path()))
        .collect();
    targets.sort();
    for pair in targets.windows(2) {
        if let [(a, first), (b, second)] = pair
            && a == b
        {
            return Err(CliError::file(
                &out.join(a),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(colors: &[Rgba8]) -> Palette {
        Palette::new(colors.to_vec()).unwrap()
    }

    fn config<'a>(rules: &'a [RuleName], palette: Option<&'a Palette>) -> Config<'a> {
        Config {
            rules,
            palette,
            distance: lint::NEAR_DUPLICATE_DISTANCE,
        }
    }

    const RED: Rgba8 = Rgba8::opaque(255, 0, 0);
    const BLUE: Rgba8 = Rgba8::opaque(0, 0, 255);

    /// A 3x3 red image with a blue pixel in the middle.
    fn dot() -> RgbaBuffer {
        let mut image = RgbaBuffer::new(3, 3, RED).unwrap();
        image.set(1, 1, BLUE).unwrap();
        image
    }

    #[test]
    fn no_rules_named_means_all() {
        assert_eq!(selected_rules(&[]), RuleName::ALL);
        assert_eq!(
            selected_rules(&[
                RuleName::UnusedColor,
                RuleName::OrphanPixel,
                RuleName::UnusedColor
            ]),
            [RuleName::OrphanPixel, RuleName::UnusedColor]
        );
    }

    #[test]
    fn rgba_images_are_linted_by_exact_color() {
        let image = Image::rgba(dot());
        let items = lint_image(&image, &config(&RuleName::ALL, None)).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].rule, Rule::OrphanPixel);
        assert_eq!(items[0].place, Place::Pixel { x: 1, y: 1 });
    }

    #[test]
    fn off_palette_needs_a_palette() {
        let image = Image::rgba(dot());
        let reds = palette(&[RED]);
        let rules = [RuleName::OffPalette];
        assert!(
            lint_image(&image, &config(&rules, None))
                .unwrap()
                .is_empty()
        );
        let items = lint_image(&image, &config(&rules, Some(&reds))).unwrap();
        assert_eq!(items[0].message, "color #0000ff is not in the palette");
    }

    #[test]
    fn items_sort_by_place_then_rule() {
        let mut image = dot();
        image.set(1, 1, Rgba8::new(0, 0, 255, 100)).unwrap();
        let reds = palette(&[RED]);
        let items = lint_image(&Image::rgba(image), &config(&RuleName::ALL, Some(&reds))).unwrap();
        let ids: Vec<&str> = items.iter().map(|i| i.rule.id()).collect();
        assert_eq!(
            ids,
            ["off-palette", "orphan-pixel", "semi-transparent-pixel"]
        );
        assert_eq!(items[0].message, "color #0000ff64 is not in the palette");
    }

    #[test]
    fn fixes_leave_rgba_images_clean() {
        let mut image = dot();
        image.set(0, 0, Rgba8::new(255, 0, 0, 100)).unwrap();
        let reds = palette(&[RED, BLUE]);
        let config = config(&RuleName::ALL, Some(&reds));
        let (fixed, changed) = fix_image(Image::rgba(image), &config).unwrap();
        assert!(changed);
        assert_eq!(fixed.rgba, RgbaBuffer::new(3, 3, RED).unwrap());
        let (again, changed) = fix_image(fixed.clone(), &config).unwrap();
        assert_eq!((again.rgba, changed), (fixed.rgba.clone(), false));
        assert!(lint_image(&fixed, &config).unwrap().is_empty());
    }

    #[test]
    fn fixes_on_indexed_images_keep_indices_and_shrink_the_palette() {
        let colors = palette(&[
            RED,
            BLUE,
            Rgba8::opaque(0, 0, 254),
            Rgba8::opaque(0, 255, 0),
        ]);
        let mut pixels = IndexedBuffer::new(3, 3, 1).unwrap();
        pixels.set(0, 0, 2).unwrap();
        pixels.set(1, 0, 2).unwrap();
        let image = Image::indexed(pixels, colors).unwrap();
        let config = config(&RuleName::ALL, None);

        let before: Vec<Rule> = lint_image(&image, &config)
            .unwrap()
            .iter()
            .map(|i| i.rule)
            .collect();
        assert_eq!(
            before,
            [
                Rule::UnusedColor,
                Rule::NearDuplicateColor,
                Rule::UnusedColor
            ]
        );

        let (fixed, changed) = fix_image(image, &config).unwrap();
        assert!(changed);
        let (pixels, palette) = fixed.indexed.as_ref().unwrap();
        assert_eq!(palette.colors(), [BLUE]);
        assert!(pixels.pixels().iter().all(|&i| i == 0));
        assert!(lint_image(&fixed, &config).unwrap().is_empty());
    }

    #[test]
    fn too_many_colors_is_an_error_only_for_index_rules() {
        let bytes = (0..300u32)
            .flat_map(|i| [(i % 256) as u8, (i / 256) as u8, 0, 255])
            .collect();
        let image = Image::rgba(RgbaBuffer::from_bytes(300, 1, bytes).unwrap());
        let error = lint_image(&image, &config(&[RuleName::OrphanPixel], None)).unwrap_err();
        assert_eq!(
            error,
            "the image has more than 256 colors, and orphan-pixel needs at most 256; skip it \
             with --rules, for example --rules off-palette,semi-transparent-pixel,unused-color,\
             near-duplicate-color"
        );
        let rules = [
            RuleName::OrphanPixel,
            RuleName::DoublePixel,
            RuleName::SemiTransparentPixel,
        ];
        let error = fix_image(image.clone(), &config(&rules, None)).unwrap_err();
        assert_eq!(
            error,
            "the image has more than 256 colors, and orphan-pixel and double-pixel need at \
             most 256; skip them with --rules, for example --rules semi-transparent-pixel"
        );
        let rules = [RuleName::SemiTransparentPixel];
        assert!(
            lint_image(&image, &config(&rules, None))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn out_paths_must_not_collide() {
        let input = |path: &str, relative: &str| Input {
            path: PathBuf::from(path),
            relative: PathBuf::from(relative),
        };
        let fine = [input("a/x.png", "x.png"), input("b/y.png", "y.png")];
        assert!(check_out_paths(&fine, Path::new("out")).is_ok());
        let clash = [input("a/x.png", "x.png"), input("b/x.png", "x.png")];
        let error = check_out_paths(&clash, Path::new("out")).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "{}: a/x.png and b/x.png would both be written here",
                Path::new("out").join("x.png").display()
            )
        );
    }

    #[test]
    fn excluded_paths_match_whole_parts() {
        let exclude = [normal(Path::new("./art/old")), normal(Path::new("x.png"))];
        assert!(excluded(Path::new("art/old"), &exclude));
        assert!(excluded(Path::new("art/old/a.png"), &exclude));
        assert!(excluded(Path::new("./art/old/b/a.png"), &exclude));
        assert!(excluded(Path::new("x.png"), &exclude));
        assert!(!excluded(Path::new("art/older/a.png"), &exclude));
        assert!(!excluded(Path::new("art/x.png"), &exclude));
    }

    #[test]
    fn hex_shows_alpha_only_when_not_opaque() {
        assert_eq!(hex(Rgba8::opaque(1, 2, 255)), "#0102ff");
        assert_eq!(hex(Rgba8::new(1, 2, 3, 0)), "#01020300");
    }
}
