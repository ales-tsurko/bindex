//! Interactive command search.

use std::io::{self, IsTerminal, Write};

use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor},
    terminal::{self as ct, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};

use crate::{
    cli::{Error, Result},
    indexer::{Cache, Entry},
};

const PROMPT: &str = "bindex > ";
const MAX_NAME_WIDTH: usize = 24;

/// Pick a command from the index and print its binary name.
pub(crate) fn run(cache: &Cache, query: Option<String>) -> Result<()> {
    ensure_terminal()?;
    let (items, name_width) = items(&cache.entries);
    let selection = pick(&items, name_width, query)?;

    if let Some(index) = selection
        && let Some(item) = items.get(index)
    {
        println!("{}", item.entry.binary);
    }
    Ok(())
}

struct Screen {
    output: io::Stderr,
}

impl Screen {
    fn enter() -> Result<Self> {
        ct::enable_raw_mode()?;
        let mut output = io::stderr();
        if let Err(error) = execute!(output, EnterAlternateScreen, Hide) {
            drop(ct::disable_raw_mode());
            return Err(error.into());
        }
        Ok(Self { output })
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let mut output = io::stderr();
        drop(execute!(output, LeaveAlternateScreen, Show));
        drop(ct::disable_raw_mode());
    }
}

struct State {
    query: String,
    selected: usize,
    offset: usize,
    name_width: usize,
    colors: bool,
}

struct Item<'a> {
    entry: &'a Entry,
    details: String,
    name: String,
    description: String,
}

enum Step {
    Continue,
    Done(Option<usize>),
}

enum Action {
    Continue,
    Select(usize),
    Cancel,
}

fn ensure_terminal() -> Result<()> {
    if io::stdin().is_terminal() && io::stderr().is_terminal() {
        Ok(())
    } else {
        Err(Error::Interactive)
    }
}

fn pick(items: &[Item<'_>], name_width: usize, query: Option<String>) -> Result<Option<usize>> {
    let mut state = State {
        query: query.unwrap_or_default(),
        selected: 0,
        offset: 0,
        name_width,
        colors: std::env::var_os("NO_COLOR").is_none(),
    };
    let mut screen = Screen::enter()?;
    interact(&mut screen.output, items, &mut state)
}

fn items(entries: &[Entry]) -> (Vec<Item<'_>>, usize) {
    let name_width = entries
        .iter()
        .map(|entry| entry.binary.chars().count())
        .max()
        .unwrap_or(0)
        .min(MAX_NAME_WIDTH);

    let items = entries
        .iter()
        .map(|entry| {
            let description = entry.description.as_deref().unwrap_or("-").to_owned();
            let details = format!(
                "{} {} {} {}",
                entry.package.as_deref().unwrap_or("-"),
                description,
                entry.manager.name,
                entry.version.as_deref().unwrap_or("-")
            );
            Item {
                entry,
                details,
                name: fit(&entry.binary, name_width),
                description,
            }
        })
        .collect();
    (items, name_width)
}

fn interact(
    output: &mut io::Stderr,
    items: &[Item<'_>],
    state: &mut State,
) -> Result<Option<usize>> {
    loop {
        if let Step::Done(selection) = step(output, items, state)? {
            return Ok(selection);
        }
    }
}

fn step(output: &mut io::Stderr, items: &[Item<'_>], state: &mut State) -> Result<Step> {
    let matches = matches(items, &state.query);
    clamp(state, matches.len());
    draw(output, items, &matches, state, crate::cli::screen_size())?;
    let Some(key) = read_key()? else {
        return Ok(Step::Continue);
    };

    Ok(apply_action(
        handle_key(key, matches.len(), state),
        &matches,
    ))
}

fn apply_action(action: Action, matches: &[usize]) -> Step {
    match action {
        Action::Continue => Step::Continue,
        Action::Select(position) => Step::Done(matches.get(position).copied()),
        Action::Cancel => Step::Done(None),
    }
}

fn read_key() -> Result<Option<KeyEvent>> {
    loop {
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            return Ok(Some(key));
        }
    }
}

fn handle_key(key: KeyEvent, matches: usize, state: &mut State) -> Action {
    match key.code {
        KeyCode::Enter if matches > 0 => Action::Select(state.selected),
        KeyCode::Esc => Action::Cancel,
        KeyCode::Char('c' | 'C') if key.modifiers.contains(KeyModifiers::CONTROL) => Action::Cancel,
        KeyCode::Char('u' | 'U') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.query.clear();
            state.selected = 0;
            Action::Continue
        }
        KeyCode::Char(character) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.query.push(character);
            state.selected = 0;
            Action::Continue
        }
        KeyCode::Backspace => {
            state.query.pop();
            state.selected = 0;
            Action::Continue
        }
        KeyCode::Up => {
            state.selected = state.selected.saturating_sub(1);
            Action::Continue
        }
        KeyCode::Down => {
            state.selected = (state.selected + 1).min(matches.saturating_sub(1));
            Action::Continue
        }
        KeyCode::PageUp => {
            state.selected = state.selected.saturating_sub(10);
            Action::Continue
        }
        KeyCode::PageDown => {
            state.selected = (state.selected + 10).min(matches.saturating_sub(1));
            Action::Continue
        }
        KeyCode::Home => {
            state.selected = 0;
            Action::Continue
        }
        KeyCode::End => {
            state.selected = matches.saturating_sub(1);
            Action::Continue
        }
        _ => Action::Continue,
    }
}

fn clamp(state: &mut State, matches: usize) {
    if matches == 0 {
        state.selected = 0;
        state.offset = 0;
    } else {
        state.selected = state.selected.min(matches - 1);
    }
}

fn matches(items: &[Item<'_>], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return (0..items.len()).collect();
    }

    let matcher = SkimMatcherV2::default().ignore_case();
    let query_lower = query.to_lowercase();
    let tokens = query_lower
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    let mut ranked = Vec::new();

    // Prefer contiguous matches; fall back to fuzzy matching for typos.
    for (index, item) in items.iter().enumerate() {
        let name = item.entry.binary.to_lowercase();
        let details = item.details.to_lowercase();
        let haystack = format!("{name} {details}");
        if !tokens.iter().all(|token| haystack.contains(token)) {
            continue;
        }
        ranked.push(rank(&matcher, item, &query_lower, index));
    }

    if ranked.is_empty() {
        for (index, item) in items.iter().enumerate() {
            let name = matcher.fuzzy_match(item.entry.binary.as_str(), query);
            let details = matcher.fuzzy_match(&item.details, query);
            if name.is_some() || details.is_some() {
                ranked.push(rank(&matcher, item, &query_lower, index));
            }
        }
    }

    ranked.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| left.2.cmp(right.2))
    });
    ranked.into_iter().map(|(_, _, _, index)| index).collect()
}

fn rank<'a>(
    matcher: &SkimMatcherV2,
    item: &'a Item<'a>,
    query_lower: &str,
    index: usize,
) -> (u8, i64, &'a str, usize) {
    let name = item.entry.binary.to_lowercase();
    let boost = if name == query_lower {
        3
    } else if name.starts_with(query_lower) {
        2
    } else if name.contains(query_lower) {
        1
    } else {
        0
    };
    let score = matcher
        .fuzzy_match(item.entry.binary.as_str(), query_lower)
        .unwrap_or(0)
        + matcher.fuzzy_match(&item.details, query_lower).unwrap_or(0);
    (boost, score, item.entry.binary.as_str(), index)
}

fn draw<W: Write>(
    output: &mut W,
    items: &[Item<'_>],
    matches: &[usize],
    state: &mut State,
    (width, height): (u16, u16),
) -> io::Result<()> {
    let visible = usize::from(height.saturating_sub(3)).max(1);
    scroll(state, matches.len(), visible);

    draw_prompt(output, state)?;
    if matches.is_empty() {
        draw_empty(output, state)?;
    } else {
        draw_rows(output, items, matches, state, width, visible)?;
    }
    draw_footer(output, matches.len(), items.len(), width, height)?;
    draw_cursor(output, state, width)?;
    output.flush()
}

fn scroll(state: &mut State, matches: usize, visible: usize) {
    if matches == 0 {
        state.offset = 0;
    } else if state.selected < state.offset {
        state.offset = state.selected;
    } else if state.selected >= state.offset + visible {
        state.offset = state.selected + 1 - visible;
    }
}

fn draw_prompt<W: Write>(output: &mut W, state: &State) -> io::Result<()> {
    queue!(output, MoveTo(0, 0), Clear(ClearType::FromCursorDown))?;
    if state.colors {
        queue!(output, SetForegroundColor(Color::Cyan))?;
    }
    queue!(output, SetAttribute(Attribute::Bold), Print("bindex"))?;
    queue!(output, SetAttribute(Attribute::Reset))?;
    if state.colors {
        queue!(output, SetForegroundColor(Color::DarkGrey))?;
    }
    queue!(output, Print(" > "))?;
    if state.colors {
        queue!(output, ResetColor)?;
    }
    queue!(output, Print(&state.query))
}

fn draw_empty<W: Write>(output: &mut W, state: &State) -> io::Result<()> {
    queue!(output, MoveTo(2, 2))?;
    if state.colors {
        queue!(output, SetForegroundColor(Color::DarkGrey))?;
    }
    queue!(output, Print("no matches"))?;
    if state.colors {
        queue!(output, ResetColor)?;
    }
    Ok(())
}

fn draw_rows<W: Write>(
    output: &mut W,
    items: &[Item<'_>],
    matches: &[usize],
    state: &State,
    width: u16,
    visible: usize,
) -> io::Result<()> {
    for (row, index) in matches.iter().skip(state.offset).take(visible).enumerate() {
        let Some(item) = items.get(*index) else {
            continue;
        };
        draw_row(
            output,
            item,
            state,
            width,
            row,
            state.offset + row == state.selected,
        )?;
    }
    Ok(())
}

fn draw_row<W: Write>(
    output: &mut W,
    item: &Item<'_>,
    state: &State,
    width: u16,
    row: usize,
    selected: bool,
) -> io::Result<()> {
    let name = format!("{:<width$}", item.name, width = state.name_width);
    let package = package_label(item.entry);
    let prefix = package
        .map(|package| format!("{}: ", fit(package, 20)))
        .unwrap_or_default();
    let description_width = usize::from(width)
        .saturating_sub(2 + state.name_width + 2 + prefix.chars().count())
        .max(1);
    let description = format!("{prefix}{}", fit(&item.description, description_width));
    let y = u16::try_from(row + 2).unwrap_or(u16::MAX);
    queue!(output, MoveTo(0, y))?;

    if selected {
        let line = pad(&format!("> {name}  {description}"), usize::from(width));
        queue!(
            output,
            SetAttribute(Attribute::Bold),
            SetAttribute(Attribute::Reverse),
            Print(line),
            SetAttribute(Attribute::Reset)
        )
    } else {
        queue!(
            output,
            Print("  "),
            SetAttribute(Attribute::Bold),
            Print(name),
            SetAttribute(Attribute::Reset),
            Print("  ")
        )?;
        if !prefix.is_empty() {
            if state.colors {
                queue!(output, SetForegroundColor(Color::DarkGrey))?;
            }
            queue!(
                output,
                Print(fit(package.unwrap_or_default(), 20)),
                Print(": ")
            )?;
            if state.colors {
                queue!(output, ResetColor)?;
            }
        }
        queue!(output, Print(fit(&item.description, description_width)))
    }
}

fn draw_footer<W: Write>(
    output: &mut W,
    matches: usize,
    total: usize,
    width: u16,
    height: u16,
) -> io::Result<()> {
    let footer = format!("{matches}/{total}");
    let footer_x = usize::from(width).saturating_sub(footer.chars().count());
    queue!(
        output,
        MoveTo(u16::try_from(footer_x).unwrap_or(0), height - 1)
    )?;
    queue!(output, Print(footer))
}

fn draw_cursor<W: Write>(output: &mut W, state: &State, width: u16) -> io::Result<()> {
    let cursor = PROMPT.len() + state.query.chars().count();
    queue!(
        output,
        MoveTo(
            u16::try_from(cursor.min(usize::from(width) - 1)).unwrap_or(0),
            0
        ),
        Show
    )
}

fn pad(value: &str, width: usize) -> String {
    let mut padded = value.to_owned();
    for _ in value.chars().count()..width {
        padded.push(' ');
    }
    padded
}

fn package_label(entry: &Entry) -> Option<&str> {
    let owner = entry.description_owner.as_deref()?;
    (owner != entry.binary).then_some(owner)
}

fn fit(value: &str, width: usize) -> String {
    if value.chars().count() <= width {
        return value.to_owned();
    }

    let mut fitted = value
        .chars()
        .take(width.saturating_sub(1))
        .collect::<String>();
    fitted.push('…');
    fitted
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::{Action, State, draw, fit, handle_key, items, matches, package_label};
    use crate::helpers::tests::entry;

    #[test]
    fn display_shows_only_name_and_description() {
        let entries = [entry("tool", "package", "A useful tool")];
        let (items, _) = items(&entries);
        assert_eq!(items[0].name, "tool");
        assert_eq!(items[0].description, "A useful tool");
        assert!(!items[0].details.is_empty());
    }

    #[test]
    fn metadata_still_matches() {
        let entries = [entry("tool", "package", "A useful tool")];
        let (items, _) = items(&entries);
        assert_eq!(matches(&items, "Homebrew").len(), 1);
        assert_eq!(matches(&items, "1.0").len(), 1);
    }

    #[test]
    fn names_rank_above_description_matches() {
        let entries = [
            entry("digit", "package", "A git-adjacent tool"),
            entry("git-lfs", "package", "Work with large files"),
            entry("git", "package", "The content tracker"),
        ];
        let (items, _) = items(&entries);
        let ranked = matches(&items, "git");
        assert_eq!(ranked.first(), Some(&2));
    }

    #[test]
    fn contiguous_matches_hide_fuzzy_noise() {
        let entries = [
            entry("git", "package", "The content tracker"),
            entry(
                "gi-decompile-typelib",
                "package",
                "Core application library",
            ),
        ];
        let (items, _) = items(&entries);
        let ranked = matches(&items, "git");
        assert_eq!(ranked, vec![0]);
    }

    #[test]
    fn falls_back_to_fuzzy_matching_for_non_contiguous_queries() {
        let entries = [entry("git", "package", "The content tracker")];
        let (items, _) = items(&entries);
        assert_eq!(matches(&items, "gt"), vec![0]);
    }

    #[test]
    fn labels_descriptions_with_owners() {
        let mut entry = entry("pip3.10", "package", "Interpreted language");
        assert_eq!(package_label(&entry), Some("package"));
        entry.description_owner = None;
        assert_eq!(package_label(&entry), None);
        entry.description_owner = Some(String::from("pip"));
        assert_eq!(package_label(&entry), Some("pip"));
    }

    #[test]
    fn truncates_to_the_terminal_width() {
        assert_eq!(fit("abcdef", 4), "abc…");
    }
    fn state(query: &str) -> State {
        State {
            query: String::from(query),
            selected: 0,
            offset: 0,
            name_width: 8,
            colors: false,
        }
    }

    #[test]
    fn handle_key_covers_navigation_and_editing() {
        let mut state = state("git");
        assert!(matches!(
            handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                2,
                &mut state
            ),
            Action::Select(0)
        ));
        assert!(matches!(
            handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                0,
                &mut state
            ),
            Action::Continue
        ));
        assert!(matches!(
            handle_key(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                2,
                &mut state
            ),
            Action::Cancel
        ));
        assert!(matches!(
            handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                2,
                &mut state
            ),
            Action::Cancel
        ));
        handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            2,
            &mut state,
        );
        assert!(state.query.is_empty());
        handle_key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert_eq!(state.query, "j");
        handle_key(
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert!(state.query.is_empty());
        handle_key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert_eq!(state.selected, 1);
        handle_key(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert_eq!(state.selected, 0);
        handle_key(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert_eq!(state.selected, 1);
        handle_key(
            KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert_eq!(state.selected, 0);
        handle_key(
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert_eq!(state.selected, 1);
        handle_key(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            2,
            &mut state,
        );
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn draws_matches_and_empty_state() {
        let entries = [entry("tool", "package", "A useful tool")];
        let (items, name_width) = items(&entries);
        let mut state = state("");
        state.name_width = name_width;
        let mut output = Vec::new();
        draw(&mut output, &items, &[0], &mut state, (80, 10)).expect("draw");
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("bindex"));
        assert!(text.contains("tool"));
        assert!(text.contains("package:"));

        let mut output = Vec::new();
        draw(&mut output, &items, &[], &mut state, (80, 10)).expect("draw");
        assert!(String::from_utf8_lossy(&output).contains("no matches"));
    }
}
