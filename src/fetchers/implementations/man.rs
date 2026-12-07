//! Man page discovery and `NAME` section parsing.

use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::Read,
    iter::Peekable,
    path::{Path, PathBuf},
    str::Chars,
};

use flate2::read::GzDecoder;

use crate::{
    fetchers::{
        Context, Description, Environment, Fetcher, FetcherBase, MAX_DESCRIPTION_CHARS, Reporter,
        Result,
    },
    helpers::{canonicalize, clean, command_stdout, truncate},
};

const SECTIONS: [&str; 2] = ["man1", "man8"];
const MAX_INCLUDE_DEPTH: usize = 3;
const DEFAULT_ROOTS: [&str; 4] = [
    "/usr/local/share/man",
    "/opt/homebrew/share/man",
    "/usr/share/man",
    "/usr/local/man",
];

/// Man page fetcher.
#[derive(Debug, Default)]
pub(crate) struct ManFetcher {
    pages: ManPages,
}

impl FetcherBase for ManFetcher {
    fn id(&self) -> &'static str {
        "dev.bindex.man"
    }

    fn name(&self) -> &'static str {
        "man pages"
    }
}

impl Fetcher for ManFetcher {
    fn prepare(&mut self, _environment: &Environment, _reporter: &dyn Reporter) -> Result<()> {
        self.pages = ManPages::discover();
        Ok(())
    }

    fn describe(&self, context: &Context<'_>) -> Option<Description> {
        Some(Description {
            text: self.pages.description(&context.binary.name)?,
            source: self.source(),
            owner: None,
        })
    }
}

/// Man pages addressable by the binary name they document.
#[derive(Debug, Default)]
pub(crate) struct ManPages {
    pages: BTreeMap<String, PathBuf>,
}

impl ManPages {
    /// Discover pages from the current `manpath` and standard locations.
    pub(crate) fn discover() -> Self {
        Self::discover_in(&man_roots())
    }

    /// Description from the `NAME` section of a binary's man page.
    pub(crate) fn description(&self, binary: &str) -> Option<String> {
        let path = self.pages.get(binary)?;
        parse_name(&read_text(path, MAX_INCLUDE_DEPTH)?)
    }

    fn discover_in(roots: &[PathBuf]) -> Self {
        let mut pages = BTreeMap::new();
        for root in roots {
            for section in SECTIONS {
                scan_section(&root.join(section), &mut pages);
            }
        }
        Self { pages }
    }
}

fn scan_section(directory: &Path, pages: &mut BTreeMap<String, PathBuf>) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = page_name(&name.to_string_lossy()) else {
            continue;
        };
        if pages.contains_key(&name) {
            continue;
        }
        let path = entry.path();
        if fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
            pages.insert(name, path);
        }
    }
}

fn page_name(file: &str) -> Option<String> {
    let file = file.strip_suffix(".gz").unwrap_or(file);
    let (name, section) = file.rsplit_once('.')?;
    if name.is_empty() || !matches!(section, "1" | "8" | "1m") {
        return None;
    }
    Some(name.to_owned())
}

fn man_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();

    if let Some(output) = command_stdout("manpath", &[]) {
        for path in output.split(':') {
            push_root(&mut roots, &mut seen, Path::new(path));
        }
    }
    if let Some(value) = env::var_os("MANPATH") {
        for path in env::split_paths(&value) {
            push_root(&mut roots, &mut seen, &path);
        }
    }
    for path in DEFAULT_ROOTS {
        push_root(&mut roots, &mut seen, Path::new(path));
    }
    if let Some(home) = dirs::home_dir() {
        push_root(
            &mut roots,
            &mut seen,
            &home.join(".local").join("share").join("man"),
        );
    }

    roots
}

fn push_root(roots: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>, path: &Path) {
    if path.as_os_str().is_empty() {
        return;
    }
    let path = canonicalize(path);
    if path.is_dir() && seen.insert(path.clone()) {
        roots.push(path);
    }
}

fn read_text(path: &Path, depth: usize) -> Option<String> {
    let text = decode(fs::read(path).ok()?)?;
    let Some(target) = include_target(&text) else {
        return Some(text);
    };

    let root = path.parent()?.parent()?;
    let target = Path::new(target.trim_matches('"'));
    let target = if target.is_absolute() {
        target.to_path_buf()
    } else {
        root.join(target)
    };

    read_text(&target, depth.checked_sub(1)?).or_else(|| read_gzip(&target, depth))
}

fn read_gzip(path: &Path, depth: usize) -> Option<String> {
    if path.extension().is_some_and(|extension| extension == "gz") {
        return None;
    }
    let mut file = path.as_os_str().to_os_string();
    file.push(".gz");
    read_text(Path::new(&file), depth.checked_sub(1)?)
}

fn include_target(text: &str) -> Option<&str> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(".\\\"") || line.starts_with("'\\\"") {
            continue;
        }
        let target = line.strip_prefix(".so")?;
        if target.chars().next().is_some_and(char::is_whitespace) {
            return Some(target.trim());
        }
        return None;
    }
    None
}

fn decode(bytes: Vec<u8>) -> Option<String> {
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut decoder = GzDecoder::new(bytes.as_slice());
        let mut output = Vec::new();
        decoder.read_to_end(&mut output).ok()?;
        output
    } else {
        bytes
    };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_name(text: &str) -> Option<String> {
    let Some(body) = name_section(text) else {
        return preamble_description(text);
    };
    let mut nd = None;
    let mut content = Vec::new();

    for line in body {
        let line = line.trim();
        if line.is_empty() {
            if !content.is_empty() || nd.is_some() {
                break;
            }
            continue;
        }
        if let Some(value) = macro_argument(line, "Nd") {
            if !value.is_empty() {
                nd = Some(value.to_owned());
            }
            continue;
        }
        if line.starts_with('.') || line.starts_with('\'') {
            if !content.is_empty() || nd.is_some() {
                break;
            }
            continue;
        }
        content.push(line);
    }

    let description = match nd {
        Some(value) => unescape(&value),
        None => strip_names(&unescape(&content.join(" ")))?,
    };
    finish_description(&description)
}

/// Some pages, such as rst2man output, describe the command before any section.
fn preamble_description(text: &str) -> Option<String> {
    let mut after_title = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(".TH") {
            after_title = true;
            continue;
        }
        if !after_title {
            continue;
        }
        if is_section_header(line) {
            return None;
        }
        if line.is_empty() || line.starts_with('.') || line.starts_with('\'') {
            continue;
        }
        if line.contains('\\') || line.contains("$1") {
            continue;
        }

        let description = strip_names(&unescape(line))?;
        return finish_description(&description);
    }
    None
}

fn finish_description(description: &str) -> Option<String> {
    let cleaned = clean(description)?;
    if is_placeholder(&cleaned) {
        return None;
    }
    Some(truncate(&cleaned, MAX_DESCRIPTION_CHARS))
}

fn name_section(text: &str) -> Option<Vec<&str>> {
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if !is_name_header(line) {
            continue;
        }

        let body = lines
            .by_ref()
            .take_while(|line| !is_section_header(line))
            .collect();
        return Some(body);
    }
    None
}

fn is_name_header(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix('.') else {
        return false;
    };
    let Some((name, argument)) = split_macro(rest) else {
        return false;
    };
    matches!(name, "SH" | "Sh") && argument.trim_matches('"').eq_ignore_ascii_case("NAME")
}

fn is_section_header(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix('.') else {
        return false;
    };
    let name = rest.split_whitespace().next().unwrap_or_default();
    matches!(name, "SH" | "Sh" | "TH")
}

fn split_macro(rest: &str) -> Option<(&str, &str)> {
    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    match rest.split_once(char::is_whitespace) {
        Some((name, argument)) if !name.is_empty() => Some((name, argument.trim_start())),
        Some(_) => None,
        None => Some((rest, "")),
    }
}

fn macro_argument<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.trim_start().strip_prefix('.')?.trim_start();
    let rest = rest.strip_prefix(name)?;
    if rest.is_empty() {
        return Some(rest);
    }
    rest.chars()
        .next()
        .is_some_and(char::is_whitespace)
        .then(|| rest.trim_start())
}

fn strip_names(value: &str) -> Option<String> {
    for separator in [" - ", " -- ", " – ", " — "] {
        if let Some((_, description)) = value.split_once(separator) {
            let description = description.trim();
            if !description.is_empty() {
                return Some(description.to_owned());
            }
        }
    }

    let value = value.trim();
    let value = value.trim_start_matches(['-', '–', '—', ':']).trim_start();
    (value.split_whitespace().count() >= 2).then(|| value.to_owned())
}

fn is_placeholder(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "none" | "n/a" | "unknown" | "no description" | "see below"
    ) || lower.starts_with("see ")
        || value.contains(".Nm")
        || value.contains(".Nd")
        || !value.chars().any(char::is_alphanumeric)
}

fn unescape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();

    while let Some(character) = chars.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }

        match chars.next() {
            Some('f' | '*') => skip_escape_argument(&mut chars),
            Some('s') => skip_size(&mut chars),
            Some('(') => push_escape(&mut output, chars.next(), chars.next()),
            Some('-') => output.push('-'),
            Some('&') => {}
            Some('e') => output.push('\\'),
            Some(' ') => output.push(' '),
            Some('~') => output.push(' '),
            Some('0') => {}
            Some('"') => {}
            Some(other) => output.push(other),
            None => output.push('\\'),
        }
    }

    output
}

fn skip_escape_argument(chars: &mut Peekable<Chars<'_>>) {
    match chars.peek() {
        Some('(') => {
            chars.next();
            chars.next();
            chars.next();
        }
        Some('[') => {
            chars.next();
            for character in chars.by_ref() {
                if character == ']' {
                    break;
                }
            }
        }
        Some(_) => {
            chars.next();
        }
        None => {}
    }
}

fn skip_size(chars: &mut Peekable<Chars<'_>>) {
    while matches!(chars.peek(), Some('-' | '+' | '0'..='9')) {
        chars.next();
    }
}

fn push_escape(output: &mut String, first: Option<char>, second: Option<char>) {
    match (first, second) {
        (Some('e'), Some('m' | 'n')) => output.push('-'),
        (Some('a'), Some('q' | 'p')) => output.push('\''),
        (Some('d'), Some('q')) => output.push('"'),
        (Some('l'), Some('q')) => output.push('“'),
        (Some('r'), Some('q')) => output.push('”'),
        (Some('c'), Some('o')) => output.push('©'),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::Write,
        path::{Path, PathBuf},
    };

    use flate2::{Compression, write::GzEncoder};
    use proptest::prelude::*;

    use super::{MAX_DESCRIPTION_CHARS, ManPages, man_roots, parse_name, unescape};

    fn page(root: &Path, section: &str, name: &str, body: &str) -> PathBuf {
        let directory = root.join(section);
        fs::create_dir_all(&directory).expect("man directory");
        let path = directory.join(name);
        fs::write(&path, body).expect("man page");
        path
    }

    fn pages(root: &Path) -> ManPages {
        ManPages::discover_in(&[root.to_path_buf()])
    }

    #[test]
    fn parses_a_roff_name_section() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "tool.1",
            ".TH TOOL 1\n.SH NAME\ntool \\- do the useful thing\n.SH SYNOPSIS\n",
        );

        assert_eq!(
            pages(directory.path()).description("tool").as_deref(),
            Some("do the useful thing")
        );
    }

    #[test]
    fn stops_name_content_at_the_next_macro() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "tool.1",
            ".SH NAME\ntool \\- do the useful thing\n.nr indent 0\n\\\\$1 \\\\n[an-margin]\n.SH \
             SYNOPSIS\n",
        );

        assert_eq!(
            pages(directory.path()).description("tool").as_deref(),
            Some("do the useful thing")
        );
    }

    #[test]
    fn parses_quoted_names_and_aliases() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "cowsay.1",
            ".SH \"NAME\"\ncowsay, cowthink - configurable speaking cow\n",
        );

        let pages = pages(directory.path());
        assert_eq!(
            pages.description("cowsay").as_deref(),
            Some("configurable speaking cow")
        );
    }

    #[test]
    fn parses_mdoc_names() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "bom.1",
            ".Dd June 24, 2026\n.Dt BOM 1\n.Sh NAME\n.Nm bom\n.Nd generate a bill of materials\n",
        );

        assert_eq!(
            pages(directory.path()).description("bom").as_deref(),
            Some("generate a bill of materials")
        );
    }

    #[test]
    fn follows_so_includes() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "real-1.0.1",
            ".SH NAME\nreal - the real tool\n",
        );
        page(directory.path(), "man1", "alias.1", ".so man1/real-1.0.1\n");

        let pages = pages(directory.path());
        assert_eq!(pages.description("alias").as_deref(), Some("the real tool"));
    }

    #[test]
    fn reads_gzip_pages() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("man1").join("zipped.1.gz");
        fs::create_dir_all(path.parent().expect("parent")).expect("man directory");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(b".SH NAME\nzipped - compressed documentation\n")
            .expect("compress");
        fs::write(&path, encoder.finish().expect("gzip")).expect("man page");

        assert_eq!(
            pages(directory.path()).description("zipped").as_deref(),
            Some("compressed documentation")
        );
    }

    #[test]
    fn parses_mixed_case_name_headers() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "gtk.1",
            ".TH GTK 1\n.SH Name\ngtk \\- view render node files\n.SH SYNOPSIS\n",
        );

        assert_eq!(
            pages(directory.path()).description("gtk").as_deref(),
            Some("view render node files")
        );
    }

    #[test]
    fn parses_descriptions_before_the_first_section() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "ompi.1",
            ".TH OMPI 1\n.sp\nompi_info — display MPI information\n.SH SYNOPSIS\n",
        );

        assert_eq!(
            pages(directory.path()).description("ompi").as_deref(),
            Some("display MPI information")
        );
    }

    #[test]
    fn ignores_pages_outside_command_sections() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man3",
            "library.3",
            ".SH NAME\nlibrary - a library\n",
        );

        assert!(pages(directory.path()).description("library").is_none());
    }

    #[test]
    fn rejects_placeholder_names() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "tool.1",
            ".SH NAME\ntool - none\n",
        );

        assert!(pages(directory.path()).description("tool").is_none());
    }

    #[test]
    fn strips_leading_separators_left_by_macros() {
        let directory = tempfile::tempdir().expect("temp dir");
        page(
            directory.path(),
            "man1",
            "tool.1",
            ".SH NAME\n.B tool\n- Create a home directory\n",
        );

        assert_eq!(
            pages(directory.path()).description("tool").as_deref(),
            Some("Create a home directory")
        );
    }
    #[test]
    fn unescapes_roff_escapes() {
        assert_eq!(unescape(r"a\-b\&c\e"), "a-bc\\");
        assert_eq!(
            unescape(r"\fBbold\fP \*(Aqquoted\*(Aq \(co"),
            "bold quoted ©"
        );
        assert_eq!(unescape(r"\s-1small\s0"), "small");
        assert_eq!(unescape(r"\(em \(aq \(dq \(lq \(rq"), "- ' \" “ ”");
    }

    #[test]
    fn discovers_man_roots() {
        let roots = man_roots();
        assert!(roots.iter().all(|root| root.is_dir()));
    }

    proptest! {
        #[test]
        fn arbitrary_man_page_never_panics(text in any::<String>()) {
            if let Some(description) = parse_name(&text) {
                prop_assert!(!description.is_empty());
                prop_assert!(description.chars().count() <= MAX_DESCRIPTION_CHARS);
                prop_assert!(!description.contains(['\n', '\r', '\t']));
            }
        }

        #[test]
        fn arbitrary_roff_escape_never_panics(text in any::<String>()) {
            let _ = unescape(&text);
        }
    }
}
