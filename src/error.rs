//! Error types for bindex.

use std::path::PathBuf;

use thiserror::Error;

/// Errors returned by bindex.
#[derive(Debug, Error)]
pub enum Error {
    /// An operating-system operation failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// A JSON document could not be parsed.
    #[error("failed to parse JSON: {0}")]
    Json(#[from] serde_json::Error),

    /// The cached index could not be parsed.
    #[error("failed to parse cache at {path}: {source}")]
    Cache {
        /// Cache file path.
        path: PathBuf,
        /// Underlying parse error.
        #[source]
        source: serde_json::Error,
    },

    /// No index exists yet.
    #[error("no index at {0}; run `bindex update`")]
    CacheMissing(PathBuf),

    /// The configuration file could not be read.
    #[error("failed to read config at {path}: {source}")]
    ConfigRead {
        /// Configuration file path.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The configuration file could not be parsed.
    #[error("failed to parse config at {path}: {source}")]
    ConfigParse {
        /// Configuration file path.
        path: PathBuf,
        /// Underlying parse error.
        #[source]
        source: toml::de::Error,
    },

    /// A configuration value is invalid.
    #[error("invalid config: {0}")]
    Config(String),

    /// A required command could not be started.
    #[error("failed to run {program}: {source}")]
    Command {
        /// Program name.
        program: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The interactive picker failed.
    #[error("fzf exited with status {0}")]
    Fzf(i32),
}

/// Result type used throughout bindex.
pub type Result<T> = std::result::Result<T, Error>;
