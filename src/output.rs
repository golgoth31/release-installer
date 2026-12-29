//! Terminal output and download progress.
//!
//! Non-terminal output is buffered so callers can keep using it as a plain string. Terminals get
//! immediate output, ANSI colors, and a progress bar while response chunks are downloaded.

use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const BAR_WIDTH: usize = 50;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const RESET: &str = "\u{1b}[0m";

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
    Stdout(io::Stdout),
    Buffer(Vec<u8>),
    Writer(Box<dyn Write + Send>),
}

struct ProgressState {
    enabled: bool,
    current: u64,
    total: u64,
    active: usize,
    last_update: Option<Instant>,
}

impl Output {
    /// Uses a terminal when stdout is one, and a buffer otherwise.
    pub fn stdout() -> Self {
        let interactive = io::stdout().is_terminal();
        let destination = if interactive {
            Destination::Stdout(io::stdout())
        } else {
            Destination::Buffer(Vec::new())
        };
        Self::new(destination, color_enabled(), interactive)
    }

    /// Creates an output buffer, primarily for callers that need to render output themselves.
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
                    current: 0,
                    total: 0,
                    active: 0,
                    last_update: None,
                },
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Writes text immediately on a terminal, or appends it to the buffer.
    pub fn write(&self, text: &str) -> io::Result<()> {
        let mut state = self.lock();
        let rendered = if state.color {
            colorize(text)
        } else {
            text.to_owned()
        };
        write_destination(&mut state.destination, rendered.as_bytes())
    }

    /// Returns buffered text. Terminal destinations have no buffered text to return.
    pub fn contents(&self) -> String {
        let state = self.lock();
        match &state.destination {
            Destination::Buffer(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Destination::Stdout(_) | Destination::Writer(_) => String::new(),
        }
    }

    /// Flushes a terminal, or writes a non-terminal buffer to stdout once.
    pub fn finish(&self) -> io::Result<()> {
        let mut state = self.lock();
        match &mut state.destination {
            Destination::Stdout(stdout) => stdout.flush(),
            Destination::Writer(writer) => writer.flush(),
            Destination::Buffer(bytes) => {
                let stdout = io::stdout();
                let mut stdout = stdout.lock();
                stdout.write_all(bytes)?;
                stdout.flush()?;
                bytes.clear();
                Ok(())
            }
        }
    }

    pub fn progress(&self) -> Progress {
        Progress {
            output: self.clone(),
        }
    }
}

/// A shareable progress tracker for one or more concurrent downloads.
///
/// Totals and downloaded byte counts are aggregated, so downloading an archive and its checksum
/// concurrently produces one useful bar rather than competing output.
#[derive(Clone)]
pub struct Progress {
    output: Output,
}

pub struct ProgressGuard {
    progress: Progress,
    active: bool,
}

impl ProgressGuard {
    pub fn update(&self, downloaded: u64) -> io::Result<()> {
        if self.active {
            self.progress.update(downloaded)
        } else {
            Ok(())
        }
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.active = false;
        self.progress.finish()
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = self.progress.finish();
        }
    }
}

impl Progress {
    /// Starts tracking a response. The guard finalizes progress on completion or cancellation.
    pub fn start(&self, total: Option<u64>) -> io::Result<Option<ProgressGuard>> {
        let mut state = self.output.lock();
        if !state.progress.enabled {
            return Ok(None);
        }
        let Some(total) = total.filter(|total| *total > 0) else {
            return Ok(None);
        };
        let previous_total = state.progress.total;
        let previous_active = state.progress.active;
        let previous_last_update = state.progress.last_update;
        state.progress.total = state.progress.total.saturating_add(total);
        state.progress.active += 1;
        state.progress.last_update = Some(Instant::now());
        let rendered = render_progress(state.progress.current, state.progress.total);
        if let Err(error) = write_destination(&mut state.destination, rendered.as_bytes()) {
            state.progress.total = previous_total;
            state.progress.active = previous_active;
            state.progress.last_update = previous_last_update;
            return Err(error);
        }
        Ok(Some(ProgressGuard {
            progress: self.clone(),
            active: true,
        }))
    }

    pub fn update(&self, downloaded: u64) -> io::Result<()> {
        let mut state = self.output.lock();
        if !state.progress.enabled || state.progress.active == 0 {
            return Ok(());
        }
        state.progress.current = state.progress.current.saturating_add(downloaded);
        let should_render = state
            .progress
            .last_update
            .is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL);
        if !should_render {
            return Ok(());
        }
        state.progress.last_update = Some(Instant::now());
        let rendered = render_progress(state.progress.current, state.progress.total);
        write_destination(&mut state.destination, rendered.as_bytes())
    }

    pub fn finish(&self) -> io::Result<()> {
        let mut state = self.output.lock();
        if !state.progress.enabled || state.progress.active == 0 {
            return Ok(());
        }
        state.progress.active -= 1;
        let mut rendered = render_progress(state.progress.current, state.progress.total);
        if state.progress.active == 0 {
            rendered.push('\n');
            state.progress.current = 0;
            state.progress.total = 0;
            state.progress.last_update = None;
        }
        write_destination(&mut state.destination, rendered.as_bytes())
    }
}

fn write_destination(destination: &mut Destination, bytes: &[u8]) -> io::Result<()> {
    match destination {
        Destination::Stdout(stdout) => {
            stdout.write_all(bytes)?;
            stdout.flush()
        }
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

fn color_enabled() -> bool {
    if env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if env_flag("CLICOLOR_FORCE") || env_flag("FORCE_COLOR") {
        return true;
    }
    if env::var("CLICOLOR").as_deref() == Ok("0") {
        return false;
    }
    io::stdout().is_terminal()
}

fn env_flag(name: &str) -> bool {
    env::var(name).is_ok_and(|value| !value.is_empty() && value != "0")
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
    let color = if trimmed.starts_with('»') || trimmed.starts_with("⚠") {
        Some("\u{1b}[93m")
    } else if trimmed.starts_with('✓') || trimmed.starts_with('√') {
        Some("\u{1b}[92m")
    } else if trimmed.starts_with('✗') {
        Some("\u{1b}[91m")
    } else if is_section(trimmed) {
        Some("\u{1b}[1;34m")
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
        "Create Directory",
    ];
    line.starts_with(' ') || SECTIONS.iter().any(|section| line.starts_with(section))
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
        "\r\u{1b}[K{bar} {}/{} ({:.1}%)",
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
    use std::sync::{Arc, Mutex};

    use super::{Output, io};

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
        let progress = output.progress();
        {
            let _guard = progress.start(Some(8)).unwrap().unwrap();
            progress.update(4).unwrap();
        }

        let rendered = output.contents();
        assert!(rendered.contains("4 B/8 B (50.0%)"), "{rendered:?}");
        assert!(rendered.ends_with('\n'), "{rendered:?}");
    }

    #[test]
    fn failed_progress_start_rolls_back_registration() {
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

        assert!(progress.start(Some(8)).is_err());
        let guard = progress.start(Some(8)).unwrap().unwrap();
        guard.finish().unwrap();

        let rendered = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(rendered.contains("0 B/8 B"), "{rendered:?}");
        assert!(!rendered.contains("0 B/16 B"), "{rendered:?}");
    }
}
