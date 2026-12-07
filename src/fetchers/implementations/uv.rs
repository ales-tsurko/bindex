//! uv tool metadata.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use crate::{
    fetchers::{Classified, Environment, FetcherBase, PackageBackend, PackageFacts, Result},
    helpers::{clean, first_component, is_executable},
};

/// uv backend.
#[derive(Debug)]
pub(crate) struct UvManager;

impl FetcherBase for UvManager {
    fn id(&self) -> &'static str {
        "sh.astral.uv"
    }

    fn name(&self) -> &'static str {
        "uv"
    }

    fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        vec![environment.home.join(".local").join("bin")]
    }
}

impl PackageBackend for UvManager {
    // Keyed by binary name.
    type Metadata = BTreeMap<String, PackageFacts>;

    fn load(&self, environment: &Environment) -> Result<BTreeMap<String, PackageFacts>> {
        Ok(load(&environment.uv_tool_dir))
    }

    fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &BTreeMap<String, PackageFacts>,
    ) -> Option<Classified> {
        let relative = canonical.strip_prefix(&environment.uv_tool_dir).ok()?;
        let tool = first_component(relative)?;
        let meta = metadata.get(binary);
        Some(Classified::from_facts(meta, Some(tool)))
    }
}

/// Load metadata for tools installed by `uv tool install`.
pub(crate) fn load(root: &Path) -> BTreeMap<String, PackageFacts> {
    let Ok(entries) = fs::read_dir(root) else {
        return BTreeMap::new();
    };
    let mut metadata = BTreeMap::new();
    for tool_dir in entries.flatten().map(|entry| entry.path()) {
        if !tool_dir.is_dir() {
            continue;
        }
        let Some(tool) = directory_name(&tool_dir) else {
            continue;
        };
        for binary in tool_binaries(&tool_dir) {
            metadata.insert(binary.clone(), metadata_for_bin(&tool_dir, &tool, &binary));
        }
    }
    metadata
}

fn directory_name(directory: &Path) -> Option<String> {
    let name = directory.file_name()?.to_string_lossy().into_owned();
    (!name.is_empty()).then_some(name)
}

fn tool_binaries(tool_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(tool_dir.join("bin")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let metadata = fs::metadata(&path).ok()?;
            if !metadata.is_file() || !is_executable(&path, &metadata) {
                return None;
            }
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some(name)
        })
        .collect()
}

fn metadata_for_bin(tool_dir: &Path, tool: &str, binary: &str) -> PackageFacts {
    let entry = find_entry_metadata(tool_dir, binary);
    let metadata = entry.or_else(|| find_named_metadata(tool_dir, tool));

    match metadata.and_then(|path| super::python::read_metadata(&path)) {
        Some(meta) => PackageFacts {
            package: meta.name.unwrap_or_else(|| tool.to_owned()),
            version: meta.version,
            description: meta.summary.and_then(|value| clean(&value)),
        },
        None => PackageFacts {
            package: tool.to_owned(),
            version: None,
            description: None,
        },
    }
}

fn find_entry_metadata(tool_dir: &Path, binary: &str) -> Option<PathBuf> {
    super::python::dist_infos(tool_dir)
        .into_iter()
        .find(|dist_info| {
            super::python::entry_points(dist_info)
                .iter()
                .any(|name| name == binary)
        })
}

fn find_named_metadata(tool_dir: &Path, tool: &str) -> Option<PathBuf> {
    let wanted = normalize(tool);
    super::python::dist_infos(tool_dir)
        .into_iter()
        .find(|dist_info| {
            super::python::read_metadata(dist_info)
                .and_then(|meta| meta.name)
                .is_some_and(|name| normalize(&name) == wanted)
        })
}

fn normalize(value: &str) -> String {
    value.to_ascii_lowercase().replace(['-', '_'], "")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use proptest::prelude::*;

    use super::{super::python::parse_metadata, load};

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
            let meta = parse_metadata(&text);
            prop_assert_eq!(meta.name.as_deref(), Some(name.trim()));
            prop_assert_eq!(meta.version.as_deref(), Some(version.as_str()));
            prop_assert_eq!(meta.summary.as_deref(), Some(summary.trim()));
        }

        #[test]
        fn arbitrary_metadata_never_panics(text in any::<String>()) {
            let _parsed = parse_metadata(&text);
        }
    }
}
