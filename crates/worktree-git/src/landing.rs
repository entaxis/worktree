//! Moving the base branch to a commit, and the files of the primary checkout with it.
//!
//! The files come first and the branch last, as in a fast-forward merge of Git's own, so the branch
//! never has to go back. From the first look at the files to the last step the service holds the lock
//! Git itself takes on an index, the file `index.lock`, with a line in it that names the order: no
//! Git command of somebody else changes the index, commits or switches meanwhile, and after a kill
//! the same order knows its own lock again and what it may find. What the refs and the two commits
//! say is looked at before, so a refusal that needs no lock keeps nobody from working, and the refs
//! are looked at again under it.
//!
//! Git writes the files, with an index of the service beside the one of the checkout. It looks at
//! nothing Git ignores, so what stands in the way is looked for here first. When the files or the
//! branch cannot be brought to the commit, only what the service wrote is taken back: a file that
//! holds the beginning of what the commit has there, or all of it. Everything else is somebody's.

use crate::beneath::{Beneath, Reach, open_file, unreadable, walk};
use crate::creation::CreationLock;
use crate::process::{self, Input, fed};
use crate::work::{
    WHOLE_INDEX, commit_tree, git_in, not_understood, object_id, private_directory, ref_lock,
    remove_directory,
};
use crate::{ProcessGit, path_from_git_bytes};
use b10x_worktree::land::{
    BASE_IN_OTHER_TREE, BASE_MOVED, CHECKOUT_LOCKED, FILE_IN_THE_WAY, LAND_BASE_NOT_A_BRANCH,
    LANDING_FILES_FAILED, LandPort, LandRequest,
};
use b10x_worktree::without_answer;
use b10x_worktree::work::{LINK_IN_TREE, NewCommit, REPOSITORY_IN_TREE};
use b10x_worktree_domain::{CommitId, Refusal};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{File, FileType};
use std::io::{
    BufRead as _, BufReader, Error, ErrorKind, Read as _, Result as IoResult, Write as _,
};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The directory of the service beside the index of the checkout, while an order holds its lock.
const WORK: &str = "worktree-land";
/// The index of a checkout, the lock on it and the lock on what is checked out.
const INDEX: &str = "index";
const INDEX_LOCK: &str = "index.lock";
const HEAD_LOCK: &str = "HEAD.lock";
/// The branch and the index are on the disk as well before an answer says so.
const DURABLE_MOVE: [&str; 2] = ["-c", "core.fsync=committed,loose-object,reference,index"];
/// The longest lock file that is read. One of the service is much shorter.
const LOCK_LIMIT: u64 = 4096;

fn failed(path: &Path, error: &Error) -> Refusal {
    Refusal::new(LANDING_FILES_FAILED, format!("{}: {error}", path.display()))
}

fn in_the_way(path: &Path, what: &str) -> Refusal {
    Refusal::new(FILE_IN_THE_WAY, format!("{}: {what}", path.display()))
}

/// What a commit has at a path: a mode and the id of a content, as Git writes them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    mode: String,
    content: String,
}

/// A path at which the two commits differ.
#[derive(Debug)]
struct Change {
    path: PathBuf,
    old: Option<Entry>,
    new: Option<Entry>,
}

/// What differs between the commits of `request`. The new files are files, whatever else a tree of
/// Git can hold.
fn changes(request: &LandRequest<'_>) -> Result<Vec<Change>, Refusal> {
    let mut command = git_in(request.repository);
    command
        .args(["diff-tree", "-r", "-z", "--raw", "--no-abbrev"])
        .args(["--no-renames", request.from.as_str(), request.to.as_str()]);
    let listing = ProcessGit::finished(&mut command)?;
    let mut fields = listing
        .split(|octet| *octet == 0)
        .filter(|field| !field.is_empty());
    let mut changes = Vec::new();
    while let (Some(facts), Some(path)) = (fields.next(), fields.next()) {
        let facts = String::from_utf8_lossy(facts);
        let facts: Vec<&str> = facts.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, old, new, _] = facts.as_slice() else {
            return Err(not_understood("Git listed a changed file in another form"));
        };
        let path = path_from_git_bytes(path)?;
        let refused =
            |code, what: &str| Err(Refusal::new(code, format!("{} is {what}", path.display())));
        match (*old_mode, *new_mode) {
            ("160000", _) | (_, "160000") => return refused(REPOSITORY_IN_TREE, "a submodule"),
            (_, "120000") => return refused(LINK_IN_TREE, "a symbolic link"),
            (_, "000000" | "100644" | "100755") => {}
            _ => return Err(not_understood("Git listed a file with another mode")),
        }
        let entry = |mode: &str, content: &str| {
            (mode != "000000").then(|| Entry {
                mode: mode.to_owned(),
                content: content.to_owned(),
            })
        };
        changes.push(Change {
            old: entry(old_mode, old),
            new: entry(new_mode, new),
            path,
        });
    }
    Ok(changes)
}

/// The commit the branch `name` is at, when there is one.
fn tip(repository: &Path, name: &str) -> Result<Option<CommitId>, Refusal> {
    let mut command = git_in(repository);
    command.args([
        "for-each-ref",
        "--format=%(refname) %(objectname) %(symref)",
        name,
    ]);
    let listed = ProcessGit::finished(&mut command)?;
    // Git lists what stands below the name too.
    let own = format!("{name} ");
    let Some(line) = listed
        .split(|octet| *octet == b'\n')
        .find_map(|line| line.strip_prefix(own.as_bytes()))
    else {
        return Ok(None);
    };
    let ends = line.iter().position(|octet| *octet == b' ');
    let (commit, leads_to) = line.split_at(ends.unwrap_or(line.len()));
    if !leads_to.trim_ascii().is_empty() {
        return Err(Refusal::new(
            LAND_BASE_NOT_A_BRANCH,
            format!("{name} leads to another ref"),
        ));
    }
    object_id(commit).map(Some)
}

/// What stands at `path` below `root`, reached past no link: nothing, or an entry of a kind.
fn standing(root: &Path, path: &Path) -> Result<Option<FileType>, Refusal> {
    let looked = Beneath::entry(root, path)
        .and_then(|place| std::fs::symlink_metadata(place.address()))
        .map(|found| found.file_type());
    match looked {
        Ok(kind) => Ok(Some(kind)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable(&root.join(path), &error)),
    }
}

/// Refuse what stands where the new file `path` is to be written, or on the way to it, once the
/// files `gone` are not there any more. An empty directory is nothing.
fn require_free(root: &Path, path: &Path, gone: &HashSet<&Path>) -> Result<(), Refusal> {
    let mut above: Vec<&Path> = path.ancestors().skip(1).collect();
    // The last of them is the root, an empty path.
    above.pop();
    for directory in above.into_iter().rev() {
        match standing(root, directory)? {
            None => return Ok(()),
            Some(kind) if kind.is_dir() => {}
            Some(_) if gone.contains(directory) => return Ok(()),
            Some(_) => return Err(in_the_way(&root.join(directory), "is no directory")),
        }
    }
    match standing(root, path)? {
        None => Ok(()),
        Some(kind) if kind.is_dir() => walk(root, path, Reach::ANYWHERE, |inner, entry| {
            let kind = entry
                .file_type()
                .map_err(|error| unreadable(&root.join(inner), &error))?;
            if kind.is_dir() || gone.contains(inner) {
                return Ok(kind.is_dir());
            }
            Err(in_the_way(&root.join(inner), "is of no commit"))
        }),
        Some(_) => Err(in_the_way(&root.join(path), "is of no commit")),
    }
}

/// Whether `file` holds the beginning of what `whole` holds, or all of it.
fn begins(file: File, whole: File) -> IoResult<bool> {
    let (mut file, mut whole) = (BufReader::new(file), BufReader::new(whole));
    loop {
        let (part, expected) = (file.fill_buf()?, whole.fill_buf()?);
        if part.is_empty() {
            return Ok(true);
        }
        let length = part.len().min(expected.len());
        if length == 0 || part[..length] != expected[..length] {
            return Ok(false);
        }
        file.consume(length);
        whole.consume(length);
    }
}

/// Copy an index to `to`, with its time: whether a file changed since an index was written, Git
/// tells by that time too.
fn copy_index(from: &Path, to: &Path) -> IoResult<()> {
    let time = std::fs::metadata(from)?.modified()?;
    std::fs::copy(from, to)?;
    File::options().write(true).open(to)?.set_modified(time)
}

/// Git's lock on the index of the checkout, held by one order.
struct IndexLock {
    git_dir: PathBuf,
    /// The line that names the order.
    order: String,
    /// The file it is written in before it stands as the lock.
    beside: PathBuf,
    /// Whether files of the checkout may have been written under it. Then it outlives this value.
    written: bool,
}

/// What the lock of `order` holds once files may have been written.
fn with_files(order: &str) -> String {
    format!("{order}files are being written\n")
}

impl IndexLock {
    /// The lock of `request`, of which nothing is known yet: dropping it takes nothing away.
    fn of(git_dir: &Path, request: &LandRequest<'_>) -> Self {
        Self {
            git_dir: git_dir.to_path_buf(),
            order: format!("worktree land {}\n", request.id),
            beside: git_dir.join(format!("{WORK}.{}", request.id)),
            written: true,
        }
    }

    /// The lock an earlier try for `request` left, when it stands.
    fn left(git_dir: &Path, request: &LandRequest<'_>) -> Result<Option<Self>, Refusal> {
        let mut lock = Self::of(git_dir, request);
        // One that a kill left can be the lock itself by another name.
        if let Err(error) = std::fs::remove_file(&lock.beside)
            && error.kind() != ErrorKind::NotFound
        {
            return Err(failed(&lock.beside, &error));
        }
        let mut held = String::new();
        let read = open_file(&lock.path())
            .and_then(|file| file.take(LOCK_LIMIT).read_to_string(&mut held));
        let written = held == with_files(&lock.order);
        if read.is_err() || !(written || held == lock.order) {
            return Ok(None);
        }
        lock.written = written;
        Ok(Some(lock))
    }

    /// Take the lock for `request`, of which no earlier try left one.
    fn take(git_dir: &Path, request: &LandRequest<'_>) -> Result<Self, Refusal> {
        let mut lock = Self::of(git_dir, request);
        let path = lock.path();
        let placed = lock.write(&lock.order).and_then(|()| {
            let placed = std::fs::hard_link(&lock.beside, &path);
            std::fs::remove_file(&lock.beside)?;
            placed
        });
        match placed {
            Ok(()) => {
                lock.written = false;
                Ok(lock)
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(Refusal::new(
                CHECKOUT_LOCKED,
                format!("the file {} stands", path.display()),
            )),
            Err(error) => Err(failed(&path, &error)),
        }
    }

    fn path(&self) -> PathBuf {
        self.git_dir.join(INDEX_LOCK)
    }

    fn write(&self, line: &str) -> IoResult<()> {
        let mut file = File::create_new(&self.beside)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()
    }

    /// Say in the lock that files are written from now on.
    fn begin_files(&mut self) -> Result<(), Refusal> {
        self.write(&with_files(&self.order))
            .and_then(|()| std::fs::rename(&self.beside, self.path()))
            .map_err(|error| failed(&self.path(), &error))?;
        self.written = true;
        Ok(())
    }

    /// Give the index back to everybody.
    fn release(&mut self) -> Result<(), Refusal> {
        // Until it is gone, a later try finds the lock and comes here again.
        self.written = true;
        remove_directory(&self.git_dir.join(WORK))
            .and_then(|()| std::fs::remove_file(self.path()))
            .map_err(|error| failed(&self.path(), &error))
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        if !self.written {
            let _ = self.release();
        }
    }
}

/// Where the branch of an order is that can go on.
enum Place {
    /// It holds the commit already.
    Moved,
    /// The primary checkout has it checked out.
    Here,
    /// No checkout has it.
    Nowhere,
}

/// One order's work in the primary checkout.
struct Landing<'a> {
    request: &'a LandRequest<'a>,
    /// The Git directory of the checkout, and so of the repository.
    git_dir: PathBuf,
    /// Held by every Git process that writes in the checkout or in a ref.
    running: &'a CreationLock,
}

impl Landing<'_> {
    fn root(&self) -> &Path {
        self.request.repository
    }

    /// The file or the directory `name` of the service beside the index.
    fn work(&self, name: &str) -> PathBuf {
        self.git_dir.join(WORK).join(name)
    }

    /// `git` in the checkout with the index `name` of the service, and the attributes of `commit`.
    fn git_on(&self, name: &str, commit: &CommitId) -> Command {
        let mut command = git_in(self.root());
        command
            .env("GIT_INDEX_FILE", self.work(name))
            .args(DURABLE_MOVE)
            .args(["-c", "core.splitIndex=false"])
            .arg(format!("--attr-source={}", commit.as_str()));
        command
    }

    fn tip(&self) -> Result<Option<CommitId>, Refusal> {
        tip(self.root(), self.request.branch)
    }

    fn moved(&self) -> Refusal {
        Refusal::new(
            BASE_MOVED,
            format!(
                "{} is not at {}",
                self.request.branch,
                self.request.from.as_str()
            ),
        )
    }

    /// Whether the branch, which is at `at`, holds the commit. An earlier try moved it then, and
    /// somebody may have gone on from there.
    fn is_moved(&self, at: Option<&CommitId>) -> Result<bool, Refusal> {
        at.map_or(Ok(false), |at| {
            ProcessGit::commit_is_on(self.root(), self.request.to.as_str(), at.as_str())
        })
    }

    /// Where the branch is. Refused where it cannot be moved from, whatever the files are.
    fn place(&self) -> Result<Place, Refusal> {
        let at = self.tip()?;
        if self.is_moved(at.as_ref())? {
            return Ok(Place::Moved);
        }
        if at.as_ref() != Some(self.request.from) {
            return Err(self.moved());
        }
        if ProcessGit::operation_in_progress(&self.git_dir)? {
            return Err(Refusal::new(
                CHECKOUT_LOCKED,
                "an operation is in progress in the primary checkout",
            ));
        }
        if let Some(refusal) = self.locked()? {
            return Err(refusal);
        }
        Ok(if self.is_checked_out()? {
            Place::Here
        } else {
            Place::Nowhere
        })
    }

    fn carry(&self) -> Result<(), Refusal> {
        let request = self.request;
        let mut lock = if let Some(lock) = IndexLock::left(&self.git_dir, request)? {
            lock
        } else {
            match self.place()? {
                Place::Moved => return Ok(()),
                Place::Here => drop(changes(request)?),
                Place::Nowhere => {}
            }
            IndexLock::take(&self.git_dir, request)?
        };
        if lock.written {
            if self.is_moved(self.tip()?.as_ref())? {
                return lock.release();
            }
            self.take_back(&changes(request)?)?;
            lock.written = false;
        }
        match self.place()? {
            Place::Moved => return lock.release(),
            Place::Here => {}
            Place::Nowhere => {
                self.move_ref()?;
                return lock.release();
            }
        }
        let changes = changes(request)?;
        self.require_unchanged(&changes)?;
        lock.begin_files()?;
        let Err(reason) = self.write_files().and_then(|()| self.move_ref()) else {
            return lock.release();
        };
        self.take_back(&changes)?;
        lock.written = false;
        // Git looks at the files once more before it writes, and somebody may have come meanwhile.
        match self.require_unchanged(&changes) {
            Err(refusal) if refusal.code == FILE_IN_THE_WAY && !without_answer(&reason) => {
                Err(refusal)
            }
            _ => Err(reason),
        }
    }

    /// The refusal of a lock file of Git on the branch or on what is checked out.
    fn locked(&self) -> Result<Option<Refusal>, Refusal> {
        let head = self.git_dir.join(HEAD_LOCK);
        if ProcessGit::path_exists(&head)? {
            return Ok(Some(Refusal::new(
                CHECKOUT_LOCKED,
                format!("the file {} stands", head.display()),
            )));
        }
        ref_lock(self.root(), self.request.branch)
    }

    /// Whether the primary checkout has the branch checked out. Refused where a linked tree has it,
    /// or rebases it.
    fn is_checked_out(&self) -> Result<bool, Refusal> {
        let elsewhere = |what: &str| {
            Refusal::new(
                BASE_IN_OTHER_TREE,
                format!("{} is checked out in {what}", self.request.branch),
            )
        };
        let mut command = git_in(self.root());
        command.args(["worktree", "list", "--porcelain", "-z"]);
        let listed = ProcessGit::finished(&mut command)?;
        let branch = format!("branch {}", self.request.branch);
        let (mut tree, mut here) = (0, false);
        // The first tree of the list is the primary checkout.
        for field in listed.split(|octet| *octet == 0) {
            if field.starts_with(b"worktree ") {
                tree += 1;
            } else if field == branch.as_bytes() && tree == 1 {
                here = true;
            } else if field == branch.as_bytes() {
                return Err(elsewhere("a linked tree"));
            }
        }
        let trees = self.git_dir.join("worktrees");
        let entries = match std::fs::read_dir(&trees) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(here),
            Err(error) => return Err(unreadable(&trees, &error)),
        };
        for entry in entries {
            let tree = entry.map_err(|error| unreadable(&trees, &error))?.path();
            for operation in ["rebase-merge", "rebase-apply"] {
                let name = tree.join(operation).join("head-name");
                match std::fs::read_to_string(&name) {
                    Ok(held) if held.trim_end() == self.request.branch => {
                        return Err(elsewhere("a linked tree that is being rebased"));
                    }
                    Err(error) if error.kind() != ErrorKind::NotFound => {
                        return Err(unreadable(&name, &error));
                    }
                    _ => {}
                }
            }
        }
        Ok(here)
    }

    /// Copy the index of the checkout to `name`, and let Git look at the files again.
    fn look_at_files(&self, name: &str) -> Result<(), Refusal> {
        let index = self.git_dir.join(INDEX);
        match copy_index(&index, &self.work(name)) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(in_the_way(&index, "is missing, so nothing is checked out"));
            }
            copied => copied.map_err(|error| failed(&index, &error))?,
        }
        let mut command = self.git_on(name, self.request.from);
        command.args(["update-index", "-q", "--unmerged", "--refresh"]);
        let ended = process::run(&mut command, Input::Nothing, process::everything)?.answered()?;
        // Exit status 1 is Git's answer that a file differs. Which one, it says to the next call.
        if ended.status.code() == Some(1) {
            return Ok(());
        }
        ended.success().map(drop)
    }

    /// The files that differ from the index `name` of the service.
    fn changed_files(&self, name: &str) -> Result<BTreeSet<PathBuf>, Refusal> {
        let mut command = self.git_on(name, self.request.from);
        command.args(["diff-files", "-z", "--name-only", "--ignore-submodules=all"]);
        process::listing(&mut command)?
            .split(|octet| *octet == 0)
            .filter(|path| !path.is_empty())
            .map(path_from_git_bytes)
            .collect()
    }

    /// Make the directory of the service anew.
    fn clear(&self) -> Result<(), Refusal> {
        let work = self.git_dir.join(WORK);
        remove_directory(&work)
            .and_then(|()| private_directory(&work))
            .map_err(|error| failed(&work, &error))
    }

    /// Refuse a checkout that differs from the old commit in a file of `changes`, in its files or in
    /// its index, or that holds anything where a new file is to stand. Leaves the index the change
    /// is made with, and one as it was before.
    fn require_unchanged(&self, changes: &[Change]) -> Result<(), Refusal> {
        self.clear()?;
        self.look_at_files(INDEX)?;
        let index = self.git_dir.join(INDEX);
        copy_index(&index, &self.work("before")).map_err(|error| failed(&index, &error))?;

        let mut command = self.git_on(INDEX, self.request.from);
        command.args(["ls-files", "-v", "-s", "-z"]);
        let listed = ProcessGit::finished(&mut command)?;
        let mut staged = BTreeMap::new();
        for entry in listed.split(|octet| *octet == 0).filter(|e| !e.is_empty()) {
            let tab = entry
                .iter()
                .position(|octet| *octet == b'\t')
                .ok_or_else(|| not_understood("Git listed an entry of an index without a path"))?;
            staged.insert(path_from_git_bytes(&entry[tab + 1..])?, &entry[..tab]);
        }
        let touched = self.changed_files(INDEX)?;
        let gone: HashSet<&Path> = changes
            .iter()
            .filter(|change| change.new.is_none())
            .map(|change| change.path.as_path())
            .collect();
        for Change { path, old, .. } in changes {
            let refuse = |what| Err(in_the_way(&self.root().join(path), what));
            let Some(old) = old else {
                // What is staged below the path follows it in the order of the paths.
                let below = staged
                    .range(path.clone()..)
                    .take_while(|(entry, _)| entry.starts_with(path));
                let above = path
                    .ancestors()
                    .filter_map(|above| staged.get_key_value(above));
                if below
                    .chain(above)
                    .any(|(entry, _)| !gone.contains(entry.as_path()))
                {
                    return refuse("is staged, or a path it is in the way of");
                }
                require_free(self.root(), path, &gone)?;
                continue;
            };
            // `H` is a file with no mark that keeps Git from looking at it, 0 one without conflict.
            let expected = format!("H {} {} 0", old.mode, old.content);
            if staged.get(path).copied() != Some(expected.as_bytes()) {
                return refuse("has another entry in the index than in the commit");
            }
            if touched.contains(path) {
                return refuse("has a local change");
            }
        }
        // Git looks for itself, and changes nothing yet.
        let mut command = self.git_on(INDEX, self.request.to);
        ProcessGit::finished(self.read_tree(&mut command, &["-n"]))
            .map(drop)
            .map_err(|refusal| {
                if without_answer(&refusal) {
                    refusal
                } else {
                    Refusal::new(FILE_IN_THE_WAY, refusal.message)
                }
            })
    }

    /// Git's change from the old commit to the new one, in the index and in the files.
    fn read_tree<'a>(&self, command: &'a mut Command, options: &[&str]) -> &'a mut Command {
        command
            .arg("read-tree")
            .args(options)
            .args(["-m", "-u", "--no-recurse-submodules"])
            .args([self.request.from.as_str(), self.request.to.as_str()])
    }

    /// Write the files of the new commit, and the index that goes with them.
    fn write_files(&self) -> Result<(), Refusal> {
        let mut command = self.git_on(INDEX, self.request.to);
        self.running.run(self.read_tree(&mut command, &[]))?;
        let index = self.git_dir.join(INDEX);
        std::fs::rename(self.work(INDEX), &index).map_err(|error| failed(&index, &error))
    }

    /// Move the branch from the old commit to the new one, if it is still there.
    fn move_ref(&self) -> Result<(), Refusal> {
        let request = self.request;
        let mut command = git_in(self.root());
        command
            .args(DURABLE_MOVE)
            .env("GIT_COMMITTER_NAME", request.author.name())
            .env("GIT_COMMITTER_EMAIL", request.author.email())
            .args(["update-ref", "-m"])
            .arg(format!("worktree land {}", request.id))
            .args(["--no-deref", request.branch])
            .args([request.to.as_str(), request.from.as_str()]);
        let Err(reason) = self.running.run(&mut command) else {
            return Ok(());
        };
        // However the process ended, the branch says whether it moved.
        match self.tip()? {
            Some(at) if at == *request.to => Ok(()),
            Some(at) if at == *request.from && without_answer(&reason) => Err(reason),
            Some(at) if at == *request.from => Err(self.locked()?.unwrap_or(reason)),
            _ => Err(self.moved()),
        }
    }

    /// Make the index `name` of the service with `entries` alone.
    fn index_of<'a>(
        &self,
        name: &str,
        commit: &CommitId,
        entries: impl Iterator<Item = (&'a Path, &'a Entry)>,
    ) -> Result<(), Refusal> {
        let mut lines = Vec::new();
        for (path, entry) in entries {
            lines.extend(format!("{} {} 0\t", entry.mode, entry.content).into_bytes());
            lines.extend(path.as_os_str().as_encoded_bytes());
            lines.push(0);
        }
        let mut command = self.git_on(name, commit);
        command
            .args(WHOLE_INDEX)
            .args(["update-index", "-z", "--index-info"]);
        process::run(&mut command, fed(lines), process::everything)?
            .success()
            .map(drop)
    }

    /// Bring the files of `changes` and the index back to the old commit. A file of somebody among
    /// them stays, and an old one whose place it took is then missing.
    ///
    /// Where all is as it was, this changes nothing.
    fn take_back(&self, changes: &[Change]) -> Result<(), Refusal> {
        let index = self.git_dir.join(INDEX);
        let before = self.work("before");
        if ProcessGit::path_exists(&before)? {
            std::fs::rename(&before, &index).map_err(|error| failed(&index, &error))?;
        }
        self.clear()?;
        self.look_at_files("found")?;
        let touched = self.changed_files("found")?;
        let root = self.root();
        let open: Vec<&Change> = changes
            .iter()
            .filter(|change| change.old.is_none() || touched.contains(&change.path))
            .collect();
        let mut written = Vec::new();
        for change in &open {
            if let Some(new) = &change.new
                && self.file_stands(&change.path)?
            {
                written.push((change.path.as_path(), new));
            }
        }
        if !written.is_empty() {
            // What Git writes for the new contents, to compare it with what stands there.
            let new = self.work("new");
            private_directory(&new).map_err(|error| failed(&new, &error))?;
            self.index_of("written", self.request.to, written.iter().copied())?;
            let mut prefix = std::ffi::OsString::from("--prefix=");
            prefix.push(&new);
            prefix.push("/");
            let mut command = self.git_on("written", self.request.to);
            command
                .args(WHOLE_INDEX)
                .args(["checkout-index", "-q", "-a"]);
            ProcessGit::finished(command.arg(prefix))?;
            for (path, _) in written {
                let unread = |error: Error| unreadable(&root.join(path), &error);
                let place = Beneath::entry(root, path).map_err(unread)?;
                let whole = open_file(&new.join(path)).map_err(unread)?;
                let ours = open_file(place.address()).and_then(|file| begins(file, whole));
                if ours.map_err(unread)? {
                    std::fs::remove_file(place.address()).map_err(unread)?;
                }
            }
        }
        for change in open.iter().filter(|change| change.old.is_none()) {
            remove_empty_above(root, &change.path);
        }
        let mut missing = Vec::new();
        for change in &open {
            if let Some(old) = &change.old
                && self.nothing_stands(&change.path)?
            {
                missing.push((change.path.as_path(), old));
            }
        }
        if !missing.is_empty() {
            self.index_of("missing", self.request.from, missing.into_iter())?;
            // Without `-f` Git writes over nothing and past no link.
            let mut command = self.git_on("missing", self.request.from);
            command
                .args(WHOLE_INDEX)
                .args(["checkout-index", "-q", "-a"]);
            self.running.run(&mut command)?;
        }
        Ok(())
    }

    /// Whether a regular file stands at `path`, and no link or file on the way to it.
    fn file_stands(&self, path: &Path) -> Result<bool, Refusal> {
        match Beneath::entry(self.root(), path) {
            Err(error) if error.kind() == ErrorKind::NotADirectory => Ok(false),
            _ => Ok(standing(self.root(), path)?.is_some_and(|kind| kind.is_file())),
        }
    }

    /// Whether a file can be written at `path`: nothing stands there or in the place of a directory
    /// above it.
    fn nothing_stands(&self, path: &Path) -> Result<bool, Refusal> {
        match Beneath::entry(self.root(), path) {
            Err(error) if error.kind() == ErrorKind::NotADirectory => Ok(false),
            _ => Ok(standing(self.root(), path)?.is_none()),
        }
    }
}

/// Remove the directories above `path` that hold nothing, up to `root`.
fn remove_empty_above(root: &Path, path: &Path) {
    for directory in path.ancestors().skip(1) {
        if directory.as_os_str().is_empty() {
            return;
        }
        let removed =
            Beneath::entry(root, directory).and_then(|place| std::fs::remove_dir(place.address()));
        // One that is gone already may have stood in an empty one.
        if removed.is_err_and(|error| error.kind() != ErrorKind::NotFound) {
            return;
        }
    }
}

impl LandPort for ProcessGit {
    fn require_branch(&self, repository: &Path, name: &str) -> Result<(), Refusal> {
        if name.starts_with("refs/heads/") && tip(repository, name)?.is_some() {
            return Ok(());
        }
        Err(Refusal::new(
            LAND_BASE_NOT_A_BRANCH,
            format!("{name} is not the full name of a branch of the repository"),
        ))
    }

    fn first_on(
        &self,
        repository: &Path,
        commits: &[CommitId],
        tip: &CommitId,
    ) -> Result<Option<CommitId>, Refusal> {
        let answer = |command: &mut Command, lines: String| {
            process::run(command, fed(lines.into_bytes()), process::everything)?
                .success()
                .map(|lines| String::from_utf8_lossy(&lines).into_owned())
        };
        let names = |commits: &[&CommitId]| -> String {
            let lines = commits.iter().map(|commit| commit.as_str().to_owned());
            lines.map(|line| line + "\n").collect()
        };
        let all: Vec<&CommitId> = commits.iter().collect();
        let mut command = git_in(repository);
        command.args(["cat-file", "--batch-check=%(objectname)"]);
        // Git says `missing` behind the id of one it does not have, and walks from none.
        let found = answer(&mut command, names(&all))?;
        let found: HashSet<&str> = found.lines().collect();
        let known: Vec<&CommitId> = all
            .into_iter()
            .filter(|commit| found.contains(commit.as_str()))
            .collect();
        if known.is_empty() {
            return Ok(None);
        }
        let mut command = git_in(repository);
        command.args(["rev-list", "--stdin"]);
        let beyond = answer(&mut command, names(&known) + "^" + tip.as_str() + "\n")?;
        let beyond: HashSet<&str> = beyond.lines().collect();
        Ok(known
            .into_iter()
            .find(|commit| !beyond.contains(commit.as_str()))
            .cloned())
    }

    fn land_commit(&self, commit: &NewCommit<'_>, taken: &CommitId) -> Result<CommitId, Refusal> {
        commit_tree(commit, &format!("{}^{{tree}}", taken.as_str()))
    }

    fn move_branch(&self, request: &LandRequest<'_>) -> Result<(), Refusal> {
        let running = self.orders()?.lock(&request.id.tree_id())?;
        let landing = Landing {
            request,
            git_dir: Self::absolute_git_path(request.repository, "--git-dir")?,
            running: &running,
        };
        let landed = landing.carry();
        running.retire();
        landed
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use b10x_worktree_domain::OrderName;
    use std::os::unix::fs::symlink;

    fn git(repository: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git")
            .arg("-C")
            .arg(repository)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap()
    }

    fn done(repository: &Path, args: &[&str]) -> String {
        let ended = git(repository, args);
        assert!(ended.status.success(), "{args:?}: {ended:?}");
        String::from_utf8(ended.stdout).unwrap().trim().to_owned()
    }

    fn write(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// A repository at the first of two commits, and both of them. The second changes
    /// `folder/file` and adds `new/file`.
    fn repository(root: &Path) -> (String, String) {
        std::fs::create_dir_all(root).unwrap();
        done(root, &["init", "-q", "-b", "main"]);
        write(&root.join("folder/file"), "original\n");
        done(root, &["add", "."]);
        done(root, &["commit", "-q", "-m", "one"]);
        write(&root.join("folder/file"), "changed\n");
        write(&root.join("new/file"), "added\n");
        done(root, &["add", "."]);
        done(root, &["commit", "-q", "-m", "two"]);
        let second = done(root, &["rev-parse", "HEAD"]);
        done(root, &["reset", "-q", "--hard", "HEAD~1"]);
        (done(root, &["rev-parse", "HEAD"]), second)
    }

    /// A commit with anything else than files is refused by what the two commits hold alone.
    #[test]
    fn a_change_brings_files_alone() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        let (first, second) = repository(root);
        let author = b10x_worktree::work::Author::new("A".into(), "a@b".into()).unwrap();
        let id = OrderName::new("one").unwrap();
        let of = |commit: &str| {
            let (from, to) = (CommitId::new(&*first), CommitId::new(commit));
            changes(&LandRequest {
                repository: root,
                id: &id,
                author: &author,
                branch: "refs/heads/main",
                from: &from.unwrap(),
                to: &to.unwrap(),
            })
            .map(|changes| changes.len())
            .map_err(|refusal| refusal.code)
        };
        assert_eq!(of(&second), Ok(2));
        let content = done(root, &["rev-parse", "HEAD:folder/file"]);
        for (mode, held, code) in [
            ("120000", &content, LINK_IN_TREE),
            ("160000", &first, REPOSITORY_IN_TREE),
        ] {
            let entry = format!("{mode},{held},other");
            done(root, &["update-index", "--add", "--cacheinfo", &entry]);
            let tree = done(root, &["write-tree"]);
            let commit = done(root, &["commit-tree", "-p", &first, "-m", "x", &tree]);
            assert_eq!(of(&commit), Err(code.to_owned()));
        }
    }

    /// What this relies on beside its own look: neither of the two calls that write files goes
    /// through a link.
    #[test]
    fn git_writes_through_no_link() {
        let base = tempfile::tempdir().unwrap();
        let outside = base.path().join("outside");
        write(&outside.join("file"), "original\n");
        let held = || {
            let names = std::fs::read_dir(&outside).unwrap().count();
            (names, std::fs::read(outside.join("file")).unwrap())
        };
        let before = held();
        for (at, ignored) in [("folder", false), ("new", false), ("new", true)] {
            let root = base.path().join(format!("{at}-{ignored}"));
            let (first, second) = repository(&root);
            if at == "folder" {
                std::fs::remove_dir_all(root.join(at)).unwrap();
            }
            symlink(&outside, root.join(at)).unwrap();
            if ignored {
                write(&root.join(".git/info/exclude"), "/new\n");
            }
            git(&root, &["read-tree", "-m", "-u", &first, &second]);
            assert_eq!(held(), before, "read-tree, {at}, {ignored}");
            if !root.join(at).is_symlink() {
                std::fs::remove_dir_all(root.join(at)).unwrap();
                symlink(&outside, root.join(at)).unwrap();
            }
            done(&root, &["read-tree", &second]);
            git(&root, &["checkout-index", "-q", "-a"]);
            assert_eq!(held(), before, "checkout-index, {at}, {ignored}");
        }
    }

    #[test]
    fn the_first_commit_on_a_branch_is_found() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        let (one, two) = repository(root);
        let id = |commit: &str| CommitId::new(commit).unwrap();
        let (gone, tree) = ("0".repeat(40), done(root, &["rev-parse", "HEAD^{tree}"]));
        let other = done(root, &["commit-tree", "-p", &one, "-m", "other", &tree]);
        for (commits, tip, first) in [
            (vec![&one], &one, Some(&one)),
            (vec![&two, &one], &two, Some(&two)),
            (vec![&two, &one], &one, Some(&one)),
            (vec![&gone, &other, &one, &two], &two, Some(&one)),
            (vec![&other, &two], &one, None),
            (vec![&gone], &one, None),
        ] {
            let commits: Vec<CommitId> = commits.into_iter().map(|commit| id(commit)).collect();
            let found = ProcessGit::default().first_on(root, &commits, &id(tip));
            assert_eq!(found.unwrap(), first.map(|commit| id(commit)));
        }
    }

    #[test]
    fn a_file_is_ours_when_it_begins_as_the_new_one() {
        let base = tempfile::tempdir().unwrap();
        let (file, whole) = (base.path().join("file"), base.path().join("whole"));
        let long = "x".repeat(20_000);
        for (held, new, ours) in [
            ("", "changed", true),
            ("cha", "changed", true),
            ("changed", "changed", true),
            ("changed\n", "changed", false),
            ("chb", "changed", false),
            ("a", "", false),
            (&long, &format!("{long}y"), true),
            (&format!("{long}z"), &format!("{long}y"), false),
        ] {
            write(&file, held);
            write(&whole, new);
            let open = |path: &Path| File::open(path).unwrap();
            assert_eq!(begins(open(&file), open(&whole)).unwrap(), ours);
        }
    }

    /// Everything that can stand in the place of a new file, once the file `gone` is not there.
    #[test]
    fn a_new_file_needs_a_free_place() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        write(&root.join("gone"), "");
        write(&root.join("dir/gone"), "");
        write(&root.join("dir/stays"), "");
        std::fs::create_dir_all(root.join("empty/deeper")).unwrap();
        symlink(root.join("empty"), root.join("link")).unwrap();
        let gone = HashSet::from([Path::new("gone"), Path::new("dir/gone")]);
        let free = |path: &str| require_free(root, Path::new(path), &gone).is_ok();
        for path in ["new", "a/b/c", "gone/b", "dir/new", "dir/gone/x", "empty"] {
            assert!(free(path), "{path}");
        }
        for path in ["dir", "dir/stays", "dir/stays/x", "link", "link/x"] {
            assert!(!free(path), "{path}");
        }
        std::fs::remove_file(root.join("dir/stays")).unwrap();
        assert!(free("dir"));
    }

    /// The lock is known by its order, and the one of somebody else stays.
    #[test]
    fn a_lock_is_taken_up_by_its_order_alone() {
        let base = tempfile::tempdir().unwrap();
        let git_dir = base.path();
        let author = b10x_worktree::work::Author::new("A".into(), "a@b".into()).unwrap();
        let commit = CommitId::new("a".repeat(40)).unwrap();
        let names = ["one", "two"].map(|name| OrderName::new(name).unwrap());
        let of = |at: usize| LandRequest {
            repository: git_dir,
            id: &names[at],
            author: &author,
            branch: "refs/heads/main",
            from: &commit,
            to: &commit,
        };
        let (one, two) = (of(0), of(1));
        let take = |request| IndexLock::take(git_dir, request).map_err(|refusal| refusal.code);
        let left = |request| IndexLock::left(git_dir, request).unwrap();
        let path = git_dir.join(INDEX_LOCK);
        assert!(left(&one).is_none());
        drop(take(&one).unwrap());
        assert!(!path.exists());

        // An earlier try that wrote no file, and one that may have written some.
        for files in [false, true] {
            let beside = git_dir.join("worktree-land.one");
            let mut lock = take(&one).unwrap();
            if files {
                lock.begin_files().unwrap();
            }
            std::mem::forget(lock);
            std::fs::hard_link(&path, &beside).unwrap();
            assert_eq!(take(&two).err().as_deref(), Some(CHECKOUT_LOCKED));
            assert!(left(&two).is_none());
            let again = left(&one).unwrap();
            assert_eq!(again.written, files);
            drop(again);
            assert_eq!(
                path.exists(),
                files,
                "what was written has to go back first"
            );
        }
        left(&one).unwrap().release().unwrap();
        assert_eq!(std::fs::read_dir(git_dir).unwrap().count(), 0);
        for foreign in ["", "worktree land one"] {
            std::fs::write(&path, foreign).unwrap();
            assert!(left(&one).is_none());
            assert!(take(&one).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), foreign);
        }
    }
}
