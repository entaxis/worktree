//! Creation of a linked tree that a kill can interrupt at any point and a later call takes up.
//!
//! For the orders of a program the tree is added without content first. The settings that apply in
//! it are checked where it stands, and only then is the commit checked out. Both Git processes
//! start no hook and hold the lock of the tree as standard input. One that outlives its caller
//! therefore keeps the lock until it ends, and no second one starts for the tree meanwhile.

use crate::process::{self, Input};
use crate::tree::{ManagedTree, git, may_fetch};
use crate::{ProcessGit, gitfile_points_into};
use b10x_worktree::{
    CREATION_RUNNING, FILTER_IN_TREE, FILTER_NOT_ALLOWED, GitPort as _, TIME_LIMIT, TreeBounds,
};
use b10x_worktree_domain::{
    CreatePlan, Refusal, WorktreeId, filter_command_defect, filter_names_tree,
};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

/// The programs Git may start for the orders of a program, by the names its settings give them.
#[derive(Debug, Clone, Default)]
pub struct OrderPrograms {
    /// The content filters that may be set.
    pub filters: BTreeSet<String>,
    /// The merge drivers that may be set, and the values `merge.default` may have.
    pub merge_drivers: BTreeSet<String>,
}

/// What the adapter for the orders of a program works with.
#[derive(Debug)]
pub(crate) struct Orders {
    /// The directory of the creation locks, of the copies a `keep` makes, of the keep files Git
    /// gets and of the shown files.
    pub(crate) locks: PathBuf,
    /// What Git may start.
    pub(crate) programs: OrderPrograms,
}

/// The lock of one tree's creation or of one order's move of the base branch, held while the value or
/// a Git process that got it lives.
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

    /// Run `command` to its end. It holds the lock as its standard input.
    pub(crate) fn run(&self, command: &mut Command) -> Result<(), Refusal> {
        let held = self
            .file
            .try_clone()
            .map_err(|error| Refusal::new("creation-lock-failed", error.to_string()))?;
        command.stdin(Stdio::from(held));
        process::run(command, Input::Named, process::everything)?
            .success()
            .map(|_| ())
    }

    /// Remove the lock file of what is done. A file that stays is only a file.
    pub(crate) fn retire(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl ProcessGit {
    /// The adapter for orders of a program: no command starts a hook, no content filter and no
    /// merge driver may be set but those `programs` names, every creation of a
    /// linked tree holds a lock file below `locks`, and what counts as held is what the refs
    /// of the repository hold, without asking a remote. No Git call of the process takes longer
    /// than `limit`, has a setting from the environment (`GIT_*`) or asks a remote, but for a
    /// checkout in a partial clone. `largest` is what the desk has as its bounds of a tree: a listing
    /// of Git or a walk of a tree with more bytes of paths is refused as
    /// [`TREE_PATHS_TOO_LARGE`](b10x_worktree::TREE_PATHS_TOO_LARGE), and one look at a tree whose
    /// submodules have more bytes of packed refs as [`TREE_TOO_LARGE`](b10x_worktree::TREE_TOO_LARGE).
    /// This holds for the whole process, so there is one such adapter in it and no other.
    ///
    /// Refuses on any system but Linux 5.3 or later, with Git 2.54, which takes hooks from the
    /// configuration and has no switch for all hooks of an event, and with an entry of `PATH` that is
    /// no absolute path: Git and its filters run in the root of a tree, where such an entry leads into
    /// the tree.
    pub fn for_orders(
        locks: PathBuf,
        programs: OrderPrograms,
        limit: Duration,
        largest: TreeBounds,
    ) -> Result<Self, Refusal> {
        process::require_system()?;
        // Without `PATH` a shell looks where it was built to, so that is refused as an empty entry.
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Some(entry) = std::env::split_paths(&path).find(|entry| !entry.is_absolute()) {
            return Err(Refusal::new(
                "path-entry-not-absolute",
                format!("PATH has the entry `{}`", entry.display()),
            ));
        }
        let files = std::path::absolute(locks.join(crate::work::KEEP_FILES))
            .map_err(|error| Refusal::new("state-directory-not-found", error.to_string()))?;
        process::serve_orders(limit, largest, files)?;
        let version = Self::finished(git().arg("version"))?;
        if version.starts_with(b"git version 2.54.") {
            return Err(Refusal::new(
                "git-version-not-supported",
                "Git 2.54 cannot be told to start no hook its configuration names",
            ));
        }
        crate::work::clear_copies(&locks)?;
        Ok(Self {
            orders: Some(Arc::new(Orders { locks, programs })),
            ..Self::default()
        })
    }

    /// Whether a Git process still creates the tree of `id`.
    pub(crate) fn creation_runs(&self, id: &WorktreeId) -> Result<bool, Refusal> {
        match &self.orders {
            Some(orders) if Self::path_exists(&orders.locks.join(format!("{id}.lock")))? => {
                Ok(CreationLock::try_take(&orders.locks, id)?.is_none())
            }
            _ => Ok(false),
        }
    }

    /// Create the tree of `plan` at a path that does not exist.
    pub(crate) fn create_new(&self, plan: &CreatePlan) -> Result<(), Refusal> {
        let Some(orders) = &self.orders else {
            Self::require_free_path(plan)?;
            let mut command = Command::new("git");
            return Self::finished(Self::add(&mut command, plan, &["--detach"])).map(|_| ());
        };
        let lock = orders.lock(&plan.id)?;
        Self::add_empty(plan, &lock)?;
        orders.fill(plan, &lock)?;
        lock.retire();
        Ok(())
    }

    /// Take up a creation for an order that was interrupted before the tree was handed over.
    ///
    /// Neither Git's mark on a tree that is being made nor its absence says how far that came, so
    /// the commit is checked out again. A file Git does not track there stays. A tree Git had not
    /// begun to fill is cleared and made anew.
    pub(crate) fn resume_creation(&self, plan: &CreatePlan) -> Result<(), Refusal> {
        let orders = self.orders()?;
        let lock = orders.lock(&plan.id)?;
        Self::require_canonical_future_path(&plan.path)?;
        if !Self::stands(plan)? {
            if Self::path_exists(&plan.path)? {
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
            Self::add_empty(plan, &lock)?;
        }
        orders.fill(plan, &lock)?;
        lock.retire();
        Ok(())
    }

    pub(crate) fn orders(&self) -> Result<&Orders, Refusal> {
        self.orders.as_deref().ok_or_else(|| {
            Refusal::new(
                "orders-unsupported",
                "this Git adapter was not made for the orders of a program",
            )
        })
    }

    /// Whether Git has a tree of the repository at the path of `plan`, whatever it holds.
    fn stands(plan: &CreatePlan) -> Result<bool, Refusal> {
        if !Self::path_exists(&plan.path)? {
            return Ok(false);
        }
        match ManagedTree::prove(&plan.repository_root, &plan.path) {
            Ok(tree) => Self::path_exists(&tree.git_dir().join("HEAD")),
            Err(refusal) if refusal.code == TIME_LIMIT => Err(refusal),
            Err(_) => Ok(false),
        }
    }

    fn require_free_path(plan: &CreatePlan) -> Result<(), Refusal> {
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
        Self::require_canonical_future_path(&plan.path)
    }

    /// `git worktree add` with `options` for the tree of `plan`.
    fn add<'a>(command: &'a mut Command, plan: &CreatePlan, options: &[&str]) -> &'a mut Command {
        command
            .arg("-C")
            .arg(&plan.repository_root)
            .args(["worktree", "add"])
            .args(options)
            .arg(&plan.path)
            .arg(plan.base.as_str())
    }

    /// Add the tree of `plan` at its commit, with no file of it.
    fn add_empty(plan: &CreatePlan, lock: &CreationLock) -> Result<(), Refusal> {
        Self::require_free_path(plan)?;
        let mut command = git();
        lock.run(Self::add(
            &mut command,
            plan,
            &["--no-checkout", "--detach"],
        ))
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

    /// Refuse a filter of the repository's settings that is not one of those allowed, one whose
    /// command has a defect, and one that names a file of the tree at `tree`.
    pub(crate) fn only_filters(
        &self,
        repository: &Path,
        tree: Option<&Path>,
    ) -> Result<(), Refusal> {
        self.orders()?.only_filters(repository, tree)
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

    /// Every setting that names the program of a content filter, as `command` reads the settings.
    fn filters(command: &mut Command) -> Result<Vec<Filter>, Refusal> {
        Ok(settings(command, r"^filter\.")?
            .into_iter()
            .filter_map(|(key, program)| {
                let (name, part) = key.strip_prefix("filter.")?.rsplit_once('.')?;
                let name = name.to_owned();
                ["clean", "smudge", "process"]
                    .contains(&part)
                    .then_some(Filter { name, key, program })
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

impl Orders {
    pub(crate) fn lock(&self, id: &WorktreeId) -> Result<CreationLock, Refusal> {
        CreationLock::try_take(&self.locks, id)?.ok_or_else(|| {
            Refusal::new(
                CREATION_RUNNING,
                format!("a Git process of an earlier call still works on {id}"),
            )
        })
    }

    /// Check out the commit of `plan` in its tree, as `git worktree add` does itself, once the
    /// settings that apply in the tree name no other filter than those allowed.
    fn fill(&self, plan: &CreatePlan, lock: &CreationLock) -> Result<(), Refusal> {
        let tree = ManagedTree::prove(&plan.repository_root, &plan.path)?;
        self.only_filters(&plan.repository_root, Some(&plan.path))?;
        // Nobody was told of the tree, but a branch somebody put it on would move.
        let head = tree.output(["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"])?;
        if head.lines().ne([plan.base.as_str(), "HEAD"]) {
            return Err(Refusal::new(
                "provisioning-head-changed",
                "the tree being made no longer stands at the planned commit by itself",
            ));
        }
        // The Git process that left one of these is gone: the lock is held here.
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
        lock.run(&mut command)?;
        if ProcessGit::path_exists(&tree.git_dir().join("locked"))? {
            ProcessGit::worktree_command(plan, "unlock")?;
        }
        Ok(())
    }

    fn only_filters(&self, repository: &Path, tree: Option<&Path>) -> Result<(), Refusal> {
        // A linked tree that stands can have settings of its own.
        let standing = match tree {
            Some(path) if path != repository && ProcessGit::path_exists(path)? => {
                Some(ManagedTree::prove(repository, path)?)
            }
            _ => None,
        };
        let in_repository = || {
            let mut command = git();
            command.arg("-C").arg(repository);
            command
        };
        let mut command = standing
            .as_ref()
            .map_or_else(in_repository, ManagedTree::git);
        for Filter { name, key, program } in ProcessGit::filters(&mut command)? {
            if !self.programs.filters.contains(&name) {
                return Err(Refusal::new(
                    FILTER_NOT_ALLOWED,
                    format!("{key} is set, and `{name}` is not in the list of allowed filters"),
                ));
            }
            if let Some(defect) = filter_command_defect(&program) {
                return Err(Refusal::new(
                    FILTER_NOT_ALLOWED,
                    format!("{key} = {program}: {defect}"),
                ));
            }
            if tree.is_some_and(|tree| filter_names_tree(&program, tree)) {
                return Err(Refusal::new(FILTER_IN_TREE, format!("{key} = {program}")));
            }
        }
        Ok(())
    }
}

/// A setting that names the program of a content filter.
struct Filter {
    name: String,
    key: String,
    /// Empty where the key has no value.
    program: String,
}

/// The settings whose names match `pattern`, each with its value, as `command` reads them. A
/// value is empty where the setting has none.
pub(crate) fn settings(
    command: &mut Command,
    pattern: &str,
) -> Result<Vec<(String, String)>, Refusal> {
    command.args(["config", "-z", "--get-regexp", pattern]);
    let settings = process::run(command, Input::Nothing, process::everything)?.answered()?;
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
        .filter(|setting| !setting.is_empty())
        .map(|setting| {
            let setting = String::from_utf8_lossy(setting);
            let (key, value) = setting.split_once('\n').unwrap_or((&setting, ""));
            (key.to_owned(), value.to_owned())
        })
        .collect())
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
