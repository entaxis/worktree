//! No case waits without a bound. A wait that outlasts its bound ends the test program with a
//! line that names the case and what it waited for, so a thing that does not come is a failure
//! with a name and not a program that never ends.

use std::sync::Mutex;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// How long a case may take with all it waits for: five times what one wait may take. It is the
/// bound of every wait that has none of its own.
const CASE: Duration = super::PATIENCE.saturating_mul(5);

/// What the program ends with when a wait outlasted its bound.
const OUTLASTED: i32 = 3;

/// The name of the case that runs.
static RUNNING: Mutex<&'static str> = Mutex::new("");

/// Run the case `name` within [`CASE`].
pub(crate) fn case<T>(name: &'static str, run: impl FnOnce() -> T) -> T {
    *RUNNING.lock().unwrap() = name;
    within(CASE, "the end of the case", run)
}

/// What `wait` returns, when it returns within `bound`. When it does not, the program says which
/// case waited for `what`, ends the processes it started and ends itself: a blocked read or
/// accept takes no time limit, and the case that waits cannot go on.
pub(crate) fn within<T>(bound: Duration, what: &str, wait: impl FnOnce() -> T) -> T {
    let (done, ended) = channel::<()>();
    let what = what.to_owned();
    std::thread::spawn(move || {
        if ended.recv_timeout(bound) == Err(RecvTimeoutError::Timeout) {
            let case = *RUNNING.lock().unwrap();
            println!("orders: {case}: waited {} s for {what}", bound.as_secs());
            end_children();
            std::process::exit(OUTLASTED);
        }
    });
    let value = wait();
    drop(done);
    value
}

/// End every process this one started and did not see end. A service would go on without it.
fn end_children() {
    let Ok(threads) = std::fs::read_dir("/proc/self/task") else {
        return;
    };
    for thread in threads.flatten() {
        let children = std::fs::read_to_string(thread.path().join("children"));
        for child in children.unwrap_or_default().split_whitespace() {
            if let Ok(child) = child.parse() {
                super::kill(child);
            }
        }
    }
}
