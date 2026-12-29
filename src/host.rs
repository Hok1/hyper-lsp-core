use super::*;
use std::{collections::BTreeMap, sync::RwLock};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Denied,
    Missing,
    Stale,
    Conflict,
    BudgetExceeded,
    Cancelled,
    Invalid,
    Unavailable,
}
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub text: Arc<str>,
    pub version: i64,
    pub revision: u64,
}
#[derive(Clone, Debug)]
pub enum Change {
    Deleted {
        uri: String,
    },
    Renamed {
        old: String,
        uri: String,
    },
    Rescan {
        files: BTreeMap<String, Arc<str>>,
    },
    Edit {
        session: String,
        document: Document,
        text: Arc<str>,
    },
    Saved {
        uri: String,
        text: Arc<str>,
    },
    Close {
        session: String,
        uri: String,
    },
}
#[derive(Clone, Debug)]
pub struct Applied {
    pub revision: u64,
    pub pending: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Fact {
    File {
        digest: String,
        complete: bool,
    },
    Symbol {
        item: Item,
        qualified_name: String,
        module: String,
        signature: String,
    },
    Edge {
        source: String,
        target: String,
        relation: String,
        range: Range,
    },
    Route(Route),
    Extension {
        provider: String,
        key: String,
        value: Vec<u8>,
    },
}
pub struct Replacement {
    pub uri: String,
    pub facts: Vec<Fact>,
}
pub struct Budget {
    pub(crate) peers: crate::shared::CachePeers,
    capacity: usize,
    peak: std::sync::atomic::AtomicUsize,
    denials: std::sync::atomic::AtomicUsize,
    available: Arc<std::sync::atomic::AtomicUsize>,
}
pub struct Lease {
    budget: Arc<std::sync::atomic::AtomicUsize>,
    bytes: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionFailure {
    Busy,
    ExceedsCapacity,
}
impl Budget {
    /// Reserve real bytes, including normal peer eviction. Busy is retryable.
    /// ExceedsCapacity describes this request only, never an entire file.
    pub fn admit(&self, bytes: usize) -> std::result::Result<Lease, AdmissionFailure> {
        self.reserve(bytes).map_err(|_| {
            if bytes > self.capacity {
                AdmissionFailure::ExceedsCapacity
            } else {
                AdmissionFailure::Busy
            }
        })
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }
    /// Explicit reservations only. Excludes process overhead and external allocators.
    pub fn in_use(&self) -> usize {
        self.capacity - self.available.load(Ordering::Acquire)
    }
    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::Acquire)
    }
    pub fn denials(&self) -> usize {
        self.denials.load(Ordering::Acquire)
    }
    pub fn new(bytes: usize) -> Self {
        Self {
            peers: Default::default(),
            capacity: bytes,
            peak: 0.into(),
            denials: 0.into(),
            available: Arc::new(bytes.into()),
        }
    }
    pub fn reserve(&self, bytes: usize) -> Result<Lease> {
        self.allocate(bytes, true)
    }
    // Optional cache growth and the eviction loop must not initiate reclamation.
    pub(crate) fn reserve_spare(&self, bytes: usize) -> Result<Lease> {
        self.allocate(bytes, false)
    }
    fn allocate(&self, bytes: usize, reclaim: bool) -> Result<Lease> {
        let mut left = self.available.load(Ordering::Acquire);
        loop {
            let Some(next) = left.checked_sub(bytes) else {
                // Host source buffers and new SQLite connections share this
                // budget too. Never wait for a busy workspace or evict on an
                // impossible request.
                if reclaim
                    && bytes <= self.capacity
                    && let Ok(lease) = self.peers.reclaim(self, bytes)
                {
                    return Ok(lease);
                }
                self.denials.fetch_add(1, Ordering::Relaxed);
                return Err(Error::BudgetExceeded);
            };
            match self.available.compare_exchange_weak(
                left,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.peak.fetch_max(self.capacity - next, Ordering::Release);
                    break;
                }
                Err(actual) => left = actual,
            }
        }
        Ok(Lease {
            budget: self.available.clone(),
            bytes,
        })
    }
}
impl Lease {
    pub(crate) fn reduce_to(&mut self, bytes: usize) -> Result<()> {
        let released = self.bytes.checked_sub(bytes).ok_or(Error::BudgetExceeded)?;
        self.bytes = bytes;
        self.budget.fetch_add(released, Ordering::Release);
        Ok(())
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.budget.fetch_add(self.bytes, Ordering::Release);
    }
}
pub trait HostServices: Send + Sync {
    /// Like prepare_partition, also verify the sealed independent section on
    /// every member. No implied completeness for old rows without sections.
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_section(
        &self,
        _session: &str,
        _analysis: &crate::shared::Analysis,
        _marker: &str,
        _c: &Cancellation,
        _role: &mut crate::shared::ProjectionClassifier<'_>,
    ) -> Result<Option<crate::shared::CandidateScope>> {
        Ok(None)
    }
    /// Consume a plan from prepare_section. Saved borrows only section bytes.
    #[cfg(all(windows, feature = "sqlite"))]
    fn next_section(
        &self,
        _scope: &crate::shared::CandidateScope,
        _plan: &mut crate::shared::ProjectionPlan,
        _c: &Cancellation,
        _visit: &mut dyn FnMut(&str, crate::shared::Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        Err(Error::Unavailable)
    }
    /// Calibrate a single producer in a mixed inventory. Every path, including
    /// context, must have a trusted authorized digest. Unknown precludes proof.
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_partition(
        &self,
        _session: &str,
        _analysis: &crate::shared::Analysis,
        _marker: &str,
        _c: &Cancellation,
        _role: &mut crate::shared::ProjectionClassifier<'_>,
    ) -> Result<Option<crate::shared::CandidateScope>> {
        Ok(None)
    }
    /// Match normalized substrings (union in proven_keys) against complete
    /// names in a verified section. Reserve marker names/v1/<id> without
    /// colons and emit marker:name for every folded declaration name. Change
    /// Analysis when adopting the scheme. Verify each hit in next_section,
    /// including all drafts and overloads. None requires full resolution.
    #[cfg(all(windows, feature = "sqlite"))]
    fn plan_names(
        &self,
        _scope: &crate::shared::CandidateScope,
        _marker: &str,
        _query: crate::shared::CandidateQuery<'_>,
        _c: &Cancellation,
    ) -> Result<Option<crate::shared::ProjectionPlan>> {
        Ok(None)
    }
    /// Freeze URI order for one query. None requires full resolution.
    #[cfg(all(windows, feature = "sqlite"))]
    fn plan_projection(
        &self,
        _scope: &crate::shared::CandidateScope,
        _marker: &str,
        _query: crate::shared::CandidateQuery<'_>,
        _c: &Cancellation,
    ) -> Result<Option<crate::shared::ProjectionPlan>> {
        Ok(None)
    }
    /// True delivers one file, false means exhausted. Drop all pending output
    /// on error. Never resume under another request, scope or binding.
    #[cfg(all(windows, feature = "sqlite"))]
    fn next_projected(
        &self,
        _scope: &crate::shared::CandidateScope,
        _plan: &mut crate::shared::ProjectionPlan,
        _c: &Cancellation,
        _visit: &mut dyn FnMut(&str, crate::shared::Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        Err(Error::Unavailable)
    }
    /// Verify a clean trusted inventory and a versioned provider completeness
    /// marker on every sealed file. None requires normal authorized resolution.
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_projection(
        &self,
        _session: &str,
        _analysis: &crate::shared::Analysis,
        _marker: &str,
        _c: &Cancellation,
    ) -> Result<Option<crate::shared::CandidateScope>> {
        Ok(None)
    }
    /// Borrow one authorized saved payload at a time. Resolve Draft via the
    /// current session. Discard all staged output on false or any error.
    #[cfg(all(windows, feature = "sqlite"))]
    fn visit_projected(
        &self,
        _scope: &crate::shared::CandidateScope,
        _marker: &str,
        _query: crate::shared::CandidateQuery<'_>,
        _c: &Cancellation,
        _visit: &mut dyn FnMut(&str, crate::shared::Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        Ok(false)
    }
    /// Calibrate a provider once at readiness. None means full traversal required.
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_candidates(
        &self,
        _session: &str,
        _analysis: &crate::shared::Analysis,
        _c: &Cancellation,
    ) -> Result<Option<crate::shared::CandidateScope>> {
        Ok(None)
    }
    /// Reuse a clean saved proof after session-only edits. None requires
    /// full resolution. Always recompute language dependencies and pending state.
    #[cfg(all(windows, feature = "sqlite"))]
    fn rebind_candidates(
        &self,
        _session: &str,
        _previous: &crate::shared::CandidateScope,
        _cancel: &Cancellation,
    ) -> Result<Option<crate::shared::CandidateScope>> {
        Ok(None)
    }
    /// False means use full traversal. Discard all output on any error.
    #[cfg(all(windows, feature = "sqlite"))]
    fn visit_candidates(
        &self,
        _scope: &crate::shared::CandidateScope,
        _query: crate::shared::CandidateQuery<'_>,
        _c: &Cancellation,
        _visit: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        Ok(false)
    }
    fn reserve(&self, bytes: usize) -> Result<Lease>;
    fn read_dependency(&self, _uri: &str) -> Result<Arc<str>> {
        Err(Error::Denied)
    }
    fn submit(
        &self,
        _revision: u64,
        _changes: &[Replacement],
        _cancel: &Cancellation,
    ) -> Result<u64> {
        Err(Error::Unavailable)
    }
    fn progress(&self, _done: u64, _total: u64) {}
    fn log(&self, _message: &str) {}
    fn list(&self) -> Vec<String>;
    /// One authorized read and an optional verified persistent hit. Never extract
    /// or publish on a miss. Older hosts may not offer this optimization.
    fn read_cached_facts(
        &self,
        _session: &str,
        _analysis: &crate::shared::Analysis,
        _uri: &str,
        _cancel: &Cancellation,
    ) -> Result<crate::shared::CachedSnapshot> {
        Err(Error::Unavailable)
    }
    /// Optional joint read. Never synthesize this from two independent reads.
    fn read_with_facts(
        &self,
        _session: &str,
        _analysis: &crate::shared::Analysis,
        _uri: &str,
        _cancel: &Cancellation,
    ) -> Result<crate::shared::AnalyzedSnapshot> {
        Err(Error::Unavailable)
    }
    /// Obtain leased, file-local facts through a trusted manifest binding.
    /// Success gives a query result, not a durability receipt.
    fn file_facts(
        &self,
        _session: &str,
        _analysis: &crate::shared::Analysis,
        _uri: &str,
        _cancel: &Cancellation,
    ) -> Result<Arc<crate::shared::Facts>> {
        Err(Error::Unavailable)
    }
    /// Whether a complete manifest was explicitly bound, independent of its
    /// health. Forward this together with visit_files in host decorators.
    /// Never substitute list() for a failed bound traversal.
    fn has_manifest(&self) -> bool {
        false
    }
    /// Complete authorized manifest at one revision. Discard all results on error.
    fn visit_files(
        &self,
        _session: &str,
        _revision: u64,
        _cancel: &Cancellation,
        _visit: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        Err(Error::Unavailable)
    }
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<Applied>>;
    fn read(&self, session: &str, uri: &str) -> Result<Snapshot>;
    fn revision(&self) -> u64;
    fn apply(&self, changes: &[Change]) -> Result<Applied>;
    fn release(&self, session: Option<&str>);
}
pub struct Handle {
    pub workspace: String,
    pub host: Arc<dyn HostServices>,
}
impl Handle {
    pub(crate) fn matches_revision(&self, expected: u64) -> bool {
        // Detached sessions and expired manifest bindings report MAX.
        // A request created after expiry can carry that same sentinel.
        expected != u64::MAX && self.revision() == expected
    }
}
impl std::ops::Deref for Handle {
    type Target = dyn HostServices;
    fn deref(&self) -> &Self::Target {
        self.host.as_ref()
    }
}
#[cfg(feature = "sqlite")]
struct Indexed {
    db: index::Index,
    // One opaque scope per paging session, never per request, row or page.
    scopes: BTreeMap<String, u64>,
}
#[derive(Default)]
struct State {
    #[cfg(feature = "sqlite")]
    index: Option<std::sync::Mutex<Indexed>>,
    listeners: Vec<std::sync::mpsc::SyncSender<Applied>>,
    revision: u64,
    base: BTreeMap<String, Arc<str>>,
    overlays: BTreeMap<(String, String), (i64, Arc<str>)>,
}
pub struct MemoryHost {
    dependencies: BTreeMap<String, Arc<str>>,
    budget: Budget,
    root: String,
    state: RwLock<State>,
}
impl MemoryHost {
    #[cfg(feature = "sqlite")]
    pub fn indexed(
        root: &str,
        bytes: usize,
        base: BTreeMap<String, Arc<str>>,
        db: index::Index,
    ) -> Result<Self> {
        let revision = db.snapshot()?.revision;
        let mut host = Self::new(root, bytes, revision, base);
        host.state.get_mut().unwrap().index = Some(std::sync::Mutex::new(Indexed {
            db,
            scopes: BTreeMap::new(),
        }));
        Ok(host)
    }
    /// Inject only trusted, explicitly authorized external snapshots.
    pub fn with_dependencies(mut self, mut grants: BTreeMap<String, Arc<str>>) -> Self {
        grants.retain(|key, _| !key.starts_with(&self.root));
        self.dependencies = grants;
        self
    }
    #[cfg(all(windows, feature = "sqlite"))]
    pub(crate) fn draft_paths(
        &self,
        session: &str,
        budget: &Budget,
        c: &Cancellation,
    ) -> Result<Vec<(String, Lease)>> {
        let state = self.state.read().unwrap();
        let mut out = Vec::new();
        for ((owner, uri), _) in state.overlays.range((session.to_owned(), String::new())..) {
            if owner != session {
                break;
            }
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            self.check(uri)?;
            let lease =
                budget.reserve_spare(uri.len() + std::mem::size_of::<(String, Lease)>() * 4)?;
            out.push((uri.clone(), lease));
        }
        Ok(out)
    }
    /// Shared sessions also see their own unsaved files. Keep the legacy
    /// HostServices inventory base-only and take one snapshot of both maps.
    pub(crate) fn list_for_session(&self, session: &str) -> Vec<String> {
        let state = self.state.read().unwrap();
        let mut visible: Vec<_> = state
            .base
            .keys()
            .filter(|uri| self.check(uri).is_ok())
            .cloned()
            .collect();
        let base_len = visible.len();
        for ((owner, uri), _) in state.overlays.range((session.to_owned(), String::new())..) {
            if owner != session {
                break;
            }
            if !state.base.contains_key(uri) && self.check(uri).is_ok() {
                visible.push(uri.clone());
            }
        }
        if visible.len() != base_len {
            visible.sort_unstable();
        }
        visible
    }
    // Only called with the shared runtime's writer lock held. No backing
    // Index on this MemoryHost: the runtime owns the durable store separately.
    pub(crate) fn release_saved(&self, uris: &[&str], cancel: &Cancellation) -> Result<usize> {
        let mut state = self.state.write().unwrap();
        let mut batch = std::collections::BTreeSet::new();
        let mut bytes = 0usize;
        for &uri in uris {
            if cancel.cancelled() {
                return Err(Error::Cancelled);
            }
            self.check(uri)?;
            if !batch.insert(uri) {
                return Err(Error::Invalid);
            }
            let text = state.base.get_mut(uri).ok_or(Error::Missing)?;
            // Exclusive Arc ownership rules out both in-flight analysis and
            // snapshots retained by another session or the input producer.
            let text = Arc::get_mut(text).ok_or(Error::Conflict)?;
            bytes = bytes.checked_add(text.len()).ok_or(Error::BudgetExceeded)?;
        }
        if state
            .overlays
            .keys()
            .any(|(_, uri)| batch.contains(uri.as_str()))
        {
            return Err(Error::Conflict);
        }
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        state.revision = state.revision.checked_add(1).ok_or(Error::Invalid)?;
        for uri in batch {
            state.base.remove(uri);
        }
        Ok(bytes)
    }

    pub(crate) fn has_overlay(&self, session: &str, uri: &str) -> bool {
        self.state
            .read()
            .unwrap()
            .overlays
            .contains_key(&(session.into(), uri.into()))
    }
    pub(crate) fn check(&self, uri: &str) -> Result<()> {
        let path = uri.strip_prefix(&self.root).ok_or(Error::Denied)?;
        let lower = path.to_ascii_lowercase();
        if !self.root.ends_with('/')
            || path.contains(['\\', '?', '#', ':', ' ', '\0'])
            || path.split('/').any(|s| matches!(s, "" | "." | ".."))
            || ["%2e", "%2f", "%5c", "%00", "%25", "%3a"]
                .iter()
                .any(|x| lower.contains(x))
        {
            Err(Error::Denied)
        } else {
            Ok(())
        }
    }
    pub fn new(root: &str, bytes: usize, revision: u64, base: BTreeMap<String, Arc<str>>) -> Self {
        Self {
            dependencies: Default::default(),
            budget: Budget::new(bytes),
            root: root.into(),
            state: RwLock::new(State {
                revision,
                base,
                ..Default::default()
            }),
        }
    }
}
impl HostServices for MemoryHost {
    #[cfg(feature = "sqlite")]
    fn submit(&self, expected: u64, changes: &[Replacement], cancel: &Cancellation) -> Result<u64> {
        let mut state = self.state.write().unwrap();
        if state.index.is_none() {
            return Err(Error::Unavailable);
        }
        if state.revision != expected {
            return Err(Error::Stale);
        }
        for change in changes {
            self.check(&change.uri)?;
            if !change.facts.is_empty() && !state.base.contains_key(&change.uri) {
                return Err(Error::Missing);
            }
            for fact in &change.facts {
                match fact {
                    Fact::Symbol { item, .. } if item.uri != change.uri => {
                        return Err(Error::Denied);
                    }
                    Fact::Route(r) if r.uri != change.uri => return Err(Error::Denied),
                    _ => {}
                }
            }
        }
        let revision = state
            .index
            .as_mut()
            .unwrap()
            .get_mut()
            .unwrap()
            .db
            .replace(expected, changes, cancel)?;
        state.revision = revision;
        let event = Applied {
            revision,
            pending: false,
        };
        state
            .listeners
            .retain(|tx| tx.try_send(event.clone()).is_ok());
        Ok(revision)
    }
    fn read_dependency(&self, uri: &str) -> Result<Arc<str>> {
        self.dependencies.get(uri).cloned().ok_or(Error::Denied)
    }
    fn reserve(&self, bytes: usize) -> Result<Lease> {
        self.budget.reserve(bytes)
    }
    fn list(&self) -> Vec<String> {
        self.state
            .read()
            .unwrap()
            .base
            .keys()
            .filter(|u| self.check(u).is_ok())
            .cloned()
            .collect()
    }
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<Applied>> {
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        self.state.write().unwrap().listeners.push(tx);
        Ok(rx)
    }
    fn revision(&self) -> u64 {
        self.state.read().unwrap().revision
    }
    fn read(&self, session: &str, uri: &str) -> Result<Snapshot> {
        self.check(uri)?;
        let s = self.state.read().unwrap();
        let (version, text) = match s.overlays.get(&(session.into(), uri.into())) {
            Some(x) => x.clone(),
            None => (1, s.base.get(uri).ok_or(Error::Missing)?.clone()),
        };
        Ok(Snapshot {
            version,
            text,
            revision: s.revision,
        })
    }
    fn apply(&self, changes: &[Change]) -> Result<Applied> {
        self.apply_tracked(changes, |_, _| Ok(()))
    }
    fn release(&self, session: Option<&str>) {
        let mut state = self.state.write().unwrap();
        #[cfg(feature = "sqlite")]
        if let Some(index) = &mut state.index {
            let scopes = &mut index.get_mut().unwrap().scopes;
            match session {
                Some(id) => {
                    scopes.remove(id);
                }
                None => scopes.clear(),
            }
        }
        state
            .overlays
            .retain(|(id, _), _| session.is_some_and(|s| s != id))
    }
}
impl MemoryHost {
    // Run after validation, before publishing any changes. Never re-enter this host.
    pub(crate) fn apply_tracked(
        &self,
        changes: &[Change],
        prepare: impl FnOnce(
            &BTreeMap<String, Arc<str>>,
            &BTreeMap<String, Option<Arc<str>>>,
        ) -> Result<()>,
    ) -> Result<Applied> {
        let mut s = self.state.write().unwrap();
        for change in changes {
            match change {
                Change::Renamed { old, uri } => {
                    self.check(old)?;
                    self.check(uri)?
                }
                Change::Rescan { files } => {
                    for uri in files.keys() {
                        self.check(uri)?
                    }
                }
                Change::Edit { document, .. } => self.check(&document.uri)?,
                Change::Saved { uri, .. } | Change::Deleted { uri } | Change::Close { uri, .. } => {
                    self.check(uri)?
                }
            }
        }
        let mut edits = s.overlays.clone();
        for change in changes {
            match change {
                Change::Edit {
                    session,
                    document: d,
                    text,
                } => {
                    let key = (session.clone(), d.uri.clone());
                    if let Some((v, t)) = edits.get(&key) {
                        if *v > d.version {
                            return Err(Error::Stale);
                        }
                        if *v == d.version && t != text {
                            return Err(Error::Conflict);
                        }
                    }
                    edits.insert(key, (d.version, text.clone()));
                }
                Change::Close { session, uri } => {
                    edits.remove(&(session.clone(), uri.clone()));
                }
                _ => {}
            }
        }
        // Stage only the affected paths. Publish after the database has committed.
        let mut delta: BTreeMap<String, Option<Arc<str>>> = BTreeMap::new();
        for change in changes {
            match change {
                Change::Deleted { uri } => {
                    delta.insert(uri.clone(), None);
                }
                Change::Saved { uri, text } => {
                    delta.insert(uri.clone(), Some(text.clone()));
                }
                Change::Renamed { old, uri } if old != uri => {
                    if let Some(text) = delta
                        .get(old)
                        .cloned()
                        .unwrap_or_else(|| s.base.get(old).cloned())
                    {
                        delta.insert(old.clone(), None);
                        delta.insert(uri.clone(), Some(text));
                    }
                }
                Change::Rescan { files } => {
                    delta.clear();
                    for uri in s.base.keys() {
                        if !files.contains_key(uri) {
                            delta.insert(uri.clone(), None);
                        }
                    }
                    for (uri, text) in files {
                        if s.base.get(uri) != Some(text) {
                            delta.insert(uri.clone(), Some(text.clone()));
                        }
                    }
                }
                _ => {}
            }
        }
        delta.retain(|uri, text| s.base.get(uri) != text.as_ref());
        prepare(&s.base, &delta)?;
        let dirty = !delta.is_empty();
        if dirty {
            let expected = s.revision;
            let next = expected.checked_add(1).ok_or(Error::Invalid)?;
            #[cfg(feature = "sqlite")]
            if let Some(db) = &mut s.index {
                let removed: Vec<_> = delta
                    .keys()
                    .map(|uri| Replacement {
                        uri: uri.clone(),
                        facts: vec![],
                    })
                    .collect();
                db.get_mut().unwrap().db.replace_pending(
                    expected,
                    &removed,
                    &Cancellation::default(),
                    &delta
                        .iter()
                        .filter_map(|(uri, v)| v.is_some().then_some(uri.as_str()))
                        .collect(),
                )?;
            }
            for (uri, text) in delta {
                match text {
                    Some(text) => {
                        s.base.insert(uri, text);
                    }
                    None => {
                        s.base.remove(&uri);
                    }
                }
            }
            s.revision = next;
        }
        // Retire cursors only after the entire change set has succeeded.
        #[cfg(feature = "sqlite")]
        if let Some(index) = &mut s.index {
            let scopes = &mut index.get_mut().unwrap().scopes;
            for change in changes {
                if let Change::Edit { session, .. } | Change::Close { session, .. } = change {
                    scopes.remove(session);
                }
            }
        }
        s.overlays = edits;
        let event = Applied {
            revision: s.revision,
            pending: dirty,
        };
        if dirty {
            s.listeners.retain(|tx| tx.try_send(event.clone()).is_ok())
        }
        Ok(event)
    }
}
#[cfg(feature = "disk")]
pub struct ReadRoot(cap_std::fs::Dir);
#[cfg(feature = "disk")]
impl ReadRoot {
    /// Only the host may authorize the initial directory.
    pub fn open(root: &std::path::Path) -> Result<Self> {
        cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())
            .map(Self)
            .map_err(|_| Error::Denied)
    }
    pub fn read(&self, relative: impl AsRef<std::path::Path>, limit: usize) -> Result<Arc<str>> {
        use std::io::Read;
        let path = relative.as_ref();
        let mut prefix = std::path::PathBuf::new();
        for component in path.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(Error::Denied);
            };
            if name.to_string_lossy().contains(':') {
                return Err(Error::Denied);
            }
            prefix.push(name);
            let meta = self
                .0
                .symlink_metadata(&prefix)
                .map_err(|_| Error::Denied)?;
            if meta.is_symlink() {
                return Err(Error::Denied);
            }
        }
        if !self.0.metadata(path).map_err(|_| Error::Missing)?.is_file() {
            return Err(Error::Denied);
        }
        let file = self.0.open(path).map_err(|_| Error::Denied)?;
        let meta = file.metadata().map_err(|_| Error::Unavailable)?;
        if !meta.is_file() {
            return Err(Error::Denied);
        }
        if meta.len() > limit as u64 {
            return Err(Error::BudgetExceeded);
        }
        let mut bytes = Vec::new();
        file.take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Unavailable)?;
        if bytes.len() > limit {
            return Err(Error::BudgetExceeded);
        }
        String::from_utf8(bytes)
            .map(Arc::from)
            .map_err(|_| Error::Invalid)
    }
}
#[cfg(feature = "disk")]
mod inventory {
    use super::*;
    use std::path::PathBuf;
    /// Metadata hints for scheduling. Never use them as content or access proofs.
    #[derive(Serialize, Deserialize)]
    pub struct Inventory(BTreeMap<PathBuf, (u64, std::time::SystemTime)>);
    impl Inventory {
        pub fn len(&self) -> usize {
            self.0.len()
        }
        pub fn is_empty(&self) -> bool {
            self.0.is_empty()
        }
        pub fn changes(&self, next: &Self) -> Vec<PathBuf> {
            let mut paths: Vec<_> = self
                .0
                .iter()
                .filter(|(path, stamp)| next.0.get(*path) != Some(*stamp))
                .map(|(path, _)| path.clone())
                .collect();
            paths.extend(next.0.keys().filter(|p| !self.0.contains_key(*p)).cloned());
            paths.sort();
            paths
        }
    }
    impl ReadRoot {
        /// Explicit rescan after watcher overflow. Skip links and fail closed on incomplete reads.
        pub fn scan(&self, max_entries: usize, c: &Cancellation) -> Result<Inventory> {
            let mut pending = vec![PathBuf::new()];
            let mut files = BTreeMap::new();
            let mut left = max_entries;
            while let Some(dir) = pending.pop() {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                let iter = if dir.as_os_str().is_empty() {
                    self.0.entries()
                } else {
                    self.0.read_dir(&dir)
                }
                .map_err(|_| Error::Denied)?;
                for entry in iter {
                    if c.cancelled() {
                        return Err(Error::Cancelled);
                    }
                    left = left.checked_sub(1).ok_or(Error::BudgetExceeded)?;
                    let entry = entry.map_err(|_| Error::Unavailable)?;
                    let ty = entry.file_type().map_err(|_| Error::Unavailable)?;
                    if ty.is_symlink() {
                        continue;
                    }
                    let path = dir.join(entry.file_name());
                    if ty.is_dir() {
                        pending.push(path)
                    } else if ty.is_file() {
                        let meta = entry.metadata().map_err(|_| Error::Unavailable)?;
                        files.insert(
                            path,
                            (
                                meta.len(),
                                meta.modified().map_err(|_| Error::Unavailable)?.into_std(),
                            ),
                        );
                    }
                }
            }
            Ok(Inventory(files))
        }
    }
}
#[cfg(feature = "disk")]
pub use inventory::Inventory;
#[cfg(feature = "sqlite")]
impl MemoryHost {
    /// Disk recall only. Suppress changed files until the language provider merges its overlay.
    pub fn workspace_symbols(&self, r: &Request, c: &Cancellation) -> Result<Page> {
        let state = self.state.read().unwrap();
        let mut index = state
            .index
            .as_ref()
            .ok_or(Error::Unavailable)?
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let mut continuation;
        let request = if let Some(token) = &r.cursor {
            let scope = index.scopes.get(&r.session_id).ok_or(Error::Stale)?;
            continuation = r.clone();
            continuation.cursor = Some(
                token
                    .strip_prefix(&format!("{scope}:"))
                    .ok_or(Error::Stale)?
                    .into(),
            );
            &continuation
        } else {
            r
        };
        let mut page = index.db.snapshot()?.symbols(request, c)?;
        for ((session, uri), (_, text)) in &state.overlays {
            if session == &r.session_id && state.base.get(uri) != Some(text) {
                page.items.retain(|item| item.uri != *uri);
                page.status = Status::Partial;
                page.complete = false;
                page.reason = Some("unsaved documents require overlay analysis".into());
            }
        }
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if let Some(cursor) = &mut page.next_cursor {
            use std::hash::{BuildHasher, RandomState};
            let scope = index
                .scopes
                .entry(r.session_id.clone())
                .or_insert_with(|| RandomState::new().hash_one(&r.session_id));
            cursor.insert_str(0, &format!("{scope}:"));
        }
        Ok(page)
    }
}
