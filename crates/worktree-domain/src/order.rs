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

/// The three orders of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrderKind {
    /// Make a tree.
    Make,
    /// Say what became of an id.
    Look,
    /// Finish the tree of an id.
    Finish,
}

impl OrderKind {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "make" => Some(Self::Make),
            "look" => Some(Self::Look),
            "finish" => Some(Self::Finish),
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
}

/// What a tree is to be made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakeOrder {
    /// The caller's id, which is the key of the order and the id of the tree.
    pub id: OrderName,
    /// What the tree is for.
    pub purpose: OrderName,
    /// The commit the tree starts at.
    pub commit: CommitId,
}

impl OrderMessage {
    /// Check every value, or give the refusal's answer.
    pub fn check(self) -> Result<Order, OrderAnswer> {
        let kind = OrderKind::parse(&self.order);
        let id = OrderName::new(self.id);
        let refuse = |refusal| Err(OrderAnswer::refused(kind, id.as_ref(), refusal));
        if self.version != ORDER_PROTOCOL_VERSION {
            return refuse(OrderRefusal::VersionNotSupported);
        }
        let Some(kind) = kind else {
            return refuse(OrderRefusal::OrderUnknown);
        };
        let Some(id) = id.clone() else {
            return refuse(OrderRefusal::IdNotAllowed);
        };
        match (kind, self.purpose, self.commit) {
            (OrderKind::Make, Some(purpose), Some(commit)) => {
                let Some(purpose) = OrderName::new(purpose) else {
                    return refuse(OrderRefusal::PurposeNotAllowed);
                };
                let Some(commit) = CommitId::new(commit) else {
                    return refuse(OrderRefusal::CommitNotAllowed);
                };
                Ok(Order::Make(MakeOrder {
                    id,
                    purpose,
                    commit,
                }))
            }
            (OrderKind::Look, None, None) => Ok(Order::Look(id)),
            (OrderKind::Finish, None, None) => Ok(Order::Finish(id)),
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
}

/// Every refusal of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrderRefusal {
    /// The line is not an order.
    OrderNotReadable,
    /// The version is another one.
    VersionNotSupported,
    /// The order is none of the three.
    OrderUnknown,
    /// The id is not of its form.
    IdNotAllowed,
    /// The purpose is not of its form.
    PurposeNotAllowed,
    /// The commit is not a full commit id.
    CommitNotAllowed,
    /// The id was used for another purpose or commit.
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
    /// The directories of the tree go deeper than Git looks.
    TreeTooDeep,
    /// A file of the tree that Git reads is a link, a pipe or anything else but a file.
    FileNotRegular,
    /// The tree was retired without an order.
    TreeGone,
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
    commit: Option<CommitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<OrderRefusal>,
}

impl OrderAnswer {
    /// The answer that refuses.
    pub fn refused(
        order: Option<OrderKind>,
        id: Option<&OrderName>,
        refusal: OrderRefusal,
    ) -> Self {
        Self {
            version: ORDER_PROTOCOL_VERSION,
            service: OrderService::Worktree,
            ok: false,
            order,
            id: id.cloned(),
            state: None,
            commit: None,
            head: None,
            path: None,
            refusal: Some(refusal),
        }
    }

    /// The answer that `record` is in `state`.
    pub fn of(order: OrderKind, record: &OrderRecord, state: OrderState) -> Self {
        let stands = matches!(state, OrderState::Made | OrderState::Finished);
        Self {
            version: ORDER_PROTOCOL_VERSION,
            service: OrderService::Worktree,
            ok: true,
            order: Some(order),
            id: Some(record.id.clone()),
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
        }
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
    /// The commit the tree starts at.
    pub commit: CommitId,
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
    /// The record of `order` before anything was done for it.
    pub fn new(order: MakeOrder, repository_root: PathBuf, saved_at: i64) -> Self {
        Self {
            id: order.id,
            repository_root,
            purpose: order.purpose,
            commit: order.commit,
            saved_at,
            path: None,
            refusal: None,
            finish_saved_at: None,
            head: None,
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut record = OrderRecord::new(order, PathBuf::from("/r"), 7);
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
