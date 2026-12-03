//! Index construction, ownership, and entry model.

mod builder;
mod cache;
mod entry;

pub(crate) use builder::IndexBuilder;
pub(crate) use cache::Cache;
pub(crate) use entry::Entry;
