//! What a program does with the changes of a tree: keep them as a commit, join that commit with
//! the base branch, and have the join shown as a file.
//!
//! A `keep` and a `join` each make one commit. It is made from what was saved with the order, held
//! by a ref of the service, and only then answered, so an order that goes on after a kill ends
//! with the commit it would have ended with.

use super::land::LandPort;
use super::{Held, OrderDesk, OrderPort, Stop};
use crate::{Clock, GitPort, RegistryPort, TreeBounds};
use b10x_worktree_domain::{
    CommitId, FilePath, FilesOrder, Lifecycle, OrderAnswer, OrderKind, OrderName, OrderRecord,
    OrderRefusal, OrderStart, OrderState, Refusal, ShownFile, StepKind, StepOrder, StepRecord,
    StepResult, WorktreeRecord,
};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;
use std::sync::PoisonError;

/// Refusal code of a merge driver that is set and that nobody allowed, or not with its command.
pub const MERGE_DRIVER_NOT_ALLOWED: &str = "merge-driver-not-allowed";
/// Refusal code of a symbolic link that a `keep` would take in.
pub const LINK_IN_TREE: &str = "link-in-tree";
/// Refusal code of a repository that a `keep` would take in.
pub const REPOSITORY_IN_TREE: &str = "repository-in-tree";
/// Refusal code of a `keep` in a tree where nothing changed.
pub const NOTHING_TO_KEEP: &str = "nothing-to-keep";
/// Refusal code of a `keep` of more files than the settings allow.
pub const KEEP_TOO_MANY_FILES: &str = "keep-too-many-files";
/// Refusal code of a `keep` of files that are larger together than the settings allow.
pub const KEEP_TOO_LARGE: &str = "keep-too-large";
/// Refusal code of a commit whose ref cannot be written, because a lock file of Git stands there.
pub const REF_LOCKED: &str = "ref-locked";
/// Refusal code of a shown join with a file whose change is longer than the settings allow.
pub const SHOW_FILE_TOO_LARGE: &str = "show-file-too-large";
/// Refusal code of a shown join that is longer than the settings allow.
pub const SHOW_TOO_LARGE: &str = "show-too-large";

/// Who the commits of the service are by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    name: String,
    email: String,
}

impl Author {
    /// An author Git writes into a commit as it stands here.
    pub fn new(name: String, email: String) -> Result<Self, Refusal> {
        let kept = |value: &str| {
            let edge = |letter: Option<char>| letter.is_some_and(char::is_alphanumeric);
            edge(value.chars().next())
                && edge(value.chars().next_back())
                && !value
                    .chars()
                    .any(|letter| letter.is_control() || matches!(letter, '<' | '>'))
        };
        if kept(&name) && kept(&email) {
            Ok(Self { name, email })
        } else {
            Err(Refusal::new(
                "author-not-allowed",
                "the name and the address of the author start and end with a letter or a digit and \
                 hold no control character, `<` or `>`",
            ))
        }
    }

    /// The name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The mail address.
    pub fn email(&self) -> &str {
        &self.email
    }
}

/// What the settings of the service say of the commits it makes and of the files it shows.
#[derive(Debug, Clone)]
pub struct WorkSettings {
    /// Who the commits are by.
    pub author: Author,
    /// The most files one `keep` may change.
    pub keep_files: NonZeroU64,
    /// The most bytes the files a `keep` changes may have together.
    pub keep_bytes: NonZeroU64,
    /// The most commits the service holds.
    pub commits: NonZeroUsize,
    /// The most bytes a shown join may have for one file.
    pub show_file_bytes: NonZeroU64,
    /// The most bytes a shown join may have. One file that is shown whole has no more than
    /// `show_file_bytes` either.
    pub show_bytes: NonZeroU64,
    /// The most bytes the file may have that shows files whole.
    pub files_bytes: NonZeroU64,
}

/// A commit to be made. The same one gets the same id at any time.
#[derive(Debug)]
pub struct NewCommit<'a> {
    /// The primary checkout of the repository.
    pub repository: &'a Path,
    /// Its author and committer.
    pub author: &'a Author,
    /// The time it bears.
    pub at: i64,
    /// Its one parent.
    pub parent: &'a CommitId,
    /// Its message.
    pub message: &'a str,
}

/// The commit of a `keep`.
#[derive(Debug)]
pub struct KeepRequest<'a> {
    /// The commit, whose files are those of the tree.
    pub commit: NewCommit<'a>,
    /// The id of the order.
    pub id: &'a OrderName,
    /// The path of the tree.
    pub tree: &'a Path,
    /// The commit the tree started at. A file it holds is not ignored.
    pub start: &'a CommitId,
    /// How large the tree may be.
    pub largest: &'a TreeBounds,
    /// The most files that may differ from the parent.
    pub files: u64,
    /// The most bytes those files may have together.
    pub bytes: u64,
}

/// A join to be written as a file.
#[derive(Debug)]
pub struct ShowRequest<'a> {
    /// The primary checkout of the repository.
    pub repository: &'a Path,
    /// The id of the join.
    pub id: &'a OrderName,
    /// The commit of the base branch it was built on.
    pub base: &'a CommitId,
    /// The one commit it made.
    pub commit: &'a CommitId,
    /// The file of an earlier call. No other one takes its place.
    pub first: Option<&'a ShownFile>,
    /// The most bytes for one file.
    pub file_bytes: u64,
    /// The most bytes of the whole.
    pub bytes: u64,
}

/// Files of a commit to be written into one.
#[derive(Debug)]
pub struct FilesRequest<'a> {
    /// The primary checkout of the repository.
    pub repository: &'a Path,
    /// The id of the order, which names the file.
    pub id: &'a OrderName,
    /// The commit.
    pub commit: &'a CommitId,
    /// The files, in the order the file has them.
    pub files: &'a [FilePath],
    /// The most bytes one of them may have.
    pub file_bytes: u64,
    /// The most bytes of the whole.
    pub bytes: u64,
}

/// The Git calls for the changes of a tree. No call writes in a tree, in its index or in a ref
/// that is not the service's own.
pub trait WorkPort: Send + Sync {
    /// Refuse as [`MERGE_DRIVER_NOT_ALLOWED`] when the settings of `repository` name a merge
    /// driver that this adapter does not allow, or `merge.default`.
    fn require_merge_drivers(&self, repository: &Path) -> Result<(), Refusal>;
    /// Make the commit of what is in a tree and not ignored, and count the ignored files. The
    /// commit is held by nothing yet.
    ///
    /// `goes_on` is asked when the files are read and within their bounds. Until it says `true`
    /// nothing of them stands in the repository, and with `false` the call is refused.
    fn keep_commit(
        &self,
        request: &KeepRequest<'_>,
        goes_on: &dyn Fn() -> bool,
    ) -> Result<StepResult, Refusal>;
    /// Make the commit that joins `taken` with the parent of `commit`, or one that holds the
    /// marks of their conflict. The commit is held by nothing yet.
    fn join_commits(&self, commit: &NewCommit<'_>, taken: &CommitId)
    -> Result<StepResult, Refusal>;
    /// Hold `commit` under `id`. `false` when the repository has no such commit any more. Refused as
    /// [`REF_LOCKED`] while a lock file stands on the ref.
    fn hold_commit(
        &self,
        repository: &Path,
        id: &OrderName,
        commit: &CommitId,
    ) -> Result<bool, Refusal>;
    /// The ids the service holds a commit under.
    fn held_commits(&self, repository: &Path) -> Result<BTreeSet<String>, Refusal>;
    /// Write what a join changes into its file. The same join gives the same file.
    fn write_show(&self, request: &ShowRequest<'_>) -> Result<ShownFile, Refusal>;
    /// Write files as Git stores them into one. No link is followed, no filter runs, and a file that
    /// is not there, is no text or is too large is named without its content. The same request gives
    /// the same file.
    fn write_files(&self, request: &FilesRequest<'_>) -> Result<ShownFile, Refusal>;
}

pub(super) fn used_otherwise() -> Stop {
    Stop::because(
        OrderRefusal::IdHasOtherContent,
        "order-content-differs",
        "the id was saved for another order or with other content",
    )
}

impl<G, R, C> OrderDesk<G, R, C>
where
    G: GitPort + WorkPort + LandPort,
    R: RegistryPort + OrderPort,
    C: Clock,
{
    /// The commit a tree starts at, and the parent of what is kept from it.
    pub(super) fn start(&self, start: &OrderStart) -> Result<(CommitId, CommitId), Stop> {
        let (from, joined) = match start {
            OrderStart::Commit(commit) => return Ok((commit.clone(), commit.clone())),
            OrderStart::From { id, joined } => (id, *joined),
        };
        let step = self
            .manager
            .registry
            .find_step(from)
            .map_err(Stop::failed)?
            .filter(|step| step.repository_root == self.repository && step.ended);
        if let Some(step) = step
            && let Some(result) = step.result
        {
            if result.conflict {
                return Ok((result.commit, step.base));
            }
            if step.kind == StepKind::Keep || joined {
                return Ok((result.commit.clone(), result.commit));
            }
        }
        Err(Stop::because(
            OrderRefusal::StartUnknown,
            "start-not-kept",
            "nothing a tree of this version can start from is known under the id in `from`",
        ))
    }

    /// The saved step of `id` for this repository.
    pub(super) fn saved_step(&self, id: &OrderName) -> Result<Option<StepRecord>, Stop> {
        Ok(self
            .manager
            .registry
            .find_step(id)
            .map_err(Stop::failed)?
            .filter(|step| step.repository_root == self.repository))
    }

    /// The saved step of `order`, saved now when its id is new.
    fn step(&self, order: &StepOrder, kind: StepKind) -> Result<StepRecord, Stop> {
        let registry = &self.manager.registry;
        let known = registry.find_step(&order.id).map_err(Stop::failed)?;
        let saved = match known {
            Some(known) => known,
            None => registry
                .save_step(&self.new_step(order, kind)?)
                .map_err(Stop::failed)?
                .ok_or_else(used_otherwise)?,
        };
        if saved.repository_root != self.repository {
            return Err(Stop::because(
                OrderRefusal::IdTaken,
                "order-of-another-repository",
                "the id was saved for another repository",
            ));
        }
        if saved.kind != kind || saved.tree != order.tree {
            return Err(used_otherwise());
        }
        Ok(saved)
    }

    /// What `order` is saved with: all that its commit is made from but the files of a tree.
    fn new_step(&self, order: &StepOrder, kind: StepKind) -> Result<StepRecord, Stop> {
        let registry = &self.manager.registry;
        let (tree, landing) = (
            registry.find_order(&order.id),
            registry.find_landing(&order.id),
        );
        if tree.map_err(Stop::failed)?.is_some() || landing.map_err(Stop::failed)?.is_some() {
            return Err(used_otherwise());
        }
        let made = self.tree_order(&order.tree)?;
        let (base, taken) = match kind {
            StepKind::Keep => (made.parent, None),
            StepKind::Join => {
                let kept = registry
                    .last_kept(&order.tree)
                    .map_err(Stop::failed)?
                    .and_then(|kept| kept.result);
                let kept = kept.ok_or_else(|| {
                    Stop::because(
                        OrderRefusal::NothingKept,
                        "tree-has-no-kept-commit",
                        "no `keep` of the tree has ended",
                    )
                })?;
                (self.base_tip()?, Some(kept.commit))
            }
        };
        Ok(StepRecord {
            id: order.id.clone(),
            repository_root: self.repository.clone(),
            kind,
            tree: order.tree.clone(),
            purpose: made.purpose,
            saved_at: self.manager.clock.now(),
            base,
            taken,
            result: None,
            ended: false,
            shown: None,
        })
    }

    /// The `make` of the tree `id`.
    fn tree_order(&self, id: &OrderName) -> Result<OrderRecord, Stop> {
        self.manager
            .registry
            .find_order(id)
            .map_err(Stop::failed)?
            .filter(|made| made.repository_root == self.repository)
            .ok_or_else(|| {
                Stop::because(
                    OrderRefusal::TreeUnknown,
                    "order-tree-unknown",
                    "no `make` of this id was saved for the repository",
                )
            })
    }

    /// The commit the base branch is at.
    pub(super) fn base_tip(&self) -> Result<CommitId, Stop> {
        let tip = self
            .manager
            .git
            .resolve_revision(&self.repository, self.base.as_str())
            .map_err(Stop::failed)?;
        CommitId::new(tip).ok_or_else(|| {
            Stop::because(
                OrderRefusal::ServiceFailed,
                "base-not-a-commit",
                "Git named no commit for the base branch",
            )
        })
    }

    pub(super) fn keep(&self, order: &StepOrder) -> Result<OrderAnswer, Stop> {
        self.carry_step(order, StepKind::Keep, |step| self.make_kept(step))
    }

    pub(super) fn join(&self, order: &StepOrder) -> Result<OrderAnswer, Stop> {
        self.carry_step(order, StepKind::Join, |step| self.make_joined(step))
    }

    /// Bring a step to its end, from wherever an earlier try left it, with `make` for its commit.
    fn carry_step(
        &self,
        order: &StepOrder,
        kind: StepKind,
        make: impl Fn(&StepRecord) -> Result<StepResult, Stop>,
    ) -> Result<OrderAnswer, Stop> {
        let saved = self.step(order, kind)?;
        if let Some(answer) = saved.answer(saved.order()) {
            return Ok(answer);
        }
        let _turn = self.turn(&order.id)?;
        // Another connection may have ended the order since it was read.
        let mut saved = self.step(order, kind)?;
        if let Some(answer) = saved.answer(saved.order()) {
            return Ok(answer);
        }
        let _held = self.commit_place(&order.id)?;
        let registry = &self.manager.registry;
        let hold = |commit: &CommitId| {
            self.manager
                .git
                .hold_commit(&self.repository, &order.id, commit)
                .map_err(Stop::not_committed)
        };
        let stands = match &saved.result {
            Some(result) => hold(&result.commit)?,
            None => false,
        };
        if !stands {
            let result = make(&saved)?;
            registry
                .record_result(&order.id, &result)
                .map_err(Stop::failed)?;
            if !hold(&result.commit)? {
                return Err(Stop::because(
                    OrderRefusal::CommitNotMade,
                    "commit-gone",
                    "the repository has lost the commit that was just made",
                ));
            }
            saved.result = Some(result);
        }
        registry.record_ended(&order.id).map_err(Stop::failed)?;
        saved.ended = true;
        saved.answer(saved.order()).ok_or_else(|| {
            Stop::because(
                OrderRefusal::ServiceFailed,
                "step-without-answer",
                "the step ended without a commit",
            )
        })
    }

    /// The place for one more held commit, until a ref holds it.
    fn commit_place(&self, id: &OrderName) -> Result<Held<'_>, Stop> {
        let mut holding = self.holding.lock().unwrap_or_else(PoisonError::into_inner);
        let mut taken = self
            .manager
            .git
            .held_commits(&self.repository)
            .map_err(Stop::failed)?;
        taken.extend(holding.iter().map(ToString::to_string));
        if !taken.contains(id.as_str()) && taken.len() >= self.work.commits.get() {
            return Err(Stop::because(
                OrderRefusal::TooManyCommits,
                "held-commits-at-limit",
                "the service holds as many commits as the settings allow",
            ));
        }
        holding.insert(id.clone());
        Ok(Held {
            ids: &self.holding,
            id: id.clone(),
        })
    }

    fn make_kept(&self, step: &StepRecord) -> Result<StepResult, Stop> {
        // Neither a `finish` nor another `keep` of the tree runs meanwhile.
        let _tree = self.turn(&step.tree).map_err(|_| {
            Stop::because(
                OrderRefusal::TreeInUse,
                "tree-has-an-order",
                "another order works on the tree",
            )
        })?;
        let made = self.tree_order(&step.tree)?;
        let record = self.standing(&made)?;
        self.require_no_lease(&record)?;
        let git = &self.manager.git;
        git.require_finishable(&record.path, &self.largest)
            .and_then(|()| self.require_filters(&record.path))
            .map_err(Stop::not_committed)?;
        let message = message(step, "Tree", step.tree.as_str());
        let request = KeepRequest {
            commit: self.new_commit(step, &message),
            id: &step.id,
            tree: &record.path,
            start: &made.commit,
            largest: &self.largest,
            files: self.work.keep_files.get(),
            bytes: self.work.keep_bytes.get(),
        };
        // Somebody who came meanwhile may have written while the files were read.
        let lease = Cell::new(Ok(()));
        let result = git.keep_commit(&request, &|| {
            let looked = self.require_no_lease(&record);
            let goes_on = looked.is_ok();
            lease.set(looked);
            goes_on
        });
        lease.into_inner()?;
        result.map_err(Stop::not_committed)
    }

    /// The registry's record of the tree `made` made, while the tree can be worked in.
    fn standing(&self, made: &OrderRecord) -> Result<WorktreeRecord, Stop> {
        if made.path.is_none() {
            return Err(Stop::because(
                OrderRefusal::TreeNotReady,
                "order-has-no-tree",
                "the tree of this id was not made",
            ));
        }
        match self.own_record(made)? {
            Some(record) if record.lifecycle == Lifecycle::Finished => Err(Stop::because(
                OrderRefusal::TreeFinished,
                "tree-of-order-finished",
                "the tree is finished",
            )),
            Some(record) if record.lifecycle != Lifecycle::Removed => Ok(record),
            _ => Err(Stop::because(
                OrderRefusal::TreeGone,
                "tree-of-order-gone",
                "the registry holds no tree of this order any more",
            )),
        }
    }

    fn require_no_lease(&self, record: &WorktreeRecord) -> Result<(), Stop> {
        self.manager
            .require_idle(record, self.manager.clock.now())
            .map_err(Stop::failed)
    }

    fn make_joined(&self, step: &StepRecord) -> Result<StepResult, Stop> {
        let taken = step.taken.as_ref().ok_or_else(|| {
            Stop::because(
                OrderRefusal::ServiceFailed,
                "join-without-commit",
                "the join was saved without a kept commit",
            )
        })?;
        let git = &self.manager.git;
        git.require_merge_drivers(&self.repository)
            .and_then(|()| git.require_filters(&self.repository, None))
            .and_then(|()| {
                let message = message(step, "Kept", taken.as_str());
                git.join_commits(&self.new_commit(step, &message), taken)
            })
            .map_err(Stop::not_committed)
    }

    fn new_commit<'a>(&'a self, step: &'a StepRecord, message: &'a str) -> NewCommit<'a> {
        NewCommit {
            repository: &self.repository,
            author: &self.work.author,
            at: step.saved_at,
            parent: &step.base,
            message,
        }
    }

    /// What became of a `keep` or a `join`, and whether that has `landed` when it is asked for.
    pub(super) fn look_at_step(
        &self,
        mut step: StepRecord,
        landed: bool,
    ) -> Result<OrderAnswer, Stop> {
        let running = !step.ended && self.is_running(&step.id);
        if !running && !step.ended {
            // It may have come further between the two.
            step = self.saved_step(&step.id)?.unwrap_or(step);
        }
        let state = if running {
            OrderState::Running
        } else {
            OrderState::Interrupted
        };
        let answer = step
            .answer(OrderKind::Look)
            .unwrap_or_else(|| OrderAnswer::of_step(OrderKind::Look, &step, state));
        Ok(match step.kind {
            StepKind::Keep => answer,
            StepKind::Join => {
                let tip = self.base_tip()?;
                let landed = if landed {
                    self.landed(&step.id, Some(&tip))?
                } else {
                    None
                };
                answer.with_tip(tip).with_landed(landed)
            }
        })
    }

    /// The `join` of `id` and the one commit it made. Without a `join` of the id it is refused as
    /// `unknown`.
    pub(super) fn joined(
        &self,
        id: &OrderName,
        unknown: OrderRefusal,
    ) -> Result<(StepRecord, CommitId), Stop> {
        let step = self
            .saved_step(id)?
            .filter(|step| step.kind == StepKind::Join)
            .ok_or_else(|| {
                Stop::because(
                    unknown,
                    "join-unknown",
                    "no `join` of this id was saved for the repository",
                )
            })?;
        let Some(result) = step.result.clone().filter(|_| step.ended) else {
            return Err(Stop::because(
                OrderRefusal::JoinNotReady,
                "join-not-ended",
                "the `join` of this id has not ended",
            ));
        };
        if result.conflict {
            return Err(Stop::because(
                OrderRefusal::JoinInConflict,
                "join-is-a-conflict",
                "the `join` ended in a conflict, which is no candidate",
            ));
        }
        Ok((step, result.commit))
    }

    pub(super) fn show(&self, id: &OrderName) -> Result<OrderAnswer, Stop> {
        let _turn = self.turn(id)?;
        let (step, commit) = self.joined(id, OrderRefusal::IdUnknown)?;
        let git = &self.manager.git;
        let shown = git
            .require_filters(&self.repository, None)
            .and_then(|()| {
                git.write_show(&ShowRequest {
                    repository: &self.repository,
                    id,
                    base: &step.base,
                    commit: &commit,
                    first: step.shown.as_ref(),
                    file_bytes: self.work.show_file_bytes.get(),
                    bytes: self.work.show_bytes.get(),
                })
            })
            .map_err(|reason| Stop::named(reason, OrderRefusal::JoinNotShown))?;
        if step.shown.is_none() {
            self.manager
                .registry
                .record_shown(id, &shown)
                .map_err(Stop::failed)?;
        }
        Ok(OrderAnswer::of_shown(&step, &shown))
    }

    /// The commit the ended `make`, `keep` or `join` of `id` left. That of a conflict has the marks.
    fn left(&self, id: &OrderName) -> Result<CommitId, Stop> {
        let registry = &self.manager.registry;
        let made = registry
            .find_order(id)
            .map_err(Stop::failed)?
            .filter(|made| made.repository_root == self.repository && made.path.is_some());
        let left = match made {
            Some(made) => Some(made.commit),
            None => self
                .saved_step(id)?
                .filter(|step| step.ended)
                .and_then(|step| step.result)
                .map(|result| result.commit),
        };
        left.ok_or_else(|| {
            Stop::because(
                OrderRefusal::StartUnknown,
                "start-left-no-commit",
                "no `make`, `keep` or `join` of the id in `from` has ended",
            )
        })
    }

    /// Write files at the commit an order left. Nothing is saved: the commit stays what it is, so the
    /// same order writes the same file at any time.
    pub(super) fn show_files(&self, order: &FilesOrder) -> Result<OrderAnswer, Stop> {
        let registry = &self.manager.registry;
        let (tree, step, landing) = (
            registry.find_order(&order.id).map_err(Stop::failed)?,
            registry.find_step(&order.id).map_err(Stop::failed)?,
            registry.find_landing(&order.id).map_err(Stop::failed)?,
        );
        if tree.is_some() || step.is_some() || landing.is_some() {
            return Err(used_otherwise());
        }
        let commit = self.left(&order.from)?;
        self.require_commit(commit.as_str())?;
        let shown = self
            .manager
            .git
            .write_files(&FilesRequest {
                repository: &self.repository,
                id: &order.id,
                commit: &commit,
                files: &order.files,
                file_bytes: self.work.show_file_bytes.get(),
                bytes: self.work.files_bytes.get(),
            })
            .map_err(|reason| Stop::named(reason, OrderRefusal::JoinNotShown))?;
        Ok(OrderAnswer::of_files(&order.id, &commit, &shown))
    }
}

/// The message of the commit `step` makes. It holds no word of a caller but the purpose and ids.
fn message(step: &StepRecord, name: &str, value: &str) -> String {
    format!("{}\n\nOrder: {}\n{name}: {value}\n", step.purpose, step.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_author_is_written_as_it_stands() {
        let author = |name: &str, email: &str| Author::new(name.into(), email.into());
        let kept = author("Order Service 2", "orders@example.invalid").unwrap();
        assert_eq!(
            (kept.name(), kept.email()),
            ("Order Service 2", "orders@example.invalid")
        );
        for refused in ["", " a", "a ", "a.", "a\nb", "a<b", "a>b", "\u{7}"] {
            assert!(author(refused, "a@b").is_err(), "{refused:?}");
            assert!(author("a", refused).is_err(), "{refused:?}");
        }
    }
}
