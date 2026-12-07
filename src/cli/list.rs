//! Rendering for `bindex list`.

use std::io::{self, Write};

use comfy_table::{
    ColumnConstraint, ContentArrangement, Table, Width, presets::UTF8_FULL_CONDENSED,
};

use crate::indexer::Entry;

/// Write entries as TSV or as an aligned table.
pub(crate) fn write(entries: &[Entry], pretty: bool) -> std::io::Result<()> {
    let text = if pretty {
        render(entries, crate::cli::terminal_width())
    } else {
        entries
            .iter()
            .map(Entry::to_tsv)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let stdout = io::stdout();
    let mut output = stdout.lock();

    if let Err(error) = output.write_all(text.as_bytes()) {
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(error);
    }
    if let Err(error) = writeln!(output) {
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(error);
    }

    Ok(())
}

fn render(entries: &[Entry], width: u16) -> String {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::DynamicFullWidth)
        .set_width(width)
        .set_header(["BINARY", "PACKAGE", "MANAGER", "VERSION", "DESCRIPTION"])
        .set_constraints([
            ColumnConstraint::Boundaries {
                lower: Width::Fixed(10),
                upper: Width::Fixed(24),
            },
            ColumnConstraint::Boundaries {
                lower: Width::Fixed(10),
                upper: Width::Fixed(32),
            },
            ColumnConstraint::Boundaries {
                lower: Width::Fixed(9),
                upper: Width::Fixed(12),
            },
            ColumnConstraint::Boundaries {
                lower: Width::Fixed(9),
                upper: Width::Fixed(14),
            },
            ColumnConstraint::LowerBoundary(Width::Fixed(20)),
        ]);

    for entry in entries {
        table.add_row([
            entry.binary.as_str(),
            entry.package.as_deref().unwrap_or("-"),
            entry.manager.name.as_str(),
            entry.version.as_deref().unwrap_or("-"),
            entry.description.as_deref().unwrap_or("-"),
        ]);
    }

    table.to_string()
}

#[cfg(test)]
mod tests {
    use super::render;
    use crate::helpers::tests::entry;

    const MINIMUM_WIDTH: u16 = 80;

    #[test]
    fn renders_a_table_without_paths() {
        let output = render(
            &[
                entry("tool", "package", "A useful tool"),
                entry("longer-tool", "other", "Another tool"),
            ],
            MINIMUM_WIDTH,
        );

        assert!(output.contains("BINARY"));
        assert!(output.contains("A useful tool"));
        assert!(!output.contains("/bin/tool"));
    }

    #[test]
    fn fits_a_minimum_eighty_column_terminal() {
        let description = "a very long description with enough words to wrap ".repeat(8);
        let output = render(&[entry("tool", "package", &description)], MINIMUM_WIDTH);

        for line in output.lines() {
            assert!(
                line.chars().count() <= usize::from(MINIMUM_WIDTH),
                "line is too wide: {line}"
            );
        }
    }

    #[test]
    fn uses_extra_terminal_width() {
        let description = "a very long description with enough words to wrap ".repeat(8);
        let output = render(&[entry("tool", "package", &description)], 160);

        for line in output.lines() {
            assert!(line.chars().count() <= 160, "line is too wide: {line}");
        }
        assert!(
            output
                .lines()
                .next()
                .is_some_and(|line| line.chars().count() > 80)
        );
    }
}
