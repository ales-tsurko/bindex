//! Cargo install metadata.

use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::fetchers::{Classified, Environment, FetcherBase, PackageBackend, PackageFacts, Result};

/// Cargo backend.
#[derive(Debug)]
pub(crate) struct CargoManager;

impl FetcherBase for CargoManager {
    fn id(&self) -> &'static str {
        "org.rust-lang.cargo"
    }

    fn name(&self) -> &'static str {
        "Cargo"
    }

    fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        vec![environment.cargo_home.join("bin")]
    }
}

impl PackageBackend for CargoManager {
    // Keyed by binary name.
    type Metadata = BTreeMap<String, PackageFacts>;

    fn load(&self, environment: &Environment) -> Result<BTreeMap<String, PackageFacts>> {
        load(&environment.cargo_home)
    }

    fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        binary: &str,
        metadata: &BTreeMap<String, PackageFacts>,
    ) -> Option<Classified> {
        let bin = environment.cargo_home.join("bin");
        if !canonical.starts_with(bin) {
            return None;
        }
        let meta = metadata.get(binary);
        Some(Classified::from_facts(meta, None))
    }
}

#[derive(Debug, Deserialize)]
struct CargoInstalls {
    #[serde(default)]
    installs: BTreeMap<String, CargoInstall>,
}

#[derive(Debug, Deserialize)]
struct CargoInstall {
    #[serde(default)]
    bins: Vec<String>,
}

/// Load binary ownership from Cargo's install record.
pub(crate) fn load(cargo_home: &Path) -> Result<BTreeMap<String, PackageFacts>> {
    let path = cargo_home.join(".crates2.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    parse(&text)
}

fn parse(text: &str) -> Result<BTreeMap<String, PackageFacts>> {
    let installs: CargoInstalls = serde_json::from_str(text)?;
    let mut metadata = BTreeMap::new();

    for (key, install) in installs.installs {
        let mut parts = key.split_whitespace();
        let Some(package) = parts.next() else {
            continue;
        };
        let version = parts.next().map(str::to_owned);

        for binary in install.bins {
            metadata.insert(
                binary,
                PackageFacts {
                    package: package.to_owned(),
                    version: version.clone(),
                    description: None,
                },
            );
        }
    }

    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::parse;

    #[test]
    fn loads_from_a_cargo_home() {
        let directory = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            directory.path().join(".crates2.json"),
            r#"{"installs":{"tool 1.0.0 (registry+https://example.invalid/index)":{"bins":["tool"]}}}"#,
        )
        .expect("crates");
        let metadata = super::load(directory.path()).expect("metadata");
        assert_eq!(metadata.get("tool").expect("tool").package, "tool");
    }

    #[test]
    fn maps_bins_to_crate_and_version() {
        let json = r#"
        {
          "installs": {
            "cargo-binstall 1.26.0 (registry+https://example.invalid/index)": {
              "bins": ["cargo-binstall"]
            }
          }
        }
        "#;
        let metadata = parse(json).expect("valid cargo metadata");
        let entry = metadata.get("cargo-binstall").expect("bin");
        assert_eq!(entry.package, "cargo-binstall");
        assert_eq!(entry.version.as_deref(), Some("1.26.0"));
    }

    proptest! {
        #[test]
        fn maps_each_bin_to_its_crate(
            package in "[a-z][a-z0-9-]{0,20}",
            version in "[0-9]+\\.[0-9]+\\.[0-9]+",
            bins in prop::collection::vec("[a-z][a-z0-9-]{0,20}", 1..5),
        ) {
            let key = format!("{package} {version} (registry+https://example.invalid/index)");
            let mut installs = serde_json::Map::new();
            installs.insert(key, serde_json::json!({ "bins": bins.clone() }));
            let json = serde_json::json!({ "installs": installs }).to_string();

            let metadata = parse(&json).expect("valid cargo metadata");
            for binary in bins {
                let entry = metadata.get(&binary).expect("bin");
                prop_assert_eq!(&entry.package, &package);
                prop_assert_eq!(entry.version.as_deref(), Some(version.as_str()));
            }
        }

        #[test]
        fn arbitrary_cargo_json_never_panics(text in any::<String>()) {
            let _parsed = parse(&text);
        }
    }
}
