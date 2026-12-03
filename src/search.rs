//! Case-insensitive term matching.

use crate::index::Entry;

/// Return entries that contain every search term.
pub(crate) fn filter<'a>(entries: &'a [Entry], terms: &[String]) -> Vec<&'a Entry> {
    let needles = terms
        .iter()
        .flat_map(|term| term.split_whitespace())
        .map(str::to_lowercase)
        .collect::<Vec<_>>();

    if needles.is_empty() {
        return Vec::new();
    }

    entries
        .iter()
        .filter(|entry| matches(entry, &needles))
        .collect()
}

fn matches(entry: &Entry, needles: &[String]) -> bool {
    let haystack = format!(
        "{} {} {}",
        entry.binary,
        entry.package.as_deref().unwrap_or_default(),
        entry.description.as_deref().unwrap_or_default()
    )
    .to_lowercase();

    needles.iter().all(|needle| haystack.contains(needle))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::filter;
    use crate::{index::Entry, managers::Manager};

    fn entry(binary: &str, package: &str, description: &str) -> Entry {
        Entry {
            binary: String::from(binary),
            package: Some(String::from(package)),
            manager: Manager::Brew,
            version: None,
            description: Some(String::from(description)),
            path: PathBuf::from(format!("/bin/{binary}")),
        }
    }

    #[test]
    fn matches_name_package_and_description() {
        let entries = vec![
            entry("git", "git", "Distributed version control"),
            entry("gh", "gh", "GitHub command-line tool"),
            entry("rg", "ripgrep", "Recursive search"),
        ];
        let terms = vec![String::from("git")];
        let names = filter(&entries, &terms)
            .iter()
            .map(|entry| entry.binary.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["git", "gh"]);
    }

    #[test]
    fn requires_every_term() {
        let entries = vec![entry(
            "wt",
            "worktrunk",
            "Git worktree management for agents",
        )];
        let terms = vec![String::from("worktree"), String::from("agents")];
        assert_eq!(filter(&entries, &terms).len(), 1);
    }

    #[test]
    fn splits_terms_within_one_argument() {
        let entries = vec![entry("wt", "worktrunk", "Git worktree management")];
        let terms = vec![String::from("git worktree")];
        assert_eq!(filter(&entries, &terms).len(), 1);
    }

    #[test]
    fn no_terms_match_nothing() {
        let entries = vec![entry("git", "git", "version control")];
        assert!(filter(&entries, &[]).is_empty());
    }
}
