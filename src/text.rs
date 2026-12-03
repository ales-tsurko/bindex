//! Text cleanup and the `--help` line heuristic.

const MAX_DESCRIPTION_CHARS: usize = 300;

/// Clean a package-provided field for TSV output.
pub(crate) fn sanitize_field(value: &str) -> Option<String> {
    let cleaned = collapse(value);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Return the first useful line from `--help` output.
pub(crate) fn first_usable_line(output: &str) -> Option<String> {
    let stripped = strip_ansi(output);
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
    value.split_whitespace().collect::<Vec<_>>().join(" ")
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
    use super::{first_usable_line, sanitize_field};

    #[test]
    fn sanitizes_tabs_and_newlines() {
        assert_eq!(sanitize_field("  a\tb\nc  "), Some(String::from("a b c")));
        assert_eq!(sanitize_field(" \t "), None);
    }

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
}
