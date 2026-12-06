//! Manager-facing abstractions: identity, metadata, context, and the backend trait.

use std::{
    collections::BTreeMap,
    env, fmt,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    fsutil::canonicalize,
    report::Reporter,
};

/// Stable identity and display name for a manager backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ManagerMetadata {
    pub(crate) id: String,
    pub(crate) name: String,
}

impl ManagerMetadata {
    pub(crate) fn new(id: &str, name: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    pub(crate) fn unmanaged() -> Self {
        Self::new("dev.bindex.unmanaged", "unmanaged")
    }
}

/// Package-level facts used to describe a binary.
#[derive(Debug, Clone, Default)]
pub(crate) struct PackageMeta {
    pub(crate) package: String,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
}

/// Where an entry's binary description came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DescriptionSource {
    Package,
    Help,
    Empty,
}

/// Ownership and facts supplied by a manager backend.
#[derive(Debug, Clone, Default)]
pub(crate) struct Classified {
    pub(crate) package: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) package_description: Option<String>,
}

impl Classified {
    pub(crate) fn from_meta(meta: Option<&PackageMeta>, fallback: Option<String>) -> Self {
        Self {
            package: meta.map(|meta| meta.package.clone()).or(fallback),
            version: meta.and_then(|meta| meta.version.clone()),
            package_description: meta
                .and_then(|meta| meta.description.as_deref())
                .and_then(sanitize_field),
        }
    }
}

/// Interface implemented by each package manager.
pub(crate) trait ManagerBackend: fmt::Debug + Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn manager(&self) -> ManagerMetadata {
        ManagerMetadata::new(self.id(), self.name())
    }
    fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf>;
    fn load(&self, environment: &Environment) -> Result<BTreeMap<String, PackageMeta>>;
    fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &Metadata,
    ) -> Option<Classified>;
}

/// Metadata indexed by binary or formula name, grouped by manager id.
#[derive(Debug, Default)]
pub(crate) struct Metadata {
    by_manager: BTreeMap<String, BTreeMap<String, PackageMeta>>,
}

impl Metadata {
    pub(crate) fn load(
        environment: &Environment,
        backends: &[Box<dyn ManagerBackend>],
        reporter: &dyn Reporter,
    ) -> Self {
        let mut metadata = Self::default();

        let results = backends
            .par_iter()
            .map(|backend| {
                let manager = backend.manager();
                reporter.manager_started(&manager);
                let started = Instant::now();
                let result = backend.load(environment);
                let elapsed = started.elapsed();
                let records = result.as_ref().map_or(0, BTreeMap::len);
                reporter.manager_finished(&manager, records, elapsed);
                (manager, result)
            })
            .collect::<Vec<_>>();

        for (manager, result) in results {
            match result {
                Ok(records) => {
                    metadata.by_manager.insert(manager.id, records);
                }
                Err(error) => warn(&manager.name, &error),
            }
        }

        metadata
    }

    pub(crate) fn get(&self, manager_id: &str, key: &str) -> Option<&PackageMeta> {
        self.by_manager
            .get(manager_id)
            .and_then(|records| records.get(key))
    }

    #[cfg(test)]
    pub(crate) fn insert(&mut self, manager_id: &str, key: impl Into<String>, meta: PackageMeta) {
        self.by_manager
            .entry(String::from(manager_id))
            .or_default()
            .insert(key.into(), meta);
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.by_manager.values().all(BTreeMap::is_empty)
    }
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
        let home = dirs::home_dir()
            .ok_or_else(|| Error::Config(String::from("cannot determine home directory")))?;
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

/// Sanitize a package-provided field for the index.
pub(crate) fn sanitize_field(value: &str) -> Option<String> {
    let cleaned = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn warn(manager: &str, error: &Error) {
    eprintln!("bindex: ignoring {manager} metadata: {error}");
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).map(PathBuf::from)
}

fn command_stdout(program: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new(program).args(arguments).output().ok()?;
    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Build one minimal environment for tests.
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
    use super::{
        Classified, ManagerMetadata, Metadata, PackageMeta, sanitize_field, test_environment,
    };

    #[test]
    fn sanitizes_package_text() {
        assert_eq!(sanitize_field("  a\tb\nc  "), Some(String::from("a b c")));
        assert_eq!(sanitize_field(" \t "), None);
    }

    #[test]
    fn stores_metadata_by_manager_id() {
        let mut metadata = Metadata::default();
        metadata.insert(
            "sh.brew",
            "formula",
            PackageMeta {
                package: String::from("formula"),
                version: None,
                description: None,
            },
        );
        assert!(metadata.get("sh.brew", "formula").is_some());
        assert!(metadata.get("org.rust-lang.cargo", "formula").is_none());
    }

    #[test]
    fn classifies_package_metadata() {
        let meta = PackageMeta {
            package: String::from("package"),
            version: Some(String::from("1.0")),
            description: Some(String::from("  useful\n tool ")),
        };
        let classified = Classified::from_meta(Some(&meta), None);
        assert_eq!(classified.package.as_deref(), Some("package"));
        assert_eq!(classified.version.as_deref(), Some("1.0"));
        assert_eq!(
            classified.package_description.as_deref(),
            Some("useful tool")
        );
    }

    #[test]
    fn manager_identity_is_owned() {
        let metadata = ManagerMetadata::new("sh.brew", "Homebrew");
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

    #[cfg(unix)]
    #[test]
    fn captures_command_stdout() {
        assert_eq!(
            super::command_stdout("sh", &["-c", "printf useful"]),
            Some(String::from("useful"))
        );
        assert_eq!(super::command_stdout("sh", &["-c", "exit 1"]), None);
    }
}
