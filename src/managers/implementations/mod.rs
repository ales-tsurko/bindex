//! Concrete manager backends and their registry.

mod brew;
mod cargo;
mod node;
mod uv;

use std::path::{Path, PathBuf};

use super::abstractions::{Classified, Environment, ManagerBackend, ManagerMetadata, Metadata};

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
    ) -> Option<(ManagerMetadata, Classified)> {
        self.backends.iter().find_map(|backend| {
            backend
                .classify(environment, canonical, binary, metadata)
                .map(|classified| (backend.manager(), classified))
        })
    }
}

fn first_component(path: &Path) -> Option<String> {
    path.components()
        .next()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
}

fn package_from_relative(relative: &Path) -> Option<String> {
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

    use super::{Managers, package_from_relative};
    use crate::managers::abstractions::{Environment, ManagerMetadata};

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

    #[test]
    fn manager_metadata_is_owned() {
        let metadata = ManagerMetadata::new("sh.brew", "Homebrew");
        assert_eq!(metadata.id, "sh.brew");
    }
}
