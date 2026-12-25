//! Moving the base branch to a commit, and the files of the primary checkout with it.
//!
//! The files come first and the branch last, as in a fast-forward merge of Git's own, so the branch
//! never has to go back. All that can refuse an order is looked at before anything is written or
//! locked, and once more under the lock Git itself takes on an index, the file `index.lock`: no Git
//! command of somebody else changes the index, commits or merges while it stands. A line in it names
//! the order, so after a kill the same order knows its own lock again.
//!
//! Git writes the files, with an index of the service beside the one of the checkout. It looks at
//! nothing Git ignores, so what stands in the way is looked for here first. Before the first file is
//! written, the index, the old files and the new ones stand beside the index of the checkout, whole
//! and on the disk, and the lock says so. The way back needs nothing else. Only what the service
//! wrote is taken back: a file that holds the beginning of what the commit has there, or all of it.
//! Everything else is somebody's.
//!
//! Git lets a person leave the branch for a new one while the index is locked, so what is checked
//! out is looked at again right before the branch moves and right after.

use crate::beneath::{Beneath, Reach, open_file, unreadable, walk};
use crate::creation::CreationLock;
use crate::digest::hash_reader;
use crate::process::{self, Input, fed};
use crate::work::{
    LOOKS, WHOLE_INDEX, commit_tree, git_in, not_understood, object_id, private_directory,
    ref_lock, remove_directory,
};
use crate::{ProcessGit, path_from_git_bytes};
use b10x_worktree::land::{
    BASE_IN_OTHER_TREE, BASE_MOVED, CHECKOUT_ELSEWHERE, CHECKOUT_LOCKED, FILE_IN_THE_WAY,
    LAND_BASE_NOT_A_BRANCH, LANDING_FILES_FAILED, LandPort, LandRequest,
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
/// What stands in the directory of the service: the index as it was, the old files by their number
/// in the change, and the new ones by their path.
const BEFORE: &str = "before";
const OLD: &str = "old";
const NEW: &str = "new";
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

/// What differs between the old commit and the new files of `request`. Those are files, whatever
/// else a tree of Git can hold.
fn changes(request: &LandRequest<'_>) -> Result<Vec<Change>, Refusal> {
    let mut command = git_in(request.repository);
    command
        .args(["diff-tree", "-r", "-z", "--raw", "--no-abbrev"])
        .args([
            "--no-renames",
            request.from.as_str(),
            request.files.as_str(),
        ]);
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

/// Copy the index at `from` to `to`, with its time: whether a file changed since an index was
/// written, Git tells by that time too. Somebody may put another index in its place meanwhile, so
/// all of it is read from the one file.
fn copy_index(from: &Path, to: &Path) -> IoResult<()> {
    let mut index = File::open(from)?;
    let time = index.metadata()?.modified()?;
    let mut copy = File::create_new(to)?;
    std::io::copy(&mut index, &mut copy)?;
    copy.set_modified(time)?;
    copy.sync_all()
}

/// Copy the regular file at `from` to `to`, where nothing stands. The new file has the mode of the
/// old one before its first octet and the time after the last, so one that was cut is known.
fn copy_file(from: &Path, to: &Path) -> IoResult<File> {
    let mut old = open_file(from)?;
    let facts = old.metadata()?;
    let mut new = File::create_new(to)?;
    new.set_permissions(facts.permissions())?;
    std::io::copy(&mut old, &mut new)?;
    new.set_modified(facts.modified()?)?;
    Ok(new)
}

/// Whether the regular file at `path` is the one at `copy`, by its mode and its content.
fn is_same(path: &Path, copy: &Path) -> IoResult<bool> {
    let (one, other) = (open_file(path)?, open_file(copy)?);
    let (facts, others) = (one.metadata()?, other.metadata()?);
    Ok(facts.permissions() == others.permissions()
        && facts.len() == others.len()
        && begins(one, other)?)
}

/// Git's lock on the index of the checkout, held by one order until it is [released](Self::release).
struct IndexLock {
    git_dir: PathBuf,
    /// The line that names the order.
    order: String,
    /// The file it is written in before it stands as the lock.
    beside: PathBuf,
}

/// What the lock says after the line of the order once files may have been written: that, and the
/// SHA-256 of the index as it was.
const FILES: &str = "files are being written\nindex ";

impl IndexLock {
    fn of(git_dir: &Path, request: &LandRequest<'_>) -> Self {
        Self {
            git_dir: git_dir.to_path_buf(),
            order: format!("worktree land {}\n", request.id),
            beside: git_dir.join(format!("{WORK}.{}", request.id)),
        }
    }

    /// The lock an earlier try for `request` left, when it stands, and the SHA-256 of the index as it
    /// was when files may have been written.
    fn left(
        git_dir: &Path,
        request: &LandRequest<'_>,
    ) -> Result<Option<(Self, Option<String>)>, Refusal> {
        let lock = Self::of(git_dir, request);
        // One that a kill left can be the lock itself by another name.
        lock.clear_beside()
            .map_err(|error| failed(&lock.beside, &error))?;
        let mut held = String::new();
        let read = open_file(&lock.path())
            .and_then(|file| file.take(LOCK_LIMIT).read_to_string(&mut held));
        let Some(rest) = read.ok().and_then(|_| held.strip_prefix(&lock.order)) else {
            return Ok(None);
        };
        let index = rest
            .strip_prefix(FILES)
            .and_then(|rest| rest.strip_suffix('\n'));
        Ok((rest.is_empty() || index.is_some()).then(|| (lock, index.map(str::to_owned))))
    }

    /// Take the lock for `request`, of which no earlier try left one.
    fn take(git_dir: &Path, request: &LandRequest<'_>) -> Result<Self, Refusal> {
        let lock = Self::of(git_dir, request);
        let path = lock.path();
        let placed = lock.write(&lock.order).and_then(|()| {
            let placed = std::fs::hard_link(&lock.beside, &path);
            std::fs::remove_file(&lock.beside)?;
            placed
        });
        match placed {
            Ok(()) => Ok(lock),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(stands(&path)),
            Err(error) => Err(failed(&path, &error)),
        }
    }

    fn path(&self) -> PathBuf {
        self.git_dir.join(INDEX_LOCK)
    }

    fn clear_beside(&self) -> IoResult<()> {
        match std::fs::remove_file(&self.beside) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn write(&self, lines: &str) -> IoResult<()> {
        self.clear_beside()?;
        let mut file = File::create_new(&self.beside)?;
        file.write_all(lines.as_bytes())?;
        file.sync_all()
    }

    /// Let the lock say `lines`, all of them or what it said before.
    fn say(&self, lines: &str) -> Result<(), Refusal> {
        self.write(lines)
            .and_then(|()| std::fs::rename(&self.beside, self.path()))
            .map_err(|error| failed(&self.path(), &error))
    }

    /// Say that files are written from now on, and that the index was the one with this SHA-256.
    fn begin_files(&self, index: &str) -> Result<(), Refusal> {
        self.say(&format!("{}{FILES}{index}\n", self.order))
    }

    /// Say that the files are again those of what is checked out. What the way back needs may go
    /// from then on, and not before.
    fn files_agree(&self) -> Result<(), Refusal> {
        self.say(&self.order)
    }

    /// Give the index back to everybody.
    fn release(&self) -> Result<(), Refusal> {
        remove_directory(&self.git_dir.join(WORK))
            .and_then(|()| std::fs::remove_file(self.path()))
            .map_err(|error| failed(&self.path(), &error))
    }
}

/// The refusal of a lock that somebody holds in the checkout.
fn stands(lock: &Path) -> Refusal {
    Refusal::new(
        CHECKOUT_LOCKED,
        format!("the file {} stands", lock.display()),
    )
}

/// What a tree of the repository has checked out.
#[derive(Default)]
struct Tree {
    /// The id of its commit.
    commit: String,
    /// The full name of its branch, where it is on one.
    branch: String,
}

/// The primary checkout, as the order `request` finds it. Nothing here writes in it.
struct Checkout<'a> {
    request: &'a LandRequest<'a>,
    /// The Git directory of the checkout, and so of the repository.
    git_dir: PathBuf,
}

impl<'a> Checkout<'a> {
    fn of(request: &'a LandRequest<'a>) -> Result<Self, Refusal> {
        Ok(Self {
            request,
            git_dir: ProcessGit::absolute_git_path(request.repository, "--git-dir")?,
        })
    }

    fn root(&self) -> &Path {
        self.request.repository
    }

    fn index(&self) -> PathBuf {
        self.git_dir.join(INDEX)
    }

    /// `git` in the checkout with the index at `index`, and the attributes of `commit`.
    fn git_on(&self, index: &Path, commit: &CommitId) -> Command {
        let mut command = git_in(self.root());
        command
            .env("GIT_INDEX_FILE", index)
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

    /// Whether the checkout has the branch checked out. Refused where the branch cannot be moved
    /// from, whatever the files are.
    fn has_branch(&self) -> Result<bool, Refusal> {
        if self.tip()?.as_ref() != Some(self.request.from) {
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
        let here = self.is_checked_out()?;
        if here {
            self.require_files_here()?;
        }
        Ok(here)
    }

    /// The refusal of a lock file of Git on the branch or on what is checked out.
    fn locked(&self) -> Result<Option<Refusal>, Refusal> {
        let head = self.git_dir.join(HEAD_LOCK);
        if ProcessGit::path_exists(&head)? {
            return Ok(Some(stands(&head)));
        }
        ref_lock(self.root(), self.request.branch)
    }

    /// Refuse settings of the repository with which Git keeps the files of the checkout at another
    /// place than this one.
    fn require_files_here(&self) -> Result<(), Refusal> {
        let mut command = git_in(self.root());
        command.args(["rev-parse", "--path-format=absolute", "--show-toplevel"]);
        let line = ProcessGit::finished(&mut command)?;
        let place = path_from_git_bytes(line.strip_suffix(b"\n").unwrap_or(&line))?;
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        if real(&place).is_some_and(|place| real(self.root()) == Some(place)) {
            return Ok(());
        }
        Err(Refusal::new(
            CHECKOUT_ELSEWHERE,
            format!("Git keeps the files at {}", place.display()),
        ))
    }

    /// What each tree of the repository has checked out, the primary checkout first.
    fn trees(&self) -> Result<Vec<Tree>, Refusal> {
        let mut command = git_in(self.root());
        command.args(["worktree", "list", "--porcelain", "-z"]);
        let listed = ProcessGit::finished(&mut command)?;
        let mut trees: Vec<Tree> = Vec::new();
        for field in listed.split(|octet| *octet == 0) {
            let field = String::from_utf8_lossy(field);
            if field.starts_with("worktree ") {
                trees.push(Tree::default());
            } else if let (Some(tree), Some((key, value))) =
                (trees.last_mut(), field.split_once(' '))
            {
                match key {
                    "HEAD" => value.clone_into(&mut tree.commit),
                    "branch" => value.clone_into(&mut tree.branch),
                    _ => {}
                }
            }
        }
        Ok(trees)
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
        let trees = self.trees()?;
        let mut have = trees.iter().map(|tree| tree.branch == self.request.branch);
        let here = have.next().unwrap_or(false);
        if have.any(|has| has) {
            return Err(elsewhere("a linked tree"));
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

    /// Whether the checkout stands at the old commit.
    fn is_at_old_commit(&self) -> Result<bool, Refusal> {
        let trees = self.trees()?;
        let first = trees.first();
        Ok(first.is_some_and(|tree| tree.commit == self.request.from.as_str()))
    }

    /// Copy the index of the checkout to `index`, and let Git look at the files again.
    fn look_at_files(&self, index: &Path) -> Result<(), Refusal> {
        let own = self.index();
        match copy_index(&own, index) {
            Err(error) if error.kind() == ErrorKind::NotFound && !own.exists() => {
                return Err(in_the_way(&own, "is missing, so nothing is checked out"));
            }
            copied => copied.map_err(|error| failed(index, &error))?,
        }
        let mut command = self.git_on(index, self.request.from);
        command.args(["update-index", "-q", "--unmerged", "--refresh"]);
        let ended = process::run(&mut command, Input::Nothing, process::everything)?.answered()?;
        // Exit status 1 is Git's answer that a file differs. Which one, it says to the next call.
        if ended.status.code() == Some(1) {
            return Ok(());
        }
        ended.success().map(drop)
    }

    /// The files that differ from the index at `index`.
    fn changed_files(&self, index: &Path) -> Result<BTreeSet<PathBuf>, Refusal> {
        let mut command = self.git_on(index, self.request.from);
        command.args(["diff-files", "-z", "--name-only", "--ignore-submodules=all"]);
        process::listing(&mut command)?
            .split(|octet| *octet == 0)
            .filter(|path| !path.is_empty())
            .map(path_from_git_bytes)
            .collect()
    }

    /// Refuse a checkout that differs from the old commit in a file of `changes`, in its files or in
    /// its index, or that holds anything where a new file is to stand. Leaves at `index` the index
    /// the change is made with.
    fn require_unchanged(&self, changes: &[Change], index: &Path) -> Result<(), Refusal> {
        self.look_at_files(index)?;
        let mut command = self.git_on(index, self.request.from);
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
        let touched = self.changed_files(index)?;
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
        let mut command = self.git_on(index, self.request.files);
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

    /// Git's change from the old files to the new ones, in the index and in the checkout.
    fn read_tree<'c>(&self, command: &'c mut Command, options: &[&str]) -> &'c mut Command {
        command
            .arg("read-tree")
            .args(options)
            .args(["-m", "-u", "--no-recurse-submodules"])
            .args([self.request.from.as_str(), self.request.files.as_str()])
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

/// Why an order did not move its branch.
enum Stop {
    /// The files are those of what is checked out, so the lock can go.
    Agreeing(Refusal),
    /// Files may still have to go back, so the lock stays.
    Open(Refusal),
}

impl From<Refusal> for Stop {
    fn from(refusal: Refusal) -> Self {
        Self::Agreeing(refusal)
    }
}

/// One order's work in the primary checkout.
struct Landing<'a> {
    checkout: Checkout<'a>,
    /// The commit the branch moves to.
    to: &'a CommitId,
    /// Held by every Git process that writes in the checkout or in a ref.
    running: &'a CreationLock,
}

impl<'a> Landing<'a> {
    fn of(
        request: &'a LandRequest<'a>,
        to: &'a CommitId,
        running: &'a CreationLock,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            checkout: Checkout::of(request)?,
            to,
            running,
        })
    }

    /// The file or the directory `name` of the service beside the index.
    fn work(&self, name: &str) -> PathBuf {
        self.checkout.git_dir.join(WORK).join(name)
    }

    /// The copy of the old file of the change `number`.
    fn old(&self, number: usize) -> PathBuf {
        self.work(OLD).join(number.to_string())
    }

    fn lock_failed(&self, error: &Error) -> Refusal {
        failed(&self.checkout.git_dir.join(WORK), error)
    }

    /// Take back what a killed try left, and its lock with it.
    fn settle(&self) -> Result<(), Refusal> {
        let request = self.checkout.request;
        let Some((lock, index)) = IndexLock::left(&self.checkout.git_dir, request)? else {
            return Ok(());
        };
        if let Some(index) = index {
            if !self.has_moved()? || self.checkout.is_at_old_commit()? {
                self.take_back(&changes(request)?, &index)?;
            }
            lock.files_agree()?;
        }
        lock.release()
    }

    /// Whether the branch holds the commit. Nothing may hold that one, so it can be gone.
    fn has_moved(&self) -> Result<bool, Refusal> {
        let to = std::slice::from_ref(self.to);
        match self.checkout.tip()? {
            Some(at) => Ok(first_on(self.checkout.root(), to, &at)?.is_some()),
            None => Ok(false),
        }
    }

    /// Move the branch, and the files with it where the checkout has it.
    fn carry(&self) -> Result<(), Refusal> {
        let lock = IndexLock::take(&self.checkout.git_dir, self.checkout.request)?;
        match self.under(&lock) {
            Ok(()) => lock.release(),
            Err(Stop::Agreeing(reason)) => Err(match lock.release() {
                Ok(()) => reason,
                Err(kept) => and(reason, "the lock could not be taken away", &kept),
            }),
            Err(Stop::Open(reason)) => Err(reason),
        }
    }

    fn under(&self, lock: &IndexLock) -> Result<(), Stop> {
        if !self.checkout.has_branch()? {
            return Ok(self.move_ref()?);
        }
        let changes = changes(self.checkout.request)?;
        let work = self.checkout.git_dir.join(WORK);
        remove_directory(&work)
            .and_then(|()| private_directory(&work))
            .map_err(|error| self.lock_failed(&error))?;
        let index = self.work(INDEX);
        self.checkout.require_unchanged(&changes, &index)?;
        let before = self.keep(&changes)?;
        lock.begin_files(&before)?;

        let moved = self.write_files(&index).and_then(|()| {
            // The files took a while, and nothing kept somebody from changing a ref.
            self.checkout.has_branch()?;
            self.move_ref()
        });
        let back = || {
            self.take_back(&changes, &before)
                .and_then(|()| lock.files_agree())
                .map_err(|error| and(error, "the lock stays", &stands(&lock.path())))
                .map_err(Stop::Open)
        };
        let Err(reason) = moved else {
            // Who left the branch for a new one before it moved stands at the old commit with it.
            return if self.checkout.is_at_old_commit().map_err(Stop::Open)? {
                back()
            } else {
                lock.files_agree().map_err(Stop::Open)
            };
        };
        back()?;
        if without_answer(&reason) {
            return Err(reason.into());
        }
        // Git looks at the files once more before it writes, and somebody may have come meanwhile.
        let again = self.work("again");
        match self.checkout.require_unchanged(&changes, &again) {
            Err(refusal) if refusal.code == FILE_IN_THE_WAY => Err(refusal.into()),
            _ => Err(reason.into()),
        }
    }

    /// Put beside the index all the way back needs: the index, the old files, and the new ones as Git
    /// writes them now. The way back then hangs on no setting, on no filter and on no commit that
    /// nothing holds. Returns the SHA-256 of the index.
    fn keep(&self, changes: &[Change]) -> Result<String, Refusal> {
        let before = self.work(BEFORE);
        let index = copy_index(&self.checkout.index(), &before)
            .and_then(|()| hash_reader(File::open(&before)?))
            .map_err(|error| self.lock_failed(&error))?;
        private_directory(&self.work(OLD)).map_err(|error| self.lock_failed(&error))?;
        let root = self.checkout.root();
        for (number, Change { path, old, .. }) in changes.iter().enumerate() {
            if old.is_some() {
                let place = Beneath::entry(root, path)
                    .map_err(|error| in_the_way(&root.join(path), &error.to_string()))?;
                copy_file(place.address(), &self.old(number))
                    .and_then(|copy| copy.sync_all())
                    .map_err(|error| failed(&root.join(path), &error))?;
            }
        }
        self.write_beside(changes)?;
        Ok(index.0)
    }

    /// Let Git write the new files below the directory of the service.
    fn write_beside(&self, changes: &[Change]) -> Result<(), Refusal> {
        let new = self.work(NEW);
        private_directory(&new).map_err(|error| self.lock_failed(&error))?;
        let mut lines = Vec::new();
        for Change { path, new, .. } in changes {
            if let Some(Entry { mode, content }) = new {
                lines.extend(format!("{mode} {content} 0\t").into_bytes());
                lines.extend(path.as_os_str().as_encoded_bytes());
                lines.push(0);
            }
        }
        if lines.is_empty() {
            return Ok(());
        }
        let git = || {
            let mut command = self
                .checkout
                .git_on(&self.work("written"), self.checkout.request.files);
            command.args(WHOLE_INDEX);
            command
        };
        process::run(
            git().args(["update-index", "-z", "--index-info"]),
            fed(lines),
            process::everything,
        )?
        .success()?;
        // The path from the root of the checkout is the shortest one, and a file can have a long one.
        let mut prefix = std::ffi::OsString::from("--prefix=");
        prefix.push(new.strip_prefix(self.checkout.root()).unwrap_or(&new));
        prefix.push("/");
        let mut command = git();
        command.args(["checkout-index", "-q", "-a"]).arg(prefix);
        self.running.run(&mut command)
    }

    /// Write the files of the new commit, and the index that goes with them.
    fn write_files(&self, index: &Path) -> Result<(), Refusal> {
        let request = self.checkout.request;
        let mut command = self.checkout.git_on(index, request.files);
        self.running
            .run(self.checkout.read_tree(&mut command, &[]))?;
        let own = self.checkout.index();
        std::fs::rename(index, &own).map_err(|error| failed(&own, &error))
    }

    /// Move the branch from the old commit to the new one, if it is still there.
    fn move_ref(&self) -> Result<(), Refusal> {
        let request = self.checkout.request;
        let mut command = git_in(request.repository);
        command
            .args(DURABLE_MOVE)
            .env("GIT_COMMITTER_NAME", request.author.name())
            .env("GIT_COMMITTER_EMAIL", request.author.email())
            .args(["update-ref", "-m"])
            .arg(format!("worktree land {}", request.id))
            .args(["--no-deref", request.branch])
            .args([self.to.as_str(), request.from.as_str()]);
        let Err(reason) = self.running.run(&mut command) else {
            return Ok(());
        };
        // However the process ended, the branch says whether it moved.
        match self.checkout.tip()? {
            Some(at) if at == *self.to => Ok(()),
            Some(at) if at == *request.from && without_answer(&reason) => Err(reason),
            Some(at) if at == *request.from => Err(self.checkout.locked()?.unwrap_or(reason)),
            _ => Err(self.checkout.moved()),
        }
    }

    /// Bring the files of `changes` back to the old commit, and the index to the one with the SHA-256
    /// `before`. A file of somebody among them stays, and an old one whose place it took is then
    /// missing.
    ///
    /// Nothing is touched unless all this needs is there. A kill at any point leaves what the next
    /// call goes on from, and where all is as it was, this changes nothing.
    fn take_back(&self, changes: &[Change], before: &str) -> Result<(), Refusal> {
        let (index, copy) = (self.checkout.index(), self.work(BEFORE));
        // The copy takes the place of the index last, so without one the files are back.
        let copied = ProcessGit::path_exists(&copy)?;
        let held = if copied { &copy } else { &index };
        let (sha256, _) = open_file(held)
            .and_then(hash_reader)
            .map_err(|error| failed(held, &error))?;
        if sha256 != before {
            let what = Error::other("is not the index as it was, so nothing is taken back");
            return Err(failed(held, &what));
        }
        for (number, change) in changes.iter().enumerate() {
            let old = self.old(number);
            if change.old.is_some() {
                open_file(&old).map_err(|error| failed(&old, &error))?;
            }
        }
        let root = self.checkout.root();
        for (number, change) in changes.iter().enumerate() {
            if self.checkout.file_stands(&change.path)? {
                self.remove_own(number, change)
                    .map_err(|error| failed(&root.join(&change.path), &error))?;
            }
        }
        for change in changes.iter().filter(|change| change.old.is_none()) {
            remove_empty_above(root, &change.path);
        }
        for (number, Change { path, old, .. }) in changes.iter().enumerate() {
            if old.is_some() && self.checkout.nothing_stands(path)? {
                put_back(root, path, &self.old(number))
                    .map_err(|error| failed(&root.join(path), &error))?;
            }
        }
        if copied {
            std::fs::rename(&copy, &index).map_err(|error| failed(&index, &error))?;
        }
        Ok(())
    }

    /// Remove the file at the path of `change`, unless it is the old one or somebody's: it is of the
    /// service when it holds the beginning of the new one, or of the old one on its way back.
    fn remove_own(&self, number: usize, change: &Change) -> IoResult<()> {
        let place = Beneath::entry(self.checkout.root(), &change.path)?;
        let place = place.address();
        let mut own = false;
        if change.old.is_some() {
            let old = self.old(number);
            if is_same(place, &old)? {
                return Ok(());
            }
            own = begins(open_file(place)?, open_file(&old)?)?;
        }
        if !own && change.new.is_some() {
            let new = Beneath::entry(&self.work(NEW), &change.path)?;
            own = begins(open_file(place)?, open_file(new.address())?)?;
        }
        if own {
            std::fs::remove_file(place)?;
        }
        Ok(())
    }
}

/// `reason` with what else the operator has to know.
fn and(reason: Refusal, what: &str, other: &Refusal) -> Refusal {
    let message = format!("{}; {what}: {}", reason.message, other.message);
    Refusal::new(reason.code, message)
}

/// Write the old file from its `copy` to `path` below `root`, where nothing stands, and the
/// directories above it. Nothing goes through a link.
fn put_back(root: &Path, path: &Path, copy: &Path) -> IoResult<()> {
    let mut above: Vec<&Path> = path.ancestors().skip(1).collect();
    // The last of them is the root, an empty path.
    above.pop();
    for directory in above.into_iter().rev() {
        let made =
            Beneath::entry(root, directory).and_then(|place| std::fs::create_dir(place.address()));
        match made {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
    }
    copy_file(copy, Beneath::entry(root, path)?.address()).map(drop)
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

/// The first of `commits` that is `tip` or an ancestor of it. One the repository has no more is
/// none.
fn first_on(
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
        first_on(repository, commits, tip)
    }

    fn land_commit(&self, commit: &NewCommit<'_>, taken: &CommitId) -> Result<CommitId, Refusal> {
        commit_tree(commit, &format!("{}^{{tree}}", taken.as_str()))
    }

    fn take_back(&self, request: &LandRequest<'_>, to: &CommitId) -> Result<(), Refusal> {
        let running = self.orders()?.lock(&request.id.tree_id())?;
        let done = Landing::of(request, to, &running).and_then(|landing| landing.settle());
        running.retire();
        done
    }

    fn require_movable(&self, request: &LandRequest<'_>) -> Result<(), Refusal> {
        let checkout = Checkout::of(request)?;
        let here = checkout.has_branch()?;
        let lock = checkout.git_dir.join(INDEX_LOCK);
        if ProcessGit::path_exists(&lock)? {
            return Err(stands(&lock));
        }
        if here {
            let changes = changes(request)?;
            let place = self.orders()?.locks.join(LOOKS).join(request.id.as_str());
            let unwritten = |error: Error| failed(&place, &error);
            remove_directory(&place).map_err(unwritten)?;
            private_directory(&place).map_err(unwritten)?;
            let looked = checkout.require_unchanged(&changes, &place.join(INDEX));
            remove_directory(&place).map_err(unwritten)?;
            looked?;
        }
        Ok(())
    }

    fn move_branch(&self, request: &LandRequest<'_>, to: &CommitId) -> Result<(), Refusal> {
        let running = self.orders()?.lock(&request.id.tree_id())?;
        let done = Landing::of(request, to, &running).and_then(|landing| landing.carry());
        running.retire();
        done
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
                files: &to.unwrap(),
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
            files: &commit,
        };
        let (one, two) = (of(0), of(1));
        let take = |request| IndexLock::take(git_dir, request).map_err(|refusal| refusal.code);
        let left = |request| IndexLock::left(git_dir, request).unwrap();
        let path = git_dir.join(INDEX_LOCK);
        assert!(left(&one).is_none());
        take(&one).unwrap().release().unwrap();
        assert!(!path.exists());

        // An earlier try that wrote no file, and one that may have written some.
        for index in [None, Some("abc")] {
            let lock = take(&one).unwrap();
            if let Some(index) = index {
                lock.begin_files(index).unwrap();
            }
            std::fs::hard_link(&path, git_dir.join("worktree-land.one")).unwrap();
            assert_eq!(take(&two).err().as_deref(), Some(CHECKOUT_LOCKED));
            assert!(left(&two).is_none());
            let (again, held) = left(&one).unwrap();
            assert_eq!(held.as_deref(), index);
            again.files_agree().unwrap();
            let (again, held) = left(&one).unwrap();
            assert_eq!(held, None);
            again.release().unwrap();
            assert_eq!(std::fs::read_dir(git_dir).unwrap().count(), 0);
        }
        for foreign in [
            "",
            "worktree land one",
            "worktree land one\nfiles are being written\n",
            "worktree land one\nfiles are being written\nindex abc",
        ] {
            std::fs::write(&path, foreign).unwrap();
            assert!(left(&one).is_none());
            assert!(take(&one).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), foreign);
        }
    }

    /// An order that was killed is taken up from every step, also from those no Git call stands
    /// between.
    #[test]
    fn the_way_back_goes_on_from_every_step() {
        const STEPS: usize = 9;
        let author = b10x_worktree::work::Author::new("A".into(), "a@b".into()).unwrap();
        let id = OrderName::new("one").unwrap();
        for step in 0..STEPS {
            let base = tempfile::tempdir().unwrap();
            let root = &base.path().join("demo");
            let (first, second) = repository(root);
            write(&root.join("staged"), "staged\n");
            done(root, &["add", "staged"]);
            let own = root.join(".git");
            let held = || {
                (
                    std::fs::read(root.join("folder/file")).unwrap(),
                    std::fs::read(own.join(INDEX)).unwrap(),
                    root.join("new").exists(),
                )
            };
            let before = held();
            let (from, to) = (CommitId::new(first), CommitId::new(second));
            let (from, to) = (from.unwrap(), to.unwrap());
            let orders = crate::creation::Orders {
                locks: base.path().join("locks"),
                programs: crate::creation::OrderPrograms::default(),
            };
            let running = orders.lock(&id.tree_id()).unwrap();
            let request = LandRequest {
                repository: root,
                id: &id,
                author: &author,
                branch: "refs/heads/main",
                from: &from,
                files: &to,
            };
            let landing = Landing {
                checkout: Checkout::of(&request).unwrap(),
                to: &to,
                running: &running,
            };
            let changes = changes(&request).unwrap();
            let index = landing.work(INDEX);
            let steps: [&mut dyn FnMut(); STEPS] = [
                &mut || {
                    IndexLock::take(&own, &request).unwrap();
                    private_directory(&own.join(WORK)).unwrap();
                },
                &mut || {
                    let checkout = &landing.checkout;
                    checkout.require_unchanged(&changes, &index).unwrap();
                    landing.keep(&changes).unwrap();
                },
                &mut || {
                    let (lock, _) = IndexLock::left(&own, &request).unwrap().unwrap();
                    let copy = std::fs::read(landing.work(BEFORE)).unwrap();
                    lock.begin_files(&hash_reader(&*copy).unwrap().0).unwrap();
                },
                &mut || landing.write_files(&index).unwrap(),
                &mut || std::fs::remove_file(root.join("folder/file")).unwrap(),
                &mut || write(&root.join("folder/file"), "orig"),
                &mut || {
                    let copy = std::fs::read(landing.work(BEFORE)).unwrap();
                    let sha256 = hash_reader(&*copy).unwrap().0;
                    landing.take_back(&changes, &sha256).unwrap();
                },
                &mut || {
                    let (lock, _) = IndexLock::left(&own, &request).unwrap().unwrap();
                    lock.files_agree().unwrap();
                },
                &mut || std::fs::remove_dir_all(landing.work(OLD)).unwrap(),
            ];
            for run in steps.into_iter().take(step + 1) {
                run();
            }
            landing.settle().unwrap();
            assert_eq!(held(), before, "{step}");
            for name in [INDEX_LOCK, WORK] {
                assert!(!own.join(name).exists(), "{step}: {name}");
            }
        }
    }
}
