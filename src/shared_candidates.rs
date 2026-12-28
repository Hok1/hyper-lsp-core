//! A binding-local, positive selection accelerator. Never a semantic answer.
use super::*;
use std::sync::atomic::Ordering;

// Both increments and reads are serialized by the runtime state lock.
// Shared Analyzer instances are also held by extraction workers.
impl Analyzer {
    pub(super) fn committed(&self) {
        self.writes.fetch_add(1, Ordering::Relaxed);
    }
}

pub struct CandidateScope {
    binding: Weak<()>,
    analysis: Analysis,
    generation: u64,
    data_version: i64,
    // An id is meaningful only in this generation. Keep one bitmap per
    // occupied physical segment, never an unscoped list of database paths.
    segments: BTreeMap<u64, (u32, Lease)>,
    unconditional: Vec<(String, Lease)>,
    max_uri: usize,
    _lease: Lease,
}
/// The provider proves that the UNION of these keys is a superset for the
/// operation, including dependencies and configuration. None = no proof.
/// Even on success evaluate the returned sources using the ordinary host.
#[derive(Clone, Copy)]
pub struct CandidateQuery<'a> {
    pub session: &'a str,
    pub revision: u64,
    pub analysis: &'a Analysis,
    pub proven_keys: Option<&'a [String]>,
}
impl BoundFiles {
    fn current_store<T>(
        &self,
        scope: &CandidateScope,
        c: &Cancellation,
        read: impl FnOnce(&Store) -> Result<T>,
    ) -> Result<T> {
        let state = self.session.rt.state.lock().unwrap();
        self.validate(&state, c)?;
        let store = state.store.as_ref().ok_or(Error::Stale)?;
        if state.analyzers[&scope.analysis.provider]
            .writes
            .load(Ordering::Relaxed)
            != scope.generation
        {
            return Err(Error::Stale);
        }
        read(store)
    }
    pub(super) fn calibrate(
        &self,
        session: &str,
        id: &Analysis,
        c: &Cancellation,
    ) -> Result<Option<CandidateScope>> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        self.check(session)?;
        if self.epoch.is_none() {
            return Ok(None);
        }
        let (generation, data_version) = {
            let state = self.session.rt.state.lock().unwrap();
            self.validate(&state, c)?;
            if !state
                .analyzers
                .get(&id.provider)
                .is_some_and(|a| a.id == *id)
            {
                return Err(Error::Denied);
            }
            let Some(store) = state.store.as_ref() else {
                return Ok(None);
            };
            if !store.projections_available()? {
                return Ok(None);
            }
            (
                state.analyzers[&id.provider].writes.load(Ordering::Relaxed),
                store.data_version()?,
            )
        };
        let budget = &self.session.rt.budget;
        let header = budget.reserve_spare(
            std::mem::size_of::<CandidateScope>() + id.provider.len() + id.config.len(),
        )?;
        let mut scope = CandidateScope {
            binding: Arc::downgrade(&self.binding),
            analysis: id.clone(),
            generation,
            data_version,
            segments: BTreeMap::new(),
            unconditional: Vec::new(),
            max_uri: 0,
            _lease: header,
        };
        self.visit_files(session, self.revision, c, &mut |uri| {
            scope.max_uri = scope.max_uri.max(uri.len());
            let source = if self.session.rt.host.has_overlay(session, uri) {
                None
            } else {
                let stamp = self.observe(self.files.confirmed_digest(uri))?;
                if let Some(hash) = stamp {
                    match self.session.read(session, uri) {
                        Ok(snapshot) if source_digest(snapshot.text.as_bytes())? != hash => {
                            return self.observe(Err(Error::Stale));
                        }
                        Ok(_) | Err(Error::Missing) => {}
                        Err(e) => return Err(e),
                    }
                }
                stamp
            };
            let doc = match source {
                Some(hash) => self.current_store(&scope, c, |store| {
                    store.projected_document(id, uri, &hash, c)
                })?,
                None => None,
            };
            if let Some(doc) = doc {
                use std::collections::btree_map::Entry;
                let slot = match scope.segments.entry(doc / 32) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => entry.insert((0, budget.reserve_spare(256)?)),
                };
                slot.0 |= 1 << (doc % 32);
            } else {
                let charge =
                    budget.reserve_spare(uri.len() + std::mem::size_of::<(String, Lease)>() * 4)?;
                scope.unconditional.push((uri.to_owned(), charge));
            }
            Ok(())
        })?;
        self.current_store(&scope, c, |store| scope.verify(store))?;
        if scope.segments.is_empty() {
            return Ok(None);
        }
        Ok(Some(scope))
    }
    pub(super) fn select(
        &self,
        scope: &CandidateScope,
        q: CandidateQuery<'_>,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        let check = || {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            self.check(q.session)?;
            self.current_store(scope, c, |store| scope.verify(store))
        };
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if q.revision != self.revision
            || !scope.binding.ptr_eq(&Arc::downgrade(&self.binding))
            || q.analysis != &scope.analysis
        {
            return Err(Error::Stale);
        }
        check()?;
        let Some(keys) = q.proven_keys.filter(|k| !k.is_empty()) else {
            return Ok(false);
        };
        let mut emit = |uri: &str| {
            check()?;
            let result = visit(uri);
            check()?;
            result
        };
        for (uri, _) in &scope.unconditional {
            emit(uri)?;
        }
        let _scratch = self.session.rt.budget.reserve_spare(scope.max_uri)?;
        for (&segment, (allowed, _)) in &scope.segments {
            let mut matches = 0;
            for group in keys.chunks(u32::BITS as usize) {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                matches |= self.current_store(scope, c, |store| {
                    store.matching_documents(segment, group, c)
                })? & *allowed;
            }
            while matches != 0 {
                let doc = segment * 32 + u64::from(matches.trailing_zeros());
                matches &= matches - 1;
                let uri = self.current_store(scope, c, |store| {
                    store.candidate_uri(doc, &q.analysis.provider)
                })?;
                emit(&uri)?;
            }
        }
        check()?;
        Ok(true)
    }
}

impl CandidateScope {
    fn verify(&self, store: &Store) -> Result<()> {
        if self.data_version != store.data_version()? {
            return Err(Error::Stale);
        }
        Ok(())
    }
}
