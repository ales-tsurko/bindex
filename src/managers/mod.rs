//! Package managers: abstractions, concrete implementations, and the registry.

mod abstractions;
mod implementations;

pub(crate) use abstractions::{
    Classified, DescriptionSource, Environment, ManagerBackend, ManagerMetadata, Metadata,
    PackageMeta, sanitize_field,
};
pub(crate) use implementations::Managers;
