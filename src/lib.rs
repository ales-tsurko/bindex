//! bindex indexes installed binaries by package and purpose.

mod cache;
mod cli;
mod config;
mod error;
mod fsutil;
mod index;
mod managers;
mod output;
mod pick;
mod probe;
mod search;
mod text;

pub use cli::run;
pub use error::{Error, Result};
