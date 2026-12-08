//! Application entrypoint and orchestration.

use std::{
    io::{self, BufRead, IsTerminal, Write},
    time::Instant,
};

use clap::Parser;
use thiserror::Error;

use crate::{
    cli::{self, Command, Progress, command},
    config::Config,
    fetchers::{
        BrewManager, CargoManager, HelpFetcher, ManFetcher, ManagerFetcher, NodejsManager,
        PythonFetcher, Registry, Reporter, UvManager,
    },
    indexer::{self, Cache, Entry},
};

/// Run the application.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    Ok(dispatch(command::Cli::parse(), Config::load()?)?)
}

fn dispatch(parsed: command::Cli, mut config: Config) -> Result<(), Error> {
    if let Some(directory) = parsed.cache_dir {
        config.set_cache_dir(directory);
    }

    match parsed.command {
        Command::Update(arguments) => {
            update(&config, arguments.no_probe, arguments.yes, parsed.quiet)
        }
        Command::List(options) => {
            let cache = load_cache(&config)?;
            cli::write_list(&cache.entries, options.pretty)?;
            Ok(())
        }
        Command::Info(options) => {
            let cache = load_cache(&config)?;
            let entry = cache
                .entries
                .iter()
                .find(|entry| entry.binary == options.binary)
                .ok_or_else(|| Error::NotFound(options.binary.clone()))?;
            command::write_info(entry)?;
            Ok(())
        }
        Command::Search(options) => {
            let cache = load_cache(&config)?;
            cli::search(&cache, options.query)?;
            Ok(())
        }
        Command::ShellInit(options) => {
            command::write_shell(options.shell)?;
            Ok(())
        }
        Command::Config => {
            command::print_config(&config)?;
            Ok(())
        }
    }
}

fn update(config: &Config, no_probe: bool, yes: bool, quiet: bool) -> Result<(), Error> {
    if !yes && !confirm(no_probe)? {
        return Ok(());
    }

    run_update(config, no_probe, quiet)
}

fn run_update(config: &Config, no_probe: bool, quiet: bool) -> Result<(), Error> {
    let started = Instant::now();
    let progress = Progress::new(quiet);
    let old = Cache::load(&config.cache_file())?
        .unwrap_or_else(|| Cache::new(Vec::new(), Default::default()));
    let mut registry = Registry::default();
    register_fetchers(&mut registry, config, no_probe);
    registry.restore(&old.fetchers);
    let cache = indexer::build(config, &mut registry, &progress)?;
    cache.save(&config.cache_file())?;

    let described = cache
        .entries
        .iter()
        .filter(|entry| entry.description.is_some())
        .count();
    progress.info(&format!(
        "indexed {} binaries ({} with descriptions) in {:.1}s",
        cache.entries.len(),
        described,
        started.elapsed().as_secs_f64()
    ));
    progress.summary(&manager_counts(&cache.entries), cache.entries.len());
    Ok(())
}

fn confirm(probe: bool) -> Result<bool, Error> {
    if !io::stdin().is_terminal() {
        return Err(Error::ConfirmationRequired);
    }

    let mut stderr = io::stderr().lock();
    prompt(probe, &mut stderr)?;
    let mut stdin = io::stdin().lock();
    Ok(read_answer(&mut stdin, &mut stderr)?)
}

fn prompt(probe: bool, output: &mut impl Write) -> io::Result<()> {
    writeln!(
        output,
        "This indexes many installed binaries and can take a few minutes."
    )?;
    if probe {
        writeln!(
            output,
            "It also runs many of them with --help to read their descriptions."
        )?;
        writeln!(
            output,
            "Probing executes installed programs; only continue if you trust them."
        )?;
        writeln!(output, "Use --no-probe to skip probing.")?;
    }
    write!(output, "Continue? [Y/n] ")?;
    output.flush()
}

fn read_answer(input: &mut impl BufRead, output: &mut impl Write) -> io::Result<bool> {
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let accepted = confirmed(&answer);
    if !accepted {
        writeln!(output, "aborted")?;
    }
    Ok(accepted)
}

fn confirmed(answer: &str) -> bool {
    let answer = answer.trim().to_ascii_lowercase();
    answer.is_empty() || matches!(answer.as_str(), "y" | "yes")
}

fn register_fetchers(registry: &mut Registry, config: &Config, no_probe: bool) {
    registry.register(ManagerFetcher::new(BrewManager));
    registry.register(ManagerFetcher::new(CargoManager));
    registry.register(ManagerFetcher::new(NodejsManager::npm()));
    registry.register(ManagerFetcher::new(NodejsManager::bun()));
    registry.register(ManagerFetcher::new(UvManager));
    registry.register(ManFetcher::default());
    registry.register(PythonFetcher::default());
    registry.register(HelpFetcher::new(
        config.probe_timeout(),
        config.jobs(),
        !no_probe,
    ));
}

fn manager_counts(entries: &[Entry]) -> Vec<(String, usize)> {
    let mut counts = std::collections::BTreeMap::<String, (String, usize)>::new();
    for entry in entries {
        let item = counts
            .entry(entry.manager.id.clone())
            .or_insert_with(|| (entry.manager.name.clone(), 0));
        item.1 += 1;
    }
    let mut summary = counts.into_values().collect::<Vec<_>>();
    summary.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    summary
}

fn load_cache(config: &Config) -> Result<Cache, Error> {
    Cache::load(&config.cache_file())?.ok_or_else(|| Error::CacheMissing(config.cache_file()))
}

/// Application errors.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// Configuration failed.
    #[error(transparent)]
    Config(#[from] crate::config::Error),

    /// Indexing failed.
    #[error(transparent)]
    Index(#[from] crate::indexer::Error),

    /// Interactive search failed.
    #[error(transparent)]
    Cli(#[from] crate::cli::Error),

    /// Standard output failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// The requested binary is not indexed.
    #[error("no indexed binary named {0}; run `bindex update`")]
    NotFound(String),

    /// No index exists yet.
    #[error("no index at {0}; run `bindex update`")]
    CacheMissing(std::path::PathBuf),

    /// An update needs confirmation when stdin is not interactive.
    #[error("confirmation required; pass --yes to continue")]
    ConfirmationRequired,
}

#[cfg(test)]
mod tests {
    use super::{Error, confirmed, dispatch, prompt, read_answer};
    use crate::{
        cli::{
            Command,
            command::{Cli, InfoOptions, ListOptions},
        },
        config::Config,
        helpers::tests::entry,
        indexer::Cache,
    };

    fn cli(command: Command) -> Cli {
        Cli {
            cache_dir: None,
            quiet: true,
            command,
        }
    }

    fn config_with_cache() -> (tempfile::TempDir, Config) {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = Config::for_test(directory.path().to_path_buf());
        let cache = Cache::new(
            vec![entry("tool", "pkg", "A useful tool")],
            Default::default(),
        );
        cache.save(&config.cache_file()).expect("cache");
        (directory, config)
    }

    #[test]
    fn lists_entries() {
        let (_directory, config) = config_with_cache();
        dispatch(cli(Command::List(ListOptions { pretty: false })), config).expect("list");
    }

    #[test]
    fn finds_an_entry() {
        let (_directory, config) = config_with_cache();
        let command = Command::Info(InfoOptions {
            binary: String::from("tool"),
        });
        dispatch(cli(command), config).expect("info");
    }

    #[test]
    fn reports_an_unknown_entry() {
        let (_directory, config) = config_with_cache();
        let command = Command::Info(InfoOptions {
            binary: String::from("missing"),
        });
        assert!(matches!(
            dispatch(cli(command), config),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn prints_configuration() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = Config::for_test(directory.path().to_path_buf());
        dispatch(cli(Command::Config), config).expect("config");
    }

    #[test]
    fn accepts_yes_answers() {
        assert!(confirmed(""));
        assert!(confirmed("y"));
        assert!(confirmed(" YES "));
        assert!(!confirmed("n"));
    }

    #[test]
    fn prompts_for_indexing_and_probing() {
        let mut output = Vec::new();
        prompt(true, &mut output).expect("prompt");
        let text = String::from_utf8(output).expect("utf8");
        assert!(text.contains("many installed binaries"));
        assert!(text.contains("few minutes"));
        assert!(text.contains("runs many of them with --help"));
        assert!(text.contains("executes installed programs"));
        assert!(text.contains("Use --no-probe"));
    }

    #[test]
    fn prompts_without_probing() {
        let mut output = Vec::new();
        prompt(false, &mut output).expect("prompt");
        let text = String::from_utf8(output).expect("utf8");
        assert!(text.contains("many installed binaries"));
        assert!(text.contains("few minutes"));
        assert!(!text.contains("Probing"));
        assert!(!text.contains("Use --no-probe"));
    }

    #[test]
    fn reads_yes_and_no_answers() {
        let mut output = Vec::new();
        assert!(read_answer(&mut std::io::Cursor::new(b"y\n"), &mut output).expect("yes"));
        assert!(output.is_empty());

        let mut output = Vec::new();
        assert!(read_answer(&mut std::io::Cursor::new(b"\n"), &mut output).expect("default"));
        assert!(output.is_empty());

        let mut output = Vec::new();
        assert!(!read_answer(&mut std::io::Cursor::new(b"n\n"), &mut output).expect("no"));
        assert!(String::from_utf8(output).expect("utf8").contains("aborted"));
    }

    #[test]
    fn reports_a_missing_cache() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = Config::for_test(directory.path().join("missing"));
        let command = Command::List(ListOptions { pretty: false });
        assert!(matches!(
            dispatch(cli(command), config),
            Err(Error::CacheMissing(_))
        ));
    }
}
