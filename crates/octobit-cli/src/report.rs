//! Lint output: text lines, JSON, SARIF 2.1.0 for GitHub code scanning and GitHub Actions
//! workflow commands.
//!
//! JSON and SARIF are deterministic: files sorted by path, findings by place and rule, no
//! timestamps, and paths with `/` on every platform.
//!
//! Text, JSON and GitHub output are UTF-8 text, so a path that is not valid UTF-8 shows its
//! invalid bytes as U+FFFD there. SARIF URIs percent-encode the bytes of the path and keep
//! them exactly.

use std::path::{Component, Path};

use octobit_lint::Rule;
use serde::Serialize;

use crate::cli::RuleName;
use crate::error::CliError;
use crate::lint::{FileReport, Item, Place};

/// Where the SARIF schema lives.
const SARIF_SCHEMA: &str = "https://json.schemastore.org/sarif-2.1.0.json";
/// The home page of the tool, for SARIF.
const INFORMATION_URI: &str = "https://github.com/octobit-dev/octo-lib";

/// A path with `/` between its parts, as given otherwise.
pub fn slash_path(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut root = String::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => root.push_str(&prefix.as_os_str().to_string_lossy()),
            Component::RootDir => root.push('/'),
            Component::CurDir => parts.push(".".to_string()),
            Component::ParentDir => parts.push("..".to_string()),
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
        }
    }
    root + &parts.join("/")
}

/// One line per finding: `path:line:column: rule-id pixel (x, y): message`, with line y + 1
/// and column x + 1 as editors and problem matchers expect, or `path: rule-id message` for a
/// palette finding.
pub fn text(reports: &[FileReport]) -> String {
    let mut text = String::new();
    for report in reports {
        let path = slash_path(&report.path);
        for item in &report.items {
            let id = item.rule.id();
            match item.place {
                Place::Pixel { x, y } => {
                    let (line, column) = (u64::from(y) + 1, u64::from(x) + 1);
                    text.push_str(&format!(
                        "{path}:{line}:{column}: {id} pixel ({x}, {y}): {}\n",
                        item.message
                    ));
                }
                Place::Palette { .. } => {
                    text.push_str(&format!("{path}: {id} {}\n", item.message));
                }
            }
        }
    }
    text
}

/// One GitHub Actions workflow command per finding:
/// `::warning file=PATH,line=L,col=C,title=RULE::MESSAGE`, without `line` and `col` for a
/// palette finding. GitHub shows them as annotations in the run summary and the pull request
/// checks, with no code scanning needed.
pub fn github(reports: &[FileReport]) -> String {
    let mut text = String::new();
    for report in reports {
        let file = escape_property(&slash_path(&report.path));
        for item in &report.items {
            let title = item.rule.id();
            match item.place {
                Place::Pixel { x, y } => {
                    let (line, column) = (u64::from(y) + 1, u64::from(x) + 1);
                    let message = escape_data(&format!("Pixel ({x}, {y}): {}", item.message));
                    text.push_str(&format!(
                        "::warning file={file},line={line},col={column},title={title}::{message}\n"
                    ));
                }
                Place::Palette { .. } => {
                    let message = escape_data(&capitalized(&item.message));
                    text.push_str(&format!("::warning file={file},title={title}::{message}\n"));
                }
            }
        }
    }
    text
}

/// Escapes the message of a workflow command, as GitHub's toolkit does.
fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Escapes a property of a workflow command, such as `file`, as GitHub's toolkit does.
fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

#[derive(Serialize)]
struct JsonReport<'a> {
    files: Vec<JsonFile<'a>>,
}

#[derive(Serialize)]
struct JsonFile<'a> {
    path: String,
    findings: Vec<JsonFinding<'a>>,
}

#[derive(Serialize)]
struct JsonFinding<'a> {
    rule: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    other: Option<u8>,
    message: &'a str,
}

/// Every file with its findings: `{"files": [{"path", "findings": [...]}]}`. A pixel finding
/// has `x` and `y`, a palette finding `index` and, for a pair, `other`.
pub fn json(reports: &[FileReport]) -> String {
    let files = reports
        .iter()
        .map(|report| JsonFile {
            path: slash_path(&report.path),
            findings: report.items.iter().map(json_finding).collect(),
        })
        .collect();
    to_json(&JsonReport { files })
}

#[derive(Serialize)]
struct JsonError {
    error: String,
}

/// The JSON for a run that an error stopped before it could report on files:
/// `{"error": "<path>: <reason>"}`, the stderr line without `octo: ` and with `/` in the
/// path.
pub fn json_error(error: &CliError) -> String {
    let error = match error.path() {
        Some(path) => format!("{}: {}", slash_path(path), error.reason()),
        None => error.reason().to_string(),
    };
    to_json(&JsonError { error })
}

fn json_finding(item: &Item) -> JsonFinding<'_> {
    let (x, y, index, other) = match item.place {
        Place::Pixel { x, y } => (Some(x), Some(y), None, None),
        Place::Palette { index, other } => (None, None, Some(index), other),
    };
    JsonFinding {
        rule: item.rule.id(),
        x,
        y,
        index,
        other,
        message: &item.message,
    }
}

/// Pretty JSON with a final line break. The types here are plain structs, strings and
/// numbers, which `serde_json` always writes.
fn to_json(value: &impl Serialize) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

#[derive(Serialize)]
struct Sarif {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: [SarifRun; 1],
}

#[derive(Serialize)]
struct SarifRun {
    tool: SarifTool,
    invocations: [SarifInvocation; 1],
    results: Vec<SarifResult>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifInvocation {
    execution_successful: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_execution_notifications: Vec<SarifNotification>,
}

#[derive(Serialize)]
struct SarifNotification {
    level: &'static str,
    message: SarifText,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locations: Vec<SarifFileLocation>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifFileLocation {
    physical_location: SarifFile,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifFile {
    artifact_location: SarifArtifact,
}

#[derive(Serialize)]
struct SarifTool {
    driver: SarifDriver,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifDriver {
    name: &'static str,
    version: &'static str,
    information_uri: &'static str,
    rules: Vec<SarifRule>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRule {
    id: &'static str,
    short_description: SarifText,
    full_description: SarifText,
    help: SarifText,
    default_configuration: SarifConfiguration,
}

#[derive(Serialize)]
struct SarifText {
    text: String,
}

#[derive(Serialize)]
struct SarifConfiguration {
    level: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult {
    rule_id: &'static str,
    rule_index: usize,
    level: &'static str,
    message: SarifText,
    locations: [SarifLocation; 1],
    partial_fingerprints: SarifFingerprints,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLocation {
    physical_location: SarifPhysicalLocation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifPhysicalLocation {
    artifact_location: SarifArtifact,
    region: SarifRegion,
}

#[derive(Serialize)]
struct SarifArtifact {
    uri: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRegion {
    start_line: u64,
    start_column: u64,
    end_line: u64,
    end_column: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifFingerprints {
    primary_location_line_hash: String,
}

/// SARIF 2.1.0 with the fields GitHub code scanning requires.
///
/// A pixel maps to line `y + 1` and column `x + 1`, and the message names the 0-based pixel.
/// A palette finding sits at line 1, column 1. Code scanning matches alerts across runs by
/// `primaryLocationLineHash`, which here is a hash of the rule and the place, because a hash of
/// a "line" of a PNG would change with any edit to the image.
///
/// Files that could not be checked make `executionSuccessful` false and each get a
/// notification, so a broken file does not look like a file whose alerts were fixed. An
/// error that stopped the whole run comes with no reports and gets a notification too.
pub fn sarif(reports: &[FileReport], rules: &[RuleName], errors: &[CliError]) -> String {
    let sarif_rules = rules.iter().map(|&name| sarif_rule(name)).collect();
    let mut results = Vec::new();
    for report in reports {
        let uri = uri(&report.path);
        for item in &report.items {
            let Some(rule_index) = rules.iter().position(|name| name.rule() == item.rule) else {
                continue;
            };
            results.push(sarif_result(item, rule_index, &uri));
        }
    }
    let driver = SarifDriver {
        name: "octo",
        version: env!("CARGO_PKG_VERSION"),
        information_uri: INFORMATION_URI,
        rules: sarif_rules,
    };
    let notifications = errors
        .iter()
        .map(|error| SarifNotification {
            level: "error",
            message: SarifText {
                text: sentence(error.reason()),
            },
            locations: error
                .path()
                .map(|path| SarifFileLocation {
                    physical_location: SarifFile {
                        artifact_location: SarifArtifact { uri: uri(path) },
                    },
                })
                .into_iter()
                .collect(),
        })
        .collect();
    to_json(&Sarif {
        schema: SARIF_SCHEMA,
        version: "2.1.0",
        runs: [SarifRun {
            tool: SarifTool { driver },
            invocations: [SarifInvocation {
                execution_successful: errors.is_empty(),
                tool_execution_notifications: notifications,
            }],
            results,
        }],
    })
}

fn sarif_result(item: &Item, rule_index: usize, uri: &str) -> SarifResult {
    let (line, column, message, key) = match item.place {
        Place::Pixel { x, y } => (
            u64::from(y) + 1,
            u64::from(x) + 1,
            sentence(&format!("Pixel ({x}, {y}): {}", item.message)),
            format!("{} {x} {y}", item.rule.id()),
        ),
        Place::Palette { index, other } => (
            1,
            1,
            sentence(&item.message),
            match other {
                Some(other) => format!("{} {index} {other}", item.rule.id()),
                None => format!("{} {index}", item.rule.id()),
            },
        ),
    };
    SarifResult {
        rule_id: item.rule.id(),
        rule_index,
        level: "warning",
        message: SarifText { text: message },
        locations: [SarifLocation {
            physical_location: SarifPhysicalLocation {
                artifact_location: SarifArtifact {
                    uri: uri.to_string(),
                },
                region: SarifRegion {
                    start_line: line,
                    start_column: column,
                    end_line: line,
                    end_column: column + 1,
                },
            },
        }],
        partial_fingerprints: SarifFingerprints {
            primary_location_line_hash: format!("{:016x}:1", fnv1a(key.as_bytes())),
        },
    }
}

/// The text with a capital first letter and a final period, unless it has one.
fn sentence(text: &str) -> String {
    let mut sentence = capitalized(text);
    if !sentence.ends_with('.') {
        sentence.push('.');
    }
    sentence
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// 64-bit FNV-1a.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The descriptions of a rule, for SARIF: short, full and help.
fn descriptions(rule: Rule) -> (&'static str, &'static str, &'static str) {
    match rule {
        Rule::OrphanPixel => (
            "Orphan pixel",
            "A pixel with no neighbour of its own color among its 8 neighbours.",
            "A lone pixel reads as noise. Give it the color of a neighbour or remove it. `octo lint --fix` gives it the most common color among its neighbours.",
        ),
        Rule::DoublePixel => (
            "Double pixel",
            "The corner pixel of an L that makes a 1-pixel line look 2 pixels thick.",
            "Remove the corner pixel so the line steps diagonally. `octo lint --fix` gives it the most common color among its neighbours of other colors.",
        ),
        Rule::OffPalette => (
            "Off-palette color",
            "A pixel whose color is not in the project palette.",
            "Use a palette color. `octo lint --fix` picks the nearest palette color in OKLab.",
        ),
        Rule::SemiTransparentPixel => (
            "Semi-transparent pixel",
            "A pixel whose alpha is neither 0 nor 255.",
            "Make the pixel fully opaque or fully transparent. `octo lint --fix` sets alpha 128 and above to 255 and lower alpha to 0.",
        ),
        Rule::UnusedColor => (
            "Unused color",
            "A color of the image's palette that no pixel uses.",
            "Remove the color from the palette. `octo lint --fix` removes it and renumbers the colors after it.",
        ),
        Rule::NearDuplicateColor => (
            "Near-duplicate colors",
            "Two palette colors that look almost the same.",
            "Merge the two colors. `octo lint --fix` keeps the lower index for an image's own palette.",
        ),
        _ => (
            "Lint rule",
            "A lint rule.",
            "See the octo-lib documentation.",
        ),
    }
}

fn sarif_rule(name: RuleName) -> SarifRule {
    let rule = name.rule();
    let (short, full, help) = descriptions(rule);
    SarifRule {
        id: rule.id(),
        short_description: SarifText {
            text: short.to_string(),
        },
        full_description: SarifText {
            text: full.to_string(),
        },
        help: SarifText {
            text: help.to_string(),
        },
        default_configuration: SarifConfiguration { level: "warning" },
    }
}

/// A URI reference for a path: relative paths stay relative to the folder the tool runs in,
/// which GitHub reads as the repository root, so `octo` should run there; absolute paths
/// become `file://` URIs. Bytes outside the unreserved set and `/` are percent-encoded. The
/// bytes are the raw bytes of the path, so on Unix two paths that are not UTF-8 and differ
/// only in invalid bytes still get two URIs.
fn uri(path: &Path) -> String {
    let mut parts = Vec::new();
    let mut prefix = None;
    let mut absolute = false;
    for component in path.components() {
        match component {
            Component::Prefix(p) => prefix = Some(p.as_os_str().to_string_lossy().into_owned()),
            Component::RootDir => absolute = true,
            Component::CurDir => {}
            Component::ParentDir => parts.push("..".to_string()),
            Component::Normal(part) => parts.push(encode(part.as_encoded_bytes())),
        }
    }
    let joined = parts.join("/");
    match (prefix, absolute) {
        // A Windows drive, for example `C:`, as in `file:///C:/art/hero.png`.
        (Some(prefix), _) => format!("file:///{prefix}/{joined}"),
        (None, true) => format!("file:///{joined}"),
        (None, false) => joined,
    }
}

fn encode(part: &[u8]) -> String {
    let mut encoded = String::with_capacity(part.len());
    for &byte in part {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn reports() -> Vec<FileReport> {
        vec![FileReport {
            path: PathBuf::from("art/hero sprite.png"),
            items: vec![
                Item {
                    rule: Rule::OrphanPixel,
                    place: Place::Pixel { x: 3, y: 4 },
                    message: "no neighbour has the same color".to_string(),
                },
                Item {
                    rule: Rule::NearDuplicateColor,
                    place: Place::Palette {
                        index: 1,
                        other: Some(2),
                    },
                    message: "palette colors 1 and 2 look almost the same".to_string(),
                },
            ],
        }]
    }

    #[test]
    fn text_has_one_line_per_finding() {
        assert_eq!(
            text(&reports()),
            "art/hero sprite.png:5:4: orphan-pixel pixel (3, 4): no neighbour has the same color\n\
             art/hero sprite.png: near-duplicate-color palette colors 1 and 2 look almost the same\n"
        );
    }

    #[test]
    fn github_has_one_command_per_finding() {
        assert_eq!(
            github(&reports()),
            "::warning file=art/hero sprite.png,line=5,col=4,title=orphan-pixel::Pixel (3, 4): no neighbour has the same color\n\
             ::warning file=art/hero sprite.png,title=near-duplicate-color::Palette colors 1 and 2 look almost the same\n"
        );
    }

    #[test]
    fn github_escapes_paths_and_messages() {
        assert_eq!(escape_data("50% a\r\nb:c,d"), "50%25 a%0D%0Ab:c,d");
        assert_eq!(escape_property("a:b,c%\n"), "a%3Ab%2Cc%25%0A");
        let mut reports = reports();
        reports[0].path = PathBuf::from("a,b:c.png");
        reports[0].items[1].message = "x%y\nz".to_string();
        let text = github(&reports);
        assert!(text.contains("file=a%2Cb%3Ac.png,"), "{text}");
        assert!(text.ends_with("::X%25y%0Az\n"), "{text}");
    }

    #[test]
    fn json_has_positions_or_indices() {
        let value: serde_json::Value = serde_json::from_str(&json(&reports())).unwrap();
        let findings = &value["files"][0]["findings"];
        assert_eq!(value["files"][0]["path"], "art/hero sprite.png");
        assert_eq!(
            (findings[0]["x"].as_u64(), findings[0]["index"].as_u64()),
            (Some(3), None)
        );
        assert_eq!(
            (findings[1]["index"].as_u64(), findings[1]["other"].as_u64()),
            (Some(1), Some(2))
        );
    }

    #[test]
    fn sarif_has_what_github_requires() {
        let value: serde_json::Value =
            serde_json::from_str(&sarif(&reports(), &RuleName::ALL, &[])).unwrap();
        assert_eq!(value["version"], "2.1.0");
        assert_eq!(value["$schema"], SARIF_SCHEMA);
        let run = &value["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "octo");
        assert_eq!(run["invocations"][0]["executionSuccessful"], true);
        assert!(run["invocations"][0]["toolExecutionNotifications"].is_null());
        for rule in run["tool"]["driver"]["rules"].as_array().unwrap() {
            for field in ["shortDescription", "fullDescription", "help"] {
                assert!(!rule[field]["text"].as_str().unwrap().is_empty());
            }
        }
        let result = &run["results"][0];
        assert_eq!(result["ruleId"], "orphan-pixel");
        assert_eq!(result["ruleIndex"], 0);
        assert_eq!(
            result["message"]["text"],
            "Pixel (3, 4): no neighbour has the same color."
        );
        let location = &result["locations"][0]["physicalLocation"];
        assert_eq!(location["artifactLocation"]["uri"], "art/hero%20sprite.png");
        let region = &location["region"];
        assert_eq!(
            [
                &region["startLine"],
                &region["startColumn"],
                &region["endLine"],
                &region["endColumn"]
            ],
            [5, 4, 5, 5]
        );
        assert!(result["partialFingerprints"]["primaryLocationLineHash"].is_string());
        assert_eq!(run["results"][1]["ruleIndex"], 5);
        assert_eq!(
            run["results"][1]["message"]["text"],
            "Palette colors 1 and 2 look almost the same."
        );
    }

    #[test]
    fn sarif_lists_only_the_rules_that_ran() {
        let value: serde_json::Value =
            serde_json::from_str(&sarif(&reports(), &[RuleName::NearDuplicateColor], &[])).unwrap();
        let run = &value["runs"][0];
        assert_eq!(run["tool"]["driver"]["rules"].as_array().unwrap().len(), 1);
        assert_eq!(run["results"].as_array().unwrap().len(), 1);
        assert_eq!(run["results"][0]["ruleIndex"], 0);
    }

    #[test]
    fn sarif_reports_files_that_failed() {
        let errors = [
            CliError::file(Path::new("bad.png"), "PNG codec error: x"),
            CliError::file(Path::new("art"), "cannot read: permission denied"),
        ];
        let value: serde_json::Value =
            serde_json::from_str(&sarif(&reports(), &RuleName::ALL, &errors)).unwrap();
        let invocation = &value["runs"][0]["invocations"][0];
        assert_eq!(invocation["executionSuccessful"], false);
        let notifications = invocation["toolExecutionNotifications"].as_array().unwrap();
        assert_eq!(notifications.len(), 2);
        assert_eq!(notifications[0]["level"], "error");
        assert_eq!(notifications[0]["message"]["text"], "PNG codec error: x.");
        assert_eq!(
            notifications[1]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "art"
        );
    }

    #[test]
    fn sentences_end_with_one_period() {
        assert_eq!(sentence("broken"), "Broken.");
        assert_eq!(sentence("ends with a period."), "Ends with a period.");
        assert_eq!(sentence("version 1.2"), "Version 1.2.");
        assert_eq!(sentence(""), ".");
        let error = CliError::file(Path::new("a.png"), "the chunk is too long.");
        let value: serde_json::Value =
            serde_json::from_str(&sarif(&[], &RuleName::ALL, &[error])).unwrap();
        let notification = &value["runs"][0]["invocations"][0]["toolExecutionNotifications"][0];
        assert_eq!(notification["message"]["text"], "The chunk is too long.");
    }

    #[test]
    fn json_errors_name_the_path() {
        let value: serde_json::Value = serde_json::from_str(&json_error(&CliError::file(
            Path::new("a/b.hex"),
            "line 2: x",
        )))
        .unwrap();
        assert_eq!(value, serde_json::json!({"error": "a/b.hex: line 2: x"}));
        let value: serde_json::Value =
            serde_json::from_str(&json_error(&CliError::usage("no PNG files found"))).unwrap();
        assert_eq!(value, serde_json::json!({"error": "no PNG files found"}));
    }

    #[test]
    #[cfg(unix)]
    fn uris_keep_paths_that_are_not_utf8_apart() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let a = uri(Path::new(OsStr::from_bytes(b"a\xff.png")));
        let b = uri(Path::new(OsStr::from_bytes(b"a\xfe.png")));
        assert_eq!((a.as_str(), b.as_str()), ("a%FF.png", "a%FE.png"));
    }

    #[test]
    fn uris_are_relative_or_file_uris() {
        assert_eq!(uri(Path::new("./a/b.png")), "a/b.png");
        assert_eq!(uri(Path::new("../a/b c#.png")), "../a/b%20c%23.png");
        assert_eq!(uri(Path::new("/srv/ż.png")), "file:///srv/%C5%BC.png");
    }

    #[test]
    fn slash_paths_keep_the_path_as_given() {
        assert_eq!(slash_path(Path::new("./a/b.png")), "./a/b.png");
        assert_eq!(slash_path(Path::new("/a/b.png")), "/a/b.png");
    }

    #[test]
    fn fingerprints_are_fnv1a() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
