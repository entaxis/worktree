//! The lines a service writes for its operator, on standard error.
//!
//! One thread writes them, so nobody else waits until somebody reads them. A line that finds no room
//! is dropped and counted.

use std::io::Write as _;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};

/// The most lines that wait to be written.
const ROOM: usize = 256;

static LINES: OnceLock<SyncSender<String>> = OnceLock::new();
static DROPPED: AtomicUsize = AtomicUsize::new(0);

/// Start the thread that writes. Before that a [`note`] is written at once.
pub(crate) fn begin() -> std::io::Result<()> {
    let (sender, lines) = sync_channel::<String>(ROOM);
    std::thread::Builder::new().spawn(move || {
        for line in lines {
            // They found the room full that this line has just left.
            let dropped = DROPPED.swap(0, Ordering::Relaxed);
            if dropped > 0 {
                write(&format!("lines dropped: {dropped}"));
            }
            write(&line);
        }
    })?;
    LINES
        .set(sender)
        .map_err(|_| std::io::Error::other("this process writes its lines already"))?;
    // What a panic says would wait for its reader like any other line.
    std::panic::set_hook(Box::new(|panic| note(format_args!("{panic}"))));
    Ok(())
}

/// Write a line for the operator, or count it when there is no room for it.
pub(crate) fn note(line: std::fmt::Arguments<'_>) {
    let Some(lines) = LINES.get() else {
        write(&line.to_string());
        return;
    };
    if let Err(TrySendError::Full(_)) = lines.try_send(line.to_string()) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

fn write(line: &str) {
    let _ = writeln!(std::io::stderr(), "worktree serve: {line}");
}
