//! Git in a managed tree, with the settings of the repository the record names.
//!
//! A managed tree belongs to the repository its record names, and Git runs there with the settings
//! of that repository. [`ManagedTree::prove`] compares the tree's `.git` with what `git worktree
//! add` wrote, without Git, and every command gets the administrative directory that comparison
//! found. No command here looks for its repository in a tree.

use crate::beneath::{Beneath, open_file};
use crate::{ProcessGit, path_from_git_bytes, process};
use b10x_worktree::without_answer;
use b10x_worktree_domain::Refusal;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, Read as _};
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

/// The longest file naming one path that is read: a path is at most 4096 bytes on Linux.
const PATH_FILE_LIMIT: u64 = 64 * 1024;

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
        let mut status = self.output_bytes(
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
        for submodule in populated_submodules(&self.path, &mut self.git())? {
            if submodule_changed(&self.path.join(&submodule))? {
                add_worktree_change(&mut status, submodule.as_os_str().as_encoded_bytes());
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
fn small_file(path: &Path) -> Result<Vec<u8>, String> {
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

/// The submodules the index of `git` records whose directories below `root` hold a `.git`. A
/// submodule behind a link is none: Git takes it for deleted. An index may have been written by
/// anybody, so a path in it that Git would not have put there is refused.
fn populated_submodules(root: &Path, git: &mut Command) -> Result<BTreeSet<PathBuf>, Refusal> {
    let mut populated = BTreeSet::new();
    let listing = ProcessGit::finished(git.args(["ls-files", "-z", "--stage"]))?;
    for entry in listing.split(|byte| *byte == 0) {
        if !entry.starts_with(b"160000 ") {
            continue;
        }
        let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let path = path_from_git_bytes(&entry[tab + 1..])?;
        let names = path.as_os_str().as_encoded_bytes().split(|b| *b == b'/');
        if names.into_iter().any(|name| {
            matches!(name, b"" | b"." | b"..") || name.eq_ignore_ascii_case(GIT_ENTRY.as_bytes())
        }) {
            return Err(Refusal::new(
                SUBMODULE_PATH_INVALID,
                format!(
                    "{}: its index records a submodule at {}, which is no path of a submodule",
                    root.display(),
                    path.display()
                ),
            ));
        }
        if Beneath::entry(root, &path.join(GIT_ENTRY))
            .is_ok_and(|entry| std::fs::symlink_metadata(entry.address()).is_ok())
        {
            populated.insert(path);
        }
    }
    Ok(populated)
}

/// Whether the submodule at `root` holds anything its HEAD does not, at any depth; one that
/// cannot be read counts as changed. An index with a path that is refused, and a Git call without
/// an answer, say nothing about it.
fn submodule_changed(root: &Path) -> Result<bool, Refusal> {
    let Some(view) = SubmoduleView::of(root) else {
        return Ok(true);
    };
    match view.changed(root) {
        Err(refusal) if refusal.code != SUBMODULE_PATH_INVALID && !without_answer(&refusal) => {
            Ok(true)
        }
        looked => looked,
    }
}

/// A scratch Git directory with settings of its own that reads a submodule's index and objects
/// and holds a copy of its HEAD and its `info/exclude`. The submodule's settings are not read and
/// nothing in it is written.
struct SubmoduleView {
    scratch: tempfile::TempDir,
    git_dir: PathBuf,
}

impl SubmoduleView {
    /// `None` when the submodule at `root` has no such state to copy.
    fn of(root: &Path) -> Option<Self> {
        let entry = root.join(GIT_ENTRY);
        let git_dir = if std::fs::symlink_metadata(&entry).ok()?.is_dir() {
            entry
        } else {
            canonical(&root.join(git_file_target(&entry).ok()?)).ok()?
        };
        if std::fs::symlink_metadata(git_dir.join("commondir")).is_ok() {
            return None;
        }
        let head = submodule_head(&git_dir)?;
        if !std::fs::symlink_metadata(git_dir.join("index"))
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
        if let Ok(exclude) = small_file(&git_dir.join("info/exclude")) {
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
    fn git(&self, root: &Path) -> Command {
        let mut command = git();
        command
            .arg("-C")
            .arg(root)
            .env("GIT_DIR", self.scratch.path())
            .env("GIT_WORK_TREE", root)
            .env("GIT_INDEX_FILE", self.git_dir.join("index"))
            .env("GIT_OBJECT_DIRECTORY", self.git_dir.join("objects"));
        command
    }

    fn changed(&self, root: &Path) -> Result<bool, Refusal> {
        let status = ProcessGit::finished(self.git(root).args([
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
        for submodule in populated_submodules(root, &mut self.git(root))? {
            if submodule_changed(&root.join(submodule))? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The commit a submodule's HEAD names, read from its files: directly, or through one loose or
/// packed branch.
fn submodule_head(git_dir: &Path) -> Option<String> {
    let object = |bytes: &[u8]| {
        let id = std::str::from_utf8(bytes).ok()?.trim_end().to_owned();
        ProcessGit::validate_object_id(&id).ok().map(|()| id)
    };
    let head = small_file(&git_dir.join("HEAD")).ok()?;
    let Some(branch) = head.strip_prefix(b"ref: ") else {
        return object(&head);
    };
    let branch = std::str::from_utf8(branch).ok()?.trim_end();
    if !branch.starts_with("refs/") || branch.split('/').any(|part| part == "..") {
        return None;
    }
    if let Ok(loose) = small_file(&git_dir.join(branch)) {
        return object(&loose);
    }
    BufReader::new(open_file(&git_dir.join("packed-refs")).ok()?)
        .lines()
        .map_while(Result::ok)
        .find_map(|line| {
            let (id, name) = line.split_once(' ')?;
            (name == branch).then(|| id.to_owned())
        })
        .and_then(|id| object(id.as_bytes()))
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
        populated_submodules(path, command.arg("-C").arg(path))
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
        assert_eq!(submodule_head(&git_dir), Some(head.clone()));
        assert!(!submodule_changed(&path).unwrap());
        git(&path, &["pack-refs", "--all"]);
        assert_eq!(submodule_head(&git_dir), Some(head.clone()));
        git(&path, &["checkout", "--quiet", "--detach"]);
        assert_eq!(submodule_head(&git_dir), Some(head));
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/absent\n").unwrap();
        assert_eq!(submodule_head(&git_dir), None);
        assert!(submodule_changed(&path).unwrap());
    }
}
