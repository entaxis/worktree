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
//!
//! What such a process takes from one call has a bound as well: the paths in it have the same
//! [room](Paths) as those one walk of a tree finds, and of the errors the beginning is kept.

use b10x_worktree::{
    GIT_UNAVAILABLE, GIT_WITHOUT_ANSWER, TIME_LIMIT, TREE_PATHS_TOO_LARGE, TreeBounds,
};
use b10x_worktree_domain::Refusal;
use std::io::{Error, ErrorKind, PipeReader, PipeWriter, Read, Result as IoResult, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// What a process that serves orders is held to.
struct Bounds {
    /// The longest a Git call may take.
    limit: Duration,
    /// The largest tree an order reads. Its bound for paths is also that of one listing or one walk.
    largest: TreeBounds,
    /// Where the process puts what Git is to read as a file.
    files: PathBuf,
}

static BOUNDS: OnceLock<Bounds> = OnceLock::new();

/// The most bytes that are kept of what a call writes to its standard error.
const ERRORS: u64 = 64 * 1024;

/// From now on this process serves orders. `limit` is the longest a Git call of it may take, and
/// `largest` bounds the paths it takes from one listing or finds in one walk, and what it reads of
/// the refs of submodules. What it writes for Git to read as a file goes into the directory `files`.
pub(crate) fn serve_orders(
    limit: Duration,
    largest: TreeBounds,
    files: PathBuf,
) -> Result<(), Refusal> {
    let bounds = Bounds {
        limit,
        largest,
        files,
    };
    BOUNDS.set(bounds).map_err(|_| {
        Refusal::new(
            "orders-already-served",
            "this process already has an adapter for orders",
        )
    })
}

/// Where a process that serves orders puts what Git is to read as a file.
pub(crate) fn own_files() -> Option<&'static Path> {
    BOUNDS.get().map(|bounds| bounds.files.as_path())
}

/// The most bytes the files of a tree have together that this process reads.
pub(crate) fn file_bytes() -> u64 {
    BOUNDS
        .get()
        .map_or(u64::MAX, |bounds| bounds.largest.bytes.get())
}

/// Whether this process serves orders.
pub(crate) fn serves_orders() -> bool {
    BOUNDS.get().is_some()
}

/// The room for the paths that one listing or one walk finds.
pub(crate) struct Paths {
    most: u64,
    left: u64,
}

impl Paths {
    pub(crate) fn within(most: u64) -> Self {
        Self { most, left: most }
    }

    /// The room in this process. Where it serves no orders, there is always some left.
    pub(crate) fn of_this_process() -> Self {
        Self::within(
            BOUNDS
                .get()
                .map_or(u64::MAX, |bounds| bounds.largest.path_bytes.get()),
        )
    }

    /// Take the room of a path of `bytes`, or of a part of one.
    pub(crate) fn take(&mut self, bytes: usize) -> Result<(), Refusal> {
        self.left = self.left.checked_sub(bytes as u64).ok_or_else(|| {
            Refusal::new(
                TREE_PATHS_TOO_LARGE,
                format!(
                    "the paths are longer together than the {} bytes the settings allow",
                    self.most
                ),
            )
        })?;
        Ok(())
    }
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

/// The most bytes beside the path in a record of a listing: the ids of two objects, their modes
/// and a state.
const BESIDE_IN_A_RECORD: usize = 160;
/// The same where a listing holds paths and at most their state: two letters and a space before the
/// path, a slash and the end of the record after it.
const BESIDE_A_PATH: usize = 5;

/// Everything a process writes to its standard output, as long as there is [room](Paths) for the
/// paths in it.
pub(crate) fn everything(output: ChildStdout) -> IoResult<Vec<u8>> {
    read(output, BESIDE_IN_A_RECORD)
}

/// The same for a command that lists paths and at most their state, once it succeeded.
pub(crate) fn listing(command: &mut Command) -> Result<Vec<u8>, Refusal> {
    run(command, Input::Nothing, |output| {
        read(output, BESIDE_A_PATH)
    })?
    .success()
}

fn read(mut output: ChildStdout, beside: usize) -> IoResult<Vec<u8>> {
    if serves_orders() {
        return read_records(output, beside, Paths::of_this_process());
    }
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Read `output` to its end, or until its paths have no `room` left. A record ends with a NUL or a
/// line feed. It takes the bytes it has beyond `beside`, and one at least.
fn read_records(mut output: impl Read, beside: usize, mut room: Paths) -> IoResult<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut part = vec![0; 64 * 1024];
    let mut record = 0;
    loop {
        let read = match output.read(&mut part) {
            Ok(0) => return Ok(bytes),
            Ok(read) => &part[..read],
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        for byte in read {
            let ends = matches!(byte, 0 | b'\n');
            if ends || record >= beside {
                room.take(1).map_err(Error::other)?;
            }
            record = if ends { 0 } else { record + 1 };
        }
        bytes.extend_from_slice(read);
    }
}

/// The beginning of what a process writes to its standard error. The rest is read for the process
/// to go on, and dropped.
fn beginning(mut errors: impl Read) -> IoResult<Vec<u8>> {
    let mut bytes = Vec::new();
    errors.by_ref().take(ERRORS).read_to_end(&mut bytes)?;
    std::io::copy(&mut errors, &mut std::io::sink())?;
    Ok(bytes)
}

/// One thing that has to happen before a process has ended.
enum Part<T> {
    Fed(IoResult<()>),
    Taken(IoResult<T>),
    Errors(IoResult<Vec<u8>>),
    Exited,
}

/// The work of one thread beside a process.
type Work<T> = Box<dyn FnOnce() -> Part<T> + Send>;

/// Run `command` to its end, or to its limit. `take` reads its standard output while `input` is
/// written, so that neither pipe fills. A refusal in an error of `take` is the refusal of the call.
pub(crate) fn run<T: Send + 'static>(
    command: &mut Command,
    input: Input,
    take: impl FnOnce(ChildStdout) -> IoResult<T> + Send + 'static,
) -> Result<Ended<T>, Refusal> {
    let limit = BOUNDS.get().map(|bounds| bounds.limit);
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

    let mut parts: Vec<Work<T>> = Vec::new();
    if let (Some(writer), Some(stdin)) = (writer, child.stdin.take()) {
        parts.push(Box::new(move || Part::Fed(writer(stdin))));
    }
    if let Some(stdout) = child.stdout.take() {
        parts.push(Box::new(move || Part::Taken(take(stdout))));
    }
    if let Some(stderr) = child.stderr.take() {
        parts.push(Box::new(move || Part::Errors(beginning(stderr))));
    }
    #[cfg(unix)]
    if until.is_some() {
        let process = rustix::process::Pid::from_child(&child);
        parts.push(Box::new(move || {
            wait_without_reaping(process);
            Part::Exited
        }));
    }
    let mut left = parts.len();
    let receiver = begin(parts).map_err(|error| {
        end(&mut child);
        without(&format!(
            "there is no thread to read or write for it: {error}"
        ))
    })?;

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
        Err(error) => Err(match error.downcast::<Refusal>() {
            // Git may have ended only because nobody read its output any more.
            Ok(refusal) => refusal,
            Err(error) if killed => without(&error.to_string()),
            Err(_) if !status.success() => failed(String::from_utf8_lossy(&errors).trim()),
            Err(error) => failed(&error.to_string()),
        }),
    }
}

/// Give each of `parts` a thread that sends what the part comes to.
fn begin<T: Send + 'static>(parts: Vec<Work<T>>) -> IoResult<Receiver<Part<T>>> {
    let (sender, receiver) = channel();
    for part in parts {
        let sender = sender.clone();
        std::thread::Builder::new().spawn(move || {
            let _ = sender.send(part());
        })?;
    }
    Ok(receiver)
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

    #[test]
    fn a_listing_is_read_as_long_as_its_paths_have_room() {
        let refused = |listing: &mut dyn Read, most| {
            read_records(listing, BESIDE_A_PATH, Paths::within(most))
                .err()
                .map(|error| error.downcast::<Refusal>().unwrap().code)
        };
        // Three bytes for the directory, and one for the record that is no longer than what may
        // stand beside a path.
        let listing = b"?? abc/\0 M b\0";
        assert_eq!(refused(&mut listing.as_slice(), 4), None);
        let above = refused(&mut listing.as_slice(), 3);
        assert_eq!(above.as_deref(), Some(TREE_PATHS_TOO_LARGE));
        // A record without an end is counted too, and an output without one is not read on.
        assert_eq!(refused(&mut [b'x'; 25].as_slice(), 20), None);
        assert!(refused(&mut [b'x'; 25].as_slice(), 19).is_some());
        assert!(refused(&mut std::io::repeat(0), 1000).is_some());
        assert!(refused(&mut std::io::repeat(b'x'), 1000).is_some());
    }

    #[test]
    fn the_beginning_of_the_errors_is_kept() {
        let long = ERRORS + 1000;
        let mut errors = std::io::repeat(b'x').take(long);
        let kept = beginning(&mut errors).unwrap();
        assert_eq!(kept.len() as u64, ERRORS);
        assert_eq!(errors.limit(), 0, "the rest was read");
    }
}
