//! Moving the base branch to the change of a join, once a program had it checked and read.
//!
//! A `land` makes one commit with the files and the parent of the join's commit and a text of the
//! caller, and moves the base branch to it, from that parent alone. Everything the commit is made
//! from is saved with the order, so the order ends with one commit however often it is sent. An
//! order is saved once nothing that stands refuses it, so one that is refused leaves nothing. The
//! adapter brings the files and the branch along together, or leaves both as they were.

use super::work::{Author, NewCommit, WorkPort, used_otherwise};
use super::{OrderDesk, OrderPort, Stop};
use crate::{CREATION_RUNNING, Clock, GitPort, RegistryPort};
use b10x_worktree_domain::{
    CommitId, LandOrder, LandRecord, OrderAnswer, OrderKind, OrderName, OrderRefusal, OrderState,
    Refusal,
};
use std::path::Path;

/// Refusal code of a base that is no branch of the repository, so no order can move it.
pub const LAND_BASE_NOT_A_BRANCH: &str = "land-base-not-a-branch";
/// Refusal code of a base branch that is not at the commit it is to move from.
pub const BASE_MOVED: &str = "base-moved";
/// Refusal code of a base branch that a linked tree works on.
pub const BASE_IN_OTHER_TREE: &str = "base-in-other-tree";
/// Refusal code of a primary checkout in which Git holds a lock or an operation is in progress.
pub const CHECKOUT_LOCKED: &str = "checkout-locked";
/// Refusal code of a primary checkout whose files Git keeps at another place.
pub const CHECKOUT_ELSEWHERE: &str = "checkout-elsewhere";
/// Refusal code of a change or a file of somebody where the new files are to stand.
pub const FILE_IN_THE_WAY: &str = "file-in-the-way";
/// Refusal code of a file of the service beside the index that cannot be read or written.
pub const LANDING_FILES_FAILED: &str = "landing-files-failed";

/// A branch to be moved to a commit that has the files of another one.
#[derive(Debug, Clone, Copy)]
pub struct LandRequest<'a> {
    /// The primary checkout of the repository.
    pub repository: &'a Path,
    /// The id of the order.
    pub id: &'a OrderName,
    /// Who the move is by.
    pub author: &'a Author,
    /// The full name of the branch.
    pub branch: &'a str,
    /// The commit it moves from.
    pub from: &'a CommitId,
    /// A commit that a ref holds, with the files the branch moves to.
    pub files: &'a CommitId,
}

/// The Git calls that bring a commit to the base branch.
pub trait LandPort: Send + Sync {
    /// Refuse as [`LAND_BASE_NOT_A_BRANCH`] a `name` that is not the full name of a branch of
    /// `repository`, or that of one that leads to another ref.
    fn require_branch(&self, repository: &Path, name: &str) -> Result<(), Refusal>;
    /// The first of `commits` that is `tip` or an ancestor of it. One the repository has no more is
    /// none.
    fn first_on(
        &self,
        repository: &Path,
        commits: &[CommitId],
        tip: &CommitId,
    ) -> Result<Option<CommitId>, Refusal>;
    /// Make `commit` with the files of the commit `taken`. Nothing holds it yet.
    fn land_commit(&self, commit: &NewCommit<'_>, taken: &CommitId) -> Result<CommitId, Refusal>;
    /// Take back what a killed [`move_branch`](Self::move_branch) to the commit `to` left in the
    /// primary checkout, unless the branch moved. Where nothing is left, this changes nothing.
    ///
    /// Starts no program that a setting names, so no setting refuses it.
    fn take_back(&self, request: &LandRequest<'_>, to: &CommitId) -> Result<(), Refusal>;
    /// Refuse what would refuse the move as things stand. Writes and locks nothing in the
    /// repository.
    fn require_movable(&self, request: &LandRequest<'_>) -> Result<(), Refusal>;
    /// Move a branch to the commit `to`, whose one parent is the commit it moves from, and the files
    /// of the primary checkout where that has it checked out. Nothing of an earlier call for the
    /// request is left there.
    ///
    /// With a refusal the branch and the files are what they were, except where what the refusal
    /// is about keeps the files from going back: then the checkout stays locked for this request.
    fn move_branch(&self, request: &LandRequest<'_>, to: &CommitId) -> Result<(), Refusal>;
}

impl Stop {
    fn not_landed(refusal: Refusal) -> Self {
        if refusal.code == CREATION_RUNNING {
            Self::Running
        } else {
            Self::named(refusal, OrderRefusal::BaseNotMoved)
        }
    }
}

impl<G, R, C> OrderDesk<G, R, C>
where
    G: GitPort + WorkPort + LandPort,
    R: RegistryPort + OrderPort,
    C: Clock,
{
    pub(super) fn land(&self, order: &LandOrder) -> Result<OrderAnswer, Stop> {
        if !self.land {
            // What an earlier service was allowed to begin goes back all the same.
            let begun = self
                .saved_landing(&order.id)?
                .filter(|saved| saved.is_of(order) && !saved.ended);
            if let Some(begun) = begun {
                let _turn = self.turn(&order.id)?;
                self.take_back(&begun)?;
            }
            return Err(Stop::because(
                OrderRefusal::LandNotAllowed,
                "land-not-in-settings",
                "the settings do not allow a `land`",
            ));
        }
        if let Some(answer) = self.landing(order)?.answer(OrderKind::Land) {
            return Ok(answer);
        }
        let _turn = self.turn(&order.id)?;
        // Another connection may have ended the order since it was read.
        let landing = self.landing(order)?;
        if let Some(answer) = landing.answer(OrderKind::Land) {
            return Ok(answer);
        }
        self.take_back(&landing)?;
        if landing.branch != self.base.as_str() {
            return Err(Stop::because(
                OrderRefusal::BaseMoved,
                "base-is-another-branch",
                "the settings name another base branch than when the order was saved",
            ));
        }
        let (mut saved, commit) = match self.landed(&landing.join, None)? {
            Some(held) => (self.save(order, &landing)?, held),
            None => self.bring(order, &landing)?,
        };
        self.manager
            .registry
            .record_landed(&saved.id, &commit)
            .map_err(Stop::failed)?;
        saved.commit = Some(commit);
        saved.ended = true;
        Ok(OrderAnswer::of_landing(
            OrderKind::Land,
            &saved,
            OrderState::Landed,
        ))
    }

    /// Make the commit of `landing` and move the branch to it. Returns what was saved for `order`,
    /// and the commit with which the branch holds the change then.
    fn bring(
        &self,
        order: &LandOrder,
        landing: &LandRecord,
    ) -> Result<(LandRecord, CommitId), Stop> {
        // The files come into the primary checkout, so a filter may be no file of it either.
        self.require_filters(&self.repository)
            .map_err(Stop::not_landed)?;
        let git = &self.manager.git;
        if let Err(refusal) = git.require_movable(&self.request(landing)) {
            let held = self.brought_by_others(landing, refusal)?;
            return Ok((self.save(order, landing)?, held));
        }
        let saved = self.save(order, landing)?;
        let commit = self.commit_of(&saved)?;
        match git.move_branch(&self.request(&saved), &commit) {
            Ok(()) => Ok((saved, commit)),
            Err(refusal) => {
                let held = self.brought_by_others(&saved, refusal)?;
                Ok((saved, held))
            }
        }
    }

    /// The commit with which the branch holds the change of `landing`, when somebody else brought it
    /// there first and `refusal` says no more than that.
    fn brought_by_others(&self, landing: &LandRecord, refusal: Refusal) -> Result<CommitId, Stop> {
        let held = if refusal.code == BASE_MOVED {
            self.landed(&landing.join, None)?
        } else {
            None
        };
        held.ok_or_else(|| Stop::not_landed(refusal))
    }

    /// The branch to be moved for `landing`.
    fn request<'a>(&'a self, landing: &'a LandRecord) -> LandRequest<'a> {
        LandRequest {
            repository: &self.repository,
            id: &landing.id,
            author: &self.work.author,
            branch: &landing.branch,
            from: &landing.base,
            files: &landing.taken,
        }
    }

    /// Take back what a killed try for `landing` left. Without a commit none has begun.
    fn take_back(&self, landing: &LandRecord) -> Result<(), Stop> {
        match &landing.commit {
            Some(commit) => self
                .manager
                .git
                .take_back(&self.request(landing), commit)
                .map_err(Stop::not_landed),
            None => Ok(()),
        }
    }

    /// The landing of `order`: the saved one, or the one it is saved as when nothing refuses it.
    fn landing(&self, order: &LandOrder) -> Result<LandRecord, Stop> {
        let registry = &self.manager.registry;
        match registry.find_landing(&order.id).map_err(Stop::failed)? {
            Some(saved) => self.own(order, saved),
            None => self.new_landing(order),
        }
    }

    /// Save `landing` for `order` unless it is saved, and return what is saved.
    fn save(&self, order: &LandOrder, landing: &LandRecord) -> Result<LandRecord, Stop> {
        let registry = &self.manager.registry;
        let saved = registry.save_landing(landing).map_err(Stop::failed)?;
        self.own(order, saved.ok_or_else(used_otherwise)?)
    }

    /// `saved`, unless its id was used for anything else than `order`.
    fn own(&self, order: &LandOrder, saved: LandRecord) -> Result<LandRecord, Stop> {
        if saved.repository_root != self.repository {
            return Err(Stop::because(
                OrderRefusal::IdTaken,
                "order-of-another-repository",
                "the id was saved for another repository",
            ));
        }
        if !saved.is_of(order) {
            return Err(used_otherwise());
        }
        Ok(saved)
    }

    /// What `order` is saved with: all that its commit is made from.
    fn new_landing(&self, order: &LandOrder) -> Result<LandRecord, Stop> {
        let registry = &self.manager.registry;
        let (make, step) = (
            registry.find_order(&order.id),
            registry.find_step(&order.id),
        );
        if make.map_err(Stop::failed)?.is_some() || step.map_err(Stop::failed)?.is_some() {
            return Err(used_otherwise());
        }
        let (join, taken) = self.joined(&order.join, OrderRefusal::JoinUnknown)?;
        Ok(LandRecord {
            id: order.id.clone(),
            repository_root: self.repository.clone(),
            join: join.id,
            tree: join.tree,
            title: order.title.clone(),
            body: order.body.clone(),
            branch: self.base.as_str().to_owned(),
            saved_at: self.manager.clock.now(),
            base: join.base,
            taken,
            commit: None,
            ended: false,
        })
    }

    /// The commit of `saved`. One that was made stays the one, also where the settings have another
    /// author by now, as long as the repository has it: no ref holds it before the branch does.
    fn commit_of(&self, saved: &LandRecord) -> Result<CommitId, Stop> {
        let git = &self.manager.git;
        if let Some(commit) = &saved.commit {
            match git.resolve_revision(&self.repository, commit.as_str()) {
                Ok(_) => return Ok(commit.clone()),
                Err(refusal) if refusal.code == "revision-not-found" => {}
                Err(refusal) => return Err(Stop::failed(refusal)),
            }
        }
        let message = saved.message();
        let commit = NewCommit {
            repository: &self.repository,
            author: &self.work.author,
            at: saved.saved_at,
            parent: &saved.base,
            message: &message,
        };
        let commit = git
            .land_commit(&commit, &saved.taken)
            .map_err(Stop::not_committed)?;
        self.manager
            .registry
            .record_land_commit(&saved.id, &commit)
            .map_err(Stop::failed)?;
        Ok(commit)
    }

    /// The saved landing of `id` for this repository.
    pub(super) fn saved_landing(&self, id: &OrderName) -> Result<Option<LandRecord>, Stop> {
        Ok(self
            .manager
            .registry
            .find_landing(id)
            .map_err(Stop::failed)?
            .filter(|landing| landing.repository_root == self.repository))
    }

    /// The commit with which the base branch holds the change of the join or of the tree `of`, if it
    /// does. The branch is at `tip`, or wherever it is now.
    pub(super) fn landed(
        &self,
        of: &OrderName,
        tip: Option<&CommitId>,
    ) -> Result<Option<CommitId>, Stop> {
        let registry = &self.manager.registry;
        let commits = registry.landing_commits(of).map_err(Stop::failed)?;
        if commits.is_empty() {
            return Ok(None);
        }
        let tip = match tip {
            Some(tip) => tip.clone(),
            None => match self.base_tip() {
                // A branch that is not there holds nothing.
                Err(Stop::Refused(_, refusal)) if refusal.code == "revision-not-found" => {
                    return Ok(None);
                }
                tip => tip?,
            },
        };
        let git = &self.manager.git;
        git.first_on(&self.repository, &commits, &tip)
            .map_err(Stop::failed)
    }

    /// What became of a `land`.
    pub(super) fn look_at_landing(&self, mut landing: LandRecord) -> Result<OrderAnswer, Stop> {
        let id = landing.id.clone();
        let running = !landing.ended
            && (self.is_running(&id)
                || self
                    .manager
                    .git
                    .creation_running(&id.tree_id())
                    .map_err(Stop::failed)?);
        if !running && !landing.ended {
            // It may have come further between the two.
            landing = self.saved_landing(&id)?.unwrap_or(landing);
        }
        let state = if running {
            OrderState::Running
        } else {
            OrderState::Interrupted
        };
        Ok(landing
            .answer(OrderKind::Look)
            .unwrap_or_else(|| OrderAnswer::of_landing(OrderKind::Look, &landing, state)))
    }
}
