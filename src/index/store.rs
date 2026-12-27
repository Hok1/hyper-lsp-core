//! File-local opaque facts in the Core-owned SQLite database.
//! The runtime serializes publication with changes in session authority.
use super::{Index, PROJECT_BYTES};
use crate::{Budget, Cancellation, Error, Lease, Result, shared::Analysis};
use rusqlite::{OptionalExtension, ffi, params};
use std::{
    fs::{File, OpenOptions},
    path::Path,
};
#[cfg(test)]
mod interruption;
#[cfg(test)]
thread_local! {
    pub(crate) static WRITES: std::cell::Cell<(usize,u128,u128)> = const { std::cell::Cell::new((0,0,0)) };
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
    domain: [u8; 32],
    exclusive: File,
    reusable: bool,
    _lease: Lease,
    stats: CacheStats,
}

// Windows 10+ CNG pseudo-handle BCRYPT_SHA256_ALG_HANDLE. No provider
// initialization, subprocess, extra Cargo dependency or source buffering.
#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptHash(
        algorithm: *mut std::ffi::c_void,
        secret: *const u8,
        secret_len: u32,
        input: *const u8,
        input_len: u32,
        output: *mut u8,
        output_len: u32,
    ) -> i32;
}
pub(crate) fn digest(input: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    let len = input.len().try_into().map_err(|_| Error::BudgetExceeded)?;
    // SAFETY: the documented pseudo-handle (0x41) has no lifetime to manage.
    // The slices live for this synchronous call and the output is disjoint.
    let status = unsafe {
        BCryptHash(
            0x41usize as *mut _,
            std::ptr::null(),
            0,
            input.as_ptr(),
            len,
            out.as_mut_ptr(),
            32,
        )
    };
    if status < 0 {
        return Err(Error::Unavailable);
    }
    Ok(out)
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

impl Store {
    pub(crate) fn record(&mut self, error: Error) {
        self.stats.last_error = Some(error);
    }
    pub(crate) fn open(
        dir: &Path,
        scope: &str,
        root: &str,
        budget: &Budget,
        disk: u64,
    ) -> Result<Self> {
        let lease = budget.reserve(CONNECTION_BYTES)?;
        if !(512 * 1024..=PROJECT_BYTES).contains(&disk) {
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
        }
        // Establish a durable fence before trusting any persistent facts.
        exclusive
            .set_len(0)
            .and_then(|()| exclusive.sync_all())
            .map_err(|_| Error::Denied)?;
        let mut index = Index::open_inner(dir, &identity, true)?;
        // Leave headroom for a rollback journal. No persistent WAL or mapping.
        index.0.execute_batch(&format!(
            "PRAGMA journal_mode=DELETE; PRAGMA mmap_size=0;
            PRAGMA cache_size=-{PAGE_CACHE_KIB}; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;"
        ))?;
        index.limit_bytes(disk / 3)?;
        index.0.execute_batch(
            "CREATE TABLE IF NOT EXISTS shared_facts_v1(
            uri TEXT NOT NULL, provider TEXT NOT NULL, version INTEGER NOT NULL,
            config TEXT NOT NULL, source BLOB NOT NULL, payload BLOB NOT NULL,
            checksum BLOB NOT NULL, PRIMARY KEY(uri,provider)) WITHOUT ROWID;",
        )?;
        Ok(Self {
            domain: digest(identity.as_bytes())?,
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
        let limit: u64 = db.query_row("PRAGMA max_page_count", [], |r| r.get(0))?;
        Ok(CacheStats {
            database_bytes: size * pages,
            database_limit: size * limit,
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
        rows: impl IntoIterator<Item = (&'a Analysis, &'a str, &'a [u8; 32], &'a [u8])>,
        cancel: &Cancellation,
    ) -> Result<()> {
        #[cfg(test)]
        let start = std::time::Instant::now();
        let mut checked = Vec::new();
        for (id, uri, source, data) in rows {
            if cancel.cancelled() {
                return Err(Error::Cancelled);
            }
            checked.push((id, uri, source, data, self.checksum(id, uri, source, data)?));
        }
        let count = checked.len();
        let tx = self.index.0.transaction()?;
        {
            let mut insert=tx.prepare_cached("INSERT OR REPLACE INTO shared_facts_v1(uri,provider,version,config,source,payload,checksum)
            VALUES(?1,?2,?3,?4,?5,?6,?7)")?;
            for (id, uri, source, data, checksum) in checked {
                if cancel.cancelled() {
                    return Err(Error::Cancelled);
                }
                insert.execute(params![
                    uri,
                    id.provider,
                    id.version,
                    id.config,
                    source.as_slice(),
                    data,
                    checksum.as_slice()
                ])?;
                #[cfg(test)]
                interruption::after_insert();
            }
        }
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        #[cfg(test)]
        let commit = std::time::Instant::now();
        tx.commit()?;
        #[cfg(test)]
        {
            let (n, total, commits) = WRITES.get();
            WRITES.set((
                n + 1,
                total + start.elapsed().as_micros(),
                commits + commit.elapsed().as_micros(),
            ));
        }
        self.stats.writes += count as u64;
        Ok(())
    }
}
