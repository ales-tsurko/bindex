//! Indexed binary entry model.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::fetchers::Source;

/// One indexed executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) binary: String,
    pub(crate) package: Option<String>,
    pub(crate) manager: Source,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) description_source: Option<Source>,
    pub(crate) description_owner: Option<String>,
    pub(crate) path: PathBuf,
}

impl Entry {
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
    use crate::fetchers::Source;

    #[test]
    fn renders_tsv_fields() {
        let entry = Entry {
            binary: String::from("tool"),
            package: None,
            manager: Source::unmanaged(),
            version: None,
            description: None,
            description_source: None,
            description_owner: None,
            path: PathBuf::from("/bin/tool"),
        };
        assert_eq!(entry.to_tsv(), "tool\t\tunmanaged\t\t\t/bin/tool");
    }
}
