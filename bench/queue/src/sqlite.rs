use super::{Error, LIMIT, Status};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{path::PathBuf, time::Duration};
#[derive(Clone)]
pub struct Sqlite {
    path: PathBuf,
    tenant: u32,
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

impl Sqlite {
    // Run setup once on a blocking thread using a private, host-owned path.
    pub fn open(path: PathBuf, tenant: u32) -> Result<Self, Error> {
        let db = Connection::open(&path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS jobs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            tenant INTEGER NOT NULL, request INTEGER NOT NULL, input INTEGER NOT NULL,
            claimed INTEGER NOT NULL DEFAULT 0, result INTEGER,
            UNIQUE(tenant, request)
        );
        CREATE INDEX IF NOT EXISTS pending ON jobs(tenant, claimed, id);",
        )?;
        Ok(Self { path, tenant })
    }

    // Only trusted host traffic reaches this adapter. Bound concurrent
    // request handlers before scheduling blocking work.
    async fn db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection, u32) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let Self { path, tenant } = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut db =
                Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            db.busy_timeout(Duration::from_secs(1))?;
            db.execute_batch("PRAGMA synchronous=FULL")?;
            f(&mut db, tenant)
        })
        .await
        .map_err(|_| Error::Storage)?
    }

    pub(super) async fn enqueue(&self, key: u32, input: u32) -> Result<i64, Error> {
        self.db(move |db, tenant| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let existing = tx
                .query_row(
                    "SELECT id, input FROM jobs WHERE tenant=? AND request=?",
                    params![tenant, key],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, u32>(1)?)),
                )
                .optional()?;
            if let Some((id, previous)) = existing {
                return if previous == input {
                    Ok(id)
                } else {
                    Err(Error::Conflict)
                };
            }
            // Count retained results too. Never evict deduplication keys implicitly.
            let count: i64 =
                tx.query_row("SELECT count(*) FROM jobs WHERE tenant=?", [tenant], |r| {
                    r.get(0)
                })?;
            if count >= LIMIT as i64 {
                return Err(Error::Full);
            }
            tx.execute(
                "INSERT INTO jobs(tenant, request, input) VALUES(?,?,?)",
                params![tenant, key, input],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(id)
        })
        .await
    }

    pub async fn status(&self, id: i64) -> Result<Option<Status>, Error> {
        self.db(move |db, tenant| {
            Ok(db
                .query_row(
                    "SELECT claimed, result FROM jobs WHERE tenant=? AND id=?",
                    params![tenant, id],
                    |r| {
                        Ok(match (r.get::<_, bool>(0)?, r.get::<_, Option<u32>>(1)?) {
                            (_, Some(value)) => Status::Done(value),
                            (true, None) => Status::Unconfirmed,
                            (false, None) => Status::Pending,
                        })
                    },
                )
                .optional()?)
        })
        .await
    }

    pub(super) async fn claim(&self) -> Result<Option<(i64, u32)>, Error> {
        self.db(|db, tenant| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let job = tx
                .query_row(
                    "SELECT id, input FROM jobs WHERE tenant=? AND claimed=0 ORDER BY id LIMIT 1",
                    [tenant],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?)),
                )
                .optional()?;
            if let Some((id, _)) = job {
                tx.execute(
                    "UPDATE jobs SET claimed=1 WHERE tenant=? AND id=?",
                    params![tenant, id],
                )?;
            }
            tx.commit()?;
            Ok(job)
        })
        .await
    }

    pub(super) async fn complete(&self, id: i64, value: u32) -> Result<(), Error> {
        self.db(move |db, tenant| {
            let n = db.execute(
                "UPDATE jobs SET result=? WHERE tenant=? AND id=? AND claimed=1 AND result IS NULL",
                params![value, tenant, id],
            )?;
            if n != 1 {
                return Err(Error::Unconfirmed);
            }
            Ok(())
        })
        .await
    }
}
