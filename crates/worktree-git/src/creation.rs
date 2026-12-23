//! Creation of a linked tree that a kill can interrupt at any point and a later call takes up.
//!
//! With a directory of locks, `git worktree add` holds the lock of its tree as standard input. A
//! Git process that outlives its caller therefore keeps the lock until it ends, and no second one
//! starts for the tree meanwhile.

use crate::tree::ManagedTree;
use crate::{ProcessGit, gitfile_points_into};
use b10x_worktree::{CREATION_RUNNING, GitPort as _};
use b10x_worktree_domain::{CreatePlan, Refusal, WorktreeId};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    /// Hold a lock file below `directory` through every creation of a linked tree.
    #[must_use]
    pub fn with_creation_locks(mut self, directory: PathBuf) -> Self {
        self.creation_locks = Some(directory);
        self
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
        let mut command = Command::new("git");
        command.arg("-C").arg(&plan.repository_root).args([
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--detach"),
            plan.path.as_os_str(),
            OsStr::new(plan.base.as_str()),
        ]);
        if let Some(lock) = lock {
            lock.lend(&mut command)?;
        }
        Self::finished(&mut command).map(|_| ())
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
        if let Some(lock) = lock {
            lock.lend(&mut command)?;
        }
        Self::finished(&mut command)?;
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
