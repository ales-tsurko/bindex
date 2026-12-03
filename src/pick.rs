//! Interactive fzf picker.

use std::{
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
};

use crate::{
    error::{Error, Result},
    index::Entry,
};

const HEADER: &str = "binary\tpackage\tmanager\tdescription";

/// Run fzf over the index and print the selected binary.
pub(crate) fn pick(entries: &[Entry]) -> Result<()> {
    pick_with(entries, Path::new("fzf"))
}

fn pick_with(entries: &[Entry], program: &Path) -> Result<()> {
    let mut input = String::new();
    for entry in entries {
        input.push_str(&entry.to_tsv());
        input.push('\n');
    }

    let mut child = Command::new(program)
        .arg("--delimiter")
        .arg("\t")
        .arg("--with-nth=1,2,3,5")
        .arg("--header")
        .arg(HEADER)
        .arg("--accept-nth=1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|source| Error::Command {
            program: program.display().to_string(),
            source,
        })?;

    if let Some(mut stdin) = child.stdin.take()
        && let Err(error) = stdin.write_all(input.as_bytes())
        && error.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(error.into());
    }

    let output = child.wait_with_output()?;
    if output.status.success() {
        io::stdout().write_all(&output.stdout)?;
        return Ok(());
    }

    match output.status.code() {
        Some(1 | 130) => Ok(()),
        Some(code) => Err(Error::Fzf(code)),
        None => Err(Error::Fzf(-1)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    use super::pick_with;
    use crate::{index::Entry, managers::Manager};

    fn entry() -> Entry {
        Entry {
            binary: String::from("tool"),
            package: Some(String::from("pkg")),
            manager: Manager::Brew,
            version: None,
            description: None,
            path: PathBuf::from("/bin/tool"),
        }
    }

    fn script(body: &str) -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("fzf");
        std::fs::write(&path, body).expect("script");
        let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("permissions");
        (directory, path)
    }

    #[test]
    fn accepts_a_selection() {
        let (_directory, path) = script("#!/bin/sh\ncat >/dev/null\nprintf 'tool\\n'\n");
        pick_with(&[entry()], &path).expect("pick");
    }

    #[test]
    fn treats_cancel_as_success() {
        let (_directory, path) = script("#!/bin/sh\nexit 130\n");
        pick_with(&[entry()], &path).expect("pick");
    }

    #[test]
    fn reports_a_picker_failure() {
        let (_directory, path) = script("#!/bin/sh\nexit 2\n");
        pick_with(&[entry()], &path).unwrap_err();
    }
}
