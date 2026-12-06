//! Index construction and ownership resolution.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use rayon::prelude::*;

use crate::{
    config::Config,
    error::Result,
    fsutil::{canonicalize, is_app_path, is_executable, is_system_dir},
    managers::{DescriptionSource, Environment, Managers, Metadata},
    probe::{Fingerprint, fingerprint, probe_requests},
    report::Reporter,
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

impl Candidate {
    fn apply_help(&mut self, record: &HelpRecord) {
        if let Some(description) = record.description.as_deref()
            && self.entry.help_beats_package(description)
        {
            self.entry.apply_help(description);
        }
    }
}

/// Builds a cache from the current machine.
pub(crate) struct IndexBuilder<'a> {
    config: &'a Config,
    environment: Environment,
    managers: Managers,
    metadata: Metadata,
    reporter: &'a dyn Reporter,
    candidates: BTreeMap<String, Candidate>,
}

impl<'a> IndexBuilder<'a> {
    /// Build an index from discovered package managers.
    pub(crate) fn build(
        config: &'a Config,
        no_probe: bool,
        reporter: &'a dyn Reporter,
    ) -> Result<Cache> {
        let environment = Environment::discover()?;
        let managers = Managers::discover(&environment);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(config.jobs())
            .build()
            .map_err(|error| {
                crate::error::Error::Config(format!("failed to build worker pool: {error}"))
            })?;
        pool.install(|| {
            let metadata = managers.metadata(&environment, reporter);
            let mut builder = Self {
                config,
                environment,
                managers,
                metadata,
                reporter,
                candidates: BTreeMap::new(),
            };

            builder.scan();
            builder.finish(no_probe)
        })
    }

    fn scan(&mut self) {
        let directories = self.scan_directories();
        self.reporter
            .info(&format!("scanning {} directories", directories.len()));

        let paths = self.collect_executables(&directories);
        self.reporter
            .info(&format!("found {} executable paths", paths.len()));

        self.candidates = self.classify_paths(&paths);
        self.reporter
            .info(&format!("indexed {} binaries", self.candidates.len()));
    }

    fn collect_executables(&self, directories: &[PathBuf]) -> Vec<PathBuf> {
        let stage = self
            .reporter
            .stage("scanning directories", directories.len());
        let files = directories
            .par_iter()
            .map(|directory| {
                let paths = executable_paths(directory);
                if let Some(stage) = &stage {
                    stage.advance();
                }
                paths
            })
            .collect::<Vec<_>>();

        files.into_iter().flatten().collect()
    }

    fn classify_paths(&self, paths: &[PathBuf]) -> BTreeMap<String, Candidate> {
        let stage = self.reporter.stage("classifying binaries", paths.len());
        let candidates = paths
            .par_iter()
            .map(|path| {
                let candidate = self.build_candidate(path);
                if let Some(stage) = &stage {
                    stage.advance();
                }
                candidate
            })
            .collect::<Vec<_>>();

        // Keep PATH order: the first candidate for a binary wins.
        first_by_key(candidates.into_iter().flatten())
    }

    fn scan_directories(&self) -> Vec<PathBuf> {
        let mut directories = Vec::new();
        let mut seen = HashSet::new();

        for directory in &self.environment.path_dirs {
            if !is_system_dir(directory) {
                push_unique_directory(&mut directories, &mut seen, directory);
            }
        }
        for directory in self.managers.bin_dirs(&self.environment) {
            push_unique_directory(&mut directories, &mut seen, &directory);
        }

        directories
    }

    fn build_candidate(&self, path: &Path) -> Option<(String, Candidate)> {
        let binary = binary_name(path)?;
        let canonical = canonicalize(path);
        let entry = self.classify(path, &canonical, &binary);

        Some((
            binary,
            Candidate {
                entry,
                canonical,
                needs_help: false,
            },
        ))
    }

    fn classify(&self, path: &Path, canonical: &Path, binary: &str) -> Entry {
        if let Some((manager, classified)) =
            self.managers
                .classify(&self.environment, canonical, binary, &self.metadata)
        {
            let description = classified.package_description;
            let description_source = if description.is_some() {
                DescriptionSource::Package
            } else {
                DescriptionSource::Empty
            };

            return Entry {
                binary: String::from(binary),
                package: classified.package,
                manager,
                version: classified.version,
                description,
                description_source,
                path: path.to_path_buf(),
            };
        }

        Entry::unmanaged(String::from(binary), path)
    }

    fn finish(mut self, no_probe: bool) -> Result<Cache> {
        let counts = package_counts(&self.candidates);
        for candidate in self.candidates.values_mut() {
            candidate.needs_help = needs_help(&candidate.entry, &counts);
        }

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

            // Reuse cached help only while size and mtime still match the binary.
            if let Some(record) = old_help.get(&key)
                && record.size == print.size
                && record.modified_ms == print.modified_ms
            {
                candidate.apply_help(record);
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
        let stage = self.reporter.stage("probing --help", requests.len());
        let results = probe_requests(
            &request_list,
            self.config.probe_timeout(),
            self.config.jobs(),
            stage.as_deref(),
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
                candidate.apply_help(record);
            }
        }
    }
}

/// Merge keyed results while preserving the first value for duplicate keys.
fn first_by_key<K: Ord, T>(items: impl IntoIterator<Item = (K, T)>) -> BTreeMap<K, T> {
    let mut merged = BTreeMap::new();
    for (key, value) in items {
        merged.entry(key).or_insert(value);
    }
    merged
}

fn package_counts(candidates: &BTreeMap<String, Candidate>) -> BTreeMap<(String, String), usize> {
    let mut counts = BTreeMap::new();
    for candidate in candidates.values() {
        if let Some(package) = &candidate.entry.package {
            *counts
                .entry((candidate.entry.manager.id.clone(), package.clone()))
                .or_insert(0) += 1;
        }
    }
    counts
}

fn needs_help(entry: &Entry, counts: &BTreeMap<(String, String), usize>) -> bool {
    if entry.description.is_none() {
        return true;
    }
    let Some(package) = &entry.package else {
        return false;
    };
    let multiple = counts
        .get(&(entry.manager.id.clone(), package.clone()))
        .is_some_and(|count| *count > 1);

    multiple && !is_package_variant(package, &entry.binary)
}

fn is_package_variant(package: &str, binary: &str) -> bool {
    let name = package.rsplit('/').next().unwrap_or(package);
    let base = name.split('@').next().unwrap_or(name);
    binary == base || binary.starts_with(base)
}

fn push_unique_directory(
    directories: &mut Vec<PathBuf>,
    seen: &mut HashSet<PathBuf>,
    directory: &Path,
) {
    let directory = canonicalize(directory);
    if seen.insert(directory.clone()) {
        directories.push(directory);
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
    use std::{collections::BTreeMap, path::Path};

    use super::{
        Candidate, IndexBuilder, executable_paths, first_by_key, needs_help, package_counts,
    };
    use crate::{
        config::Config,
        index::Entry,
        managers::{
            DescriptionSource, Environment, ManagerMetadata, Managers, Metadata, PackageMeta,
        },
        report::Reporter,
    };
    #[cfg(unix)]
    use crate::test_support::write_script;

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
        reporter: &'a dyn Reporter,
    ) -> IndexBuilder<'a> {
        let managers = Managers::discover(&environment);
        IndexBuilder {
            config,
            environment,
            managers,
            metadata,
            reporter,
            candidates: BTreeMap::new(),
        }
    }

    #[cfg(unix)]
    fn tool_builder<'a>(
        config: &'a Config,
        root: &Path,
        path_dirs: Vec<std::path::PathBuf>,
        reporter: &'a dyn Reporter,
    ) -> IndexBuilder<'a> {
        let mut environment = environment(root);
        environment.path_dirs = path_dirs;
        builder(config, environment, Metadata::default(), reporter)
    }

    #[cfg(unix)]
    fn tool_case() -> (tempfile::TempDir, Config, std::path::PathBuf) {
        let directory = tempfile::tempdir().expect("temp dir");
        let bin = directory.path().join("bin");
        write_script(&bin.join("tool"), "#!/bin/sh\nprintf 'A useful tool\\n'\n");
        let config = Config::for_test(directory.path().join("cache"));
        (directory, config, bin)
    }

    fn entry(binary: &str, package: &str, description: Option<&str>) -> Entry {
        Entry {
            binary: String::from(binary),
            package: Some(String::from(package)),
            manager: ManagerMetadata::new("sh.brew", "Homebrew"),
            version: None,
            description: description.map(str::to_owned),
            description_source: if description.is_some() {
                DescriptionSource::Package
            } else {
                DescriptionSource::Empty
            },
            path: std::path::PathBuf::from(format!("/bin/{binary}")),
        }
    }

    #[test]
    fn keeps_the_first_candidate_for_a_binary() {
        let first = Candidate {
            entry: entry("tool", "first-package", Some("First")),
            canonical: std::path::PathBuf::from("/first/bin/tool"),
            needs_help: false,
        };
        let second = Candidate {
            entry: entry("tool", "second-package", Some("Second")),
            canonical: std::path::PathBuf::from("/second/bin/tool"),
            needs_help: false,
        };

        let merged = first_by_key([
            (String::from("tool"), first),
            (String::from("tool"), second),
        ]);
        let candidate = merged.get("tool").expect("tool");
        assert_eq!(candidate.entry.package.as_deref(), Some("first-package"));
    }

    #[test]
    fn classifies_manager_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let config = Config::for_test(root.join("cache"));
        let builder = builder(&config, environment(root), metadata(), &());

        let brew = builder.classify(
            &root.join("brew/bin/tool"),
            &root.join("brew/Cellar/formula/1.0/bin/tool"),
            "tool",
        );
        assert_eq!(brew.manager, ManagerMetadata::new("sh.brew", "Homebrew"));
        assert_eq!(brew.package.as_deref(), Some("formula"));
        assert_eq!(brew.description.as_deref(), Some("Brew tool"));
        assert_eq!(brew.description_source, DescriptionSource::Package);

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

    #[test]
    fn multi_binary_packages_are_probed_per_binary() {
        let mut candidates = BTreeMap::new();
        for binary in ["cargo-add", "cargo-rm"] {
            candidates.insert(
                String::from(binary),
                Candidate {
                    entry: entry(binary, "cargo-edit", Some("Cargo dependency tool")),
                    canonical: std::path::PathBuf::from(format!("/bin/{binary}")),
                    needs_help: false,
                },
            );
        }
        let counts = package_counts(&candidates);
        assert!(needs_help(
            &candidates.get("cargo-add").expect("entry").entry,
            &counts
        ));
    }

    #[test]
    fn package_variants_keep_the_package_description() {
        let mut candidates = BTreeMap::new();
        for binary in ["git", "git-receive-pack"] {
            candidates.insert(
                String::from(binary),
                Candidate {
                    entry: entry(binary, "git", Some("Distributed version control")),
                    canonical: std::path::PathBuf::from(format!("/bin/{binary}")),
                    needs_help: false,
                },
            );
        }
        let counts = package_counts(&candidates);
        assert!(!needs_help(
            &candidates.get("git-receive-pack").expect("entry").entry,
            &counts
        ));
    }

    #[test]
    fn single_binary_packages_keep_package_description() {
        let mut candidates = BTreeMap::new();
        candidates.insert(
            String::from("tool"),
            Candidate {
                entry: entry("tool", "tool", Some("A single tool")),
                canonical: std::path::PathBuf::from("/bin/tool"),
                needs_help: false,
            },
        );
        let counts = package_counts(&candidates);
        assert!(!needs_help(
            &candidates.get("tool").expect("entry").entry,
            &counts
        ));
    }

    #[cfg(unix)]
    #[test]
    fn filters_non_executable_entries() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_script(&root.join("tool"), "#!/bin/sh\nexit 0\n");
        std::fs::write(root.join("plain"), "plain").expect("plain");

        let paths = executable_paths(root);
        assert_eq!(paths.len(), 1);
        assert!(paths[0].ends_with("tool"));
    }

    #[cfg(unix)]
    #[test]
    fn scans_and_describes_an_unmanaged_tool() {
        let (directory, config, bin) = tool_case();
        let mut builder = tool_builder(&config, directory.path(), vec![bin], &());
        builder.scan();
        let cache = builder.finish(false).expect("cache");

        assert_eq!(cache.entries.len(), 1);
        let entry = &cache.entries[0];
        assert_eq!(entry.binary, "tool");
        assert_eq!(entry.manager, ManagerMetadata::unmanaged());
        assert_eq!(entry.description.as_deref(), Some("A useful tool"));
        assert_eq!(entry.description_source, DescriptionSource::Help);
        assert_eq!(cache.help.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn reuses_cached_help_by_fingerprint() {
        let (directory, config, bin) = tool_case();
        let mut first = tool_builder(&config, directory.path(), vec![bin.clone()], &());
        first.scan();
        let cache = first.finish(false).expect("cache");
        cache.save(&config.cache_file()).expect("save");

        let mut second = tool_builder(&config, directory.path(), vec![bin], &());
        second.scan();
        let cache = second.finish(false).expect("cache");
        assert_eq!(
            cache.entries[0].description.as_deref(),
            Some("A useful tool")
        );
        assert_eq!(cache.entries[0].description_source, DescriptionSource::Help);
    }
}

// Kani checks the merge step of `classify_paths`; filesystem and rayon stay
// outside the verifier.
#[cfg(kani)]
mod kani {
    use super::first_by_key;

    #[kani::proof]
    #[kani::unwind(4)]
    fn first_by_key_keeps_the_first_value() {
        let first_key: u8 = kani::any();
        let second_key: u8 = kani::any();
        let first_value: u8 = kani::any();
        let second_value: u8 = kani::any();

        let merged = first_by_key([(first_key, first_value), (second_key, second_value)]);

        assert_eq!(merged[&first_key], first_value);
        if first_key == second_key {
            assert_eq!(merged.len(), 1);
        } else {
            assert_eq!(merged[&second_key], second_value);
            assert_eq!(merged.len(), 2);
        }
    }
}
