//! Command-line interface.

use std::io;

use thiserror::Error;
pub(crate) use command::{Command, screen_size, terminal_width};
pub(crate) use list::write as write_list;
pub(crate) use progress::Progress;
pub(crate) use search::run as search;

pub(crate) mod command;
mod list;
mod progress;
mod search;

/// CLI errors.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// Interactive search cannot run without a terminal.
    #[error("interactive search requires a terminal")]
    Interactive,

    /// Standard output failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Result type used by CLI rendering.
pub(crate) type Result<T> = std::result::Result<T, Error>;
