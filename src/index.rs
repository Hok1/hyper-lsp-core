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
        Self::open_inner(dir, workspace, false, Self::lock_directory(dir)?)
    }
    fn lock_directory(dir: &Path) -> Result<std::fs::File> {
        std::fs::create_dir_all(dir).map_err(|_| Error::Unavailable)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(".hyper-v1.lock"))
            .map_err(|_| Error::Unavailable)?;
        lock.try_lock_shared().map_err(|_| Error::Conflict)?;
        Ok(lock)
    }
    fn open_inner(
        dir: &Path,
        workspace: &str,
        shared_facts: bool,
        lock: std::fs::File,
    ) -> Result<Self> {
        let mut db = Connection::open(dir.join("index-v1.sqlite"))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !matches!(version, 0 | 1) {
            return Err(Error::Invalid);
        }
        // Set geometry before WAL or the first schema write. The composite
        // key and payload of a typical shared fact exceed a 4 KiB index
        // page's inline threshold. Never repack a populated cache in place.
        if shared_facts && version == 0 {
            db.execute_batch("PRAGMA page_size=8192;")?;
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
        refresh_derived(&tx, current(&tx)?, &Cancellation::default())?;
        tx.commit()?;
        Ok(Self(db, lock))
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
        self.replace_pending(expected, changes, c, &std::collections::BTreeSet::new())
    }
    pub(crate) fn replace_pending(
        &mut self,
        expected: u64,
        changes: &[Replacement],
        c: &Cancellation,
        pending: &std::collections::BTreeSet<&str>,
    ) -> Result<u64> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if current(&tx)? != expected {
            return Err(Error::Stale);
        }
        {
            refresh_derived(&tx, expected, c)?;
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
 INSERT OR IGNORE INTO incomplete SELECT uri FROM touched;
 DELETE FROM records WHERE uri IN (SELECT uri FROM touched);
 DELETE FROM symbols_v2 WHERE owner IN (SELECT uri FROM touched);
 DELETE FROM dependencies WHERE owner IN (SELECT uri FROM touched);",
            )?;
            let mut edge = tx.prepare("INSERT OR IGNORE INTO dependencies VALUES(?1,?2)")?;
            let mut names = tx.prepare("INSERT INTO symbols_v2 VALUES(?1,?2,?3)")?;
            let mut completed = tx.prepare("DELETE FROM incomplete WHERE uri=?1")?;
            let mut write = tx.prepare("INSERT OR REPLACE INTO records VALUES(?1,?2)")?;
            for change in changes {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                let incomplete = change.facts.iter().any(|f| {
                    matches!(
                        f,
                        Fact::File {
                            complete: false,
                            ..
                        }
                    )
                });
                if !incomplete && !pending.contains(change.uri.as_str()) {
                    completed.execute([&change.uri])?;
                }
                if !change.facts.is_empty() {
                    add_derived(&mut names, &mut edge, &change.uri, &change.facts)?;
                    let data = serde_json::to_vec(&change.facts).map_err(|_| Error::Invalid)?;
                    write.execute(rusqlite::params![change.uri, data])?;
                }
            }
        }
        let next = expected.checked_add(1).ok_or(Error::Invalid)?;
        tx.execute("UPDATE metadata SET revision=?1", [next])?;
        tx.execute("UPDATE derived_v2_revision SET revision=?1", [next])?;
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
fn add_derived(
    names: &mut rusqlite::Statement<'_>,
    edge: &mut rusqlite::Statement<'_>,
    uri: &str,
    facts: &[Fact],
) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for (ordinal, fact) in facts.iter().enumerate() {
        match fact {
            Fact::Edge { target, .. } => {
                edge.execute([uri, target.as_str()])?;
            }
            Fact::Symbol { item, .. }
                if item.uri == uri
                    && seen.insert(serde_json::to_vec(fact).map_err(|_| Error::Invalid)?) =>
            {
                names.execute(rusqlite::params![uri, ordinal, item.name.to_lowercase()])?;
            }
            _ => {}
        }
    }
    Ok(())
}
/// A v1 writer may advance metadata without updating the derived reverse map.
fn refresh_derived(tx: &Transaction, expected: u64, c: &Cancellation) -> Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS incomplete(uri TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS symbols_v2(owner TEXT,ordinal INTEGER,name TEXT,PRIMARY KEY(owner,ordinal)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS dependencies(owner TEXT,target TEXT, PRIMARY KEY(owner,target)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS by_target ON dependencies(target);
CREATE TABLE IF NOT EXISTS derived_v2_revision(revision INTEGER NOT NULL);")?;
    let version: Option<u64> = tx
        .query_row("SELECT revision FROM derived_v2_revision", [], |r| r.get(0))
        .optional()?;
    if version == Some(expected) {
        return Ok(());
    }
    tx.execute_batch("DELETE FROM incomplete; DELETE FROM symbols_v2; DELETE FROM dependencies; DELETE FROM derived_v2_revision; INSERT INTO derived_v2_revision SELECT revision FROM metadata;")?;
    let mut edge = tx.prepare("INSERT OR IGNORE INTO dependencies VALUES(?1,?2)")?;
    let mut names = tx.prepare("INSERT INTO symbols_v2 VALUES(?1,?2,?3)")?;
    let mut scan = tx.prepare("SELECT uri,facts FROM records")?;
    let mut rows = scan.query([])?;
    while let Some(row) = rows.next()? {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let facts: Vec<Fact> =
            serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?).map_err(|_| Error::Invalid)?;
        if facts.iter().any(|f| {
            matches!(
                f,
                Fact::File {
                    complete: false,
                    ..
                }
            )
        }) {
            tx.execute(
                "INSERT INTO incomplete VALUES(?1)",
                [row.get::<_, String>(0)?],
            )?;
        }
        add_derived(&mut names, &mut edge, &row.get::<_, String>(0)?, &facts)?;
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
    trim(dirs, limit, false)
}

/// Best-effort cleanup for host-registered, rebuildable private shared caches.
/// Return the remaining bytes even when active projects exceed the soft target.
/// Run between jobs, never while holding an editor or dispatch lock.
pub fn trim_idle_caches(dirs: &[std::path::PathBuf], target: u64) -> Result<u64> {
    trim(dirs, target, true)
}

fn trim(dirs: &[std::path::PathBuf], limit: u64, managed: bool) -> Result<u64> {
    use std::fs;
    let mut total = 0u64;
    let mut entries = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for dir in dirs {
        if !dir.exists() || dir.is_symlink() {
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
        // Count protected files too. Unknown formats, quarantine copies and
        // orphan journals must never be reclaimed as disposable databases.
        let mut bytes = 0u64;
        let mut last = std::time::SystemTime::UNIX_EPOCH;
        let mut has_database = false;
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let name = format!("index-v1.sqlite{suffix}");
            for quarantine in [true, false] {
                let path = if quarantine {
                    dir.join(format!("{name}.bad"))
                } else {
                    dir.join(&name)
                };
                let meta = match path.symlink_metadata() {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => return Err(Error::Unavailable),
                };
                if !meta.is_file() {
                    return Err(Error::Denied);
                }
                total = total.checked_add(meta.len()).ok_or(Error::BudgetExceeded)?;
                if quarantine {
                    continue;
                }
                has_database |= suffix.is_empty();
                last = last.max(meta.modified().map_err(|_| Error::Unavailable)?);
                bytes += meta.len();
            }
        }
        if idle && has_database && bytes > 0 {
            entries.push((last, lock, dir, bytes))
        }
    }
    entries.sort_by_key(|e| e.0);
    for (_, _lock, dir, bytes) in entries {
        if total <= limit {
            break;
        }
        // Exclude fenced, opening and interrupted stores. Keep the grant
        // lock as well as the index lock until deletion has completed.
        let _writer = if managed {
            let marker = dir.join(".shared-writer.lock");
            if !marker.is_file()
                || marker.is_symlink()
                || ["-journal", "-wal", "-shm"].iter().any(|suffix| {
                    dir.join(format!("index-v1.sqlite{suffix}"))
                        .try_exists()
                        .unwrap_or(true)
                })
            {
                continue;
            }
            let Ok(lock) = fs::OpenOptions::new().read(true).write(true).open(marker) else {
                continue;
            };
            if lock.try_lock().is_err() || !lock.metadata().is_ok_and(|m| m.len() == 1) {
                continue;
            }
            Some(lock)
        } else {
            None
        };
        // Probe only idle victims under pressure. Release the read-only
        // connection before removal on Windows.
        let recognized = Connection::open_with_flags(
            dir.join("index-v1.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|db| {
            db.query_row(
                "SELECT user_version FROM pragma_user_version, metadata
                 WHERE typeof(revision)='integer' AND typeof(workspace)='text'
                 AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='records')
                 AND (?1=0 OR (workspace LIKE '[\"shared-v1\",%'
                 AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='shared_facts_v1')))",
                [managed],
                |row| row.get::<_, i64>(0),
            )
        });
        if !matches!(recognized, Ok(1)) {
            continue;
        }
        // Opening even a read-only WAL database may have just created
        // -wal and -shm. Recheck the known paths under the exclusive lock.
        // Subtract only the bytes included in the original inventory.
        for suffix in ["-wal", "-shm", "-journal", ""] {
            let file = dir.join(format!("index-v1.sqlite{suffix}"));
            match file.symlink_metadata() {
                Ok(meta) if meta.is_file() => {
                    fs::remove_file(file).map_err(|_| Error::Unavailable)?
                }
                Ok(_) => return Err(Error::Denied),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(Error::Unavailable),
            }
        }
        total -= bytes;
    }
    if !managed && total > limit {
        Err(Error::BudgetExceeded)
    } else {
        Ok(total)
    }
}
impl ReadSnapshot<'_> {
    /// Ranked workspace recall. Limit materialization to this page plus one row.
    pub fn symbols(&self, r: &Request, c: &Cancellation) -> Result<Page> {
        if r.operation != Operation::WorkspaceSymbol
            || r.contract != "H1"
            || r.session_id.is_empty()
            || r.request_id.is_empty()
        {
            return Err(Error::Invalid);
        }
        let owner: String = self
            .tx
            .query_row("SELECT workspace FROM metadata", [], |row| row.get(0))?;
        if owner != r.workspace_id {
            return Err(Error::Denied);
        }
        if r.revision != self.revision {
            return Err(Error::Stale);
        }
        let query = r.query.as_deref().ok_or(Error::Invalid)?;
        let (mut page, window) = page_window(r, usize::MAX);
        if page.status == Status::Stale {
            return Err(Error::Stale);
        }
        if page.status != Status::Ok || window.start > i64::MAX as usize {
            return Err(Error::Invalid);
        }
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if self
            .tx
            .query_row("SELECT EXISTS(SELECT 1 FROM incomplete)", [], |row| {
                row.get::<_, bool>(0)
            })?
        {
            page.complete = false;
            page.status = Status::Partial;
            page.reason = Some("incomplete or invalidated files".into());
        }
        let mut stmt=self.tx.prepare_cached("WITH hits AS MATERIALIZED (
 SELECT owner,ordinal,name FROM symbols_v2 WHERE instr(name,?1)>0
 ORDER BY name=?1 DESC,instr(name,?1),name,owner,ordinal LIMIT ?2 OFFSET ?3)
 SELECT json_extract(CAST(records.facts AS TEXT),'$['||hits.ordinal||']')
 FROM hits CROSS JOIN records ON records.uri=hits.owner ORDER BY hits.name=?1 DESC,instr(hits.name,?1),hits.name,hits.owner,hits.ordinal")?;
        let mut rows = stmt.query(rusqlite::params![
            query.to_lowercase(),
            window.len() + 1,
            window.start
        ])?;
        while let Some(row) = rows.next()? {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if page.items.len() == window.len() {
                return Ok(page);
            }
            let data: String = row.get(0)?;
            let Fact::Symbol {
                mut item,
                module,
                qualified_name,
                signature,
            } = serde_json::from_str(&data).map_err(|_| Error::Invalid)?
            else {
                return Err(Error::Invalid);
            };
            if item.symbol_id.is_none() {
                item.symbol_id = Some(
                    serde_json::to_string(&(&owner, module, qualified_name, &item.kind, signature))
                        .map_err(|_| Error::Invalid)?,
                );
            }
            page.items.push(item);
        }
        if page.items.is_empty() && window.start > 0 {
            return Err(Error::Stale);
        }
        page.next_cursor = None;
        Ok(page)
    }
}

#[cfg(windows)]
pub(crate) mod store;
