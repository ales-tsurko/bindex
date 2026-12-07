//! Small filesystem, process, and text helpers shared across modules.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Resolve a path, falling back to the original path when resolution fails.
pub(crate) fn canonicalize(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Test whether a path is an executable for the current platform.
pub(crate) fn is_executable(path: &Path, metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let _ = path;
        metadata.permissions().mode() & 0o111 != 0
    }

    #[cfg(windows)]
    {
        let _ = metadata;
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "exe" | "cmd" | "bat" | "com"
                )
            })
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, metadata);
        true
    }
}

/// Test whether a path is inside a macOS application bundle.
pub(crate) fn is_app_path(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str().to_string_lossy().ends_with(".app"))
}

/// Test whether a path names a shared or static library rather than a command.
pub(crate) fn is_library_path(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_ascii_lowercase();

    name.ends_with(".so")
        || name.contains(".so.")
        || name.ends_with(".dylib")
        || name.contains(".dylib.")
        || name.ends_with(".dll")
        || name.ends_with(".a")
        || name.ends_with(".la")
        || name.ends_with(".o")
}

/// Stable cache key for a canonical path.
pub(crate) fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// First component of a relative path.
pub(crate) fn first_component(path: &Path) -> Option<String> {
    path.components()
        .next()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
}

/// Derive an npm-style package name from a relative path.
pub(crate) fn package_from_relative(relative: &Path) -> Option<String> {
    let mut components = relative.components();
    let first = components
        .next()?
        .as_os_str()
        .to_string_lossy()
        .into_owned();

    if first.starts_with('@') {
        let second = components.next()?;
        Some(format!("{first}/{}", second.as_os_str().to_string_lossy()))
    } else {
        Some(first)
    }
}

/// Collapse whitespace and return `None` for empty text.
pub(crate) fn clean(value: &str) -> Option<String> {
    let cleaned = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Capture trimmed standard output from a command that exits successfully.
pub(crate) fn command_stdout(program: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new(program).args(arguments).output().ok()?;
    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Write an executable shell script for tests.
#[cfg(all(test, unix))]
pub(crate) fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    fs::write(path, body).expect("script");
    let mut permissions = fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("permissions");
}

/// Keep the first `max` characters of a value.
pub(crate) fn truncate(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};

    use crate::{
        fetchers::{Binary, Context, Source},
        indexer::Entry,
    };
    use super::{clean, is_app_path, is_library_path, truncate};

    /// Build one representative entry for tests.
    pub(crate) fn entry(binary: &str, package: &str, description: &str) -> Entry {
        Entry {
            binary: String::from(binary),
            package: Some(String::from(package)),
            manager: Source::new("sh.brew", "Homebrew"),
            version: Some(String::from("1.0")),
            description: Some(String::from(description)),
            description_source: Some(Source::new("sh.brew", "Homebrew")),
            description_owner: Some(String::from(package)),
            path: PathBuf::from("/bin/tool"),
        }
    }

    /// Build a binary whose path is also its canonical path.
    pub(crate) fn binary(name: &str, path: &Path) -> Binary {
        Binary::new(name.to_owned(), path.to_path_buf(), path.to_path_buf())
    }

    /// Build a description context with no ownership.
    pub(crate) fn context(binary: &Binary) -> Context<'_> {
        Context {
            binary,
            owner: None,
            package_binary_count: 0,
        }
    }

    /// Create a temporary executable script named `tool`.
    #[cfg(unix)]
    pub(crate) fn script_case() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("tool");
        super::write_script(&script, "#!/bin/sh\nprintf 'A useful tool\\n'\n");
        (directory, script)
    }

    #[test]
    fn detects_app_bundles() {
        assert!(is_app_path(Path::new(
            "/Applications/Tool.app/Contents/MacOS/tool"
        )));
        assert!(!is_app_path(Path::new("/usr/local/bin/tool")));
    }

    #[test]
    fn detects_libraries() {
        assert!(is_library_path(Path::new("/opt/lib/libz.so")));
        assert!(is_library_path(Path::new("/opt/lib/libz.so.1")));
        assert!(is_library_path(Path::new("/opt/lib/libz.dylib")));
        assert!(is_library_path(Path::new("/opt/lib/libz.a")));
        assert!(!is_library_path(Path::new("/opt/bin/z")));
    }

    #[test]
    fn sanitizes_text() {
        assert_eq!(clean("  a\tb\nc  "), Some(String::from("a b c")));
        assert_eq!(clean(" \t "), None);
        assert_eq!(truncate("abcdef", 4), "abcd");
    }

    #[cfg(unix)]
    #[test]
    fn captures_stdout() {
        assert_eq!(
            super::command_stdout("sh", &["-c", "printf useful"]),
            Some(String::from("useful"))
        );
        assert_eq!(super::command_stdout("sh", &["-c", "exit 1"]), None);
    }
}
