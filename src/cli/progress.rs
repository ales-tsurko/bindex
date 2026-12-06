//! Terminal progress and log output for indexing.

use std::{
    collections::BTreeMap,
    io::{self, IsTerminal},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};

use crate::{
    managers::ManagerMetadata,
    report::{Reporter, Stage},
};

/// Progress renderer shared by indexing stages and worker threads.
pub(crate) struct Progress {
    quiet: bool,
    bars: bool,
    multi: MultiProgress,
    managers: Mutex<BTreeMap<String, ProgressBar>>,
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
        Self {
            quiet,
            bars,
            multi: MultiProgress::with_draw_target(target),
            managers: Mutex::new(BTreeMap::new()),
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
        self.multi.add(bar.clone());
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

    fn lock_managers(&self) -> MutexGuard<'_, BTreeMap<String, ProgressBar>> {
        match self.managers.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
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
        Some(Box::new(StageBar {
            progress: self,
            bar,
        }))
    }

    fn manager_started(&self, manager: &ManagerMetadata) {
        if self.quiet {
            return;
        }
        if !self.bars {
            self.info(&format!("{}: loading metadata", manager.name));
            return;
        }

        let bar = ProgressBar::new_spinner();
        if let Ok(style) = ProgressStyle::with_template("{spinner} {msg}") {
            bar.set_style(style);
        }
        bar.set_message(format!("{}: loading metadata", manager.name));
        bar.enable_steady_tick(Duration::from_millis(100));
        self.multi.add(bar.clone());
        self.lock_managers().insert(manager.id.clone(), bar);
    }

    fn manager_finished(&self, manager: &ManagerMetadata, records: usize, elapsed: Duration) {
        if self.bars
            && let Some(bar) = self.lock_managers().remove(&manager.id)
        {
            bar.finish_and_clear();
            self.multi.remove(&bar);
        }
        self.info(&format!(
            "{}: {} records in {:.1}s",
            manager.name,
            records,
            elapsed.as_secs_f64()
        ));
    }
}

struct StageBar<'a> {
    progress: &'a Progress,
    bar: ProgressBar,
}

impl Stage for StageBar<'_> {
    fn advance(&self) {
        self.bar.inc(1);
    }
}

impl Drop for StageBar<'_> {
    fn drop(&mut self) {
        self.bar.finish_and_clear();
        self.progress.multi.remove(&self.bar);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use indicatif::{ProgressDrawTarget, TermLike};

    use super::Progress;
    use crate::{managers::ManagerMetadata, report::Reporter};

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
        let manager = ManagerMetadata::new("dev.test", "test");
        progress.manager_started(&manager);
        progress.manager_finished(&manager, 1, Duration::from_millis(1));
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
        assert!(text.contains("scanning"));
        assert!(text.contains("1/2"));
        assert!(text.contains("found 2 executable paths"));
        assert!(text.contains("managers:"));
    }
}
