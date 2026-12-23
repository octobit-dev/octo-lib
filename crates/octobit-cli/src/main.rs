//! `octo`, the command line tool of octo-lib: lint pixel art, convert PNG and palette files,
//! and export upscaled images, sprite sheets and animated GIFs.
//!
//! Exit codes: 0 when everything went well and lint found nothing, 1 when lint found
//! something, 2 on a usage, read, decode or write error. Every error prints one line to
//! stderr: `octo: <path>: <reason>`, or `octo: <reason>` when no file is involved. A usage
//! error from the argument parser can add a second line with a tip, such as the name of a
//! similar command or option.

#![forbid(unsafe_code)]

mod cli;
mod colors;
mod convert;
mod error;
mod export;
mod files;
mod lint;
mod report;

use std::io::Write;
use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;

use crate::cli::{Cli, Command, ExportCommand};
use crate::error::CliError;

/// Exit code for lint findings.
const FINDINGS: u8 = 1;
/// Exit code for usage, read, decode and write errors.
const ERROR: u8 = 2;

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return usage_error(&error),
    };
    let result = match cli.command {
        Command::Lint(args) => lint::run(&args),
        Command::Convert(args) => convert::run(&args).map(|()| lint::Outcome::Clean),
        Command::Export { command } => match command {
            ExportCommand::Upscale(args) => export::upscale(&args),
            ExportCommand::Sheet(args) => export::sheet(&args),
            ExportCommand::Gif(args) => export::gif(&args),
        }
        .map(|()| lint::Outcome::Clean),
    };
    match result {
        Ok(lint::Outcome::Clean) => ExitCode::SUCCESS,
        Ok(lint::Outcome::Findings) => ExitCode::from(FINDINGS),
        Ok(lint::Outcome::Failed) => ExitCode::from(ERROR),
        Err(error) => {
            report_error(&error);
            ExitCode::from(ERROR)
        }
    }
}

/// Prints an error line to stderr. A failed write to stderr is ignored, because there is
/// nowhere left to report it.
fn report_error(error: &CliError) {
    let _ = writeln!(std::io::stderr(), "octo: {error}");
}

/// Prints help and the version to stdout with exit code 0, and turns every other parse error
/// into one line with exit code 2.
fn usage_error(error: &clap::Error) -> ExitCode {
    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            let _ = write!(std::io::stdout(), "{error}");
            ExitCode::SUCCESS
        }
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            report_error(&CliError::usage("a command is required (see --help)"));
            ExitCode::from(ERROR)
        }
        _ => {
            report_error(&CliError::usage(clap_reason(&error.to_string())));
            ExitCode::from(ERROR)
        }
    }
}

/// The first paragraph of a clap error on one line, without its `error: ` prefix, with a
/// pointer to `--help`, and clap's tips, such as a similar command, each on a line of its own.
fn clap_reason(message: &str) -> String {
    let paragraph = message.split("\n\n").next().unwrap_or_default();
    let words: Vec<&str> = paragraph.split_whitespace().collect();
    let reason = words.join(" ");
    let reason = reason.strip_prefix("error: ").unwrap_or(&reason);
    let tips: String = message
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("tip: "))
        .map(|line| format!("\n  {line}"))
        .collect();
    format!("{reason} (see --help){tips}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clap_reason_keeps_the_first_paragraph_and_the_tips() {
        let message = "error: unexpected argument '--x' found\n\n  tip: try '-- --x'\n";
        assert_eq!(
            clap_reason(message),
            "unexpected argument '--x' found (see --help)\n  tip: try '-- --x'"
        );
        let message = "error: the following required arguments were not provided:\n  <PATH>...\n\nUsage: octo lint\n";
        assert_eq!(
            clap_reason(message),
            "the following required arguments were not provided: <PATH>... (see --help)"
        );
        assert_eq!(clap_reason(""), " (see --help)");
    }
}
