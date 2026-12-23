//! Typed orders of a program: the values `worktree serve` reads, keeps and answers.
//!
//! `docs/orders.md` is the protocol. An order names things only through [`OrderName`] and
//! [`CommitId`], so nothing a caller wrote reaches Git or a path outside their alphabets.

use crate::WorktreeId;
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt::{Display, Formatter};
use std::path::PathBuf;

/// Version of the order protocol, `orders/1`.
pub const ORDER_PROTOCOL_VERSION: u64 = 1;

/// The service an answer names: other services speak the same protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum OrderService {
    Worktree,
}

/// The most octets one line of the protocol holds, its line feed included.
pub const ORDER_LINE_LIMIT: usize = 4096;

/// The owner class of a tree made on an order.
pub const ORDER_OWNER: &str = "typed-order";

/// The longest id or purpose of an order.
const ORDER_NAME_LIMIT: usize = 64;

/// The id or the purpose of an order: 1 to 64 lowercase letters, digits and hyphens, the first
/// one no hyphen.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct OrderName(String);

impl OrderName {
    /// Accept `value` when it is of the form.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        let allowed = (1..=ORDER_NAME_LIMIT).contains(&value.len())
            && !value.starts_with('-')
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        allowed.then_some(Self(value))
    }

    /// Borrow the validated text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The id of the tree an order of this id makes.
    pub fn tree_id(&self) -> WorktreeId {
        WorktreeId(self.0.clone())
    }
}

impl Display for OrderName {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A full commit id: 40 or 64 lowercase hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct CommitId(String);

impl CommitId {
    /// Accept `value` when it is of the form.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        let allowed = matches!(value.len(), 40 | 64)
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        allowed.then_some(Self(value))
    }

    /// Borrow the validated text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The orders of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrderKind {
    /// Make a tree.
    Make,
    /// Say what became of an id.
    Look,
    /// Finish the tree of an id.
    Finish,
    /// Make a commit of what changed in a tree.
    Keep,
    /// Join the last kept commit of a tree with the base branch.
    Join,
    /// Write what a join changes into a file.
    Show,
}

impl OrderKind {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "make" => Some(Self::Make),
            "look" => Some(Self::Look),
            "finish" => Some(Self::Finish),
            "keep" => Some(Self::Keep),
            "join" => Some(Self::Join),
            "show" => Some(Self::Show),
            _ => None,
        }
    }
}

/// One line of the protocol as it is written, before its values are checked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderMessage {
    version: u64,
    order: String,
    id: String,
    #[serde(default, deserialize_with = "written")]
    purpose: Option<String>,
    #[serde(default, deserialize_with = "written")]
    commit: Option<String>,
    #[serde(default, deserialize_with = "written")]
    from: Option<String>,
    #[serde(default, deserialize_with = "written")]
    tree: Option<String>,
}

/// A field that a line may leave out and that is a string where it stands, never `null`.
fn written<'de, D: Deserializer<'de>>(field: D) -> Result<Option<String>, D::Error> {
    String::deserialize(field).map(Some)
}

/// The version alone, read from a line that is not of this version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct OrderMessageVersion {
    /// The version the line names.
    pub version: u64,
}

/// One checked order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Make a tree.
    Make(MakeOrder),
    /// Say what became of the id.
    Look(OrderName),
    /// Finish the tree of the id.
    Finish(OrderName),
    /// Make a commit of what changed in a tree.
    Keep(StepOrder),
    /// Join the last kept commit of a tree with the base branch.
    Join(StepOrder),
    /// Write what the join of the id changes into a file.
    Show(OrderName),
}

/// Where a tree is to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderStart {
    /// At a commit of the base branch.
    Commit(CommitId),
    /// At what the `keep` or the `join` of this id left.
    From(OrderName),
}

/// What a tree is to be made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakeOrder {
    /// The caller's id, which is the key of the order and the id of the tree.
    pub id: OrderName,
    /// What the tree is for.
    pub purpose: OrderName,
    /// Where the tree starts.
    pub start: OrderStart,
}

/// A `keep` or a `join`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOrder {
    /// The caller's id, which is the key of the order.
    pub id: OrderName,
    /// The id of the tree.
    pub tree: OrderName,
}

impl OrderMessage {
    /// Check every value, or give the refusal's answer.
    pub fn check(self) -> Result<Order, Box<OrderAnswer>> {
        let kind = OrderKind::parse(&self.order);
        let id = OrderName::new(self.id);
        let refuse = |refusal| Err(Box::new(OrderAnswer::refused(kind, id.as_ref(), refusal)));
        if self.version != ORDER_PROTOCOL_VERSION {
            return refuse(OrderRefusal::VersionNotSupported);
        }
        let Some(kind) = kind else {
            return refuse(OrderRefusal::OrderUnknown);
        };
        let Some(id) = id.clone() else {
            return refuse(OrderRefusal::IdNotAllowed);
        };
        match (kind, self.purpose, self.commit, self.from, self.tree) {
            (OrderKind::Make, Some(purpose), commit, from, None)
                if commit.is_some() != from.is_some() =>
            {
                let Some(purpose) = OrderName::new(purpose) else {
                    return refuse(OrderRefusal::PurposeNotAllowed);
                };
                let start = match (commit, from) {
                    (Some(commit), _) => CommitId::new(commit)
                        .map(OrderStart::Commit)
                        .ok_or(OrderRefusal::CommitNotAllowed),
                    (None, from) => from
                        .and_then(OrderName::new)
                        .map(OrderStart::From)
                        .ok_or(OrderRefusal::IdNotAllowed),
                };
                start.map_or_else(refuse, |start| {
                    Ok(Order::Make(MakeOrder { id, purpose, start }))
                })
            }
            (OrderKind::Keep | OrderKind::Join, None, None, None, Some(tree)) => {
                let Some(tree) = OrderName::new(tree) else {
                    return refuse(OrderRefusal::IdNotAllowed);
                };
                let order = StepOrder { id, tree };
                Ok(if kind == OrderKind::Keep {
                    Order::Keep(order)
                } else {
                    Order::Join(order)
                })
            }
            (OrderKind::Look, None, None, None, None) => Ok(Order::Look(id)),
            (OrderKind::Finish, None, None, None, None) => Ok(Order::Finish(id)),
            (OrderKind::Show, None, None, None, None) => Ok(Order::Show(id)),
            _ => refuse(OrderRefusal::OrderNotReadable),
        }
    }
}

/// What became of an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrderState {
    /// The tree stands.
    Made,
    /// An order for the id is being carried out.
    Running,
    /// The last order was saved, did not end, and nothing works on it.
    Interrupted,
    /// The tree is finished.
    Finished,
    /// The tree is gone.
    Removed,
    /// The `make` was refused for good.
    Refused,
    /// The change of the tree is a commit.
    Kept,
    /// The kept commit and the base are one commit.
    Joined,
    /// The kept commit and the base change the same place.
    Conflict,
    /// The file stands.
    Shown,
}

/// Every refusal of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrderRefusal {
    /// The line is not an order.
    OrderNotReadable,
    /// The version is another one.
    VersionNotSupported,
    /// The order is none of the protocol.
    OrderUnknown,
    /// An id is not of its form.
    IdNotAllowed,
    /// The purpose is not of its form.
    PurposeNotAllowed,
    /// The commit is not a full commit id.
    CommitNotAllowed,
    /// The id was used for another order, or for the same one with other content.
    IdHasOtherContent,
    /// The id belongs to a tree or an order of somebody else.
    IdTaken,
    /// The repository holds no commit of exactly this id.
    CommitUnknown,
    /// The commit is not on the base branch.
    CommitNotOnBase,
    /// As many trees stand as the settings allow.
    TooManyTrees,
    /// A filter of the repository would run a file of the tree.
    FilterInTree,
    /// A filter is set that the service's settings do not list.
    FilterNotAllowed,
    /// Git did not make the tree.
    TreeNotMade,
    /// No order of this id was saved.
    IdUnknown,
    /// The `make` of this id has not ended, or was refused.
    TreeNotReady,
    /// A session holds a lease on the tree.
    TreeInUse,
    /// Git holds a lock in the tree, or an operation is in progress.
    TreeLocked,
    /// The tree could not be proven recoverable.
    TreeNotFinished,
    /// The files of the tree are larger together than the settings allow.
    TreeTooLarge,
    /// The paths of its entries are longer together than the settings of the service allow.
    TreePathsTooLarge,
    /// The directories of the tree go deeper than Git looks.
    TreeTooDeep,
    /// The submodules of the tree are nested deeper than the service looks.
    SubmodulesTooDeep,
    /// As many archives of the tree are set aside as the service leaves standing.
    ArchivesSetAside,
    /// A file of the tree that Git reads is a link, a pipe or anything else but a file.
    FileNotRegular,
    /// The tree was retired without an order.
    TreeGone,
    /// Nothing a tree can start from was left by an order of the id in `from`.
    StartUnknown,
    /// No `make` of the id in `tree` was saved.
    TreeUnknown,
    /// The tree is finished.
    TreeFinished,
    /// The tree holds a symbolic link that Git does not ignore.
    LinkInTree,
    /// The tree holds a repository that Git does not ignore.
    RepositoryInTree,
    /// Nothing changed in the tree.
    NothingToKeep,
    /// More files changed than one `keep` takes.
    KeepTooManyFiles,
    /// The changed files are larger together than one `keep` takes.
    KeepTooLarge,
    /// The service holds as many commits as the settings allow.
    TooManyCommits,
    /// No `keep` of the tree has ended.
    NothingKept,
    /// A merge driver is set that the service's settings do not list.
    MergeDriverNotAllowed,
    /// Git did not make the commit.
    CommitNotMade,
    /// A lock file of Git stands on the ref that is to hold the commit.
    RefLocked,
    /// The `join` ended in a conflict, which is no candidate.
    JoinInConflict,
    /// The `join` of this id has not ended.
    JoinNotReady,
    /// What changed in one file is longer than the settings allow.
    ShowFileTooLarge,
    /// The whole file is longer than the settings allow.
    ShowTooLarge,
    /// The file could not be written.
    JoinNotShown,
    /// A Git call took longer than the settings allow.
    TimeLimit,
    /// The service could not read or write its state.
    ServiceFailed,
}

impl OrderRefusal {
    /// Whether the refusal ends a `make` for good, so that it is saved as its first answer.
    pub const fn ends_a_make(self) -> bool {
        matches!(
            self,
            Self::IdTaken | Self::CommitUnknown | Self::CommitNotOnBase
        )
    }

    /// The spelling of a refusal that [ends a `make`](Self::ends_a_make) in the durable state.
    pub const fn stored(self) -> Option<&'static str> {
        match self {
            Self::IdTaken => Some("id-taken"),
            Self::CommitUnknown => Some("commit-unknown"),
            Self::CommitNotOnBase => Some("commit-not-on-base"),
            _ => None,
        }
    }

    /// Read [`Self::stored`] back.
    pub fn from_stored(value: &str) -> Option<Self> {
        [Self::IdTaken, Self::CommitUnknown, Self::CommitNotOnBase]
            .into_iter()
            .find(|refusal| refusal.stored() == Some(value))
    }
}

/// One answer, its fields in the order they are written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderAnswer {
    version: u64,
    service: OrderService,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<OrderKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<OrderName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<OrderState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tree: Option<OrderName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kept: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tip: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ignored: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<OrderRefusal>,
}

impl OrderAnswer {
    /// An answer with no field that hangs on what it answers.
    fn plain(ok: bool, order: Option<OrderKind>, id: Option<&OrderName>) -> Self {
        Self {
            version: ORDER_PROTOCOL_VERSION,
            service: OrderService::Worktree,
            ok,
            order,
            id: id.cloned(),
            state: None,
            tree: None,
            kept: None,
            base: None,
            commit: None,
            tip: None,
            ignored: None,
            head: None,
            path: None,
            length: None,
            sha256: None,
            refusal: None,
        }
    }

    /// The answer that refuses.
    pub fn refused(
        order: Option<OrderKind>,
        id: Option<&OrderName>,
        refusal: OrderRefusal,
    ) -> Self {
        Self {
            refusal: Some(refusal),
            ..Self::plain(false, order, id)
        }
    }

    /// The answer that `record` is in `state`.
    pub fn of(order: OrderKind, record: &OrderRecord, state: OrderState) -> Self {
        let stands = matches!(state, OrderState::Made | OrderState::Finished);
        Self {
            state: Some(state),
            commit: Some(record.commit.clone()),
            head: record
                .head
                .clone()
                .filter(|_| matches!(state, OrderState::Finished)),
            path: record.path.clone().filter(|_| stands),
            refusal: record
                .refusal
                .filter(|_| matches!(state, OrderState::Refused)),
            ..Self::plain(true, Some(order), Some(&record.id))
        }
    }

    /// The answer that the `keep` or the `join` of `record` is in `state`. A conflict names no
    /// commit: what holds its marks is no candidate.
    pub fn of_step(order: OrderKind, record: &StepRecord, state: OrderState) -> Self {
        let ended = matches!(
            state,
            OrderState::Kept | OrderState::Joined | OrderState::Conflict
        );
        let result = record.result.as_ref().filter(|_| ended);
        Self {
            state: Some(state),
            tree: Some(record.tree.clone()),
            kept: record.taken.clone(),
            base: Some(record.base.clone()),
            commit: result
                .filter(|result| !result.conflict)
                .map(|result| result.commit.clone()),
            ignored: result.and_then(|result| result.ignored),
            ..Self::plain(true, Some(order), Some(&record.id))
        }
    }

    /// The answer that `shown` holds what the join of `record` changes.
    pub fn of_shown(record: &StepRecord, shown: &ShownFile) -> Self {
        Self {
            state: Some(OrderState::Shown),
            path: Some(shown.path.clone()),
            length: Some(shown.length),
            sha256: Some(shown.sha256.clone()),
            ..Self::of_step(OrderKind::Show, record, OrderState::Joined)
        }
    }

    /// The same with the commit the base branch is at now.
    #[must_use]
    pub fn with_tip(mut self, tip: CommitId) -> Self {
        self.tip = Some(tip);
        self
    }

    /// The state the answer names.
    pub fn state(&self) -> Option<OrderState> {
        self.state
    }

    /// The refusal the answer names.
    pub fn refusal(&self) -> Option<OrderRefusal> {
        self.refusal
    }
}

/// One saved order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderRecord {
    /// The caller's id.
    pub id: OrderName,
    /// The primary checkout the tree belongs to.
    pub repository_root: PathBuf,
    /// What the tree is for.
    pub purpose: OrderName,
    /// The order the tree starts from, when it names one and no commit.
    pub from: Option<OrderName>,
    /// The commit the tree starts at.
    pub commit: CommitId,
    /// The parent of every commit kept from the tree.
    pub parent: CommitId,
    /// When the order was saved; the creation time of its tree's record.
    pub saved_at: i64,
    /// Where the tree stands, once it is made.
    pub path: Option<PathBuf>,
    /// The refusal that ended the `make` for good.
    pub refusal: Option<OrderRefusal>,
    /// When a `finish` that has not been refused was saved.
    pub finish_saved_at: Option<i64>,
    /// The commit the tree was finished at, once it is finished.
    pub head: Option<String>,
}

impl OrderRecord {
    /// The record of `order` before anything was done for it. The tree starts at `commit`, and
    /// what is kept from it gets the parent `parent`.
    pub fn new(
        order: MakeOrder,
        commit: CommitId,
        parent: CommitId,
        repository_root: PathBuf,
        saved_at: i64,
    ) -> Self {
        Self {
            id: order.id,
            repository_root,
            purpose: order.purpose,
            from: match order.start {
                OrderStart::Commit(_) => None,
                OrderStart::From(from) => Some(from),
            },
            commit,
            parent,
            saved_at,
            path: None,
            refusal: None,
            finish_saved_at: None,
            head: None,
        }
    }

    /// Whether the record is of an order with the content of `order`.
    pub fn is_of(&self, order: &MakeOrder) -> bool {
        self.purpose == order.purpose
            && match &order.start {
                OrderStart::Commit(commit) => self.from.is_none() && self.commit == *commit,
                OrderStart::From(from) => self.from.as_ref() == Some(from),
            }
    }

    /// The first answer to the `make`, once it was given.
    pub fn make_answer(&self) -> Option<OrderAnswer> {
        if let Some(refusal) = self.refusal {
            return Some(OrderAnswer::refused(
                Some(OrderKind::Make),
                Some(&self.id),
                refusal,
            ));
        }
        self.path
            .is_some()
            .then(|| OrderAnswer::of(OrderKind::Make, self, OrderState::Made))
    }

    /// The first answer to the `finish`, once the tree was finished.
    pub fn finish_answer(&self) -> Option<OrderAnswer> {
        self.head
            .is_some()
            .then(|| OrderAnswer::of(OrderKind::Finish, self, OrderState::Finished))
    }
}

/// Which order a [`StepRecord`] is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// A `keep`.
    Keep,
    /// A `join`.
    Join,
}

impl StepKind {
    /// The spelling in the durable state.
    pub const fn stored(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Join => "join",
        }
    }

    /// Read [`Self::stored`] back.
    pub fn from_stored(value: &str) -> Option<Self> {
        [Self::Keep, Self::Join]
            .into_iter()
            .find(|kind| kind.stored() == value)
    }
}

/// The commit a `keep` or a `join` made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepResult {
    /// The commit.
    pub commit: CommitId,
    /// Whether it holds the marks of a conflict.
    pub conflict: bool,
    /// The ignored files a `keep` left out.
    pub ignored: Option<u64>,
}

/// A file that holds what a join changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownFile {
    /// Where it stands.
    pub path: PathBuf,
    /// Its length in octets.
    pub length: u64,
    /// Its SHA-256 in lowercase hexadecimal digits.
    pub sha256: String,
}

/// One saved `keep` or `join`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRecord {
    /// The caller's id.
    pub id: OrderName,
    /// The primary checkout the tree belongs to.
    pub repository_root: PathBuf,
    /// Which order it is.
    pub kind: StepKind,
    /// The id of the tree.
    pub tree: OrderName,
    /// What the tree is for.
    pub purpose: OrderName,
    /// When the order was saved; the time of its commit.
    pub saved_at: i64,
    /// The parent of the commit; for a `join` the commit of the base branch it was saved with.
    pub base: CommitId,
    /// The kept commit a `join` takes.
    pub taken: Option<CommitId>,
    /// The commit, once it is made.
    pub result: Option<StepResult>,
    /// Whether the commit is held, and so the order has its answer.
    pub ended: bool,
    /// The file of the first `show` of a `join`.
    pub shown: Option<ShownFile>,
}

impl StepRecord {
    /// The state and the first answer, once the order has ended.
    pub fn answer(&self, order: OrderKind) -> Option<OrderAnswer> {
        let result = self.result.as_ref().filter(|_| self.ended)?;
        let state = match self.kind {
            StepKind::Keep => OrderState::Kept,
            StepKind::Join if result.conflict => OrderState::Conflict,
            StepKind::Join => OrderState::Joined,
        };
        Some(OrderAnswer::of_step(order, self, state))
    }

    /// The order the record is of.
    pub fn order(&self) -> OrderKind {
        match self.kind {
            StepKind::Keep => OrderKind::Keep,
            StepKind::Join => OrderKind::Join,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_answered_as_documented() {
        let commit = |digit: &str| CommitId::new(digit.repeat(40)).unwrap();
        let name = |value: &str| OrderName::new(value).unwrap();
        let mut step = StepRecord {
            id: name("change-17-joined"),
            repository_root: PathBuf::from("/r"),
            kind: StepKind::Join,
            tree: name("change-17"),
            purpose: name("refresh"),
            saved_at: 7,
            base: commit("a"),
            taken: Some(commit("b")),
            result: Some(StepResult {
                commit: commit("c"),
                conflict: false,
                ignored: None,
            }),
            ended: false,
            shown: None,
        };
        assert_eq!(step.answer(OrderKind::Join), None, "no ref holds it yet");
        let text = |answer: &OrderAnswer| serde_json::to_string(answer).unwrap();
        let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let start = r#"{"version":1,"service":"worktree","ok":true"#;
        let of = r#""id":"change-17-joined""#;
        let from = format!(r#""tree":"change-17","kept":"{b}","base":"{a}""#);
        let open = OrderAnswer::of_step(OrderKind::Look, &step, OrderState::Interrupted);
        assert_eq!(
            text(&open),
            format!(r#"{start},"order":"look",{of},"state":"interrupted",{from}}}"#)
        );

        step.ended = true;
        let joined = step.answer(OrderKind::Look).unwrap().with_tip(commit("a"));
        assert_eq!(
            text(&joined),
            format!(
                r#"{start},"order":"look",{of},"state":"joined",{from},"commit":"{c}","tip":"{a}"}}"#
            )
        );
        let shown = ShownFile {
            path: PathBuf::from("/shown"),
            length: 12,
            sha256: "f".into(),
        };
        assert_eq!(
            text(&OrderAnswer::of_shown(&step, &shown)),
            format!(
                r#"{start},"order":"show",{of},"state":"shown",{from},"commit":"{c}","path":"/shown","length":12,"sha256":"f"}}"#
            )
        );

        // A commit with marks is named to nobody.
        step.result.as_mut().unwrap().conflict = true;
        assert_eq!(
            text(&step.answer(OrderKind::Join).unwrap()),
            format!(r#"{start},"order":"join",{of},"state":"conflict",{from}}}"#)
        );
        step.kind = StepKind::Keep;
        step.taken = None;
        step.result = Some(StepResult {
            commit: commit("c"),
            conflict: false,
            ignored: Some(2),
        });
        assert_eq!(
            text(&step.answer(OrderKind::Keep).unwrap()),
            format!(
                r#"{start},"order":"keep",{of},"state":"kept","tree":"change-17","base":"{a}","commit":"{c}","ignored":2}}"#
            )
        );
    }

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn checked(line: &str) -> Result<Order, String> {
        serde_json::from_str::<OrderMessage>(line)
            .map_err(|_| "unreadable".to_owned())?
            .check()
            .map_err(|answer| serde_json::to_string(&answer).unwrap())
    }

    fn make(id: &str, purpose: &str, commit: &str) -> Result<Order, String> {
        checked(&format!(
            r#"{{"version":1,"order":"make","id":"{id}","purpose":"{purpose}","commit":"{commit}"}}"#
        ))
    }

    #[test]
    fn a_name_and_a_commit_are_held_to_their_alphabets_and_lengths() {
        assert!(make("change-17", "refresh", COMMIT).is_ok());
        assert!(make(&"a".repeat(64), "refresh", &"0f".repeat(32)).is_ok());
        for id in [
            "",
            "-a",
            "A",
            "a.b",
            "a/b",
            "..",
            "a b",
            "ä",
            &"a".repeat(65),
        ] {
            let answer = make(id, "refresh", COMMIT).unwrap_err();
            assert_eq!(
                answer,
                r#"{"version":1,"service":"worktree","ok":false,"order":"make","refusal":"id-not-allowed"}"#
            );
        }
        for purpose in ["", "--force", "two words", "a_b"] {
            assert!(
                make("a", purpose, COMMIT)
                    .unwrap_err()
                    .ends_with(r#""id":"a","refusal":"purpose-not-allowed"}"#)
            );
        }
        for commit in ["", "HEAD", "0123456", &COMMIT.to_uppercase(), &COMMIT[1..]] {
            assert!(
                make("a", "b", commit)
                    .unwrap_err()
                    .ends_with(r#""refusal":"commit-not-allowed"}"#)
            );
        }
    }

    #[test]
    fn an_order_holds_exactly_its_fields() {
        for line in [
            r#"{"version":1,"order":"look","id":"a","force":true}"#,
            r#"{"version":1,"order":"look","id":"a","id":"b"}"#,
            r#"{"version":1,"order":"look","id":"a","purpose":null}"#,
            r#"{"version":1,"order":"finish","id":"a","commit":null}"#,
            r#"{"version":1,"order":"make","id":"a","purpose":"b","commit":null}"#,
            r#"{"version":1,"order":"look"}"#,
            r#"{"version":"1","order":"look","id":"a"}"#,
            r#"{"version":1.0,"order":"look","id":"a"}"#,
            r#"{"version":1,"service":"worktree","order":"look","id":"a"}"#,
        ] {
            assert_eq!(checked(line), Err("unreadable".into()), "{line}");
        }
        for (line, refusal) in [
            (
                r#"{"version":1,"order":"finish","id":"a","purpose":"b"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":1,"order":"make","id":"a","purpose":"b"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":1,"order":"make","id":"a","purpose":"b","from":"c","commit":"0123456789abcdef0123456789abcdef01234567"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":1,"order":"make","id":"a","purpose":"b","from":"refs/heads/main"}"#,
                "id-not-allowed",
            ),
            (
                r#"{"version":1,"order":"keep","id":"a"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":1,"order":"keep","id":"a","tree":"b","purpose":"c"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":1,"order":"join","id":"a","tree":"../b"}"#,
                "id-not-allowed",
            ),
            (
                r#"{"version":1,"order":"show","id":"a","tree":"b"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":1,"order":"remove","id":"a"}"#,
                "order-unknown",
            ),
            (
                r#"{"version":2,"order":"look","id":"a"}"#,
                "version-not-supported",
            ),
        ] {
            let answer = checked(line).unwrap_err();
            assert!(
                answer.contains(&format!(r#""refusal":"{refusal}""#)),
                "{answer}"
            );
        }
    }

    #[test]
    fn a_lasting_refusal_is_stored_under_the_name_it_is_answered_with() {
        for refusal in [
            OrderRefusal::IdTaken,
            OrderRefusal::CommitUnknown,
            OrderRefusal::CommitNotOnBase,
        ] {
            assert!(refusal.ends_a_make());
            let stored = refusal.stored().unwrap();
            assert_eq!(serde_json::to_value(refusal).unwrap(), stored);
            assert_eq!(OrderRefusal::from_stored(stored), Some(refusal));
        }
        for refusal in [
            OrderRefusal::TreeNotMade,
            OrderRefusal::TooManyTrees,
            OrderRefusal::FilterInTree,
            OrderRefusal::FilterNotAllowed,
        ] {
            assert!(!refusal.ends_a_make());
            assert_eq!(refusal.stored(), None);
        }
        assert_eq!(OrderRefusal::from_stored("tree-not-made"), None);
    }

    #[test]
    fn the_answers_are_the_documented_lines() {
        let Ok(Order::Make(order)) = make("change-17", "refresh", COMMIT) else {
            panic!("the order is of its form");
        };
        let commit = CommitId::new(COMMIT).unwrap();
        let mut record = OrderRecord::new(order, commit.clone(), commit, PathBuf::from("/r"), 7);
        assert_eq!(record.make_answer(), None);
        record.path = Some(PathBuf::from("/t/change-17"));
        assert_eq!(
            serde_json::to_string(&record.make_answer().unwrap()).unwrap(),
            format!(
                r#"{{"version":1,"service":"worktree","ok":true,"order":"make","id":"change-17","state":"made","commit":"{COMMIT}","path":"/t/change-17"}}"#
            )
        );
        let made = record.make_answer();
        record.head = Some("f".repeat(40));
        assert_eq!(record.make_answer(), made, "the first answer stays");
        assert_eq!(
            serde_json::to_string(&record.finish_answer().unwrap()).unwrap(),
            format!(
                r#"{{"version":1,"service":"worktree","ok":true,"order":"finish","id":"change-17","state":"finished","commit":"{COMMIT}","head":"{}","path":"/t/change-17"}}"#,
                "f".repeat(40)
            )
        );
        record.refusal = Some(OrderRefusal::CommitUnknown);
        assert_eq!(
            serde_json::to_string(&OrderAnswer::of(
                OrderKind::Look,
                &record,
                OrderState::Refused
            ))
            .unwrap(),
            format!(
                r#"{{"version":1,"service":"worktree","ok":true,"order":"look","id":"change-17","state":"refused","commit":"{COMMIT}","refusal":"commit-unknown"}}"#
            )
        );
    }
}
