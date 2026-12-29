//! Lease-aware output for dynamically sized file-local analysis.
use super::*;
use std::io;

type Elastic = dyn Fn(&str, &str, &Cancellation, &mut FactWriter<'_>) -> Result<()> + Send + Sync;
pub(super) enum Extraction {
    Fixed(Box<Extract>),
    Elastic(Box<Elastic>),
}

pub(super) struct Projection {
    #[cfg_attr(not(all(windows, feature = "sqlite")), allow(dead_code))]
    pub(super) keys: Vec<String>,
    #[cfg(all(windows, feature = "sqlite"))]
    pub(super) section: Option<(String, Vec<u8>, Lease)>,
    _lease: Lease,
}
#[cfg(all(windows, feature = "sqlite"))]
impl Projection {
    pub(super) fn section(&self) -> Option<(&str, &[u8])> {
        self.section
            .as_ref()
            .map(|(m, b, _)| (m.as_str(), b.as_slice()))
    }
}
/// One extraction. Scratch leases are independent of the returned payload.
/// Reserve scratch before building temporary state and drop it when freed.
/// Any failed reservation or write aborts publication, even if ignored.
pub struct FactWriter<'a> {
    rt: &'a Runtime,
    cancel: &'a Cancellation,
    lease: &'a mut Lease,
    projection: Option<&'a mut Option<Projection>>,
    bytes: Vec<u8>,
    failure: Option<Error>,
}
impl FactWriter<'_> {
    /// True when extracting an authorized saved source for a persistent store.
    /// Includes foreground misses. Drafts and memory-only reads never opt in.
    pub fn wants_candidate_keys(&self) -> bool {
        self.projection.is_some()
    }
    /// Submit the provider's complete file-local candidate keys once while
    /// the parsed tree is live. Single and batch writes share the same transaction rules.
    /// Missing projection is unknown, distinct from a proven empty set.
    /// Include the key scheme in Analysis identity. Caller budgets its inputs.
    pub fn candidate_keys(&mut self, keys: &[String]) -> Result<()> {
        self.check()?;
        let Some(slot) = self.projection.as_ref() else {
            return Ok(());
        };
        if slot.is_some() {
            return self.fail(Error::Invalid);
        }
        let bytes = keys.iter().fold(std::mem::size_of_val(keys), |n, k| {
            n.saturating_add(k.len())
        });
        let lease = self.scratch(bytes.max(1))?;
        let mut copy = Vec::with_capacity(keys.len());
        for k in keys {
            self.check()?;
            copy.push(k.clone());
        }
        // SQLite BINARY text order equals UTF-8 byte order. Seal the input
        // rather than assuming that whatever was written was complete.
        copy.sort_unstable();
        copy.dedup();
        **self.projection.as_mut().unwrap() = Some(Projection {
            keys: copy,
            #[cfg(all(windows, feature = "sqlite"))]
            section: None,
            _lease: lease,
        });
        Ok(())
    }
    /// Attach one opaque, independently readable section after candidate_keys.
    /// Its versioned completeness marker must be present in that sealed key set.
    /// The caller leases its input; Core holds a separate copy until commit.
    #[cfg(all(windows, feature = "sqlite"))]
    pub fn candidate_section(&mut self, marker: &str, bytes: &[u8]) -> Result<()> {
        self.check()?;
        if self.projection.is_none() {
            return Ok(());
        }
        let lease = self.scratch(marker.len().saturating_add(bytes.len()))?;
        let Some(p) = self.projection.as_deref_mut().and_then(Option::as_mut) else {
            return self.fail(Error::Invalid);
        };
        if marker.is_empty()
            || p.section.is_some()
            || p.keys.binary_search_by(|k| k.as_str().cmp(marker)).is_err()
        {
            return self.fail(Error::Invalid);
        }
        p.section = Some((marker.to_owned(), bytes.to_vec(), lease));
        Ok(())
    }
    fn fail<T>(&mut self, error: Error) -> Result<T> {
        Err(self.failure.get_or_insert(error).clone())
    }
    fn check(&mut self) -> Result<()> {
        if let Some(e) = &self.failure {
            return Err(e.clone());
        }
        if self.cancel.cancelled() {
            return self.fail(Error::Cancelled);
        }
        Ok(())
    }
    /// Reserve concurrent temporary workspace, excluding the encoded output.
    pub fn scratch(&mut self, bytes: usize) -> Result<Lease> {
        self.check()?;
        let result = self
            .rt
            .state
            .lock()
            .unwrap()
            .reserve(&self.rt.budget, bytes);
        result.or_else(|e| self.fail(e))
    }
    /// Absolute capacity. A known encoded length avoids growth copies.
    pub fn reserve_output(&mut self, total: usize) -> Result<()> {
        self.grow(total, total)
    }
    fn grow(&mut self, total: usize, preferred: usize) -> Result<()> {
        self.check()?;
        if total <= self.bytes.capacity() {
            return Ok(());
        }
        // Both buffers are live during growth. Keep both charged until the
        // old allocation is gone, then move the new lease into Facts.
        let Some(cost) = total.checked_add(std::mem::size_of::<Facts>()) else {
            return self.fail(Error::BudgetExceeded);
        };
        // Speculative spare capacity must never evict another file or
        // prevent an otherwise affordable write.
        let spare = if preferred > total {
            preferred
                .checked_add(std::mem::size_of::<Facts>())
                .and_then(|n| self.rt.budget.reserve_spare(n).ok())
        } else {
            None
        };
        let (total, lease) = match spare {
            Some(lease) => (preferred, lease),
            None => (total, self.scratch(cost)?),
        };
        let mut next = Vec::new();
        if next.try_reserve_exact(total).is_err() {
            return self.fail(Error::BudgetExceeded);
        }
        next.extend_from_slice(&self.bytes);
        self.bytes = next;
        *self.lease = lease;
        Ok(())
    }
    // A completed stream can stay pinned until the last row of a batch.
    // Copy at most three bytes per byte reclaimed. Charge both buffers,
    // without evicting peers or failing an already successful extraction.
    fn compact(&mut self) {
        let len = self.bytes.len();
        let slack = self.bytes.capacity() - len;
        if slack == 0 || len > slack.saturating_mul(3) {
            return;
        }
        let Ok(_copy) = self.rt.budget.reserve_spare(len) else {
            return;
        };
        let mut tight = Vec::new();
        if tight.try_reserve_exact(len).is_ok() {
            tight.extend_from_slice(&self.bytes);
            self.bytes = tight;
        }
    }
    pub fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.check()?;
        let Some(required) = self.bytes.len().checked_add(bytes.len()) else {
            return self.fail(Error::BudgetExceeded);
        };
        if required > self.bytes.capacity() {
            let preferred = required.max(
                self.bytes
                    .capacity()
                    .saturating_mul(2)
                    .min(required.saturating_add(256 * 1024)),
            );
            self.grow(required, preferred)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}
impl io::Write for FactWriter<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.append(b)
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check().map_err(|e| io::Error::other(format!("{e:?}")))
    }
}
impl Runtime {
    /// Opt in to leased streaming output. Same cancellation and reentrancy
    /// rules as install. The provider still accounts for opaque parser memory.
    pub fn install_elastic(
        &self,
        id: Analysis,
        extract: impl Fn(&str, &str, &Cancellation, &mut FactWriter<'_>) -> Result<()>
        + Send
        + Sync
        + 'static,
    ) -> Result<()> {
        self.register(
            id,
            std::mem::size_of::<Facts>(),
            Extraction::Elastic(Box::new(extract)),
        )
    }
}
impl Analyzer {
    pub(super) fn run(
        &self,
        rt: &Runtime,
        uri: &str,
        text: &str,
        c: &Cancellation,
        lease: &mut Lease,
        projection: Option<&mut Option<Projection>>,
    ) -> Result<Vec<u8>> {
        match &self.extract {
            Extraction::Fixed(f) => f(uri, text, c),
            Extraction::Elastic(f) => {
                let mut out = FactWriter {
                    rt,
                    cancel: c,
                    lease,
                    projection,
                    bytes: Vec::new(),
                    failure: None,
                };
                let result = f(uri, text, c, &mut out);
                out.check()?;
                result?;
                out.compact();
                Ok(out.bytes)
            }
        }
    }
}
#[cfg(all(windows, feature = "sqlite"))]
impl State {
    pub(super) fn load_facts(
        &mut self,
        budget: &Budget,
        analyzer: &Analyzer,
        uri: &str,
        source: &[u8; 32],
        lease: &mut Lease,
    ) -> Result<Option<Vec<u8>>> {
        let Some(store) = self.store.as_mut() else {
            return Ok(None);
        };
        let header = std::mem::size_of::<Facts>();
        let mut max = analyzer.bytes.saturating_sub(header);
        let elastic = matches!(analyzer.extract, Extraction::Elastic(_));
        if elastic {
            match store.payload_len(&analyzer.id, uri, source) {
                Ok(Some(len)) => {
                    max = len;
                    *lease = self.reserve(
                        budget,
                        header.checked_add(len).ok_or(Error::BudgetExceeded)?,
                    )?;
                }
                Ok(None) => {}
                Err(e) => store.record(e),
            }
        }
        let data = self
            .store
            .as_mut()
            .unwrap()
            .load(&analyzer.id, uri, source, max);
        if elastic && data.is_none() {
            lease.reduce_to(header)?
        }
        Ok(data)
    }
}
