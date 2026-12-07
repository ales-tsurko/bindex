//! Concrete fetchers.

mod brew;
mod cargo;
mod help;
mod man;
mod nodejs;
mod python;
mod uv;

pub(crate) use brew::BrewManager;
pub(crate) use cargo::CargoManager;
pub(crate) use help::HelpFetcher;
pub(crate) use man::ManFetcher;
pub(crate) use nodejs::NodejsManager;
pub(crate) use python::PythonFetcher;
pub(crate) use uv::UvManager;
