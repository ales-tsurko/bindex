//! Fetcher abstractions: ownership, descriptions, context, and the registry.

use std::{
    collections::BTreeMap,
    env, fmt,
    path::{Path, PathBuf},
};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    fetchers::{Error, Result},
    helpers::{canonicalize, clean, command_stdout},
};

/// Longest description kept in the index.
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 300;

/// Stable identity and display name for a package source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Source {
    pub(crate) id: String,
    pub(crate) name: String,
}

impl Source {
    pub(crate) fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    pub(crate) fn unmanaged() -> Self {
        Self::new("dev.bindex.unmanaged", "unmanaged")
    }

    pub(crate) fn user_override() -> Self {
        Self::new("dev.bindex.override", "user override")
    }
}

/// Facts about the package a binary comes from.
#[derive(Debug, Clone, Default)]
pub(crate) struct PackageFacts {
    pub(crate) package: String,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
}

/// Ownership and facts supplied by a package backend.
#[derive(Debug, Clone, Default)]
pub(crate) struct Classified {
    pub(crate) package: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) package_description: Option<String>,
}

impl Classified {
    pub(crate) fn from_facts(facts: Option<&PackageFacts>, fallback: Option<String>) -> Self {
        Self {
            package: facts.map(|facts| facts.package.clone()).or(fallback),
            version: facts.and_then(|facts| facts.version.clone()),
            package_description: facts
                .and_then(|facts| facts.description.as_deref())
                .and_then(clean),
        }
    }
}

/// Ownership resolved for one executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ownership {
    pub(crate) manager: Source,
    pub(crate) package: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) package_description: Option<String>,
}

/// One discovered executable.
#[derive(Debug, Clone)]
pub(crate) struct Binary {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) canonical: PathBuf,
}

impl Binary {
    pub(crate) fn new(name: String, path: PathBuf, canonical: PathBuf) -> Self {
        Self {
            name,
            path,
            canonical,
        }
    }
}

/// Everything a fetcher needs to describe one binary.
pub(crate) struct Context<'a> {
    pub(crate) binary: &'a Binary,
    pub(crate) owner: Option<&'a Ownership>,
    pub(crate) package_binary_count: usize,
}

/// A description returned by a fetcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Description {
    pub(crate) text: String,
    pub(crate) source: Source,
    pub(crate) owner: Option<String>,
}

/// Paths discovered from the environment.
#[derive(Debug)]
pub(crate) struct Environment {
    pub(crate) home: PathBuf,
    pub(crate) path_dirs: Vec<PathBuf>,
    pub(crate) brew_prefix: Option<PathBuf>,
    pub(crate) brew_cellar: Option<PathBuf>,
    pub(crate) cargo_home: PathBuf,
    pub(crate) npm_prefix: Option<PathBuf>,
    pub(crate) bun_install: PathBuf,
    pub(crate) uv_tool_dir: PathBuf,
}

impl Environment {
    /// Discover installation roots and the current `PATH`.
    pub(crate) fn discover() -> Result<Self> {
        let home = dirs::home_dir().ok_or_else(|| Error::Message(String::from("no home")))?;
        let home = canonicalize(&home);

        let path_dirs = env::var_os("PATH")
            .map(|value| env::split_paths(&value).collect())
            .unwrap_or_default();

        let brew_prefix = command_stdout("brew", &["--prefix"])
            .map(PathBuf::from)
            .map(|path| canonicalize(&path));
        let brew_cellar = brew_prefix.as_ref().map(|prefix| prefix.join("Cellar"));

        let cargo_home = env_path("CARGO_HOME").unwrap_or_else(|| home.join(".cargo"));
        let npm_prefix = command_stdout("npm", &["prefix", "-g"])
            .map(PathBuf::from)
            .map(|path| canonicalize(&path));
        let bun_install = env_path("BUN_INSTALL").unwrap_or_else(|| home.join(".bun"));
        let uv_tool_dir = env_path("UV_TOOL_DIR").unwrap_or_else(|| {
            env_path("XDG_DATA_HOME")
                .unwrap_or_else(|| home.join(".local").join("share"))
                .join("uv")
                .join("tools")
        });

        Ok(Self {
            home,
            path_dirs,
            brew_prefix,
            brew_cellar,
            cargo_home: canonicalize(&cargo_home),
            npm_prefix,
            bun_install: canonicalize(&bun_install),
            uv_tool_dir: canonicalize(&uv_tool_dir),
        })
    }
}

/// Receives indexing events without knowing how they are displayed.
pub(crate) trait Reporter: Sync {
    fn info(&self, message: &str);
    fn stage(&self, message: &str, total: usize) -> Option<Box<dyn Stage + '_>>;
    fn fetcher_started(&self, id: &str, name: &str);
    fn fetcher_finished(&self, id: &str, name: &str, succeeded: bool);
}

/// One unit of work inside a stage.
pub(crate) trait Stage: Sync {
    fn advance(&self);
}

/// Identity and directories shared by fetchers and package backends.
pub(crate) trait FetcherBase: fmt::Debug + Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;

    fn source(&self) -> Source {
        Source::new(self.id(), self.name())
    }

    fn bin_dirs(&self, _environment: &Environment) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// Interface implemented by every registered fetcher.
pub(crate) trait Fetcher: FetcherBase {
    fn prepare(&mut self, _environment: &Environment, _reporter: &dyn Reporter) -> Result<()> {
        Ok(())
    }

    fn claim(&self, _environment: &Environment, _binary: &Binary) -> Option<Ownership> {
        None
    }

    fn prepare_descriptions(&mut self, _binaries: &[Binary], _reporter: &dyn Reporter) {}

    fn describe(&self, _context: &Context<'_>) -> Option<Description> {
        None
    }

    fn restore_cache(&mut self, _cache: Value) {}

    fn cache(&self) -> Option<Value> {
        None
    }
}

/// Package-specific metadata loading and ownership classification.
///
/// `Metadata` is opaque to the adapter: each manager defines its own keys.
pub(crate) trait PackageBackend: FetcherBase {
    type Metadata: fmt::Debug + Default + Send + Sync;

    fn load(&self, environment: &Environment) -> Result<Self::Metadata>;
    fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &Self::Metadata,
    ) -> Option<Classified>;
}

/// Adapts a package backend into a fetcher that claims and describes binaries.
#[derive(Debug)]
pub(crate) struct ManagerFetcher<B: PackageBackend> {
    backend: B,
    metadata: B::Metadata,
}

impl<B: PackageBackend> ManagerFetcher<B> {
    pub(crate) fn new(backend: B) -> Self {
        Self {
            backend,
            metadata: B::Metadata::default(),
        }
    }
}

impl<B: PackageBackend> FetcherBase for ManagerFetcher<B> {
    fn id(&self) -> &'static str {
        self.backend.id()
    }

    fn name(&self) -> &'static str {
        self.backend.name()
    }

    fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        self.backend.bin_dirs(environment)
    }
}

impl<B: PackageBackend> Fetcher for ManagerFetcher<B> {
    fn prepare(&mut self, environment: &Environment, _reporter: &dyn Reporter) -> Result<()> {
        self.metadata = self.backend.load(environment)?;
        Ok(())
    }

    fn claim(&self, environment: &Environment, binary: &Binary) -> Option<Ownership> {
        let classified =
            self.backend
                .classify(environment, &binary.canonical, &binary.name, &self.metadata)?;
        Some(Ownership {
            manager: self.source(),
            package: classified.package,
            version: classified.version,
            package_description: classified.package_description,
        })
    }

    fn describe(&self, context: &Context<'_>) -> Option<Description> {
        let owner = context.owner?;
        if owner.manager.id != self.id() || context.package_binary_count != 1 {
            return None;
        }
        let text = owner.package_description.as_deref()?;
        Some(Description {
            text: text.to_owned(),
            source: self.source(),
            owner: owner.package.clone(),
        })
    }
}

/// Ordered collection of fetchers.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    fetchers: Vec<Box<dyn Fetcher>>,
}

impl Registry {
    pub(crate) fn register<F: Fetcher + 'static>(&mut self, fetcher: F) {
        self.fetchers.push(Box::new(fetcher));
    }

    pub(crate) fn prepare(&mut self, environment: &Environment, reporter: &dyn Reporter) {
        let results = self
            .fetchers
            .par_iter_mut()
            .map(|fetcher| {
                let manager = fetcher.source();
                reporter.fetcher_started(&manager.id, &manager.name);
                let result = fetcher.prepare(environment, reporter);
                reporter.fetcher_finished(&manager.id, &manager.name, result.is_ok());
                (manager, result)
            })
            .collect::<Vec<_>>();

        for (manager, result) in results {
            if let Err(error) = result {
                reporter.info(&format!("{}: {error}", manager.name));
            }
        }
    }

    pub(crate) fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        self.fetchers
            .iter()
            .flat_map(|fetcher| fetcher.bin_dirs(environment))
            .collect()
    }

    pub(crate) fn claim(&self, environment: &Environment, binary: &Binary) -> Option<Ownership> {
        self.fetchers
            .iter()
            .find_map(|fetcher| fetcher.claim(environment, binary))
    }

    pub(crate) fn prepare_descriptions(&mut self, binaries: &[Binary], reporter: &dyn Reporter) {
        for fetcher in &mut self.fetchers {
            fetcher.prepare_descriptions(binaries, reporter);
        }
    }

    pub(crate) fn describe(&self, context: &Context<'_>) -> Option<Description> {
        self.fetchers
            .iter()
            .find_map(|fetcher| fetcher.describe(context))
    }

    pub(crate) fn restore(&mut self, cache: &BTreeMap<String, Value>) {
        for fetcher in &mut self.fetchers {
            if let Some(payload) = cache.get(fetcher.id()) {
                fetcher.restore_cache(payload.clone());
            }
        }
    }

    pub(crate) fn cache(&self) -> BTreeMap<String, Value> {
        self.fetchers
            .iter()
            .filter_map(|fetcher| Some((fetcher.id().to_owned(), fetcher.cache()?)))
            .collect()
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).map(PathBuf::from)
}

#[cfg(test)]
impl Reporter for () {
    fn info(&self, _message: &str) {}

    fn stage(&self, _message: &str, _total: usize) -> Option<Box<dyn Stage + '_>> {
        None
    }

    fn fetcher_started(&self, _id: &str, _name: &str) {}

    fn fetcher_finished(&self, _id: &str, _name: &str, _succeeded: bool) {}
}

#[cfg(test)]
pub(crate) fn test_environment(root: &Path) -> Environment {
    Environment {
        home: root.to_path_buf(),
        path_dirs: Vec::new(),
        brew_prefix: None,
        brew_cellar: None,
        cargo_home: root.join("cargo"),
        npm_prefix: None,
        bun_install: root.join("bun"),
        uv_tool_dir: root.join("uv"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Classified, PackageFacts, Source, test_environment};

    #[test]
    fn classifies_package_metadata() {
        let meta = PackageFacts {
            package: String::from("package"),
            version: Some(String::from("1.0")),
            description: Some(String::from("  useful\n tool ")),
        };
        let classified = Classified::from_facts(Some(&meta), None);
        assert_eq!(classified.package.as_deref(), Some("package"));
        assert_eq!(classified.version.as_deref(), Some("1.0"));
        assert_eq!(
            classified.package_description.as_deref(),
            Some("useful tool")
        );
    }

    #[test]
    fn manager_identity_is_owned() {
        let metadata = Source::new("sh.brew", "Homebrew");
        assert_eq!(metadata.id, "sh.brew");
        assert_eq!(metadata.name, "Homebrew");
    }

    #[test]
    fn environment_has_expected_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let environment = test_environment(directory.path());
        assert_eq!(environment.cargo_home, directory.path().join("cargo"));
        assert!(environment.path_dirs.is_empty());
    }
}
