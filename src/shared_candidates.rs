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

/// Saved bytes are leased through the callback. Drafts mask saved rows.
pub enum Projected<'a> {
    Saved(&'a [u8]),
    Draft,
}
/// Only the provider can prove which files contribute to this operation.
pub enum ProjectionRole {
    /// Requires a sealed projection under this analyzer.
    Member,
    /// Proven non-producing for this partition and its semantic effects
    /// accounted for at this digest. Cannot be inferred from an extension.
    VerifiedContext,
    /// Missing or uncertain coverage requires full resolution.
    Unknown,
}
pub type ProjectionClassifier<'a> = dyn FnMut(&str, [u8; 32]) -> Result<ProjectionRole> + 'a;

/// Single-use ordered work list; contains no source or decoded result.
pub struct ProjectionPlan {
    binding: Weak<()>,
    coverage: Weak<SavedCoverage>,
    pending: Option<PendingFiles>,
    draft: usize,
}
struct PendingFiles {
    docs: Vec<(usize, u64)>,
    lease: Lease,
}
struct Segment {
    mask: u32,
    ranks: Option<Box<[usize; 32]>>,
    _lease: Lease,
}
pub struct CandidateScope {
    binding: Weak<()>,
    analysis: Analysis,
    generation: u64,
    data_version: i64,
    revision: u64,
    drafts: Vec<(String, Lease)>,
    saved: Arc<SavedCoverage>,
    _lease: Lease,
}
struct SavedCoverage {
    owner: Weak<()>,
    files: Weak<dyn WorkspaceFiles>,
    epoch: Option<u64>,
    base_revision: u64,
    clean: bool,
    section: bool,
    marker: Option<(String, Lease)>,
    // An id is meaningful only in this generation. Keep one bitmap per
    // occupied physical segment, never an unscoped list of database paths.
    segments: BTreeMap<u64, Segment>,
    members: Option<usize>,
    unconditional: Vec<(String, Lease)>,
    max_uri: usize,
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
        read: impl FnOnce(&mut Store) -> Result<T>,
    ) -> Result<T> {
        let mut state = self.session.rt.state.lock().unwrap();
        self.validate(&state, c)?;

        if state.analyzers[&scope.analysis.provider]
            .writes
            .load(Ordering::Relaxed)
            != scope.generation
        {
            return Err(Error::Stale);
        }
        read(state.store.as_mut().ok_or(Error::Stale)?)
    }
    pub(super) fn calibrate(
        &self,
        session: &str,
        id: &Analysis,
        marker: Option<&str>,
        mut classify: Option<&mut ProjectionClassifier<'_>>,
        section: bool,
        c: &Cancellation,
    ) -> Result<Option<CandidateScope>> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        self.check(session)?;
        let Some(epoch) = self.epoch else {
            return Ok(None);
        };
        let (generation, data_version, base_revision) = {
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
            if !store.projections_available()? || (section && !store.sections_available()?) {
                return Ok(None);
            }
            (
                state.analyzers[&id.provider].writes.load(Ordering::Relaxed),
                store.data_version()?,
                state.base_revision,
            )
        };
        let budget = &self.session.rt.budget;
        let header = budget.reserve_spare(scope_bytes(id))?;
        let mut scope = CandidateScope {
            binding: Arc::downgrade(&self.binding),
            analysis: id.clone(),
            generation,
            data_version,
            revision: self.revision,
            drafts: Vec::new(),
            saved: Arc::new(SavedCoverage {
                owner: Arc::downgrade(&self.session.token),
                files: Arc::downgrade(&self.files),
                epoch: self.epoch,
                base_revision,
                clean: true,
                section,
                marker: None,
                segments: BTreeMap::new(),
                members: classify.is_some().then_some(0),
                unconditional: Vec::new(),
                max_uri: 0,
            }),
            _lease: header,
        };
        self.visit_files(session, self.revision, c, &mut |uri| {
            let saved = Arc::get_mut(&mut scope.saved).unwrap();
            saved.max_uri = saved.max_uri.max(uri.len());
            let source = if self.session.rt.host.has_overlay(session, uri) {
                saved.clean = false;
                None
            } else {
                let stamp = self.observe(if marker.is_some() {
                    self.files.authorized_digest(uri, epoch)
                } else {
                    self.files.confirmed_digest(uri)
                })?;
                if let Some(hash) = stamp {
                    match self.session.read(session, uri) {
                        Ok(snapshot) if source_digest(snapshot.text.as_bytes())? != hash => {
                            return self.observe(Err(Error::Stale));
                        }
                        Ok(_) | Err(Error::Missing) => {}
                        Err(e) => return Err(e),
                    }
                }
                if let (Some(role), Some(hash)) = (classify.as_mut(), stamp) {
                    match role(uri, hash)? {
                        ProjectionRole::Member => {}
                        ProjectionRole::VerifiedContext => return Ok(()),
                        ProjectionRole::Unknown => {
                            saved.clean = false;
                            return Ok(());
                        }
                    }
                }
                stamp
            };
            let doc = match source {
                Some(hash) => self.current_store(&scope, c, |store| {
                    let doc = store.projected_document(id, uri, &hash, c)?;
                    if section
                        && doc.is_some()
                        && store
                            .read_section(
                                budget,
                                &id.provider,
                                uri,
                                &hash,
                                marker.ok_or(Error::Invalid)?,
                            )?
                            .is_none()
                    {
                        return Ok(None);
                    }
                    Ok(doc)
                })?,
                None => None,
            };
            let saved = Arc::get_mut(&mut scope.saved).unwrap();
            if let Some(doc) = doc {
                use std::collections::btree_map::Entry;
                let slot = match saved.segments.entry(doc / 32) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let bytes = if saved.members.is_some() { 512 } else { 256 };
                        let lease = budget.reserve_spare(bytes)?;
                        entry.insert(Segment {
                            mask: 0,
                            ranks: saved.members.map(|_| Box::new([0; 32])),
                            _lease: lease,
                        })
                    }
                };
                if let (Some(rank), Some(ranks)) = (&mut saved.members, &mut slot.ranks) {
                    // visit_files merges all inputs in strictly increasing URI order.
                    ranks[(doc % 32) as usize] = *rank;
                    *rank += 1;
                }
                slot.mask |= 1 << (doc % 32);
            } else if marker.is_some() {
                // Never retain an inventory of holes for an unusable projection.
                saved.clean = false;
            } else {
                let charge =
                    budget.reserve_spare(uri.len() + std::mem::size_of::<(String, Lease)>() * 4)?;
                saved.unconditional.push((uri.to_owned(), charge));
            }
            Ok(())
        })?;
        self.current_store(&scope, c, |store| scope.verify(store))?;
        if scope.saved.segments.is_empty() {
            return Ok(None);
        }
        if let Some(marker) = marker {
            if !scope.saved.clean || !scope.saved.unconditional.is_empty() {
                return Ok(None);
            }
            let lease = budget.reserve_spare(marker.len())?;
            let keys = [marker.to_owned()];
            for (&segment, entry) in &scope.saved.segments {
                self.check(session)?;
                let marked = self.current_store(&scope, c, |store| {
                    store.matching_documents(segment, &keys, c)
                })?;
                if marked & entry.mask != entry.mask {
                    return Ok(None);
                }
            }
            self.check(session)?;
            self.current_store(&scope, c, |store| scope.verify(store))?;
            let [name] = keys;
            Arc::get_mut(&mut scope.saved).unwrap().marker = Some((name, lease));
        }
        Ok(Some(scope))
    }
    pub(super) fn rebind(
        &self,
        session: &str,
        previous: &CandidateScope,
        c: &Cancellation,
    ) -> Result<Option<CandidateScope>> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        self.check(session)?;
        let saved = &previous.saved;
        if !saved.owner.ptr_eq(&Arc::downgrade(&self.session.token)) {
            return Err(Error::Denied);
        }
        if !saved.clean
            || self.revision <= previous.revision
            || self.epoch.is_none()
            || self.epoch != saved.epoch
            || !saved.files.ptr_eq(&Arc::downgrade(&self.files))
        {
            return Ok(None);
        }
        let state = self.session.rt.state.lock().unwrap();
        self.validate(&state, c)?;
        if state.base_revision != saved.base_revision {
            return Ok(None);
        }
        drop(state);
        self.current_store(previous, c, |store| previous.verify(store))?;
        let pool = &self.session.rt.budget;
        let lease = pool.reserve_spare(scope_bytes(&previous.analysis))?;
        let drafts = self.session.rt.host.draft_paths(session, pool, c)?;
        self.check(session)?;
        self.current_store(previous, c, |store| previous.verify(store))?;
        Ok(Some(CandidateScope {
            binding: Arc::downgrade(&self.binding),
            analysis: previous.analysis.clone(),
            generation: previous.generation,
            data_version: previous.data_version,
            revision: self.revision,
            drafts,
            saved: saved.clone(),
            _lease: lease,
        }))
    }
    pub(super) fn project(
        &self,
        scope: &CandidateScope,
        marker: &str,
        q: CandidateQuery<'_>,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str, Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if scope.saved.section {
            return Ok(false);
        }
        if scope
            .saved
            .marker
            .as_ref()
            .is_none_or(|(name, _)| name != marker)
        {
            return Ok(false);
        }
        self.select(scope, q, c, &mut |uri| self.deliver(scope, uri, c, visit))
    }
    fn deliver(
        &self,
        scope: &CandidateScope,
        uri: &str,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str, Projected<'_>) -> Result<()>,
    ) -> Result<()> {
        let epoch = self.epoch.ok_or(Error::Stale)?;
        let rt = &self.session.rt;
        rt.host.check(uri)?;
        if scope
            .drafts
            .binary_search_by(|(path, _)| path.as_str().cmp(uri))
            .is_ok()
        {
            return visit(uri, Projected::Draft);
        }
        let stamp = self
            .observe(self.files.authorized_digest(uri, epoch))?
            .ok_or(Error::Unavailable)?;
        self.check(&self.session.id)?;
        let (bytes, _lease) = self.current_store(scope, c, |store| {
            scope.verify(store)?;
            if scope.saved.section {
                let (marker, _) = scope.saved.marker.as_ref().ok_or(Error::Invalid)?;
                store
                    .read_section(&rt.budget, &scope.analysis.provider, uri, &stamp, marker)?
                    .ok_or(Error::Unavailable)
            } else {
                store
                    .probe(&rt.budget, &scope.analysis, uri, &stamp)?
                    .ok_or(Error::Unavailable)
            }
        })?;
        self.check(&self.session.id)?;
        self.current_store(scope, c, |store| scope.verify(store))?;
        visit(uri, Projected::Saved(&bytes))
    }
    pub(super) fn plan(
        &self,
        scope: &CandidateScope,
        marker: &str,
        q: CandidateQuery<'_>,
        names: bool,
        c: &Cancellation,
    ) -> Result<Option<ProjectionPlan>> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if scope
            .saved
            .marker
            .as_ref()
            .is_none_or(|(name, _)| name != marker)
        {
            return Ok(None);
        }
        if names
            && (!scope.saved.section
                || marker.contains(':')
                || marker.strip_prefix("names/v1/").is_none_or(str::is_empty))
        {
            return Ok(None);
        }
        let Some(count) = scope.saved.members else {
            return Ok(None);
        };
        self.check_query(scope, q, c)?;
        let Some(keys) = q.proven_keys.filter(|k| !k.is_empty()) else {
            return Ok(None);
        };
        let lease = self
            .session
            .rt
            .budget
            .reserve_spare(count.saturating_mul(std::mem::size_of::<(usize, u64)>()))?;
        let mut docs = Vec::with_capacity(count);
        self.matched(scope, keys, names.then_some(marker), c, |doc, entry| {
            let ranks = entry.ranks.as_ref().ok_or(Error::Invalid)?;
            docs.push((ranks[(doc % 32) as usize], doc));
            Ok(())
        })?;
        docs.sort_unstable_by(|a, b| b.cmp(a));
        self.check_query(scope, q, c)?;
        Ok(Some(ProjectionPlan {
            binding: scope.binding.clone(),
            coverage: Arc::downgrade(&scope.saved),
            pending: Some(PendingFiles { docs, lease }),
            draft: 0,
        }))
    }
    pub(super) fn next_file(
        &self,
        scope: &CandidateScope,
        plan: &mut ProjectionPlan,
        section: bool,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str, Projected<'_>) -> Result<()>,
    ) -> Result<bool> {
        // Take ownership before any check. Errors poison the continuation and
        // release all remaining leases, including cancellation during a callback.
        let mut pending = plan.pending.take().ok_or(Error::Stale)?;
        let check = || {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if section != scope.saved.section
                || !plan.binding.ptr_eq(&Arc::downgrade(&self.binding))
                || !plan.binding.ptr_eq(&scope.binding)
                || !plan.coverage.ptr_eq(&Arc::downgrade(&scope.saved))
            {
                return Err(Error::Stale);
            }
            self.check(&self.session.id)?;
            self.current_store(scope, c, |store| scope.verify(store))
        };
        check()?;
        let _scratch = if pending.docs.is_empty() {
            None
        } else {
            Some(self.session.rt.budget.reserve_spare(scope.saved.max_uri)?)
        };
        let saved = pending
            .docs
            .last()
            .map(|&(_, doc)| {
                self.current_store(scope, c, |store| {
                    store.candidate_uri(doc, &scope.analysis.provider)
                })
            })
            .transpose()?;
        let draft = scope.drafts.get(plan.draft).map(|(uri, _)| uri.as_str());
        // Sorted union. Equality consumes both paths and delivers only the draft.
        let next = match (saved.as_deref(), draft) {
            (Some(a), Some(b)) if b <= a => {
                if a == b {
                    pending.docs.pop();
                }
                plan.draft += 1;
                Some(b)
            }
            (Some(a), _) => {
                pending.docs.pop();
                Some(a)
            }
            (None, Some(b)) => {
                plan.draft += 1;
                Some(b)
            }
            (None, None) => None,
        };
        if let Some(uri) = next {
            check()?;
            let result = self.deliver(scope, uri, c, visit);
            check()?;
            result?;
        }
        let more = next.is_some();
        if pending.docs.is_empty() {
            pending.docs = Vec::new();
            pending.lease.reduce_to(0)?;
        }
        plan.pending = Some(pending);
        Ok(more)
    }

    pub(super) fn select(
        &self,
        scope: &CandidateScope,
        q: CandidateQuery<'_>,
        c: &Cancellation,
        visit: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        let check = || self.check_query(scope, q, c);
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
        for (uri, _) in &scope.drafts {
            emit(uri)?;
        }
        let mut saved = |uri: &str| {
            if scope
                .drafts
                .binary_search_by(|(path, _)| path.as_str().cmp(uri))
                .is_err()
            {
                emit(uri)?;
            }
            Ok::<_, Error>(())
        };
        for (uri, _) in &scope.saved.unconditional {
            saved(uri)?;
        }
        let _scratch = self.session.rt.budget.reserve_spare(scope.saved.max_uri)?;
        self.matched(scope, keys, None, c, |doc, _| {
            let uri = self.current_store(scope, c, |store| {
                store.candidate_uri(doc, &q.analysis.provider)
            })?;
            saved(&uri)
        })?;
        check()?;
        Ok(true)
    }
    fn check_query(
        &self,
        scope: &CandidateScope,
        q: CandidateQuery<'_>,
        c: &Cancellation,
    ) -> Result<()> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if q.revision != self.revision
            || !scope.binding.ptr_eq(&Arc::downgrade(&self.binding))
            || q.analysis != &scope.analysis
        {
            return Err(Error::Stale);
        }
        self.check(q.session)?;
        self.current_store(scope, c, |store| scope.verify(store))
    }
    fn matched(
        &self,
        scope: &CandidateScope,
        keys: &[String],
        names: Option<&str>,
        c: &Cancellation,
        mut emit: impl FnMut(u64, &Segment) -> Result<()>,
    ) -> Result<()> {
        for (&segment, entry) in &scope.saved.segments {
            self.check(&self.session.id)?;
            let mut matches = 0;
            for group in keys.chunks(u32::BITS as usize) {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                matches |= self.current_store(scope, c, |store| match names {
                    Some(marker) => store.matching_names(segment, marker, group, c),
                    None => store.matching_documents(segment, group, c),
                })? & entry.mask;
            }
            while matches != 0 {
                let doc = segment * 32 + u64::from(matches.trailing_zeros());
                matches &= matches - 1;
                emit(doc, entry)?;
            }
        }
        Ok(())
    }
}

impl CandidateScope {
    pub(super) fn partitioned(&self) -> bool {
        self.saved.members.is_some()
    }
    fn verify(&self, store: &Store) -> Result<()> {
        if self.data_version != store.data_version()? {
            return Err(Error::Stale);
        }
        Ok(())
    }
}

fn scope_bytes(id: &Analysis) -> usize {
    std::mem::size_of::<CandidateScope>()
        + std::mem::size_of::<SavedCoverage>()
        + id.provider.len()
        + id.config.len()
}
