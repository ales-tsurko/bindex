//! Indexed binary entry model.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::managers::{DescriptionSource, ManagerMetadata};

/// One indexed executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) binary: String,
    pub(crate) package: Option<String>,
    pub(crate) manager: ManagerMetadata,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) description_source: DescriptionSource,
    pub(crate) path: PathBuf,
}

impl Entry {
    pub(crate) fn unmanaged(binary: String, path: &Path) -> Self {
        Self {
            binary,
            package: None,
            manager: ManagerMetadata::unmanaged(),
            version: None,
            description: None,
            description_source: DescriptionSource::Empty,
            path: path.to_path_buf(),
        }
    }

    /// Build one representative entry for tests.
    #[cfg(test)]
    pub(crate) fn fixture(description: &str) -> Self {
        Self {
            binary: String::from("tool"),
            package: Some(String::from("pkg")),
            manager: ManagerMetadata::new("sh.brew", "Homebrew"),
            version: Some(String::from("1.0")),
            description: Some(description.to_owned()),
            description_source: DescriptionSource::Package,
            path: PathBuf::from("/bin/tool"),
        }
    }

    /// Prefer a help description over package text when it is more specific.
    pub(crate) fn apply_help(&mut self, description: &str) {
        self.description = Some(description.to_owned());
        self.description_source = DescriptionSource::Help;
    }

    /// Whether a help description improves on the package description.
    pub(crate) fn help_beats_package(&self, description: &str) -> bool {
        self.description_source != DescriptionSource::Package
            || !description
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("usage:")
    }

    /// Render one entry as a tab-separated line.
    pub(crate) fn to_tsv(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            self.binary,
            self.package.as_deref().unwrap_or_default(),
            self.manager.name,
            self.version.as_deref().unwrap_or_default(),
            self.description.as_deref().unwrap_or_default(),
            self.path.display()
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::Entry;
    use crate::managers::{DescriptionSource, ManagerMetadata};

    #[test]
    fn renders_tsv_fields() {
        let entry = Entry {
            binary: String::from("tool"),
            package: None,
            manager: ManagerMetadata::unmanaged(),
            version: None,
            description: None,
            description_source: DescriptionSource::Empty,
            path: PathBuf::from("/bin/tool"),
        };
        assert_eq!(entry.to_tsv(), "tool\t\tunmanaged\t\t\t/bin/tool");
    }
}
