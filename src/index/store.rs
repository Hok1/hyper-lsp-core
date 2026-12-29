//! File-local opaque facts in the Core-owned SQLite database.
//! The runtime serializes publication with changes in session authority.
use super::Index;
use crate::digest::digest;
use crate::shared::BatchStage;
use crate::{Budget, Cancellation, Error, Lease, Result, shared::Analysis};
use rusqlite::{OptionalExtension, ffi, params};
use std::{
    fs::{File, OpenOptions},
    path::Path,
};
#[cfg(test)]
mod interruption;
mod space;

pub(crate) enum Policy {
    Bounded(u64),
    Managed(u64),
}

const PAGE_CACHE_KIB: usize = 256;
const CONNECTION_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub writes: u64,
    pub last_error: Option<Error>,
    pub page_cache_bytes: usize,
    pub reserved_bytes: usize,
    pub database_bytes: u64,
    pub database_limit: u64,
}

pub(crate) struct Store {
    index: Index,
    managed: Option<space::Volume>,
    domain: [u8; 32],
    exclusive: File,
    reusable: bool,
    _lease: Lease,
    stats: CacheStats,
}

impl Drop for Store {
    fn drop(&mut self) {
        // Only orderly shutdown permits a later process to reuse these rows.
        // Failure to mark clean leaves a conservative denial on the next open.
        if self.reusable && !std::thread::panicking() {
            let _ = self
                .exclusive
                .set_len(1)
                .and_then(|()| self.exclusive.sync_all());
        }
    }
}

type SavedRow<'a> = (
    &'a Analysis,
    &'a str,
    &'a [u8; 32],
    &'a [u8],
    Option<&'a [String]>,
    Option<(&'a str, &'a [u8])>,
);
impl Store {
    pub(crate) fn record(&mut self, error: Error) {
        self.stats.last_error = Some(error);
    }
    pub(crate) fn open(
        dir: &Path,
        scope: &str,
        root: &str,
        budget: &Budget,
        policy: Policy,
    ) -> Result<Self> {
        let lease = budget.reserve(CONNECTION_BYTES)?;
        if matches!(policy, Policy::Bounded(n) if n < 512 * 1024) {
            return Err(Error::BudgetExceeded);
        }
        if !dir.is_absolute() {
            return Err(Error::Denied);
        }
        std::fs::create_dir_all(dir).map_err(|_| Error::Unavailable)?;
        // The caller must supply a private application directory. Refuse
        // obvious redirections rather than following cache file links.
        if dir.is_symlink()
            || [
                ".shared-writer.lock",
                ".hyper-v1.lock",
                "index-v1.sqlite",
                "index-v1.sqlite-wal",
                "index-v1.sqlite-shm",
                "index-v1.sqlite-journal",
            ]
            .iter()
            .any(|name| dir.join(name).is_symlink())
        {
            return Err(Error::Denied);
        }
        let marker = dir.join(".shared-writer.lock");

        let exclusive = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(marker)
            .map_err(|_| Error::Unavailable)?;
        exclusive.try_lock().map_err(|_| Error::Conflict)?;
        // A maintenance reader may already hold the directory exclusively.
        // Resolve contention before changing the durable grant marker.
        let directory_lock = Index::lock_directory(dir)?;
        let clean = exclusive.metadata().map_err(|_| Error::Denied)?.len() == 1;
        // A hot rollback journal can make even the read-only schema probe
        // require recovery. Do not turn a fenced grant into a memory fallback.
        if !clean
            && dir
                .join("index-v1.sqlite-journal")
                .try_exists()
                .map_err(|_| Error::Denied)?
        {
            return Err(Error::Denied);
        }
        // Versioned identity prevents opening a legacy workspace as a trusted cache.
        let identity =
            serde_json::to_string(&("shared-v1", scope, root)).map_err(|_| Error::Invalid)?;
        let db = dir.join("index-v1.sqlite");
        if db.try_exists().map_err(|_| Error::Denied)? {
            let probe = rusqlite::Connection::open_with_flags(
                &db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let version: i64 = probe.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if version != 1 {
                return Err(Error::Invalid);
            }
            let owner: String =
                probe.query_row("SELECT workspace FROM metadata", [], |r| r.get(0))?;
            if owner == scope && owner != identity {
                return Err(Error::Invalid);
            }
            if owner != identity || !clean {
                return Err(Error::Denied);
            }
            // A legacy explicitly bounded caller must not fence an intact
            // managed database just because its own allowance is smaller.
            if let Policy::Bounded(limit) = policy
                && db.metadata().map_err(|_| Error::Unavailable)?.len() > limit / 3
            {
                return Err(Error::BudgetExceeded);
            }
        }
        let managed = match policy {
            Policy::Managed(floor) => Some(space::Volume::new(dir, floor)),
            Policy::Bounded(_) => None,
        };
        let _opening = managed.as_ref().map(space::Volume::opening).transpose()?;
        // Establish a durable fence before trusting any persistent facts.
        exclusive
            .set_len(0)
            .and_then(|()| exclusive.sync_all())
            .map_err(|_| Error::Denied)?;
        let mut index = Index::open_inner(dir, &identity, true, directory_lock)?;
        // Leave headroom for a rollback journal. No persistent WAL or mapping.
        index.0.execute_batch(&format!(
            "PRAGMA journal_mode=DELETE; PRAGMA mmap_size=0;
            PRAGMA cache_size=-{PAGE_CACHE_KIB}; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;"
        ))?;
        // Only legacy callers explicitly requesting a fixed directory allowance.
        if let Policy::Bounded(disk) = policy {
            index.limit_bytes(disk / 3)?;
        }
        // A separate primary-key index avoids traversing large payloads
        // during key searches. Never rebuild an existing table on open.
        let layout = if managed.is_some() {
            ""
        } else {
            " WITHOUT ROWID"
        };
        index.0.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS shared_facts_v1(
            uri TEXT NOT NULL, provider TEXT NOT NULL, version INTEGER NOT NULL,
            config TEXT NOT NULL, source BLOB NOT NULL, payload BLOB NOT NULL,
            checksum BLOB NOT NULL, PRIMARY KEY(uri,provider)){layout};"
        ))?;
        Ok(Self {
            domain: digest(identity.as_bytes())?,
            managed,
            index,
            exclusive,
            reusable: true,
            _lease: lease,
            stats: CacheStats::default(),
        })
    }

    pub(crate) fn stats(&self) -> Result<CacheStats> {
        let db = &self.index.0;
        let mut bytes = 0;
        let mut high = 0;
        // SAFETY: the live connection is borrowed under the runtime lock.
        // SQLite writes two ints synchronously without retaining the pointers.
        let rc = unsafe {
            ffi::sqlite3_db_status(
                db.handle(),
                ffi::SQLITE_DBSTATUS_CACHE_USED,
                &mut bytes,
                &mut high,
                0,
            )
        };
        if rc != ffi::SQLITE_OK {
            return Err(Error::Unavailable);
        }
        let size: u64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let pages: u64 = db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let limit = match &self.managed {
            Some(volume) => volume.capacity(pages, size)?,
            None => db.query_row::<u64, _, _>("PRAGMA max_page_count", [], |r| r.get(0))? * size,
        };
        Ok(CacheStats {
            database_bytes: size * pages,
            database_limit: limit,
            page_cache_bytes: bytes.max(0) as usize,
            reserved_bytes: CONNECTION_BYTES,
            ..self.stats.clone()
        })
    }

    pub(crate) fn fence(&mut self) {
        self.reusable = false;
    }
    pub(crate) fn retire(&mut self) -> Result<()> {
        self.reusable = false;
        let _claim = self.admit(0)?;
        let tx = self.index.0.transaction()?;
        tx.execute("DELETE FROM shared_facts_v1", [])?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn forget_files(
        &mut self,
        uris: &[&str],
        inventory: Option<&std::collections::BTreeMap<String, std::sync::Arc<str>>>,
    ) -> Result<()> {
        if uris.is_empty() && inventory.is_none() {
            return Ok(());
        }
        let _claim = self.admit(0)?;
        let tx = self.index.0.transaction()?;
        {
            let mut stmt = tx.prepare("DELETE FROM shared_facts_v1 WHERE uri=?1")?;
            for uri in uris {
                stmt.execute([uri])?;
            }
            // Only an explicit full Rescan authorizes pruning nonresident rows.
            // Never enumerate the database on ordinary Saved or release_saved.
            if let Some(files) = inventory {
                let mut page = tx.prepare(
                    "SELECT DISTINCT uri FROM shared_facts_v1
                    WHERE uri>?1 ORDER BY uri LIMIT 128",
                )?;
                let mut after = String::new();
                loop {
                    let rows = page
                        .query_map([&after], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    if rows.is_empty() {
                        break;
                    }
                    for uri in rows {
                        if !files.contains_key(&uri) {
                            stmt.execute([&uri])?;
                        }
                        after = uri;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn invalidate(&mut self, provider: &str, uris: &[&str]) -> Result<()> {
        let _claim = self.admit(0)?;
        let tx = self.index.0.transaction()?;
        {
            let mut stmt =
                tx.prepare("DELETE FROM shared_facts_v1 WHERE uri=?1 AND provider=?2")?;
            for uri in uris {
                stmt.execute(params![uri, provider])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // Bind payload integrity to every input. Only fixed-size digests are
    // concatenated, so no source or large payload is copied for checksumming.
    fn checksum(
        &self,
        id: &Analysis,
        uri: &str,
        source: &[u8; 32],
        data: &[u8],
    ) -> Result<[u8; 32]> {
        let parts = [
            self.domain,
            digest(uri.as_bytes())?,
            digest(id.provider.as_bytes())?,
            digest(&id.version.to_le_bytes())?,
            digest(id.config.as_bytes())?,
            *source,
            digest(data)?,
        ];
        digest(parts.as_flattened())
    }
    // Size the lease before materializing the BLOB. The subsequent load still
    // checks the bound, current identity, source and payload checksum.
    pub(crate) fn payload_len(
        &self,
        id: &Analysis,
        uri: &str,
        source: &[u8; 32],
    ) -> Result<Option<usize>> {
        Ok(self
            .index
            .0
            .prepare_cached(
                "SELECT length(payload) FROM shared_facts_v1
            WHERE uri=?1 AND provider=?2 AND version=?3 AND config=?4 AND source=?5
            AND length(checksum)=32",
            )?
            .query_row(
                params![uri, id.provider, id.version, id.config, source.as_slice()],
                |r| r.get(0),
            )
            .optional()?)
    }
    fn lookup(
        &self,
        id: &Analysis,
        uri: &str,
        source: &[u8; 32],
        max: usize,
    ) -> Result<Option<Vec<u8>>> {
        let mut stmt = self.index.0.prepare_cached(
            "SELECT payload,checksum FROM shared_facts_v1
            WHERE uri=?1 AND provider=?2 AND version=?3 AND config=?4 AND source=?5
            AND length(payload)<=?6 AND length(checksum)=32",
        )?;
        let row = stmt
            .query_row(
                params![
                    uri,
                    id.provider,
                    id.version,
                    id.config,
                    source.as_slice(),
                    max
                ],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        let Some((payload, checksum)) = row else {
            return Ok(None);
        };
        if self.checksum(id, uri, source, &payload)?.as_slice() != checksum {
            return Err(Error::Invalid);
        }
        Ok(Some(payload))
    }

    // Probe only. Do not evict the interactive working set for a scan.
    pub(crate) fn probe(
        &mut self,
        budget: &Budget,
        id: &Analysis,
        uri: &str,
        source: &[u8; 32],
    ) -> Result<Option<(Vec<u8>, Lease)>> {
        let Some(len) = self.payload_len(id, uri, source)? else {
            self.stats.misses += 1;
            return Ok(None);
        };
        let bytes = len
            .checked_add(std::mem::size_of::<crate::shared::Facts>())
            .ok_or(Error::BudgetExceeded)?;
        let Ok(lease) = budget.reserve_spare(bytes) else {
            return Ok(None);
        };
        Ok(self.load(id, uri, source, len).map(|data| (data, lease)))
    }

    pub(crate) fn load(
        &mut self,
        id: &Analysis,
        uri: &str,
        source: &[u8; 32],
        max: usize,
    ) -> Option<Vec<u8>> {
        match self.lookup(id, uri, source, max) {
            Ok(Some(bytes)) => {
                self.stats.hits += 1;
                return Some(bytes);
            }
            Err(error) => self.stats.last_error = Some(error),
            Ok(None) => {}
        }
        self.stats.misses += 1;
        None
    }

    pub(crate) fn save_rows<'a>(
        &mut self,
        rows: impl IntoIterator<Item = SavedRow<'a>>,
        cancel: &Cancellation,
    ) -> Result<()> {
        self.save_rows_diagnosed(rows, cancel, &mut BatchStage::Prepare)
    }
    pub(crate) fn save_rows_diagnosed<'a>(
        &mut self,
        rows: impl IntoIterator<Item = SavedRow<'a>>,
        cancel: &Cancellation,
        stage: &mut BatchStage,
    ) -> Result<()> {
        let mut checked = Vec::new();
        for (id, uri, source, data, keys, section) in rows {
            if cancel.cancelled() {
                return Err(Error::Cancelled);
            }
            checked.push((
                id,
                uri,
                source,
                data,
                keys,
                section,
                self.checksum(id, uri, source, data)?,
            ));
        }
        let count = checked.len();
        let projected = checked.iter().any(|r| r.4.is_some());
        let sections = checked.iter().any(|r| r.5.is_some());
        let page: u64 = if projected {
            self.index
                .0
                .query_row("PRAGMA page_size", [], |r| r.get(0))?
        } else {
            0
        };
        let growth = checked
            .iter()
            .fold(0u64, |sum, (id, uri, _, data, keys, section, _)| {
                let sum = if let Some((marker, bytes)) = section {
                    let body = bytes.len().saturating_add(marker.len()) as u64;
                    sum.saturating_add(body.saturating_add(page).saturating_mul(4))
                } else {
                    sum
                };
                let sum = keys.unwrap_or_default().iter().fold(sum, |n, k| {
                    // Both WITHOUT ROWID trees contain the key. A long
                    // entry can consume a separate overflow page in each.
                    let entry = (k.len() as u64).saturating_add(64);
                    let local = (page - 12) * 64 / 255 - 23;
                    let spill = if entry > local { page } else { 0 };
                    n.saturating_add(entry.saturating_add(spill).saturating_mul(4))
                });
                // Include overflow pages, key bytes and b-tree splits per insert.
                let bytes = data.len() + uri.len() + id.provider.len() + id.config.len();
                sum.saturating_add((bytes as u64).saturating_mul(2))
                    .saturating_add(256 << 10)
            });
        *stage = BatchStage::DiskAdmission;
        let _claim = self.admit(growth)?;
        *stage = BatchStage::SqliteWrite;
        let tx = self.index.0.transaction()?;
        {
            if projected {
                tx.execute_batch("CREATE TABLE IF NOT EXISTS candidate_doc(
                    id INTEGER PRIMARY KEY, uri TEXT NOT NULL,provider TEXT NOT NULL, UNIQUE(uri,provider));
                    CREATE TABLE IF NOT EXISTS candidate_lookup(
                    segment INTEGER NOT NULL,k TEXT NOT NULL,id INTEGER NOT NULL,PRIMARY KEY(segment,k,id)) WITHOUT ROWID;
                    CREATE INDEX IF NOT EXISTS by_doc ON candidate_lookup(id);
                    CREATE TABLE IF NOT EXISTS candidate_check(id INTEGER PRIMARY KEY, seal BLOB NOT NULL);
                    CREATE TRIGGER IF NOT EXISTS expire_seal AFTER DELETE ON candidate_doc BEGIN
                    DELETE FROM candidate_check WHERE id=OLD.id; END;
                    CREATE TRIGGER IF NOT EXISTS expire_before_write BEFORE INSERT ON shared_facts_v1 BEGIN
                    DELETE FROM candidate_lookup WHERE id=(SELECT id FROM candidate_doc WHERE uri=NEW.uri AND provider=NEW.provider);
                    DELETE FROM candidate_doc WHERE uri=NEW.uri AND provider=NEW.provider; END;
                    CREATE TRIGGER IF NOT EXISTS expire_after_delete AFTER DELETE ON shared_facts_v1 BEGIN
                    DELETE FROM candidate_lookup WHERE id=(SELECT id FROM candidate_doc WHERE uri=OLD.uri AND provider=OLD.provider);
                    DELETE FROM candidate_doc WHERE uri=OLD.uri AND provider=OLD.provider; END;")?;
            }
            if sections {
                tx.execute_batch("CREATE TABLE IF NOT EXISTS candidate_section(
                  id INTEGER PRIMARY KEY, marker TEXT NOT NULL, body BLOB NOT NULL, checksum BLOB NOT NULL);
                  CREATE TRIGGER IF NOT EXISTS expire_section AFTER DELETE ON candidate_doc BEGIN
                  DELETE FROM candidate_section WHERE id=OLD.id; END;")?;
            }
            let mut insert=tx.prepare_cached("INSERT OR REPLACE INTO shared_facts_v1(uri,provider,version,config,source,payload,checksum)
            VALUES(?1,?2,?3,?4,?5,?6,?7)")?;
            for (id, uri, source, data, keys, section, checksum) in checked {
                if cancel.cancelled() {
                    return Err(Error::Cancelled);
                }
                require_insert(insert.execute(params![
                    uri,
                    id.provider,
                    id.version,
                    id.config,
                    source.as_slice(),
                    data,
                    checksum.as_slice()
                ])?)?;
                if let Some(keys) = keys {
                    require_insert(
                        tx.prepare_cached("INSERT INTO candidate_doc(uri,provider) VALUES(?,?)")?
                            .execute(params![uri, id.provider])?,
                    )?;
                    let doc = tx.last_insert_rowid();
                    let mut key=tx.prepare_cached("INSERT INTO candidate_lookup(segment,k,id) VALUES(?2/32,?1,?2) ON CONFLICT(segment,k,id) DO NOTHING")?;
                    let mut seal = candidate_binding(&self.domain, id, uri, source, &checksum)?;
                    for k in keys {
                        if cancel.cancelled() {
                            return Err(Error::Cancelled);
                        }
                        require_insert(key.execute(params![k, doc])?)?;
                        seal = extend_projection(seal, k)?;
                    }
                    require_insert(
                        tx.prepare_cached("INSERT INTO candidate_check(id,seal) VALUES(?,?)")?
                            .execute(params![doc, seal.as_slice()])?,
                    )?;
                    if let Some((marker, body)) = section {
                        let hash = section_digest(&seal, source, marker, body)?;
                        let mut insert_section=tx.prepare_cached(
                            "INSERT INTO candidate_section(id,marker,body,checksum) VALUES(?,?,?,?)")?;
                        require_insert(insert_section.execute(params![
                            doc,
                            marker,
                            body,
                            hash.as_slice()
                        ])?)?;
                    }
                }
                #[cfg(test)]
                interruption::after_insert();
            }
        }
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        tx.commit()?;
        self.stats.writes += count as u64;
        Ok(())
    }
}

// Coverage is valid only while the same durable rows exist. Invalidations
// advance the session revision; other writers can also replace a projected row.
impl Store {
    pub(crate) fn data_version(&self) -> Result<i64> {
        Ok(self
            .index
            .0
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |r| r.get(0))?)
    }
    pub(crate) fn sections_available(&self) -> Result<bool> {
        Ok(self.index.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
             WHERE type='table' AND name='candidate_section')",
            [],
            |row| row.get(0),
        )?)
    }
    // No join to the full payload. The verified candidate seal already binds
    // domain, analysis, URI, saved digest, payload checksum and all keys.
    pub(crate) fn read_section(
        &self,
        budget: &Budget,
        provider: &str,
        uri: &str,
        source: &[u8; 32],
        marker: &str,
    ) -> Result<Option<(Vec<u8>, Lease)>> {
        let conn = &self.index.0;
        let row = conn
            .prepare_cached(
                "SELECT d.id,length(s.body) FROM candidate_doc d JOIN candidate_section s USING(id)
             WHERE d.uri=? AND d.provider=? AND s.marker=? AND typeof(s.body)='blob'",
            )?
            .query_row(params![uri, provider, marker], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, usize>(1)?))
            })
            .optional()?;
        let Some((doc, n)) = row else { return Ok(None) };
        let lease = budget.reserve_spare(n)?;
        let row = conn.prepare_cached(
            "SELECT c.seal,s.body,s.checksum FROM candidate_section s JOIN candidate_check c USING(id)
             WHERE s.id=? AND s.marker=? AND typeof(s.body)='blob' AND length(s.body)=?
             AND length(c.seal)=32 AND length(s.checksum)=32",
        )?.query_row(params![doc,marker,n],|r|Ok((
            r.get::<_,[u8;32]>(0)?,r.get::<_,Vec<u8>>(1)?,r.get::<_,[u8;32]>(2)?
        ))).optional()?;
        let Some((seal, bytes, expected)) = row else {
            return Ok(None);
        };
        if section_digest(&seal, source, marker, &bytes)? != expected {
            return Ok(None);
        }
        Ok(Some((bytes, lease)))
    }
    pub(crate) fn projections_available(&self) -> Result<bool> {
        Ok(self.index.0.query_row("SELECT count(*)=3 FROM sqlite_master WHERE type='table' AND name IN ('candidate_doc','candidate_lookup','candidate_check')",[],|r|r.get(0))?)
    }
    pub(crate) fn projected_document(
        &self,
        id: &Analysis,
        uri: &str,
        source: &[u8; 32],
        cancel: &Cancellation,
    ) -> Result<Option<u64>> {
        let row=self.index.0.prepare_cached("SELECT d.id,f.checksum,c.seal FROM candidate_doc d JOIN shared_facts_v1 f USING(uri,provider) JOIN candidate_check c ON c.id=d.id
            WHERE d.uri=? AND d.provider=? AND f.version=? AND f.config=? AND f.source=? AND length(f.checksum)=32 AND length(c.seal)=32")?
            .query_row(params![uri,id.provider,id.version,id.config,source.as_slice()],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,[u8;32]>(1)?,r.get::<_,[u8;32]>(2)?))).optional()?;
        let Some((doc, checksum, expected)) = row else {
            return Ok(None);
        };
        let binding = candidate_binding(&self.domain, id, uri, source, &checksum)?;
        let actual = projection_digest(&self.index.0, doc, binding, cancel)?;
        Ok((actual == expected && doc > 0).then_some(doc as u64))
    }
    // BINARY order puts all marker:name keys in [marker:, marker;).
    // Borrow each name from SQLite. No facts or sections are decoded here.
    pub(crate) fn matching_names(
        &self,
        segment: u64,
        marker: &str,
        terms: &[String],
        cancel: &Cancellation,
    ) -> Result<u32> {
        let mut stmt=self.index.0.prepare_cached(
            "SELECT k,id FROM candidate_lookup WHERE segment=?1 AND k >= (?2 || ':') AND k < (?2 || ';')"
        )?;
        let mut rows = stmt.query(params![segment, marker])?;
        let mut mask = 0;
        while let Some(row) = rows.next()? {
            if cancel.cancelled() {
                return Err(Error::Cancelled);
            }
            let key = row.get_ref(0)?.as_str().map_err(|_| Error::Invalid)?;
            let name = key
                .strip_prefix(marker)
                .and_then(|v| v.strip_prefix(':'))
                .ok_or(Error::Invalid)?;
            if terms.iter().any(|term| name.contains(term)) {
                let id = row.get::<_, u64>(1)?;
                if id / u64::from(u32::BITS) != segment {
                    return Err(Error::Invalid);
                }
                mask |= 1u32 << (id % u64::from(u32::BITS));
            }
        }
        Ok(mask)
    }
    pub(crate) fn matching_documents(
        &self,
        segment: u64,
        keys: &[String],
        cancel: &Cancellation,
    ) -> Result<u32> {
        let mut mask = 0;
        let mut stmt = self
            .index
            .0
            .prepare_cached("SELECT id FROM candidate_lookup WHERE segment=? AND k=?")?;
        for key in keys {
            if cancel.cancelled() {
                return Err(Error::Cancelled);
            }
            for row in stmt.query_map(params![segment, key], |r| r.get::<_, u64>(0))? {
                let id = row?;
                if id / 32 != segment {
                    return Err(Error::Invalid);
                }
                mask |= 1u32 << (id % 32);
            }
        }
        Ok(mask)
    }
    pub(crate) fn candidate_uri(&self, doc: u64, provider: &str) -> Result<String> {
        Ok(self
            .index
            .0
            .prepare_cached("SELECT uri FROM candidate_doc WHERE id=? AND provider=?")?
            .query_row(params![doc, provider], |r| r.get(0))?)
    }
}

// Recompute the exact ordered key set at calibration, not during each query.
// Include the saved identity as well as the payload checksum. A #37 row
// without a seal must stay in the unconditional set.
fn section_digest(
    seal: &[u8; 32],
    source: &[u8; 32],
    marker: &str,
    body: &[u8],
) -> Result<[u8; 32]> {
    digest([*seal, *source, digest(marker.as_bytes())?, digest(body)?].as_flattened())
}
fn candidate_binding(
    domain: &[u8; 32],
    id: &Analysis,
    uri: &str,
    source: &[u8; 32],
    checksum: &[u8; 32],
) -> Result<[u8; 32]> {
    digest(
        [
            *domain,
            digest(uri.as_bytes())?,
            digest(id.provider.as_bytes())?,
            digest(&id.version.to_le_bytes())?,
            digest(id.config.as_bytes())?,
            *source,
            *checksum,
        ]
        .as_flattened(),
    )
}
fn projection_digest(
    db: &rusqlite::Connection,
    doc: i64,
    mut hash: [u8; 32],
    cancel: &Cancellation,
) -> Result<[u8; 32]> {
    let mut stmt =
        db.prepare_cached("SELECT segment,k FROM candidate_lookup WHERE id=? ORDER BY segment,k")?;
    let mut keys = stmt.query([doc])?;
    while let Some(row) = keys.next()? {
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        if row.get::<_, i64>(0)? != doc / i64::from(u32::BITS) {
            return Err(Error::Invalid);
        }
        let key = row.get_ref(1)?.as_str().map_err(|_| Error::Invalid)?;
        hash = extend_projection(hash, key)?;
    }
    Ok(hash)
}

fn extend_projection(hash: [u8; 32], key: &str) -> Result<[u8; 32]> {
    digest([hash, digest(key.as_bytes())?].as_flattened())
}

fn require_insert(changes: usize) -> Result<()> {
    if changes != 1 {
        return Err(Error::Invalid);
    }
    Ok(())
}
