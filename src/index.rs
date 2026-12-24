use super::*;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::path::Path;
pub struct Index(Connection, #[allow(dead_code)] std::fs::File);
pub const PROJECT_BYTES: u64 = 100_000_000;
pub const GLOBAL_BYTES: u64 = 1_000_000_000;
pub struct ReadSnapshot<'a> {
    tx: Transaction<'a>,
    pub revision: u64,
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
            return Error::BudgetExceeded;
        }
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
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(".hyper-v1.lock"))
            .map_err(|_| Error::Unavailable)?;
        lock.try_lock_shared().map_err(|_| Error::Conflict)?;
        let mut db = Connection::open(dir.join("index-v1.sqlite"))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !matches!(version, 0 | 1) {
            return Err(Error::Invalid);
        }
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
        let mut index = Self(db, lock);
        index.limit_bytes(PROJECT_BYTES)?;
        Ok(index)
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
            refresh_dependencies(&tx, expected, c)?;
            tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS touched(uri TEXT PRIMARY KEY) WITHOUT ROWID; DELETE FROM touched;")?;
            let mut touch = tx.prepare("INSERT INTO touched VALUES(?1)")?;
            for change in changes {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                touch.execute([&change.uri]).map_err(|_| Error::Conflict)?;
            }
            tx.execute_batch(
                "WITH RECURSIVE affected(uri) AS (
 SELECT uri FROM touched UNION SELECT d.owner FROM dependencies d JOIN affected a ON d.target=a.uri)
 INSERT OR IGNORE INTO touched SELECT uri FROM affected;
 DELETE FROM records WHERE uri IN (SELECT uri FROM touched);
 DELETE FROM dependencies WHERE owner IN (SELECT uri FROM touched);",
            )?;
            let mut edge = tx.prepare("INSERT OR IGNORE INTO dependencies VALUES(?1,?2)")?;
            let mut delete = tx.prepare("DELETE FROM records WHERE uri=?1")?;
            let mut write = tx.prepare("INSERT OR REPLACE INTO records VALUES(?1,?2)")?;
            for change in changes {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                if change.facts.is_empty() {
                    delete.execute([&change.uri])?;
                } else {
                    add_edges(&mut edge, &change.uri, &change.facts)?;
                    let data = serde_json::to_vec(&change.facts).map_err(|_| Error::Invalid)?;
                    write.execute(rusqlite::params![change.uri, data])?;
                }
            }
        }
        let next = expected.checked_add(1).ok_or(Error::Invalid)?;
        tx.execute("UPDATE metadata SET revision=?1", [next])?;
        tx.execute("UPDATE dependency_version SET revision=?1", [next])?;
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
fn add_edges(stmt: &mut rusqlite::Statement<'_>, uri: &str, facts: &[Fact]) -> Result<()> {
    for fact in facts {
        if let Fact::Edge { target, .. } = fact {
            stmt.execute([uri, target.as_str()])?;
        }
    }
    Ok(())
}
/// A v1 writer may advance metadata without updating the derived reverse map.
fn refresh_dependencies(tx: &Transaction, expected: u64, c: &Cancellation) -> Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS dependencies(owner TEXT,target TEXT, PRIMARY KEY(owner,target)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS by_target ON dependencies(target);
CREATE TABLE IF NOT EXISTS dependency_version(revision INTEGER NOT NULL);")?;
    let version: Option<u64> = tx
        .query_row("SELECT revision FROM dependency_version", [], |r| r.get(0))
        .optional()?;
    if version == Some(expected) {
        return Ok(());
    }
    tx.execute_batch("DELETE FROM dependencies; DELETE FROM dependency_version; INSERT INTO dependency_version VALUES(0);")?;
    let mut edge = tx.prepare("INSERT OR IGNORE INTO dependencies VALUES(?1,?2)")?;
    let mut scan = tx.prepare("SELECT uri,facts FROM records")?;
    let mut rows = scan.query([])?;
    while let Some(row) = rows.next()? {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let facts: Vec<Fact> =
            serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?).map_err(|_| Error::Invalid)?;
        add_edges(&mut edge, &row.get::<_, String>(0)?, &facts)?;
    }
    Ok(())
}
impl Index {
    /// Bound SQLite database pages. WAL and temporary space are accounted separately.
    pub fn limit_bytes(&mut self, limit: u64) -> Result<()> {
        let size: u64 = self.0.query_row("PRAGMA page_size", [], |row| row.get(0))?;
        let pages = limit / size;
        let used: u64 = self
            .0
            .query_row("PRAGMA page_count", [], |row| row.get(0))?;
        if pages < used {
            return Err(Error::BudgetExceeded);
        }
        let actual: u64 =
            self.0
                .query_row(&format!("PRAGMA max_page_count={pages}"), [], |row| {
                    row.get(0)
                })?;
        if actual > pages {
            return Err(Error::BudgetExceeded);
        }
        Ok(())
    }
}
/// Only pass registered private application cache directories, never source paths.
pub fn trim_caches(dirs: &[std::path::PathBuf], limit: u64) -> Result<u64> {
    use std::fs;
    let mut total = 0;
    let mut entries = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for dir in dirs {
        if !dir.exists() {
            continue;
        }
        let dir = dir.canonicalize().map_err(|_| Error::Denied)?;
        if !seen.insert(dir.clone()) {
            continue;
        }
        let marker = dir.join(".hyper-v1.lock");
        if !marker.is_file() || marker.is_symlink() {
            continue;
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(marker)
            .map_err(|_| Error::Unavailable)?;
        let idle = lock.try_lock().is_ok();
        if idle && dir.join("index-v1.sqlite").exists() {
            let path = dir.join("index-v1.sqlite");
            let recognized =
                Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .and_then(|db| {
                        db.query_row(
                    "SELECT user_version,revision,workspace FROM pragma_user_version,metadata",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                    });
            if !matches!(recognized, Ok(1)) {
                return Err(Error::BudgetExceeded);
            }
        }
        let mut bytes = 0;
        let mut files = Vec::new();
        let mut last = std::time::SystemTime::UNIX_EPOCH;
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let path = dir.join(format!("index-v1.sqlite{suffix}"));
            if !path.exists() {
                continue;
            }
            let meta = path.symlink_metadata().map_err(|_| Error::Unavailable)?;
            if !meta.is_file() {
                return Err(Error::Denied);
            }
            last = last.max(meta.modified().map_err(|_| Error::Unavailable)?);
            bytes += meta.len();
            files.push(path);
        }
        total += bytes;
        if idle && bytes > 0 {
            entries.push((last, lock, files, bytes))
        }
    }
    entries.sort_by_key(|e| e.0);
    for (_, _lock, files, bytes) in entries {
        if total <= limit {
            break;
        }
        for file in files {
            fs::remove_file(file).map_err(|_| Error::Unavailable)?
        }
        total -= bytes;
    }
    if total > limit {
        Err(Error::BudgetExceeded)
    } else {
        Ok(total)
    }
}
