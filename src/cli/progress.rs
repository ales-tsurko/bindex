//! Terminal progress and log output for indexing.

use std::{
    collections::BTreeMap,
    io::{self, IsTerminal},
    time::Duration,
};
#[cfg(not(all(test, loom)))]
use std::sync::{Mutex, MutexGuard};

#[cfg(all(test, loom))]
use loom::sync::{Mutex, MutexGuard};
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};

use crate::fetchers::{Reporter, Stage};

/// Progress renderer shared by indexing stages and worker threads.
pub(crate) struct Progress {
    quiet: bool,
    bars: bool,
    multi: MultiProgress,
    managers: ManagerBars<ProgressBar>,
}

impl Progress {
    pub(crate) fn new(quiet: bool) -> Self {
        let bars = !quiet && io::stderr().is_terminal();
        let target = if bars {
            ProgressDrawTarget::stderr()
        } else {
            ProgressDrawTarget::hidden()
        };

        Self::with_target(quiet, bars, target)
    }

    #[cfg(test)]
    pub(crate) fn disabled() -> Self {
        Self::new(true)
    }

    fn with_target(quiet: bool, bars: bool, target: ProgressDrawTarget) -> Self {
        // Stage bars intentionally write directly to stderr; this target covers
        // manager spinners and info lines.
        Self {
            quiet,
            bars,
            multi: MultiProgress::with_draw_target(target),
            managers: ManagerBars::new(),
        }
    }

    fn bar(&self, length: usize, message: &str) -> Option<ProgressBar> {
        if self.quiet || !self.bars {
            return None;
        }

        let bar = ProgressBar::new(length as u64);
        if let Ok(style) = ProgressStyle::with_template("{bar:40} {pos}/{len} {msg}") {
            bar.set_style(style);
        }
        bar.set_message(message.to_owned());
        // Stage bars report directly: MultiProgress throttles redraws and fast
        // stages finish before their first frame, leaving a stale 0/N bar.
        Some(bar)
    }

    pub(crate) fn summary(&self, counts: &[(String, usize)], total: usize) {
        self.info("managers:");
        for (name, count) in counts {
            let percent = if total == 0 {
                0.0
            } else {
                *count as f64 / total as f64 * 100.0
            };
            self.info(&format!("  {name:<12} {count:>6}  {percent:>5.1}%"));
        }
    }
}

impl Reporter for Progress {
    fn info(&self, message: &str) {
        if self.quiet {
            return;
        }
        if self.bars {
            if let Err(error) = self.multi.println(message)
                && error.kind() != io::ErrorKind::BrokenPipe
            {
                eprintln!("{message}");
            }
        } else {
            eprintln!("{message}");
        }
    }

    fn stage(&self, message: &str, total: usize) -> Option<Box<dyn Stage + '_>> {
        let bar = self.bar(total, message)?;
        Some(Box::new(StageBar { bar }))
    }

    fn fetcher_started(&self, id: &str, name: &str) {
        if self.quiet {
            return;
        }
        if !self.bars {
            self.info(&format!("{name}: loading metadata"));
            return;
        }

        let bar = ProgressBar::new_spinner();
        if let Ok(style) = ProgressStyle::with_template("{spinner} {msg}") {
            bar.set_style(style);
        }
        bar.set_message(format!("{name}: loading metadata"));
        bar.enable_steady_tick(Duration::from_millis(100));
        let bar = self.multi.add(bar);
        self.managers.insert(id.to_owned(), bar);
    }

    fn fetcher_finished(&self, id: &str, name: &str, succeeded: bool) {
        if self.bars
            && let Some(bar) = self.managers.remove(id)
        {
            bar.finish_and_clear();
            self.multi.remove(&bar);
        }
        if !succeeded {
            self.info(&format!("{name}: failed"));
        }
    }
}

/// Manager bars keyed by id.
///
/// The lock is isolated here so loom can model concurrent start/finish events.
struct ManagerBars<T> {
    bars: Mutex<BTreeMap<String, T>>,
}

impl<T> ManagerBars<T> {
    fn new() -> Self {
        Self {
            bars: Mutex::new(BTreeMap::new()),
        }
    }

    fn insert(&self, manager: String, bar: T) {
        self.lock().insert(manager, bar);
    }

    fn remove(&self, manager: &str) -> Option<T> {
        self.lock().remove(manager)
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, T>> {
        match self.bars.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

struct StageBar {
    bar: ProgressBar,
}

impl Stage for StageBar {
    fn advance(&self) {
        self.bar.inc(1);
        self.bar.tick();
    }
}

impl Drop for StageBar {
    fn drop(&mut self) {
        self.bar.finish();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        sync::{Arc, Mutex},
    };

    use indicatif::{ProgressBar, ProgressDrawTarget, TermLike};

    use super::{Progress, StageBar};
    use crate::fetchers::{Reporter, Stage};

    #[derive(Clone, Debug, Default)]
    struct CapturedOutput(Arc<Mutex<String>>);

    impl CapturedOutput {
        fn text(&self) -> String {
            self.0.lock().expect("capture lock").clone()
        }
    }

    impl TermLike for CapturedOutput {
        fn width(&self) -> u16 {
            80
        }

        fn move_cursor_up(&self, _lines: usize) -> io::Result<()> {
            Ok(())
        }

        fn move_cursor_down(&self, _lines: usize) -> io::Result<()> {
            Ok(())
        }

        fn move_cursor_right(&self, _chars: usize) -> io::Result<()> {
            Ok(())
        }

        fn move_cursor_left(&self, _chars: usize) -> io::Result<()> {
            Ok(())
        }

        fn write_line(&self, line: &str) -> io::Result<()> {
            self.write_str(line)?;
            self.write_str("\n")
        }

        fn write_str(&self, text: &str) -> io::Result<()> {
            let Ok(mut output) = self.0.lock() else {
                return Err(io::Error::other("capture lock poisoned"));
            };
            output.push_str(text);
            Ok(())
        }

        fn clear_line(&self) -> io::Result<()> {
            self.write_str("\r")
        }

        fn flush(&self) -> io::Result<()> {
            Ok(())
        }
    }

    fn captured(quiet: bool, output: &CapturedOutput) -> Progress {
        let target = ProgressDrawTarget::term_like(Box::new(output.clone()));
        Progress::with_target(quiet, true, target)
    }

    fn report_hidden(progress: &Progress) {
        assert!(progress.stage("test", 10).is_none());
        progress.info("hidden");
        progress.summary(&[(String::from("test"), 1)], 1);
        progress.fetcher_started("dev.test", "test");
        progress.fetcher_finished("dev.test", "test", true);
    }

    #[test]
    fn disabled_progress_is_silent_and_has_no_bars() {
        report_hidden(&Progress::disabled());
    }

    #[test]
    fn quiet_progress_writes_nothing() {
        let output = CapturedOutput::default();
        let progress = captured(true, &output);

        report_hidden(&progress);

        assert!(output.text().is_empty());
    }

    #[test]
    fn reports_messages_and_draws_stages() {
        let output = CapturedOutput::default();
        let progress = captured(false, &output);

        let stage = progress.stage("scanning", 2).expect("stage");
        stage.advance();
        progress.info("found 2 executable paths");
        progress.summary(&[(String::from("test"), 1)], 1);

        let text = output.text();
        assert!(text.contains("found 2 executable paths"));
        assert!(text.contains("managers:"));
    }

    #[test]
    fn stage_bar_advances() {
        let output = CapturedOutput::default();
        let target = ProgressDrawTarget::term_like(Box::new(output.clone()));
        let bar = ProgressBar::with_draw_target(Some(2), target);
        let stage = StageBar { bar };
        stage.advance();

        assert!(output.text().contains("1/2"));
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::{sync::Arc, thread};

    use super::ManagerBars;

    #[test]
    fn concurrent_managers_keep_their_own_bar() {
        loom::model(|| {
            let bars = Arc::new(ManagerBars::new());

            let first = {
                let bars = Arc::clone(&bars);
                thread::spawn(move || {
                    bars.insert(String::from("first"), 1u8);
                    bars.remove("first")
                })
            };
            let second = {
                let bars = Arc::clone(&bars);
                thread::spawn(move || {
                    bars.insert(String::from("second"), 2u8);
                    bars.remove("second")
                })
            };

            assert_eq!(first.join().expect("first thread"), Some(1));
            assert_eq!(second.join().expect("second thread"), Some(2));
            assert!(bars.remove("first").is_none());
            assert!(bars.remove("second").is_none());
        });
    }
}
