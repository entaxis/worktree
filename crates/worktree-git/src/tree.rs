//! Git in a managed tree, with the settings of the repository the record names.
//!
//! A managed tree belongs to the repository its record names, and Git runs there with the settings
//! of that repository. [`ManagedTree::prove`] compares the tree's `.git` with what `git worktree
//! add` wrote, without Git, and every command gets the administrative directory that comparison
//! found. No command here looks for its repository in a tree.

use crate::beneath::{Beneath, open_file, unreadable};
use crate::{ProcessGit, path_from_git_bytes, process};
use b10x_worktree::{SUBMODULES_TOO_DEEP, TREE_TOO_LARGE, without_answer};
use b10x_worktree_domain::Refusal;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The refusal of a tree whose `.git` is not the one `git worktree add` made for it.
const GIT_FILE_MISMATCH: &str = "worktree-git-file-mismatch";

/// Settings under which a Git command starts no hook, be it a file of a hooks directory, one the
/// configuration names (Git 2.55 and later can switch those off per event), or a file system
/// monitor. A repository can keep each of them in the files of a tree.
const NO_HOOKS: [&str; 12] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "hook.post-checkout.enabled=false",
    "-c",
    "hook.post-index-change.enabled=false",
    "-c",
    "hook.pre-auto-gc.enabled=false",
    "-c",
    "hook.reference-transaction.enabled=false",
];

const GIT_ENTRY: &str = ".git";

/// The refusal of an index that records a submodule outside its tree or in a Git directory.
const SUBMODULE_PATH_INVALID: &str = "submodule-path-invalid";

/// The most submodules one lies in, itself included, that are looked into. Each holds descriptors
/// and a scratch directory while the ones in it are asked.
const SUBMODULE_LEVELS: u32 = 16;

/// The longest file naming one path that is read: a path is at most 4096 bytes on Linux.
const PATH_FILE_LIMIT: u64 = 64 * 1024;

/// The longest line of the packed refs of a submodule that is read, its line end included.
const REF_LINE_LIMIT: u64 = 64 * 1024;

/// A `git` command that starts no hook. The one command of this tool that may start one is the
/// `git worktree add` of a person's `create`.
///
/// In a process that serves orders it also takes no setting of Git from the environment, and gets
/// nothing over any transport, not even content a partial clone left out ([`may_fetch`]).
pub(crate) fn git() -> Command {
    let mut command = process::git();
    command.args(NO_HOOKS);
    if process::serves_orders() {
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"GIT_") {
                command.env_remove(name);
            }
        }
        for (name, value) in NO_TRANSPORT {
            command.env(name, value);
        }
    }
    command
}

/// What keeps a Git command from every remote: no transport is allowed, and content a partial
/// clone left out is not asked for.
const NO_TRANSPORT: [(&str, &str); 2] = [("GIT_ALLOW_PROTOCOL", ""), ("GIT_NO_LAZY_FETCH", "1")];

/// Let `command` get content a partial clone left out. The checkout of an ordered commit needs it.
pub(crate) fn may_fetch(command: &mut Command) {
    for (name, _) in NO_TRANSPORT {
        command.env_remove(name);
    }
}

/// A linked tree whose `.git` file names an administrative directory of the recorded repository
/// that names the tree back.
#[derive(Debug, Clone)]
pub(crate) struct ManagedTree {
    path: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl ManagedTree {
    /// Compare the `.git` of `worktree` with what `git worktree add` wrote for it in the
    /// repository whose primary checkout is `repository`. No Git runs.
    pub(crate) fn prove(repository: &Path, worktree: &Path) -> Result<Self, Refusal> {
        Self::observe(repository, worktree).map_err(|reason| {
            Refusal::new(
                GIT_FILE_MISMATCH,
                format!(
                    "{}: {reason}, so it is not what `git worktree add` made for this tree in {} \
                     and no Git command was run in the tree; `git worktree repair <tree>`, run in \
                     that repository, writes the tree's .git file again",
                    worktree.display(),
                    repository.display()
                ),
            )
        })
    }

    fn observe(repository: &Path, worktree: &Path) -> Result<Self, String> {
        let path = canonical(worktree)?;
        let common_dir = common_directory(repository)?;
        let git_dir = canonical(&path.join(git_file_target(&path.join(GIT_ENTRY))?))?;
        let trees = common_dir.join("worktrees");
        if git_dir.parent() != Some(canonical(&trees)?.as_path()) {
            return Err(format!(
                "its .git leads to {}, which is not directly below {}",
                git_dir.display(),
                trees.display()
            ));
        }
        let back = git_dir.join(path_file(&git_dir.join("gitdir"))?);
        let named = match (back.parent(), back.file_name()) {
            (Some(parent), Some(name)) if name == GIT_ENTRY => canonical(parent)?,
            _ => back.clone(),
        };
        if named != path {
            return Err(format!(
                "its .git leads to {}, which belongs to the tree {}",
                git_dir.display(),
                named.display()
            ));
        }
        let common = canonical(&git_dir.join(path_file(&git_dir.join("commondir"))?))?;
        if common != common_dir {
            return Err(format!(
                "its .git leads to {}, which belongs to the repository {}",
                git_dir.display(),
                common.display()
            ));
        }
        Ok(Self {
            path,
            git_dir,
            common_dir,
        })
    }

    /// The canonical root of the tree.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The tree's administrative directory.
    pub(crate) fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// The repository's own Git directory.
    pub(crate) fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    /// A `git` command in the tree that is told its repository and does not look for one.
    ///
    pub(crate) fn git(&self) -> Command {
        let mut command = git();
        command
            .arg("-C")
            .arg(&self.path)
            .env("GIT_DIR", &self.git_dir)
            .env("GIT_WORK_TREE", &self.path);
        command
    }

    pub(crate) fn output_bytes<I, S>(&self, args: I) -> Result<Vec<u8>, Refusal>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        ProcessGit::finished(self.git().args(args))
    }

    /// What Git writes in the tree for a command that lists paths and at most their state.
    pub(crate) fn listing<I, S>(&self, args: I) -> Result<Vec<u8>, Refusal>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        process::listing(self.git().args(args))
    }

    pub(crate) fn output<I, S>(&self, args: I) -> Result<String, Refusal>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        String::from_utf8(self.output_bytes(args)?)
            .map_err(|error| Refusal::new("git-output-not-utf8", error.to_string()))
    }

    /// `git status --porcelain=v1 -z` with `options`, a change inside a submodule included.
    ///
    /// Git answers for a submodule by running `git status` inside it, with the submodule's own
    /// settings. It is told not to, and [`submodule_changed`] answers instead.
    pub(crate) fn status(&self, options: &[&str]) -> Result<Vec<u8>, Refusal> {
        let mut status = self.listing(
            [
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "-z",
                "--ignore-submodules=dirty",
            ]
            .iter()
            .chain(options),
        )?;
        let root = Checkout::root(&self.path)?;
        let mut refs = RefRoom::of_a_look();
        for path in root.recorded_submodules(&mut self.git())? {
            if let Some(submodule) = root.submodule(&path)?
                && submodule.changed(&mut refs)?
            {
                add_worktree_change(&mut status, path.as_os_str().as_encoded_bytes());
            }
        }
        Ok(status)
    }

    /// The repository `root` itself, for a test that needs no linked tree.
    #[cfg(test)]
    pub(crate) fn of_repository(root: &Path) -> Self {
        Self {
            path: root.to_path_buf(),
            git_dir: root.join(GIT_ENTRY),
            common_dir: root.join(GIT_ENTRY),
        }
    }
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// The bytes of a small regular file, read without following a symbolic link at `path`.
pub(crate) fn small_file(path: &Path) -> Result<Vec<u8>, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let mut bytes = Vec::new();
    open_file(path)
        .and_then(|file| file.take(PATH_FILE_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(failed)?;
    if bytes.len() as u64 > PATH_FILE_LIMIT {
        return Err(format!("{} is too large to name a path", path.display()));
    }
    Ok(bytes)
}

/// The path `contents` is, without the line end Git writes after it.
fn named_path(file: &Path, contents: &[u8]) -> Result<PathBuf, String> {
    let end = contents
        .iter()
        .rposition(|byte| !matches!(byte, b'\n' | b'\r'))
        .map_or(0, |last| last + 1);
    path_from_git_bytes(&contents[..end]).map_err(|_| format!("{} names no path", file.display()))
}

/// The path a file of an administrative directory holds (`gitdir`, `commondir`).
fn path_file(path: &Path) -> Result<PathBuf, String> {
    named_path(path, &small_file(path)?)
}

/// The path a `.git` file leads to.
fn git_file_target(path: &Path) -> Result<PathBuf, String> {
    let contents = small_file(path)?;
    let target = contents
        .strip_prefix(b"gitdir: ")
        .ok_or_else(|| format!("{} names no Git directory", path.display()))?;
    named_path(path, target)
}

/// The Git directory of the primary checkout `repository`: its `.git`, or what that file names.
fn common_directory(repository: &Path) -> Result<PathBuf, String> {
    let entry = repository.join(GIT_ENTRY);
    if entry.is_dir() {
        canonical(&entry)
    } else {
        canonical(&repository.join(git_file_target(&entry)?))
    }
}

/// The root of a tree or a submodule in it, held open from the moment it was looked at. Whatever
/// takes its place later is not what is asked.
struct Checkout {
    /// What a message calls it.
    name: PathBuf,
    place: Beneath,
    /// How many submodules it lies in, itself included.
    level: u32,
}

impl Checkout {
    fn root(tree: &Path) -> Result<Self, Refusal> {
        Ok(Self {
            name: tree.to_path_buf(),
            place: Beneath::directory(tree, Path::new(""))
                .map_err(|error| unreadable(tree, &error))?,
            level: 0,
        })
    }

    /// The submodule at `path` when its directory holds a `.git`. One behind a link is none: Git
    /// takes it for deleted. One nested too deep is refused before anything asks Git about it.
    fn submodule(&self, path: &Path) -> Result<Option<Self>, Refusal> {
        let name = self.name.join(path);
        let opened = self.place.inside(path).and_then(|place| {
            std::fs::symlink_metadata(place.address().join(GIT_ENTRY)).map(|_| place)
        });
        let level = self.level + 1;
        match opened {
            Ok(_) if level > SUBMODULE_LEVELS => Err(Refusal::new(
                SUBMODULES_TOO_DEEP,
                format!(
                    "{}: submodules are looked into {SUBMODULE_LEVELS} levels deep",
                    name.display()
                ),
            )),
            Ok(place) => Ok(Some(Self { name, place, level })),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Ok(None)
            }
            Err(error) => Err(unreadable(&name, &error)),
        }
    }

    /// The paths of the submodules the index of `git` records. An index may have been written by
    /// anybody, so a path in it that Git would not have put there is refused.
    fn recorded_submodules(&self, git: &mut Command) -> Result<BTreeSet<PathBuf>, Refusal> {
        let mut recorded = BTreeSet::new();
        let listing = ProcessGit::finished(git.args(["ls-files", "-z", "--stage"]))?;
        for entry in listing.split(|byte| *byte == 0) {
            if !entry.starts_with(b"160000 ") {
                continue;
            }
            let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
                continue;
            };
            let path = path_from_git_bytes(&entry[tab + 1..])?;
            let mut names = path.as_os_str().as_encoded_bytes().split(|b| *b == b'/');
            if names.any(|name| {
                matches!(name, b"" | b"." | b"..")
                    || name.eq_ignore_ascii_case(GIT_ENTRY.as_bytes())
            }) {
                return Err(Refusal::new(
                    SUBMODULE_PATH_INVALID,
                    format!(
                        "{}: its index records a submodule at {}, which is no path of a submodule",
                        self.name.display(),
                        path.display()
                    ),
                ));
            }
            recorded.insert(path);
        }
        Ok(recorded)
    }

    /// Whether this submodule holds anything its HEAD does not, at any depth; one that cannot be
    /// read counts as changed. An index with a path that is refused, submodules nested too deep,
    /// packed refs that `refs` has no room for, and a Git call without an answer say nothing about it.
    fn changed(&self, refs: &mut RefRoom) -> Result<bool, Refusal> {
        let Some(view) = SubmoduleView::of(&self.place, refs)? else {
            return Ok(true);
        };
        let refused = |refusal: &Refusal| {
            [SUBMODULE_PATH_INVALID, SUBMODULES_TOO_DEEP, TREE_TOO_LARGE]
                .contains(&refusal.code.as_str())
                || without_answer(refusal)
        };
        match view.changed(self, refs) {
            Err(refusal) if !refused(&refusal) => Ok(true),
            looked => looked,
        }
    }
}

/// A scratch Git directory with settings of its own that reads a submodule's index and objects
/// and holds a copy of its HEAD and its `info/exclude`. The submodule's settings are not read and
/// nothing in it is written.
struct SubmoduleView {
    scratch: tempfile::TempDir,
    git_dir: Beneath,
}

/// The room for the packed refs of the submodules that one look at a tree reads. A service for
/// orders takes as many bytes of them as of the files of a tree.
struct RefRoom {
    left: u64,
}

impl RefRoom {
    fn of_a_look() -> Self {
        Self {
            left: process::file_bytes(),
        }
    }

    fn take(&mut self, bytes: u64, path: &Path) -> Result<(), Refusal> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or_else(|| Self::too_large(path, "larger than the settings allow"))?;
        Ok(())
    }

    fn too_large(path: &Path, what: &str) -> Refusal {
        Refusal::new(
            TREE_TOO_LARGE,
            format!("{}: the refs of a submodule are {what}", path.display()),
        )
    }
}

impl SubmoduleView {
    /// `None` when the submodule at `root` has no such state to copy.
    fn of(root: &Beneath, refs: &mut RefRoom) -> Result<Option<Self>, Refusal> {
        let Some(git_dir) = Self::state(root) else {
            return Ok(None);
        };
        let head = submodule_head(git_dir.address(), refs)?;
        Ok(head.and_then(|head| Self::copy(git_dir, &head)))
    }

    /// The Git directory of the submodule at `root`, when it is one of its own.
    fn state(root: &Beneath) -> Option<Beneath> {
        let entry = root.address().join(GIT_ENTRY);
        let git_dir = if std::fs::symlink_metadata(&entry).ok()?.is_dir() {
            root.inside(Path::new(GIT_ENTRY)).ok()?
        } else {
            let named = root.address().join(git_file_target(&entry).ok()?);
            Beneath::directory(&canonical(&named).ok()?, Path::new("")).ok()?
        };
        let linked = std::fs::symlink_metadata(git_dir.address().join("commondir")).is_ok();
        (!linked).then_some(git_dir)
    }

    fn copy(git_dir: Beneath, head: &str) -> Option<Self> {
        let state = git_dir.address();
        if !std::fs::symlink_metadata(state.join("index"))
            .ok()?
            .is_file()
        {
            return None;
        }
        let scratch = tempfile::tempdir().ok()?;
        let own = scratch.path();
        for directory in ["objects", "refs", "info"] {
            std::fs::create_dir(own.join(directory)).ok()?;
        }
        if let Ok(exclude) = small_file(&state.join("info/exclude")) {
            std::fs::write(own.join("info/exclude"), exclude).ok()?;
        }
        std::fs::write(own.join("HEAD"), format!("{head}\n")).ok()?;
        let (version, format) = if head.len() == 64 {
            (1, "[extensions]\n\tobjectFormat = sha256\n")
        } else {
            (0, "")
        };
        let settings =
            format!("[core]\n\trepositoryformatversion = {version}\n\tbare = false\n{format}");
        std::fs::write(own.join("config"), settings).ok()?;
        Some(Self { scratch, git_dir })
    }

    /// A Git command on the submodule at `root`.
    fn git(&self, root: &Beneath) -> Command {
        let (root, state) = (
            root.address_for_a_child(),
            self.git_dir.address_for_a_child(),
        );
        let mut command = git();
        command
            .arg("-C")
            .arg(&root)
            .env("GIT_DIR", self.scratch.path())
            .env("GIT_WORK_TREE", &root)
            .env("GIT_INDEX_FILE", state.join("index"))
            .env("GIT_OBJECT_DIRECTORY", state.join("objects"));
        command
    }

    fn changed(&self, checkout: &Checkout, refs: &mut RefRoom) -> Result<bool, Refusal> {
        let status = process::listing(self.git(&checkout.place).args([
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
        ]))?;
        if !status.is_empty() {
            return Ok(true);
        }
        for path in checkout.recorded_submodules(&mut self.git(&checkout.place))? {
            if let Some(submodule) = checkout.submodule(&path)?
                && submodule.changed(refs)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The commit a submodule's HEAD names, read from its files: directly, or through one loose or
/// packed branch. Packed refs that are too large are refused.
fn submodule_head(git_dir: &Path, refs: &mut RefRoom) -> Result<Option<String>, Refusal> {
    let object = |bytes: &[u8]| {
        let id = std::str::from_utf8(bytes).ok()?.trim_end().to_owned();
        ProcessGit::validate_object_id(&id).ok().map(|()| id)
    };
    let Ok(head) = small_file(&git_dir.join("HEAD")) else {
        return Ok(None);
    };
    let Some(branch) = head.strip_prefix(b"ref: ") else {
        return Ok(object(&head));
    };
    let Ok(branch) = std::str::from_utf8(branch).map(str::trim_end) else {
        return Ok(None);
    };
    if !branch.starts_with("refs/") || branch.split('/').any(|part| part == "..") {
        return Ok(None);
    }
    if let Ok(loose) = small_file(&git_dir.join(branch)) {
        return Ok(object(&loose));
    }
    let id = packed_ref(&git_dir.join("packed-refs"), branch, refs)?;
    Ok(id.and_then(|id| object(&id)))
}

/// What the packed refs at `path` say for `branch`. No line is kept that is longer than one may be,
/// and the whole file takes its room, however much of it is read and whatever it grows by meanwhile.
fn packed_ref(path: &Path, branch: &str, refs: &mut RefRoom) -> Result<Option<Vec<u8>>, Refusal> {
    let opened = open_file(path).and_then(|file| Ok((file.metadata()?.len(), file)));
    let Ok((mut taken, file)) = opened else {
        return Ok(None);
    };
    refs.take(taken, path)?;
    let mut lines = BufReader::new(file);
    let mut line = Vec::new();
    let mut read = 0;
    loop {
        line.clear();
        let Ok(length) = (&mut lines)
            .take(REF_LINE_LIMIT + 1)
            .read_until(b'\n', &mut line)
        else {
            return Ok(None);
        };
        if length == 0 {
            return Ok(None);
        }
        read += length as u64;
        if read > taken {
            refs.take(read - taken, path)?;
            taken = read;
        }
        if length as u64 > REF_LINE_LIMIT {
            return Err(RefRoom::too_large(path, "in a line that is too long"));
        }
        let mut fields = line.trim_ascii_end().splitn(2, |byte| *byte == b' ');
        if let (Some(id), Some(name)) = (fields.next(), fields.next())
            && name == branch.as_bytes()
        {
            return Ok(Some(id.to_vec()));
        }
    }
}

/// Mark `path` as changed in the working tree in porcelain records, as Git itself would.
fn add_worktree_change(status: &mut Vec<u8>, path: &[u8]) {
    let mut start = 0;
    while start < status.len() {
        let length = status[start..]
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(status.len() - start);
        let record = &mut status[start..start + length];
        if record.len() > 3 && record[2] == b' ' && &record[3..] == path {
            if record[1] == b' ' {
                record[1] = b'M';
            }
            return;
        }
        start += length + 1;
    }
    status.extend_from_slice(b" M ");
    status.extend_from_slice(path);
    status.push(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(path: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }

    /// A repository with one commit at `<root>/<name>`.
    fn repository(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir(&path).unwrap();
        git(&path, &["init", "--quiet"]);
        std::fs::write(path.join("source"), format!("{name}\n")).unwrap();
        git(&path, &["add", "."]);
        git(&path, &["commit", "--quiet", "-m", name]);
        path
    }

    #[test]
    fn a_proven_tree_keeps_its_repository_when_its_git_file_changes() {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let recorded = repository(&base, "recorded");
        let other = repository(&base, "other");
        let path = base.join("tree");
        git(
            &recorded,
            &["worktree", "add", "--detach", path.to_str().unwrap()],
        );
        let tree = ManagedTree::prove(&recorded, &path).unwrap();
        let head = tree.output(["rev-parse", "HEAD"]).unwrap();
        std::fs::write(
            path.join(".git"),
            format!("gitdir: {}\n", other.join(".git").display()),
        )
        .unwrap();

        assert_ne!(head.trim(), git(&path, &["rev-parse", "HEAD"]));
        assert_eq!(tree.output(["rev-parse", "HEAD"]).unwrap(), head);
        assert_eq!(tree.status(&[]).unwrap(), b"");
        let refusal = ManagedTree::prove(&recorded, &path).unwrap_err();
        assert_eq!(refusal.code, GIT_FILE_MISMATCH);
        assert!(refusal.message.contains(path.to_str().unwrap()));
    }

    #[test]
    fn relative_paths_in_both_files_are_the_same_tree() {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let recorded = repository(&base, "recorded");
        let path = base.join("tree");
        git(
            &recorded,
            &["worktree", "add", "--detach", path.to_str().unwrap()],
        );
        std::fs::write(
            path.join(".git"),
            "gitdir: ../recorded/.git/worktrees/tree\n",
        )
        .unwrap();
        std::fs::write(
            recorded.join(".git/worktrees/tree/gitdir"),
            "../../../../tree/.git\n",
        )
        .unwrap();

        let tree = ManagedTree::prove(&recorded, &path).unwrap();
        assert_eq!(tree.path(), path);
        assert_eq!(tree.git_dir(), recorded.join(".git/worktrees/tree"));
        assert_eq!(tree.common_dir(), recorded.join(".git"));
    }

    /// The submodules found in `path` when its index names one at `place`. Git writes no index
    /// with some of these places, so the entry is made at `free`, of the same length, first.
    fn submodules_at(path: &Path, free: &str, place: &str) -> Result<BTreeSet<PathBuf>, Refusal> {
        assert_eq!(free.len(), place.len());
        let head = git(path, &["rev-parse", "HEAD"]);
        let entry = format!("160000,{head},{free}");
        git(path, &["update-index", "--add", "--cacheinfo", &entry]);
        let index = path.join(".git/index");
        let mut bytes = std::fs::read(&index).unwrap();
        let at = bytes
            .windows(free.len())
            .position(|window| window == free.as_bytes())
            .unwrap();
        bytes[at..at + place.len()].copy_from_slice(place.as_bytes());
        std::fs::write(&index, bytes).unwrap();
        let mut command = Command::new("git");
        let root = Checkout::root(path)?;
        let mut found = root.recorded_submodules(command.arg("-C").arg(path))?;
        found.retain(|recorded| root.submodule(recorded).unwrap().is_some());
        Ok(found)
    }

    fn has_changed(checkout: &Checkout) -> bool {
        checkout.changed(&mut RefRoom::of_a_look()).unwrap()
    }

    fn submodule_changed(path: &Path) -> bool {
        has_changed(&Checkout::root(path).unwrap())
    }

    #[test]
    fn a_submodule_lies_in_the_tree_that_records_it() {
        let root = tempfile::tempdir().unwrap();
        repository(root.path(), "x");
        for (name, free, place) in [
            ("above", "aa/x", "../x"),
            ("within", "a/aa/x", "a/../x"),
            ("absolute", "aa/x", "/a/x"),
            ("git", "aaaa/x", ".git/x"),
            ("other-case", "a/aaaa", "a/.GiT"),
        ] {
            let path = repository(root.path(), name);
            let refusal = submodules_at(&path, free, place).unwrap_err();
            assert_eq!(refusal.code, SUBMODULE_PATH_INVALID, "{name}");
        }
    }

    #[test]
    fn a_submodule_behind_a_link_is_not_looked_into() {
        let root = tempfile::tempdir().unwrap();
        let path = repository(root.path(), "loop");
        std::os::unix::fs::symlink("..", path.join("up")).unwrap();
        assert!(path.join("up/loop/.git").is_dir());
        let found = submodules_at(&path, "up/loop", "up/loop").unwrap();
        assert_eq!(found, BTreeSet::new());
    }

    /// Move what is at `path` to `away` and put a link to `target` in its place.
    #[cfg(target_os = "linux")]
    fn swap(path: &Path, away: &Path, target: &Path) {
        std::fs::rename(path, away).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_submodule_is_the_directory_that_was_looked_at() {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let clean = repository(&base, "clean");
        let changed = repository(&base, "changed");
        std::fs::write(changed.join("source"), "another\n").unwrap();
        let tree = base.join("tree");
        std::fs::create_dir(&tree).unwrap();
        for (name, target, holds_a_change) in [("a", &changed, false), ("b", &clean, true)] {
            let path = repository(&tree, name);
            if holds_a_change {
                std::fs::write(path.join("source"), "another\n").unwrap();
            }
            let looked_at = Checkout::root(&tree).unwrap();
            let looked_at = looked_at.submodule(Path::new(name)).unwrap().unwrap();
            swap(&path, &base.join(name), target);
            assert_eq!(has_changed(&looked_at), holds_a_change, "{name}");
            assert_eq!(submodule_changed(target), !holds_a_change, "{name}");
        }

        // The state of the submodule is that of the look too.
        let path = repository(&tree, "c");
        let looked_at = Checkout::root(&path).unwrap();
        let mut refs = RefRoom::of_a_look();
        let view = SubmoduleView::of(&looked_at.place, &mut refs);
        let view = view.unwrap().unwrap();
        let other = repository(&base, "other").join(".git");
        swap(&path.join(".git"), &base.join("away"), &other);
        assert!(!view.changed(&looked_at, &mut refs).unwrap());
    }

    /// The repository `name` in `root` with one submodule in the other below it, `levels` of them,
    /// each at `s` and recorded with the commit it stands at.
    fn nested(root: &Path, name: &str, levels: usize) -> PathBuf {
        let top = repository(root, name);
        let mut paths = vec![top.clone()];
        for _ in 0..levels {
            let above = paths.last().unwrap().clone();
            paths.push(repository(&above, "s"));
        }
        for pair in paths.windows(2).rev() {
            let head = git(&pair[1], &["rev-parse", "HEAD"]);
            let entry = format!("160000,{head},s");
            git(&pair[0], &["update-index", "--add", "--cacheinfo", &entry]);
            git(&pair[0], &["commit", "--quiet", "-m", "holds s"]);
        }
        top
    }

    #[test]
    fn submodules_are_looked_into_sixteen_levels_deep() {
        let root = tempfile::tempdir().unwrap();
        let asked = |path: &Path| ManagedTree::of_repository(path).status(&[]);
        let deepest = nested(root.path(), "a", 16);
        assert_eq!(asked(&deepest).unwrap(), b"");
        std::fs::write(deepest.join(["s"; 16].join("/")).join("source"), "x\n").unwrap();
        assert_eq!(asked(&deepest).unwrap(), b" M s\0");

        let refusal = asked(&nested(root.path(), "b", 17)).unwrap_err();
        assert_eq!(refusal.code, SUBMODULES_TOO_DEEP);
    }

    #[test]
    fn a_change_in_a_submodule_is_one_record_beside_git_s_own() {
        let mut status = b"M  sub\0?? sub2\0".to_vec();
        add_worktree_change(&mut status, b"sub");
        add_worktree_change(&mut status, b"other");
        assert_eq!(status, b"MM sub\0?? sub2\0 M other\0");
    }

    #[test]
    fn a_submodule_head_is_read_through_a_loose_and_a_packed_branch() {
        let root = tempfile::tempdir().unwrap();
        let path = repository(root.path(), "sub");
        let head = git(&path, &["rev-parse", "HEAD"]);
        let git_dir = path.join(".git");
        let named = || submodule_head(&git_dir, &mut RefRoom::of_a_look()).unwrap();
        assert_eq!(named(), Some(head.clone()));
        assert!(!submodule_changed(&path));
        git(&path, &["pack-refs", "--all"]);
        assert_eq!(named(), Some(head.clone()));
        git(&path, &["checkout", "--quiet", "--detach"]);
        assert_eq!(named(), Some(head));
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/absent\n").unwrap();
        assert_eq!(named(), None);
        assert!(submodule_changed(&path));
    }

    #[test]
    fn packed_refs_are_read_within_their_room() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("packed-refs");
        let asked = |room: u64| {
            let mut refs = RefRoom { left: room };
            packed_ref(&path, "refs/heads/a", &mut refs)
                .map(|id| (id, refs.left))
                .map_err(|refusal| refusal.code)
        };
        assert_eq!(asked(0), Ok((None, 0)), "no file");

        let longest = "#".repeat(64 * 1024 - 1);
        let text = format!("{longest}\n12 refs/heads/a\n34 refs/heads/b\n");
        std::fs::write(&path, &text).unwrap();
        let length = text.len() as u64;
        assert_eq!(asked(length + 7), Ok((Some(b"12".to_vec()), 7)));
        assert_eq!(asked(length - 1), Err(TREE_TOO_LARGE.into()));

        // One octet more, with a line end and without one.
        for end in ["\n12 refs/heads/a\n", ""] {
            std::fs::write(&path, format!("{longest}##{end}")).unwrap();
            assert_eq!(asked(u64::MAX), Err(TREE_TOO_LARGE.into()));
        }
    }
}
