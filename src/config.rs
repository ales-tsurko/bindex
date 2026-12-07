//! Configuration, overrides, and validation.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use thiserror::Error;

use crate::helpers::clean;

const DEFAULT_PROBE_TIMEOUT_MS: u64 = 2_000;
const DEFAULT_JOBS: usize = 8;

/// Effective runtime configuration.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    cache_dir: PathBuf,
    probe_timeout: Duration,
    jobs: usize,
    source: Option<PathBuf>,
    overrides: Overrides,
}

impl Config {
    /// Load the configuration file and environment overrides.
    pub(crate) fn load() -> Result<Self> {
        let source = config_path().filter(|path| path.is_file());
        let mut config = Self::from_file(source.as_deref())?;
        config.source = source;
        config.overrides = Overrides::load_default()?;
        config.apply_environment()?;
        config.validate()?;
        Ok(config)
    }

    fn from_file(source: Option<&Path>) -> Result<Self> {
        let file = match source {
            Some(path) if path.is_file() => {
                let text = fs::read_to_string(path).map_err(|source| Error::ConfigRead {
                    path: path.to_path_buf(),
                    source,
                })?;
                toml::from_str(&text).map_err(|source| Error::ConfigParse {
                    path: path.to_path_buf(),
                    source,
                })?
            }
            _ => FileConfig::default(),
        };

        Ok(Self {
            cache_dir: file.cache_dir.unwrap_or_else(default_cache_dir),
            probe_timeout: Duration::from_millis(
                file.probe_timeout_ms.unwrap_or(DEFAULT_PROBE_TIMEOUT_MS),
            ),
            jobs: file.jobs.unwrap_or(DEFAULT_JOBS),
            source: None,
            overrides: Overrides::default(),
        })
    }

    /// Directory that holds the index and help cache.
    pub(crate) fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Path to the serialized index.
    pub(crate) fn cache_file(&self) -> PathBuf {
        self.cache_dir.join("index.json")
    }

    /// Per-binary `--help` timeout.
    pub(crate) fn probe_timeout(&self) -> Duration {
        self.probe_timeout
    }

    /// Number of parallel workers.
    pub(crate) fn jobs(&self) -> usize {
        self.jobs
    }

    /// Description overrides loaded with the configuration.
    pub(crate) fn overrides(&self) -> &Overrides {
        &self.overrides
    }

    /// Configuration file that was loaded, when one exists.
    pub(crate) fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    /// Override the cache directory from the command line.
    pub(crate) fn set_cache_dir(&mut self, directory: PathBuf) {
        self.cache_dir = directory;
    }

    fn apply_environment(&mut self) -> Result<()> {
        self.apply_values(
            env::var_os("BINDEX_CACHE_DIR"),
            env::var("BINDEX_PROBE_TIMEOUT_MS").ok(),
            env::var("BINDEX_JOBS").ok(),
        )
    }

    fn apply_values(
        &mut self,
        cache_dir: Option<OsString>,
        timeout: Option<String>,
        jobs: Option<String>,
    ) -> Result<()> {
        if let Some(value) = cache_dir {
            self.cache_dir = PathBuf::from(value);
        }
        if let Some(value) = timeout {
            let millis = value.parse::<u64>().map_err(|error| {
                Error::Invalid(format!("BINDEX_PROBE_TIMEOUT_MS is not a number: {error}"))
            })?;
            self.probe_timeout = Duration::from_millis(millis);
        }
        if let Some(value) = jobs {
            self.jobs = value
                .parse::<usize>()
                .map_err(|error| Error::Invalid(format!("BINDEX_JOBS is not a number: {error}")))?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn for_test(cache_dir: PathBuf) -> Self {
        Self {
            cache_dir,
            probe_timeout: Duration::from_secs(1),
            jobs: 1,
            source: None,
            overrides: Overrides::default(),
        }
    }

    fn validate(&self) -> Result<()> {
        if self.probe_timeout.is_zero() {
            return Err(Error::Invalid(String::from(
                "probe_timeout_ms must be greater than zero",
            )));
        }
        if self.jobs == 0 {
            return Err(Error::Invalid(String::from(
                "jobs must be greater than zero",
            )));
        }
        Ok(())
    }
}

/// Description overrides keyed by binary or package name.
#[derive(Debug, Clone, Default)]
pub(crate) struct Overrides {
    binaries: BTreeMap<String, String>,
    packages: BTreeMap<String, String>,
}

impl Overrides {
    /// Load the overrides file next to the configuration, when it exists.
    pub(crate) fn load_default() -> Result<Self> {
        match default_path() {
            Some(path) => Self::load(&path),
            None => Ok(Self::default()),
        }
    }

    /// Load overrides from a specific file. A missing file is empty overrides.
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(Error::OverridesRead {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let file: FileOverrides =
            toml::from_str(&text).map_err(|source| Error::OverridesParse {
                path: path.to_path_buf(),
                source,
            })?;
        Ok(Self::from_file(file))
    }

    /// Description for a binary, falling back to its package.
    pub(crate) fn description(&self, binary: &str, package: Option<&str>) -> Option<&str> {
        self.binaries
            .get(binary)
            .or_else(|| package.and_then(|package| self.packages.get(package)))
            .map(String::as_str)
    }

    fn from_file(file: FileOverrides) -> Self {
        Self {
            binaries: sanitized(file.binaries),
            packages: sanitized(file.packages),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    cache_dir: Option<PathBuf>,
    probe_timeout_ms: Option<u64>,
    jobs: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileOverrides {
    #[serde(default)]
    binaries: BTreeMap<String, String>,
    #[serde(default)]
    packages: BTreeMap<String, String>,
}

/// Configuration errors.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// The configuration file could not be read.
    #[error("failed to read config at {path}: {source}")]
    ConfigRead {
        /// Configuration file path.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The configuration file could not be parsed.
    #[error("failed to parse config at {path}: {source}")]
    ConfigParse {
        /// Configuration file path.
        path: PathBuf,
        /// Underlying parse error.
        #[source]
        source: toml::de::Error,
    },

    /// A configuration value is invalid.
    #[error("invalid config: {0}")]
    Invalid(String),

    /// The overrides file could not be read.
    #[error("failed to read overrides at {path}: {source}")]
    OverridesRead {
        /// Overrides file path.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The overrides file could not be parsed.
    #[error("failed to parse overrides at {path}: {source}")]
    OverridesParse {
        /// Overrides file path.
        path: PathBuf,
        /// Underlying parse error.
        #[source]
        source: toml::de::Error,
    },
}

/// Result type used by configuration loading.
pub(crate) type Result<T> = std::result::Result<T, Error>;

fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|directory| directory.join("bindex").join("config.toml"))
}

/// Default overrides file path beside `config.toml`.
pub(crate) fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|directory| directory.join("bindex").join("overrides.toml"))
}

fn default_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from(".cache"))
        .join("bindex")
}

fn sanitized(entries: BTreeMap<String, String>) -> BTreeMap<String, String> {
    entries
        .into_iter()
        .filter_map(|(key, value)| clean(&value).map(|value| (key, value)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, time::Duration};

    use super::{Config, DEFAULT_JOBS, Error, FileConfig, Overrides};

    #[test]
    fn parses_file_config() {
        let file: FileConfig = toml::from_str(
            r#"
                cache_dir = "/tmp/bindex"
                probe_timeout_ms = 500
                jobs = 3
            "#,
        )
        .expect("valid config");
        assert_eq!(file.cache_dir, Some(PathBuf::from("/tmp/bindex")));
        assert_eq!(file.probe_timeout_ms, Some(500));
        assert_eq!(file.jobs, Some(3));
    }

    #[test]
    fn rejects_unknown_keys() {
        let result = toml::from_str::<FileConfig>("unknown = true");
        result.unwrap_err();
    }

    #[test]
    fn loads_values_from_a_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("config.toml");
        std::fs::write(
            &path,
            "cache_dir = \"/tmp/bindex-cache\"\nprobe_timeout_ms = 750\njobs = 2\n",
        )
        .expect("config");
        let config = Config::from_file(Some(&path)).expect("config");
        assert_eq!(config.cache_dir(), PathBuf::from("/tmp/bindex-cache"));
        assert_eq!(config.probe_timeout(), Duration::from_millis(750));
        assert_eq!(config.jobs(), 2);
    }

    #[test]
    fn applies_environment_values() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut config = Config::for_test(directory.path().to_path_buf());
        config
            .apply_values(
                Some(std::ffi::OsString::from("/tmp/other")),
                Some(String::from("250")),
                Some(String::from("4")),
            )
            .expect("values");
        assert_eq!(config.cache_dir(), std::path::Path::new("/tmp/other"));
        assert_eq!(config.probe_timeout(), Duration::from_millis(250));
        assert_eq!(config.jobs(), 4);

        assert!(
            config
                .apply_values(None, Some(String::from("nope")), None)
                .is_err()
        );
    }

    #[test]
    fn validates_zero_values() {
        let config = Config {
            cache_dir: PathBuf::from("/tmp"),
            probe_timeout: Duration::ZERO,
            jobs: DEFAULT_JOBS,
            source: None,
            overrides: Overrides::default(),
        };
        assert!(matches!(config.validate(), Err(Error::Invalid(_))));
    }

    #[test]
    fn binary_overrides_beat_package_overrides() {
        let overrides = Overrides::load(&write_overrides(
            "[binaries]\ntool = \"specific tool\"\n\n[packages]\npkg = \"package tool\"\n",
        ))
        .expect("overrides");
        assert_eq!(
            overrides.description("tool", Some("pkg")),
            Some("specific tool")
        );
        assert_eq!(
            overrides.description("other", Some("pkg")),
            Some("package tool")
        );
        assert_eq!(overrides.description("other", None), None);
    }

    #[test]
    fn cleans_override_text() {
        let overrides = Overrides::load(&write_overrides(
            "[binaries]\ntool = \"  a   useful\\ttool  \"\n",
        ))
        .expect("overrides");
        assert_eq!(overrides.description("tool", None), Some("a useful tool"));
    }

    #[test]
    fn missing_overrides_are_empty() {
        let directory = tempfile::tempdir().expect("temp dir");
        let overrides = Overrides::load(&directory.path().join("missing.toml")).expect("overrides");
        assert_eq!(overrides.description("tool", None), None);
    }

    #[test]
    fn rejects_unknown_override_keys() {
        let path = write_overrides("[other]\ntool = \"text\"\n");
        Overrides::load(&path).unwrap_err();
    }

    fn write_overrides(text: &str) -> PathBuf {
        let mut file = tempfile::NamedTempFile::new().expect("temp file");
        std::io::Write::write_all(&mut file, text.as_bytes()).expect("overrides");
        file.keep().expect("keep").1
    }
}
