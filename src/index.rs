use super::*;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::path::Path;
pub struct Index(Connection);
pub struct ReadSnapshot<'a> {
    tx: Transaction<'a>,
    pub revision: u64,
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Error::Unavailable
    }
}
fn current(tx: &Transaction) -> Result<u64> {
    Ok(tx.query_row("SELECT revision FROM metadata", [], |r| r.get(0))?)
}
impl Index {
    /// Use a host-owned per-workspace cache directory outside the source tree.
    pub fn open(dir: &Path, workspace: &str) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(|_| Error::Unavailable)?;
        let mut db = Connection::open(dir.join("index-v1.sqlite"))?;
        db.busy_timeout(std::time::Duration::ZERO)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;PRAGMA cache_size=-1024;PRAGMA trusted_schema=OFF;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match version {
            0 => {
                tx.execute_batch(
                    "CREATE TABLE metadata(workspace TEXT NOT NULL,revision INTEGER NOT NULL);
CREATE TABLE records(uri TEXT PRIMARY KEY, facts BLOB NOT NULL) WITHOUT ROWID;
PRAGMA user_version=1;",
                )?;
                tx.execute("INSERT INTO metadata VALUES(?1,0)", [workspace])?;
            }
            1 => {
                let owner: String =
                    tx.query_row("SELECT workspace FROM metadata", [], |r| r.get(0))?;
                if owner != workspace {
                    return Err(Error::Denied);
                }
            }
            _ => return Err(Error::Invalid),
        }
        tx.commit()?;
        Ok(Self(db))
    }
    pub fn snapshot(&self) -> Result<ReadSnapshot<'_>> {
        let tx = self.0.unchecked_transaction()?;
        let revision = current(&tx)?;
        Ok(ReadSnapshot { tx, revision })
    }
    pub fn replace(
        &mut self,
        expected: u64,
        changes: &[Replacement],
        c: &Cancellation,
    ) -> Result<u64> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if current(&tx)? != expected {
            return Err(Error::Stale);
        }
        {
            let mut delete = tx.prepare("DELETE FROM records WHERE uri=?1")?;
            let mut write = tx.prepare("INSERT OR REPLACE INTO records VALUES(?1,?2)")?;
            for change in changes {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                if change.facts.is_empty() {
                    delete.execute([&change.uri])?;
                } else {
                    let data = serde_json::to_vec(&change.facts).map_err(|_| Error::Invalid)?;
                    write.execute(rusqlite::params![change.uri, data])?;
                }
            }
        }
        let next = expected.checked_add(1).ok_or(Error::Invalid)?;
        tx.execute("UPDATE metadata SET revision=?1", [next])?;
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        tx.commit()?;
        Ok(next)
    }
}
impl ReadSnapshot<'_> {
    pub fn get(&self, uri: &str) -> Result<Vec<Fact>> {
        let blob: Option<Vec<u8>> = self
            .tx
            .query_row("SELECT facts FROM records WHERE uri=?1", [uri], |r| {
                r.get(0)
            })
            .optional()?;
        match blob {
            None => Ok(vec![]),
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| Error::Invalid),
        }
    }
}
impl Index {
    /// Startup only. Caller must hold exclusive ownership of the cache directory.
    pub fn recover(dir: &Path, workspace: &str) -> Result<(Self, bool)> {
        let file = dir.join("index-v1.sqlite");
        if file.exists() {
            let db =
                Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let check = db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0));
            drop(db);
            let broken = match check {
                Ok(message) => message != "ok",
                Err(e)
                    if matches!(
                        e.sqlite_error_code(),
                        Some(
                            rusqlite::ErrorCode::DatabaseCorrupt
                                | rusqlite::ErrorCode::NotADatabase
                        )
                    ) =>
                {
                    true
                }
                Err(e) => return Err(e.into()),
            };
            if broken {
                for suffix in ["-wal", "-shm", "-journal", ""] {
                    let name = format!("index-v1.sqlite{suffix}");
                    let path = dir.join(&name);
                    let bad = dir.join(format!("{name}.bad"));
                    if path.exists() {
                        if bad.exists() {
                            return Err(Error::Conflict);
                        }
                        std::fs::rename(path, bad).map_err(|_| Error::Unavailable)?;
                    }
                }
                return Ok((Self::open(dir, workspace)?, true));
            }
        }
        Ok((Self::open(dir, workspace)?, false))
    }
}
