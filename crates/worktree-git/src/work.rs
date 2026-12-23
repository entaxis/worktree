//! Commits from the changes of a tree, their join with the base branch, and the file that shows a
//! join, for the orders of a program.
//!
//! A tree is only read. What it holds is copied into a directory of the service first, entry by
//! entry and past no link, and Git makes the commit from that copy with an index of its own. The
//! attributes that decide how a join is made and shown are those of the base's commit.

use crate::beneath::{Beneath, open_file, unreadable, walk};
use crate::creation::{Orders, settings};
use crate::digest::{hash_reader, hex};
use crate::process::{self, Input, fed};
use crate::tree::{ManagedTree, git};
use crate::{ProcessGit, path_from_git_bytes};
use b10x_worktree::work::{
    KEEP_TOO_LARGE, KEEP_TOO_MANY_FILES, KeepRequest, LINK_IN_TREE, MERGE_DRIVER_NOT_ALLOWED,
    NOTHING_TO_KEEP, NewCommit, REPOSITORY_IN_TREE, SHOW_FILE_TOO_LARGE, SHOW_TOO_LARGE,
    ShowRequest, WorkPort,
};
use b10x_worktree::{FILE_NOT_REGULAR, GitPort as _, TREE_TOO_LARGE};
use b10x_worktree_domain::{
    CommitId, OrderName, Refusal, ShownFile, StepResult, filter_command_defect,
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeSet, HashSet};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{BufRead as _, BufReader, BufWriter, Error, ErrorKind, Read, Result as IoResult};
use std::io::{Write as _, copy};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::NamedTempFile;

/// The refs that hold the commits of the service, each by the id of its order.
const HELD: &str = "refs/worktree-orders/";
/// The directory of the copies below that of the service.
const COPIES: &str = "keeping";
/// The directory of the shown files below that of the service.
const SHOWN: &str = "shown";
/// The first line of a shown file, with the version of its form.
const SHOWN_FORM: &str = "worktree-join/1";
/// What the part of a file starts with in a patch. No other line of a patch starts like this.
const FILE_START: &[u8] = b"diff --git ";
/// The Git directory of a tree, and of a repository in it.
const GIT_ENTRY: &str = ".git";
/// What a commit is made of is on the disk before an answer names the commit.
const DURABLE: [&str; 2] = ["-c", "core.fsync=committed,loose-object"];
/// An index is one file, and no entry of it stands for a file that is left out of the tree.
const WHOLE_INDEX: [&str; 4] = [
    "-c",
    "core.splitIndex=false",
    "-c",
    "core.sparseCheckout=false",
];

/// Remove the copies an earlier service left when it was killed.
pub(crate) fn clear_copies(directory: &Path) -> Result<(), Refusal> {
    remove_directory(&directory.join(COPIES)).map_err(|error| copy_failed(&error))
}

fn remove_directory(path: &Path) -> IoResult<()> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Make the directory `path` for this account alone.
fn private_directory(path: &Path) -> IoResult<()> {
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
fn not_understood(what: &str) -> Refusal {
    Refusal::new("git-output-not-understood", what)
}

/// One command, `git -C <repository>`.
fn git_in(repository: &Path) -> Command {
    let mut command = git();
    command.arg("-C").arg(repository).args(DURABLE);
    command
}

/// The one line Git answered, as a commit's or a tree's id.
fn object_id(line: &[u8]) -> Result<CommitId, Refusal> {
    String::from_utf8(line.trim_ascii_end().to_vec())
        .ok()
        .and_then(CommitId::new)
        .ok_or_else(|| not_understood("Git named no object by its full id"))
}

/// Make `commit` with the files of `tree`.
fn commit_tree(commit: &NewCommit<'_>, tree: &CommitId) -> Result<CommitId, Refusal> {
    let date = format!("@{} +0000", commit.at);
    let mut command = git_in(commit.repository);
    command
        .args(["-c", "i18n.commitEncoding=UTF-8", "commit-tree"])
        .args([tree.as_str(), "-p", commit.parent.as_str()]);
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

/// The directory of one `keep`, gone when the value is.
struct Copy {
    root: PathBuf,
}

impl Copy {
    fn new(orders: &Orders, id: &OrderName) -> IoResult<Self> {
        let root = orders.locks.join(COPIES).join(id.as_str());
        remove_directory(&root)?;
        let copy = Self { root };
        private_directory(&copy.files())?;
        Ok(copy)
    }

    fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    /// `git` in `tree` with the index of this copy.
    fn git(&self, tree: &ManagedTree) -> Command {
        let mut command = tree.git();
        command
            .env("GIT_INDEX_FILE", self.root.join("index"))
            .args(DURABLE)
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
    largest: u64,
) -> Result<(BTreeSet<PathBuf>, u64), Refusal> {
    let mut copied = BTreeSet::new();
    let (mut left_out, mut left) = (0, largest);
    let extent = walk(root, Path::new(""), |path, entry| {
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
        let length = copy_file(root, path, &files.join(path), left)
            .map_err(|error| unreadable(&root.join(path), &error))?;
        left = left.checked_sub(length).ok_or_else(|| {
            Refusal::new(
                TREE_TOO_LARGE,
                format!(
                    "{}: its files are larger together than the {largest} bytes the settings allow",
                    root.display()
                ),
            )
        })?;
        copied.insert(path.to_path_buf());
        Ok(false)
    })?;
    extent.require_within_git(root)?;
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

/// How many files differ between `from` and `to`, and the ids of the new contents.
fn changed(
    repository: &Path,
    from: &CommitId,
    to: &CommitId,
) -> Result<(u64, Vec<String>), Refusal> {
    let listing = ProcessGit::finished(
        git_in(repository)
            .args(["diff-tree", "-r", "-z", "--raw", "--no-renames"])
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

/// The lengths of `contents` together.
fn length_of(repository: &Path, contents: &[String]) -> Result<u64, Refusal> {
    if contents.is_empty() {
        return Ok(0);
    }
    let mut command = git_in(repository);
    command.args(["cat-file", "--batch-check=%(objectsize)"]);
    let asked = fed((contents.join("\n") + "\n").into_bytes());
    let answered = process::run(&mut command, asked, process::everything)?.success()?;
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
) -> Result<String, Refusal> {
    use std::fmt::Write as _;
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
        let part = if lines == "-\t-" { "not-shown" } else { "text" };
        let _ = writeln!(head, "{part} {status} {old} {new} {path}");
    }
    head.push('\n');
    Ok(head)
}

/// Write `head` and `patch` into `file`, unless a file's part or the whole is above its bound.
fn write_shown(
    file: NamedTempFile,
    head: &str,
    patch: impl Read,
    most: (u64, u64),
) -> IoResult<Result<(NamedTempFile, String, u64), Refusal>> {
    let (file_bytes, bytes) = most;
    let mut patch = BufReader::new(patch);
    let mut writer = BufWriter::new(file);
    let mut hasher = Sha256::new();
    let (mut part, mut whole) = (0u64, 0u64);
    let mut line = head.as_bytes().to_vec();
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
        if line.starts_with(FILE_START) {
            part = 0;
        }
        part = part.saturating_add(read as u64);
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

    fn keep_commit(&self, request: &KeepRequest<'_>) -> Result<StepResult, Refusal> {
        let commit = &request.commit;
        let tree = ManagedTree::prove(commit.repository, request.tree)?;
        let copy = Copy::new(self.orders()?, request.id).map_err(|error| copy_failed(&error))?;
        Self::finished(copy.git(&tree).args(["read-tree", request.start.as_str()]))?;
        let ignored = Self::finished(copy.git(&tree).args([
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
        let (copied, ignored) =
            copy_files(tree.path(), &copy.files(), ignored, request.tree_bytes)?;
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

        let (count, contents) = changed(commit.repository, commit.parent, &files)?;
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
        let length = length_of(commit.repository, &contents)?;
        if length > request.bytes {
            return Err(Refusal::new(
                KEEP_TOO_LARGE,
                format!(
                    "the changed files have {length} bytes, and the settings allow {}",
                    request.bytes
                ),
            ));
        }
        Ok(StepResult {
            commit: commit_tree(commit, &files)?,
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
            commit: commit_tree(commit, &object_id(files.unwrap_or_default())?)?,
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
        let holds = Self::finished(git_in(repository).args([
            "for-each-ref",
            "--format=%(objectname)",
            &name,
        ]))?;
        if holds.is_empty() {
            // Only where no ref of the name stands.
            let nothing = "0".repeat(commit.as_str().len());
            Self::finished(git_in(repository).args([
                "update-ref",
                &name,
                commit.as_str(),
                &nothing,
            ]))?;
            return Ok(true);
        }
        if object_id(&holds)? == *commit {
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
                .args(["diff-tree", "-r", "--no-renames", "--no-ext-diff"])
                .args(["--no-textconv", "--submodule=short"])
                .args(options)
                .args([request.base.as_str(), request.commit.as_str()]);
            command
        };
        let changes = Self::finished(&mut look(&["--raw", "--no-abbrev"]))?;
        let counts = Self::finished(&mut look(&["--numstat"]))?;
        let head = head_of_shown(request, &changes, &counts)?;
        // Git's own file, which only this account may read, takes its place once it is whole.
        let file = NamedTempFile::new_in(&directory).map_err(failed)?;
        let most = (request.file_bytes, request.bytes);
        let (file, sha256, length) = process::run(
            &mut look(&["-p", "-U3", "--full-index"]),
            Input::Nothing,
            move |patch| write_shown(file, &head, patch, most),
        )?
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
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shown(patch: &[u8], most: (u64, u64)) -> Result<String, String> {
        let root = tempfile::tempdir().unwrap();
        let file = NamedTempFile::new_in(root.path()).unwrap();
        match write_shown(file, "head\n", patch, most).unwrap() {
            Ok((file, sha256, length)) => {
                let written = std::fs::read(file.path()).unwrap();
                assert_eq!(hash_reader(written.as_slice()).unwrap(), (sha256, length));
                Ok(String::from_utf8(written).unwrap())
            }
            Err(refusal) => Err(refusal.code),
        }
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
}
