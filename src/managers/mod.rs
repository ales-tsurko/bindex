//! Package-manager metadata, ownership, and backend dispatch.

pub(crate) mod brew;
pub(crate) mod cargo;
pub(crate) mod node;
pub(crate) mod uv;

use std::{
    collections::BTreeMap,
    env, fmt,
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    fsutil::canonicalize,
};

/// Package manager that owns a binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Manager {
    Brew,
    Cargo,
    Npm,
    Bun,
    Uv,
    Unmanaged,
}

impl Manager {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Brew => "brew",
            Self::Cargo => "cargo",
            Self::Npm => "npm",
            Self::Bun => "bun",
            Self::Uv => "uv",
            Self::Unmanaged => "unmanaged",
        }
    }
}

impl fmt::Display for Manager {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Package-level facts used to describe a binary.
#[derive(Debug, Clone, Default)]
pub(crate) struct PackageMeta {
    pub(crate) package: String,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
}

/// Ownership and facts supplied by a manager backend.
#[derive(Debug, Clone, Default)]
pub(crate) struct Classified {
    pub(crate) package: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
}

impl Classified {
    fn from_meta(meta: Option<&PackageMeta>, fallback: Option<String>) -> Self {
        Self {
            package: meta.map(|meta| meta.package.clone()).or(fallback),
            version: meta.and_then(|meta| meta.version.clone()),
            description: meta.and_then(|meta| meta.description.clone()),
        }
    }
}

/// Interface implemented by each package manager.
pub(crate) trait ManagerBackend: fmt::Debug {
    fn kind(&self) -> Manager;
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

/// Manually composed backend registry.
#[derive(Debug)]
pub(crate) struct Managers {
    backends: Vec<Box<dyn ManagerBackend>>,
}

impl Managers {
    /// Build the backend list for the current environment.
    pub(crate) fn discover(environment: &Environment) -> Self {
        let mut backends: Vec<Box<dyn ManagerBackend>> = Vec::new();

        if environment.brew_prefix.is_some() {
            backends.push(Box::new(brew::BrewManager));
        }
        backends.push(Box::new(cargo::CargoManager));
        if let Some(prefix) = &environment.npm_prefix {
            backends.push(Box::new(node::NodeManager::npm(prefix)));
        }
        backends.push(Box::new(node::NodeManager::bun(&environment.bun_install)));
        backends.push(Box::new(uv::UvManager));

        Self { backends }
    }

    /// Load every backend's metadata.
    pub(crate) fn metadata(&self, environment: &Environment) -> Metadata {
        Metadata::load(environment, &self.backends)
    }

    /// Collect executable directories from every backend.
    pub(crate) fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        self.backends
            .iter()
            .flat_map(|backend| backend.bin_dirs(environment))
            .collect()
    }

    /// Ask each backend whether it owns a canonical path.
    pub(crate) fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &Metadata,
    ) -> Option<(Manager, Classified)> {
        self.backends.iter().find_map(|backend| {
            backend
                .classify(environment, canonical, binary, metadata)
                .map(|classified| (backend.kind(), classified))
        })
    }
}

/// Metadata indexed by binary or formula name, grouped by manager.
#[derive(Debug, Default)]
pub(crate) struct Metadata {
    by_manager: BTreeMap<Manager, BTreeMap<String, PackageMeta>>,
}

impl Metadata {
    fn load(environment: &Environment, backends: &[Box<dyn ManagerBackend>]) -> Self {
        let mut metadata = Self::default();

        for backend in backends {
            match backend.load(environment) {
                Ok(records) => {
                    metadata.by_manager.insert(backend.kind(), records);
                }
                Err(error) => warn(backend.kind().as_str(), &error),
            }
        }

        metadata
    }

    pub(crate) fn get(&self, manager: Manager, key: &str) -> Option<&PackageMeta> {
        self.by_manager
            .get(&manager)
            .and_then(|records| records.get(key))
    }

    #[cfg(test)]
    pub(crate) fn insert(&mut self, manager: Manager, key: impl Into<String>, meta: PackageMeta) {
        self.by_manager
            .entry(manager)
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

pub(crate) fn first_component(path: &Path) -> Option<String> {
    path.components()
        .next()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
}

pub(crate) fn package_from_relative(relative: &Path) -> Option<String> {
    let mut components = relative.components();
    let first = components
        .next()?
        .as_os_str()
        .to_string_lossy()
        .into_owned();

    if first.starts_with('@') {
        let second = components.next()?;
        Some(format!("{first}/{}", second.as_os_str().to_string_lossy()))
    } else {
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        Environment, Manager, Managers, Metadata, PackageMeta, command_stdout,
        package_from_relative,
    };

    fn environment(root: &Path) -> Environment {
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

    #[test]
    fn loads_empty_metadata_without_managers() {
        let directory = tempfile::tempdir().expect("temp dir");
        let environment = environment(directory.path());
        let managers = Managers::discover(&environment);
        let metadata = managers.metadata(&environment);
        assert!(metadata.is_empty());
    }

    #[test]
    fn lists_manager_bin_directories() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut environment = environment(directory.path());
        environment.brew_prefix = Some(directory.path().join("brew"));
        environment.npm_prefix = Some(directory.path().join("npm"));
        let directories = Managers::discover(&environment).bin_dirs(&environment);
        assert!(directories.iter().any(|path| path.ends_with("brew/bin")));
        assert!(directories.iter().any(|path| path.ends_with("npm/bin")));
        assert!(directories.iter().any(|path| path.ends_with("cargo/bin")));
    }

    #[test]
    fn stores_metadata_by_manager() {
        let mut metadata = Metadata::default();
        metadata.insert(
            Manager::Brew,
            "formula",
            PackageMeta {
                package: String::from("formula"),
                version: None,
                description: None,
            },
        );
        assert!(metadata.get(Manager::Brew, "formula").is_some());
        assert!(metadata.get(Manager::Cargo, "formula").is_none());
    }

    #[test]
    fn derives_scoped_package_names() {
        assert_eq!(
            package_from_relative(Path::new("@scope/tool/bin/tool")),
            Some(String::from("@scope/tool"))
        );
        assert_eq!(
            package_from_relative(Path::new("tool/bin/tool")),
            Some(String::from("tool"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn captures_command_stdout() {
        assert_eq!(
            command_stdout("sh", &["-c", "printf useful"]),
            Some(String::from("useful"))
        );
        assert_eq!(command_stdout("sh", &["-c", "exit 1"]), None);
    }

    #[test]
    fn manager_kinds_are_stable() {
        assert_eq!(Manager::Brew.as_str(), "brew");
        assert_eq!(Manager::Unmanaged.as_str(), "unmanaged");
    }

    #[test]
    fn environment_has_expected_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let environment = environment(directory.path());
        assert_eq!(environment.cargo_home, directory.path().join("cargo"));
        assert!(environment.path_dirs.is_empty());
    }
}
