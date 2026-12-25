//! The orders of `worktree serve` as a table of the registry.

use crate::{SqliteRegistry, changed, database_error, path_text};
use b10x_worktree::OrderPort;
use b10x_worktree_domain::{
    CommitId, LandRecord, OrderName, OrderRecord, Refusal, ShownFile, StepKind, StepRecord,
    StepResult,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

const COLUMNS: &str =
    "id,repository_root,purpose,commit_id,saved_at,path,finish_saved_at,head,from_id,parent_id";
const STEP_COLUMNS: &str = "id,repository_root,kind,tree,purpose,saved_at,base_id,taken_id,\
                            commit_id,conflict,ignored,ended,shown_path,shown_length,shown_sha256";
const LANDING_COLUMNS: &str =
    "id,repository_root,join_id,tree,title,body,branch,saved_at,base_id,taken_id,commit_id,ended";

impl SqliteRegistry {
    /// Make the tables of the orders where they are missing. Only the service calls this, so a
    /// registry no service used stays as it is.
    pub fn prepare_orders(&self) -> Result<(), Refusal> {
        self.connection()?
            .execute_batch(
                "PRAGMA synchronous=FULL;
                 CREATE TABLE IF NOT EXISTS typed_orders_1 (
                   id TEXT PRIMARY KEY,
                   repository_root TEXT NOT NULL,
                   purpose TEXT NOT NULL,
                   commit_id TEXT NOT NULL,
                   saved_at INTEGER NOT NULL,
                   path TEXT,
                   finish_saved_at INTEGER,
                   head TEXT,
                   from_id TEXT,
                   parent_id TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS typed_steps_1 (
                   id TEXT PRIMARY KEY,
                   repository_root TEXT NOT NULL,
                   kind TEXT NOT NULL,
                   tree TEXT NOT NULL,
                   purpose TEXT NOT NULL,
                   saved_at INTEGER NOT NULL,
                   base_id TEXT NOT NULL,
                   taken_id TEXT,
                   commit_id TEXT,
                   conflict INTEGER,
                   ignored INTEGER,
                   ended INTEGER,
                   shown_path TEXT,
                   shown_length INTEGER,
                   shown_sha256 TEXT
                 );
                 CREATE TABLE IF NOT EXISTS typed_landings_1 (
                   id TEXT PRIMARY KEY,
                   repository_root TEXT NOT NULL,
                   join_id TEXT NOT NULL,
                   tree TEXT NOT NULL,
                   title TEXT NOT NULL,
                   body TEXT,
                   branch TEXT NOT NULL,
                   saved_at INTEGER NOT NULL,
                   base_id TEXT NOT NULL,
                   taken_id TEXT NOT NULL,
                   commit_id TEXT,
                   ended INTEGER
                 );",
            )
            .map_err(database_error)
    }
}

impl OrderPort for SqliteRegistry {
    fn save_order(&self, order: &OrderRecord) -> Result<Option<OrderRecord>, Refusal> {
        let connection = self.connection()?;
        connection
            .execute(
                "INSERT INTO typed_orders_1
                   (id,repository_root,purpose,commit_id,saved_at,from_id,parent_id)
                 SELECT ?1,?2,?3,?4,?5,?6,?7
                 WHERE NOT EXISTS (SELECT 1 FROM typed_steps_1 WHERE id=?1)
                   AND NOT EXISTS (SELECT 1 FROM typed_landings_1 WHERE id=?1)
                 ON CONFLICT(id) DO NOTHING",
                params![
                    order.id.as_str(),
                    path_text(&order.repository_root)?,
                    order.purpose.as_str(),
                    order.commit.as_str(),
                    order.saved_at,
                    order.from.as_ref().map(OrderName::as_str),
                    order.parent.as_str(),
                ],
            )
            .map_err(database_error)?;
        find(&connection, &order.id)
    }

    fn find_order(&self, id: &OrderName) -> Result<Option<OrderRecord>, Refusal> {
        find(&*self.connection()?, id)
    }

    fn record_made(&self, id: &OrderName, path: &Path) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_orders_1 SET path=?2 WHERE id=?1 AND path IS NULL",
                params![id.as_str(), path_text(path)?],
            ),
            "record-made",
        )
    }

    fn save_finish(&self, id: &OrderName, now: Option<i64>) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_orders_1 SET finish_saved_at=?2
                 WHERE id=?1 AND path IS NOT NULL AND head IS NULL",
                params![id.as_str(), now],
            ),
            "save-finish",
        )
    }

    fn record_finished(&self, id: &OrderName, head: &str) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_orders_1 SET head=?2
                 WHERE id=?1 AND path IS NOT NULL AND head IS NULL",
                params![id.as_str(), head],
            ),
            "record-finished",
        )
    }

    fn save_step(&self, step: &StepRecord) -> Result<Option<StepRecord>, Refusal> {
        let connection = self.connection()?;
        connection
            .execute(
                "INSERT INTO typed_steps_1
                   (id,repository_root,kind,tree,purpose,saved_at,base_id,taken_id)
                 SELECT ?1,?2,?3,?4,?5,?6,?7,?8
                 WHERE NOT EXISTS (SELECT 1 FROM typed_orders_1 WHERE id=?1)
                   AND NOT EXISTS (SELECT 1 FROM typed_landings_1 WHERE id=?1)
                 ON CONFLICT(id) DO NOTHING",
                params![
                    step.id.as_str(),
                    path_text(&step.repository_root)?,
                    step.kind.stored(),
                    step.tree.as_str(),
                    step.purpose.as_str(),
                    step.saved_at,
                    step.base.as_str(),
                    step.taken.as_ref().map(CommitId::as_str),
                ],
            )
            .map_err(database_error)?;
        find_step(&connection, "id=?1", &step.id)
    }

    fn find_step(&self, id: &OrderName) -> Result<Option<StepRecord>, Refusal> {
        find_step(&*self.connection()?, "id=?1", id)
    }

    fn last_kept(&self, tree: &OrderName) -> Result<Option<StepRecord>, Refusal> {
        find_step(
            &*self.connection()?,
            "tree=?1 AND kind='keep' AND ended IS NOT NULL ORDER BY ended DESC LIMIT 1",
            tree,
        )
    }

    fn record_result(&self, id: &OrderName, result: &StepResult) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_steps_1 SET commit_id=?2,conflict=?3,ignored=?4
                 WHERE id=?1 AND ended IS NULL",
                params![
                    id.as_str(),
                    result.commit.as_str(),
                    result.conflict,
                    result.ignored.map(u64::cast_signed),
                ],
            ),
            "record-result",
        )
    }

    fn record_ended(&self, id: &OrderName) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_steps_1
                 SET ended=(SELECT COALESCE(MAX(ended),0)+1 FROM typed_steps_1)
                 WHERE id=?1 AND ended IS NULL AND commit_id IS NOT NULL",
                [id.as_str()],
            ),
            "record-ended",
        )
    }

    fn record_shown(&self, id: &OrderName, shown: &ShownFile) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_steps_1 SET shown_path=?2,shown_length=?3,shown_sha256=?4
                 WHERE id=?1 AND ended IS NOT NULL AND shown_path IS NULL",
                params![
                    id.as_str(),
                    path_text(&shown.path)?,
                    shown.length.cast_signed(),
                    shown.sha256,
                ],
            ),
            "record-shown",
        )
    }

    fn save_landing(&self, landing: &LandRecord) -> Result<Option<LandRecord>, Refusal> {
        let connection = self.connection()?;
        connection
            .execute(
                "INSERT INTO typed_landings_1
                   (id,repository_root,join_id,tree,title,body,branch,saved_at,base_id,taken_id)
                 SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10
                 WHERE NOT EXISTS (SELECT 1 FROM typed_orders_1 WHERE id=?1)
                   AND NOT EXISTS (SELECT 1 FROM typed_steps_1 WHERE id=?1)
                 ON CONFLICT(id) DO NOTHING",
                params![
                    landing.id.as_str(),
                    path_text(&landing.repository_root)?,
                    landing.join.as_str(),
                    landing.tree.as_str(),
                    landing.title,
                    landing.body,
                    landing.branch,
                    landing.saved_at,
                    landing.base.as_str(),
                    landing.taken.as_str(),
                ],
            )
            .map_err(database_error)?;
        find_landing(&connection, &landing.id)
    }

    fn find_landing(&self, id: &OrderName) -> Result<Option<LandRecord>, Refusal> {
        find_landing(&*self.connection()?, id)
    }

    fn landing_commits(&self, of: &OrderName) -> Result<Vec<CommitId>, Refusal> {
        let connection = self.connection()?;
        let mut statement = connection
            .prepare(
                "SELECT commit_id FROM (
                   SELECT s.ended AS step,l.rowid AS landing,l.commit_id
                   FROM typed_landings_1 l JOIN typed_steps_1 s ON s.id=l.join_id
                   WHERE l.join_id=?1 OR l.tree=?1
                   UNION ALL
                   SELECT ended,0,commit_id FROM typed_steps_1
                   WHERE (id=?1 OR tree=?1) AND kind='join' AND conflict=0 AND ended IS NOT NULL)
                 WHERE commit_id IS NOT NULL
                 ORDER BY step DESC,landing DESC",
            )
            .map_err(database_error)?;
        let commits = statement
            .query_map([of.as_str()], |row| row.get::<_, String>(0))
            .map_err(database_error)?;
        commits
            .map(|commit| {
                CommitId::new(commit.map_err(database_error)?).ok_or_else(|| {
                    Refusal::new(
                        "registry-order-invalid",
                        format!("a commit to land of {of} is not of its form"),
                    )
                })
            })
            .collect()
    }

    fn record_land_commit(&self, id: &OrderName, commit: &CommitId) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_landings_1 SET commit_id=?2 WHERE id=?1 AND ended IS NULL",
                params![id.as_str(), commit.as_str()],
            ),
            "record-land-commit",
        )
    }

    fn record_landed(&self, id: &OrderName, commit: &CommitId) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_landings_1 SET commit_id=?2,ended=1 WHERE id=?1 AND ended IS NULL",
                params![id.as_str(), commit.as_str()],
            ),
            "record-landed",
        )
    }
}

/// The `land` saved under `name`.
fn find_landing(connection: &Connection, name: &OrderName) -> Result<Option<LandRecord>, Refusal> {
    let unreadable = |column: &'static str| {
        Refusal::new(
            "registry-order-invalid",
            format!("the {column} of the landing {name} is not of its form"),
        )
    };
    let commit = |column, value: String| CommitId::new(value).ok_or_else(|| unreadable(column));
    let order = |column, value: String| OrderName::new(value).ok_or_else(|| unreadable(column));
    let mut statement = connection
        .prepare(&format!(
            "SELECT {LANDING_COLUMNS} FROM typed_landings_1 WHERE id=?1"
        ))
        .map_err(database_error)?;
    let mut rows = statement.query([name.as_str()]).map_err(database_error)?;
    let Some(row) = rows.next().map_err(database_error)? else {
        return Ok(None);
    };
    let text = |at: usize| row.get::<_, String>(at).map_err(database_error);
    let text_or_none = |at: usize| row.get::<_, Option<String>>(at).map_err(database_error);
    Ok(Some(LandRecord {
        id: order("id", text(0)?)?,
        repository_root: PathBuf::from(text(1)?),
        join: order("join", text(2)?)?,
        tree: order("tree", text(3)?)?,
        title: text(4)?,
        body: text_or_none(5)?,
        branch: text(6)?,
        saved_at: row.get(7).map_err(database_error)?,
        base: commit("base", text(8)?)?,
        taken: commit("commit of the join", text(9)?)?,
        commit: text_or_none(10)?
            .map(|value| commit("commit", value))
            .transpose()?,
        ended: row
            .get::<_, Option<i64>>(11)
            .map_err(database_error)?
            .is_some(),
    }))
}

/// The first `keep` or `join` that `condition` holds for, with `name` as its `?1`.
fn find_step(
    connection: &Connection,
    condition: &str,
    name: &OrderName,
) -> Result<Option<StepRecord>, Refusal> {
    let unreadable = |column: &'static str| {
        Refusal::new(
            "registry-order-invalid",
            format!("the {column} of a step of {name} is not of its form"),
        )
    };
    let commit = |column, value: String| CommitId::new(value).ok_or_else(|| unreadable(column));
    let order = |column, value: String| OrderName::new(value).ok_or_else(|| unreadable(column));
    let mut statement = connection
        .prepare(&format!(
            "SELECT {STEP_COLUMNS} FROM typed_steps_1 WHERE {condition}"
        ))
        .map_err(database_error)?;
    let mut rows = statement.query([name.as_str()]).map_err(database_error)?;
    let Some(row) = rows.next().map_err(database_error)? else {
        return Ok(None);
    };
    let text = |at: usize| row.get::<_, String>(at).map_err(database_error);
    let text_or_none = |at: usize| row.get::<_, Option<String>>(at).map_err(database_error);
    let number = |at: usize| row.get::<_, Option<i64>>(at).map_err(database_error);
    let result = match text_or_none(8)? {
        Some(value) => Some(StepResult {
            commit: commit("commit", value)?,
            conflict: number(9)? == Some(1),
            ignored: number(10)?.map(i64::cast_unsigned),
        }),
        None => None,
    };
    let shown = match (text_or_none(12)?, number(13)?, text_or_none(14)?) {
        (Some(path), Some(length), Some(sha256)) => Some(ShownFile {
            path: PathBuf::from(path),
            length: length.cast_unsigned(),
            sha256,
        }),
        _ => None,
    };
    Ok(Some(StepRecord {
        id: order("id", text(0)?)?,
        repository_root: PathBuf::from(text(1)?),
        kind: StepKind::from_stored(&text(2)?).ok_or_else(|| unreadable("kind"))?,
        tree: order("tree", text(3)?)?,
        purpose: order("purpose", text(4)?)?,
        saved_at: row.get(5).map_err(database_error)?,
        base: commit("base", text(6)?)?,
        taken: text_or_none(7)?
            .map(|value| commit("kept commit", value))
            .transpose()?,
        result,
        ended: number(11)?.is_some(),
        shown,
    }))
}

fn find(connection: &Connection, id: &OrderName) -> Result<Option<OrderRecord>, Refusal> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM typed_orders_1 WHERE id=?1"),
            [id.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    (row.get::<_, Option<String>>(8)?, row.get::<_, String>(9)?),
                ))
            },
        )
        .optional()
        .map_err(database_error)?
        .map(
            |(
                repository,
                purpose,
                commit,
                saved_at,
                path,
                finish_saved_at,
                head,
                (from, parent),
            )| {
                let unreadable = |column: &str| {
                    Refusal::new(
                        "registry-order-invalid",
                        format!("the {column} of order {id} is not of its form"),
                    )
                };
                Ok(OrderRecord {
                    id: id.clone(),
                    repository_root: PathBuf::from(repository),
                    purpose: OrderName::new(purpose).ok_or_else(|| unreadable("purpose"))?,
                    from: from
                        .map(|from| OrderName::new(from).ok_or_else(|| unreadable("start")))
                        .transpose()?,
                    commit: CommitId::new(commit).ok_or_else(|| unreadable("commit"))?,
                    parent: CommitId::new(parent).ok_or_else(|| unreadable("parent"))?,
                    saved_at,
                    path: path.map(PathBuf::from),
                    finish_saved_at,
                    head,
                })
            },
        )
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use b10x_worktree_domain::{MakeOrder, OrderStart};

    fn commit(digit: &str) -> CommitId {
        CommitId::new(digit.repeat(40)).unwrap()
    }

    fn name(value: &str) -> OrderName {
        OrderName::new(value).unwrap()
    }

    fn order(purpose: &str) -> OrderRecord {
        OrderRecord::new(
            MakeOrder {
                id: name("change-17"),
                purpose: name(purpose),
                start: OrderStart::From {
                    id: name("earlier"),
                    joined: false,
                },
            },
            commit("a"),
            commit("d"),
            PathBuf::from("/repository"),
            7,
        )
    }

    fn step(id: &str, kind: StepKind) -> StepRecord {
        StepRecord {
            id: name(id),
            repository_root: PathBuf::from("/repository"),
            kind,
            tree: name("change-17"),
            purpose: name("first"),
            saved_at: 9,
            base: commit("a"),
            taken: (kind == StepKind::Join).then(|| commit("b")),
            result: None,
            ended: false,
            shown: None,
        }
    }

    #[test]
    fn a_landing_keeps_its_text_and_its_commit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("registry.sqlite3");
        let landing = |id: &str, join: &str| LandRecord {
            id: name(id),
            repository_root: PathBuf::from("/repository"),
            join: name(join),
            tree: name("change-17"),
            title: "feat: one".into(),
            body: Some("one\n\ntwo".into()),
            branch: "refs/heads/main".into(),
            saved_at: 9,
            base: commit("a"),
            taken: commit("b"),
            commit: None,
            ended: false,
        };
        let first = landing("land-1", "join-1");
        {
            let registry = SqliteRegistry::open(&path).unwrap();
            registry.prepare_orders().unwrap();
            registry.save_order(&order("first")).unwrap().unwrap();
            let keep = step("keep-1", StepKind::Keep);
            registry.save_step(&keep).unwrap().unwrap();
            for id in ["change-17", "keep-1"] {
                assert_eq!(registry.save_landing(&landing(id, "j")).unwrap(), None);
            }
            assert_eq!(registry.save_landing(&first).unwrap(), Some(first.clone()));
            let mut again = landing("land-1", "join-2");
            again.body = None;
            assert_eq!(registry.save_landing(&again).unwrap(), Some(first.clone()));
            let mut make = order("first");
            make.id = name("land-1");
            assert_eq!(registry.save_order(&make).unwrap(), None);
            let step = step("land-1", StepKind::Join);
            assert_eq!(registry.save_step(&step).unwrap(), None);
        }
        let registry = SqliteRegistry::open(&path).unwrap();
        registry.prepare_orders().unwrap();
        registry.save_landing(&landing("land-2", "join-2")).unwrap();
        let commits = |of: &str| registry.landing_commits(&name(of)).unwrap();
        for (id, digit) in [("join-1", "1"), ("join-2", "2"), ("join-3", "3")] {
            let join = step(id, StepKind::Join);
            registry.save_step(&join).unwrap().unwrap();
            let result = StepResult {
                commit: commit(digit),
                conflict: id == "join-3",
                ignored: None,
            };
            registry.record_result(&join.id, &result).unwrap();
            assert_eq!(commits(id), [], "it has not ended");
            registry.record_ended(&join.id).unwrap();
        }
        assert_eq!(commits("change-17"), [commit("2"), commit("1")]);
        assert_eq!(commits("join-3"), [], "a conflict");
        for (id, digit) in [("land-2", "c"), ("land-1", "d")] {
            let id = name(id);
            registry.record_land_commit(&id, &commit(digit)).unwrap();
        }
        // The last join comes first, and of one join what was made for a landing.
        let all = [commit("c"), commit("2"), commit("d"), commit("1")];
        assert_eq!(commits("change-17"), all);
        assert_eq!(commits("join-2"), all[..2]);
        assert_eq!(commits("join-1"), all[2..]);
        assert_eq!(commits("land-1"), []);
        // The branch can hold the change by another commit than the one that was made for it.
        registry.record_landed(&first.id, &commit("e")).unwrap();
        assert!(registry.record_landed(&first.id, &commit("d")).is_err());
        let other = registry.record_land_commit(&first.id, &commit("d"));
        assert!(other.is_err(), "the first answer stays");
        let read = registry.find_landing(&first.id).unwrap().unwrap();
        let whole = LandRecord {
            commit: Some(commit("e")),
            ended: true,
            ..first
        };
        assert_eq!(read, whole);
    }

    #[test]
    fn a_step_keeps_its_result_and_an_id_is_of_one_order() {
        let root = tempfile::tempdir().unwrap();
        let registry = SqliteRegistry::open(&root.path().join("registry.sqlite3")).unwrap();
        registry.prepare_orders().unwrap();
        registry.save_order(&order("first")).unwrap().unwrap();
        let taken = step("change-17", StepKind::Keep);
        assert_eq!(registry.save_step(&taken).unwrap(), None, "a `make` has it");

        let first = step("keep-1", StepKind::Keep);
        assert_eq!(registry.save_step(&first).unwrap(), Some(first.clone()));
        let mut again = step("keep-1", StepKind::Join);
        again.saved_at = 10;
        assert_eq!(registry.save_step(&again).unwrap(), Some(first.clone()));
        let mut make = order("first");
        make.id = name("keep-1");
        assert_eq!(registry.save_order(&make).unwrap(), None, "a `keep` has it");

        assert_eq!(registry.last_kept(&name("change-17")).unwrap(), None);
        assert!(registry.record_ended(&first.id).is_err(), "no commit yet");
        let result = StepResult {
            commit: commit("c"),
            conflict: false,
            ignored: Some(3),
        };
        registry.save_step(&step("keep-2", StepKind::Keep)).unwrap();
        for id in ["keep-2", "keep-1"] {
            registry.record_result(&name(id), &result).unwrap();
            registry.record_ended(&name(id)).unwrap();
            assert!(registry.record_result(&name(id), &result).is_err());
        }
        let last = registry.last_kept(&name("change-17")).unwrap().unwrap();
        assert_eq!(last.id, first.id, "the one that ended last");
        assert_eq!(last.result, Some(result));

        let join = step("join-1", StepKind::Join);
        registry.save_step(&join).unwrap();
        let shown = ShownFile {
            path: PathBuf::from("/shown"),
            length: 12,
            sha256: "f".repeat(64),
        };
        assert!(registry.record_shown(&join.id, &shown).is_err());
        let conflict = StepResult {
            commit: commit("c"),
            conflict: true,
            ignored: None,
        };
        registry.record_result(&join.id, &conflict).unwrap();
        registry.record_ended(&join.id).unwrap();
        registry.record_shown(&join.id, &shown).unwrap();
        let read = registry.find_step(&join.id).unwrap().unwrap();
        assert_eq!((read.result, read.shown), (Some(conflict), Some(shown)));
        assert_eq!((read.taken, read.ended), (Some(commit("b")), true));
    }

    #[test]
    fn a_saved_order_is_never_replaced_and_keeps_its_answers() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("registry.sqlite3");
        let id = OrderName::new("change-17").unwrap();
        {
            let registry = SqliteRegistry::open(&path).unwrap();
            registry.prepare_orders().unwrap();
            assert_eq!(registry.find_order(&id).unwrap(), None);
            assert_eq!(
                registry.save_order(&order("first")).unwrap(),
                Some(order("first"))
            );
            assert_eq!(
                registry.save_order(&order("second")).unwrap(),
                Some(order("first"))
            );
            assert!(registry.save_finish(&id, Some(8)).is_err(), "no tree yet");
            registry.record_made(&id, Path::new("/tree")).unwrap();
            assert!(registry.record_made(&id, Path::new("/other")).is_err());
            registry.save_finish(&id, Some(8)).unwrap();
        }
        let registry = SqliteRegistry::open(&path).unwrap();
        registry.prepare_orders().unwrap();
        let saved = registry.find_order(&id).unwrap().unwrap();
        assert_eq!(saved.path.as_deref(), Some(Path::new("/tree")));
        assert_eq!(saved.finish_saved_at, Some(8));
        registry.save_finish(&id, None).unwrap();
        registry.record_finished(&id, &"b".repeat(40)).unwrap();
        assert!(registry.record_finished(&id, &"c".repeat(40)).is_err());
        let finished = registry.find_order(&id).unwrap().unwrap();
        assert_eq!(finished.head, Some("b".repeat(40)));
        assert_eq!(finished.finish_saved_at, None);
    }

    #[test]
    fn a_registry_no_service_used_has_no_table_of_orders() {
        let root = tempfile::tempdir().unwrap();
        let registry = SqliteRegistry::open(&root.path().join("registry.sqlite3")).unwrap();
        let tables = || -> i64 {
            registry
                .connection()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name='typed_orders_1'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(tables(), 0);
        registry.prepare_orders().unwrap();
        assert_eq!(tables(), 1);
    }
}
