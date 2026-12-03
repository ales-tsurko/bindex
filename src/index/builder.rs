//! Index construction and ownership resolution.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    config::Config,
    error::Result,
    fsutil::{canonicalize, is_app_path, is_executable, is_system_dir},
    managers::{Environment, Managers, Metadata},
    probe::{Fingerprint, fingerprint, probe_requests},
};
use super::{
    cache::{Cache, HelpRecord, path_key},
    entry::Entry,
};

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
        let Some(directory) = self.register_directory(directory) else {
            return;
        };

        for path in executable_paths(&directory) {
            self.add_candidate(&path);
        }
    }

    fn register_directory(&mut self, directory: &Path) -> Option<PathBuf> {
        let directory = canonicalize(directory);
        self.seen_dirs
            .insert(directory.clone())
            .then_some(directory)
    }

    fn add_candidate(&mut self, path: &Path) {
        let Some(binary) = binary_name(path) else {
            return;
        };
        let canonical = canonicalize(path);
        let entry = self.classify(path, &canonical, &binary);
        let needs_help = entry.description.is_none();

        self.candidates.entry(binary).or_insert(Candidate {
            entry,
            canonical,
            needs_help,
        });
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
                description: classified.description,
                path: path.to_path_buf(),
            };
        }

        Entry::unmanaged(String::from(binary), path)
    }

    fn finish(mut self, no_probe: bool) -> Result<Cache> {
        let old_help = self.old_help()?;
        let mut requests = BTreeMap::new();
        let mut resolved = BTreeMap::new();

        self.resolve_cached_help(&old_help, &mut requests, &mut resolved);
        if !no_probe {
            resolved.extend(self.probe_help(&requests));
        }
        self.apply_help(&resolved);

        let entries = self
            .candidates
            .into_values()
            .map(|candidate| candidate.entry)
            .collect();

        Ok(Cache::new(entries, resolved))
    }

    fn old_help(&self) -> Result<BTreeMap<String, HelpRecord>> {
        Ok(Cache::load(&self.config.cache_file())?
            .map(|cache| cache.help)
            .unwrap_or_default())
    }

    fn resolve_cached_help(
        &mut self,
        old_help: &BTreeMap<String, HelpRecord>,
        requests: &mut BTreeMap<PathBuf, Fingerprint>,
        resolved: &mut BTreeMap<String, HelpRecord>,
    ) {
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
    }

    fn probe_help(
        &self,
        requests: &BTreeMap<PathBuf, Fingerprint>,
    ) -> BTreeMap<String, HelpRecord> {
        if requests.is_empty() {
            return BTreeMap::new();
        }

        let request_list = requests
            .iter()
            .map(|(path, print)| (path.clone(), *print))
            .collect::<Vec<_>>();
        let results = probe_requests(
            &request_list,
            self.config.probe_timeout(),
            self.config.jobs(),
        );

        results
            .into_iter()
            .filter_map(|(path, description)| {
                let print = requests.get(&path)?;
                Some((
                    path_key(&path),
                    HelpRecord {
                        size: print.size,
                        modified_ms: print.modified_ms,
                        description,
                    },
                ))
            })
            .collect()
    }

    fn apply_help(&mut self, resolved: &BTreeMap<String, HelpRecord>) {
        for candidate in self.candidates.values_mut() {
            if !candidate.needs_help {
                continue;
            }
            let key = path_key(&candidate.canonical);
            if let Some(record) = resolved.get(&key) {
                candidate.entry.description = record.description.clone();
            }
        }
    }
}

fn executable_paths(directory: &Path) -> Vec<PathBuf> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };

    entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            let file_type = entry.file_type().ok()?;
            if !file_type.is_file() && !file_type.is_symlink() {
                return None;
            }
            let metadata = fs::metadata(&path).ok()?;
            if !metadata.is_file() || !is_executable(&path, &metadata) {
                return None;
            }
            (!is_app_path(&path)).then_some(path)
        })
        .collect()
}

fn binary_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashSet},
        path::Path,
    };

    use super::{IndexBuilder, executable_paths};
    use crate::{
        config::Config,
        managers::{Environment, ManagerMetadata, Managers, Metadata, PackageMeta},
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
        metadata.insert("sh.brew", "formula", meta("formula", "1.0", "Brew tool"));
        metadata.insert("sh.astral.uv", "tool", meta("tool", "2.0", "Uv tool"));
        metadata.insert(
            "com.npmjs.npm",
            "tool",
            meta("@scope/tool", "3.0", "Npm tool"),
        );
        metadata.insert("sh.bun", "tool", meta("bun-tool", "4.0", "Bun tool"));
        metadata.insert(
            "org.rust-lang.cargo",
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
        assert_eq!(brew.manager, ManagerMetadata::new("sh.brew", "Homebrew"));
        assert_eq!(brew.package.as_deref(), Some("formula"));
        assert_eq!(brew.description.as_deref(), Some("Brew tool"));

        let uv = builder.classify(
            &root.join("uv/tool/bin/tool"),
            &root.join("uv/tool/bin/tool"),
            "tool",
        );
        assert_eq!(uv.manager, ManagerMetadata::new("sh.astral.uv", "uv"));
        assert_eq!(uv.package.as_deref(), Some("tool"));

        let npm = builder.classify(
            &root.join("npm/bin/tool"),
            &root.join("npm/lib/node_modules/@scope/tool/bin/tool"),
            "tool",
        );
        assert_eq!(npm.manager, ManagerMetadata::new("com.npmjs.npm", "npm"));
        assert_eq!(npm.package.as_deref(), Some("@scope/tool"));

        let bun = builder.classify(
            &root.join("bun/bin/tool"),
            &root.join("bun/install/global/node_modules/bun-tool/bin/tool"),
            "tool",
        );
        assert_eq!(bun.manager, ManagerMetadata::new("sh.bun", "Bun"));
        assert_eq!(bun.package.as_deref(), Some("bun-tool"));

        let cargo = builder.classify(
            &root.join("cargo/bin/tool"),
            &root.join("cargo/bin/tool"),
            "tool",
        );
        assert_eq!(
            cargo.manager,
            ManagerMetadata::new("org.rust-lang.cargo", "Cargo")
        );
        assert_eq!(cargo.package.as_deref(), Some("cargo-tool"));

        let unmanaged =
            builder.classify(&root.join("other/tool"), &root.join("other/tool"), "tool");
        assert_eq!(unmanaged.manager, ManagerMetadata::unmanaged());
        assert_eq!(unmanaged.package, None);
    }

    #[cfg(unix)]
    #[test]
    fn filters_non_executable_entries() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_tool(&root.join("tool"), "#!/bin/sh\nexit 0\n");
        std::fs::write(root.join("plain"), "plain").expect("plain");

        let paths = executable_paths(root);
        assert_eq!(paths.len(), 1);
        assert!(paths[0].ends_with("tool"));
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
        assert_eq!(entry.manager, ManagerMetadata::unmanaged());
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
