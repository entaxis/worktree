//! The lines a service writes for its operator, on standard error.
//!
//! One thread writes them, so nobody else waits until somebody reads them. A line that finds no room
//! is dropped and counted. The end of the process waits for that thread, but not for long.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// The most lines that wait to be written.
const ROOM: usize = 256;
/// How long the end of the process waits for its last lines: far longer than somebody who reads takes
/// for them, and short enough for whoever starts the service again.
const LAST_LINES: Duration = Duration::from_secs(5);
/// The exit code of a process that ends with a panic.
const PANICKED: i32 = 101;

/// The lines, and how long the end of the process waits for the last of them.
static LINES: OnceLock<(Lines, Duration)> = OnceLock::new();

/// Start the thread that writes. Before that a line is written at once. From now on a panic of the
/// calling thread ends the process, and its end waits at most [`LAST_LINES`] for the last lines.
pub(crate) fn begin() -> std::io::Result<()> {
    start(LAST_LINES)
}

/// [`begin`] with another time for the last lines.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn begin_with(limit: Duration) -> std::io::Result<()> {
    start(limit)
}

fn start(limit: Duration) -> std::io::Result<()> {
    LINES
        .set((Lines::begin(std::io::stderr())?, limit))
        .map_err(|_| std::io::Error::other("this process writes its lines already"))?;
    let caller = std::thread::current().id();
    // What a panic says would wait for its reader like any other line.
    std::panic::set_hook(Box::new(move |panic| {
        let line = of_the_service(format_args!("{panic}"));
        if std::thread::current().id() == caller {
            end(Some(line));
            std::process::exit(PANICKED);
        }
        write(line);
    }));
    Ok(())
}

/// Write a line for the operator, or count it when there is no room for it.
pub(crate) fn note(line: std::fmt::Arguments<'_>) {
    write(of_the_service(line));
}

/// Write what waits and `last` behind it, for the process that ends now. Once the thread that writes
/// runs, this takes at most [`LAST_LINES`], whether or not somebody reads. Before that `last` is
/// written at once, and that has no bound. A later line is neither written nor counted.
pub(crate) fn end(last: Option<String>) {
    match (LINES.get(), last) {
        (Some((lines, limit)), last) => lines.end(last, *limit),
        (None, Some(last)) => write(last),
        (None, None) => {}
    }
}

fn of_the_service(line: std::fmt::Arguments<'_>) -> String {
    format!("worktree serve: {line}")
}

fn write(line: String) {
    if let Some((lines, _)) = LINES.get() {
        lines.add(line);
    } else {
        let _ = writeln!(std::io::stderr(), "{line}");
    }
}

/// The lines that wait for the thread that writes them.
#[derive(Clone, Default)]
struct Lines(Arc<(Mutex<Waiting>, Condvar)>);

#[derive(Default)]
struct Waiting {
    lines: VecDeque<String>,
    /// How many found no room since the last line was taken.
    dropped: usize,
    /// No line comes any more.
    ended: bool,
    /// All of them are written.
    written: bool,
}

impl Lines {
    fn begin(mut out: impl Write + Send + 'static) -> std::io::Result<Self> {
        let lines = Self::default();
        let waiting = lines.clone();
        std::thread::Builder::new().spawn(move || {
            while let Some((dropped, line)) = waiting.next() {
                if dropped > 0 {
                    let count = of_the_service(format_args!("lines dropped: {dropped}"));
                    let _ = writeln!(out, "{count}");
                }
                let _ = writeln!(out, "{line}");
            }
        })?;
        Ok(lines)
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, line: String) {
        // Nothing may panic while this lock is held: the hook would wait for the lock its own thread
        // holds.
        let mut waiting = self.waiting();
        if waiting.ended {
            return;
        }
        if waiting.lines.len() < ROOM {
            waiting.lines.push_back(line);
            self.0.1.notify_all();
        } else {
            waiting.dropped += 1;
        }
    }

    /// The next line, and how many were dropped since the one before was taken. Without one the
    /// lines have ended, and all of them are written.
    fn next(&self) -> Option<(usize, String)> {
        // Nothing may panic while this lock is held, as in `add`.
        let mut waiting = self
            .0
            .1
            .wait_while(self.waiting(), |waiting| {
                waiting.lines.is_empty() && !waiting.ended
            })
            .unwrap_or_else(PoisonError::into_inner);
        let line = waiting.lines.pop_front();
        if line.is_none() {
            waiting.written = true;
            self.0.1.notify_all();
        }
        line.map(|line| (std::mem::take(&mut waiting.dropped), line))
    }

    fn end(&self, last: Option<String>, limit: Duration) {
        // Nothing may panic while this lock is held, as in `add`.
        let mut waiting = self.waiting();
        waiting.lines.extend(last);
        waiting.ended = true;
        self.0.1.notify_all();
        let is_waiting = |waiting: &mut Waiting| !waiting.written;
        drop(self.0.1.wait_timeout_while(waiting, limit, is_waiting));
    }
}
