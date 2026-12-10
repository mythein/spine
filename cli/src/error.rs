//! The one error type every command returns.

use std::fmt;

/// An error that ends the command: a headline, optional detail lines and the
/// process exit code. `main` prints it to standard error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub message: String,
    pub details: Option<String>,
    pub exit_code: i32,
}

/// Exit code of any failed command. Usage errors exit with 2 (set by the
/// argument parser) and an interrupted prompt with 130.
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_INTERRUPTED: i32 = 130;

impl CliError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            details: None,
            exit_code: EXIT_FAILURE,
        }
    }

    pub fn with_details(message: impl Into<String>, details: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            details: Some(details.into()),
            exit_code: EXIT_FAILURE,
        }
    }

    /// The user pressed Ctrl-C at a prompt: nothing to report, exit 130.
    pub fn interrupted() -> Self {
        Self {
            message: String::new(),
            details: None,
            exit_code: EXIT_INTERRUPTED,
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        if let Some(details) = &self.details {
            write!(f, "\n{details}")?;
        }
        Ok(())
    }
}

impl std::error::Error for CliError {}

pub type Result<T> = std::result::Result<T, CliError>;
