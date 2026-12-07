//! Persistent index cache.

use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::NamedTempFile;

use crate::indexer::{Entry, Error, Result};

/// Serialized index and reusable fetcher cache payloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Cache {
    pub(crate) entries: Vec<Entry>,
    pub(crate) fetchers: BTreeMap<String, Value>,
}

impl Cache {
    /// Create a cache from the current index and fetcher payloads.
    pub(crate) fn new(entries: Vec<Entry>, fetchers: BTreeMap<String, Value>) -> Self {
        Self { entries, fetchers }
    }

    /// Load a cache, returning `None` when it is absent or incompatible.
    pub(crate) fn load(path: &Path) -> Result<Option<Self>> {
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };

        Ok(serde_json::from_slice(&data).ok())
    }

    /// Write the cache atomically inside its parent directory.
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;

        let mut temporary = NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(temporary.as_file_mut(), self).map_err(|source| {
            Error::Cache {
                path: path.to_path_buf(),
                source,
            }
        })?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(path)
            .map_err(|error| Error::Io(error.error))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::helpers::tests::entry;
    use super::Cache;

    #[test]
    fn round_trips() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("index.json");
        let mut fetchers = BTreeMap::new();
        fetchers.insert(
            String::from("dev.bindex.help"),
            serde_json::json!({"cached": true}),
        );
        let cache = Cache::new(vec![entry("tool", "pkg", "Does a thing")], fetchers);

        cache.save(&path).expect("save");
        let loaded = Cache::load(&path).expect("load").expect("cache");

        assert_eq!(loaded.entries, cache.entries);
        assert_eq!(loaded.fetchers, cache.fetchers);
    }

    #[test]
    fn ignores_old_cache() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("index.json");
        std::fs::write(&path, r#"{"version":23,"entries":[],"help":{}}"#).expect("cache");
        assert!(Cache::load(&path).expect("load").is_none());
    }

    #[test]
    fn missing_cache_is_none() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("missing.json");
        assert!(Cache::load(&path).expect("load").is_none());
    }
}
