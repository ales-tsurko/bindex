//! CLI command definitions and rendering.

use std::{
    io::{self, Write},
    path::PathBuf,
};

use clap::{Args, Parser, Subcommand, ValueEnum};
use terminal_size::{Height, Width, terminal_size};

use crate::{
    config::{Config, default_path},
    indexer::Entry,
};

const ZSH: &str = r#"# eval "$(bindex shell-init zsh)"
bindex() {
  if [ "$#" -gt 0 ] && [ "$1" != search ]; then
    command bindex "$@"
    return
  fi
  if [ ! -t 1 ]; then
    command bindex "$@"
    return
  fi
  local selected
  if [ "$#" -le 1 ]; then
    selected=$(command bindex search) || return
  else
    selected=$(command bindex search "${@:2}") || return
  fi
  [ -n "$selected" ] && print -z -- "$selected"
}
"#;

const BASH: &str = r#"# eval "$(bindex shell-init bash)"
_bindex_insert() {
  local selected
  selected=$(command bindex search) || return
  READLINE_LINE="${READLINE_LINE:0:READLINE_POINT}${selected}${READLINE_LINE:READLINE_POINT}"
  READLINE_POINT=$((READLINE_POINT + ${#selected}))
}
bind -x '"\C-x\C-b":_bindex_insert'
"#;

const MIN_SCREEN_WIDTH: u16 = 80;
const MIN_SCREEN_HEIGHT: u16 = 10;

#[derive(Debug, Parser)]
#[command(
    name = "bindex",
    version,
    about = "Index installed binaries by package and purpose",
    long_about = None
)]
pub(crate) struct Cli {
    /// Override the cache directory.
    #[arg(long, global = true, value_name = "DIR")]
    pub(crate) cache_dir: Option<PathBuf>,

    /// Suppress indexing progress and logs.
    #[arg(short, long, global = true)]
    pub(crate) quiet: bool,

    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Rebuild the index.
    Update(Update),
    /// Print the whole index as TSV.
    List(ListOptions),
    /// Show every indexed field for a binary.
    Info(InfoOptions),
    /// Search interactively and print the selected binary.
    Search(SearchOptions),
    /// Print shell integration code.
    ShellInit(ShellInit),
    /// Print the effective configuration.
    Config,
}

#[derive(Debug, Args)]
pub(crate) struct Update {
    /// Skip `--help` probing.
    #[arg(long)]
    pub(crate) no_probe: bool,

    /// Skip the confirmation prompt.
    #[arg(short, long)]
    pub(crate) yes: bool,
}

#[derive(Debug, Args)]
pub(crate) struct ListOptions {
    /// Print an aligned table instead of TSV.
    #[arg(long)]
    pub(crate) pretty: bool,
}

#[derive(Debug, Args)]
pub(crate) struct InfoOptions {
    /// Binary name from the index.
    pub(crate) binary: String,
}

#[derive(Debug, Args)]
pub(crate) struct SearchOptions {
    /// Initial search text.
    pub(crate) query: Option<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum Shell {
    /// zsh, using `print -z` to push the command onto the prompt buffer.
    Zsh,
    /// bash, binding Ctrl-X Ctrl-B to an insertion widget.
    Bash,
}

#[derive(Debug, Args)]
pub(crate) struct ShellInit {
    /// Shell to generate integration for.
    #[arg(value_enum)]
    pub(crate) shell: Shell,
}

pub(crate) fn write_info(entry: &Entry) -> std::io::Result<()> {
    let path = entry.path.to_string_lossy();
    let rows = [
        ("binary", entry.binary.as_str()),
        ("path", path.as_ref()),
        ("package", entry.package.as_deref().unwrap_or("-")),
        ("manager", entry.manager.name.as_str()),
        ("version", entry.version.as_deref().unwrap_or("-")),
        ("description", entry.description.as_deref().unwrap_or("-")),
        (
            "description owner",
            entry.description_owner.as_deref().unwrap_or("-"),
        ),
        (
            "source",
            entry
                .description_source
                .as_ref()
                .map_or("-", |source| source.name.as_str()),
        ),
    ];
    let width = rows
        .iter()
        .map(|(key, _)| key.chars().count())
        .max()
        .unwrap_or(0);

    let mut output = io::stdout().lock();
    for (key, value) in rows {
        writeln!(output, "{key:<width$}  {value}")?;
    }
    Ok(())
}

pub(crate) fn write_shell(shell: Shell) -> std::io::Result<()> {
    let mut output = io::stdout().lock();
    output.write_all(shell.script().as_bytes())?;
    output.flush()?;
    Ok(())
}

impl Shell {
    fn script(self) -> &'static str {
        match self {
            Self::Zsh => ZSH,
            Self::Bash => BASH,
        }
    }
}

pub(crate) fn screen_size() -> (u16, u16) {
    terminal_size()
        .map(|(Width(width), Height(height))| {
            (width.max(MIN_SCREEN_WIDTH), height.max(MIN_SCREEN_HEIGHT))
        })
        .unwrap_or((MIN_SCREEN_WIDTH, MIN_SCREEN_HEIGHT))
}

pub(crate) fn terminal_width() -> u16 {
    screen_size().0
}

pub(crate) fn print_config(config: &Config) -> std::io::Result<()> {
    let source = config.source().map_or_else(
        || String::from("(defaults)"),
        |path| path.display().to_string(),
    );
    let overrides = default_path().map_or_else(
        || String::from("(unavailable)"),
        |path| path.display().to_string(),
    );

    println!("config: {source}");
    println!("overrides: {overrides}");
    println!("cache: {}", config.cache_dir().display());
    println!("probe_timeout_ms: {}", config.probe_timeout().as_millis());
    println!("jobs: {}", config.jobs());

    Ok(())
}
