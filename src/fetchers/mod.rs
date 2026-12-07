//! Description fetchers and their ordered registry.

use std::io;

use thiserror::Error;
pub(crate) use abstractions::{
    Binary, Classified, Context, Description, Environment, Fetcher, FetcherBase,
    MAX_DESCRIPTION_CHARS, ManagerFetcher, Ownership, PackageBackend, PackageFacts, Registry,
    Reporter, Source, Stage,
};
pub(crate) use implementations::{
    BrewManager, CargoManager, HelpFetcher, ManFetcher, NodejsManager, PythonFetcher, UvManager,
};

mod abstractions;
mod implementations;

/// Errors produced while preparing fetchers.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// An operating-system operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),

    /// A JSON document could not be parsed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),

    /// A required command could not be started.
    #[error("failed to run {program}: {source}")]
    Command {
        /// Program name.
        program: String,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },

    /// A fetcher-specific failure.
    #[error("{0}")]
    Message(String),
}

/// Result type used by fetchers.
pub(crate) type Result<T> = std::result::Result<T, Error>;
