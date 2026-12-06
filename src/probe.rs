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

use crate::report::Stage;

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

/// Probe paths in parallel and return one description per path.
pub(crate) fn probe_requests(
    requests: &[(PathBuf, Fingerprint)],
    timeout: Duration,
    jobs: usize,
    stage: Option<&dyn Stage>,
) -> BTreeMap<PathBuf, Option<String>> {
    if requests.is_empty() {
        return BTreeMap::new();
    }

    let workers = jobs.max(1);
    // One scoped thread per chunk keeps concurrency bounded by `jobs`.
    let chunk_size = requests.len().div_ceil(workers).max(1);
    thread::scope(|scope| {
        let handles = requests
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(path, _)| {
                            let result = (path.clone(), probe_one(path, timeout));
                            if let Some(stage) = stage {
                                stage.advance();
                            }
                            result
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();

        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect::<BTreeMap<_, _>>()
    })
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

const MAX_DESCRIPTION_CHARS: usize = 300;

fn first_usable_line(output: &str) -> Option<String> {
    let stripped = strip_ansi(output);
    // Keep the first usage line only as a fallback when no description exists.
    let mut usage = None;

    for raw in stripped.lines() {
        let line = collapse(raw);
        if line.is_empty() {
            continue;
        }

        let lower = line.to_ascii_lowercase();
        if lower.contains("traceback (most recent call last)") {
            return None;
        }
        if is_noise(&lower) {
            continue;
        }
        if lower.starts_with("usage:") {
            if usage.is_none() {
                usage = Some(line);
            }
            continue;
        }
        if lower.starts_with('-') || lower.starts_with('[') || lower.starts_with("fatal:") {
            continue;
        }

        return Some(truncate(line));
    }

    usage.map(truncate)
}

fn is_noise(lower: &str) -> bool {
    lower.starts_with("error:")
        || lower.starts_with("warning:")
        || lower.starts_with("options:")
        || lower.starts_with("commands:")
        || lower.starts_with("flags:")
        || lower.starts_with("arguments:")
        || lower.starts_with("examples:")
        || lower.starts_with("global options:")
        || lower.contains("unrecognized option")
        || lower.contains("illegal option")
        || lower.contains("unknown option")
        || lower.contains("invalid option")
        || lower.contains("command not found")
        || lower.contains("no such file")
        || lower.starts_with("file \"")
        || lower.starts_with("sys.")
        || lower.starts_with("warnings.")
        || lower.starts_with("os.")
        || lower.starts_with("subprocess.")
        || lower.starts_with("raise ")
        || lower.starts_with("import ")
        || lower.starts_with("from ")
        || lower.starts_with("def ")
        || lower.starts_with("class ")
        || lower.starts_with("return ")
        || matches!(lower, "passed" | "ok" | "failed" | "done")
}

fn truncate(line: String) -> String {
    line.chars().take(MAX_DESCRIPTION_CHARS).collect()
}

fn collapse(value: &str) -> String {
    let mut collapsed = String::with_capacity(value.len());
    for word in value.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    collapsed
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
    use proptest::prelude::*;

    use super::{fingerprint, first_usable_line, probe_requests};
    #[test]
    fn strips_ansi_and_keeps_usage_as_fallback() {
        assert_eq!(
            first_usable_line("\x1b[31mUsage:\x1b[0m tool <path>\n\n"),
            Some(String::from("Usage: tool <path>"))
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
            first_usable_line("warnings.warn(\"x\")\nUsage: tool\n"),
            Some(String::from("Usage: tool"))
        );
    }

    #[test]
    fn fingerprints_a_file() {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        let print = fingerprint(file.path()).expect("fingerprint");
        assert!(print.size < u64::MAX);
    }

    #[test]
    fn returns_no_results_for_no_requests() {
        let results = probe_requests(&[], std::time::Duration::from_secs(1), 2, None);
        assert!(results.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn probes_requests_in_parallel() {
        use std::{
            sync::atomic::{AtomicUsize, Ordering},
            time::Duration,
        };

        use crate::report::Stage;

        #[derive(Default)]
        struct Count(AtomicUsize);

        impl Stage for Count {
            fn advance(&self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let directory = tempfile::tempdir().expect("temp dir");
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        crate::test_support::write_script(&first, "#!/bin/sh\nprintf 'First tool\\n'\n");
        crate::test_support::write_script(&second, "#!/bin/sh\nprintf 'Second tool\\n'\n");

        let requests = vec![
            (first.clone(), fingerprint(&first).expect("fingerprint")),
            (second.clone(), fingerprint(&second).expect("fingerprint")),
        ];
        let stage = Count::default();
        let descriptions = probe_requests(&requests, Duration::from_secs(1), 2, Some(&stage));

        assert_eq!(
            descriptions.get(&first).cloned().flatten().as_deref(),
            Some("First tool")
        );
        assert_eq!(
            descriptions.get(&second).cloned().flatten().as_deref(),
            Some("Second tool")
        );
        assert_eq!(stage.0.load(Ordering::Relaxed), 2);
    }

    #[cfg(unix)]
    #[test]
    fn probes_a_helpful_script() {
        use std::time::Duration;

        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("tool");
        crate::test_support::write_script(&script, "#!/bin/sh\nprintf 'A useful tool\\n'\n");

        let description = super::probe_one(&script, Duration::from_secs(1));
        assert_eq!(description.as_deref(), Some("A useful tool"));
    }

    proptest! {
        #[test]
        fn first_usable_line_is_always_bounded(text in any::<String>()) {
            if let Some(line) = first_usable_line(&text) {
                prop_assert!(line.chars().count() <= super::MAX_DESCRIPTION_CHARS);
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
