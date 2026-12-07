//! Index construction and cache.

use std::io;

use thiserror::Error;
pub(crate) use builder::build;
pub(crate) use cache::Cache;
pub(crate) use entry::Entry;

mod builder;
mod cache;
mod entry;

/// Indexer errors.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// An operating-system operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),

    /// The worker pool could not be created.
    #[error("failed to build worker pool: {0}")]
    Pool(#[from] rayon::ThreadPoolBuildError),

    /// A fetcher failed.
    #[error(transparent)]
    Fetcher(#[from] crate::fetchers::Error),

    /// The cached index could not be read or written.
    #[error("failed to parse cache at {path}: {source}")]
    Cache {
        /// Cache file path.
        path: std::path::PathBuf,
        /// Underlying parse error.
        #[source]
        source: serde_json::Error,
    },
}

/// Result type used by the indexer.
pub(crate) type Result<T> = std::result::Result<T, Error>;
