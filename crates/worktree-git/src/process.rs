//! How a process this adapter starts runs to its end.
//!
//! In a process that serves orders ([`serve_orders`]) every Git call has a time limit and a process
//! group of its own. A call at its limit is ended with everything that is left in its group, and
//! refused as [`TIME_LIMIT`]. Everywhere else a call runs as long as it takes, in the group of its
//! caller, so that a signal from a terminal reaches it.
//!
//! A process that is killed can end nothing itself. A Git call of the service therefore runs under a
//! [`guard`], a process of this program that watches both and ends the group once the service is
//! gone. It says over a pipe of its own how Git ended, and its exit code is Git's only when it did;
//! every other call is refused as [`GIT_WITHOUT_ANSWER`]. A guard needs Linux 5.3, so orders are
//! served there alone.

use b10x_worktree::{GIT_UNAVAILABLE, GIT_WITHOUT_ANSWER, TIME_LIMIT};
use b10x_worktree_domain::Refusal;
use std::io::{Error, PipeReader, PipeWriter, Read as _, Result as IoResult, Write as _};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// The time limit of a Git call in a process that serves orders.
static LIMIT: OnceLock<Duration> = OnceLock::new();

/// From now on this process serves orders, and `limit` is the longest a Git call of it may take.
pub(crate) fn serve_orders(limit: Duration) -> Result<(), Refusal> {
    LIMIT.set(limit).map_err(|_| {
        Refusal::new(
            "orders-already-served",
            "this process already has an adapter for orders",
        )
    })
}

/// Whether this process serves orders.
pub(crate) fn serves_orders() -> bool {
    LIMIT.get().is_some()
}

/// The first argument this program is started with to be the [`guard`] of a Git call.
pub const GUARD: &str = "order-git";
/// Names the pipe on which a guard says how the command ended.
const REPORT: &str = "WORKTREE_GUARD_REPORT";
/// What a guard says of a command that ended by itself.
const ENDED: &[u8] = b"ended";
/// What a guard says of a command that a signal ended.
const KILLED: &[u8] = b"killed";

/// The first Linux with everything the service uses: a guard waits for the end of a process
/// through its descriptor.
const FIRST_LINUX: (u32, u32) = (5, 3);

/// Refuse a system on which this program cannot serve orders.
pub(crate) fn require_system() -> Result<(), Refusal> {
    #[cfg(target_os = "linux")]
    let system = {
        let system = rustix::system::uname();
        let release = system.release().to_string_lossy();
        if is_late_enough(&release) {
            return Ok(());
        }
        format!("Linux {release}")
    };
    #[cfg(not(target_os = "linux"))]
    let system = std::env::consts::OS;
    let (major, minor) = FIRST_LINUX;
    Err(Refusal::new(
        "system-not-supported",
        format!("orders are served on Linux {major}.{minor} or later, and this is {system}"),
    ))
}

/// Whether the Linux `release`, which starts with its two numbers, is the first one or later.
#[cfg(any(target_os = "linux", test))]
fn is_late_enough(release: &str) -> bool {
    let mut numbers = release
        .split(|character: char| !character.is_ascii_digit())
        .map(str::parse::<u32>);
    match (numbers.next(), numbers.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= FIRST_LINUX,
        _ => false,
    }
}

/// The pipe on which the guard of one call says how Git ended. No other process is given it.
struct Report {
    said: PipeReader,
    open: PipeWriter,
}

impl Report {
    /// The pipe for the guard that `command` starts.
    fn of(command: &mut Command) -> Result<Self, Refusal> {
        let (said, open) = std::io::pipe().map_err(|error| without(&error.to_string()))?;
        #[cfg(unix)]
        {
            let name = std::os::fd::AsRawFd::as_raw_fd(&open);
            command.env(REPORT, format!("/proc/{}/fd/{name}", std::process::id()));
        }
        Ok(Self { said, open })
    }

    /// Whether a signal ended Git, as the guard said before it ended with `status`.
    fn killed(self, status: ExitStatus, errors: &[u8]) -> Result<bool, Refusal> {
        let Self { mut said, open } = self;
        drop(open);
        let mut word = Vec::new();
        let heard = said.read_to_end(&mut word).is_ok() && status.code().is_some();
        match word.as_slice() {
            ENDED if heard => Ok(false),
            KILLED if heard => Ok(true),
            _ => Err(without(String::from_utf8_lossy(errors).trim())),
        }
    }
}

fn without(reason: &str) -> Refusal {
    Refusal::new(
        GIT_WITHOUT_ANSWER,
        format!("the guard of a Git call did not see Git end: {reason}"),
    )
}

/// A `git` command. Where this process serves orders, the command is that of the guard.
pub(crate) fn git() -> Command {
    if serves_orders() {
        // The program that runs, also when another one has taken its place on disk.
        let mut command = Command::new("/proc/self/exe");
        command.args([GUARD, &std::process::id().to_string(), "git"]);
        command
    } else {
        Command::new("git")
    }
}

/// Run `command` for the process `service`, the parent of this one, and return its exit code.
///
/// When the service ends first, however it ends, this ends its own process group: itself, the
/// command, and what the command started. It has to be the leader of that group. A program that
/// calls [`ProcessGit::for_orders`](crate::ProcessGit::for_orders) calls this when it is started
/// with [`GUARD`], the id of the service and the command as its arguments, and ends with the code
/// this returns. The service gets to know over a pipe that the command ended; a refusal of this
/// function, whatever code the program ends with then, is no answer of the command.
#[cfg(target_os = "linux")]
pub fn guard(service: u32, command: &[std::ffi::OsString]) -> Result<i32, Refusal> {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::io::Errno;
    use rustix::process::{
        Pid, PidfdFlags, Signal, getpgrp, getpid, getppid, kill_process_group, pidfd_open,
    };
    use std::os::unix::process::ExitStatusExt as _;

    let refused = |reason: &str| Refusal::new("git-guard-failed", reason);
    let failed = |error: Errno| refused(&error.to_string());
    let service = i32::try_from(service)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| refused("the service has no such process id"))?;
    let serving = pidfd_open(service, PidfdFlags::empty()).map_err(failed)?;
    // Somebody else may have the id by now, unless it still is the parent's.
    if getppid() != Some(service) || getpgrp() != getpid() {
        return Err(refused("the service did not start this process, or ended"));
    }
    let (program, args) = command
        .split_first()
        .ok_or_else(|| refused("there is no command"))?;
    // Nothing is started whose end could not be reported.
    let report = std::env::var_os(REPORT).ok_or_else(|| refused("no place for a report"))?;
    let mut report = std::fs::OpenOptions::new()
        .write(true)
        .open(report)
        .map_err(|error| refused(&error.to_string()))?;
    let mut child = Command::new(program)
        .args(args)
        .env_remove(REPORT)
        .spawn()
        .map_err(|error| Refusal::new(GIT_UNAVAILABLE, error.to_string()))?;
    let watch = || {
        let running = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())?;
        let mut ends = [&running, &serving].map(|end| PollFd::new(end, PollFlags::IN));
        while let Err(error) = poll(&mut ends, None) {
            if error != Errno::INTR {
                return Err(error);
            }
        }
        Ok(!ends[0].revents().is_empty())
    };
    if !matches!(watch(), Ok(true)) {
        let _ = kill_process_group(getpgrp(), Signal::KILL);
    }
    let status = child.wait().map_err(|error| refused(&error.to_string()))?;
    let word = if status.code().is_some() {
        ENDED
    } else {
        KILLED
    };
    report
        .write_all(word)
        .map_err(|error| refused(&error.to_string()))?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or_default()))
}

/// Nothing here lets a process watch another that is not its child.
#[cfg(not(target_os = "linux"))]
pub fn guard(_service: u32, _command: &[std::ffi::OsString]) -> Result<i32, Refusal> {
    Err(Refusal::new(
        "git-guard-failed",
        "there is no guard for a Git call on this system",
    ))
}

/// Writes the standard input of a process.
pub(crate) type Feed = Box<dyn FnOnce(ChildStdin) -> IoResult<()> + Send>;

/// What a process reads as its standard input.
pub(crate) enum Input {
    Nothing,
    /// What its command already names.
    Named,
    Fed(Feed),
}

/// `bytes` as the standard input of a process.
pub(crate) fn fed(bytes: Vec<u8>) -> Input {
    Input::Fed(Box::new(move |mut stdin| stdin.write_all(&bytes)))
}

/// How a process ended.
pub(crate) struct Ended<T> {
    pub(crate) status: ExitStatus,
    /// What was taken from its standard output.
    pub(crate) taken: T,
    pub(crate) errors: Vec<u8>,
    /// Whether it was given its whole input.
    pub(crate) fed: IoResult<()>,
    /// Whether a guard saw that a signal ended Git.
    killed: bool,
}

impl<T> Ended<T> {
    /// The same, unless a signal ended the process before it could answer.
    pub(crate) fn answered(self) -> Result<Self, Refusal> {
        if self.killed {
            return Err(Refusal::new(GIT_WITHOUT_ANSWER, "a signal ended Git"));
        }
        Ok(self)
    }

    /// What was taken, once the process succeeded and read its whole input.
    pub(crate) fn success(self) -> Result<T, Refusal> {
        let ended = self.answered()?;
        if !ended.status.success() {
            return Err(failed(String::from_utf8_lossy(&ended.errors).trim()));
        }
        ended.fed.map_err(|error| failed(&error.to_string()))?;
        Ok(ended.taken)
    }
}

impl<T> Ended<Result<T, Refusal>> {
    /// What was taken, or why nothing was. That comes before how the process ended, which may
    /// have ended only because nobody read its output any more.
    pub(crate) fn taken(self) -> Result<T, Refusal> {
        let taken = self.taken?;
        Ended {
            status: self.status,
            taken,
            errors: self.errors,
            fed: self.fed,
            killed: self.killed,
        }
        .success()
    }
}

fn failed(message: &str) -> Refusal {
    Refusal::new("git-command-failed", message)
}

/// Everything a process writes to its standard output.
pub(crate) fn everything(mut output: ChildStdout) -> IoResult<Vec<u8>> {
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// One thing that has to happen before a process has ended.
enum Part<T> {
    Fed(IoResult<()>),
    Taken(IoResult<T>),
    Errors(IoResult<Vec<u8>>),
    Exited,
}

/// Run `command` to its end, or to its limit. `take` reads its standard output while `input` is
/// written, so that neither pipe fills.
pub(crate) fn run<T: Send + 'static>(
    command: &mut Command,
    input: Input,
    take: impl FnOnce(ChildStdout) -> IoResult<T> + Send + 'static,
) -> Result<Ended<T>, Refusal> {
    let limit = LIMIT.get().copied();
    let writer = match input {
        Input::Nothing => {
            command.stdin(Stdio::null());
            None
        }
        Input::Named => None,
        Input::Fed(feed) => {
            command.stdin(Stdio::piped());
            Some(feed)
        }
    };
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    if limit.is_some() {
        std::os::unix::process::CommandExt::process_group(command, 0);
    }
    let report = serves_orders().then(|| Report::of(command)).transpose()?;
    let mut child = command
        .spawn()
        .map_err(|error| Refusal::new(GIT_UNAVAILABLE, error.to_string()))?;
    let until = limit.map(|limit| (limit, Instant::now() + limit));

    let (sender, receiver) = channel();
    let mut left = 0;
    let mut part = |work: Box<dyn FnOnce() -> Part<T> + Send>| {
        let sender = sender.clone();
        left += 1;
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
    };
    if let (Some(writer), Some(stdin)) = (writer, child.stdin.take()) {
        part(Box::new(move || Part::Fed(writer(stdin))));
    }
    if let Some(stdout) = child.stdout.take() {
        part(Box::new(move || Part::Taken(take(stdout))));
    }
    if let Some(mut stderr) = child.stderr.take() {
        part(Box::new(move || {
            let mut errors = Vec::new();
            Part::Errors(stderr.read_to_end(&mut errors).map(|_| errors))
        }));
    }
    #[cfg(unix)]
    if until.is_some() {
        let process = rustix::process::Pid::from_child(&child);
        part(Box::new(move || {
            wait_without_reaping(process);
            Part::Exited
        }));
    }
    drop(sender);

    let (mut fed, mut taken, mut errors) = (Ok(()), None, Vec::new());
    while left > 0 {
        let next = match until {
            None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some((_, until)) => {
                receiver.recv_timeout(until.saturating_duration_since(Instant::now()))
            }
        };
        match next {
            Ok(Part::Fed(result)) => fed = result,
            Ok(Part::Taken(result)) => taken = Some(result),
            Ok(Part::Errors(result)) => errors = result.unwrap_or_default(),
            Ok(Part::Exited) => {}
            Err(reason) => {
                end(&mut child);
                return Err(match (reason, until) {
                    (RecvTimeoutError::Timeout, Some((limit, _))) => Refusal::new(
                        TIME_LIMIT,
                        format!("Git did not end within {} s", limit.as_secs()),
                    ),
                    _ => failed("a thread that read or wrote for Git panicked"),
                });
            }
        }
        left -= 1;
    }
    let status = child.wait().map_err(|error| failed(&error.to_string()))?;
    let killed = match report {
        Some(report) => report.killed(status, &errors)?,
        None => false,
    };
    let taken = taken.unwrap_or_else(|| Err(Error::other("Git had no standard output")));
    match taken {
        Ok(taken) => Ok(Ended {
            status,
            taken,
            errors,
            fed,
            killed,
        }),
        Err(error) if killed => Err(without(&error.to_string())),
        Err(_) if !status.success() => Err(failed(String::from_utf8_lossy(&errors).trim())),
        Err(error) => Err(failed(&error.to_string())),
    }
}

/// Wait until `process`, a child, has ended, and leave it to be reaped. Its id, and so the id of
/// its group, belongs to nobody else before that.
#[cfg(unix)]
fn wait_without_reaping(process: rustix::process::Pid) {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    while matches!(
        waitid(
            WaitId::Pid(process),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ),
        Err(rustix::io::Errno::INTR)
    ) {}
}

/// End `child` and what is left in its process group.
fn end(child: &mut Child) {
    #[cfg(unix)]
    if serves_orders() {
        let group = rustix::process::Pid::from_child(child);
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_are_served_from_the_first_linux_on() {
        for release in ["5.3.0", "5.3-rc1", "5.10.0-21-amd64", "6.0.1", "10.0"] {
            assert!(is_late_enough(release), "{release}");
        }
        for release in ["5.2.21", "4.19.0-9", "2.6.66", "5", "5.", "", "rolling"] {
            assert!(!is_late_enough(release), "{release}");
        }
    }
}
