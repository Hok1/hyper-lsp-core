use super::*;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Jump,
    Visible,
    Background,
}
/// Single cooperative worker. A full queue signals that the host must reconcile.
pub struct Queue<K> {
    capacity: usize,
    overflow: bool,
    pending: BTreeSet<(Priority, K)>,
    keys: BTreeMap<K, Priority>,
    active: Option<(Priority, Cancellation)>,
}
impl<K: Ord + Clone> Queue<K> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            overflow: false,
            pending: BTreeSet::new(),
            keys: BTreeMap::new(),
            active: None,
        }
    }
    pub fn needs_rescan(&self) -> bool {
        self.overflow
    }
    pub fn reconciled(&mut self) {
        self.overflow = false
    }
    pub fn push(&mut self, key: K, priority: Priority) -> Result<()> {
        if let Some(&p) = self.keys.get(&key) {
            if p <= priority {
                return Ok(());
            }
            self.pending.remove(&(p, key.clone()));
        } else if self.pending.len() >= self.capacity {
            self.overflow = true;
            if !self.pending.last().is_some_and(|(p, _)| *p > priority) {
                return Err(Error::BudgetExceeded);
            }
            let (_, evicted) = self.pending.pop_last().unwrap();
            self.keys.remove(&evicted);
        }
        self.keys.insert(key.clone(), priority);
        self.pending.insert((priority, key));
        if let Some((p, token)) = &self.active
            && priority < *p
        {
            token.cancel()
        }
        Ok(())
    }
    /// Called by the worker after the previous job has returned.
    pub fn start(&mut self) -> Option<(K, Cancellation)> {
        self.active = None;
        let (priority, key) = self.pending.pop_first()?;
        self.keys.remove(&key);
        let token = Cancellation::default();
        self.active = Some((priority, token.clone()));
        Some((key, token))
    }
}
use std::time::Duration;
#[derive(Debug, PartialEq, Eq)]
pub enum Batch<K> {
    Paths(Vec<K>),
    Rescan,
}
/// Feed paths from one watcher, including both sides of a rename.
/// Poll flush on a timer even when the watcher goes quiet.
pub struct Events<K> {
    capacity: usize,
    keys: BTreeSet<K>,
    first: Option<Duration>,
    last: Duration,
    lost: bool,
}
impl<K: Ord> Events<K> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            keys: BTreeSet::new(),
            first: None,
            last: Duration::ZERO,
            lost: false,
        }
    }
    pub fn notify(&mut self, now: Duration, path: K) {
        self.first.get_or_insert(now);
        self.last = now;
        if !self.lost {
            self.keys.insert(path);
            if self.keys.len() > self.capacity {
                self.lost = true;
                self.keys.clear()
            }
        }
    }
    pub fn flush(&mut self, now: Duration) -> Option<Batch<K>> {
        let first = self.first?;
        if now.saturating_sub(first) < Duration::from_secs(1)
            && now.saturating_sub(self.last) < Duration::from_millis(300)
        {
            return None;
        }
        self.first = None;
        Some(if std::mem::take(&mut self.lost) {
            Batch::Rescan
        } else {
            Batch::Paths(std::mem::take(&mut self.keys).into_iter().collect())
        })
    }
}
