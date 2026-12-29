//! In-process, file-local analysis for a single trusted workspace grant.
#[cfg(windows)]
use crate::digest::digest as source_digest;
#[cfg(all(windows, feature = "sqlite"))]
pub use crate::index::store::CacheStats;
#[cfg(all(windows, feature = "sqlite"))]
use crate::index::store::Store;
use crate::{Budget, Cancellation, Change, Error, HostServices, Lease, MemoryHost, Result};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, Weak},
};

#[cfg(all(windows, feature = "sqlite"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchStage {
    Prepare,
    DiskAdmission,
    SqliteWrite,
}
#[cfg(all(windows, feature = "sqlite"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchFailure {
    pub stage: BatchStage,
    pub error: Error,
}

/// Identity of one registered file extractor. Config includes all inputs
/// affecting interpretation, including target or feature selections.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Analysis {
    pub provider: String,
    pub version: u32,
    pub config: String,
}
#[cfg(all(windows, feature = "sqlite"))]
#[path = "shared_candidates.rs"]
mod candidates;
#[path = "shared_elastic.rs"]
mod elastic;
#[cfg(all(windows, feature = "sqlite"))]
#[path = "shared_parallel.rs"]
mod parallel;
#[cfg(all(windows, feature = "sqlite"))]
pub use candidates::{
    CandidateQuery, CandidateScope, Projected, ProjectionClassifier, ProjectionPlan, ProjectionRole,
};
use elastic::Extraction;
#[cfg(all(windows, feature = "sqlite"))]
struct Pending {
    source: [u8; 32],
    projection: Option<elastic::Projection>,
}
#[cfg(not(all(windows, feature = "sqlite")))]
type Pending = [u8; 32];
pub use elastic::FactWriter;
type Extract = dyn Fn(&str, &str, &Cancellation) -> Result<Vec<u8>> + Send + Sync;
struct Analyzer {
    #[cfg(all(windows, feature = "sqlite"))]
    writes: std::sync::atomic::AtomicU64,
    id: Analysis,
    bytes: usize,
    extract: Extraction,
}
/// Immutable provider-owned bytes. Holding the Arc pins its lease.
pub struct Facts {
    fingerprint: u64,
    data: Vec<u8>,
    _lease: Lease,
}
impl Facts {
    /// In-process change hint only. Never a persistent key or authorization proof.
    pub fn source_fingerprint(&self) -> u64 {
        self.fingerprint
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }
}
#[derive(Default)]
struct Slot {
    manifest: Option<Box<([u8; 32], Lease)>>,
    identity: Arc<()>,
    used: u64,
    owner: Option<std::thread::ThreadId>,
    facts: Option<Arc<Facts>>,
    #[cfg(all(windows, feature = "sqlite"))]
    memory_only: bool,
}
struct Attachment {
    overlay_epoch: u64,
    token: Arc<()>,
    revision: u64,
}
// Provider, URI and optional draft owner. Scope is implicit in this runtime.
type Key = (String, String, Option<String>);
#[derive(Default)]
struct State {
    #[cfg(all(windows, feature = "sqlite"))]
    base_revision: u64,
    #[cfg(all(windows, feature = "sqlite"))]
    store: Option<Store>,
    #[cfg(all(windows, feature = "sqlite"))]
    disabled: Option<Error>,
    clock: u64,
    revision: u64,
    revoked: bool,
    analyzers: BTreeMap<String, Arc<Analyzer>>,
    sessions: BTreeMap<String, Attachment>,
    slots: BTreeMap<Key, Slot>,
}

impl State {
    // Never serve an old disk answer after a committed authority change.
    // Keep applying the memory event even if durable eviction is blocked.
    #[cfg(all(windows, feature = "sqlite"))]
    fn purge(&mut self, action: impl FnOnce(&mut Store) -> Result<()>) {
        if let Some(store) = self.store.as_mut()
            && let Err(error) = action(store)
        {
            store.fence();
            self.disabled = Some(error);
            self.store = None;
        }
    }

    fn advance_all(&mut self) {
        self.revision += 1;
        #[cfg(all(windows, feature = "sqlite"))]
        {
            self.base_revision = self.revision;
        }
        for attachment in self.sessions.values_mut() {
            attachment.revision = self.revision;
        }
    }
    fn forget(&mut self, uri: &str, session: Option<&String>) {
        for provider in self.analyzers.keys() {
            self.slots
                .remove(&(provider.clone(), uri.into(), session.cloned()));
        }
    }
    fn evict_one(&mut self) -> bool {
        let Some((_, key, victim)) = self
            .slots
            .iter_mut()
            .filter_map(|(key, slot)| {
                let pinned = Arc::strong_count(slot.facts.as_ref()?) != 1;
                // Prefer idle payloads. As a last resort release just the
                // manifest entry. A reader's Arc still owns its payload lease.
                (!pinned || slot.manifest.is_some()).then_some((pinned, key, slot))
            })
            .min_by_key(|(pinned, _, slot)| (*pinned, slot.used))
        else {
            return false;
        };
        if victim.manifest.is_some() {
            // No resident View can refer to this slot. Release the key too.
            let key = key.clone();
            self.slots.remove(&key);
        } else {
            victim.facts = None;
        }
        true
    }

    fn reserve(&mut self, budget: &Budget, bytes: usize) -> Result<Lease> {
        if self.revoked {
            return Err(Error::Denied);
        }
        if bytes > budget.capacity() {
            return budget.reserve(bytes);
        }
        loop {
            if let Ok(lease) = budget.reserve_spare(bytes) {
                return Ok(lease);
            }
            if !self.evict_one() {
                return budget.peers.reclaim(budget, bytes);
            }
        }
    }
}

// Per-budget membership only. A budget may outlive every runtime it served.
// Never wait for a second workspace while holding the requesting workspace.
#[derive(Default)]
pub(crate) struct CachePeers(Mutex<Vec<Weak<Mutex<State>>>>);
impl CachePeers {
    fn register(&self, state: &Arc<Mutex<State>>) {
        let mut peers = self.0.lock().unwrap();
        peers.retain(|peer| peer.strong_count() != 0);
        peers.push(Arc::downgrade(state));
    }

    pub(crate) fn reclaim(&self, budget: &Budget, bytes: usize) -> Result<Lease> {
        let peers = self.0.lock().unwrap().clone();
        for peer in peers {
            let Some(peer) = peer.upgrade() else { continue };
            let Ok(mut state) = peer.try_lock() else {
                continue;
            };
            while budget.capacity() - budget.in_use() < bytes && state.evict_one() {}
            if budget.capacity() - budget.in_use() >= bytes
                && let Ok(lease) = budget.reserve_spare(bytes)
            {
                return Ok(lease);
            }
        }
        Err(Error::BudgetExceeded)
    }
}
/// Trusted writer for one workspace, worktree and authorization domain.
/// Share clones within that scope. Only pass sessions to query adapters.
#[derive(Clone)]
pub struct Runtime {
    scope: String,
    host: Arc<MemoryHost>,
    budget: Arc<Budget>,
    state: Arc<Mutex<State>>,
    ready: Arc<std::sync::Condvar>,
}
/// A single attachment. Handles and Arc clones share this attachment.
pub struct Session {
    rt: Runtime,
    id: String,
    token: Arc<()>,
}
/// Opaque ticket bound to a session, source generation and extractor.
/// It retains neither text nor provider state.
pub struct View {
    #[cfg(all(windows, feature = "sqlite"))]
    batch_revision: u64,
    key: Key,
    slot: Weak<()>,
    token: Arc<()>,
    overlay_epoch: u64,
}
impl Runtime {
    pub fn new(scope: &str, root: &str, budget: Arc<Budget>) -> Result<Self> {
        if scope.is_empty() || !root.ends_with('/') {
            return Err(Error::Invalid);
        }
        let state = Arc::default();
        budget.peers.register(&state);
        Ok(Self {
            scope: scope.to_owned(),
            host: Arc::new(MemoryHost::new(root, 0, 0, BTreeMap::new())),
            budget,
            state,
            ready: Arc::default(),
        })
    }
    /// Open a private per-grant cache. The host must authorize all sources anew.
    #[cfg(all(windows, feature = "sqlite"))]
    pub fn open_cached(
        scope: &str,
        root: &str,
        budget: Arc<Budget>,
        dir: &std::path::Path,
        disk_bytes: u64,
    ) -> Result<Self> {
        Self::open_store(
            scope,
            root,
            budget,
            dir,
            crate::index::store::Policy::Bounded(disk_bytes),
        )
    }
    /// Open a growable private database. The host supplies the free-space
    /// floor on the cache volume, not a maximum project size.
    #[cfg(all(windows, feature = "sqlite"))]
    pub fn open_managed(
        scope: &str,
        root: &str,
        budget: Arc<Budget>,
        dir: &std::path::Path,
        min_free_bytes: u64,
    ) -> Result<Self> {
        Self::open_store(
            scope,
            root,
            budget,
            dir,
            crate::index::store::Policy::Managed(min_free_bytes),
        )
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn open_store(
        scope: &str,
        root: &str,
        budget: Arc<Budget>,
        dir: &std::path::Path,
        policy: crate::index::store::Policy,
    ) -> Result<Self> {
        let rt = Self::new(scope, root, budget)?;
        let mut state = rt.state.lock().unwrap();
        match Store::open(dir, scope, root, &rt.budget, policy) {
            Ok(store) => state.store = Some(store),
            Err(e @ (Error::Invalid | Error::Unavailable)) => state.disabled = Some(e),
            Err(e) => return Err(e),
        }
        drop(state);
        Ok(rt)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    pub fn cache_stats(&self) -> Result<CacheStats> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.disabled.clone() {
            return Ok(CacheStats {
                last_error: Some(error),
                ..Default::default()
            });
        }
        state.store.as_ref().ok_or(Error::Unavailable)?.stats()
    }
    pub fn scope(&self) -> &str {
        &self.scope
    }
    /// Permanently deny future reads and writes. Already delivered bytes cannot be recalled.
    pub fn revoke(&self) {
        let _ = self.try_revoke();
    }
    /// Revocation always takes effect. Report any failure to clear physical rows.
    pub fn try_revoke(&self) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        #[cfg(all(windows, feature = "sqlite"))]
        let outcome = if let Some(mut store) = state.store.take() {
            let result = store.retire();
            state.disabled = result.clone().err();
            result
        } else {
            state.disabled.clone().map_or(Ok(()), Err)
        };
        #[cfg(not(all(windows, feature = "sqlite")))]
        let outcome = Ok(());
        state.revoked = true;
        state.revision = u64::MAX;
        state.slots.clear();
        let analyzers = std::mem::take(&mut state.analyzers);
        state.sessions.clear();
        self.host.release(None);
        let _ = self.host.apply(&[Change::Rescan {
            files: BTreeMap::new(),
        }]);
        drop(state);
        drop(analyzers);
        outcome
    }
    /// The language supplies affected file URIs for changes outside the file.
    pub fn invalidate(&self, id: &Analysis, uris: &[&str]) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if state.revoked
            || !state
                .analyzers
                .get(&id.provider)
                .is_some_and(|a| a.id == *id)
        {
            return Err(Error::Denied);
        }
        for uri in uris {
            self.host.check(uri)?;
        }
        #[cfg(all(windows, feature = "sqlite"))]
        state.purge(|store| store.invalidate(&id.provider, uris));
        state.advance_all();
        for uri in uris {
            state
                .slots
                .remove(&(id.provider.clone(), (*uri).into(), None));
            let State {
                sessions, slots, ..
            } = &mut *state;
            for session in sessions.keys() {
                slots.remove(&(id.provider.clone(), (*uri).into(), Some(session.clone())));
            }
        }
        Ok(())
    }
    /// Atomically remove idle saved inputs without sending a deletion to SQLite.
    /// Pass the session revision captured before processing this batch. A stale,
    /// busy, missing or unauthorized member prevents the whole release.
    ///
    /// Returns removed UTF-8 source bytes, not proof of a durable cache hit.
    /// Drop external source leases only after success. Reconfirm sources with
    /// Saved before reuse. Without SQLite the next read must extract again.
    pub fn release_saved(
        &self,
        session: &Session,
        expected_revision: u64,
        uris: &[&str],
        cancel: &Cancellation,
    ) -> Result<usize> {
        let mut state = self.state.lock().unwrap();
        if !Arc::ptr_eq(&self.state, &session.rt.state) || !session.active(&state) {
            return Err(Error::Denied);
        }
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        if state.sessions[&session.id].revision != expected_revision {
            return Err(Error::Stale);
        }
        if uris.is_empty() {
            return Ok(0);
        }
        let bytes = self.host.release_saved(uris, cancel)?;
        for uri in uris {
            state.forget(uri, None);
        }
        state.advance_all();
        self.ready.notify_all();
        Ok(bytes)
    }

    /// Only the authorized owner feeds confirmed base snapshots and editor changes.
    pub fn apply(&self, changes: &[Change]) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if state.revoked {
            return Err(Error::Denied);
        }
        for change in changes {
            if let Change::Edit { session, .. } | Change::Close { session, .. } = change
                && !state.sessions.contains_key(session)
            {
                return Err(Error::Denied);
            }
        }
        let applied = self.host.apply_tracked(changes, |_base, delta| {
            // First confirmation of a saved source must preserve its warm row.
            // Renames replace the target even when the bytes compare equal.
            let mut removed = Vec::new();
            for change in changes {
                match change {
                    Change::Deleted { uri } => removed.push(uri.as_str()),
                    Change::Renamed { old, uri } if old != uri => {
                        removed.extend([old.as_str(), uri.as_str()])
                    }
                    _ => {}
                }
            }
            #[cfg(all(windows, feature = "sqlite"))]
            state.purge(|store| {
                let explicit = removed.len();
                removed.extend(
                    delta
                        .keys()
                        .filter(|u| _base.contains_key(*u))
                        .map(String::as_str),
                );
                let inventory = changes.iter().rev().find_map(|change| match change {
                    Change::Rescan { files } => Some(files),
                    _ => None,
                });
                let outcome = store.forget_files(&removed, inventory);
                removed.truncate(explicit);
                outcome
            });
            if changes
                .iter()
                .any(|change| matches!(change, Change::Rescan { .. }))
            {
                state.slots.retain(|_, slot| slot.manifest.is_none());
            }
            for uri in removed {
                state.forget(uri, None);
            }
            for uri in delta.keys() {
                state.forget(uri, None);
            }
            Ok(())
        })?;
        // A removed source may have been released from memory but still be
        // in a manifest traversal. Fence even when the resident delta is empty.
        if applied.pending
            || changes.iter().any(|change| {
                matches!(
                    change,
                    Change::Deleted { .. } | Change::Renamed { .. } | Change::Rescan { .. }
                )
            })
        {
            state.advance_all();
        } else if changes
            .iter()
            .any(|c| matches!(c, Change::Edit { .. } | Change::Close { .. }))
        {
            state.revision += 1;
        }
        let revision = state.revision;
        for change in changes {
            match change {
                Change::Edit {
                    session, document, ..
                } => {
                    state.forget(&document.uri, Some(session));
                    let attachment = state.sessions.get_mut(session).unwrap();
                    attachment.revision = revision;
                    attachment.overlay_epoch = revision;
                }
                Change::Close { session, uri } => {
                    state.forget(uri, Some(session));
                    let attachment = state.sessions.get_mut(session).unwrap();
                    attachment.revision = revision;
                    attachment.overlay_epoch = revision;
                }
                _ => {}
            }
        }

        Ok(())
    }
    /// Install once per provider. Reinstallation invalidates its earlier slots.
    /// Reserve bytes for scratch plus output before extraction. The callback
    /// must stay within that allowance and observe cancellation. It must not
    /// capture the Runtime or recursively wait on another extraction.
    pub fn install(
        &self,
        id: Analysis,
        bytes: usize,
        extract: impl Fn(&str, &str, &Cancellation) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<()> {
        self.register(id, bytes, Extraction::Fixed(Box::new(extract)))
    }
    fn register(&self, id: Analysis, bytes: usize, extract: Extraction) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if state.revoked {
            return Err(Error::Denied);
        }
        if id.provider.is_empty() || id.config.is_empty() || bytes == 0 {
            return Err(Error::Invalid);
        }
        state.advance_all();
        state.slots.retain(|(p, _, _), _| p != &id.provider);
        let previous = state.analyzers.insert(
            id.provider.clone(),
            Arc::new(Analyzer {
                id,
                bytes,
                extract,
                #[cfg(all(windows, feature = "sqlite"))]
                writes: 0.into(),
            }),
        );
        drop(state);
        drop(previous);
        Ok(())
    }
    pub fn session(&self, id: &str) -> Result<Arc<Session>> {
        let mut state = self.state.lock().unwrap();
        if state.revoked {
            return Err(Error::Denied);
        }
        if id.is_empty() || state.sessions.contains_key(id) {
            return Err(Error::Conflict);
        }
        Ok(self.attach(&mut state, id))
    }
    fn attach(&self, state: &mut State, id: &str) -> Arc<Session> {
        let token = Arc::new(());
        let revision = state.revision;
        state.sessions.insert(
            id.into(),
            Attachment {
                overlay_epoch: 0,
                token: token.clone(),
                revision,
            },
        );
        Arc::new(Session {
            rt: self.clone(),
            id: id.into(),
            token,
        })
    }
}
impl Session {
    fn active(&self, state: &State) -> bool {
        !state.revoked
            && state
                .sessions
                .get(&self.id)
                .is_some_and(|t| Arc::ptr_eq(&t.token, &self.token))
    }
    /// A read-only adapter for H1 collect and Hosted. Drop all handles to detach.
    pub fn handle(self: &Arc<Self>) -> crate::Handle {
        crate::Handle {
            workspace: self.rt.scope.clone(),
            host: self.clone(),
        }
    }
    pub fn view(&self, id: &Analysis, uri: &str) -> Result<View> {
        let mut state = self.rt.state.lock().unwrap();
        if !self.active(&state) {
            return Err(Error::Denied);
        }
        state
            .analyzers
            .get(&id.provider)
            .filter(|a| a.id == *id)
            .ok_or(Error::Denied)?;
        self.rt.host.read(&self.id, uri)?;
        let overlay_epoch = state.sessions[&self.id].overlay_epoch;
        let key = (
            id.provider.clone(),
            uri.to_owned(),
            self.rt
                .host
                .has_overlay(&self.id, uri)
                .then(|| self.id.clone()),
        );
        let slot = Arc::downgrade(&state.slots.entry(key.clone()).or_default().identity);
        Ok(View {
            #[cfg(all(windows, feature = "sqlite"))]
            batch_revision: state.sessions[&self.id].revision,
            key,
            slot,
            token: self.token.clone(),
            overlay_epoch,
        })
    }
    fn check(&self, view: &View, state: &State) -> Result<()> {
        if !self.active(state) || !Arc::ptr_eq(&view.token, &self.token) {
            return Err(Error::Denied);
        }
        if state.sessions[&self.id].overlay_epoch != view.overlay_epoch {
            return Err(Error::Stale);
        }
        if !state
            .slots
            .get(&view.key)
            .is_some_and(|cell| Weak::ptr_eq(&Arc::downgrade(&cell.identity), &view.slot))
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
    /// Read or extract one opaque file payload. The owner runs synchronously
    /// without the workspace lock. Concurrent callers wait on the same slot.
    pub fn facts(&self, view: &View, cancel: &Cancellation) -> Result<Arc<Facts>> {
        self.resolve(view, cancel, None)
    }

    /// Resolve 1..=32 saved views in order. New extractions share one FULL
    /// transaction. Busy slots return Conflict instead of waiting in a cycle.
    /// Unpersisted ordinary hits return Unavailable. Reconfirm after release
    /// or invalidate before retrying. Never count a rejected group as indexed.
    #[cfg(all(windows, feature = "sqlite"))]
    pub fn facts_batch(&self, views: &[View], cancel: &Cancellation) -> Result<Vec<Arc<Facts>>> {
        self.facts_batch_parallel(views, cancel, 1)
    }

    #[cfg(all(windows, feature = "sqlite"))]
    /// Per-call stage, independent of historic cache errors. Prepare pressure
    /// is not evidence of a permanent file limit. SQLite FULL does not
    /// distinguish a connection page ceiling from an exhausted volume.
    pub fn facts_batch_diagnosed(
        &self,
        views: &[View],
        cancel: &Cancellation,
        workers: usize,
    ) -> std::result::Result<Vec<Arc<Facts>>, BatchFailure> {
        let mut stage = BatchStage::Prepare;
        self.batch_inner(views, cancel, workers, &mut stage)
            .map_err(|error| BatchFailure { stage, error })
    }

    /// Prepare saved views with at most workers lanes including the calling thread.
    #[cfg(all(windows, feature = "sqlite"))]
    pub fn facts_batch_parallel(
        &self,
        views: &[View],
        cancel: &Cancellation,
        workers: usize,
    ) -> Result<Vec<Arc<Facts>>> {
        self.facts_batch_diagnosed(views, cancel, workers)
            .map_err(|failure| failure.error)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn batch_inner(
        &self,
        views: &[View],
        cancel: &Cancellation,
        workers: usize,
        stage: &mut BatchStage,
    ) -> Result<Vec<Arc<Facts>>> {
        if parallel::active() {
            return Err(Error::Conflict);
        }
        if workers == 0 {
            return Err(Error::Invalid);
        }
        if views.is_empty() || views.len() > 32 {
            return Err(Error::Invalid);
        }
        {
            let state = self.rt.state.lock().unwrap();
            for (i, view) in views.iter().enumerate() {
                self.check(view, &state)?;
                if view.batch_revision != state.sessions[&self.id].revision {
                    return Err(Error::Stale);
                }
                if view.key.2.is_some() {
                    return Err(Error::Denied);
                }
                if views[..i].iter().any(|prior| prior.key.1 == view.key.1) {
                    return Err(Error::Invalid);
                }
            }
            if state.store.is_none() {
                return Err(Error::Unavailable);
            }
        }
        let mut results = Vec::with_capacity(views.len());
        let mut staged = Vec::with_capacity(views.len());
        let prepared = self.prepare_batch(views, cancel, workers, &mut results, &mut staged);
        let mut state = self.rt.state.lock().unwrap();
        // Clear only our own claims, still under the publication lock. Even
        // failed preparation must wake waiters without touching newer slots.
        for &(i, _) in &staged {
            state.release_batch_claim(&views[i]);
        }
        self.rt.ready.notify_all();
        prepared?;
        for view in views {
            self.check(view, &state)?;
            if view.batch_revision != state.sessions[&self.id].revision {
                return Err(Error::Stale);
            }
        }
        if state.store.is_none() {
            return Err(Error::Unavailable);
        }
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        if !staged.is_empty() {
            let State {
                analyzers, store, ..
            } = &mut *state;
            let store = store.as_mut().ok_or(Error::Unavailable)?;
            let rows = staged.iter().map(|(i, hash)| {
                let key = &views[*i].key;
                (
                    &analyzers[&key.0].id,
                    key.1.as_str(),
                    &hash.source,
                    results[*i].as_slice(),
                    hash.projection.as_ref().map(|p| p.keys.as_slice()),
                    hash.projection
                        .as_ref()
                        .and_then(elastic::Projection::section),
                )
            });
            if let Err(e) = store.save_rows_diagnosed(rows, cancel, stage) {
                if e != Error::Cancelled {
                    store.record(e.clone());
                }
                return Err(e);
            }
            for (i, _) in staged {
                state.analyzers[&views[i].key.0].committed();
                let slot = state.slots.get_mut(&views[i].key).unwrap();
                slot.memory_only = false;
                slot.facts = Some(results[i].clone());
            }
        }
        Ok(results)
    }

    fn resolve(
        &self,
        view: &View,
        cancel: &Cancellation,
        stage: Option<&mut Option<Pending>>,
    ) -> Result<Arc<Facts>> {
        let mut state = self.rt.state.lock().unwrap();
        let owner = std::thread::current().id();
        loop {
            self.check(view, &state)?;
            if cancel.cancelled() {
                return Err(Error::Cancelled);
            }
            state.clock = state.clock.wrapping_add(1);
            let now = state.clock;
            let slot = state.slots.get_mut(&view.key).unwrap();
            slot.used = now;
            if let Some(hit) = &slot.facts {
                #[cfg(all(windows, feature = "sqlite"))]
                if stage.is_some() && slot.memory_only {
                    return Err(Error::Unavailable);
                }
                return Ok(hit.clone());
            }
            match slot.owner {
                None => break,
                Some(thread) if stage.is_some() || thread == owner => return Err(Error::Conflict),
                #[cfg(all(windows, feature = "sqlite"))]
                Some(_) if parallel::active() => return Err(Error::Conflict),
                _ => {
                    // Cancellation tokens do not signal the condition variable.
                    state = self
                        .rt
                        .ready
                        .wait_timeout(state, std::time::Duration::from_millis(10))
                        .unwrap()
                        .0;
                }
            }
        }
        let snap = self.rt.host.read(&self.id, &view.key.1)?;
        let analyzer = state.analyzers[&view.key.0].clone();
        let mut lease = state.reserve(&self.rt.budget, analyzer.bytes)?;
        #[cfg(all(windows, feature = "sqlite"))]
        let persistent = view.key.2.is_none() && state.store.is_some();
        state.slots.get_mut(&view.key).unwrap().owner = Some(owner);
        drop(state);

        // Provider code never runs under the workspace lock. A panic must
        // release the in-flight marker too, so a waiter can retry.
        // Hash once on a miss. Cache validity uses exact base byte equality
        // (MemoryHost::apply_tracked) and unforgeable slot generations.
        let mut digest = DefaultHasher::new();
        snap.text.hash(&mut digest);
        #[cfg(all(windows, feature = "sqlite"))]
        let mut pending = None;
        #[cfg(all(windows, feature = "sqlite"))]
        let mut projection = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(all(windows, feature = "sqlite"))]
            if persistent {
                let source = source_digest(snap.text.as_bytes())?;
                let mut state = self.rt.state.lock().unwrap();
                self.check(view, &state)?;
                if cancel.cancelled() {
                    return Err(Error::Cancelled);
                }
                if state.store.is_none() {
                    return Err(Error::Unavailable);
                }
                if let Some(data) = state.load_facts(
                    &self.rt.budget,
                    &analyzer,
                    &view.key.1,
                    &source,
                    &mut lease,
                )? {
                    return Ok(data);
                }
                pending = Some(source);
            }
            // A foreground miss may be the only extraction before the
            // background batch reuses this row. Collect the same projection.
            #[cfg(all(windows, feature = "sqlite"))]
            let sink = persistent.then_some(&mut projection);
            #[cfg(not(all(windows, feature = "sqlite")))]
            let sink = None;
            analyzer.run(&self.rt, &view.key.1, &snap.text, cancel, &mut lease, sink)
        }));

        let mut state = self.rt.state.lock().unwrap();
        self.rt.ready.notify_all();
        if let Some(cell) = state.slots.get_mut(&view.key)
            && Weak::ptr_eq(&Arc::downgrade(&cell.identity), &view.slot)
        {
            cell.owner = None;
        }
        self.check(view, &state)?;
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        let data = result.map_err(|_| Error::Unavailable)??;
        lease.reduce_to(
            data.capacity()
                .checked_add(std::mem::size_of::<Facts>())
                .ok_or(Error::BudgetExceeded)?,
        )?;
        let facts = Arc::new(Facts {
            fingerprint: digest.finish(),
            data,
            _lease: lease,
        });
        #[cfg(all(windows, feature = "sqlite"))]
        {
            state.slots.get_mut(&view.key).unwrap().memory_only = !persistent;
        }
        #[cfg(all(windows, feature = "sqlite"))]
        if let Some(source) = pending {
            if let Some(out) = stage {
                *out = Some(Pending { source, projection });
                state.slots.get_mut(&view.key).unwrap().owner = Some(owner);
                return Ok(facts);
            }
            let store = state.store.as_mut().ok_or(Error::Unavailable)?;
            let row = (
                &analyzer.id,
                view.key.1.as_str(),
                &source,
                facts.as_slice(),
                projection.as_ref().map(|p| p.keys.as_slice()),
                projection.as_ref().and_then(elastic::Projection::section),
            );
            if let Err(e) = store.save_rows([row], cancel) {
                if e == Error::Cancelled {
                    return Err(e);
                }
                store.record(e);
                state.slots.get_mut(&view.key).unwrap().memory_only = true;
            } else {
                analyzer.committed();
            }
        }
        state.slots.get_mut(&view.key).unwrap().facts = Some(facts.clone());
        Ok(facts)
    }
}

impl Session {
    /// Replace this attachment with a clean one under the same ID and grant.
    /// The trusted host must fence old input events, reauthorize the workspace
    /// and reconcile saved files before querying. Never transfer across grants.
    /// Old views, handles and revisions expire. A true last detach still evicts.
    pub fn replace_clean(
        &self,
        expected_revision: u64,
        cancel: &Cancellation,
    ) -> Result<Arc<Session>> {
        let mut state = self.rt.state.lock().unwrap();
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        if !self.active(&state) {
            return Err(Error::Denied);
        }
        if state.sessions[&self.id].revision != expected_revision {
            return Err(Error::Stale);
        }
        self.retire(&mut state);
        let next = self.rt.attach(&mut state, &self.id);
        state
            .slots
            .retain(|(_, _, s), _| s.as_ref() != Some(&self.id));
        self.rt.ready.notify_all();
        Ok(next)
    }

    fn retire(&self, state: &mut State) {
        self.rt.host.release(Some(&self.id));
        state.sessions.remove(&self.id);
        state.revision += 1;
    }

    fn detach(&self) {
        let mut state = self.rt.state.lock().unwrap();
        if !self.active(&state) {
            return;
        }
        // A replacement session must not inherit the detached session's
        // numeric revision. Keep active peers and their views current.
        self.retire(&mut state);
        let last = state.sessions.is_empty();
        state
            .slots
            .retain(|(_, _, s), _| !last && s.as_ref() != Some(&self.id));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.detach();
    }
}
impl HostServices for Session {
    fn reserve(&self, bytes: usize) -> Result<Lease> {
        let mut state = self.rt.state.lock().unwrap();
        if !self.active(&state) {
            return Err(Error::Denied);
        }
        state.reserve(&self.rt.budget, bytes)
    }
    fn list(&self) -> Vec<String> {
        let state = self.rt.state.lock().unwrap();
        if !self.active(&state) {
            vec![]
        } else {
            self.rt.host.list_for_session(&self.id)
        }
    }
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<crate::Applied>> {
        Err(Error::Unavailable)
    }
    fn read(&self, session: &str, uri: &str) -> Result<crate::Snapshot> {
        let state = self.rt.state.lock().unwrap();
        if !self.active(&state) || session != self.id {
            return Err(Error::Denied);
        }
        let mut snap = self.rt.host.read(session, uri)?;
        snap.revision = state.sessions[&self.id].revision;
        Ok(snap)
    }
    fn revision(&self) -> u64 {
        let state = self.rt.state.lock().unwrap();
        if self.active(&state) {
            state.sessions[&self.id].revision
        } else {
            u64::MAX
        }
    }
    fn apply(&self, _: &[Change]) -> Result<crate::Applied> {
        Err(Error::Denied)
    }
    fn release(&self, session: Option<&str>) {
        if session.is_none_or(|id| id == self.id) {
            self.detach();
        }
    }
}

/// Trusted host snapshot for ONE authorized scope. Enumerate canonical URIs in
/// strict lexical order. Reject unknown paths and changed sources on read.
/// Invalidate the binding on permission, manifest or source changes.
pub trait WorkspaceFiles: Send + Sync {
    /// Explicit read permission AND exact saved SHA-256 for this URI in this
    /// continuously trusted epoch. Retire the epoch before any content,
    /// membership or grant change. Deny unauthorized paths. None opts out.
    #[cfg(all(windows, feature = "sqlite"))]
    fn authorized_digest(&self, _uri: &str, _epoch: u64) -> Result<Option<[u8; 32]>> {
        Ok(None)
    }

    /// SHA-256 over exact saved UTF-8 bytes confirmed in this trusted epoch.
    /// Never infer from metadata. Missing evidence keeps this file in every plan.
    #[cfg(all(windows, feature = "sqlite"))]
    fn confirmed_digest(&self, _uri: &str) -> Result<Option<[u8; 32]>> {
        Ok(None)
    }
    fn visit(&self, cancel: &Cancellation, visit: &mut dyn FnMut(&str) -> Result<()>)
    -> Result<()>;
    fn read(&self, uri: &str) -> Result<Arc<str>>;
    fn current(&self) -> bool {
        true
    }
    /// Optional identity of a fully calibrated, continuously covered inventory.
    /// Never reuse an epoch in this grant. Retire it before a change can be
    /// visible, including on lost coverage. Return None if this is not provable.
    /// The default permits normal authorized reads, not cached negative answers.
    fn trusted_epoch(&self) -> Option<u64> {
        None
    }
}
/// One verified source and its analysis. Keep the pair alive while using
/// transient text. Consumers retaining a clone must budget it separately.
pub struct AnalyzedSnapshot {
    pub snapshot: crate::Snapshot,
    pub facts: Arc<Facts>,
    _source: Option<Lease>,
}
/// Hold this pair while consuming the text. A miss can be parsed directly
/// from the same snapshot. A clone of the source needs its own allowance.
pub struct CachedSnapshot {
    pub snapshot: crate::Snapshot,
    pub facts: Option<Arc<Facts>>,
    _source: Lease,
}
struct BoundFiles {
    #[cfg(all(windows, feature = "sqlite"))]
    binding: Arc<()>,
    session: Arc<Session>,
    revision: u64,
    epoch: Option<u64>,
    stale: std::sync::atomic::AtomicBool,
    files: Arc<dyn WorkspaceFiles>,
}
impl Session {
    /// Bind after synchronizing the authorized inventory and session changes.
    pub fn handle_with_files(self: &Arc<Self>, files: Arc<dyn WorkspaceFiles>) -> crate::Handle {
        let revision = self.revision();
        let epoch = if revision == u64::MAX {
            None
        } else {
            files.trusted_epoch()
        };
        crate::Handle {
            workspace: self.rt.scope.clone(),
            host: Arc::new(BoundFiles {
                #[cfg(all(windows, feature = "sqlite"))]
                binding: Arc::new(()),
                session: self.clone(),
                revision,
                epoch,
                stale: false.into(),
                files,
            }),
        }
    }
}
impl BoundFiles {
    fn validate(&self, state: &State, c: &Cancellation) -> Result<()> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if !self.session.active(state) {
            return Err(Error::Denied);
        }
        if state.sessions[&self.session.id].revision != self.revision {
            return Err(Error::Stale);
        }
        Ok(())
    }

    // Never hold the runtime lock across a host callback or provider extraction.
    // Never admit source text. Only joint reads can retain evictable facts.
    fn transient(
        &self,
        id: &Analysis,
        uri: &str,
        c: &Cancellation,
        _retain: bool,
    ) -> Result<AnalyzedSnapshot> {
        let rt = &self.session.rt;
        let (analyzer, mut lease) = {
            let mut state = rt.state.lock().unwrap();
            self.validate(&state, c)?;
            let analyzer = state
                .analyzers
                .get(&id.provider)
                .filter(|a| a.id == *id)
                .ok_or(Error::Denied)?
                .clone();
            let lease = state.reserve(&rt.budget, analyzer.bytes)?;
            (analyzer, lease)
        };
        let text = self.observe(self.files.read(uri))?;
        self.check(&self.session.id)?;
        let source_lease = self.reserve(text.len())?;
        let snapshot = crate::Snapshot {
            text,
            version: 1,
            revision: self.revision,
        };
        let text = &snapshot.text;
        #[cfg(all(windows, feature = "sqlite"))]
        let source = source_digest(text.as_bytes())?;
        #[cfg(all(windows, feature = "sqlite"))]
        let reusable = _retain.then_some(source);
        // With no persistence, lack of a digest must only skip the optimization.
        #[cfg(all(windows, not(feature = "sqlite")))]
        let reusable = if _retain {
            source_digest(text.as_bytes()).ok()
        } else {
            None
        };
        #[cfg(windows)]
        let admission = if let Some(source) = reusable {
            let mut state = rt.state.lock().unwrap();
            self.validate(&state, c)?;
            #[cfg(feature = "sqlite")]
            let memory = state.disabled.is_none();
            #[cfg(not(feature = "sqlite"))]
            let memory = true;
            if memory {
                let key = (id.provider.clone(), uri.to_owned(), None);
                state.clock = state.clock.wrapping_add(1);
                let now = state.clock;
                if let Some(slot) = state.slots.get_mut(&key)
                    && let Some(entry) = &slot.manifest
                    && entry.0 == source
                    && let Some(facts) = &slot.facts
                {
                    slot.used = now;
                    return Ok(AnalyzedSnapshot {
                        snapshot,
                        _source: Some(source_lease),
                        facts: facts.clone(),
                    });
                }
                Some((key, source))
            } else {
                None
            }
        } else {
            None
        };
        let mut fingerprint = DefaultHasher::new();
        text.hash(&mut fingerprint);
        #[cfg(all(windows, feature = "sqlite"))]
        let mut projection = None;
        let (cached, sink) = {
            #[cfg(all(windows, feature = "sqlite"))]
            {
                let mut state = rt.state.lock().unwrap();
                self.validate(&state, c)?;
                let data = state.load_facts(&rt.budget, &analyzer, uri, &source, &mut lease)?;
                (data, state.store.as_ref().map(|_| &mut projection))
            }
            #[cfg(not(all(windows, feature = "sqlite")))]
            {
                self.validate(&rt.state.lock().unwrap(), c)?;
                (None, None)
            }
        };
        #[cfg(all(windows, feature = "sqlite"))]
        let missed = cached.is_none();
        let data = match cached {
            Some(data) => data,
            None => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                analyzer.run(rt, uri, text, c, &mut lease, sink)
            }))
            .map_err(|_| Error::Unavailable)??,
        };
        lease.reduce_to(
            data.capacity()
                .checked_add(std::mem::size_of::<Facts>())
                .ok_or(Error::BudgetExceeded)?,
        )?;
        self.check(&self.session.id)?;
        #[cfg(all(windows, feature = "sqlite"))]
        if missed {
            let mut state = rt.state.lock().unwrap();
            self.validate(&state, c)?;
            if let Some(store) = state.store.as_mut() {
                match store.save_rows(
                    [(
                        id,
                        uri,
                        &source,
                        data.as_slice(),
                        projection.as_ref().map(|p| p.keys.as_slice()),
                        projection.as_ref().and_then(elastic::Projection::section),
                    )],
                    c,
                ) {
                    Ok(()) => analyzer.committed(),
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(e) => store.record(e),
                }
            }
        }
        let facts = Arc::new(Facts {
            fingerprint: fingerprint.finish(),
            data,
            _lease: lease,
        });
        #[cfg(windows)]
        if let Some((key, source)) = admission {
            let mut state = rt.state.lock().unwrap();
            self.validate(&state, c)?;
            // With SQLite, retain only a verified read. A cold scan, repair or
            // failed write must not populate the hot set or mask a disk miss.
            #[cfg(feature = "sqlite")]
            if missed && state.store.is_some() {
                return Ok(AnalyzedSnapshot {
                    snapshot,
                    _source: Some(source_lease),
                    facts,
                });
            }
            // Admission is optional. Never evict or fail a complete answer for metadata.
            let bytes = std::mem::size_of::<(Key, Slot, [u8; 32], Lease)>()
                + key.0.capacity()
                + key.1.capacity();
            if bytes <= rt.budget.capacity() - rt.budget.in_use()
                && let Ok(metadata) = rt.budget.reserve_spare(bytes)
            {
                state.clock = state.clock.wrapping_add(1);
                let used = state.clock;
                state.slots.insert(
                    key,
                    Slot {
                        manifest: Some(Box::new((source, metadata))),
                        used,
                        facts: Some(facts.clone()),
                        ..Slot::default()
                    },
                );
            }
        }
        Ok(AnalyzedSnapshot {
            snapshot,
            _source: Some(source_lease),
            facts,
        })
    }
    fn observe<T>(&self, result: Result<T>) -> Result<T> {
        if matches!(result, Err(Error::Stale)) {
            self.stale.store(true, std::sync::atomic::Ordering::Release);
        }
        result
    }
    fn check(&self, id: &str) -> Result<()> {
        use std::sync::atomic::Ordering::{Acquire, Release};
        if self.session.id != id || self.revision == u64::MAX {
            return Err(Error::Denied);
        }
        if self.stale.load(Acquire) {
            return Err(Error::Stale);
        }
        // The host callback may race a session change or grant revocation.
        // Check on both sides without holding the runtime lock across it.
        if self.session.revision() != self.revision
            || !self.files.current()
            || self.files.trusted_epoch() != self.epoch
            || self.session.revision() != self.revision
            || self.stale.load(Acquire)
        {
            // A successful recalibration needs a fresh binding, even when
            // the same document revision survived the loss of coverage.
            self.stale.store(true, Release);
            return Err(Error::Stale);
        }
        Ok(())
    }
    fn analyzed(
        &self,
        session: &str,
        id: &Analysis,
        uri: &str,
        c: &Cancellation,
        retain: bool,
    ) -> Result<AnalyzedSnapshot> {
        self.check(session)?;
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let facts = match self.session.view(id, uri) {
            Ok(view) => AnalyzedSnapshot {
                snapshot: self.session.read(session, uri)?,
                facts: self.session.facts(&view, c)?,
                _source: None,
            },
            Err(Error::Missing) => self.transient(id, uri, c, retain)?,
            Err(e) => return Err(e),
        };
        self.check(session)?;
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(facts)
    }
}
impl HostServices for BoundFiles {
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_section(
        &self,
        session: &str,
        id: &Analysis,
        marker: &str,
        c: &Cancellation,
        role: &mut ProjectionClassifier<'_>,
    ) -> Result<Option<CandidateScope>> {
        if marker.is_empty() {
            return Err(Error::Invalid);
        }
        self.calibrate(session, id, Some(marker), Some(role), true, c)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn next_section(
        &self,
        scope: &CandidateScope,
        plan: &mut ProjectionPlan,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str, Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        self.next_file(scope, plan, true, c, visit)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_partition(
        &self,
        session: &str,
        id: &Analysis,
        marker: &str,
        c: &Cancellation,
        role: &mut ProjectionClassifier<'_>,
    ) -> Result<Option<CandidateScope>> {
        if marker.is_empty() {
            return Err(Error::Invalid);
        }
        self.calibrate(session, id, Some(marker), Some(role), false, c)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn plan_names(
        &self,
        scope: &CandidateScope,
        marker: &str,
        q: CandidateQuery<'_>,
        c: &Cancellation,
    ) -> Result<Option<ProjectionPlan>> {
        self.plan(scope, marker, q, true, c)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn plan_projection(
        &self,
        scope: &CandidateScope,
        marker: &str,
        q: CandidateQuery<'_>,
        c: &Cancellation,
    ) -> Result<Option<ProjectionPlan>> {
        self.plan(scope, marker, q, false, c)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn next_projected(
        &self,
        scope: &CandidateScope,
        plan: &mut ProjectionPlan,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str, Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        self.next_file(scope, plan, false, c, visit)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_projection(
        &self,
        session: &str,
        id: &Analysis,
        marker: &str,
        c: &Cancellation,
    ) -> Result<Option<CandidateScope>> {
        if marker.is_empty() {
            return Err(Error::Invalid);
        }
        self.calibrate(session, id, Some(marker), None, false, c)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn visit_projected(
        &self,
        scope: &CandidateScope,
        marker: &str,
        q: CandidateQuery<'_>,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str, Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        self.project(scope, marker, q, c, visit)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn rebind_candidates(
        &self,
        session: &str,
        previous: &CandidateScope,
        c: &Cancellation,
    ) -> Result<Option<CandidateScope>> {
        self.rebind(session, previous, c)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn prepare_candidates(
        &self,
        session: &str,
        analysis: &Analysis,
        c: &Cancellation,
    ) -> Result<Option<CandidateScope>> {
        self.calibrate(session, analysis, None, None, false, c)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn visit_candidates(
        &self,
        scope: &CandidateScope,
        query: CandidateQuery<'_>,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if scope.partitioned() {
            return Ok(false);
        }
        self.select(scope, query, c, visit)
    }
    #[cfg(all(windows, feature = "sqlite"))]
    fn read_cached_facts(
        &self,
        session: &str,
        id: &Analysis,
        uri: &str,
        c: &Cancellation,
    ) -> Result<CachedSnapshot> {
        self.check(session)?;
        let rt = &self.session.rt;
        rt.host.check(uri)?;
        let draft = {
            let state = rt.state.lock().unwrap();
            self.validate(&state, c)?;
            if !state
                .analyzers
                .get(&id.provider)
                .is_some_and(|a| a.id == *id)
            {
                return Err(Error::Denied);
            }
            if state.store.is_none() {
                return Err(Error::Unavailable);
            }
            rt.host.has_overlay(session, uri)
        };
        // Even a resident saved file must still be authorized by the manifest.
        let snapshot = if draft {
            self.session.read(session, uri)?
        } else {
            let read = self.observe(self.files.read(uri));
            self.validate(&rt.state.lock().unwrap(), c)?;
            self.check(session)?;
            let text = read?;
            match self.session.read(session, uri) {
                Ok(saved) if saved.text != text => return Err(Error::Stale),
                Ok(saved) => saved,
                Err(Error::Missing) => crate::Snapshot {
                    text,
                    version: 1,
                    revision: self.revision,
                },
                Err(e) => return Err(e),
            }
        };
        self.check(session)?;
        let source = self.reserve(snapshot.text.len())?;
        let hit = if draft {
            None
        } else {
            let digest = source_digest(snapshot.text.as_bytes())?;
            let mut state = rt.state.lock().unwrap();
            self.validate(&state, c)?;
            let store = state.store.as_mut().ok_or(Error::Unavailable)?;
            store.probe(&rt.budget, id, uri, &digest)?
        };
        let facts = hit.map(|(data, lease)| {
            let mut fingerprint = DefaultHasher::new();
            snapshot.text.hash(&mut fingerprint);
            Arc::new(Facts {
                fingerprint: fingerprint.finish(),
                data,
                _lease: lease,
            })
        });
        self.check(session)?;
        self.validate(&rt.state.lock().unwrap(), c)?;
        Ok(CachedSnapshot {
            snapshot,
            facts,
            _source: source,
        })
    }
    fn file_facts(
        &self,
        session: &str,
        id: &Analysis,
        uri: &str,
        c: &Cancellation,
    ) -> Result<Arc<Facts>> {
        Ok(self.analyzed(session, id, uri, c, false)?.facts)
    }
    fn read_with_facts(
        &self,
        session: &str,
        id: &Analysis,
        uri: &str,
        c: &Cancellation,
    ) -> Result<AnalyzedSnapshot> {
        self.analyzed(session, id, uri, c, true)
    }
    fn has_manifest(&self) -> bool {
        true
    }
    fn reserve(&self, n: usize) -> Result<Lease> {
        self.session.reserve(n)
    }
    fn revision(&self) -> u64 {
        if self.check(&self.session.id).is_ok() {
            self.revision
        } else {
            u64::MAX
        }
    }
    fn list(&self) -> Vec<String> {
        if self.check(&self.session.id).is_ok() {
            self.session.list()
        } else {
            vec![]
        }
    }
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<crate::Applied>> {
        self.session.subscribe()
    }
    fn apply(&self, _: &[Change]) -> Result<crate::Applied> {
        Err(Error::Denied)
    }
    fn release(&self, id: Option<&str>) {
        self.session.release(id)
    }
    fn read(&self, id: &str, uri: &str) -> Result<crate::Snapshot> {
        self.check(id)?;
        let snap = match self.session.read(id, uri) {
            Err(Error::Missing) => crate::Snapshot {
                text: self.observe(self.files.read(uri))?,
                version: 1,
                revision: self.revision,
            },
            other => other?,
        };
        self.check(id)?;
        Ok(snap)
    }
    fn visit_files(
        &self,
        id: &str,
        revision: u64,
        c: &Cancellation,
        f: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let check = || {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if revision != self.revision {
                return Err(Error::Stale);
            }
            self.check(id)
        };
        check()?;
        let mut resident = self.session.list();
        resident.sort_unstable();
        let mut resident = resident.iter().peekable();
        let mut previous = String::new();
        let caller_stale = std::cell::Cell::new(false);
        let mut emit = |uri: &str| {
            check()?;
            self.session.rt.host.check(uri)?;
            let result = f(uri);
            caller_stale.set(matches!(result, Err(Error::Stale)));
            result?;
            check()
        };
        let traversal = self.files.visit(c, &mut |uri| {
            if uri <= previous.as_str() {
                return Err(Error::Invalid);
            }
            previous.clear();
            previous.push_str(uri);
            while resident.peek().is_some_and(|s| s.as_str() < uri) {
                emit(resident.next().unwrap())?;
            }
            if resident.peek().is_some_and(|s| s.as_str() == uri) {
                resident.next();
            }
            emit(uri)
        });
        // A visitor may abort an individual query with Stale even when
        // the manifest itself is still valid.
        if caller_stale.get() {
            traversal?;
        } else {
            self.observe(traversal)?;
        }
        for uri in resident {
            emit(uri)?;
        }
        check()
    }
}
