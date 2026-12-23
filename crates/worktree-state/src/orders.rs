//! The orders of `worktree serve` as a table of the registry.

use crate::{SqliteRegistry, changed, database_error, path_text};
use b10x_worktree::OrderPort;
use b10x_worktree_domain::{CommitId, OrderName, OrderRecord, OrderRefusal, Refusal};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

const COLUMNS: &str =
    "id,repository_root,purpose,commit_id,saved_at,path,refusal,finish_saved_at,head";

impl SqliteRegistry {
    /// Make the table of the orders where it is missing. Only the service calls this, so a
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
                   refusal TEXT,
                   finish_saved_at INTEGER,
                   head TEXT
                 );",
            )
            .map_err(database_error)
    }
}

impl OrderPort for SqliteRegistry {
    fn save_order(&self, order: &OrderRecord) -> Result<OrderRecord, Refusal> {
        let connection = self.connection()?;
        connection
            .execute(
                "INSERT INTO typed_orders_1(id,repository_root,purpose,commit_id,saved_at)
                 VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO NOTHING",
                params![
                    order.id.as_str(),
                    path_text(&order.repository_root)?,
                    order.purpose.as_str(),
                    order.commit.as_str(),
                    order.saved_at,
                ],
            )
            .map_err(database_error)?;
        find(&connection, &order.id)?
            .ok_or_else(|| Refusal::new("order-not-saved", "the saved order cannot be read back"))
    }

    fn find_order(&self, id: &OrderName) -> Result<Option<OrderRecord>, Refusal> {
        find(&*self.connection()?, id)
    }

    fn record_made(&self, id: &OrderName, path: &Path) -> Result<(), Refusal> {
        changed(
            self.connection()?.execute(
                "UPDATE typed_orders_1 SET path=?2
                 WHERE id=?1 AND path IS NULL AND refusal IS NULL",
                params![id.as_str(), path_text(path)?],
            ),
            "record-made",
        )
    }

    fn record_make_refused(&self, id: &OrderName, refusal: OrderRefusal) -> Result<(), Refusal> {
        let stored = refusal.stored().ok_or_else(|| {
            Refusal::new("order-refusal-not-lasting", "this refusal ends no `make`")
        })?;
        changed(
            self.connection()?.execute(
                "UPDATE typed_orders_1 SET refusal=?2
                 WHERE id=?1 AND path IS NULL AND refusal IS NULL",
                params![id.as_str(), stored],
            ),
            "record-make-refused",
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
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                ))
            },
        )
        .optional()
        .map_err(database_error)?
        .map(
            |(repository, purpose, commit, saved_at, path, refusal, finish_saved_at, head)| {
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
                    commit: CommitId::new(commit).ok_or_else(|| unreadable("commit"))?,
                    saved_at,
                    path: path.map(PathBuf::from),
                    refusal: refusal
                        .map(|stored| {
                            OrderRefusal::from_stored(&stored).ok_or_else(|| unreadable("refusal"))
                        })
                        .transpose()?,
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
    use b10x_worktree_domain::MakeOrder;

    fn order(purpose: &str) -> OrderRecord {
        OrderRecord::new(
            MakeOrder {
                id: OrderName::new("change-17").unwrap(),
                purpose: OrderName::new(purpose).unwrap(),
                commit: CommitId::new("a".repeat(40)).unwrap(),
            },
            PathBuf::from("/repository"),
            7,
        )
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
                order("first")
            );
            assert_eq!(
                registry.save_order(&order("second")).unwrap(),
                order("first")
            );
            assert!(registry.save_finish(&id, Some(8)).is_err(), "no tree yet");
            registry.record_made(&id, Path::new("/tree")).unwrap();
            assert!(registry.record_made(&id, Path::new("/other")).is_err());
            assert!(
                registry
                    .record_make_refused(&id, OrderRefusal::CommitUnknown)
                    .is_err()
            );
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
