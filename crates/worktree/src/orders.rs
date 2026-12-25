//! The orders of a program: make a tree, look what became of it, finish it, in [`work`] keep, join
//! and show what changed in it, and in [`land`] bring that to the base branch.
//!
//! The id of an order is its key. [`OrderDesk`] saves an order before it acts, answers a known one
//! with its first answer, and takes up one that a kill interrupted. `docs/orders.md` lists every
//! state a kill can leave.

use crate::{
    ARCHIVES_SET_ASIDE, CREATION_RUNNING, Clock, FILE_NOT_REGULAR, FILTER_IN_TREE,
    FILTER_NOT_ALLOWED, FinishOptions, GIT_UNAVAILABLE, GIT_WITHOUT_ANSWER, GitPort, RegistryPort,
    SUBMODULES_TOO_DEEP, TIME_LIMIT, TREE_PATHS_TOO_LARGE, TREE_TOO_DEEP, TREE_TOO_LARGE,
    TreeBounds, WORKTREEKEEP_TOO_LARGE, WorktreeManager, require_canonical_policy,
};
use b10x_worktree_domain::{
    CommitId, CreateRequest, GitRevision, LandRecord, Lifecycle, MakeOrder, ORDER_OWNER, Order,
    OrderAnswer, OrderKind, OrderName, OrderRecord, OrderRefusal, OrderState, Refusal, ShownFile,
    StepRecord, StepResult, WorkspacePolicy, WorktreeRecord,
};
use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

pub mod land;
pub mod work;

use land::{
    BASE_IN_OTHER_TREE, BASE_MOVED, CHECKOUT_ELSEWHERE, CHECKOUT_LOCKED, FILE_IN_THE_WAY,
    LANDING_FILES_FAILED, LandPort,
};
use work::{
    KEEP_TOO_LARGE, KEEP_TOO_MANY_FILES, LINK_IN_TREE, MERGE_DRIVER_NOT_ALLOWED, NOTHING_TO_KEEP,
    REF_LOCKED, REPOSITORY_IN_TREE, SHOW_FILE_TOO_LARGE, SHOW_TOO_LARGE, WorkPort, WorkSettings,
};

/// Durable orders. Every method that returns has written what it says.
pub trait OrderPort: Send + Sync {
    /// Save `order` unless its id is known, and return what is saved under the id: nothing when
    /// that is another order than a `make`.
    fn save_order(&self, order: &OrderRecord) -> Result<Option<OrderRecord>, Refusal>;
    /// The order saved under `id`.
    fn find_order(&self, id: &OrderName) -> Result<Option<OrderRecord>, Refusal>;
    /// Record where the tree of an unanswered `make` stands.
    fn record_made(&self, id: &OrderName, path: &Path) -> Result<(), Refusal>;
    /// Save when a `finish` was ordered, or with `None` that it was refused.
    fn save_finish(&self, id: &OrderName, now: Option<i64>) -> Result<(), Refusal>;
    /// Record the commit the tree was finished at.
    fn record_finished(&self, id: &OrderName, head: &str) -> Result<(), Refusal>;
    /// Save `step` unless its id is known, and return what is saved under the id: nothing when
    /// that is a `make` or a `land`.
    fn save_step(&self, step: &StepRecord) -> Result<Option<StepRecord>, Refusal>;
    /// The `keep` or the `join` saved under `id`.
    fn find_step(&self, id: &OrderName) -> Result<Option<StepRecord>, Refusal>;
    /// The `keep` of the tree `tree` that ended last.
    fn last_kept(&self, tree: &OrderName) -> Result<Option<StepRecord>, Refusal>;
    /// Record the commit of a step that has not ended.
    fn record_result(&self, id: &OrderName, result: &StepResult) -> Result<(), Refusal>;
    /// Record that the commit of a step is held, which ends the step.
    fn record_ended(&self, id: &OrderName) -> Result<(), Refusal>;
    /// Record the first file that shows a join.
    fn record_shown(&self, id: &OrderName, shown: &ShownFile) -> Result<(), Refusal>;
    /// Save `landing` unless its id is known, and return what is saved under the id: nothing when
    /// that is another order than a `land`.
    fn save_landing(&self, landing: &LandRecord) -> Result<Option<LandRecord>, Refusal>;
    /// The `land` saved under `id`.
    fn find_landing(&self, id: &OrderName) -> Result<Option<LandRecord>, Refusal>;
    /// The commits with which a branch can hold the change of the join or of the tree `of`, whether or
    /// not one does. The join that ended last comes first, and of each join what a `land` made or ended
    /// with, the last one saved first, and then its own commit.
    fn landing_commits(&self, of: &OrderName) -> Result<Vec<CommitId>, Refusal>;
    /// Record the commit of a `land` that has not ended.
    fn record_land_commit(&self, id: &OrderName, commit: &CommitId) -> Result<(), Refusal>;
    /// Record that the base branch holds the change of a `land` with `commit`, which ends it.
    fn record_landed(&self, id: &OrderName, commit: &CommitId) -> Result<(), Refusal>;
}

/// The archives of one tree that may be set aside before a `finish` of it is refused.
const SET_ASIDE_LIMIT: usize = 3;

/// What the settings of the service say of its orders.
#[derive(Debug, Clone)]
pub struct DeskSettings {
    /// The branch the trees start from and a `join` is built on.
    pub base: GitRevision,
    /// The most trees that are not finished at once.
    pub trees: NonZeroUsize,
    /// How large a tree may be that is finished or kept.
    pub tree: TreeBounds,
    /// The commits and the shown files.
    pub work: WorkSettings,
    /// Whether a `land` may move the base branch, which is then a branch of the repository.
    pub land: bool,
}

/// Carries out orders for the trees of one repository.
pub struct OrderDesk<G, R, C> {
    manager: WorktreeManager<G, R, C>,
    policy: WorkspacePolicy,
    repository: PathBuf,
    base: GitRevision,
    trees: NonZeroUsize,
    largest: TreeBounds,
    work: WorkSettings,
    land: bool,
    running: Mutex<BTreeSet<OrderName>>,
    placed: Mutex<BTreeSet<OrderName>>,
    holding: Mutex<BTreeSet<OrderName>>,
    report: fn(&OrderName, OrderRefusal, &Refusal),
}

/// An id in a set of ids, until it is dropped: the one turn at an id, or the place of a tree no
/// record holds yet or of a commit no ref holds yet.
struct Held<'a> {
    ids: &'a Mutex<BTreeSet<OrderName>>,
    id: OrderName,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// Why an order did not end with its answer.
enum Stop {
    /// A Git process of an earlier run still works on it.
    Running,
    /// It is refused, for the operator's eyes with a reason.
    Refused(OrderRefusal, Refusal),
}

impl Stop {
    fn failed(refusal: Refusal) -> Self {
        Self::named(refusal, OrderRefusal::ServiceFailed)
    }

    fn not_made(refusal: Refusal) -> Self {
        if refusal.code == CREATION_RUNNING {
            Self::Running
        } else {
            Self::named(refusal, OrderRefusal::TreeNotMade)
        }
    }

    fn not_finished(refusal: Refusal) -> Self {
        Self::named(refusal, OrderRefusal::TreeNotFinished)
    }

    fn not_committed(refusal: Refusal) -> Self {
        Self::named(refusal, OrderRefusal::CommitNotMade)
    }

    /// The name of `refusal` in the protocol, `otherwise` where it has none of its own.
    fn named(refusal: Refusal, otherwise: OrderRefusal) -> Self {
        let name = match refusal.code.as_str() {
            "live-session" => OrderRefusal::TreeInUse,
            "worktree-locked" => OrderRefusal::TreeLocked,
            FILTER_IN_TREE => OrderRefusal::FilterInTree,
            FILTER_NOT_ALLOWED => OrderRefusal::FilterNotAllowed,
            TIME_LIMIT => OrderRefusal::TimeLimit,
            GIT_WITHOUT_ANSWER | GIT_UNAVAILABLE | LANDING_FILES_FAILED => {
                OrderRefusal::ServiceFailed
            }
            TREE_TOO_LARGE => OrderRefusal::TreeTooLarge,
            TREE_PATHS_TOO_LARGE => OrderRefusal::TreePathsTooLarge,
            TREE_TOO_DEEP => OrderRefusal::TreeTooDeep,
            SUBMODULES_TOO_DEEP => OrderRefusal::SubmodulesTooDeep,
            ARCHIVES_SET_ASIDE => OrderRefusal::ArchivesSetAside,
            FILE_NOT_REGULAR => OrderRefusal::FileNotRegular,
            WORKTREEKEEP_TOO_LARGE => OrderRefusal::WorktreekeepTooLarge,
            LINK_IN_TREE => OrderRefusal::LinkInTree,
            REPOSITORY_IN_TREE => OrderRefusal::RepositoryInTree,
            NOTHING_TO_KEEP => OrderRefusal::NothingToKeep,
            KEEP_TOO_MANY_FILES => OrderRefusal::KeepTooManyFiles,
            KEEP_TOO_LARGE => OrderRefusal::KeepTooLarge,
            MERGE_DRIVER_NOT_ALLOWED => OrderRefusal::MergeDriverNotAllowed,
            REF_LOCKED => OrderRefusal::RefLocked,
            SHOW_FILE_TOO_LARGE => OrderRefusal::ShowFileTooLarge,
            SHOW_TOO_LARGE => OrderRefusal::ShowTooLarge,
            BASE_MOVED => OrderRefusal::BaseMoved,
            BASE_IN_OTHER_TREE => OrderRefusal::BaseInOtherTree,
            CHECKOUT_LOCKED => OrderRefusal::CheckoutLocked,
            CHECKOUT_ELSEWHERE => OrderRefusal::CheckoutElsewhere,
            FILE_IN_THE_WAY => OrderRefusal::FileInTheWay,
            _ => otherwise,
        };
        Self::Refused(name, refusal)
    }

    fn because(refusal: OrderRefusal, code: &str, message: &str) -> Self {
        Self::Refused(refusal, Refusal::new(code, message))
    }
}

impl<G, R, C> OrderDesk<G, R, C>
where
    G: GitPort + WorkPort + LandPort,
    R: RegistryPort + OrderPort,
    C: Clock,
{
    /// A desk for the repository at `repository`. There is no desk while a content filter or a
    /// merge driver is set there that the Git adapter does not allow, and none that may land on a
    /// base that is no branch of the repository.
    ///
    /// `report` gets the reason behind a refusal, which the answer does not carry.
    pub fn new(
        manager: WorktreeManager<G, R, C>,
        policy: WorkspacePolicy,
        repository: &Path,
        settings: DeskSettings,
        report: fn(&OrderName, OrderRefusal, &Refusal),
    ) -> Result<Self, Refusal> {
        require_canonical_policy(&policy)?;
        let git = &manager.git;
        let repository = git.repository_snapshot(repository)?.root;
        git.resolve_revision(&repository, settings.base.as_str())?;
        git.require_filters(&repository, None)?;
        git.require_merge_drivers(&repository)?;
        if settings.land {
            git.require_branch(&repository, settings.base.as_str())?;
        }
        Ok(Self {
            manager,
            policy,
            repository,
            base: settings.base,
            trees: settings.trees,
            largest: settings.tree,
            work: settings.work,
            land: settings.land,
            running: Mutex::new(BTreeSet::new()),
            placed: Mutex::new(BTreeSet::new()),
            holding: Mutex::new(BTreeSet::new()),
            report,
        })
    }

    /// Carry `order` out, or say what became of it.
    pub fn answer(&self, order: Order) -> OrderAnswer {
        let (kind, id) = match &order {
            Order::Make(make) => (OrderKind::Make, make.id.clone()),
            Order::Look { id, .. } => (OrderKind::Look, id.clone()),
            Order::Finish(id) => (OrderKind::Finish, id.clone()),
            Order::Keep(step) => (OrderKind::Keep, step.id.clone()),
            Order::Join(step) => (OrderKind::Join, step.id.clone()),
            Order::Show(id) => (OrderKind::Show, id.clone()),
            Order::Files(files) => (OrderKind::Show, files.id.clone()),
            Order::Land(land) => (OrderKind::Land, land.id.clone()),
        };
        let answered = match order {
            Order::Make(make) => self.make(&make),
            Order::Look { id, landed } => self.look(&id, landed),
            Order::Finish(id) => self.finish(&id),
            Order::Keep(step) => self.keep(&step),
            Order::Join(step) => self.join(&step),
            Order::Show(id) => self.show(&id),
            Order::Files(files) => self.show_files(&files),
            Order::Land(land) => self.land(&land),
        };
        answered.unwrap_or_else(|stop| match stop {
            Stop::Running => self.running_answer(kind, &id),
            Stop::Refused(refusal, reason) => {
                (self.report)(&id, refusal, &reason);
                OrderAnswer::refused(Some(kind), Some(&id), refusal)
            }
        })
    }

    fn running_answer(&self, kind: OrderKind, id: &OrderName) -> OrderAnswer {
        let registry = &self.manager.registry;
        let state = OrderState::Running;
        if let Ok(Some(saved)) = registry.find_order(id) {
            OrderAnswer::of(kind, &saved, state)
        } else if let Ok(Some(step)) = registry.find_step(id) {
            OrderAnswer::of_step(kind, &step, state)
        } else if let Ok(Some(landing)) = registry.find_landing(id) {
            OrderAnswer::of_landing(kind, &landing, state)
        } else {
            OrderAnswer::refused(Some(kind), Some(id), OrderRefusal::ServiceFailed)
        }
    }

    fn turn(&self, id: &OrderName) -> Result<Held<'_>, Stop> {
        let taken = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone());
        if !taken {
            return Err(Stop::Running);
        }
        Ok(Held {
            ids: &self.running,
            id: id.clone(),
        })
    }

    /// The place for one more tree, held until the registry's record of the tree takes it over.
    fn place(&self, id: &OrderName) -> Result<Held<'_>, Stop> {
        let mut placed = self.placed.lock().unwrap_or_else(PoisonError::into_inner);
        let mut taken: BTreeSet<String> = self
            .manager
            .registry
            .list()
            .map_err(Stop::failed)?
            .into_iter()
            .filter(|record| {
                record.owner == ORDER_OWNER
                    && record.repository_root == self.repository
                    && !matches!(record.lifecycle, Lifecycle::Finished | Lifecycle::Removed)
            })
            .map(|record| record.id.to_string())
            .collect();
        taken.extend(placed.iter().map(ToString::to_string));
        if taken.len() >= self.trees.get() {
            return Err(Stop::because(
                OrderRefusal::TooManyTrees,
                "order-trees-at-limit",
                "as many trees of orders are not finished as the settings allow",
            ));
        }
        placed.insert(id.clone());
        Ok(Held {
            ids: &self.placed,
            id: id.clone(),
        })
    }

    fn is_running(&self, id: &OrderName) -> bool {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }

    /// The order saved under `id` for this repository.
    fn saved(&self, id: &OrderName) -> Result<OrderRecord, Stop> {
        self.manager
            .registry
            .find_order(id)
            .map_err(Stop::failed)?
            .filter(|saved| saved.repository_root == self.repository)
            .ok_or_else(|| {
                Stop::because(
                    OrderRefusal::IdUnknown,
                    "order-unknown",
                    "no order of this id was saved for the repository",
                )
            })
    }

    /// The registry's record of the tree `saved` made. A record of the same id that somebody
    /// else made has another owner or another creation time.
    fn own_record(&self, saved: &OrderRecord) -> Result<Option<WorktreeRecord>, Stop> {
        Ok(self
            .manager
            .registry
            .find_by_id(saved.id.as_str())
            .map_err(Stop::failed)?
            .filter(|record| {
                record.owner == ORDER_OWNER
                    && record.created_at == saved.saved_at
                    && record.repository_root == saved.repository_root
                    && record.purpose == saved.purpose.as_str()
            }))
    }

    fn make(&self, order: &MakeOrder) -> Result<OrderAnswer, Stop> {
        let id = &order.id;
        let registry = &self.manager.registry;
        let other = || {
            Stop::because(
                OrderRefusal::IdHasOtherContent,
                "order-content-differs",
                "the id was saved for another order or with other content",
            )
        };
        let saved = if let Some(saved) = registry.find_order(id).map_err(Stop::failed)? {
            saved
        } else {
            let (step, landing) = (registry.find_step(id), registry.find_landing(id));
            if step.map_err(Stop::failed)?.is_some() || landing.map_err(Stop::failed)?.is_some() {
                return Err(other());
            }
            // What the tree starts from is saved with the order, so it stays what it is.
            let (commit, parent) = self.start(&order.start)?;
            let now = self.manager.clock.now();
            let wanted =
                OrderRecord::new(order.clone(), commit, parent, self.repository.clone(), now);
            registry
                .save_order(&wanted)
                .map_err(Stop::failed)?
                .ok_or_else(other)?
        };
        if saved.repository_root != self.repository {
            return Err(Stop::because(
                OrderRefusal::IdTaken,
                "order-of-another-repository",
                "the id was saved for another repository",
            ));
        }
        if !saved.is_of(order) {
            return Err(other());
        }
        if let Some(answer) = saved.make_answer() {
            return Ok(answer);
        }
        let _turn = self.turn(id)?;
        // Another connection may have ended the order since it was read.
        let mut saved = self.saved(id)?;
        if let Some(answer) = saved.make_answer() {
            return Ok(answer);
        }
        let path = self.carry_out(&saved)?;
        registry.record_made(id, &path).map_err(Stop::failed)?;
        saved.path = Some(path);
        Ok(OrderAnswer::of(OrderKind::Make, &saved, OrderState::Made))
    }

    /// Bring the tree of `saved` to stand, from wherever an earlier try left it.
    fn carry_out(&self, saved: &OrderRecord) -> Result<PathBuf, Stop> {
        let commit = GitRevision::new(saved.commit.as_str()).map_err(Stop::failed)?;
        // An operator may have cleared an interrupted creation; nobody was told of that tree.
        let standing = self
            .own_record(saved)?
            .filter(|record| record.lifecycle != Lifecycle::Removed);
        if let Some(record) = standing {
            if matches!(
                record.lifecycle,
                Lifecycle::Provisioning | Lifecycle::Failed
            ) {
                self.manager
                    .resume_create(&self.policy, &record, commit)
                    .map_err(Stop::not_made)?;
            }
            return Ok(record.path);
        }
        // What an earlier order left is on no branch, and only the service made it.
        if saved.from.is_none() {
            self.require_on_base(saved.commit.as_str())?;
        }
        let request = CreateRequest {
            id: saved.id.tree_id(),
            repository: self.repository.clone(),
            purpose: saved.purpose.as_str().to_owned(),
            base: commit,
            owner: ORDER_OWNER.to_owned(),
        };
        let taken = |refusal: Refusal| match refusal.code.as_str() {
            "worktree-id-registered" | "worktree-path-registered" => {
                Stop::Refused(OrderRefusal::IdTaken, refusal)
            }
            _ => Stop::not_made(refusal),
        };
        let mut plan = self
            .manager
            .plan_create(&self.policy, request)
            .map_err(taken)?;
        // The record's creation time names the order it belongs to.
        plan.planned_at = saved.saved_at;
        self.require_filters(&plan.path).map_err(Stop::not_made)?;
        let _place = self.place(&saved.id)?;
        self.manager.create(&self.policy, &plan).map_err(taken)?;
        Ok(plan.path)
    }

    /// A commit is somebody else's work: Git may hand it to a listed filter alone, and may not run
    /// a file of it as one.
    fn require_filters(&self, tree: &Path) -> Result<(), Refusal> {
        self.manager
            .git
            .require_filters(&self.repository, Some(tree))
    }

    /// Refuse a commit the repository does not hold.
    fn require_commit(&self, commit: &str) -> Result<(), Stop> {
        // A shorter id, a tag or a name would resolve to something else than itself.
        match self.manager.git.resolve_revision(&self.repository, commit) {
            Ok(resolved) if resolved == commit => Ok(()),
            Ok(_) => Err(Stop::because(
                OrderRefusal::CommitUnknown,
                "commit-not-exact",
                "the id names no commit by its full id",
            )),
            Err(refusal) if refusal.code == "revision-not-found" => {
                Err(Stop::Refused(OrderRefusal::CommitUnknown, refusal))
            }
            Err(refusal) => Err(Stop::failed(refusal)),
        }
    }

    fn require_on_base(&self, commit: &str) -> Result<(), Stop> {
        self.require_commit(commit)?;
        let git = &self.manager.git;
        let base = git
            .resolve_revision(&self.repository, self.base.as_str())
            .map_err(Stop::failed)?;
        if git
            .is_on(&self.repository, commit, &base)
            .map_err(Stop::failed)?
        {
            Ok(())
        } else {
            Err(Stop::because(
                OrderRefusal::CommitNotOnBase,
                "commit-not-on-base",
                "the commit is not on the base branch",
            ))
        }
    }

    fn look(&self, id: &OrderName, landed: bool) -> Result<OrderAnswer, Stop> {
        if let Some(landing) = self.saved_landing(id)? {
            return self.look_at_landing(landing);
        }
        if let Some(step) = self.saved_step(id)? {
            return self.look_at_step(step, landed);
        }
        let saved = self.saved(id)?;
        let state = self.state(&saved)?;
        let mut shown = saved;
        if state == OrderState::Finished && shown.head.is_none() {
            shown.head = self.own_record(&shown)?.and_then(|record| record.head);
        }
        let landed = if landed { self.landed(id, None)? } else { None };
        Ok(OrderAnswer::of(OrderKind::Look, &shown, state).with_landed(landed))
    }

    fn state(&self, saved: &OrderRecord) -> Result<OrderState, Stop> {
        if self.is_running(&saved.id) {
            return Ok(OrderState::Running);
        }
        if saved.path.is_none() {
            let running = self
                .manager
                .git
                .creation_running(&saved.id.tree_id())
                .map_err(Stop::failed)?;
            return Ok(if running {
                OrderState::Running
            } else {
                OrderState::Interrupted
            });
        }
        let lifecycle = self.own_record(saved)?.map(|record| record.lifecycle);
        Ok(match lifecycle {
            None | Some(Lifecycle::Removed) => OrderState::Removed,
            Some(Lifecycle::Finished) => OrderState::Finished,
            Some(_) if saved.finish_saved_at.is_some() => OrderState::Interrupted,
            Some(_) => OrderState::Made,
        })
    }

    fn finish(&self, id: &OrderName) -> Result<OrderAnswer, Stop> {
        if let Some(answer) = self.saved(id)?.finish_answer() {
            return Ok(answer);
        }
        let _turn = self.turn(id)?;
        let mut saved = self.saved(id)?;
        if let Some(answer) = saved.finish_answer() {
            return Ok(answer);
        }
        if saved.path.is_none() {
            return Err(Stop::because(
                OrderRefusal::TreeNotReady,
                "order-has-no-tree",
                "the tree of this id was not made",
            ));
        }
        let head = self.finish_tree(&saved)?;
        self.manager
            .registry
            .record_finished(id, &head)
            .map_err(Stop::failed)?;
        saved.head = Some(head);
        Ok(OrderAnswer::of(
            OrderKind::Finish,
            &saved,
            OrderState::Finished,
        ))
    }

    /// Finish the tree of `saved` unless it already is, and return the commit it stands at. The
    /// tree is the one the registry records for the order, not one its path leads to.
    fn finish_tree(&self, saved: &OrderRecord) -> Result<String, Stop> {
        let gone = || {
            Stop::because(
                OrderRefusal::TreeGone,
                "tree-of-order-gone",
                "the registry holds no tree of this order any more",
            )
        };
        let record = self.own_record(saved)?.ok_or_else(gone)?;
        match record.lifecycle {
            Lifecycle::Finished => return record.head.ok_or_else(gone),
            Lifecycle::Removed => return Err(gone()),
            _ => {}
        }
        let registry = &self.manager.registry;
        registry
            .save_finish(&saved.id, Some(self.manager.clock.now()))
            .map_err(Stop::failed)?;
        let options = FinishOptions {
            discard_cache: false,
            archive: true,
        };
        // Before anything of the tree is read, by Git or here.
        let git = &self.manager.git;
        let finished = self
            .manager
            .require_set_aside_below(&record, SET_ASIDE_LIMIT)
            .and_then(|()| git.require_finishable(&record.path, &self.largest))
            .and_then(|()| self.require_filters(&record.path))
            .and_then(|()| self.manager.finish_record_with(&record, options));
        match finished {
            Ok(finished) => finished.evidence.head.ok_or_else(gone),
            Err(reason) => {
                registry
                    .save_finish(&saved.id, None)
                    .map_err(Stop::failed)?;
                Err(Stop::not_finished(reason))
            }
        }
    }
}
