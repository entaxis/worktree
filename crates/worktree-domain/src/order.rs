//! Typed orders of a program: the values `worktree serve` reads, keeps and answers.
//!
//! `docs/orders.md` is the protocol. An order names things only through [`OrderName`] and
//! [`CommitId`], so nothing a caller wrote reaches a path or an argument of Git outside their
//! alphabets. The title and the body of a `land` are text and no name: Git gets them as a message on
//! its standard input. A [`FilePath`] is compared with the names a commit holds, and is no path and
//! no argument either.

use crate::WorktreeId;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::fmt::{Display, Formatter};
use std::path::PathBuf;

/// The versions of the order protocol, `orders/1` and `orders/2`. Both are served: the second has
/// one order more and says more in a `look`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderVersion {
    /// The first one.
    One,
    /// The one with `land`.
    Two,
}

impl OrderVersion {
    /// How a line of the second version starts that may be longer than one of the first.
    const START_OF_TWO: &[u8] = br#"{"version":2,"#;

    /// The version a line names as `number`.
    pub const fn of(number: u64) -> Option<Self> {
        match number {
            1 => Some(Self::One),
            2 => Some(Self::Two),
            _ => None,
        }
    }

    /// The number a line and an answer name it by.
    pub const fn number(self) -> u64 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }

    /// The version of a line that starts with `octets`, as far as its length goes: the first one
    /// unless they say in their one shortest form that it is the second.
    pub fn of_line(octets: &[u8]) -> Self {
        if octets.starts_with(Self::START_OF_TWO) {
            Self::Two
        } else {
            Self::One
        }
    }

    /// The most octets one line of it holds, its line feed included.
    pub const fn line_limit(self) -> usize {
        match self {
            Self::One => 4096,
            Self::Two => 65_536,
        }
    }
}

/// The service an answer names: other services speak the same protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum OrderService {
    Worktree,
}

/// The owner class of a tree made on an order.
pub const ORDER_OWNER: &str = "typed-order";

/// The longest id or purpose of an order.
const ORDER_NAME_LIMIT: usize = 64;

/// The most octets the title of a `land` has.
const TITLE_LIMIT: usize = 200;

/// The most octets the body of a `land` has.
const BODY_LIMIT: usize = 8192;

/// The most files one `show` names.
const FILES_LIMIT: usize = 32;

/// The longest path of one, in octets.
const FILE_PATH_LIMIT: usize = 1024;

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

/// The path of a file in a commit, from the root and letter by letter. It is no pattern.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FilePath(String);

impl FilePath {
    /// Accept `value` when it is of the form: 1 to 1024 octets without a control character, in parts
    /// that are neither empty nor `.`, `..` or `.git`.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        let allowed = value.len() <= FILE_PATH_LIMIT
            && !value.contains(char::is_control)
            && !value
                .split('/')
                .any(|part| matches!(part, "" | "." | ".." | ".git"));
        allowed.then_some(Self(value))
    }

    /// Borrow the validated text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The names of the directories the file is in, and its own.
    pub fn parts(&self) -> std::str::Split<'_, char> {
        self.0.split('/')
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
    /// Move the base branch to the change of a join.
    Land,
}

impl OrderKind {
    /// The order `value` names in `version`.
    fn parse(value: &str, version: Option<OrderVersion>) -> Option<Self> {
        match value {
            "land" if version == Some(OrderVersion::Two) => Some(Self::Land),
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
    #[serde(default, deserialize_with = "written")]
    join: Option<String>,
    #[serde(default, deserialize_with = "written")]
    title: Option<String>,
    #[serde(default, deserialize_with = "written")]
    body: Option<String>,
    #[serde(default, deserialize_with = "written")]
    files: Option<Vec<String>>,
}

/// A field that a line may leave out and that is of its kind where it stands, never `null`.
fn written<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    field: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(field).map(Some)
}

/// The version alone, read from a line that is no order of a served version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct OrderMessageVersion {
    version: u64,
}

/// One checked order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Make a tree.
    Make(MakeOrder),
    /// Say what became of an id.
    Look {
        /// The id.
        id: OrderName,
        /// Whether the answer says what has landed. The first version has no word for it, so Git is
        /// not asked then.
        landed: bool,
    },
    /// Finish the tree of the id.
    Finish(OrderName),
    /// Make a commit of what changed in a tree.
    Keep(StepOrder),
    /// Join the last kept commit of a tree with the base branch.
    Join(StepOrder),
    /// Write what the join of the id changes into a file.
    Show(OrderName),
    /// Write files as they are in a commit into one file.
    Files(FilesOrder),
    /// Move the base branch to the change of a join.
    Land(LandOrder),
}

/// Where a tree is to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderStart {
    /// At a commit of the base branch.
    Commit(CommitId),
    /// At what an order left.
    From {
        /// The id of the `keep` or of the `join`.
        id: OrderName,
        /// Whether a `join` that made the one commit is a start too, and not only one in conflict.
        /// The first version has no such start.
        joined: bool,
    },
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

/// A `show` of files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesOrder {
    /// The caller's id, which names the file that is written. The order is not saved.
    pub id: OrderName,
    /// The id of the `make`, the `keep` or the `join` at whose commit the files are read.
    pub from: OrderName,
    /// The files, 1 to 32 and none twice.
    pub files: Vec<FilePath>,
}

/// The paths of `values`, when each is of its form and their number is allowed.
fn file_paths(values: Vec<String>) -> Option<Vec<FilePath>> {
    if !(1..=FILES_LIMIT).contains(&values.len()) {
        return None;
    }
    let paths: Vec<FilePath> = values
        .into_iter()
        .map(FilePath::new)
        .collect::<Option<_>>()?;
    let once: BTreeSet<&FilePath> = paths.iter().collect();
    (once.len() == paths.len()).then_some(paths)
}

/// A `land`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandOrder {
    /// The caller's id, which is the key of the order.
    pub id: OrderName,
    /// The id of the `join`.
    pub join: OrderName,
    /// The first line of the commit's message: one line of 1 to 200 octets.
    pub title: String,
    /// What the message says below it: 1 to 8192 octets in lines.
    pub body: Option<String>,
}

/// Whether `value` is one line with something on it.
fn is_title(value: &str) -> bool {
    let ends_a_line =
        |letter: char| letter.is_control() || matches!(letter, '\u{2028}' | '\u{2029}');
    (1..=TITLE_LIMIT).contains(&value.len())
        && !value.trim().is_empty()
        && !value.contains(ends_a_line)
}

/// Whether `value` is made of lines that hold no control character.
fn is_body(value: &str) -> bool {
    (1..=BODY_LIMIT).contains(&value.len())
        && !value.contains(|letter: char| letter.is_control() && letter != '\n')
}

impl OrderMessage {
    /// Check every value, or give the refusal's answer. With it comes the version the answer is of.
    pub fn check(self) -> (OrderVersion, Result<Order, Box<OrderAnswer>>) {
        let version = OrderVersion::of(self.version);
        let newer = self.join.is_some()
            || self.title.is_some()
            || self.body.is_some()
            || self.files.is_some();
        if newer && version != Some(OrderVersion::Two) {
            return Self::unreadable(Some(OrderMessageVersion {
                version: self.version,
            }));
        }
        let checked = self.check_as(version);
        (version.unwrap_or(OrderVersion::One), checked)
    }

    /// The answer to a line that is no message of this form, and what it says of its version.
    pub fn unreadable(
        named: Option<OrderMessageVersion>,
    ) -> (OrderVersion, Result<Order, Box<OrderAnswer>>) {
        let version = named.map_or(Some(OrderVersion::One), |named| {
            OrderVersion::of(named.version)
        });
        let refusal = match version {
            Some(_) => OrderRefusal::OrderNotReadable,
            // It may hold fields this one does not know.
            None => OrderRefusal::VersionNotSupported,
        };
        let answer = Box::new(OrderAnswer::refused(None, None, refusal));
        (version.unwrap_or(OrderVersion::One), Err(answer))
    }

    fn check_as(self, version: Option<OrderVersion>) -> Result<Order, Box<OrderAnswer>> {
        let kind = OrderKind::parse(&self.order, version);
        let id = OrderName::new(self.id);
        let refuse = |refusal| Err(Box::new(OrderAnswer::refused(kind, id.as_ref(), refusal)));
        if version.is_none() {
            return refuse(OrderRefusal::VersionNotSupported);
        }
        let Some(kind) = kind else {
            return refuse(OrderRefusal::OrderUnknown);
        };
        let Some(id) = id.clone() else {
            return refuse(OrderRefusal::IdNotAllowed);
        };
        let land = (self.join, self.title, self.body);
        if kind == OrderKind::Land {
            let other = (self.purpose, self.commit, self.from, self.tree);
            return match (land, other, self.files) {
                ((Some(join), Some(title), body), (None, None, None, None), None) => {
                    let Some(join) = OrderName::new(join) else {
                        return refuse(OrderRefusal::IdNotAllowed);
                    };
                    if !is_title(&title) {
                        return refuse(OrderRefusal::TitleNotAllowed);
                    }
                    if !body.as_deref().is_none_or(is_body) {
                        return refuse(OrderRefusal::BodyNotAllowed);
                    }
                    Ok(Order::Land(LandOrder {
                        id,
                        join,
                        title,
                        body,
                    }))
                }
                _ => refuse(OrderRefusal::OrderNotReadable),
            };
        }
        if land != (None, None, None) {
            return refuse(OrderRefusal::OrderNotReadable);
        }
        if let Some(files) = self.files {
            return match (kind, self.from, self.purpose, self.commit, self.tree) {
                (OrderKind::Show, Some(from), None, None, None) => {
                    let Some(from) = OrderName::new(from) else {
                        return refuse(OrderRefusal::IdNotAllowed);
                    };
                    file_paths(files).map_or_else(
                        || refuse(OrderRefusal::FilesNotAllowed),
                        |files| Ok(Order::Files(FilesOrder { id, from, files })),
                    )
                }
                _ => refuse(OrderRefusal::OrderNotReadable),
            };
        }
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
                        .map(|id| OrderStart::From {
                            id,
                            joined: version == Some(OrderVersion::Two),
                        })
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
            (OrderKind::Look, None, None, None, None) => Ok(Order::Look {
                id,
                landed: version == Some(OrderVersion::Two),
            }),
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
    /// The change of the tree is a commit.
    Kept,
    /// The kept commit and the base are one commit.
    Joined,
    /// The kept commit and the base change the same place.
    Conflict,
    /// The file stands.
    Shown,
    /// The base branch holds the change.
    Landed,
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
    /// As many trees are not finished as the settings allow.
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
    /// The keep files of the tree hold more together than the service reads.
    WorktreekeepTooLarge,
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
    /// The settings do not allow a `land`.
    LandNotAllowed,
    /// The title is not of its form.
    TitleNotAllowed,
    /// The body is not of its form.
    BodyNotAllowed,
    /// The list of files or a path in it is not of its form.
    FilesNotAllowed,
    /// No `join` of the id in `join` was saved.
    JoinUnknown,
    /// The base branch is not at the commit the `join` was built on.
    BaseMoved,
    /// A linked tree has the base branch checked out.
    BaseInOtherTree,
    /// Git holds a lock in the primary checkout, or an operation is in progress there.
    CheckoutLocked,
    /// The settings of the repository lead the files of its primary checkout to another place.
    CheckoutElsewhere,
    /// A change or a file of somebody stands where the change is to be written.
    FileInTheWay,
    /// Git did not write the files or did not move the branch.
    BaseNotMoved,
    /// A Git call took longer than the settings allow.
    TimeLimit,
    /// The service could not read or write its state.
    ServiceFailed,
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
    decided: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    join: Option<OrderName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tree: Option<OrderName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kept: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tip: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    landed: Option<CommitId>,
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
            version: OrderVersion::One.number(),
            service: OrderService::Worktree,
            ok,
            order,
            id: id.cloned(),
            state: None,
            decided: None,
            join: None,
            tree: None,
            kept: None,
            base: None,
            commit: None,
            branch: None,
            tip: None,
            landed: None,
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
            decided: (state == OrderState::Interrupted).then_some(record.result.is_some()),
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

    /// The answer that `shown` holds files of `commit`, for the order `id`.
    pub fn of_files(id: &OrderName, commit: &CommitId, shown: &ShownFile) -> Self {
        Self {
            state: Some(OrderState::Shown),
            commit: Some(commit.clone()),
            path: Some(shown.path.clone()),
            length: Some(shown.length),
            sha256: Some(shown.sha256.clone()),
            ..Self::plain(true, Some(OrderKind::Show), Some(id))
        }
    }

    /// The answer that the `land` of `record` is in `state`.
    pub fn of_landing(order: OrderKind, record: &LandRecord, state: OrderState) -> Self {
        let landed = state == OrderState::Landed;
        Self {
            state: Some(state),
            decided: (state == OrderState::Interrupted).then_some(record.commit.is_some()),
            join: Some(record.join.clone()),
            tree: Some(record.tree.clone()),
            base: Some(record.base.clone()),
            commit: record.commit.clone().filter(|_| landed),
            branch: landed.then(|| record.branch.clone()),
            ..Self::plain(true, Some(order), Some(&record.id))
        }
    }

    /// The same with the commit the base branch is at now.
    #[must_use]
    pub fn with_tip(mut self, tip: CommitId) -> Self {
        self.tip = Some(tip);
        self
    }

    /// The same with the commit the change came to the base branch with, if it did.
    #[must_use]
    pub fn with_landed(mut self, landed: Option<CommitId>) -> Self {
        self.landed = landed;
        self
    }

    /// The same as an answer of `version`. The first version has no `land`, so it says nothing of
    /// one and knows no id of one.
    #[must_use]
    pub fn in_version(mut self, version: OrderVersion) -> Self {
        if version == OrderVersion::One {
            if self.join.is_some() {
                return Self::refused(self.order, self.id.as_ref(), OrderRefusal::IdUnknown);
            }
            self.landed = None;
        }
        self.version = version.number();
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
                OrderStart::From { id, .. } => Some(id),
            },
            commit,
            parent,
            saved_at,
            path: None,
            finish_saved_at: None,
            head: None,
        }
    }

    /// Whether the record is of an order with the content of `order`.
    pub fn is_of(&self, order: &MakeOrder) -> bool {
        self.purpose == order.purpose
            && match &order.start {
                OrderStart::Commit(commit) => self.from.is_none() && self.commit == *commit,
                OrderStart::From { id, .. } => self.from.as_ref() == Some(id),
            }
    }

    /// The first answer to the `make`, once it was given.
    pub fn make_answer(&self) -> Option<OrderAnswer> {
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

/// A file that holds what a join changes, or files of a commit.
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

/// One saved `land`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandRecord {
    /// The caller's id.
    pub id: OrderName,
    /// The primary checkout of the repository.
    pub repository_root: PathBuf,
    /// The id of the `join`.
    pub join: OrderName,
    /// The id of the tree the join is of.
    pub tree: OrderName,
    /// The first line of the commit's message.
    pub title: String,
    /// What the message says below it.
    pub body: Option<String>,
    /// The full name of the base branch when the order was saved.
    pub branch: String,
    /// When the order was saved; the time of its commit.
    pub saved_at: i64,
    /// The commit the join was built on, which the branch moves from.
    pub base: CommitId,
    /// The commit of the join, whose files the commit has.
    pub taken: CommitId,
    /// The commit, once it is made.
    pub commit: Option<CommitId>,
    /// Whether the branch holds it, and so the order has its answer.
    pub ended: bool,
}

impl LandRecord {
    /// Whether the record is of an order with the content of `order`.
    pub fn is_of(&self, order: &LandOrder) -> bool {
        (&self.join, &self.title, &self.body) == (&order.join, &order.title, &order.body)
    }

    /// The message of its commit: the title, an empty line and the body, with a line feed at the
    /// end.
    pub fn message(&self) -> String {
        let mut message = match &self.body {
            Some(body) => format!("{}\n\n{body}", self.title),
            None => self.title.clone(),
        };
        if !message.ends_with('\n') {
            message.push('\n');
        }
        message
    }

    /// The first answer, once the order has ended.
    pub fn answer(&self, order: OrderKind) -> Option<OrderAnswer> {
        (self.ended && self.commit.is_some())
            .then(|| OrderAnswer::of_landing(order, self, OrderState::Landed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_landing_is_answered_as_documented() {
        let commit = |digit: &str| CommitId::new(digit.repeat(40)).unwrap();
        let name = |value: &str| OrderName::new(value).unwrap();
        let line = r#"{"version":2,"order":"land","id":"change-17-landed","join":"change-17-joined","title":"feat: one","body":"Read by two.\n"}"#;
        let (version, order) = read(line);
        let Ok(Order::Land(order)) = order else {
            panic!("the order is of its form");
        };
        assert_eq!(version, OrderVersion::Two);
        let mut landing = LandRecord {
            id: order.id.clone(),
            repository_root: PathBuf::from("/r"),
            join: order.join.clone(),
            tree: name("change-17"),
            title: order.title.clone(),
            body: order.body.clone(),
            branch: "refs/heads/main".into(),
            saved_at: 7,
            base: commit("a"),
            taken: commit("b"),
            commit: None,
            ended: false,
        };
        assert!(landing.is_of(&order));
        assert_eq!(landing.message(), "feat: one\n\nRead by two.\n");
        let text = |answer: OrderAnswer| {
            serde_json::to_string(&answer.in_version(OrderVersion::Two)).unwrap()
        };
        let start = r#"{"version":2,"service":"worktree","ok":true"#;
        let of = format!(
            r#""join":"change-17-joined","tree":"change-17","base":"{}""#,
            "a".repeat(40)
        );
        let open = |landing: &LandRecord| {
            text(OrderAnswer::of_landing(
                OrderKind::Look,
                landing,
                OrderState::Interrupted,
            ))
        };
        let decided = |word: &str| {
            format!(
                r#"{start},"order":"look","id":"change-17-landed","state":"interrupted","decided":{word},{of}}}"#
            )
        };
        assert_eq!(open(&landing), decided("false"));
        landing.commit = Some(commit("c"));
        assert_eq!(open(&landing), decided("true"));
        assert_eq!(landing.answer(OrderKind::Land), None, "no branch holds it");
        landing.ended = true;
        let landed = landing.answer(OrderKind::Land).unwrap();
        assert_eq!(
            text(landed.clone()),
            format!(
                r#"{start},"order":"land","id":"change-17-landed","state":"landed",{of},"commit":"{}","branch":"refs/heads/main"}}"#,
                "c".repeat(40)
            )
        );
        // The first version knows nothing of it.
        assert_eq!(
            serde_json::to_string(&landed.in_version(OrderVersion::One)).unwrap(),
            r#"{"version":1,"service":"worktree","ok":false,"order":"land","id":"change-17-landed","refusal":"id-unknown"}"#
        );
        for (title, body, message) in [
            ("a", None, "a\n"),
            ("a", Some("b"), "a\n\nb\n"),
            ("# a", Some("\n# b\n\n"), "# a\n\n\n# b\n\n"),
        ] {
            landing.title = title.into();
            landing.body = body.map(str::to_owned);
            assert_eq!(landing.message(), message);
            assert!(!landing.is_of(&order));
        }
    }

    #[test]
    fn a_line_may_be_longer_where_it_says_so_first() {
        for (start, version) in [
            (r#"{"version":2,"order":"land""#, OrderVersion::Two),
            (r#"{"version":1,"order":"land""#, OrderVersion::One),
            (r#"{ "version":2,"order":"land""#, OrderVersion::One),
            (r#"{"version":20,"order":"land""#, OrderVersion::One),
            (r#"{"version":2"#, OrderVersion::One),
            ("", OrderVersion::One),
        ] {
            assert_eq!(OrderVersion::of_line(start.as_bytes()), version, "{start}");
        }
        assert_eq!(OrderVersion::One.line_limit(), 4096);
        // Six octets for each one of the longest title and body, and the rest of the line.
        assert!(OrderVersion::Two.line_limit() > 6 * (TITLE_LIMIT + BODY_LIMIT) + 4096);
    }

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
        let decided = |word: &str| {
            format!(
                r#"{start},"order":"look",{of},"state":"interrupted","decided":{word},{from}}}"#
            )
        };
        assert_eq!(text(&open), decided("true"));
        let result = step.result.take();
        let open = OrderAnswer::of_step(OrderKind::Look, &step, OrderState::Interrupted);
        assert_eq!(text(&open), decided("false"));
        let runs = OrderAnswer::of_step(OrderKind::Look, &step, OrderState::Running);
        assert_eq!(
            text(&runs),
            format!(r#"{start},"order":"look",{of},"state":"running",{from}}}"#)
        );
        step.result = result;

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

    fn read(line: &str) -> (OrderVersion, Result<Order, Box<OrderAnswer>>) {
        match serde_json::from_str::<OrderMessage>(line) {
            Ok(message) => message.check(),
            Err(_) => OrderMessage::unreadable(serde_json::from_str(line).ok()),
        }
    }

    fn checked(line: &str) -> Result<Order, String> {
        let (version, order) = read(line);
        order.map_err(|answer| serde_json::to_string(&answer.in_version(version)).unwrap())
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
            let answer =
                r#"{"version":1,"service":"worktree","ok":false,"refusal":"order-not-readable"}"#;
            assert_eq!(checked(line), Err(answer.into()), "{line}");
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
                r#"{"version":3,"order":"look","id":"a"}"#,
                "version-not-supported",
            ),
            (r#"{"version":1,"order":"land","id":"a"}"#, "order-unknown"),
            (
                r#"{"version":2,"order":"land","id":"a","join":"b"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":2,"order":"land","id":"a","join":"../b","title":"c"}"#,
                "id-not-allowed",
            ),
            (
                r#"{"version":2,"order":"land","id":"a","join":"b","title":"c\nd"}"#,
                "title-not-allowed",
            ),
            (
                r#"{"version":2,"order":"land","id":"a","join":"b","title":"c","body":"d\te"}"#,
                "body-not-allowed",
            ),
            (
                r#"{"version":2,"order":"look","id":"a","title":"b"}"#,
                "order-not-readable",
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
    fn a_path_names_a_file_below_the_root() {
        for allowed in [
            "a",
            ".gitignore",
            "a/..b/.git~",
            "-",
            "a b/*?[",
            "ü",
            &"a".repeat(1024),
        ] {
            assert!(FilePath::new(allowed).is_some(), "{allowed}");
        }
        for refused in [
            "",
            "/",
            "/a",
            "a/",
            "a//b",
            ".",
            "a/.",
            "..",
            "../a",
            "a/../b",
            ".git",
            "a/.git/b",
            "a\nb",
            "\0",
            "\u{7f}",
            "\u{9b}",
            &"a".repeat(1025),
        ] {
            assert_eq!(FilePath::new(refused), None, "{refused:?}");
        }
        let line = r#"{"version":2,"order":"show","id":"a","from":"b","files":["c/d","e"]}"#;
        let path = |value: &str| FilePath::new(value).unwrap();
        let message: OrderMessage = serde_json::from_str(line).unwrap();
        let expected = Order::Files(FilesOrder {
            id: OrderName::new("a").unwrap(),
            from: OrderName::new("b").unwrap(),
            files: vec![path("c/d"), path("e")],
        });
        assert_eq!(message.check(), (OrderVersion::Two, Ok(expected)));
        assert!(path("c/d").parts().eq(["c", "d"]));
        for (line, refusal) in [
            (
                r#"{"version":2,"order":"show","id":"a","from":"b"}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":2,"order":"show","id":"a","files":["b"]}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":2,"order":"land","id":"a","join":"b","title":"c","files":["d"]}"#,
                "order-not-readable",
            ),
            (
                r#"{"version":2,"order":"show","id":"a","from":"B","files":["c"]}"#,
                "id-not-allowed",
            ),
            (
                r#"{"version":2,"order":"show","id":"a","from":"b","files":["c","c"]}"#,
                "files-not-allowed",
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
        assert_eq!(
            serde_json::to_string(&OrderAnswer::of(
                OrderKind::Look,
                &record,
                OrderState::Interrupted
            ))
            .unwrap(),
            format!(
                r#"{{"version":1,"service":"worktree","ok":true,"order":"look","id":"change-17","state":"interrupted","commit":"{COMMIT}"}}"#
            )
        );
    }
}
