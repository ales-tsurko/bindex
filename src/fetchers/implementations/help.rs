//! `--help` probing and fingerprinting.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    fetchers::{
        Binary, Context, Description, Fetcher, FetcherBase, MAX_DESCRIPTION_CHARS, Reporter, Stage,
    },
    helpers::{clean, path_key, truncate},
};

/// `--help` fetcher with cached results.
#[derive(Debug)]
pub(crate) struct HelpFetcher {
    timeout: Duration,
    jobs: usize,
    probe: bool,
    old: BTreeMap<String, HelpRecord>,
    resolved: BTreeMap<String, HelpRecord>,
}

impl HelpFetcher {
    pub(crate) fn new(timeout: Duration, jobs: usize, probe: bool) -> Self {
        Self {
            timeout,
            jobs,
            probe,
            old: BTreeMap::new(),
            resolved: BTreeMap::new(),
        }
    }
}

impl FetcherBase for HelpFetcher {
    fn id(&self) -> &'static str {
        "dev.bindex.help"
    }

    fn name(&self) -> &'static str {
        "help output"
    }
}

impl Fetcher for HelpFetcher {
    fn prepare_descriptions(&mut self, binaries: &[Binary], reporter: &dyn Reporter) {
        let mut requests = Vec::new();
        for binary in binaries {
            let path = &binary.canonical;
            let key = path_key(path);
            if self.resolved.contains_key(&key) {
                continue;
            }
            let Ok(print) = fingerprint(path) else {
                continue;
            };
            match self.old.get(&key) {
                Some(record)
                    if record.size == print.size && record.modified_ms == print.modified_ms =>
                {
                    self.resolved.insert(key, record.clone());
                }
                _ if self.probe => requests.push((path.clone(), print)),
                _ => {}
            }
        }

        let stage = reporter.stage("probing help output", requests.len());
        let descriptions = probe_requests(&requests, self.timeout, self.jobs, stage.as_deref());
        for ((path, print), description) in requests.into_iter().zip(descriptions) {
            self.resolved.insert(
                path_key(&path),
                HelpRecord {
                    size: print.size,
                    modified_ms: print.modified_ms,
                    description,
                },
            );
        }
    }

    fn describe(&self, context: &Context<'_>) -> Option<Description> {
        let record = self.resolved.get(&path_key(&context.binary.canonical))?;
        Some(Description {
            text: record.description.clone()?,
            source: self.source(),
            owner: None,
        })
    }

    fn restore_cache(&mut self, cache: serde_json::Value) {
        if let Ok(old) = serde_json::from_value(cache) {
            self.old = old;
        }
    }

    fn cache(&self) -> Option<serde_json::Value> {
        serde_json::to_value(&self.resolved).ok()
    }
}

/// Cached result of a `--help` probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HelpRecord {
    size: u64,
    modified_ms: u64,
    description: Option<String>,
}

/// File identity used to reuse cached help output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub(crate) size: u64,
    pub(crate) modified_ms: u64,
}

/// Read the size and modification time of a file.
pub(crate) fn fingerprint(path: &Path) -> std::io::Result<Fingerprint> {
    let metadata = fs::metadata(path)?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);

    Ok(Fingerprint {
        size: metadata.len(),
        modified_ms,
    })
}

/// Probe paths in parallel, returning one description per request in order.
fn probe_requests(
    requests: &[(PathBuf, Fingerprint)],
    timeout: Duration,
    jobs: usize,
    stage: Option<&dyn Stage>,
) -> Vec<Option<String>> {
    let probe = |(path, _): &(PathBuf, Fingerprint)| {
        let description = probe_one(path, timeout);
        if let Some(stage) = stage {
            stage.advance();
        }
        description
    };

    match rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
    {
        Ok(pool) => pool.install(|| requests.par_iter().map(probe).collect()),
        Err(_) => requests.par_iter().map(probe).collect(),
    }
}

fn probe_one(path: &Path, timeout: Duration) -> Option<String> {
    // Help output can go to either stream, so capture both in one temp file.
    let mut output = tempfile::tempfile().ok()?;
    let stdout = output.try_clone().ok()?;
    let stderr = output.try_clone().ok()?;

    let mut command = Command::new(path);
    command
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .current_dir(env::temp_dir())
        .env_clear();

    if let Some(path) = env::var_os("PATH") {
        command.env("PATH", path);
    }
    if let Some(home) = dirs::home_dir() {
        command.env("HOME", home);
    }
    command
        .env("TERM", "dumb")
        .env("NO_COLOR", "1")
        .env("PAGER", "cat")
        .env("LC_ALL", "C");

    let mut child = command.spawn().ok()?;
    wait_with_timeout(&mut child, timeout);

    output.seek(SeekFrom::Start(0)).ok()?;
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);

    first_usable_line(&text)
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if start.elapsed() >= timeout => {
                terminate(child);
                return;
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => {
                terminate(child);
                return;
            }
        }
    }
}

fn terminate(child: &mut Child) {
    if let Err(error) = child.kill()
        && error.kind() != std::io::ErrorKind::InvalidInput
    {
        return;
    }
    match child.wait() {
        Ok(_) | Err(_) => {}
    }
}

fn first_usable_line(output: &str) -> Option<String> {
    let stripped = strip_ansi(output);
    let mut in_usage = false;

    for raw in stripped.lines() {
        if raw.trim().is_empty() {
            in_usage = false;
            continue;
        }
        let Some(line) = clean(raw) else {
            continue;
        };
        let line = strip_leading_command(&line);
        let lower = line.to_ascii_lowercase();
        if lower.contains("traceback (most recent call last)") {
            return None;
        }
        if lower.starts_with("usage:") || lower.starts_with("usage is:") {
            in_usage = true;
            continue;
        }
        if in_usage {
            if starts_option(&line) || line.contains(']') {
                continue;
            }
            in_usage = false;
        }
        if starts_option_section(&lower) || starts_option(&line) {
            return None;
        }
        if is_noise(&lower) || is_junk(&line, &lower) {
            continue;
        }

        return Some(truncate(&line, MAX_DESCRIPTION_CHARS));
    }

    None
}

fn starts_option_section(lower: &str) -> bool {
    lower.starts_with("options:")
        || lower.starts_with("optional arguments:")
        || lower.starts_with("positional arguments:")
        || lower.starts_with("required arguments:")
        || lower.starts_with("flags:")
        || lower.starts_with("arguments:")
        || lower.starts_with("global options:")
        || lower.starts_with("subcommands:")
        || lower.starts_with("commands:")
}

fn starts_option(line: &str) -> bool {
    line.starts_with(['-', '[', '<', '='])
}

/// Drop a bare command name that help output prints before the description.
fn strip_leading_command(line: &str) -> String {
    let mut words = line.splitn(3, ' ');
    let first = words.next().unwrap_or_default();
    let second = words.next().unwrap_or_default();
    let rest = words.next().unwrap_or_default();

    let command = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_:.".contains(c))
    };
    let title = |word: &str| word.chars().next().is_some_and(char::is_uppercase);

    if command(first) && title(second) && !rest.is_empty() && first.len() <= 24 {
        return format!("{second} {rest}");
    }
    if command(first) && first.contains('-') && command(second) && title(rest) && !rest.is_empty() {
        return rest.to_owned();
    }
    line.to_owned()
}

const NOISE_PREFIXES: &[&str] = &[
    "usage:",
    "usage is:",
    "syntax:",
    "error:",
    "warning:",
    "fatal:",
    "options:",
    "commands:",
    "subcommands:",
    "flags:",
    "arguments:",
    "optional arguments:",
    "positional arguments:",
    "required arguments:",
    "examples:",
    "global options:",
    "file \"",
    "sys.",
    "warnings.",
    "os.",
    "subprocess.",
    "raise ",
    "import ",
    "from ",
    "def ",
    "class ",
    "return ",
];

const NOISE_PHRASES: &[&str] = &[
    "unrecognized option",
    "unrecognized argument",
    "illegal option",
    "unknown option",
    "unknown argument",
    "invalid option",
    "invalid argument",
    "command not found",
    "no such file",
];

fn is_noise(lower: &str) -> bool {
    NOISE_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || NOISE_PHRASES.iter().any(|phrase| lower.contains(phrase))
        || matches!(lower, "passed" | "ok" | "failed" | "done")
}

const JUNK_PREFIXES: &[&str] = &[
    "failed to ",
    "cannot open ",
    "begin failed",
    "this tool",
    "32-bit",
    "64-bit",
    "installed as ",
    "referenced from",
    "note:",
    "for example",
    "will be ",
    "one of ",
    "or ",
    "and ",
    "version ",
    "see ",
    "help ",
    "could not ",
    "referring to ",
    "at ",
    "across ",
    "set to ",
    "if specified",
    "provided for",
    "disabled ",
    "standard output",
    "exit status",
    "font ",
    "trustargs ",
    "tools/",
    "all options",
    "standard input should",
    "type description",
    "it loads the remoting",
];

const JUNK_MARKERS: &[&str] = &[
    " at /",
    " aborted at ",
    " error:",
    "(see",
    "(default:",
    " --",
    " : ",
    "copyright",
    "public domain",
    "all rights reserved",
    "(c) ",
    "©",
    "version:",
    "locale=",
    "node:internal",
    "python versions to be found",
    "can be found at",
    "compile_commands",
    "pyenv help",
    "this option",
    "can't locate",
    "can't use",
    "new error(",
    ": function failed",
    "general commands manual",
    "cannot execute",
    "cannot be executed",
    "library not loaded",
    "dyld[",
    "deprecationwarning",
    "requestsdependencywarning",
    "use 'man ",
    "use \"man ",
    "see man ",
    "read the man",
    "--help",
    "command exists in these",
    ": error:",
    ": fatal:",
];

fn is_junk(line: &str, lower: &str) -> bool {
    has_junk_syntax(line, lower)
        || JUNK_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
        || JUNK_MARKERS.iter().any(|marker| lower.contains(marker))
        || is_short_argument_list(line)
        || looks_like_version(line, lower)
}

fn has_junk_syntax(line: &str, lower: &str) -> bool {
    line.starts_with(['[', '(', '{', '<', '=', '@', ':'])
        || line.contains('[')
        || line.contains(']')
        || line.contains('<')
        || line.contains('>')
        || line.chars().any(char::is_control)
        || line.contains("(/")
        || line.contains("'/")
        || line.contains(": /")
        || line.starts_with("...")
        || has_unbalanced(line)
        || ends_with_stopword(line)
        || lower.ends_with(':')
        || line.starts_with('-')
        || line.starts_with('/')
        || line.starts_with("~/")
        || line
            .split_once(": ")
            .is_some_and(|(prefix, _)| prefix.starts_with('/') || prefix.starts_with("~/"))
        || has_graphics(line)
        || !line.chars().any(char::is_alphabetic)
        || line.split_whitespace().count() < 3
}

fn is_short_argument_list(value: &str) -> bool {
    let mut words = value.split_whitespace();
    let Some(_first) = words.next() else {
        return false;
    };
    let rest = words.collect::<Vec<_>>();
    rest.len() >= 2 && rest.iter().all(|word| word.len() <= 2)
}

fn has_unbalanced(value: &str) -> bool {
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')] {
        let opened = value.chars().filter(|character| *character == open).count();
        let closed = value
            .chars()
            .filter(|character| *character == close)
            .count();
        if opened != closed {
            return true;
        }
    }
    false
}

fn ends_with_stopword(value: &str) -> bool {
    let Some(last) = value.split_whitespace().last() else {
        return false;
    };
    let last = last
        .trim_end_matches([',', ';', ':', '!', '?', '.'])
        .to_ascii_lowercase();
    matches!(
        last.as_str(),
        "the"
            | "a"
            | "an"
            | "and"
            | "or"
            | "of"
            | "to"
            | "in"
            | "on"
            | "for"
            | "with"
            | "by"
            | "from"
            | "as"
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "that"
            | "this"
            | "these"
            | "those"
    )
}

fn looks_like_version(line: &str, lower: &str) -> bool {
    if lower.contains("version ") || lower.contains("version:") {
        return line.chars().any(|character| character.is_ascii_digit());
    }

    let mut tokens = line.split_whitespace();
    let _program = tokens.next();
    tokens.take(3).any(|token| {
        let token = token.trim_start_matches('v');
        token.chars().next().is_some_and(|c| c.is_ascii_digit()) && token.chars().any(|c| c == '.')
    })
}

fn has_graphics(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(
            character,
            '\u{2500}'..='\u{259f}' | '\u{25a0}'..='\u{25ff}' | '\u{1f300}'..='\u{1faff}'
        )
    })
}

fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars();

    while let Some(character) = chars.next() {
        if character != '\x1b' {
            output.push(character);
            continue;
        }

        match chars.next() {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                for next in chars.by_ref() {
                    if next == '\x07' {
                        break;
                    }
                }
            }
            Some(_) | None => {}
        }
    }

    output
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use proptest::prelude::*;

    use super::{
        Fetcher, HelpFetcher, HelpRecord, fingerprint, first_usable_line, path_key, probe_requests,
    };
    use crate::helpers::tests::{binary, context, script_case};
    #[test]
    fn ignores_usage_only_output() {
        assert_eq!(
            first_usable_line("\x1b[31mUsage:\x1b[0m tool <path>\n\n"),
            None
        );
    }

    #[test]
    fn prefers_a_description_over_usage() {
        assert_eq!(
            first_usable_line("Usage: tool\n\nDo the useful thing.\n"),
            Some(String::from("Do the useful thing."))
        );
    }

    #[test]
    fn rejects_a_traceback() {
        assert_eq!(
            first_usable_line("Traceback (most recent call last):\n  File \"x\"\n"),
            None
        );
    }

    #[test]
    fn skips_script_noise() {
        assert_eq!(
            first_usable_line("warnings.warn(\"x\")\nA useful tool.\n"),
            Some(String::from("A useful tool."))
        );
    }

    #[test]
    fn finds_a_description_after_a_multiline_usage() {
        assert_eq!(
            first_usable_line(
                "usage: tool [-h] [--version]\n               [--flag VALUE]\n\nDo useful \
                 things.\n\noptions:\n"
            ),
            Some(String::from("Do useful things."))
        );
    }

    #[test]
    fn stops_at_argument_lists() {
        assert_eq!(first_usable_line("Options:\nA useful tool.\n"), None);
    }

    #[test]
    fn rejects_version_banners() {
        assert_eq!(
            first_usable_line("tool version 1.2.3\nA useful tool\n"),
            Some(String::from("A useful tool"))
        );
        assert_eq!(
            first_usable_line("7-Zip (a) 26.06 (arm64)\nUse the tool.\n"),
            Some(String::from("Use the tool."))
        );
    }

    #[test]
    fn rejects_man_pointers_and_error_paths() {
        assert_eq!(
            first_usable_line("tool: Use 'man tool' for help.\nA useful tool.\n"),
            Some(String::from("A useful tool."))
        );
        assert_eq!(
            first_usable_line("/opt/bin/tool: cannot execute binary file\n"),
            None
        );
    }

    #[test]
    fn rejects_tui_frames() {
        assert_eq!(
            first_usable_line("╭─── title ───╮\nA useful tool.\n"),
            Some(String::from("A useful tool."))
        );
    }

    #[test]
    fn accepts_sentence_descriptions() {
        assert_eq!(
            first_usable_line("A tool for generating things.\n"),
            Some(String::from("A tool for generating things."))
        );
    }

    #[test]
    fn strips_leading_command_names() {
        assert_eq!(
            first_usable_line("bindex Index installed binaries by package and purpose\n"),
            Some(String::from(
                "Index installed binaries by package and purpose"
            ))
        );
        assert_eq!(
            first_usable_line("cargo-add add Add dependencies to a manifest\n"),
            Some(String::from("Add dependencies to a manifest"))
        );
    }

    #[test]
    fn rejects_help_fragments() {
        assert_eq!(
            first_usable_line(
                "potential bugs or zero otherwise. (default: False)\nA useful tool.\n"
            ),
            Some(String::from("A useful tool."))
        );
        assert_eq!(
            first_usable_line("size pointsize\nA useful tool.\n"),
            Some(String::from("A useful tool."))
        );
    }

    #[test]
    fn fingerprints_a_file() {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        let print = fingerprint(file.path()).expect("fingerprint");
        assert!(print.size < u64::MAX);
    }

    #[cfg(unix)]
    #[test]
    fn probes_a_helpful_script() {
        use std::time::Duration;

        let (_directory, script) = script_case();

        let description = super::probe_one(&script, Duration::from_secs(1));
        assert_eq!(description.as_deref(), Some("A useful tool"));
    }

    #[cfg(unix)]
    #[test]
    fn returns_one_result_per_probe() {
        let (_directory, script) = script_case();
        let print = fingerprint(&script).expect("fingerprint");

        let descriptions = probe_requests(&[(script, print)], Duration::from_secs(1), 2, None);
        assert_eq!(descriptions, vec![Some(String::from("A useful tool"))]);
        assert!(probe_requests(&[], Duration::from_secs(1), 2, None).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn reuses_matching_cached_help() {
        let (_directory, script) = script_case();
        let print = fingerprint(&script).expect("fingerprint");
        let key = path_key(&script);
        let cached = HelpRecord {
            size: print.size,
            modified_ms: print.modified_ms,
            description: Some(String::from("cached")),
        };
        let mut fetcher = HelpFetcher::new(Duration::from_secs(1), 2, false);
        let cache = serde_json::to_value(BTreeMap::from([(key.clone(), cached)])).expect("cache");
        fetcher.restore_cache(cache);
        let binary = binary("tool", &script);
        fetcher.prepare_descriptions(std::slice::from_ref(&binary), &());
        let context = context(&binary);

        let description = fetcher.describe(&context).expect("description");
        assert_eq!(description.text, "cached");
        let cache = fetcher.cache().expect("cache");
        let records = cache.as_object().expect("records");
        assert_eq!(records.len(), 1);
        assert!(records.contains_key(&key));
    }

    #[cfg(unix)]
    #[test]
    fn no_probe_skips_uncached_binaries() {
        let (_directory, script) = script_case();
        let mut fetcher = HelpFetcher::new(Duration::from_secs(1), 2, false);
        let binary = binary("tool", &script);
        fetcher.prepare_descriptions(std::slice::from_ref(&binary), &());
        let context = context(&binary);

        assert!(fetcher.describe(&context).is_none());
        let cache = fetcher.cache().expect("cache");
        assert!(cache.as_object().expect("records").is_empty());
    }

    proptest! {
        #[test]
        fn first_usable_line_is_always_bounded(text in any::<String>()) {
            if let Some(line) = first_usable_line(&text) {
                prop_assert!(
                    line.chars().count() <= crate::fetchers::MAX_DESCRIPTION_CHARS
                );
            }
        }

        #[test]
        fn first_usable_line_never_keeps_ansi_escapes(text in any::<String>()) {
            if let Some(line) = first_usable_line(&text) {
                prop_assert!(!line.contains('\x1b'));
            }
        }
    }
}
