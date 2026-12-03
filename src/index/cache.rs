//! Persistent index cache.

use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::NamedTempFile;

use crate::error::{Error, Result};
use super::entry::Entry;

const CACHE_VERSION: u32 = 2;

/// Serialized index and reusable `--help` results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Cache {
    version: u32,
    pub(crate) entries: Vec<Entry>,
    pub(crate) help: BTreeMap<String, HelpRecord>,
}

/// Cached result of a `--help` probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HelpRecord {
    pub(crate) size: u64,
    pub(crate) modified_ms: u64,
    pub(crate) description: Option<String>,
}

impl Cache {
    /// Create a cache at the current schema version.
    pub(crate) fn new(entries: Vec<Entry>, help: BTreeMap<String, HelpRecord>) -> Self {
        Self {
            version: CACHE_VERSION,
            entries,
            help,
        }
    }

    /// Load a cache, returning `None` when it is absent or uses another schema.
    pub(crate) fn load(path: &Path) -> Result<Option<Self>> {
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };

        let value: Value = serde_json::from_slice(&data).map_err(|source| Error::Cache {
            path: path.to_path_buf(),
            source,
        })?;
        if value.get("version").and_then(Value::as_u64) != Some(u64::from(CACHE_VERSION)) {
            return Ok(None);
        }

        let cache: Self = serde_json::from_value(value).map_err(|source| Error::Cache {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(Some(cache))
    }

    /// Write the cache atomically inside its parent directory.
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;

        let mut temporary = NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(temporary.as_file_mut(), self)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(path)
            .map_err(|error| Error::Io(error.error))?;
        Ok(())
    }
}

/// Stable string key for a canonical path.
pub(crate) fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
    };

    use super::{super::entry::Entry, Cache, HelpRecord, path_key};
    use crate::managers::ManagerMetadata;

    fn entry() -> Entry {
        Entry {
            binary: String::from("tool"),
            package: Some(String::from("pkg")),
            manager: ManagerMetadata::new("sh.brew", "Homebrew"),
            version: Some(String::from("1.0")),
            description: Some(String::from("Does a thing")),
            path: PathBuf::from("/bin/tool"),
        }
    }

    #[test]
    fn round_trips() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("index.json");
        let mut help = BTreeMap::new();
        help.insert(
            path_key(Path::new("/bin/tool")),
            HelpRecord {
                size: 10,
                modified_ms: 20,
                description: Some(String::from("help")),
            },
        );
        let cache = Cache::new(vec![entry()], help);

        cache.save(&path).expect("save");
        let loaded = Cache::load(&path).expect("load").expect("cache");

        assert_eq!(loaded.entries, cache.entries);
        assert_eq!(loaded.help, cache.help);
    }

    #[test]
    fn ignores_an_older_schema() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("index.json");
        std::fs::write(&path, r#"{"version":1,"entries":[],"help":{}}"#).expect("cache");
        assert!(Cache::load(&path).expect("load").is_none());
    }

    #[test]
    fn missing_cache_is_none() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("missing.json");
        assert!(Cache::load(&path).expect("load").is_none());
    }
}
