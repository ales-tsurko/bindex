//! Configuration loading and defaults.

use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;

use crate::error::{Error, Result};

const DEFAULT_PROBE_TIMEOUT_MS: u64 = 2_000;
const DEFAULT_JOBS: usize = 8;

/// Effective runtime configuration.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    cache_dir: PathBuf,
    probe_timeout: Duration,
    jobs: usize,
    source: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    cache_dir: Option<PathBuf>,
    probe_timeout_ms: Option<u64>,
    jobs: Option<usize>,
}

impl Config {
    /// Load the configuration file and environment overrides.
    pub(crate) fn load() -> Result<Self> {
        let source = config_path().filter(|path| path.is_file());
        let mut config = Self::from_file(source.as_deref())?;
        config.source = source;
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

    /// Number of parallel probe workers.
    pub(crate) fn jobs(&self) -> usize {
        self.jobs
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
                Error::Config(format!("BINDEX_PROBE_TIMEOUT_MS is not a number: {error}"))
            })?;
            self.probe_timeout = Duration::from_millis(millis);
        }
        if let Some(value) = jobs {
            self.jobs = value
                .parse::<usize>()
                .map_err(|error| Error::Config(format!("BINDEX_JOBS is not a number: {error}")))?;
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
        }
    }

    fn validate(&self) -> Result<()> {
        if self.probe_timeout.is_zero() {
            return Err(Error::Config(String::from(
                "probe_timeout_ms must be greater than zero",
            )));
        }
        if self.jobs == 0 {
            return Err(Error::Config(String::from(
                "jobs must be greater than zero",
            )));
        }
        Ok(())
    }
}

fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|directory| directory.join("bindex").join("config.toml"))
}

fn default_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from(".cache"))
        .join("bindex")
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, time::Duration};

    use super::{Config, DEFAULT_JOBS, FileConfig};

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
        };
        assert!(config.validate().is_err());
    }
}
