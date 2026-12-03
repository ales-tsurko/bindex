//! TSV output.

use std::io::{self, Write};

use crate::{error::Result, index::Entry};

/// Write entries to stdout, stopping quietly when the pipe closes.
pub(crate) fn write_entries<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Result<()> {
    let stdout = io::stdout();
    let mut output = stdout.lock();

    for entry in entries {
        if let Err(error) = writeln!(output, "{}", entry.to_tsv()) {
            if error.kind() == io::ErrorKind::BrokenPipe {
                return Ok(());
            }
            return Err(error.into());
        }
    }

    Ok(())
}
