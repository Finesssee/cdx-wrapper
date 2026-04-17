//! Typed error classes for cdx-wrapper.
//!
//! `anyhow::Error` remains the default propagation type across the codebase because
//! most failures are surfaced to a human through a CLI exit message. This module
//! defines a small set of *classes* that let callers branch on the failure kind
//! without string-matching messages.
//!
//! Usage pattern:
//! ```ignore
//! use cdx_wrapper::errors::{AppError, IoContextExt};
//!
//! fn load_config(path: &std::path::Path) -> Result<String, AppError> {
//!     std::fs::read_to_string(path).io_context("load config", path)
//! }
//! ```
//!
//! Downstream code that just wants to bubble up can still use `anyhow::Result`;
//! `AppError` implements `std::error::Error` and converts cleanly via `?`.

use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Top-level error class for cdx-wrapper internals.
#[derive(Debug, Error)]
pub enum AppError {
    /// An I/O failure tied to a specific path and a human-friendly action label.
    #[error("{action} at {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// A parse failure for structured input (JSON/TOML/etc.) tied to a path.
    #[error("failed to parse {what} at {path}: {source}")]
    Parse {
        what: &'static str,
        path: PathBuf,
        #[source]
        source: anyhow::Error,
    },

    /// A referenced account could not be resolved.
    #[error("account `{name}` is not recognized")]
    UnknownAccount { name: String },

    /// A required external binary (codex, codex-session, cdx-panel, …) was not found.
    #[error("required binary `{name}` was not found")]
    MissingBinary { name: String },

    /// A configuration value was invalid.
    #[error("invalid configuration for {field}: {reason}")]
    InvalidConfig { field: &'static str, reason: String },

    /// A fallback category for anything that doesn't fit a typed variant yet.
    /// New call sites should prefer one of the typed variants above.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl AppError {
    /// Construct an `Io` variant attached to a specific path.
    pub fn io(action: &'static str, path: impl AsRef<Path>, source: io::Error) -> Self {
        AppError::Io {
            action,
            path: path.as_ref().to_path_buf(),
            source,
        }
    }

    /// Construct a `Parse` variant attached to a specific path.
    pub fn parse(
        what: &'static str,
        path: impl AsRef<Path>,
        source: impl Into<anyhow::Error>,
    ) -> Self {
        AppError::Parse {
            what,
            path: path.as_ref().to_path_buf(),
            source: source.into(),
        }
    }

    /// Construct an `UnknownAccount` variant.
    pub fn unknown_account(name: impl Into<String>) -> Self {
        AppError::UnknownAccount { name: name.into() }
    }

    /// Construct a `MissingBinary` variant.
    pub fn missing_binary(name: impl Into<String>) -> Self {
        AppError::MissingBinary { name: name.into() }
    }

    /// Construct an `InvalidConfig` variant.
    pub fn invalid_config(field: &'static str, reason: impl Into<String>) -> Self {
        AppError::InvalidConfig {
            field,
            reason: reason.into(),
        }
    }
}

/// Extension trait that attaches path-aware context to an `io::Result`.
pub trait IoContextExt<T> {
    /// Convert `io::Result<T>` into `Result<T, AppError>` with a path + action label.
    fn io_context(self, action: &'static str, path: impl AsRef<Path>) -> Result<T, AppError>;
}

impl<T> IoContextExt<T> for Result<T, io::Error> {
    fn io_context(self, action: &'static str, path: impl AsRef<Path>) -> Result<T, AppError> {
        self.map_err(|source| AppError::io(action, path, source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_variant_formats_with_path_and_action() {
        let err = AppError::io(
            "read config",
            "/tmp/missing",
            io::Error::new(io::ErrorKind::NotFound, "no such file"),
        );
        let rendered = err.to_string();
        assert!(rendered.contains("read config"), "{rendered}");
        assert!(rendered.contains("/tmp/missing"), "{rendered}");
        assert!(rendered.contains("no such file"), "{rendered}");
    }

    #[test]
    fn parse_variant_formats_what_and_path() {
        let err = AppError::parse("JSON", "/tmp/x.json", anyhow::anyhow!("unexpected token"));
        let rendered = err.to_string();
        assert!(rendered.contains("JSON"), "{rendered}");
        assert!(rendered.contains("/tmp/x.json"), "{rendered}");
    }

    #[test]
    fn unknown_account_and_missing_binary_constructors() {
        assert_eq!(
            AppError::unknown_account("alice").to_string(),
            "account `alice` is not recognized"
        );
        assert_eq!(
            AppError::missing_binary("codex").to_string(),
            "required binary `codex` was not found"
        );
    }

    #[test]
    fn invalid_config_includes_field_and_reason() {
        let err = AppError::invalid_config("base_home", "must be absolute");
        let rendered = err.to_string();
        assert!(rendered.contains("base_home"), "{rendered}");
        assert!(rendered.contains("must be absolute"), "{rendered}");
    }

    #[test]
    fn io_context_ext_maps_err_and_preserves_source() {
        let res: Result<String, io::Error> =
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "nope"));
        let mapped = res.io_context("read secret", "/etc/shadow");
        let err = mapped.expect_err("must be Err");
        let rendered = err.to_string();
        assert!(rendered.contains("read secret"), "{rendered}");
        assert!(rendered.contains("/etc/shadow"), "{rendered}");
        // The underlying io::Error should still be reachable via source().
        let source = std::error::Error::source(&err).expect("source present");
        assert!(source.to_string().contains("nope"));
    }

    #[test]
    fn from_anyhow_lands_in_other_variant() {
        let root = anyhow::anyhow!("boom");
        let err: AppError = root.into();
        assert!(matches!(err, AppError::Other(_)));
    }

    #[test]
    fn other_variant_is_transparent() {
        let err: AppError = AppError::Other(anyhow::anyhow!("inner detail"));
        assert_eq!(err.to_string(), "inner detail");
    }
}
