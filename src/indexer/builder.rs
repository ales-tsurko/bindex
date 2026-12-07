//! Scan executables, claim ownership, and apply description fetchers.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use rayon::prelude::*;

use crate::{
    config::Config,
    fetchers::{Binary, Context, Description, Environment, Ownership, Registry, Reporter, Source},
    helpers::{canonicalize, is_app_path, is_executable, is_library_path},
    indexer::{Cache, Entry, Result},
};

/// Build the index using the registered fetchers.
pub(crate) fn build(
    config: &Config,
    registry: &mut Registry,
    reporter: &dyn Reporter,
) -> Result<Cache> {
    let environment = Environment::discover()?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.jobs())
        .build()?;
    pool.install(|| build_candidates(config, registry, reporter, environment))
}

fn build_candidates(
    config: &Config,
    registry: &mut Registry,
    reporter: &dyn Reporter,
    environment: Environment,
) -> Result<Cache> {
    registry.prepare(&environment, reporter);
    let directories = scan_directories(&environment, registry);
    reporter.info(&format!("scanning {} directories", directories.len()));

    let paths = collect_executables(&directories, reporter);
    reporter.info(&format!("found {} executable paths", paths.len()));

    let candidates = claim_paths(&paths, &environment, registry, reporter);
    reporter.info(&format!("indexed {} binaries", candidates.len()));
    let binaries = candidates
        .values()
        .map(|candidate| candidate.binary.clone())
        .collect::<Vec<_>>();
    registry.prepare_descriptions(&binaries, reporter);
    let counts = package_binary_counts(&candidates);

    let entries = candidates
        .par_iter()
        .map(|(_, candidate)| describe(config, candidate, &counts, registry))
        .collect();
    let fetchers = registry.cache();
    Ok(Cache::new(entries, fetchers))
}

struct Candidate {
    binary: Binary,
    owner: Option<Ownership>,
}

fn scan_directories(environment: &Environment, registry: &Registry) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let mut seen = HashSet::new();
    for directory in &environment.path_dirs {
        push_unique_directory(&mut directories, &mut seen, directory);
    }
    for directory in registry.bin_dirs(environment) {
        push_unique_directory(&mut directories, &mut seen, &directory);
    }
    directories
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

fn collect_executables(directories: &[PathBuf], reporter: &dyn Reporter) -> Vec<PathBuf> {
    let stage = reporter.stage("scanning directories", directories.len());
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
            (!is_app_path(&path) && !is_library_path(&path)).then_some(path)
        })
        .collect()
}

fn claim_paths(
    paths: &[PathBuf],
    environment: &Environment,
    registry: &Registry,
    reporter: &dyn Reporter,
) -> BTreeMap<String, Candidate> {
    let stage = reporter.stage("classifying binaries", paths.len());
    let candidates = paths
        .par_iter()
        .map(|path| {
            let candidate = claim_path(path, environment, registry);
            if let Some(stage) = &stage {
                stage.advance();
            }
            candidate
        })
        .collect::<Vec<_>>();
    first_by_key(candidates.into_iter().flatten())
}

fn claim_path(
    path: &Path,
    environment: &Environment,
    registry: &Registry,
) -> Option<(String, Candidate)> {
    let name = binary_name(path)?;
    let canonical = canonicalize(path);
    let binary = Binary::new(name.clone(), path.to_path_buf(), canonical);
    let owner = registry.claim(environment, &binary);
    Some((name, Candidate { binary, owner }))
}

fn binary_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

fn first_by_key<K: Ord, T>(items: impl IntoIterator<Item = (K, T)>) -> BTreeMap<K, T> {
    let mut merged = BTreeMap::new();
    for (key, value) in items {
        merged.entry(key).or_insert(value);
    }
    merged
}

fn package_binary_counts(
    candidates: &BTreeMap<String, Candidate>,
) -> BTreeMap<(String, String), usize> {
    let mut counts = BTreeMap::new();
    for candidate in candidates.values() {
        let Some(owner) = &candidate.owner else {
            continue;
        };
        let Some(package) = &owner.package else {
            continue;
        };
        *counts
            .entry((owner.manager.id.clone(), package.clone()))
            .or_insert(0) += 1;
    }
    counts
}

fn describe(
    config: &Config,
    candidate: &Candidate,
    counts: &BTreeMap<(String, String), usize>,
    registry: &Registry,
) -> Entry {
    let owner = candidate.owner.as_ref();
    let package_binary_count = owner
        .and_then(|owner| owner.package.as_ref().map(|package| (owner, package)))
        .and_then(|(owner, package)| {
            counts
                .get(&(owner.manager.id.clone(), package.clone()))
                .copied()
        })
        .unwrap_or(0);
    let context = Context {
        binary: &candidate.binary,
        owner,
        package_binary_count,
    };

    let description = config
        .overrides()
        .description(
            &candidate.binary.name,
            owner.and_then(|owner| owner.package.as_deref()),
        )
        .map(|text| Description {
            text: text.to_owned(),
            source: Source::user_override(),
            owner: None,
        })
        .or_else(|| registry.describe(&context))
        .or_else(|| {
            let owner = owner?;
            let text = owner.package_description.as_deref()?;
            Some(Description {
                text: text.to_owned(),
                source: owner.manager.clone(),
                owner: owner.package.clone(),
            })
        });

    Entry {
        binary: candidate.binary.name.clone(),
        package: owner.and_then(|owner| owner.package.clone()),
        manager: owner.map_or_else(crate::fetchers::Source::unmanaged, |owner| {
            owner.manager.clone()
        }),
        version: owner.and_then(|owner| owner.version.clone()),
        description: description
            .as_ref()
            .map(|description| description.text.clone()),
        description_source: description
            .as_ref()
            .map(|description| description.source.clone()),
        description_owner: description.and_then(|description| description.owner),
        path: candidate.binary.path.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::{executable_paths, first_by_key, package_binary_counts};

    #[test]
    fn keeps_the_first_candidate_for_a_binary() {
        let merged = first_by_key([(String::from("tool"), 1), (String::from("tool"), 2)]);
        assert_eq!(merged.get("tool"), Some(&1));
    }

    #[test]
    fn counts_only_packages() {
        assert!(package_binary_counts(&Default::default()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn filters_non_executable_entries() {
        let directory = tempfile::tempdir().expect("temp dir");
        crate::helpers::write_script(&directory.path().join("tool"), "#!/bin/sh\nexit 0\n");
        std::fs::write(directory.path().join("plain"), "plain").expect("plain");

        let paths = executable_paths(directory.path());
        assert_eq!(paths.len(), 1);
        assert!(paths[0].ends_with("tool"));
    }
}

// Kani checks the merge step; filesystem and rayon stay outside the verifier.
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
