//! Test-only shadow SDK. No code from here is compiled into the released Core.
use super::*;
use std::{cell::Cell, time::Instant};
thread_local! {
    pub static AFTER_INSERT: Cell<Option<Box<dyn FnOnce()>>> = const {Cell::new(None)};
    pub static WIDTH: Cell<usize> = const {Cell::new(0)};
    pub static STOP: Cell<usize> = const {Cell::new(0)};
    static METRICS: Cell<[u64;8]> = const {Cell::new([0;8])};
}
pub fn take() -> [u64; 8] {
    METRICS.replace([0; 8])
}
pub struct Tick(usize, Instant);
impl Tick {
    pub fn new(i: usize) -> Self {
        Self(i, Instant::now())
    }
}
impl Drop for Tick {
    fn drop(&mut self) {
        let mut a = METRICS.get();
        a[self.0] += self.1.elapsed().as_nanos() as u64;
        if self.0 == 0 {
            a[7] += 1;
        }
        METRICS.set(a)
    }
}
/// Only the temporary SDK used for this experiment implements this seam.
/// A successful guard must keep both membership and immutable inputs valid
/// through release. Mutators must use the same authority, in the same order.
pub trait Authority: Send + Sync {
    fn pin(&self, uris: &[&str]) -> Result<Box<dyn Pinned + '_>>;
}
pub trait Pinned {}
impl<T> Pinned for T {}
pub static MAX_HOLD_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
struct Pending {
    uri: String,
    source: [u8; 32],
    facts: Arc<Facts>,
    _key: Lease,
}
pub struct Batch<'a> {
    bound: &'a BoundFiles,
    id: Analysis,
    c: &'a Cancellation,
    width: usize,
    rows: Vec<Pending>,
    _meta: Lease,
    failed: bool,
}
impl<'a> Batch<'a> {
    pub(super) fn start(
        bound: &'a BoundFiles,
        id: &Analysis,
        s: &str,
        revision: u64,
        c: &'a Cancellation,
        width: usize,
    ) -> Result<Self> {
        if !(1..=32).contains(&width) {
            return Err(Error::Invalid);
        }
        bound.check(s)?;
        if bound.files.authority().is_none() {
            return Err(Error::Unavailable);
        }
        if bound.revision != revision {
            return Err(Error::Stale);
        }
        {
            let state = bound.session.rt.state.lock().unwrap();
            bound.validate(&state, c)?;
            if state.store.is_none() {
                return Err(Error::Unavailable);
            }
            if !state
                .analyzers
                .get(&id.provider)
                .is_some_and(|a| a.id == *id)
            {
                return Err(Error::Denied);
            }
        }
        let lease = bound.reserve(
            size_of::<Self>() + width * size_of::<Pending>() + id.provider.len() + id.config.len(),
        )?;
        Ok(Self {
            bound,
            id: id.clone(),
            c,
            width,
            rows: Vec::with_capacity(width),
            _meta: lease,
            failed: false,
        })
    }
    pub fn read(&mut self, uri: &str, snap: &crate::Snapshot) -> Result<Arc<Facts>> {
        Ok(self.joint(uri, Some(snap))?.facts)
    }
    pub fn joint(
        &mut self,
        uri: &str,
        expected: Option<&crate::Snapshot>,
    ) -> Result<AnalyzedSnapshot> {
        if self.failed {
            return Err(Error::Unavailable);
        }
        self.failed = true;
        let h = self.bound;
        let session = &h.session;
        h.check(&session.id)?;
        if self.c.cancelled() {
            return Err(Error::Cancelled);
        }
        if expected.is_some_and(|snap| snap.revision != h.revision) {
            return Err(Error::Stale);
        }
        if let Some(old) = self.rows.iter().find(|p| p.uri == uri) {
            let now = h.read(&session.id, uri)?;
            if expected.is_some_and(|snap| snap.version != now.version || snap.text != now.text)
                || source_digest(now.text.as_bytes())? != old.source
            {
                return Err(Error::Stale);
            }
            h.check(&session.id)?;
            if self.c.cancelled() {
                return Err(Error::Cancelled);
            }
            let lease = h.reserve(now.text.len())?;
            self.failed = false;
            return Ok(AnalyzedSnapshot {
                snapshot: now,
                facts: old.facts.clone(),
                _source: Some(lease),
            });
        }
        let mut source = None;
        let pair = match session.view(&self.id, uri) {
            Err(Error::Missing) => h.transient(&self.id, uri, self.c, false, Some(&mut source))?,
            Ok(_) => h.read_with_facts(&session.id, &self.id, uri, self.c)?,
            Err(e) => return Err(e),
        };
        if expected.is_some_and(|snap| {
            snap.version != pair.snapshot.version || snap.text != pair.snapshot.text
        }) {
            return Err(Error::Stale);
        }
        if let Some(source) = source {
            let lease = h.reserve(uri.len())?;
            self.rows.push(Pending {
                uri: uri.into(),
                source,
                facts: pair.facts.clone(),
                _key: lease,
            });
            if self.rows.len() == self.width {
                self.flush()?;
            }
        }
        h.check(&session.id)?;
        if self.c.cancelled() {
            return Err(Error::Cancelled);
        }
        self.failed = false;
        Ok(pair)
    }
    fn flush(&mut self) -> Result<()> {
        let h = self.bound;
        let session = &h.session;
        h.check(&session.id)?;
        if self.c.cancelled() {
            return Err(Error::Cancelled);
        }
        if self.rows.is_empty() {
            return Ok(());
        }
        let _workspace = h.reserve(
            self.rows.len()
                * (size_of::<&str>()
                    + size_of::<(&Analysis, &str, &[u8; 32], &[u8], [u8; 32])>() * 2
                    + size_of::<std::fs::File>()),
        )?;
        let uris: Vec<&str> = self.rows.iter().map(|row| row.uri.as_str()).collect();
        let start = Instant::now();
        let guard = h.files.authority().ok_or(Error::Denied)?.pin(&uris)?;
        {
            let _timer = Tick::new(4);
            for row in &self.rows {
                if self.c.cancelled() {
                    return Err(Error::Cancelled);
                }
                let snap = h.read(&session.id, &row.uri)?;
                let _charge = h.reserve(snap.text.len())?;
                if snap.version != 1 || source_digest(snap.text.as_bytes())? != row.source {
                    return Err(Error::Stale);
                }
            }
        }
        h.check(&session.id)?;
        {
            let mut state = session.rt.state.try_lock().map_err(|_| Error::Conflict)?;
            h.validate(&state, self.c)?;
            if !state
                .analyzers
                .get(&self.id.provider)
                .is_some_and(|a| a.id == self.id)
            {
                return Err(Error::Stale);
            }
            let store = state.store.as_mut().ok_or(Error::Unavailable)?;
            let rows = self
                .rows
                .iter()
                .map(|p| (&self.id, p.uri.as_str(), &p.source, p.facts.as_slice()));
            if let Err(e) = store.save_rows(rows, self.c) {
                if e != Error::Cancelled {
                    store.record(e.clone());
                }
                return Err(e);
            }
        }
        drop(guard);
        MAX_HOLD_US.fetch_max(
            start.elapsed().as_micros() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        self.rows.clear();
        h.check(&session.id)?;
        if self.c.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        if self.failed {
            return Err(Error::Unavailable);
        }
        self.flush()
    }
}
