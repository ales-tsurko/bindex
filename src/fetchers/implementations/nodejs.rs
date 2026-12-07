//! npm and Bun package metadata.

use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    fetchers::{Classified, Environment, FetcherBase, PackageBackend, PackageFacts, Result},
    helpers::{clean, package_from_relative},
};

const MAX_DEPTH: usize = 3;

#[derive(Debug)]
pub(crate) struct NodejsManager {
    kind: NodejsKind,
}

impl NodejsManager {
    pub(crate) fn npm() -> Self {
        Self {
            kind: NodejsKind::Npm,
        }
    }

    pub(crate) fn bun() -> Self {
        Self {
            kind: NodejsKind::Bun,
        }
    }

    fn modules(&self, environment: &Environment) -> Option<PathBuf> {
        match self.kind {
            NodejsKind::Npm => environment
                .npm_prefix
                .as_ref()
                .map(|prefix| prefix.join("lib").join("node_modules")),
            NodejsKind::Bun => Some(
                environment
                    .bun_install
                    .join("install")
                    .join("global")
                    .join("node_modules"),
            ),
        }
    }

    fn bin_dir(&self, environment: &Environment) -> Option<PathBuf> {
        match self.kind {
            NodejsKind::Npm => environment
                .npm_prefix
                .as_ref()
                .map(|prefix| prefix.join("bin")),
            NodejsKind::Bun => Some(environment.bun_install.join("bin")),
        }
    }
}

impl FetcherBase for NodejsManager {
    fn id(&self) -> &'static str {
        match self.kind {
            NodejsKind::Npm => "com.npmjs.npm",
            NodejsKind::Bun => "sh.bun",
        }
    }

    fn name(&self) -> &'static str {
        match self.kind {
            NodejsKind::Npm => "npm",
            NodejsKind::Bun => "Bun",
        }
    }

    fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        self.bin_dir(environment).into_iter().collect()
    }
}

impl PackageBackend for NodejsManager {
    // Keyed by binary name.
    type Metadata = BTreeMap<String, PackageFacts>;

    fn load(&self, environment: &Environment) -> Result<BTreeMap<String, PackageFacts>> {
        let Some(modules) = self.modules(environment) else {
            return Ok(BTreeMap::new());
        };
        Ok(load(&modules))
    }

    fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &BTreeMap<String, PackageFacts>,
    ) -> Option<Classified> {
        let modules = self.modules(environment)?;
        let relative = canonical.strip_prefix(modules).ok()?;
        let package = package_from_relative(relative);
        let meta = metadata.get(binary);
        Some(Classified::from_facts(meta, package))
    }
}

#[derive(Debug, Clone, Copy)]
enum NodejsKind {
    Npm,
    Bun,
}

/// npm or Bun backend.
/// Load global package metadata from a `node_modules` tree.
pub(crate) fn load(root: &Path) -> BTreeMap<String, PackageFacts> {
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
            metadata.entry(binary).or_insert_with(|| PackageFacts {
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

fn read_package(path: &Path) -> Option<(String, PackageFacts, Vec<String>)> {
    let text = fs::read_to_string(path).ok()?;
    parse_package(&text)
}

fn parse_package(text: &str) -> Option<(String, PackageFacts, Vec<String>)> {
    let value: Value = serde_json::from_str(text).ok()?;
    let package = value.get("name")?.as_str()?.to_owned();
    let version = value
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .and_then(clean);

    // A string `bin` names the package binary; an object lists every binary.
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
        PackageFacts {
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

    use proptest::prelude::*;

    use super::{load, parse_package};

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

    proptest! {
        #[test]
        fn maps_object_bins_to_the_package(
            scope in "[a-z][a-z0-9-]{0,10}",
            name in "[a-z][a-z0-9-]{0,10}",
            version in "[0-9]+\\.[0-9]+\\.[0-9]+",
            bins in prop::collection::btree_map(
                "[a-z][a-z0-9-]{0,10}",
                "[a-z/.-]{0,20}",
                1..4,
            ),
        ) {
            let package = format!("@{scope}/{name}");
            let json = serde_json::json!({
                "name": package.clone(),
                "version": version.clone(),
                "bin": bins.clone(),
            })
            .to_string();

            let (parsed, meta, parsed_bins) = parse_package(&json).expect("package");
            prop_assert_eq!(parsed, package);
            prop_assert_eq!(meta.version.as_deref(), Some(version.as_str()));
            prop_assert_eq!(parsed_bins.len(), bins.len());
            for binary in bins.keys() {
                prop_assert!(parsed_bins.contains(binary));
            }
        }

        #[test]
        fn maps_a_string_bin_to_the_package_name(name in "[a-z][a-z0-9-]{0,20}") {
            let json = serde_json::json!({
                "name": name.clone(),
                "bin": "bin/tool",
            })
            .to_string();

            let (_, _, bins) = parse_package(&json).expect("package");
            prop_assert_eq!(bins, vec![name]);
        }

        #[test]
        fn arbitrary_package_json_never_panics(text in any::<String>()) {
            let _parsed = parse_package(&text);
        }
    }
}
