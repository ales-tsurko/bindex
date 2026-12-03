//! npm and Bun package metadata.

use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::package_from_relative;
use crate::{
    error::Result,
    managers::{Classified, Environment, ManagerBackend, Metadata, PackageMeta, sanitize_field},
};

const MAX_DEPTH: usize = 3;

#[derive(Debug, Clone, Copy)]
enum NodeKind {
    Npm,
    Bun,
}

/// npm or Bun backend.
#[derive(Debug)]
pub(crate) struct NodeManager {
    kind: NodeKind,
    prefix: PathBuf,
}

impl NodeManager {
    pub(crate) fn npm(prefix: &Path) -> Self {
        Self {
            kind: NodeKind::Npm,
            prefix: prefix.to_path_buf(),
        }
    }

    pub(crate) fn bun(prefix: &Path) -> Self {
        Self {
            kind: NodeKind::Bun,
            prefix: prefix.to_path_buf(),
        }
    }

    fn modules(&self) -> PathBuf {
        match self.kind {
            NodeKind::Npm => self.prefix.join("lib").join("node_modules"),
            NodeKind::Bun => self
                .prefix
                .join("install")
                .join("global")
                .join("node_modules"),
        }
    }
}

impl ManagerBackend for NodeManager {
    fn id(&self) -> &'static str {
        match self.kind {
            NodeKind::Npm => "com.npmjs.npm",
            NodeKind::Bun => "sh.bun",
        }
    }

    fn name(&self) -> &'static str {
        match self.kind {
            NodeKind::Npm => "npm",
            NodeKind::Bun => "Bun",
        }
    }

    fn bin_dirs(&self, _environment: &Environment) -> Vec<PathBuf> {
        vec![self.prefix.join("bin")]
    }

    fn load(&self, _environment: &Environment) -> Result<BTreeMap<String, PackageMeta>> {
        Ok(load(&self.modules()))
    }

    fn classify(
        &self,
        _environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &Metadata,
    ) -> Option<Classified> {
        let modules = self.modules();
        let relative = canonical.strip_prefix(modules).ok()?;
        let package = package_from_relative(relative);
        let meta = metadata.get(self.id(), binary);
        Some(Classified::from_meta(meta, package))
    }
}

/// Load global package metadata from a `node_modules` tree.
pub(crate) fn load(root: &Path) -> BTreeMap<String, PackageMeta> {
    let mut metadata = BTreeMap::new();
    if !root.is_dir() {
        return metadata;
    }

    let mut files = Vec::new();
    collect_package_files(root, 0, &mut files);

    for file in files {
        let Some((package, meta, bins)) = read_package(&file) else {
            continue;
        };
        for binary in bins {
            metadata.entry(binary).or_insert_with(|| PackageMeta {
                package: package.clone(),
                version: meta.version.clone(),
                description: meta.description.clone(),
            });
        }
    }

    metadata
}

fn collect_package_files(directory: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH {
        return;
    }

    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return,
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

        if file_type.is_dir() && depth < MAX_DEPTH {
            collect_package_files(&path, depth + 1, files);
        } else if file_type.is_file() && path.file_name().is_some_and(|name| name == "package.json")
        {
            files.push(path);
        }
    }
}

fn read_package(path: &Path) -> Option<(String, PackageMeta, Vec<String>)> {
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let package = value.get("name")?.as_str()?.to_owned();
    let version = value
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .and_then(sanitize_field);

    let bins = match value.get("bin") {
        Some(Value::String(_)) => package
            .rsplit('/')
            .next()
            .map(str::to_owned)
            .into_iter()
            .collect(),
        Some(Value::Object(entries)) => entries.keys().cloned().collect(),
        _ => Vec::new(),
    };

    Some((
        package.clone(),
        PackageMeta {
            package,
            version,
            description,
        },
        bins,
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::load;

    #[test]
    fn reads_scoped_package_bins() {
        let directory = tempfile::tempdir().expect("temp dir");
        let package = directory
            .path()
            .join("@scope")
            .join("tool")
            .join("package.json");
        fs::create_dir_all(package.parent().expect("parent")).expect("dirs");
        fs::write(
            &package,
            r#"{
              "name": "@scope/tool",
              "version": "1.2.3",
              "description": "A useful tool",
              "bin": { "tool": "bin/tool", "tool-helper": "bin/helper" }
            }"#,
        )
        .expect("package");

        let metadata = load(directory.path());
        assert_eq!(metadata.len(), 2);
        let tool = metadata.get("tool").expect("tool");
        assert_eq!(tool.package, "@scope/tool");
        assert_eq!(tool.version.as_deref(), Some("1.2.3"));
        assert_eq!(tool.description.as_deref(), Some("A useful tool"));
    }
}
