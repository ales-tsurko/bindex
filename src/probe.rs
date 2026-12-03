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

use crate::text::first_usable_line;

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
) -> BTreeMap<PathBuf, Option<String>> {
    if requests.is_empty() {
        return BTreeMap::new();
    }

    let workers = jobs.max(1);
    let chunk_size = requests.len().div_ceil(workers).max(1);
    thread::scope(|scope| {
        let handles = requests
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(path, _)| (path.clone(), probe_one(path, timeout)))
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

#[cfg(test)]
mod tests {
    use super::fingerprint;

    #[test]
    fn fingerprints_a_file() {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        let print = fingerprint(file.path()).expect("fingerprint");
        assert!(print.size < u64::MAX);
    }

    #[cfg(unix)]
    #[test]
    fn probes_a_helpful_script() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temp dir");
        let script = directory.path().join("tool");
        std::fs::write(&script, "#!/bin/sh\nprintf 'A useful tool\\n'\n").expect("script");
        let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).expect("permissions");

        let description = super::probe_one(&script, std::time::Duration::from_secs(1));
        assert_eq!(description.as_deref(), Some("A useful tool"));
    }
}
