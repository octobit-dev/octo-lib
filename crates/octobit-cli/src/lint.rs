//! `octo lint`: run the lint rules on PNG files, report the findings and optionally fix them.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use octobit_core::{
    BufferError, IndexedBuffer, MAX_COLORS, Palette, PixelChange, Rgba8, RgbaBuffer,
};
use octobit_lint::{self as lint, Finding, PaletteFinding, Rule};

use crate::cli::{Format, LintArgs, RuleName};
use crate::colors::{index_image, too_many_colors};
use crate::error::{CliError, io_reason};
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

/// Passes that [`settle`] makes at most, on top of one per pixel. On stripes of 2 rows a double
/// moves by a pixel per pass, and one band of stripes can pass it on to the next, so the passes
/// grow with the area: the worst images a search found, from 3x3 to 64x6 and 32x32 pixels,
/// needed just under one for every 2 pixels.
const EXTRA_PASSES: usize = 32;

/// How far from a pixel the pixel fixes look: a double depends on pixels up to 2 away, and its
/// fix on other fixes up to 2 away from it. So a changed pixel gives them something new to do
/// at most this far away.
const REACH: u32 = 4;

/// A PNG to check, and its path below the folder argument it was found in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Input {
    path: PathBuf,
    relative: PathBuf,
    /// The file itself, the same for every way to write its path.
    file: PathBuf,
    /// Whether the path leads through a symbolic link.
    linked: bool,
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
    if args.rules.contains(&RuleName::OffPalette) && args.palette.is_none() {
        return Err(CliError::usage("--rules off-palette needs --palette FILE"));
    }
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
        let targets: Vec<PathBuf> = inputs.iter().map(|i| out.join(&i.relative)).collect();
        files::check_collisions(
            targets
                .iter()
                .zip(&inputs)
                .map(|(target, input)| (target.as_path(), input.path.as_path())),
        )?;
        files::check_inputs(
            targets.iter().map(PathBuf::as_path),
            args.palette.as_deref(),
        )?;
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
            let Fixed {
                image: fixed,
                changed,
                settled,
            } = fix_image(image, config).map_err(fail)?;
            if !settled {
                crate::report_error(&CliError::usage(format!(
                    "warning: {}: the fixes keep changing each other's pixels, so some findings \
                     may need a fix by hand",
                    path.display()
                )));
            }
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
        let others = |rules: &[RuleName]| -> Vec<&str> {
            rules
                .iter()
                .filter(|rule| !INDEX_RULES.contains(rule))
                // Naming this rule needs --palette.
                .filter(|&&rule| rule != RuleName::OffPalette || config.palette.is_some())
                .map(|rule| rule.rule().id())
                .collect()
        };
        let mut others_named = others(config.rules);
        if others_named.is_empty() {
            others_named = others(&RuleName::ALL);
        }
        format!(
            "{reason}, and {} {} at most 256; skip {} with --rules, for example --rules {}",
            needs.join(" and "),
            if needs.len() == 1 { "needs" } else { "need" },
            if needs.len() == 1 { "it" } else { "them" },
            others_named.join(",")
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

/// An image after its fixes.
struct Fixed {
    image: Image,
    /// Whether the fixes changed anything.
    changed: bool,
    /// Whether another run would change nothing.
    settled: bool,
}

/// Applies the fixes of the enabled rules until nothing changes. An indexed image keeps its
/// indices and gets a new palette only from the palette fixes; an RGBA image gets new colors
/// only from the pixel fixes. Each fix runs on the result of the one before.
fn fix_image(mut image: Image, config: &Config<'_>) -> Result<Fixed, String> {
    let mut changed = false;
    // Another round has something to do only after the palette fixes joined two colors, so there
    // are at most as many as colors, and a last one that changes nothing.
    for _ in 0..=MAX_COLORS {
        let round = match image.indexed {
            Some((pixels, palette)) => fix_indexed(pixels, palette, config)?,
            None => fix_rgba(image.rgba, config)?,
        };
        changed |= round.changed;
        if !round.changed || !round.settled {
            return Ok(Fixed { changed, ..round });
        }
        image = round.image;
    }
    Ok(Fixed {
        image,
        changed,
        settled: false,
    })
}

fn fix_indexed(
    pixels: IndexedBuffer,
    mut palette: Palette,
    config: &Config<'_>,
) -> Result<Fixed, String> {
    let mut fixed = pixels.clone();
    let settled = settle(&mut fixed, |pixels, near| fix_pixels(pixels, near, config))?;
    let mut changed = false;
    if config.has(RuleName::UnusedColor) {
        let findings = lint::unused_colors(&fixed, &palette);
        if !findings.is_empty() {
            let fix = lint::fix_unused_colors(&palette, &findings);
            let changes = fix.pixel_changes(&fixed).map_err(reason)?;
            fixed.apply(&changes).map_err(reason)?;
            palette = fix.palette;
            changed = true;
        }
    }
    if config.has(RuleName::NearDuplicateColor) {
        let findings = lint::near_duplicate_colors(&palette, config.distance).map_err(reason)?;
        if !findings.is_empty() {
            let fix = lint::fix_near_duplicate_colors(&palette, &findings);
            let changes = fix.pixel_changes(&fixed).map_err(reason)?;
            fixed.apply(&changes).map_err(reason)?;
            palette = fix.palette;
            changed = true;
        }
    }
    changed |= fixed != pixels;
    Ok(Fixed {
        image: Image::indexed(fixed, palette)?,
        changed,
        settled,
    })
}

fn fix_rgba(mut rgba: RgbaBuffer, config: &Config<'_>) -> Result<Fixed, String> {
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
    let mut settled = true;
    if INDEX_RULES.into_iter().any(|rule| config.has(rule)) {
        let (pixels, colors) = index_rgba(&rgba, config)?;
        let mut fixed = pixels.clone();
        settled = settle(&mut fixed, |pixels, near| fix_pixels(pixels, near, config))?;
        let changes: Vec<lint::RgbaChange> = pixels
            .diff(&fixed)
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
    Ok(Fixed {
        image: Image::rgba(rgba),
        changed,
        settled,
    })
}

/// Runs `fix` until it changes nothing in the whole image, because a fixed pixel can turn its
/// neighbours into new doubles, and tells whether it came to that. `fix` returns the pixels it
/// changed. It gets the ones of the pass before and has to look only near them, or `None` for a
/// pass over the whole image.
///
/// Gives up after one pass per pixel and [`EXTRA_PASSES`], and when an image comes back,
/// because the fixes would go in circles. No image tried so far did either.
fn settle(
    pixels: &mut IndexedBuffer,
    mut fix: impl FnMut(&mut IndexedBuffer, Option<&[(u32, u32)]>) -> Result<Vec<(u32, u32)>, String>,
) -> Result<bool, String> {
    let count = pixels.pixels().len();
    let mut earlier = pixels.clone();
    let mut near: Option<Vec<(u32, u32)>> = None;
    for pass in 1..=count + EXTRA_PASSES {
        let changed = fix(pixels, near.as_deref())?;
        if changed.is_empty() {
            if near.is_none() {
                return Ok(true);
            }
            near = None;
            continue;
        }
        // A look at the changed pixels first, because they are few and nearly always differ.
        let same = |&(x, y): &(u32, u32)| pixels.get(x, y) == earlier.get(x, y);
        if changed.iter().all(same) && *pixels == earlier {
            return Ok(false);
        }
        // Keeping one image and replacing it ever later finds a circle of any length.
        if pass.is_power_of_two() {
            earlier = pixels.clone();
        }
        // Many places take longer to put in order than a look at the whole image.
        near = (changed.len() <= count / 1000).then_some(changed);
    }
    Ok(false)
}

/// Fixes orphans and doubles once, if their rules are enabled, and returns the pixels that
/// changed. With `near` it looks only at pixels close to these.
fn fix_pixels(
    pixels: &mut IndexedBuffer,
    near: Option<&[(u32, u32)]>,
    config: &Config<'_>,
) -> Result<Vec<(u32, u32)>, String> {
    type RuleFn = fn(&IndexedBuffer) -> Result<Vec<Finding>, BufferError>;
    type FixFn = fn(&IndexedBuffer, &[Finding]) -> Result<Vec<PixelChange>, BufferError>;
    let fixes: [(RuleName, RuleFn, FixFn); 2] = [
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
    let mut changed = Vec::new();
    for (name, rule, fix) in fixes {
        if !config.has(name) {
            continue;
        }
        let changes = match near {
            Some(near) => {
                let places = around(pixels, near.iter().chain(&changed));
                let (top, rows) = rows_around(pixels, &places)?;
                // The fix skips the pixels among these that do not break the rule.
                let findings: Vec<Finding> = places
                    .into_iter()
                    .map(|(y, x)| Finding {
                        rule: name.rule(),
                        x,
                        y: y - top,
                    })
                    .collect();
                let mut changes = fix(&rows, &findings).map_err(reason)?;
                changes.iter_mut().for_each(|c| c.y += top);
                changes
            }
            None => fix(pixels, &rule(pixels).map_err(reason)?).map_err(reason)?,
        };
        pixels.apply(&changes).map_err(reason)?;
        changed.extend(changes.iter().map(|c| (c.x, c.y)));
    }
    Ok(changed)
}

/// The number of the first row and a copy of all rows within [`REACH`] of `places`, so that a
/// fix, which copies its image, does not copy all of it in every pass.
fn rows_around(
    pixels: &IndexedBuffer,
    places: &[(u32, u32)],
) -> Result<(u32, IndexedBuffer), String> {
    let first = places.first().map_or(0, |&(y, _)| y);
    let last = places.last().map_or(0, |&(y, _)| y);
    let top = first.saturating_sub(REACH);
    let height = (last + REACH + 1).min(pixels.height()) - top;
    let width = pixels.width() as usize;
    let rows = pixels.pixels()[top as usize * width..][..height as usize * width].to_vec();
    let rows = IndexedBuffer::from_pixels(pixels.width(), height, rows).map_err(reason)?;
    Ok((top, rows))
}

/// The rows and columns of all pixels within [`REACH`] of `places`, in row order.
fn around<'a>(
    pixels: &IndexedBuffer,
    places: impl Iterator<Item = &'a (u32, u32)>,
) -> Vec<(u32, u32)> {
    let span = |at: u32, len: u32| at.saturating_sub(REACH)..(at + REACH + 1).min(len);
    let mut around: Vec<(u32, u32)> = places
        .flat_map(|&(x, y)| {
            let columns = span(x, pixels.width());
            span(y, pixels.height()).flat_map(move |y| columns.clone().map(move |x| (y, x)))
        })
        .collect();
    around.sort_unstable();
    around.dedup();
    around
}

/// A path given with `--exclude`.
struct Exclude<'a> {
    /// The path as given.
    path: &'a Path,
    /// The file or folder itself, from [`entry_file`].
    file: PathBuf,
    /// Whether it left something out.
    used: Cell<bool>,
}

/// The paths to leave out, compared as files, so it does not matter how they are written.
struct Excludes<'a>(Vec<Exclude<'a>>);

impl<'a> Excludes<'a> {
    /// Finds the files, and prints a warning for each path that does not exist.
    fn new(paths: &'a [PathBuf]) -> Self {
        let mut excludes = Vec::new();
        for path in paths {
            match entry_file(path) {
                Ok(file) => excludes.push(Exclude {
                    path,
                    file,
                    used: Cell::new(false),
                }),
                Err(error) => warn(path, &format!(": {}", io_reason(&error))),
            }
        }
        Self(excludes)
    }

    /// Whether `file` is one of the paths or lies below one of them.
    fn contain(&self, file: &Path) -> bool {
        let mut found = false;
        for exclude in &self.0 {
            if file.starts_with(&exclude.file) {
                exclude.used.set(true);
                found = true;
            }
        }
        found
    }

    /// Prints a warning for each path that left nothing out and lies outside of `roots`, the
    /// files and folders to check. A path inside that left nothing out is in a folder that was
    /// skipped anyway.
    fn warn_unused(&self, roots: &[PathBuf]) {
        for exclude in &self.0 {
            let inside = || roots.iter().any(|root| exclude.file.starts_with(root));
            if !exclude.used.get() && !inside() {
                warn(exclude.path, " matches nothing that is checked");
            }
        }
    }
}

/// Prints a warning about an `--exclude` path. It does not change the exit code.
fn warn(path: &Path, reason: &str) {
    crate::report_error(&CliError::usage(format!(
        "warning: --exclude {}{reason}",
        path.display()
    )));
}

/// The absolute path of a file or folder without links, `.` and `..`. If the path itself is a
/// link it stays one, so that `--exclude` can leave out the link and keep what it points to.
fn entry_file(path: &Path) -> io::Result<PathBuf> {
    // Without a slash at the end, which would follow the link.
    let path: PathBuf = path.components().collect();
    if fs::symlink_metadata(&path)?.is_symlink() {
        let folder = match path.parent() {
            Some(folder) if !folder.as_os_str().is_empty() => folder,
            _ => Path::new("."),
        };
        let name = path.file_name().unwrap_or_default();
        return Ok(fs::canonicalize(folder)?.join(name));
    }
    fs::canonicalize(path)
}

/// Whether one of the names in `path` is a symbolic link.
fn is_linked(path: &Path) -> bool {
    path.ancestors()
        .any(|part| fs::symlink_metadata(part).is_ok_and(|m| m.is_symlink()))
}

/// Finds the PNG files to check: files as given, and `.png` files in folders and their
/// subfolders, leaving out hidden folders, whose names start with a dot, and everything
/// `exclude` names. Symbolic links to folders are not followed. Sorted by path; a file with
/// several paths counts once, with the first of them that leads through no link.
///
/// A path that cannot be read, a file that is not a PNG and a folder named like a PNG with
/// no PNG in it stop the run. A subfolder that cannot be read is returned as an error, and
/// the search goes on.
fn collect(
    paths: &[PathBuf],
    exclude: &[PathBuf],
) -> Result<(Vec<Input>, Vec<CliError>), CliError> {
    let exclude = Excludes::new(exclude);
    let mut roots = Vec::new();
    let mut search = Search {
        exclude: &exclude,
        inputs: Vec::new(),
        errors: Vec::new(),
    };
    for path in paths {
        let fail = |e: io::Error| CliError::read(path, &e);
        let metadata = fs::metadata(path).map_err(fail)?;
        let entry = entry_file(path).map_err(fail)?;
        let file = fs::canonicalize(path).map_err(fail)?;
        let excluded = exclude.contain(&entry) || exclude.contain(&file);
        roots.extend([entry, file.clone()]);
        if excluded {
            continue;
        }
        if metadata.is_dir() {
            let before = search.inputs.len();
            search.walk(path, path, &file, is_linked(path));
            if search.inputs.len() == before && files::kind(path) == Kind::Png {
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
            search.inputs.push(Input {
                path: path.clone(),
                relative,
                file,
                linked: is_linked(path),
            });
        }
    }
    let Search {
        mut inputs, errors, ..
    } = search;
    exclude.warn_unused(&roots);
    inputs.sort_by(|a, b| (a.linked, &a.path).cmp(&(b.linked, &b.path)));
    let mut seen = HashSet::new();
    inputs.retain(|input| seen.insert(input.file.clone()));
    inputs.sort();
    Ok((inputs, errors))
}

/// A search for PNG files in folders.
struct Search<'a> {
    exclude: &'a Excludes<'a>,
    /// The files found.
    inputs: Vec<Input>,
    /// The folders and files that cannot be read.
    errors: Vec<CliError>,
}

impl Search<'_> {
    /// Searches `dir`, which lies in the folder argument `root`. `file` is `dir` without links,
    /// so only links in it need a look at the disk, and `linked` tells whether `root` leads
    /// through one.
    fn walk(&mut self, root: &Path, dir: &Path, file: &Path, linked: bool) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) => return self.errors.push(CliError::read(dir, &error)),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => return self.errors.push(CliError::read(dir, &error)),
            };
            let path = entry.path();
            let mut file = file.join(entry.file_name());
            if self.exclude.contain(&file) {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    self.errors.push(CliError::read(&path, &error));
                    continue;
                }
            };
            if file_type.is_symlink()
                && let Ok(target) = fs::canonicalize(&path)
            {
                file = target;
                if self.exclude.contain(&file) {
                    continue;
                }
            }
            if file_type.is_dir() {
                if !entry.file_name().as_encoded_bytes().starts_with(b".") {
                    self.walk(root, &path, &file, linked);
                }
            } else if files::kind(&path) == Kind::Png && path.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .map(Path::to_path_buf)
                    .unwrap_or_default();
                self.inputs.push(Input {
                    path,
                    relative,
                    file,
                    linked: linked || file_type.is_symlink(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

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
        let fixed = fix_image(Image::rgba(image), &config).unwrap();
        assert!(fixed.changed && fixed.settled);
        let fixed = fixed.image;
        assert_eq!(fixed.rgba, RgbaBuffer::new(3, 3, RED).unwrap());
        let again = fix_image(fixed.clone(), &config).unwrap();
        assert_eq!((&again.image, again.changed), (&fixed, false));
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

        let Fixed {
            image: fixed,
            changed,
            ..
        } = fix_image(image, &config).unwrap();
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
             with --rules, for example --rules semi-transparent-pixel,unused-color,\
             near-duplicate-color"
        );
        let rules = [
            RuleName::OrphanPixel,
            RuleName::DoublePixel,
            RuleName::SemiTransparentPixel,
        ];
        let error = fix_image(image.clone(), &config(&rules, None))
            .err()
            .unwrap();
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
    fn hex_shows_alpha_only_when_not_opaque() {
        assert_eq!(hex(Rgba8::opaque(1, 2, 255)), "#0102ff");
        assert_eq!(hex(Rgba8::new(1, 2, 3, 0)), "#01020300");
    }

    /// Every image of 4x4 pixels in 2 colors: the fixes end early, and leave no orphan and no
    /// double. So neither rule undoes the other forever.
    #[test]
    fn fixes_end_on_every_small_image() {
        let colors = palette(&[RED, BLUE]);
        let rules = [RuleName::OrphanPixel, RuleName::DoublePixel];
        let config = config(&rules, None);
        for bits in 0..1u32 << 16 {
            let pixels = (0..16).map(|i| (bits >> i & 1) as u8).collect();
            let pixels = IndexedBuffer::from_pixels(4, 4, pixels).unwrap();
            let image = Image::indexed(pixels, colors.clone()).unwrap();
            let fixed = fix_image(image, &config).unwrap();
            assert!(fixed.settled, "{bits:016b}");
            assert_eq!(
                lint_image(&fixed.image, &config),
                Ok(Vec::new()),
                "{bits:016b}"
            );
        }
    }

    /// An image in 3 colors from a drawing with `.`, `#` and `o`.
    fn drawing(rows: &[&str]) -> Image {
        let pixels = rows
            .concat()
            .bytes()
            .map(|c| b".#o".iter().position(|&d| d == c).unwrap() as u8)
            .collect();
        let (width, height) = (rows[0].len() as u32, rows.len() as u32);
        let pixels = IndexedBuffer::from_pixels(width, height, pixels).unwrap();
        let colors = palette(&[RED, BLUE, Rgba8::opaque(0, 255, 0)]);
        Image::indexed(pixels, colors).unwrap()
    }

    /// Images from a search for many passes. The wide one passes a double along its stripes,
    /// the other one along the upper rows and back along the lower ones.
    #[test]
    fn fixes_go_on_for_as_long_as_it_takes() {
        let wide = "#.".repeat(999);
        let there_and_back = [
            "#.#.o.o#.#o#o#.#o#.o#.#.#o#o#ooo",
            "#.#.o.o#.#o#o#.#o#.o#.#.#o#o#o..",
            "o.#.#.#o.#o#o#o.#o.#o.o.#o#o#o##",
            "..#.#.#o.#o#o#o.#o.#o.o.#o#o#o.#",
        ];
        let wide = [format!("{wide}##"), format!("{wide}..")];
        let rules = [RuleName::DoublePixel];
        let config = config(&rules, None);
        for (image, least, most_whole) in [
            (drawing(&[&wide[0], &wide[1]]), 1990, 3),
            (drawing(&there_and_back), 60, usize::MAX),
        ] {
            let mut pixels = image.indexed.clone().unwrap().0;
            let (mut passes, mut whole) = (0, 0);
            let settled = settle(&mut pixels, |pixels, near| {
                passes += 1;
                whole += usize::from(near.is_none());
                fix_pixels(pixels, near, &config)
            });
            assert_eq!(settled, Ok(true));
            assert!(passes > least, "{passes} passes");
            assert!(whole <= most_whole, "{whole} passes over the whole image");
            let fixed = fix_image(image, &config).unwrap();
            assert!(fixed.settled && fixed.changed);
            assert_eq!(fixed.image.indexed.as_ref().unwrap().0, pixels);
            assert_eq!(lint_image(&fixed.image, &config), Ok(Vec::new()));
        }
    }

    #[test]
    fn fixes_that_never_end_stop() {
        // Colors one pixel after the other, and starts over after `period` passes.
        let run = |period: u32| {
            let mut pixels = IndexedBuffer::new(3, 3, 0).unwrap();
            let mut passes = 0;
            let settled = settle(&mut pixels, |pixels, _| {
                passes += 1;
                pixels.set(0, 0, (passes % period) as u8).unwrap();
                Ok(vec![(0, 0)])
            });
            assert_eq!(settled, Ok(false));
            passes
        };
        assert_eq!(run(1), 1);
        assert_eq!(run(5), 13);
        assert_eq!(run(200), 9 + 32);
    }

    proptest! {
        /// Looking only near the pixels that changed gives the same as passes over everything.
        #[test]
        fn passes_near_changes_miss_nothing(
            (width, height) in (1u32..24, 1u32..24),
            seed in proptest::collection::vec(any::<u8>(), 576),
            (stripes, count) in (any::<bool>(), 2u8..5),
            rules in proptest::sample::subsequence(INDEX_RULES.to_vec(), 1..=2),
        ) {
            let pixels = (0..width * height)
                .zip(&seed)
                .map(|(i, &n)| match stripes && n > 16 {
                    true => (i % width % 2) as u8,
                    false => n % count,
                })
                .collect();
            let image = IndexedBuffer::from_pixels(width, height, pixels).unwrap();
            let config = config(&rules, None);
            let (mut near, mut whole) = (image.clone(), image);
            let mut changed: Option<Vec<(u32, u32)>> = None;
            for _ in 0..width * height + 32 {
                let here = fix_pixels(&mut near, changed.as_deref(), &config).unwrap();
                let there = fix_pixels(&mut whole, None, &config).unwrap();
                prop_assert_eq!(&here, &there);
                prop_assert_eq!(&near, &whole);
                if here.is_empty() {
                    break;
                }
                changed = Some(here);
            }
        }

        /// One run is enough: on noise and on images with few single pixels, indexed or RGBA,
        /// with any rules, a second run changes nothing and finds nothing it could fix.
        #[test]
        fn a_second_fix_changes_nothing(
            (width, height) in (1u32..20, 1u32..20),
            seed in proptest::collection::vec(any::<u8>(), 400),
            colors in proptest::collection::vec(any::<[u8; 4]>(), 1..7),
            allowed in proptest::collection::vec(any::<[u8; 3]>(), 1..5),
            (indexed, sparse, with_palette) in any::<(bool, bool, bool)>(),
            rules in proptest::sample::subsequence(RuleName::ALL.to_vec(), 1..=6),
        ) {
            let count = colors.len();
            let pixels = seed[..(width * height) as usize]
                .iter()
                .map(|&n| if sparse && n < 192 { 0 } else { n % count as u8 })
                .collect();
            let pixels = IndexedBuffer::from_pixels(width, height, pixels).unwrap();
            let colors: Vec<Rgba8> =
                colors.iter().map(|&[r, g, b, a]| Rgba8::new(r, g, b, a)).collect();
            let mut image = Image::indexed(pixels, palette(&colors)).unwrap();
            if !indexed {
                image.indexed = None;
            }
            let allowed: Vec<Rgba8> =
                allowed.iter().map(|&[r, g, b]| Rgba8::opaque(r, g, b)).collect();
            let allowed = palette(&allowed);
            let config = config(&rules, with_palette.then_some(&allowed));

            let fixed = fix_image(image, &config).unwrap();
            prop_assert!(fixed.settled);
            let fixed = fixed.image;
            let again = fix_image(fixed.clone(), &config).unwrap();
            prop_assert!(!again.changed);
            prop_assert_eq!(&again.image, &fixed);
            let left = lint_image(&fixed, &config).unwrap();
            // An indexed image keeps its colors, so these two rules only report there.
            let fixable = |rule| {
                !indexed || !matches!(rule, Rule::OffPalette | Rule::SemiTransparentPixel)
            };
            prop_assert!(left.iter().all(|item| !fixable(item.rule)), "{:?}", left);
        }
    }
}
