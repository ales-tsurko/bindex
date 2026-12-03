//! Index construction, ownership, and entry model.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    cache::{Cache, HelpRecord, path_key},
    config::Config,
    error::Result,
    fsutil::{canonicalize, is_app_path, is_executable, is_system_dir},
    managers::{Environment, Manager, Managers, Metadata},
    probe::{fingerprint, probe_requests},
    text::sanitize_field,
};

/// One indexed executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) binary: String,
    pub(crate) package: Option<String>,
    pub(crate) manager: Manager,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) path: PathBuf,
}

impl Entry {
    /// Render one entry as a tab-separated line.
    pub(crate) fn to_tsv(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            self.binary,
            self.package.as_deref().unwrap_or_default(),
            self.manager.as_str(),
            self.version.as_deref().unwrap_or_default(),
            self.description.as_deref().unwrap_or_default(),
            self.path.display()
        )
    }
}

struct Candidate {
    entry: Entry,
    canonical: PathBuf,
    needs_help: bool,
}

/// Builds a cache from the current machine.
pub(crate) struct IndexBuilder<'a> {
    config: &'a Config,
    environment: Environment,
    managers: Managers,
    metadata: Metadata,
    candidates: BTreeMap<String, Candidate>,
    seen_dirs: HashSet<PathBuf>,
}

impl<'a> IndexBuilder<'a> {
    /// Build an index from discovered package managers.
    pub(crate) fn build(config: &'a Config, no_probe: bool) -> Result<Cache> {
        let environment = Environment::discover()?;
        let managers = Managers::discover(&environment);
        let metadata = managers.metadata(&environment);
        let mut builder = Self {
            config,
            environment,
            managers,
            metadata,
            candidates: BTreeMap::new(),
            seen_dirs: HashSet::new(),
        };

        builder.scan();
        builder.finish(no_probe)
    }

    fn scan(&mut self) {
        let path_dirs = self.environment.path_dirs.clone();
        for directory in path_dirs {
            if !is_system_dir(&directory) {
                self.scan_dir(&directory);
            }
        }

        let manager_dirs = self.managers.bin_dirs(&self.environment);
        for directory in manager_dirs {
            self.scan_dir(&directory);
        }
    }

    fn scan_dir(&mut self, directory: &Path) {
        let directory = canonicalize(directory);
        if !self.seen_dirs.insert(directory.clone()) {
            return;
        }

        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => return,
        };

        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if !file_type.is_file() && !file_type.is_symlink() {
                continue;
            }
            let metadata = match fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if !metadata.is_file() || !is_executable(&path, &metadata) {
                continue;
            }
            if is_app_path(&path) {
                continue;
            }
            let Some(binary) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };
            if binary.is_empty() {
                continue;
            }

            let canonical = canonicalize(&path);
            let entry = self.classify(&path, &canonical, &binary);
            let needs_help = entry.description.is_none();
            self.candidates.entry(binary).or_insert(Candidate {
                entry,
                canonical,
                needs_help,
            });
        }
    }

    fn classify(&self, path: &Path, canonical: &Path, binary: &str) -> Entry {
        if let Some((manager, classified)) =
            self.managers
                .classify(&self.environment, canonical, binary, &self.metadata)
        {
            return Entry {
                binary: String::from(binary),
                package: classified.package,
                manager,
                version: classified.version,
                description: classified.description.as_deref().and_then(sanitize_field),
                path: path.to_path_buf(),
            };
        }

        Entry {
            binary: String::from(binary),
            package: None,
            manager: Manager::Unmanaged,
            version: None,
            description: None,
            path: path.to_path_buf(),
        }
    }

    fn finish(mut self, no_probe: bool) -> Result<Cache> {
        let old_help = Cache::load(&self.config.cache_file())?
            .map(|cache| cache.help)
            .unwrap_or_default();

        let mut requests = BTreeMap::new();
        let mut resolved = BTreeMap::new();

        for candidate in self.candidates.values_mut() {
            if !candidate.needs_help {
                continue;
            }
            let Ok(print) = fingerprint(&candidate.canonical) else {
                continue;
            };
            let key = path_key(&candidate.canonical);

            if let Some(record) = old_help.get(&key)
                && record.size == print.size
                && record.modified_ms == print.modified_ms
            {
                candidate.entry.description = record.description.clone();
                resolved.insert(key, record.clone());
                continue;
            }

            requests.insert(candidate.canonical.clone(), print);
        }

        if !no_probe && !requests.is_empty() {
            let request_list = requests
                .iter()
                .map(|(path, print)| (path.clone(), *print))
                .collect::<Vec<_>>();
            let results = probe_requests(
                &request_list,
                self.config.probe_timeout(),
                self.config.jobs(),
            );

            for (path, description) in results {
                let Some(print) = requests.get(&path) else {
                    continue;
                };
                let record = HelpRecord {
                    size: print.size,
                    modified_ms: print.modified_ms,
                    description,
                };
                resolved.insert(path_key(&path), record);
            }
        }

        for candidate in self.candidates.values_mut() {
            if !candidate.needs_help {
                continue;
            }
            let key = path_key(&candidate.canonical);
            if let Some(record) = resolved.get(&key) {
                candidate.entry.description = record.description.clone();
            }
        }

        let entries = self
            .candidates
            .into_values()
            .map(|candidate| candidate.entry)
            .collect();

        Ok(Cache::new(entries, resolved))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashSet},
        path::{Path, PathBuf},
    };

    use super::{Entry, IndexBuilder};
    use crate::{
        config::Config,
        managers::{Environment, Manager, Managers, Metadata, PackageMeta},
    };

    fn environment(root: &Path) -> Environment {
        Environment {
            home: root.to_path_buf(),
            path_dirs: Vec::new(),
            brew_prefix: Some(root.join("brew")),
            brew_cellar: Some(root.join("brew").join("Cellar")),
            cargo_home: root.join("cargo"),
            npm_prefix: Some(root.join("npm")),
            bun_install: root.join("bun"),
            uv_tool_dir: root.join("uv"),
        }
    }

    fn metadata() -> Metadata {
        let meta = |package: &str, version: &str, description: &str| PackageMeta {
            package: String::from(package),
            version: Some(String::from(version)),
            description: Some(String::from(description)),
        };
        let mut metadata = Metadata::default();
        metadata.insert(
            Manager::Brew,
            "formula",
            meta("formula", "1.0", "Brew tool"),
        );
        metadata.insert(Manager::Uv, "tool", meta("tool", "2.0", "Uv tool"));
        metadata.insert(Manager::Npm, "tool", meta("@scope/tool", "3.0", "Npm tool"));
        metadata.insert(Manager::Bun, "tool", meta("bun-tool", "4.0", "Bun tool"));
        metadata.insert(
            Manager::Cargo,
            "tool",
            meta("cargo-tool", "5.0", "Cargo tool"),
        );
        metadata
    }

    fn builder<'a>(
        config: &'a Config,
        environment: Environment,
        metadata: Metadata,
    ) -> IndexBuilder<'a> {
        let managers = Managers::discover(&environment);
        IndexBuilder {
            config,
            environment,
            managers,
            metadata,
            candidates: BTreeMap::new(),
            seen_dirs: HashSet::new(),
        }
    }

    #[cfg(unix)]
    fn write_tool(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;

        std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        std::fs::write(path, body).expect("tool");
        let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("permissions");
    }

    #[test]
    fn renders_tsv_fields() {
        let entry = Entry {
            binary: String::from("tool"),
            package: None,
            manager: Manager::Unmanaged,
            version: None,
            description: None,
            path: PathBuf::from("/bin/tool"),
        };
        assert_eq!(entry.to_tsv(), "tool\t\tunmanaged\t\t\t/bin/tool");
    }

    #[test]
    fn classifies_manager_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let config = Config::for_test(root.join("cache"));
        let builder = builder(&config, environment(root), metadata());

        let brew = builder.classify(
            &root.join("brew/bin/tool"),
            &root.join("brew/Cellar/formula/1.0/bin/tool"),
            "tool",
        );
        assert_eq!(brew.manager, Manager::Brew);
        assert_eq!(brew.package.as_deref(), Some("formula"));
        assert_eq!(brew.description.as_deref(), Some("Brew tool"));

        let uv = builder.classify(
            &root.join("uv/tool/bin/tool"),
            &root.join("uv/tool/bin/tool"),
            "tool",
        );
        assert_eq!(uv.manager, Manager::Uv);
        assert_eq!(uv.package.as_deref(), Some("tool"));

        let npm = builder.classify(
            &root.join("npm/bin/tool"),
            &root.join("npm/lib/node_modules/@scope/tool/bin/tool"),
            "tool",
        );
        assert_eq!(npm.manager, Manager::Npm);
        assert_eq!(npm.package.as_deref(), Some("@scope/tool"));

        let bun = builder.classify(
            &root.join("bun/bin/tool"),
            &root.join("bun/install/global/node_modules/bun-tool/bin/tool"),
            "tool",
        );
        assert_eq!(bun.manager, Manager::Bun);
        assert_eq!(bun.package.as_deref(), Some("bun-tool"));

        let cargo = builder.classify(
            &root.join("cargo/bin/tool"),
            &root.join("cargo/bin/tool"),
            "tool",
        );
        assert_eq!(cargo.manager, Manager::Cargo);
        assert_eq!(cargo.package.as_deref(), Some("cargo-tool"));

        let unmanaged =
            builder.classify(&root.join("other/tool"), &root.join("other/tool"), "tool");
        assert_eq!(unmanaged.manager, Manager::Unmanaged);
        assert_eq!(unmanaged.package, None);
    }

    #[cfg(unix)]
    #[test]
    fn scans_and_describes_an_unmanaged_tool() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let bin = root.join("bin");
        write_tool(&bin.join("tool"), "#!/bin/sh\nprintf 'A useful tool\\n'\n");

        let config = Config::for_test(root.join("cache"));
        let mut env = environment(root);
        env.path_dirs = vec![bin];
        let mut builder = builder(&config, env, Metadata::default());
        builder.scan();
        let cache = builder.finish(false).expect("cache");

        assert_eq!(cache.entries.len(), 1);
        let entry = &cache.entries[0];
        assert_eq!(entry.binary, "tool");
        assert_eq!(entry.manager, Manager::Unmanaged);
        assert_eq!(entry.description.as_deref(), Some("A useful tool"));
        assert_eq!(cache.help.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn reuses_cached_help_by_fingerprint() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let bin = root.join("bin");
        write_tool(&bin.join("tool"), "#!/bin/sh\nprintf 'A useful tool\\n'\n");

        let config = Config::for_test(root.join("cache"));
        let mut env = environment(root);
        env.path_dirs = vec![bin.clone()];
        let mut first = builder(&config, env, Metadata::default());
        first.scan();
        let cache = first.finish(false).expect("cache");
        cache.save(&config.cache_file()).expect("save");

        let mut env = environment(root);
        env.path_dirs = vec![bin];
        let mut second = builder(&config, env, Metadata::default());
        second.scan();
        let cache = second.finish(false).expect("cache");
        assert_eq!(
            cache.entries[0].description.as_deref(),
            Some("A useful tool")
        );
    }
}
