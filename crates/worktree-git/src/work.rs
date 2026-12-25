//! Commits from the changes of a tree, their join with the base branch, and the file that shows a
//! join, for the orders of a program.
//!
//! A tree is only read. What it holds is copied into a directory of the service first, entry by
//! entry and past no link, and Git makes the commit from that copy with an index of its own. What
//! Git stores of it goes into the repository once nothing refuses it any more. The
//! attributes that decide how a join is made and shown are those of the base's commit.

use crate::beneath::{Beneath, Reach, Room, open_file, unreadable, walk};
use crate::creation::{Orders, settings};
use crate::digest::{hash_reader, hex};
use crate::files;
use crate::process::{self, Input, fed};
use crate::tree::{ManagedTree, git};
use crate::{ProcessGit, path_from_git_bytes};
use b10x_worktree::work::{
    FilesRequest, KEEP_TOO_LARGE, KEEP_TOO_MANY_FILES, KeepRequest, LINK_IN_TREE,
    MERGE_DRIVER_NOT_ALLOWED, NOTHING_TO_KEEP, NewCommit, REF_LOCKED, REPOSITORY_IN_TREE,
    SHOW_FILE_TOO_LARGE, SHOW_TOO_LARGE, ShowRequest, WorkPort,
};
use b10x_worktree::{FILE_NOT_REGULAR, GitPort as _, TreeBounds, without_answer};
use b10x_worktree_domain::{
    CommitId, OrderName, Refusal, ShownFile, StepResult, filter_command_defect,
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeSet, HashSet};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufRead as _, BufReader, BufWriter, Error, ErrorKind, Read, Result as IoResult};
use std::io::{Write as _, copy};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Stdio};
use tempfile::NamedTempFile;

/// The refs that hold the commits of the service, each by the id of its order.
const HELD: &str = "refs/worktree-orders/";
/// The directory of the copies below that of the service.
const COPIES: &str = "keeping";
/// The directory of the keep files Git gets below that of the service.
pub(crate) const KEEP_FILES: &str = "keep-files";
/// The directory of the shown files below that of the service.
const SHOWN: &str = "shown";
/// The first line of a shown file, with the version of its form.
const SHOWN_FORM: &str = "worktree-join/1";
/// What the part of a file starts with in a patch. No other line of a patch starts like this.
const FILE_START: &[u8] = b"diff --git ";
/// The most octets of a patch that are looked at together.
const PIECE: u64 = 65_536;
/// The Git directory of a tree, and of a repository in it.
const GIT_ENTRY: &str = ".git";
/// What a commit is made of is on the disk before an answer names the commit.
const DURABLE: [&str; 2] = ["-c", "core.fsync=committed,loose-object"];
/// An index is one file, and no entry of it stands for a file that is left out of the tree.
pub(crate) const WHOLE_INDEX: [&str; 4] = [
    "-c",
    "core.splitIndex=false",
    "-c",
    "core.sparseCheckout=false",
];

/// The directory of the indexes with which an order looks at the primary checkout.
pub(crate) const LOOKS: &str = "looks";

/// Remove the copies an earlier service left when it was killed.
pub(crate) fn clear_copies(directory: &Path) -> Result<(), Refusal> {
    for copies in [COPIES, KEEP_FILES, LOOKS] {
        remove_directory(&directory.join(copies)).map_err(|error| copy_failed(&error))?;
    }
    Ok(())
}

/// Remove the directory `path` with all it holds, if it stands.
pub(crate) fn remove_directory(path: &Path) -> IoResult<()> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Make the directory `path` for this account alone.
pub(crate) fn private_directory(path: &Path) -> IoResult<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn copy_failed(error: &Error) -> Refusal {
    Refusal::new("tree-copy-failed", error.to_string())
}

/// The refusal of what Git answered when it is not what it was asked for.
pub(crate) fn not_understood(what: &str) -> Refusal {
    Refusal::new("git-output-not-understood", what)
}

/// One command, `git -C <repository>`.
pub(crate) fn git_in(repository: &Path) -> Command {
    let mut command = git();
    command.arg("-C").arg(repository).args(DURABLE);
    command
}

/// The one line Git answered, as a commit's or a tree's id.
pub(crate) fn object_id(line: &[u8]) -> Result<CommitId, Refusal> {
    String::from_utf8(line.trim_ascii_end().to_vec())
        .ok()
        .and_then(CommitId::new)
        .ok_or_else(|| not_understood("Git named no object by its full id"))
}

/// Make `commit` with the files of `tree`. Git takes the message as it is, from its standard input.
pub(crate) fn commit_tree(commit: &NewCommit<'_>, tree: &str) -> Result<CommitId, Refusal> {
    let date = format!("@{} +0000", commit.at);
    let mut command = git_in(commit.repository);
    command
        .args(["-c", "i18n.commitEncoding=UTF-8", "commit-tree"])
        .args(["--no-gpg-sign", tree])
        .args(["-p", commit.parent.as_str()]);
    for (name, value) in [
        ("GIT_AUTHOR_NAME", commit.author.name()),
        ("GIT_AUTHOR_EMAIL", commit.author.email()),
        ("GIT_AUTHOR_DATE", &date),
        ("GIT_COMMITTER_NAME", commit.author.name()),
        ("GIT_COMMITTER_EMAIL", commit.author.email()),
        ("GIT_COMMITTER_DATE", &date),
    ] {
        command.env(name, value);
    }
    let message = fed(commit.message.as_bytes().to_vec());
    object_id(&process::run(&mut command, message, process::everything)?.success()?)
}

/// `objects`, a directory of objects, as an entry of a list in which a colon ends an entry that is
/// not in quotes.
fn alternate(objects: &Path) -> Result<PathBuf, Refusal> {
    let path = objects.as_os_str().as_encoded_bytes();
    if !path.contains(&b':') {
        return Ok(objects.to_path_buf());
    }
    let mut quoted = vec![b'"'];
    for octet in path {
        if matches!(octet, b'"' | b'\\') {
            quoted.push(b'\\');
        }
        quoted.push(*octet);
    }
    quoted.push(b'"');
    path_from_git_bytes(&quoted)
}

/// Whether `name` is a ref that leads to another name. A listing of the refs leaves out one that
/// leads to nothing, and not every Git keeps such a one when the ref is written.
fn leads_to_another(repository: &Path, name: &str) -> Result<bool, Refusal> {
    let mut command = git_in(repository);
    command.args(["symbolic-ref", "--quiet", name]);
    let ended = process::run(&mut command, Input::Nothing, process::everything)?.answered()?;
    // Exit status 1 is Git's answer that it is no such ref, or none at all.
    if ended.status.code() == Some(1) {
        return Ok(false);
    }
    ended.success().map(|_| true)
}

/// The refusal of the ref `name` when a lock file of Git stands beside it. Whether the Git process
/// that made the file still runs, and whose it was, the file does not say, so it stays.
pub(crate) fn ref_lock(repository: &Path, name: &str) -> Result<Option<Refusal>, Refusal> {
    let lock =
        ProcessGit::absolute_git_path(repository, "--git-common-dir")?.join(format!("{name}.lock"));
    Ok(ProcessGit::path_exists(&lock)?
        .then(|| Refusal::new(REF_LOCKED, format!("the file {} stands", lock.display()))))
}

/// The directory of one `keep`, gone when the value is.
struct Copy {
    root: PathBuf,
    /// The objects of the repository, as [`alternate`] names them.
    held: PathBuf,
}

impl Copy {
    fn new(orders: &Orders, id: &OrderName, tree: &ManagedTree) -> Result<Self, Refusal> {
        let copy = Self {
            root: orders.locks.join(COPIES).join(id.as_str()),
            held: alternate(&tree.common_dir().join("objects"))?,
        };
        remove_directory(&copy.root)
            .and_then(|()| private_directory(&copy.files()))
            .and_then(|()| private_directory(&copy.objects()))
            .map_err(|error| copy_failed(&error))?;
        Ok(copy)
    }

    fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    fn objects(&self) -> PathBuf {
        self.root.join("objects")
    }

    /// `command` writing its objects into this copy, and reading those of the repository too.
    fn apart(&self, mut command: Command) -> Command {
        command
            .env("GIT_OBJECT_DIRECTORY", self.objects())
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.held);
        command
    }

    /// `git` in `tree` with the index and the objects of this copy.
    fn git(&self, tree: &ManagedTree) -> Command {
        let mut command = self.apart(tree.git());
        command
            .env("GIT_INDEX_FILE", self.root.join("index"))
            .args(WHOLE_INDEX);
        command
    }

    /// The same with the files of this copy as those of the tree.
    fn git_on_files(&self, tree: &ManagedTree) -> Command {
        let mut command = self.git(tree);
        command
            .arg("-C")
            .arg(self.files())
            .env("GIT_WORK_TREE", self.files());
        command
    }

    /// Put the objects of this copy into `repository`. Git packs them and unpacks the pack there,
    /// so it decides how they stand in either place.
    fn hand_over(&self, repository: &Path) -> Result<(), Refusal> {
        let own = || {
            let mut command = git_in(repository);
            command.env("GIT_OBJECT_DIRECTORY", self.objects());
            command
        };
        let names = ProcessGit::finished(own().args([
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname)",
        ]))?;
        if names.is_empty() {
            return Ok(());
        }
        let path = self.root.join("pack");
        let mut pack = File::create_new(&path).map_err(|error| copy_failed(&error))?;
        let write = move |mut packed: ChildStdout| copy(&mut packed, &mut pack).map(drop);
        let mut command = own();
        command.args(["pack-objects", "-q", "--stdout", "--window=0"]);
        process::run(&mut command, fed(names), write)?.success()?;
        let pack = File::open(&path).map_err(|error| copy_failed(&error))?;
        let mut command = git_in(repository);
        command
            .args(["unpack-objects", "-q"])
            .stdin(Stdio::from(pack));
        process::run(&mut command, Input::Named, process::everything)?
            .success()
            .map(drop)
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = remove_directory(&self.root);
    }
}

/// Copy every file of the tree at `root` that `ignored` does not name into `files`, and return
/// the copied paths with the number of ignored files.
fn copy_files(
    root: &Path,
    files: &Path,
    mut ignored: HashSet<PathBuf>,
    largest: &TreeBounds,
) -> Result<(BTreeSet<PathBuf>, u64), Refusal> {
    let mut copied = BTreeSet::new();
    let mut left_out = 0;
    let mut left = Room::new(root, largest);
    walk(root, Path::new(""), Reach::of_git(), |path, entry| {
        left.entry(path)?;
        let refuse = |code, what: &str| {
            Err(Refusal::new(
                code,
                format!("{}: is {what}", root.join(path).display()),
            ))
        };
        if path == Path::new(GIT_ENTRY) {
            return Ok(false);
        }
        let kind = entry
            .file_type()
            .map_err(|error| unreadable(&root.join(path), &error))?;
        if ignored.contains(path) || path.parent().is_some_and(|above| ignored.contains(above)) {
            if kind.is_dir() {
                ignored.insert(path.to_path_buf());
            } else {
                left_out += 1;
            }
            return Ok(kind.is_dir());
        }
        if entry.file_name() == GIT_ENTRY {
            return refuse(REPOSITORY_IN_TREE, "of a repository in the tree");
        }
        if kind.is_symlink() {
            return refuse(LINK_IN_TREE, "a symbolic link");
        }
        if kind.is_dir() {
            std::fs::create_dir(files.join(path)).map_err(|error| copy_failed(&error))?;
            return Ok(true);
        }
        if !kind.is_file() {
            return refuse(FILE_NOT_REGULAR, "no regular file");
        }
        let length = copy_file(root, path, &files.join(path), left.files())
            .map_err(|error| unreadable(&root.join(path), &error))?;
        left.file(length)?;
        copied.insert(path.to_path_buf());
        Ok(false)
    })?;
    Ok((copied, left_out))
}

/// Copy the file `path` of the tree at `root` to `to`, and at most one byte more than `most`.
fn copy_file(root: &Path, path: &Path, to: &Path, most: u64) -> IoResult<u64> {
    let place = Beneath::entry(root, path)?;
    let from = open_file(place.address())?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let executable = from.metadata()?.permissions().mode() & 0o100;
        options.mode(0o600 | executable);
    }
    copy(
        &mut from.take(most.saturating_add(1)),
        &mut options.open(to)?,
    )
}

/// Refuse an index that holds anything but the files `copied`.
fn require_copied(listing: &[u8], copied: &BTreeSet<PathBuf>) -> Result<(), Refusal> {
    let mut held = BTreeSet::new();
    for entry in listing.split(|octet| *octet == 0).filter(|e| !e.is_empty()) {
        let tab = entry
            .iter()
            .position(|octet| *octet == b'\t')
            .ok_or_else(|| not_understood("Git listed an entry of an index without a path"))?;
        let path = path_from_git_bytes(&entry[tab + 1..])?;
        let (code, what) = match entry.get(..6) {
            Some(b"160000") => (REPOSITORY_IN_TREE, "a submodule"),
            Some(b"120000") => (LINK_IN_TREE, "a symbolic link"),
            _ => {
                held.insert(path);
                continue;
            }
        };
        return Err(Refusal::new(code, format!("{} is {what}", path.display())));
    }
    if held == *copied {
        Ok(())
    } else {
        Err(Refusal::new(
            "kept-files-differ",
            "Git took other files into the index than those that were copied",
        ))
    }
}

/// How many files differ between `from` and `to`, and the ids of the new contents, with `git` as
/// the start of the command.
fn changed(
    mut git: Command,
    from: &CommitId,
    to: &CommitId,
) -> Result<(u64, Vec<String>), Refusal> {
    let listing = ProcessGit::finished(
        git.args(["diff-tree", "-r", "-z", "--raw", "--no-renames"])
            .args([from.as_str(), to.as_str()]),
    )?;
    let mut files = 0;
    let mut contents = Vec::new();
    let mut fields = listing
        .split(|octet| *octet == 0)
        .filter(|field| !field.is_empty());
    while let (Some(change), Some(_path)) = (fields.next(), fields.next()) {
        files += 1;
        let change = String::from_utf8_lossy(change);
        let new = change
            .split(' ')
            .nth(3)
            .ok_or_else(|| not_understood("Git listed a changed file without its content"))?;
        if new.bytes().any(|digit| digit != b'0') {
            contents.push(new.to_owned());
        }
    }
    Ok((files, contents))
}

/// The lengths of `contents` together, with `git` as the start of the command.
fn length_of(mut git: Command, contents: &[String]) -> Result<u64, Refusal> {
    if contents.is_empty() {
        return Ok(0);
    }
    git.args(["cat-file", "--batch-check=%(objectsize)"]);
    let asked = fed((contents.join("\n") + "\n").into_bytes());
    let answered = process::run(&mut git, asked, process::everything)?.success()?;
    let lengths = String::from_utf8_lossy(&answered);
    let mut sum = 0u64;
    let mut count = 0;
    for length in lengths.lines() {
        let length: u64 = length
            .parse()
            .map_err(|_| not_understood("Git gave no length of a content"))?;
        sum = sum.saturating_add(length);
        count += 1;
    }
    if count == contents.len() {
        Ok(sum)
    } else {
        Err(not_understood("Git did not give every length"))
    }
}

impl Orders {
    /// Refuse a merge driver of the repository's settings that is not one of those allowed or
    /// whose command has a defect, and a default driver that is not one of those allowed.
    fn only_merge_drivers(&self, repository: &Path) -> Result<(), Refusal> {
        for (key, value) in settings(&mut git_in(repository), r"^merge\.(default|.*\.driver)$")? {
            let refused = |reason: &str| {
                Err(Refusal::new(
                    MERGE_DRIVER_NOT_ALLOWED,
                    format!("{key} = {value}: {reason}"),
                ))
            };
            let named = key
                .strip_prefix("merge.")
                .and_then(|key| key.strip_suffix(".driver"));
            if !self
                .programs
                .merge_drivers
                .contains(named.unwrap_or(&value))
            {
                return refused("it is not in the list of allowed merge drivers");
            }
            if let Some(defect) = named.and_then(|_| filter_command_defect(&value)) {
                return refused(defect);
            }
        }
        Ok(())
    }
}

/// The first line of the shown file and what it says of the files, from Git's two lists of them.
fn head_of_shown(
    request: &ShowRequest<'_>,
    changes: &[u8],
    counts: &[u8],
    unreadable: &[bool],
) -> Result<String, Refusal> {
    use std::fmt::Write as _;
    let mut parts = unreadable.iter();
    let (changes, counts) = (
        String::from_utf8_lossy(changes),
        String::from_utf8_lossy(counts),
    );
    let mut head = format!(
        "{SHOWN_FORM}\njoin {}\nbase {}\ncommit {}\nfiles {}\n",
        request.id,
        request.base.as_str(),
        request.commit.as_str(),
        changes.lines().count()
    );
    if changes.lines().count() != counts.lines().count() {
        return Err(not_understood("Git listed the changed files in two ways"));
    }
    for (change, count) in changes.lines().zip(counts.lines()) {
        let (facts, path) = change.split_once('\t').unwrap_or_default();
        let facts: Vec<&str> = facts.trim_start_matches(':').split(' ').collect();
        let (Some((lines, counted)), [old, new, _, _, status]) =
            (count.rsplit_once('\t'), facts.as_slice())
        else {
            return Err(not_understood("Git listed a changed file in another form"));
        };
        if counted != path {
            return Err(not_understood("Git listed the changed files in two orders"));
        }
        // Git's patch has two parts for a file that takes the place of a link.
        let own = if *status == "T" { 2 } else { 1 };
        let own: Vec<_> = parts.by_ref().take(own).collect();
        if own.is_empty() {
            return Err(not_understood("Git's patch has fewer files than its list"));
        }
        let part = if own.contains(&&true) || lines == "-\t-" {
            "not-shown"
        } else {
            "text"
        };
        let _ = writeln!(head, "{part} {status} {old} {new} {path}");
    }
    if parts.next().is_some() {
        return Err(not_understood("Git's patch has more files than its list"));
    }
    head.push('\n');
    Ok(head)
}

/// For each file's part of `patch`, whether it is no UTF-8.
fn unreadable_parts(patch: impl Read) -> IoResult<Vec<bool>> {
    let mut patch = BufReader::new(patch);
    let (mut parts, mut piece, mut starts) = (Vec::new(), Vec::new(), true);
    while (&mut patch).take(PIECE).read_until(b'\n', &mut piece)? > 0 {
        if starts && piece.starts_with(FILE_START) {
            parts.push(false);
        }
        starts = piece.ends_with(b"\n");
        match std::str::from_utf8(&piece) {
            // A piece of a long line can end within a character.
            Err(error) if error.error_len().is_none() => drop(piece.drain(..error.valid_up_to())),
            checked => {
                if let (Err(_), Some(part)) = (checked, parts.last_mut()) {
                    *part = true;
                }
                piece.clear();
            }
        }
    }
    Ok(parts)
}

/// What is left of the lines of a part that is not shown.
#[derive(Default)]
struct Unshown {
    /// The names of the file before and after, as far as they were read.
    names: Vec<String>,
}

impl Unshown {
    /// Leave of `line` what Git writes of a file it takes for binary: the lines before the names, one
    /// line with both, and nothing of the change.
    fn shorten(&mut self, line: &mut Vec<u8>) {
        match self.names.len() {
            0 if !line.starts_with(b"--- ") => {}
            read @ (0 | 1) => {
                // A name with a space has a tab behind it here.
                let name = String::from_utf8_lossy(line.get(4..).unwrap_or_default());
                let name = name.trim_end_matches('\n').trim_end_matches('\t');
                self.names.push(name.to_owned());
                line.clear();
                if read == 1 {
                    let names = self.names.join(" and ");
                    line.extend(format!("Binary files {names} differ\n").into_bytes());
                }
            }
            _ => line.clear(),
        }
    }
}

/// Write `head` and `patch` into `file`, unless a file's part or the whole is above its bound. Of the
/// parts that `unreadable` names the change is left out.
fn write_shown(
    file: NamedTempFile,
    head: &str,
    patch: impl Read,
    unreadable: &[bool],
    most: (u64, u64),
) -> IoResult<Result<(NamedTempFile, String, u64), Refusal>> {
    let (file_bytes, bytes) = most;
    let mut patch = BufReader::new(patch);
    let mut writer = BufWriter::new(file);
    let mut hasher = Sha256::new();
    let (mut part, mut whole) = (0u64, 0u64);
    let mut line = head.as_bytes().to_vec();
    let (mut parts, mut unshown, mut starts) = (unreadable.iter(), None, true);
    loop {
        whole = whole.saturating_add(line.len() as u64);
        if whole > bytes {
            return Ok(Err(Refusal::new(
                SHOW_TOO_LARGE,
                format!("the file is longer than the {bytes} bytes the settings allow"),
            )));
        }
        hasher.update(&line);
        writer.write_all(&line)?;
        line.clear();
        // One byte above the bound is enough to see it passed.
        let read = (&mut patch)
            .take(file_bytes.saturating_add(1))
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        if starts && line.starts_with(FILE_START) {
            part = 0;
            unshown = (parts.next() == Some(&true)).then(Unshown::default);
        }
        starts = line.ends_with(b"\n");
        if let Some(unshown) = &mut unshown {
            unshown.shorten(&mut line);
        }
        part = part.saturating_add(line.len() as u64);
        if part > file_bytes {
            return Ok(Err(Refusal::new(
                SHOW_FILE_TOO_LARGE,
                format!("one file's part is longer than the {file_bytes} bytes the settings allow"),
            )));
        }
    }
    let file = writer
        .into_inner()
        .map_err(std::io::IntoInnerError::into_error)?;
    file.as_file().sync_all()?;
    Ok(Ok((file, hex(&hasher.finalize()), whole)))
}

impl WorkPort for ProcessGit {
    fn require_merge_drivers(&self, repository: &Path) -> Result<(), Refusal> {
        self.orders()?.only_merge_drivers(repository)
    }

    fn keep_commit(
        &self,
        request: &KeepRequest<'_>,
        goes_on: &dyn Fn() -> bool,
    ) -> Result<StepResult, Refusal> {
        let commit = &request.commit;
        let tree = ManagedTree::prove(commit.repository, request.tree)?;
        let copy = Copy::new(self.orders()?, request.id, &tree)?;
        Self::finished(copy.git(&tree).args(["read-tree", request.start.as_str()]))?;
        let ignored = process::listing(copy.git(&tree).args([
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ]))?;
        let ignored = ignored
            .split(|octet| *octet == 0)
            .filter(|path| !path.is_empty())
            .map(|path| path_from_git_bytes(path.strip_suffix(b"/").unwrap_or(path)))
            .collect::<Result<_, _>>()?;
        let (copied, ignored) = copy_files(tree.path(), &copy.files(), ignored, request.largest)?;
        Self::finished(copy.git_on_files(&tree).args([
            "-c",
            "core.safecrlf=false",
            "-c",
            "add.ignoreErrors=false",
            "add",
            "--all",
        ]))?;
        let held = Self::finished(copy.git(&tree).args(["ls-files", "-z", "--stage"]))?;
        require_copied(&held, &copied)?;
        let files = object_id(&Self::finished(copy.git(&tree).arg("write-tree"))?)?;

        let look = || copy.apart(git_in(commit.repository));
        let (count, contents) = changed(look(), commit.parent, &files)?;
        if count == 0 {
            return Err(Refusal::new(
                NOTHING_TO_KEEP,
                "the tree holds what the parent of its commits holds",
            ));
        }
        if count > request.files {
            return Err(Refusal::new(
                KEEP_TOO_MANY_FILES,
                format!(
                    "{count} files changed, and the settings allow {}",
                    request.files
                ),
            ));
        }
        let length = length_of(look(), &contents)?;
        if length > request.bytes {
            return Err(Refusal::new(
                KEEP_TOO_LARGE,
                format!(
                    "the changed files have {length} bytes, and the settings allow {}",
                    request.bytes
                ),
            ));
        }
        if !goes_on() {
            return Err(Refusal::new(
                "keep-given-up",
                "the caller gave the commit up before it was made",
            ));
        }
        copy.hand_over(commit.repository)?;
        Ok(StepResult {
            commit: commit_tree(commit, files.as_str())?,
            conflict: false,
            ignored: Some(ignored),
        })
    }

    fn join_commits(
        &self,
        commit: &NewCommit<'_>,
        taken: &CommitId,
    ) -> Result<StepResult, Refusal> {
        let mut command = git_in(commit.repository);
        command
            .arg(format!("--attr-source={}", commit.parent.as_str()))
            .args(["-c", "merge.renormalize=false"])
            .args(["-c", "merge.conflictStyle=merge"])
            .args(["merge-tree", "--write-tree", "-z"])
            .args(["--name-only", "--no-messages"])
            .args([commit.parent.as_str(), taken.as_str()]);
        let ended = process::run(&mut command, Input::Nothing, process::everything)?.answered()?;
        let conflict = match ended.status.code() {
            Some(0) => false,
            Some(1) => true,
            _ => {
                return Err(Refusal::new(
                    "git-command-failed",
                    String::from_utf8_lossy(&ended.errors).trim().to_owned(),
                ));
            }
        };
        let files = ended.taken.split(|octet| *octet == 0).next();
        Ok(StepResult {
            commit: commit_tree(commit, object_id(files.unwrap_or_default())?.as_str())?,
            conflict,
            ignored: None,
        })
    }

    fn hold_commit(
        &self,
        repository: &Path,
        id: &OrderName,
        commit: &CommitId,
    ) -> Result<bool, Refusal> {
        match self.resolve_revision(repository, commit.as_str()) {
            Err(refusal) if refusal.code == "revision-not-found" => return Ok(false),
            looked => looked?,
        };
        let name = format!("{HELD}{id}");
        if leads_to_another(repository, &name)? {
            return Err(Refusal::new(
                "held-commit-differs",
                format!("{name} leads to another ref"),
            ));
        }
        let listed = Self::finished(git_in(repository).args([
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &name,
        ]))?;
        // Git lists what stands below the name too.
        let own = format!("{name} ");
        let holds = listed
            .split(|byte| *byte == b'\n')
            .find_map(|line| line.strip_prefix(own.as_bytes()));
        let Some(holds) = holds else {
            // Only where no ref of the name stands, and never through one that came meanwhile.
            let nothing = "0".repeat(commit.as_str().len());
            let written = Self::finished(git_in(repository).args([
                "update-ref",
                "--no-deref",
                &name,
                commit.as_str(),
                &nothing,
            ]));
            return match written {
                Ok(_) => Ok(true),
                Err(refusal) if without_answer(&refusal) => Err(refusal),
                Err(refusal) => Err(ref_lock(repository, &name)?.unwrap_or(refusal)),
            };
        };
        if object_id(holds)? == *commit {
            return Ok(true);
        }
        Err(Refusal::new(
            "held-commit-differs",
            format!("{name} holds another commit than the one of its order"),
        ))
    }

    fn held_commits(&self, repository: &Path) -> Result<BTreeSet<String>, Refusal> {
        let names =
            Self::finished(git_in(repository).args(["for-each-ref", "--format=%(refname)", HELD]))?;
        Ok(String::from_utf8_lossy(&names)
            .lines()
            .filter_map(|name| name.strip_prefix(HELD))
            .map(str::to_owned)
            .collect())
    }

    fn write_show(&self, request: &ShowRequest<'_>) -> Result<ShownFile, Refusal> {
        let failed = |error: Error| Refusal::new("shown-file-not-written", error.to_string());
        let directory = self.orders()?.locks.join(SHOWN);
        private_directory(&directory).map_err(failed)?;
        let path = directory.join(request.id.as_str());
        if let Some(first) = request.first
            && open_file(&path)
                .and_then(hash_reader)
                .is_ok_and(|(sha256, length)| {
                    (sha256, length) == (first.sha256.clone(), first.length)
                })
        {
            return Ok(first.clone());
        }
        let look = |options: &[&str]| {
            let mut command = git_in(request.repository);
            command
                .arg(format!("--attr-source={}", request.base.as_str()))
                .args(["-c", "core.quotePath=true"])
                .args(["-c", "diff.suppressBlankEmpty=false"])
                .args(["-c", "diff.indentHeuristic=true"])
                .args(["-c", "core.bigFileThreshold=512m"])
                .args(["diff-tree", "-r", "--no-renames", "--no-ext-diff"])
                .args(["--no-textconv", "--submodule=short"])
                .args(options)
                .args([request.base.as_str(), request.commit.as_str()]);
            command
        };
        let changes = Self::finished(&mut look(&["--raw", "--no-abbrev"]))?;
        let counts = Self::finished(&mut look(&["--numstat"]))?;
        let whole = ["-p", "-U3", "--full-index"];
        let unreadable =
            process::run(&mut look(&whole), Input::Nothing, unreadable_parts)?.success()?;
        let head = head_of_shown(request, &changes, &counts, &unreadable)?;
        // Git's own file, which only this account may read, takes its place once it is whole.
        let file = NamedTempFile::new_in(&directory).map_err(failed)?;
        let most = (request.file_bytes, request.bytes);
        let (file, sha256, length) =
            process::run(&mut look(&whole), Input::Nothing, move |patch| {
                write_shown(file, &head, patch, &unreadable, most)
            })?
            .taken()?;
        let shown = ShownFile {
            path,
            length,
            sha256,
        };
        if request.first.is_some_and(|first| *first != shown) {
            return Err(Refusal::new(
                "shown-file-differs",
                "Git shows the join in other bytes than for the first answer",
            ));
        }
        file.persist(&shown.path)
            .map_err(|error| failed(error.error))?;
        Ok(shown)
    }

    fn write_files(&self, request: &FilesRequest<'_>) -> Result<ShownFile, Refusal> {
        let failed = |error: Error| Refusal::new("shown-file-not-written", error.to_string());
        let directory = self.orders()?.locks.join(SHOWN);
        let (whole, sha256) = files::whole(request)?;
        private_directory(&directory).map_err(failed)?;
        let mut file = NamedTempFile::new_in(&directory).map_err(failed)?;
        file.write_all(whole.as_bytes()).map_err(failed)?;
        file.as_file().sync_all().map_err(failed)?;
        let path = directory.join(request.id.as_str());
        file.persist(&path).map_err(|error| failed(error.error))?;
        Ok(ShownFile {
            path,
            length: whole.len() as u64,
            sha256,
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shown(patch: &[u8], most: (u64, u64)) -> Result<String, String> {
        let root = tempfile::tempdir().unwrap();
        let file = NamedTempFile::new_in(root.path()).unwrap();
        let unreadable = unreadable_parts(patch).unwrap();
        match write_shown(file, "head\n", patch, &unreadable, most).unwrap() {
            Ok((file, sha256, length)) => {
                let written = std::fs::read(file.path()).unwrap();
                assert_eq!(hash_reader(written.as_slice()).unwrap(), (sha256, length));
                Ok(String::from_utf8(written).unwrap())
            }
            Err(refusal) => Err(refusal.code),
        }
    }

    #[test]
    fn a_colon_does_not_end_the_name_of_a_directory() {
        let named = |path: &str| alternate(Path::new(path)).unwrap();
        assert_eq!(named(r#"/a"\b"#), Path::new(r#"/a"\b"#));
        assert_eq!(named(r#"/a:"\b"#), Path::new(r#""/a:\"\\b""#));
    }

    #[test]
    fn each_file_and_the_whole_have_a_bound() {
        let patch = b"diff --git a/a b/a\n+one\ndiff --git a/b b/b\n+diff --git x\n";
        let (first, second) = (24, 33);
        let whole = 5 + first + second;
        let written = format!("head\n{}", String::from_utf8_lossy(patch));
        assert_eq!(whole, written.len() as u64);
        assert_eq!(shown(patch, (second, whole)), Ok(written));
        let refused = |most| shown(patch, most).unwrap_err();
        assert_eq!(refused((second - 1, whole)), SHOW_FILE_TOO_LARGE);
        assert_eq!(refused((second, whole - 1)), SHOW_TOO_LARGE);
        assert_eq!(refused((3, 4)), SHOW_TOO_LARGE, "the head counts");
        assert_eq!(shown(b"", (1, 5)), Ok("head\n".into()));
    }

    /// A line is read in pieces when it is long, and what stands in the middle of one is no start.
    #[test]
    fn a_part_that_is_no_utf_8_is_left_out() {
        let start = "diff --git ";
        let piece = usize::try_from(PIECE).unwrap();
        // One octet before the first character lets the end of the piece fall into another.
        let text = format!(
            "{start}a/a b/a\n--- a/a\n+++ b/a\n+{}\n",
            "\u{e9}".repeat(piece)
        );
        let mut patch = text.clone().into_bytes();
        patch.extend(format!("{start}a/b b/b\n--- a/b\t\n+++ b/b\t\n+").into_bytes());
        patch.extend(b"x".repeat(piece - 1));
        patch.extend(format!("{start}\n").into_bytes());
        patch.extend(b"+\xe9\n");
        let last = format!("{start}a/c b/c\n--- a/c\n+++ b/c\n+c\n");
        patch.extend(last.as_bytes());
        assert_eq!(unreadable_parts(&*patch).unwrap(), [false, true, false]);
        let binary = format!("{start}a/b b/b\nBinary files a/b and b/b differ\n");
        let written = format!("head\n{text}{binary}{last}");
        let most = (text.len() as u64, written.len() as u64);
        assert_eq!(shown(&patch, most), Ok(written));
        assert_eq!(
            shown(&patch, (most.0 - 1, most.1)).unwrap_err(),
            SHOW_FILE_TOO_LARGE
        );
        assert_eq!(
            shown(&patch, (most.0, most.1 - 1)).unwrap_err(),
            SHOW_TOO_LARGE
        );
    }
}
