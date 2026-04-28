//! Crate-local error types.
//!
//! Two layers, mirroring the parse/client split:
//! - [`ParseError`]: pure parse-time failures, raised from `parse::*`. No I/O.
//! - [`Error`]: runtime failures from `client::*`. Wraps `ParseError` plus
//!   the things that can only happen while shelling out (spawn failure,
//!   non-zero exit, timeout, refusing to run on a missing cwd).

use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Pure-parse failure raised by `crate::parse::*`.
#[derive(Debug, Error)]
pub enum ParseError {
    /// A required line was missing from the captured output.
    #[error("missing line: {0}")]
    MissingLine(&'static str),

    /// A line existed but didn't have the expected shape.
    #[error("unexpected line for {field}: {line:?}")]
    Unexpected { field: &'static str, line: String },

    /// A field was present but not parseable as the expected primitive.
    #[error("bad field {field}: {reason}")]
    BadField { field: &'static str, reason: String },

    /// A SHA appeared in output but failed `mogitor_domain::Sha::new`.
    #[error("bad sha {value:?}: {reason}")]
    BadSha { value: String, reason: String },

    /// A boolean field was neither `true` nor `false`.
    #[error("bad bool for {field}: {value:?}")]
    BadBool { field: &'static str, value: String },
}

/// Runtime failure raised by `crate::client::*`.
#[derive(Debug, Error)]
pub enum Error {
    /// `tokio::process::Command::spawn` failed (binary missing, exec rejected, …).
    #[error("failed to spawn git: {0}")]
    Spawn(#[source] io::Error),

    /// I/O failure while collecting child stdout/stderr.
    #[error("io error reading git output: {0}")]
    Io(#[source] io::Error),

    /// git exited non-zero. `code` is `None` if the child was killed by signal.
    #[error("git exited {code:?}: {stderr}")]
    NonZero { stderr: String, code: Option<i32> },

    /// Per-call timeout elapsed before git returned.
    #[error("git timed out")]
    Timeout,

    /// stdout couldn't be parsed.
    #[error("parse error: {0}")]
    Parse(#[from] ParseError),

    /// The supplied cwd does not exist; we refuse to invoke git on it.
    #[error("cwd does not exist: {0}")]
    ResolveFailed(PathBuf),
}
