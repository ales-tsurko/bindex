//! Filesystem helpers shared by the index and managers.

use std::{
    fs,
    path::{Path, PathBuf},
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

/// Test whether a directory is a system directory that should not be indexed.
pub(crate) fn is_system_dir(path: &Path) -> bool {
    #[cfg(unix)]
    {
        ["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/Applications"]
            .iter()
            .any(|system| path == Path::new(system) || path.starts_with(system))
    }

    #[cfg(windows)]
    {
        std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .is_some_and(|root| path.starts_with(root))
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::is_app_path;

    #[test]
    fn detects_app_bundles() {
        assert!(is_app_path(std::path::Path::new(
            "/Applications/Tool.app/Contents/MacOS/tool"
        )));
        assert!(!is_app_path(std::path::Path::new("/usr/local/bin/tool")));
    }
}
