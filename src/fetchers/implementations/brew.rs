//! Homebrew formula metadata.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;

use crate::{
    fetchers::{Classified, Environment, Error, FetcherBase, PackageBackend, PackageFacts, Result},
    helpers::{clean, first_component},
};

/// Homebrew backend.
#[derive(Debug)]
pub(crate) struct BrewManager;

impl FetcherBase for BrewManager {
    fn id(&self) -> &'static str {
        "sh.brew"
    }

    fn name(&self) -> &'static str {
        "Homebrew"
    }

    fn bin_dirs(&self, environment: &Environment) -> Vec<PathBuf> {
        environment
            .brew_prefix
            .as_ref()
            .map(|prefix| vec![prefix.join("bin")])
            .unwrap_or_default()
    }
}

impl PackageBackend for BrewManager {
    // Keyed by formula name.
    type Metadata = BTreeMap<String, PackageFacts>;

    fn load(&self, _environment: &Environment) -> Result<BTreeMap<String, PackageFacts>> {
        load()
    }

    fn classify(
        &self,
        environment: &Environment,
        canonical: &Path,
        _binary: &str,
        metadata: &BTreeMap<String, PackageFacts>,
    ) -> Option<Classified> {
        let cellar = environment.brew_cellar.as_ref()?;
        let relative = canonical.strip_prefix(cellar).ok()?;
        let formula = first_component(relative)?;
        let meta = metadata.get(&formula);
        Some(Classified::from_facts(meta, Some(formula)))
    }
}

#[derive(Debug, Deserialize)]
struct BrewInfo {
    #[serde(default)]
    formulae: Vec<Formula>,
}

#[derive(Debug, Deserialize)]
struct Formula {
    name: String,
    #[serde(default)]
    desc: Option<String>,
    #[serde(default)]
    versions: Versions,
    #[serde(default)]
    installed: Vec<Installed>,
}

#[derive(Debug, Default, Deserialize)]
struct Versions {
    #[serde(default)]
    stable: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Installed {
    #[serde(default)]
    version: Option<String>,
}

/// Load installed Homebrew formula metadata.
pub(crate) fn load() -> Result<BTreeMap<String, PackageFacts>> {
    let output = Command::new("brew")
        .args(["info", "--json=v2", "--installed"])
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_ANALYTICS", "1")
        .env("HOMEBREW_NO_ENV_HINTS", "1")
        .output()
        .map_err(|source| Error::Command {
            program: String::from("brew"),
            source,
        })?;

    if !output.status.success() {
        return Ok(BTreeMap::new());
    }

    let text = String::from_utf8_lossy(&output.stdout);
    parse(&text)
}

fn parse(text: &str) -> Result<BTreeMap<String, PackageFacts>> {
    let info: BrewInfo = serde_json::from_str(text)?;
    let mut metadata = BTreeMap::new();

    for formula in info.formulae {
        let version = formula
            .installed
            .first()
            .and_then(|installed| installed.version.clone())
            .or_else(|| formula.versions.stable.clone());
        let description = formula.desc.as_deref().and_then(clean);

        metadata.insert(
            formula.name.clone(),
            PackageFacts {
                package: formula.name,
                version,
                description,
            },
        );
    }

    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::parse;

    #[test]
    fn parses_formula_description_and_version() {
        let json = r#"
        {
          "formulae": [
            {
              "name": "fzf",
              "desc": "Command-line fuzzy finder",
              "versions": { "stable": "0.75.0" },
              "installed": [{ "version": "0.75.0" }]
            }
          ]
        }
        "#;
        let metadata = parse(json).expect("valid brew json");
        let formula = metadata.get("fzf").expect("fzf");
        assert_eq!(formula.package, "fzf");
        assert_eq!(formula.version.as_deref(), Some("0.75.0"));
        assert_eq!(
            formula.description.as_deref(),
            Some("Command-line fuzzy finder")
        );
    }

    proptest! {
        #[test]
        fn parses_any_valid_formula(
            name in "[a-z][a-z0-9-]{0,20}",
            description in any::<String>(),
            version in "[0-9]+\\.[0-9]+\\.[0-9]+",
        ) {
            let expected_description =
                description.split_whitespace().collect::<Vec<_>>().join(" ");
            let json = serde_json::json!({
                "formulae": [{
                    "name": name.clone(),
                    "desc": description,
                    "versions": { "stable": version.clone() },
                    "installed": []
                }]
            })
            .to_string();

            let metadata = parse(&json).expect("valid formula");
            let formula = metadata.get(&name).expect("formula");
            prop_assert_eq!(&formula.package, &name);
            prop_assert_eq!(formula.version.as_deref(), Some(version.as_str()));
            if let Some(actual) = &formula.description {
                prop_assert_eq!(actual, &expected_description);
            }
        }

        #[test]
        fn arbitrary_brew_json_never_panics(text in any::<String>()) {
            let _parsed = parse(&text);
        }
    }
}
