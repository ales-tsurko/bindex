//! uv tool metadata.

use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use super::first_component;
use crate::{
    error::Result,
    fsutil::is_executable,
    managers::{Classified, Environment, ManagerBackend, Metadata, PackageMeta, sanitize_field},
};

/// uv backend.
#[derive(Debug)]
pub(crate) struct UvManager;

impl ManagerBackend for UvManager {
    fn id(&self) -> &'static str {
        "sh.astral.uv"
    }

    fn name(&self) -> &'static str {
        "uv"
    }

    fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        vec![environment.home.join(".local").join("bin")]
    }

    fn load(&self, environment: &Environment) -> Result<BTreeMap<String, PackageMeta>> {
        Ok(load(&environment.uv_tool_dir))
    }

    fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &Metadata,
    ) -> Option<Classified> {
        let relative = canonical.strip_prefix(&environment.uv_tool_dir).ok()?;
        let tool = first_component(relative)?;
        let meta = metadata.get(self.id(), binary);
        Some(Classified::from_meta(meta, Some(tool)))
    }
}

/// Load metadata for tools installed by `uv tool install`.
pub(crate) fn load(root: &Path) -> BTreeMap<String, PackageMeta> {
    let mut metadata = BTreeMap::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return metadata,
        Err(_) => return metadata,
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let tool_dir = entry.path();
        if !tool_dir.is_dir() {
            continue;
        }
        let tool = tool_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if tool.is_empty() {
            continue;
        }

        let bins = tool_dir.join("bin");
        let bin_entries = match fs::read_dir(&bins) {
            Ok(entries) => entries,
            Err(_) => continue,
        };

        for bin_entry in bin_entries {
            let bin_entry = match bin_entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = bin_entry.path();
            let Ok(metadata_file) = fs::metadata(&path) else {
                continue;
            };
            if !metadata_file.is_file() || !is_executable(&path, &metadata_file) {
                continue;
            }
            let Some(binary) = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                continue;
            };

            let package = metadata_for_bin(&tool_dir, &tool, &binary);
            metadata.insert(binary, package);
        }
    }

    metadata
}

fn metadata_for_bin(tool_dir: &Path, tool: &str, binary: &str) -> PackageMeta {
    let entry = find_entry_metadata(tool_dir, binary);
    let metadata = entry
        .or_else(|| find_named_metadata(tool_dir, tool))
        .and_then(|path| read_metadata(&path));

    match metadata {
        Some((name, version, description)) => PackageMeta {
            package: name.unwrap_or_else(|| tool.to_owned()),
            version,
            description: description.and_then(|value| sanitize_field(&value)),
        },
        None => PackageMeta {
            package: tool.to_owned(),
            version: None,
            description: None,
        },
    }
}

fn find_entry_metadata(tool_dir: &Path, binary: &str) -> Option<PathBuf> {
    for dist_info in dist_infos(tool_dir) {
        let entry_points = dist_info.join("entry_points.txt");
        let Ok(text) = fs::read_to_string(&entry_points) else {
            continue;
        };
        if text.lines().any(|line| {
            line.split_once('=')
                .is_some_and(|(name, _)| name.trim() == binary)
        }) {
            return Some(dist_info.join("METADATA"));
        }
    }
    None
}

fn find_named_metadata(tool_dir: &Path, tool: &str) -> Option<PathBuf> {
    let wanted = normalize(tool);
    for dist_info in dist_infos(tool_dir) {
        let metadata = dist_info.join("METADATA");
        let Some((name, _, _)) = read_metadata(&metadata) else {
            continue;
        };
        if name.is_some_and(|name| normalize(&name) == wanted) {
            return Some(metadata);
        }
    }
    None
}

fn dist_infos(tool_dir: &Path) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let lib = tool_dir.join("lib");
    let Ok(entries) = fs::read_dir(lib) else {
        return directories;
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("python") {
            continue;
        }
        let site_packages = path.join("site-packages");
        let Ok(packages) = fs::read_dir(site_packages) else {
            continue;
        };
        for package in packages {
            let package = match package {
                Ok(package) => package,
                Err(_) => continue,
            };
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

fn read_metadata(path: &Path) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let text = fs::read_to_string(path).ok()?;
    Some(parse_metadata(&text))
}

fn parse_metadata(text: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut name = None;
    let mut version = None;
    let mut summary = None;

    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Name: ") {
            name = Some(value.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("Version: ") {
            version = Some(value.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("Summary: ") {
            summary = Some(value.trim().to_owned());
        }
    }

    (name, version, summary)
}

fn normalize(value: &str) -> String {
    value.to_ascii_lowercase().replace(['-', '_'], "")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use proptest::prelude::*;

    use super::{load, parse_metadata};

    #[cfg(unix)]
    #[test]
    fn reads_entry_point_metadata() {
        let directory = tempfile::tempdir().expect("temp dir");
        let tool = directory.path().join("nano-pdf");
        let bin = tool.join("bin");
        let dist_info = tool
            .join("lib")
            .join("python3.12")
            .join("site-packages")
            .join("nano_pdf-0.2.1.dist-info");
        fs::create_dir_all(&bin).expect("bin");
        fs::create_dir_all(&dist_info).expect("dist-info");
        fs::write(bin.join("nano-pdf"), "#!/bin/sh\n").expect("binary");
        let mut permissions = fs::metadata(bin.join("nano-pdf"))
            .expect("binary metadata")
            .permissions();
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        fs::set_permissions(bin.join("nano-pdf"), permissions).expect("permissions");
        fs::write(
            dist_info.join("entry_points.txt"),
            "[console_scripts]\nnano-pdf = nano_pdf.cli:main\n",
        )
        .expect("entry points");
        fs::write(
            dist_info.join("METADATA"),
            "Name: nano-pdf\nVersion: 0.2.1\nSummary: Edit PDF slides\n",
        )
        .expect("metadata");

        let metadata = load(directory.path());
        let entry = metadata.get("nano-pdf").expect("nano-pdf");
        assert_eq!(entry.package, "nano-pdf");
        assert_eq!(entry.version.as_deref(), Some("0.2.1"));
        assert_eq!(entry.description.as_deref(), Some("Edit PDF slides"));
    }

    proptest! {
        #[test]
        fn reads_metadata_headers(
            name in "[A-Za-z][A-Za-z0-9 ._-]{0,20}",
            version in "[0-9]+\\.[0-9]+\\.[0-9]+",
            summary in "[^\\n\\r]{0,60}",
        ) {
            let text = format!("Name: {name}\nVersion: {version}\nSummary: {summary}\n");
            let (parsed_name, parsed_version, parsed_summary) = parse_metadata(&text);
            prop_assert_eq!(parsed_name.as_deref(), Some(name.trim()));
            prop_assert_eq!(parsed_version.as_deref(), Some(version.as_str()));
            prop_assert_eq!(parsed_summary.as_deref(), Some(summary.trim()));
        }

        #[test]
        fn arbitrary_metadata_never_panics(text in any::<String>()) {
            let _parsed = parse_metadata(&text);
        }
    }
}
