//! Python distribution metadata from `dist-info` directories.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use crate::{
    fetchers::{Context, Description, Environment, Fetcher, FetcherBase, Reporter, Result},
    helpers::clean,
};

/// Python console-script fetcher.
#[derive(Debug, Default)]
pub(crate) struct PythonFetcher {
    scripts: PythonScripts,
}

impl FetcherBase for PythonFetcher {
    fn id(&self) -> &'static str {
        "dev.bindex.python"
    }

    fn name(&self) -> &'static str {
        "Python"
    }
}

impl Fetcher for PythonFetcher {
    fn prepare(&mut self, environment: &Environment, _reporter: &dyn Reporter) -> Result<()> {
        self.scripts = PythonScripts::discover(environment);
        Ok(())
    }

    fn describe(&self, context: &Context<'_>) -> Option<Description> {
        let script = self
            .scripts
            .description(&context.binary.name, &context.binary.canonical)?;
        Some(Description {
            text: script.description.clone(),
            source: self.source(),
            owner: Some(script.package.clone()),
        })
    }
}

/// One Python console script and the distribution that provides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptMeta {
    pub(crate) package: String,
    pub(crate) version: Option<String>,
    pub(crate) description: String,
}

/// Python console scripts keyed by executable name.
#[derive(Debug, Default)]
pub(crate) struct PythonScripts {
    scripts: BTreeMap<String, ScriptMeta>,
}

impl PythonScripts {
    /// Scan Python environments reachable from the current system.
    pub(crate) fn discover(environment: &Environment) -> Self {
        Self::discover_in(&roots(environment))
    }

    /// Distribution metadata for a Python script at `path`.
    pub(crate) fn description(&self, binary: &str, path: &Path) -> Option<&ScriptMeta> {
        let script = self
            .scripts
            .get(binary)
            .or_else(|| version_base(binary).and_then(|base| self.scripts.get(base)))?;
        is_python_script(path).then_some(script)
    }

    fn discover_in(roots: &[PathBuf]) -> Self {
        let mut seen = HashSet::new();
        let mut directories = Vec::new();
        for root in roots {
            for dist_info in dist_infos(root) {
                if seen.insert(dist_info.clone()) {
                    directories.push(dist_info);
                }
            }
        }

        let mut scripts = BTreeMap::new();
        for dist_info in directories {
            let Some(meta) = read_metadata(&dist_info) else {
                continue;
            };
            let Some(description) = meta.summary.and_then(|summary| clean(&summary)) else {
                continue;
            };
            let Some(package) = meta.name else {
                continue;
            };
            let version = meta.version;
            for script in entry_points(&dist_info) {
                scripts.entry(script).or_insert_with(|| ScriptMeta {
                    package: package.clone(),
                    version: version.clone(),
                    description: description.clone(),
                });
            }
        }

        Self { scripts }
    }
}

/// Facts from a distribution's `METADATA` file.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DistMeta {
    pub(crate) name: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) summary: Option<String>,
}

/// Find every `.dist-info` directory under a root's Python lib directories.
pub(crate) fn dist_infos(root: &Path) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let Ok(entries) = fs::read_dir(root.join("lib")) else {
        return directories;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("python") {
            continue;
        }
        let Ok(packages) = fs::read_dir(path.join("site-packages")) else {
            continue;
        };
        for package in packages.flatten() {
            let candidate = package.path();
            if candidate
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".dist-info"))
            {
                directories.push(candidate);
            }
        }
    }

    directories
}

/// Read `METADATA` from a `dist-info` directory.
pub(crate) fn read_metadata(dist_info: &Path) -> Option<DistMeta> {
    let text = fs::read_to_string(dist_info.join("METADATA")).ok()?;
    Some(parse_metadata(&text))
}

/// Parse the RFC 822 headers used by `METADATA`.
pub(crate) fn parse_metadata(text: &str) -> DistMeta {
    let mut meta = DistMeta::default();

    for line in text.lines() {
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Name: ") {
            meta.name = Some(value.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("Version: ") {
            meta.version = Some(value.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("Summary: ") {
            meta.summary = Some(value.trim().to_owned());
        }
    }

    meta
}

/// Console and GUI script names declared by a distribution.
pub(crate) fn entry_points(dist_info: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(dist_info.join("entry_points.txt")) else {
        return Vec::new();
    };
    parse_entry_points(&text)
}

fn parse_entry_points(text: &str) -> Vec<String> {
    let mut scripts = Vec::new();
    let mut in_scripts = false;

    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_scripts = matches!(line, "[console_scripts]" | "[gui_scripts]");
            continue;
        }
        if !in_scripts || line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((name, _)) = line.split_once('=') {
            let name = name.trim();
            if !name.is_empty() {
                scripts.push(name.to_owned());
            }
        }
    }

    scripts
}

fn roots(environment: &Environment) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(prefix) = &environment.brew_prefix {
        roots.push(prefix.clone());
        roots.extend(child_directories(&prefix.join("opt"), "python@"));
    }
    roots.push(environment.home.join(".local"));
    roots.extend(child_directories(
        &environment.home.join(".pyenv").join("versions"),
        "",
    ));
    roots.extend(child_directories(
        &environment.home.join("Library").join("Python"),
        "",
    ));
    roots.extend(child_directories(
        &environment.home.join(".local").join("pipx").join("venvs"),
        "",
    ));
    roots.extend(child_directories(&environment.uv_tool_dir, ""));
    roots
}

fn child_directories(parent: &Path, prefix: &str) -> Vec<PathBuf> {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };

    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            (path.is_dir() && name.starts_with(prefix)).then_some(path)
        })
        .collect()
}

fn version_base(binary: &str) -> Option<&str> {
    let mut base = binary;
    loop {
        let Some((prefix, suffix)) = base.rsplit_once(['.', '-']) else {
            return (base != binary).then_some(base);
        };
        if prefix.is_empty() || suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
            return (base != binary).then_some(base);
        }
        base = prefix;
    }
}

fn is_python_script(path: &Path) -> bool {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut buffer = [0_u8; 512];
    let Ok(read) = file.read(&mut buffer) else {
        return false;
    };
    let text = String::from_utf8_lossy(buffer.get(..read).unwrap_or_default());
    let Some(first) = text.lines().next() else {
        return false;
    };

    first.starts_with("#!")
        && (first.to_ascii_lowercase().contains("python")
            || (text.contains("pyenv") && text.contains("exec")))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{PythonScripts, dist_infos, entry_points, parse_metadata, version_base};

    #[test]
    fn parses_core_metadata() {
        let meta = parse_metadata(
            "Metadata-Version: 2.1\nName: pip\nVersion: 24.0\nSummary: The package \
             installer\n\nLong text",
        );
        assert_eq!(meta.name.as_deref(), Some("pip"));
        assert_eq!(meta.version.as_deref(), Some("24.0"));
        assert_eq!(meta.summary.as_deref(), Some("The package installer"));
    }

    #[test]
    fn reads_script_entry_points() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dist = directory.path().join("tool-1.0.dist-info");
        fs::create_dir_all(&dist).expect("dist info");
        fs::write(
            dist.join("entry_points.txt"),
            "[console_scripts]\ntool = tool:main\ntool-helper = \
             tool:helper\n\n[gui_scripts]\ntool-gui = tool:gui\n",
        )
        .expect("entry points");

        assert_eq!(
            entry_points(&dist),
            vec![
                String::from("tool"),
                String::from("tool-helper"),
                String::from("tool-gui")
            ]
        );
    }

    #[test]
    fn finds_dist_infos_in_python_lib() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dist = directory
            .path()
            .join("lib")
            .join("python3.11")
            .join("site-packages")
            .join("tool-1.0.dist-info");
        fs::create_dir_all(&dist).expect("dist info");

        assert_eq!(dist_infos(directory.path()), vec![dist]);
    }

    #[test]
    fn reads_the_distribution_summary() {
        let (directory, path) = script_fixture("bin/tool");
        let scripts = PythonScripts::discover_in(&[directory.path().to_path_buf()]);
        assert_eq!(
            scripts
                .description("tool", &path)
                .map(|meta| meta.description.as_str()),
            Some("A useful Python tool")
        );
    }

    #[test]
    fn ignores_non_python_scripts() {
        let (directory, path) = script_fixture("bin/tool");
        fs::write(&path, "#!/bin/sh\n").expect("script");
        let scripts = PythonScripts::discover_in(&[directory.path().to_path_buf()]);
        assert_eq!(scripts.description("tool", &path), None);
    }

    fn script_fixture(script: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().to_path_buf();
        let dist = root
            .join("lib")
            .join("python3.11")
            .join("site-packages")
            .join("tool-1.0.dist-info");
        fs::create_dir_all(&dist).expect("dist info");
        fs::write(
            dist.join("METADATA"),
            "Name: tool\nVersion: 1.0\nSummary: A useful Python tool\n",
        )
        .expect("metadata");
        fs::write(
            dist.join("entry_points.txt"),
            "[console_scripts]\ntool = tool:main\n",
        )
        .expect("entry points");
        let path = root.join(script);
        fs::create_dir_all(path.parent().expect("parent")).expect("bin");
        fs::write(&path, "#!/usr/bin/env python3\n").expect("script");
        (directory, path)
    }
    #[test]
    fn keeps_root_priority_and_distribution_identity() {
        let first = tempfile::tempdir().expect("temp dir");
        let second = tempfile::tempdir().expect("temp dir");
        write_dist(first.path(), "first", "First tool");
        write_dist(second.path(), "second", "Second tool");
        let path = first.path().join("bin").join("tool");
        fs::create_dir_all(path.parent().expect("parent")).expect("bin");
        fs::write(&path, "#!/usr/bin/env python3\n").expect("script");

        let scripts =
            PythonScripts::discover_in(&[first.path().to_path_buf(), second.path().to_path_buf()]);
        let meta = scripts.description("tool", &path).expect("script");
        assert_eq!(meta.package, "first");
        assert_eq!(meta.description, "First tool");
    }

    fn write_dist(root: &std::path::Path, name: &str, summary: &str) {
        let dist = root
            .join("lib")
            .join("python3.11")
            .join("site-packages")
            .join(format!("{name}-1.0.dist-info"));
        fs::create_dir_all(&dist).expect("dist info");
        let metadata = format!("Name: {name}\nVersion: 1.0\nSummary: {summary}\n");
        fs::write(dist.join("METADATA"), metadata).expect("metadata");
        fs::write(
            dist.join("entry_points.txt"),
            "[console_scripts]\ntool = tool:main\n",
        )
        .expect("entry points");
    }

    #[test]
    fn strips_numeric_version_suffixes() {
        assert_eq!(version_base("tool3.11"), Some("tool3"));
        assert_eq!(version_base("tool-3"), Some("tool"));
        assert_eq!(version_base("tool-3.11"), Some("tool"));
        assert_eq!(version_base("tool"), None);
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::{parse_entry_points, parse_metadata};

    proptest! {
        #[test]
        fn arbitrary_metadata_never_panics(text in any::<String>()) {
            let _ = parse_metadata(&text);
        }

        #[test]
        fn arbitrary_entry_points_never_panic(text in any::<String>()) {
            for name in parse_entry_points(&text) {
                prop_assert!(!name.is_empty());
            }
        }
    }
}
