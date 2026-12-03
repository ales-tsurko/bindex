//! bindex indexes installed binaries by package and purpose.

mod cli;
mod config;
mod error;
mod fsutil;
mod index;
mod managers;
mod probe;

pub use cli::run;
pub use error::{Error, Result};
