//! Command-line interface.

use std::{path::PathBuf, time::Instant};

use clap::{Args, Parser, Subcommand};

use crate::{
    cache::Cache,
    config::Config,
    error::{Error, Result},
    index::IndexBuilder,
    output, pick, search,
};

#[derive(Debug, Parser)]
#[command(
    name = "bindex",
    version,
    about = "Index installed binaries by package and purpose",
    long_about = None
)]
struct Cli {
    /// Override the cache directory.
    #[arg(long, global = true, value_name = "DIR")]
    cache_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Rebuild the index.
    Update(Update),
    /// Search binaries by name, package, or description.
    Search(Search),
    /// Print the whole index as TSV.
    List,
    /// Choose a binary with fzf.
    Pick,
    /// Print the effective configuration.
    Config,
}

#[derive(Debug, Args)]
struct Update {
    /// Skip `--help` probing.
    #[arg(long)]
    no_probe: bool,
}

#[derive(Debug, Args)]
struct Search {
    /// Terms to match. Multiple terms are combined with AND.
    #[arg(required = true, num_args = 1..)]
    terms: Vec<String>,
}

/// Run the command-line interface.
pub fn run() -> Result<()> {
    let cli = Cli::parse();
    let config = Config::load()?;
    run_with(cli, config)
}

fn run_with(cli: Cli, mut config: Config) -> Result<()> {
    if let Some(directory) = cli.cache_dir {
        config.set_cache_dir(directory);
    }

    match cli.command {
        Command::Update(arguments) => update(&config, arguments.no_probe),
        Command::Search(arguments) => search_entries(&config, &arguments.terms),
        Command::List => list_entries(&config),
        Command::Pick => pick_entry(&config),
        Command::Config => print_config(&config),
    }
}

fn update(config: &Config, no_probe: bool) -> Result<()> {
    let started = Instant::now();
    let cache = IndexBuilder::build(config, no_probe)?;
    cache.save(&config.cache_file())?;

    let described = cache
        .entries
        .iter()
        .filter(|entry| entry.description.is_some())
        .count();
    eprintln!(
        "indexed {} binaries ({} with descriptions) in {:.1}s",
        cache.entries.len(),
        described,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

fn search_entries(config: &Config, terms: &[String]) -> Result<()> {
    let cache = load_cache(config)?;
    let entries = search::filter(&cache.entries, terms);
    output::write_entries(entries)
}

fn list_entries(config: &Config) -> Result<()> {
    let cache = load_cache(config)?;
    output::write_entries(&cache.entries)
}

fn pick_entry(config: &Config) -> Result<()> {
    let cache = load_cache(config)?;
    pick::pick(&cache.entries)
}

fn print_config(config: &Config) -> Result<()> {
    let source = config.source().map_or_else(
        || String::from("(defaults)"),
        |path| path.display().to_string(),
    );

    println!("config: {source}");
    println!("cache: {}", config.cache_dir().display());
    println!("probe_timeout_ms: {}", config.probe_timeout().as_millis());
    println!("jobs: {}", config.jobs());
    Ok(())
}

fn load_cache(config: &Config) -> Result<Cache> {
    Cache::load(&config.cache_file())?.ok_or_else(|| Error::CacheMissing(config.cache_file()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Cli, Command, run_with};
    use crate::{cache::Cache, config::Config, index::Entry, managers::Manager};

    fn cli(command: Command) -> Cli {
        Cli {
            cache_dir: None,
            command,
        }
    }

    fn config_with_cache(directory: &std::path::Path) -> Config {
        let config = Config::for_test(directory.join("cache"));
        let entry = Entry {
            binary: String::from("tool"),
            package: Some(String::from("pkg")),
            manager: Manager::Brew,
            version: Some(String::from("1.0")),
            description: Some(String::from("A useful tool")),
            path: PathBuf::from("/bin/tool"),
        };
        Cache::new(vec![entry], std::collections::BTreeMap::new())
            .save(&config.cache_file())
            .expect("cache");
        config
    }

    #[test]
    fn lists_entries() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = config_with_cache(directory.path());
        run_with(cli(Command::List), config).expect("list");
    }

    #[test]
    fn searches_entries() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = config_with_cache(directory.path());
        let command = Command::Search(super::Search {
            terms: vec![String::from("useful")],
        });
        run_with(cli(command), config).expect("search");
    }

    #[test]
    fn prints_configuration() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = Config::for_test(directory.path().to_path_buf());
        run_with(cli(Command::Config), config).expect("config");
    }

    #[test]
    fn reports_a_missing_cache() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = Config::for_test(directory.path().join("missing"));
        run_with(cli(Command::List), config).unwrap_err();
    }
}
