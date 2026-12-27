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
        if snap.revision != h.revision {
            return Err(Error::Stale);
        }
        if let Some(old) = self.rows.iter().find(|p| p.uri == uri) {
            let now = h.read(&session.id, uri)?;
            if snap.version != now.version
                || snap.text != now.text
                || source_digest(now.text.as_bytes())? != old.source
            {
                return Err(Error::Stale);
            }
            h.check(&session.id)?;
            if self.c.cancelled() {
                return Err(Error::Cancelled);
            }
            self.failed = false;
            return Ok(old.facts.clone());
        }
        let mut source = None;
        let pair = match session.view(&self.id, uri) {
            Err(Error::Missing) => h.transient(&self.id, uri, self.c, false, Some(&mut source))?,
            Ok(_) => h.read_with_facts(&session.id, &self.id, uri, self.c)?,
            Err(e) => return Err(e),
        };
        if snap.version != pair.snapshot.version || snap.text != pair.snapshot.text {
            return Err(Error::Stale);
        }
        drop(pair.snapshot);
        drop(pair._source);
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
        Ok(pair.facts)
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
            let mut state = session.rt.state.lock().unwrap();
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
            store.save_rows(rows, self.c)?;
        }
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
