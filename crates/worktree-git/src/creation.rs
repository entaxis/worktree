//! Creation of a linked tree that a kill can interrupt at any point and a later call takes up.
//!
//! For the orders of a program, `git worktree add` starts no hook and holds the lock of its tree as
//! standard input. A Git process that outlives its caller therefore keeps the lock until it ends,
//! and no second one starts for the tree meanwhile.

use crate::process::{self, Input};
use crate::tree::{ManagedTree, git, may_fetch};
use crate::{ProcessGit, gitfile_points_into};
use b10x_worktree::{CREATION_RUNNING, FILTER_IN_TREE, FILTER_NOT_ALLOWED, GitPort as _};
use b10x_worktree_domain::{CreatePlan, Refusal, WorktreeId, runs_file_of_tree};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// The lock of one tree's creation, held while the value or a Git process that got it lives.
pub(crate) struct CreationLock {
    file: File,
    path: PathBuf,
}

impl CreationLock {
    fn try_take(directory: &Path, id: &WorktreeId) -> Result<Option<Self>, Refusal> {
        let failed =
            |error: std::io::Error| Refusal::new("creation-lock-failed", error.to_string());
        std::fs::create_dir_all(directory).map_err(failed)?;
        let path = directory.join(format!("{id}.lock"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(failed)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { file, path })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(failed(error)),
        }
    }

    /// Hand the lock to `command` as its standard input.
    fn lend(&self, command: &mut Command) -> Result<(), Refusal> {
        let held = self
            .file
            .try_clone()
            .map_err(|error| Refusal::new("creation-lock-failed", error.to_string()))?;
        command.stdin(Stdio::from(held));
        Ok(())
    }

    /// Remove the lock file of a tree that is made. A file that stays is only a file.
    fn retire(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl ProcessGit {
    /// The adapter for orders of a program: no command starts a hook, every creation of a
    /// linked tree holds a lock file below `directory`, and what counts as held is what the refs
    /// of the repository hold, without asking a remote. No Git call of the process takes longer
    /// than `limit`, has a setting from the environment (`GIT_*`) or asks a remote, but for a
    /// checkout in a partial clone. This holds for the whole process, so there is one such adapter
    /// in it and no other.
    ///
    /// Refuses with Git 2.54, which takes hooks from the configuration and has no switch for all
    /// hooks of an event, and with an entry of `PATH` that is no absolute path: Git and its filters
    /// run in the root of a tree, where such an entry leads into the tree.
    pub fn for_orders(directory: PathBuf, limit: Duration) -> Result<Self, Refusal> {
        // Without `PATH` a shell looks where it was built to, so that is refused as an empty entry.
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Some(entry) = std::env::split_paths(&path).find(|entry| !entry.is_absolute()) {
            return Err(Refusal::new(
                "path-entry-not-absolute",
                format!("PATH has the entry `{}`", entry.display()),
            ));
        }
        process::serve_orders(limit)?;
        let version = Self::finished(git().arg("version"))?;
        if version.starts_with(b"git version 2.54.") {
            return Err(Refusal::new(
                "git-version-not-supported",
                "Git 2.54 cannot be told to start no hook its configuration names",
            ));
        }
        Ok(Self {
            creation_locks: Some(directory),
            asks_no_remote: true,
            ..Self::default()
        })
    }

    fn creation_lock(&self, id: &WorktreeId) -> Result<Option<CreationLock>, Refusal> {
        let Some(directory) = &self.creation_locks else {
            return Ok(None);
        };
        CreationLock::try_take(directory, id)?
            .ok_or_else(|| {
                Refusal::new(
                    CREATION_RUNNING,
                    format!("a Git process of an earlier call still creates {id}"),
                )
            })
            .map(Some)
    }

    /// Whether a Git process still creates the tree of `id`.
    pub(crate) fn creation_runs(&self, id: &WorktreeId) -> Result<bool, Refusal> {
        match &self.creation_locks {
            Some(directory) if Self::path_exists(&directory.join(format!("{id}.lock")))? => {
                Ok(CreationLock::try_take(directory, id)?.is_none())
            }
            _ => Ok(false),
        }
    }

    /// Create the tree of `plan` at a path that does not exist.
    pub(crate) fn create_new(&self, plan: &CreatePlan) -> Result<(), Refusal> {
        let lock = self.creation_lock(&plan.id)?;
        Self::add_tree(plan, lock.as_ref())?;
        lock.into_iter().for_each(CreationLock::retire);
        Ok(())
    }

    /// Take up a creation that was interrupted before the tree was handed over.
    ///
    /// Git marks a tree as locked until its checkout is complete. A tree without that mark is
    /// complete. One with it gets the `reset --hard` that `git worktree add` runs itself; a file
    /// Git does not track there stays. A tree Git had not begun to fill is cleared and made anew.
    pub(crate) fn resume_creation(&self, plan: &CreatePlan) -> Result<(), Refusal> {
        let lock = self.creation_lock(&plan.id)?;
        Self::require_canonical_future_path(&plan.path)?;
        if Self::path_exists(&plan.path)? {
            if let Ok(tree) = ManagedTree::prove(&plan.repository_root, &plan.path)
                && Self::path_exists(&tree.git_dir().join("HEAD"))?
            {
                Self::complete_checkout(&tree, plan, lock.as_ref())?;
                lock.into_iter().for_each(CreationLock::retire);
                return Ok(());
            }
            Self::clear_unfilled(plan)?;
        }
        let entry = self
            .list_worktrees(&plan.repository_root)?
            .into_iter()
            .find(|entry| entry.path == plan.path && !entry.primary);
        if let Some(entry) = entry {
            if entry.locked {
                Self::worktree_command(plan, "unlock")?;
            }
            Self::worktree_command(plan, "remove")?;
        }
        Self::add_tree(plan, lock.as_ref())?;
        lock.into_iter().for_each(CreationLock::retire);
        Ok(())
    }

    fn add_tree(plan: &CreatePlan, lock: Option<&CreationLock>) -> Result<(), Refusal> {
        match std::fs::symlink_metadata(&plan.path) {
            Ok(_) => {
                return Err(Refusal::new(
                    "worktree-path-exists",
                    plan.path.display().to_string(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(Refusal::new(
                    "worktree-path-inspection-failed",
                    format!("{}: {error}", plan.path.display()),
                ));
            }
        }
        Self::require_canonical_future_path(&plan.path)?;
        if let Some(parent) = plan.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                Refusal::new("create-worktree-parent-failed", error.to_string())
            })?;
        }
        Self::require_canonical_future_path(&plan.path)?;
        let mut command = if lock.is_some() {
            git()
        } else {
            Command::new("git")
        };
        command.arg("-C").arg(&plan.repository_root).args([
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--detach"),
            plan.path.as_os_str(),
            OsStr::new(plan.base.as_str()),
        ]);
        may_fetch(&mut command);
        Self::finished_under(lock, &mut command)
    }

    /// Run `command` to its end while it holds `lock`.
    fn finished_under(lock: Option<&CreationLock>, command: &mut Command) -> Result<(), Refusal> {
        let Some(lock) = lock else {
            return Self::finished(command).map(|_| ());
        };
        lock.lend(command)?;
        process::run(command, Input::Named, process::everything)?
            .success()
            .map(|_| ())
    }

    fn complete_checkout(
        tree: &ManagedTree,
        plan: &CreatePlan,
        lock: Option<&CreationLock>,
    ) -> Result<(), Refusal> {
        if !Self::path_exists(&tree.git_dir().join("locked"))? {
            return Ok(());
        }
        // The creation's own Git is gone, and nobody else was told of the tree.
        for left in ["index.lock", "HEAD.lock", "ORIG_HEAD.lock"] {
            remove_if_present(&tree.git_dir().join(left))?;
        }
        let mut command = tree.git();
        command.args([
            "reset",
            "--hard",
            "--quiet",
            "--no-recurse-submodules",
            plan.base.as_str(),
        ]);
        may_fetch(&mut command);
        Self::finished_under(lock, &mut command)?;
        Self::worktree_command(plan, "unlock")
    }

    /// Clear the directory of a tree Git had not begun to fill: it holds nothing, or only the
    /// `.git` file that names an administrative directory of the repository.
    fn clear_unfilled(plan: &CreatePlan) -> Result<(), Refusal> {
        let path = &plan.path;
        let failed = |error: std::io::Error| {
            Refusal::new(
                "worktree-path-inspection-failed",
                format!("{}: {error}", path.display()),
            )
        };
        let foreign = || Refusal::new("worktree-path-exists", path.display().to_string());
        if !std::fs::symlink_metadata(path).map_err(failed)?.is_dir() {
            return Err(foreign());
        }
        let git_file = path.join(".git");
        for entry in std::fs::read_dir(path).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            if entry.path() != git_file || !entry.file_type().map_err(failed)?.is_file() {
                return Err(foreign());
            }
            let worktrees = Self::absolute_git_path(&plan.repository_root, "--git-common-dir")?
                .join("worktrees");
            if entry.metadata().map_err(failed)?.len() > 0
                && !gitfile_points_into(&git_file, &worktrees)?
            {
                return Err(foreign());
            }
        }
        remove_if_present(&git_file)?;
        std::fs::remove_dir(path).map_err(failed)
    }

    /// `git worktree <verb> <path>` for the tree of `plan`, never forced.
    fn worktree_command(plan: &CreatePlan, verb: &str) -> Result<(), Refusal> {
        Self::status(
            &plan.repository_root,
            [
                OsStr::new("worktree"),
                OsStr::new(verb),
                plan.path.as_os_str(),
            ],
        )
    }

    /// Refuse a filter of the repository's settings that `allowed` does not name, and one that
    /// would run a file of `tree`: a path, and the commit the tree there stands at or will.
    pub(crate) fn only_filters(
        repository: &Path,
        allowed: &BTreeSet<String>,
        tree: Option<(&Path, &str)>,
    ) -> Result<(), Refusal> {
        // A tree that stands can have settings of its own.
        let standing = tree.and_then(|(path, _)| ManagedTree::prove(repository, path).ok());
        let in_repository = || {
            let mut command = git();
            command.arg("-C").arg(repository);
            command
        };
        let mut command = standing
            .as_ref()
            .map_or_else(in_repository, ManagedTree::git);
        let filters = Self::filters(&mut command)?;
        if let Some(Filter { name, key, .. }) = filters
            .iter()
            .find(|filter| !allowed.contains(&filter.name))
        {
            return Err(Refusal::new(
                FILTER_NOT_ALLOWED,
                format!("{key} is set, and `{name}` is not in the list of allowed filters"),
            ));
        }
        let Some((path, commit)) = tree else {
            return Ok(());
        };
        let names = Self::names_at_top(repository, path, commit, standing.is_some())?;
        match filters
            .iter()
            .find(|filter| runs_file_of_tree(&filter.program, path, &names))
        {
            Some(Filter { key, program, .. }) => {
                Err(Refusal::new(FILTER_IN_TREE, format!("{key} = {program}")))
            }
            None => Ok(()),
        }
    }

    /// The names at the top of `commit`, and with `standing` of the directory at `path` too.
    fn names_at_top(
        repository: &Path,
        path: &Path,
        commit: &str,
        standing: bool,
    ) -> Result<BTreeSet<String>, Refusal> {
        Self::validate_object_id(commit)?;
        let listed = Self::output_bytes(repository, ["ls-tree", "-z", "--name-only", commit])?;
        let mut names: BTreeSet<String> = listed
            .split(|octet| *octet == 0)
            .filter(|name| !name.is_empty())
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect();
        if standing {
            let unread = |error: std::io::Error| {
                Refusal::new(
                    "worktree-path-inspection-failed",
                    format!("{}: {error}", path.display()),
                )
            };
            for entry in std::fs::read_dir(path).map_err(unread)? {
                let name = entry.map_err(unread)?.file_name();
                names.insert(name.to_string_lossy().into_owned());
            }
        }
        Ok(names)
    }

    /// Every setting that names the program of a content filter, as `command` reads the settings.
    fn filters(command: &mut Command) -> Result<Vec<Filter>, Refusal> {
        command.args(["config", "-z", "--get-regexp", r"^filter\."]);
        let settings = process::run(command, Input::Nothing, process::everything)?;
        // One is the status for no setting of the names.
        if !matches!(settings.status.code(), Some(0 | 1)) {
            return Err(Refusal::new(
                "git-command-failed",
                String::from_utf8_lossy(&settings.errors).trim().to_owned(),
            ));
        }
        Ok(settings
            .taken
            .split(|octet| *octet == 0)
            .filter_map(|setting| {
                let setting = String::from_utf8_lossy(setting);
                let (key, program) = setting.split_once('\n').unwrap_or((&setting, ""));
                let (name, part) = key.strip_prefix("filter.")?.rsplit_once('.')?;
                ["clean", "smudge", "process"]
                    .contains(&part)
                    .then(|| Filter {
                        name: name.to_owned(),
                        key: key.to_owned(),
                        program: program.to_owned(),
                    })
            })
            .collect())
    }

    /// Whether `commit` is `branch` or an ancestor of it, both commit ids.
    pub(crate) fn commit_is_on(
        repository: &Path,
        commit: &str,
        branch: &str,
    ) -> Result<bool, Refusal> {
        Self::validate_object_id(commit)?;
        Self::validate_object_id(branch)?;
        let beyond = Self::containment_output(
            repository,
            ["rev-list", "-n", "1", commit, format!("^{branch}").as_str()],
        )?;
        Ok(beyond.trim().is_empty())
    }
}

/// A setting that names the program of a content filter.
struct Filter {
    name: String,
    key: String,
    /// Empty where the key has no value.
    program: String,
}

fn remove_if_present(path: &Path) -> Result<(), Refusal> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Refusal::new(
            "interrupted-creation-not-cleared",
            format!("{}: {error}", path.display()),
        )),
    }
}
