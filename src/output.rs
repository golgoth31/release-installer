//! Terminal output and download progress.
//!
//! On a terminal, output is written immediately and downloads show a progress bar. Otherwise it
//! is buffered until [`Output::finish`]. Color is decided separately, see `color_enabled`.

use std::{
    env,
    ffi::OsString,
    io::{self, IsTerminal, Write},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const BAR_WIDTH: usize = 50;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const RESET: &str = "\u{1b}[0m";
const CLEAR_LINE: &str = "\r\u{1b}[K";

#[derive(Clone)]
pub struct Output {
    state: Arc<Mutex<State>>,
}

struct State {
    destination: Destination,
    color: bool,
    progress: ProgressState,
}

enum Destination {
    Buffer(Vec<u8>),
    Writer(Box<dyn Write + Send>),
}

struct ProgressState {
    enabled: bool,
    bar: Bar,
}

/// The downloads sharing the current bar; reset when the last one ends.
#[derive(Default)]
struct Bar {
    current: u64,
    total: u64,
    active: usize,
    last_update: Option<Instant>,
}

impl Output {
    /// Writes to stdout immediately when it is a terminal, and buffers otherwise.
    pub fn stdout() -> Self {
        let interactive = io::stdout().is_terminal();
        let destination = if interactive {
            Destination::Writer(Box::new(io::stdout()))
        } else {
            Destination::Buffer(Vec::new())
        };
        let color = color_enabled(|name| env::var_os(name), interactive);
        Self::new(destination, color, interactive)
    }

    /// Creates an output buffer, read back with [`Output::contents`].
    pub fn buffered(color: bool, progress: bool) -> Self {
        Self::new(Destination::Buffer(Vec::new()), color, progress)
    }

    /// Creates an output backed by an injected writer.
    pub fn with_writer(writer: impl Write + Send + 'static, color: bool, progress: bool) -> Self {
        Self::new(Destination::Writer(Box::new(writer)), color, progress)
    }

    fn new(destination: Destination, color: bool, progress: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                destination,
                color,
                progress: ProgressState {
                    enabled: progress,
                    bar: Bar::default(),
                },
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Writes text to the writer, or appends it to the buffer. Pass whole lines: the color is
    /// chosen for each line of one call.
    pub fn write(&self, text: &str) -> io::Result<()> {
        let mut state = self.lock();
        let mut rendered = if state.color {
            colorize(text)
        } else {
            text.to_owned()
        };
        // Do not append to a visible bar. Its next update draws it again.
        if state.progress.bar.total > 0 {
            rendered.insert_str(0, CLEAR_LINE);
        }
        write_destination(&mut state.destination, rendered.as_bytes()).map_err(stdout_error)
    }

    /// Returns the buffered text; empty for an output backed by a writer.
    pub fn contents(&self) -> String {
        let state = self.lock();
        match &state.destination {
            Destination::Buffer(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Destination::Writer(_) => String::new(),
        }
    }

    /// Flushes the writer, or writes the buffer to stdout and clears it.
    pub fn finish(&self) -> io::Result<()> {
        let mut state = self.lock();
        match &mut state.destination {
            Destination::Writer(writer) => writer.flush(),
            Destination::Buffer(bytes) => {
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(bytes)
                    .and_then(|()| stdout.flush())
                    .map(|()| bytes.clear())
            }
        }
        .map_err(stdout_error)
    }

    pub fn progress(&self) -> Progress {
        Progress {
            output: self.clone(),
        }
    }
}

fn stdout_error(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("writing to stdout: {error}"))
}

/// A shareable progress tracker for one or more downloads.
///
/// Downloads that overlap, or share a [`Progress::batch`], are summed into one bar. Responses of
/// unknown or zero length are not tracked.
///
/// The bar is cosmetic: if it cannot be written, it is disabled and the downloads go on.
#[derive(Clone)]
pub struct Progress {
    output: Output,
}

/// Keeps one download, or one batch, on the bar. Dropping it ends its part.
pub struct ProgressGuard {
    progress: Progress,
}

impl ProgressGuard {
    /// Adds newly downloaded bytes.
    pub fn advance(&self, bytes: u64) {
        let mut state = self.progress.output.lock();
        let bar = &mut state.progress.bar;
        bar.current = bar.current.saturating_add(bytes);
        if bar
            .last_update
            .is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL)
        {
            bar.last_update = Some(Instant::now());
            let rendered = render_progress(bar.current, bar.total);
            draw(&mut state, &rendered);
        }
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        let mut state = self.progress.output.lock();
        let bar = &mut state.progress.bar;
        bar.active -= 1;
        // A batch that never got a download has nothing to draw.
        let mut rendered = (bar.total > 0).then(|| render_progress(bar.current, bar.total));
        if bar.active == 0 {
            *bar = Bar::default();
            if let Some(rendered) = &mut rendered {
                rendered.push('\n');
            }
        }
        if let Some(rendered) = rendered {
            draw(&mut state, &rendered);
        }
    }
}

impl Progress {
    /// Starts tracking a response. Returns `None` when progress is disabled or the length is
    /// unknown or zero.
    pub fn start(&self, total: Option<u64>) -> Option<ProgressGuard> {
        let total = total.filter(|total| *total > 0)?;
        self.register(total)
    }

    /// Keeps the bar open between downloads, so that one ending before the next one starts does
    /// not split them into two bars.
    pub fn batch(&self) -> Option<ProgressGuard> {
        self.register(0)
    }

    fn register(&self, total: u64) -> Option<ProgressGuard> {
        let mut state = self.output.lock();
        if !state.progress.enabled {
            return None;
        }
        let bar = &mut state.progress.bar;
        bar.active += 1;
        if total > 0 {
            bar.total = bar.total.saturating_add(total);
            bar.last_update = Some(Instant::now());
            let rendered = render_progress(bar.current, bar.total);
            draw(&mut state, &rendered);
        }
        Some(ProgressGuard {
            progress: self.clone(),
        })
    }
}

fn draw(state: &mut State, rendered: &str) {
    if !state.progress.enabled {
        return;
    }
    if let Err(error) = write_destination(&mut state.destination, rendered.as_bytes()) {
        state.progress.enabled = false;
        log::warn!("progress display disabled: {error}");
    }
}

fn write_destination(destination: &mut Destination, bytes: &[u8]) -> io::Result<()> {
    match destination {
        Destination::Buffer(buffer) => {
            buffer.extend_from_slice(bytes);
            Ok(())
        }
        Destination::Writer(writer) => {
            writer.write_all(bytes)?;
            writer.flush()
        }
    }
}

/// `NO_COLOR` (any value, even empty) wins, then `CLICOLOR_FORCE` or `FORCE_COLOR` (set, not
/// empty and not `0`), then `CLICOLOR=0`, then whether stdout is a terminal.
fn color_enabled(var: impl Fn(&str) -> Option<OsString>, terminal: bool) -> bool {
    if var("NO_COLOR").is_some() {
        return false;
    }
    let forced = |name| var(name).is_some_and(|value| !value.is_empty() && value != "0");
    if forced("CLICOLOR_FORCE") || forced("FORCE_COLOR") {
        return true;
    }
    terminal && var("CLICOLOR").is_none_or(|value| value != "0")
}

fn colorize(text: &str) -> String {
    let mut rendered = String::with_capacity(text.len());
    for segment in text.split_inclusive('\n') {
        let line = segment.strip_suffix('\n').unwrap_or(segment);
        let (line, ending) = if let Some(line) = line.strip_suffix('\r') {
            (line, "\r\n")
        } else if segment.ends_with('\n') {
            (line, "\n")
        } else {
            (line, "")
        };
        rendered.push_str(&colorize_line(line));
        rendered.push_str(ending);
    }
    rendered
}

fn colorize_line(line: &str) -> String {
    let trimmed = line.trim_start();
    let color = if trimmed.starts_with('»') {
        Some("\u{1b}[96m")
    } else if trimmed.starts_with('⚠') {
        Some("\u{1b}[93m")
    } else if trimmed.starts_with('✓') || trimmed.starts_with('√') {
        Some("\u{1b}[92m")
    } else if trimmed.starts_with('✗') {
        Some("\u{1b}[91m")
    } else if is_section(trimmed) {
        Some("\u{1b}[1;94m")
    } else {
        None
    };
    match color {
        Some(color) => format!("{color}{line}{RESET}"),
        None => line.to_owned(),
    }
}

fn is_section(line: &str) -> bool {
    const SECTIONS: &[&str] = &[
        "Installing ",
        "Cleaning ",
        "Initializing ",
        "Available ",
        "Installed ",
        "No need to update",
        "Updating reference definitions",
        "Updating ri binary",
        "Release files",
        "Downloading files",
        "Downloading references",
        "Create Directory",
    ];
    SECTIONS.iter().any(|section| line.starts_with(section))
}

fn render_progress(current: u64, total: u64) -> String {
    let percent = if total == 0 {
        1.0
    } else {
        (current as f64 / total as f64).clamp(0.0, 1.0)
    };
    let filled = (BAR_WIDTH as f64 * percent) as usize;
    let bar = format!("[{}{}]", "=".repeat(filled), "_".repeat(BAR_WIDTH - filled));
    format!(
        "{CLEAR_LINE}{bar} {}/{} ({:.1}%)",
        format_bytes(current),
        format_bytes(total),
        percent * 100.0
    )
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit - 1])
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsString,
        sync::{Arc, Mutex},
    };

    use super::{Output, color_enabled, format_bytes, io};

    struct FailOnce {
        buffer: Arc<Mutex<Vec<u8>>>,
        fail: bool,
    }

    impl io::Write for FailOnce {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.fail {
                self.fail = false;
                return Err(io::Error::other("injected output failure"));
            }
            self.buffer.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn dropping_progress_guard_finishes_the_bar() {
        let output = Output::buffered(false, true);
        {
            let guard = output.progress().start(Some(8)).unwrap();
            guard.advance(4);
        }

        let rendered = output.contents();
        assert!(rendered.contains("4 B/8 B (50.0%)"), "{rendered:?}");
        assert!(rendered.ends_with('\n'), "{rendered:?}");
    }

    #[test]
    fn overlapping_downloads_are_summed_into_one_bar() {
        let output = Output::buffered(false, true);
        let progress = output.progress();
        let first = progress.start(Some(8)).unwrap();
        let second = progress.start(Some(2)).unwrap();
        first.advance(8);
        drop(first);
        assert!(!output.contents().contains('\n'));
        second.advance(2);
        drop(second);

        let rendered = output.contents();
        assert!(rendered.ends_with("10 B/10 B (100.0%)\n"), "{rendered:?}");
        assert_eq!(rendered.matches('\n').count(), 1, "{rendered:?}");
    }

    #[test]
    fn a_batch_keeps_one_bar_across_downloads_that_do_not_overlap() {
        let output = Output::buffered(false, true);
        let progress = output.progress();
        let batch = progress.batch().unwrap();
        drop(progress.start(Some(2)).unwrap());
        drop(progress.start(Some(8)).unwrap());
        drop(batch);

        let rendered = output.contents();
        assert_eq!(rendered.matches('\n').count(), 1, "{rendered:?}");
        assert!(rendered.contains("0 B/10 B"), "{rendered:?}");
    }

    #[test]
    fn an_empty_batch_renders_nothing() {
        let output = Output::buffered(false, true);
        drop(output.progress().batch());
        assert_eq!(output.contents(), "");
    }

    #[test]
    fn unknown_and_zero_lengths_are_not_tracked() {
        let output = Output::buffered(false, true);
        for total in [None, Some(0)] {
            assert!(output.progress().start(total).is_none(), "{total:?}");
        }
        assert_eq!(output.contents(), "");
    }

    #[test]
    fn updates_are_throttled() {
        let output = Output::buffered(false, true);
        let guard = output.progress().start(Some(8)).unwrap();
        guard.advance(1);
        assert_eq!(output.contents().matches('\r').count(), 1);
    }

    #[test]
    fn text_written_during_a_download_clears_the_bar_first() {
        let output = Output::buffered(false, true);
        let _guard = output.progress().start(Some(8)).unwrap();
        output.write("» note\n").unwrap();
        assert!(output.contents().ends_with("\r\u{1b}[K» note\n"));
    }

    #[test]
    fn a_failed_progress_write_disables_the_bar_but_not_text() {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let output = Output::with_writer(
            FailOnce {
                buffer: Arc::clone(&buffer),
                fail: true,
            },
            false,
            true,
        );
        let progress = output.progress();

        drop(progress.start(Some(8)));
        assert!(progress.start(Some(8)).is_none());
        output.write("text\n").unwrap();

        assert_eq!(*buffer.lock().unwrap(), b"text\n");
    }

    #[test]
    fn output_errors_name_stdout() {
        let output = Output::with_writer(
            FailOnce {
                buffer: Arc::default(),
                fail: true,
            },
            false,
            false,
        );
        let error = output.write("text").unwrap_err();
        assert!(
            error.to_string().starts_with("writing to stdout: "),
            "{error}"
        );
    }

    #[test]
    fn color_follows_the_environment_and_the_terminal() {
        type Vars<'a> = &'a [(&'a str, &'a str)];
        let cases: [(Vars<'_>, bool, bool); 10] = [
            (&[], true, true),
            (&[], false, false),
            (&[("NO_COLOR", "")], true, false),
            (&[("NO_COLOR", "1"), ("FORCE_COLOR", "1")], true, false),
            (&[("CLICOLOR_FORCE", "1")], false, true),
            (&[("FORCE_COLOR", "1")], false, true),
            (&[("FORCE_COLOR", "0")], false, false),
            (&[("FORCE_COLOR", "")], false, false),
            (&[("CLICOLOR", "0")], true, false),
            (&[("CLICOLOR", "0"), ("CLICOLOR_FORCE", "1")], true, true),
        ];
        for (vars, terminal, expected) in cases {
            let var = |name: &str| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            };
            assert_eq!(
                color_enabled(var, terminal),
                expected,
                "{vars:?} {terminal}"
            );
        }
    }

    #[test]
    fn byte_counts_use_binary_units() {
        let cases = [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KB"),
            (1024 * 1024, "1.0 MB"),
            (u64::MAX, "16384.0 PB"),
        ];
        for (bytes, expected) in cases {
            assert_eq!(format_bytes(bytes), expected);
        }
    }
}
