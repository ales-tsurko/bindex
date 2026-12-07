//! bindex indexes installed binaries by package and purpose.

pub use app::run;

mod app;
mod cli;
mod config;
mod fetchers;
mod helpers;
mod indexer;
