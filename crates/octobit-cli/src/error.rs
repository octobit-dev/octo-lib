//! The one error type of the tool: an optional path and a reason, printed as one line.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// An error that stops a command or the work on one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// The file the error is about, if any.
    path: Option<PathBuf>,
    /// What went wrong, without a trailing period.
    reason: String,
}

impl CliError {
    /// An error about a file.
    pub fn file(path: &Path, reason: impl fmt::Display) -> CliError {
        CliError {
            path: Some(path.to_path_buf()),
            reason: reason.to_string(),
        }
    }

    /// An error about the command line, with no file.
    pub fn usage(reason: impl fmt::Display) -> CliError {
        CliError {
            path: None,
            reason: reason.to_string(),
        }
    }

    /// An error from reading `path`.
    pub fn read(path: &Path, error: &io::Error) -> CliError {
        CliError::file(path, format!("cannot read: {}", io_reason(error)))
    }

    /// An error from writing `path`.
    pub fn write(path: &Path, error: &io::Error) -> CliError {
        CliError::file(path, format!("cannot write: {}", io_reason(error)))
    }

    /// The file the error is about, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// What went wrong.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.path {
            Some(path) => write!(f, "{}: {}", path.display(), self.reason),
            None => write!(f, "{}", self.reason),
        }
    }
}

/// The same message for the common I/O errors on every platform; otherwise the system's
/// message without its ` (os error N)` suffix, starting in lowercase.
pub fn io_reason(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "no such file or directory".to_string(),
        io::ErrorKind::PermissionDenied => "permission denied".to_string(),
        io::ErrorKind::IsADirectory => "is a directory".to_string(),
        _ => without_os_error(&error.to_string()),
    }
}

/// `No space left on device (os error 28)` becomes `no space left on device`.
fn without_os_error(message: &str) -> String {
    let message = match message.rfind(" (os error ") {
        Some(end) if message.ends_with(')') => &message[..end],
        _ => message,
    };
    let mut chars = message.chars();
    match (chars.next(), chars.next()) {
        (Some(first), Some(second)) if first.is_uppercase() && !second.is_uppercase() => first
            .to_lowercase()
            .chain(message.chars().skip(1))
            .collect(),
        _ => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_puts_the_path_first() {
        let error = CliError::file(Path::new("a/b.png"), "broken");
        assert_eq!(error.to_string(), "a/b.png: broken");
        assert_eq!(CliError::usage("no files").to_string(), "no files");
    }

    #[test]
    fn io_errors_read_the_same_everywhere() {
        let missing = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(
            CliError::read(Path::new("x.png"), &missing).to_string(),
            "x.png: cannot read: no such file or directory"
        );
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(
            CliError::write(Path::new("x.png"), &denied).to_string(),
            "x.png: cannot write: permission denied"
        );
    }

    #[test]
    fn os_errors_lose_their_number() {
        assert_eq!(
            without_os_error("No space left on device (os error 28)"),
            "no space left on device"
        );
        assert_eq!(
            without_os_error("File too large (os error 27)"),
            "file too large"
        );
        assert_eq!(without_os_error("EOF (x)"), "EOF (x)");
        assert_eq!(without_os_error(""), "");
        let full = io::Error::from_raw_os_error(28);
        assert!(
            !io_reason(&full).contains("os error"),
            "{}",
            io_reason(&full)
        );
    }
}
