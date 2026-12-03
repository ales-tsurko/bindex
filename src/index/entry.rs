//! Indexed binary entry model.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::managers::ManagerMetadata;

/// One indexed executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) binary: String,
    pub(crate) package: Option<String>,
    pub(crate) manager: ManagerMetadata,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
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
            path: path.to_path_buf(),
        }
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
    use crate::managers::ManagerMetadata;

    #[test]
    fn renders_tsv_fields() {
        let entry = Entry {
            binary: String::from("tool"),
            package: None,
            manager: ManagerMetadata::unmanaged(),
            version: None,
            description: None,
            path: PathBuf::from("/bin/tool"),
        };
        assert_eq!(entry.to_tsv(), "tool\t\tunmanaged\t\t\t/bin/tool");
    }
}
