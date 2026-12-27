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
use std::sync::{Condvar, Mutex};
struct Work<K> {
    queue: Queue<K>,
    stop: bool,
}
/// One explicitly started worker. Jobs must cooperate with cancellation.
/// Missed or interrupted work is signalled through needs_rescan.
pub struct Worker<K> {
    state: Arc<(Mutex<Work<K>>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl<K: Ord + Clone + Send + 'static> Worker<K> {
    pub fn new(
        capacity: usize,
        budget: Arc<Budget>,
        bytes: usize,
        mut job: impl FnMut(K, &Cancellation) + Send + 'static,
    ) -> Result<Self> {
        let state = Arc::new((
            Mutex::new(Work {
                queue: Queue::new(capacity),
                stop: false,
            }),
            Condvar::new(),
        ));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("hyper-index".into())
            .spawn(move || {
                let (lock, wake) = &*shared;
                let mut work = lock.lock().unwrap();
                loop {
                    while !work.stop && work.queue.pending.is_empty() {
                        work = wake.wait(work).unwrap()
                    }
                    if work.stop {
                        return;
                    }
                    let (key, cancel) = work.queue.start().unwrap();
                    drop(work);
                    let outcome = budget.reserve(bytes).map(|_lease| {
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(key, &cancel)))
                    });
                    work = lock.lock().unwrap();
                    work.queue.active = None;
                    if cancel.cancelled() || outcome.is_err() {
                        work.queue.overflow = true
                    }
                    if matches!(outcome, Ok(Err(_))) {
                        work.stop = true;
                        work.queue.overflow = true
                    }
                    wake.notify_all();
                }
            })
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            state,
            thread: Some(thread),
        })
    }
    pub fn push(&self, key: K, priority: Priority) -> Result<()> {
        let mut work = self.state.0.lock().unwrap();
        if work.stop {
            return Err(Error::Unavailable);
        }
        work.queue.push(key, priority)?;
        self.state.1.notify_all();
        Ok(())
    }
    pub fn wait_idle(&self) {
        let (lock, wake) = &*self.state;
        let mut work = lock.lock().unwrap();
        while !work.stop && (!work.queue.pending.is_empty() || work.queue.active.is_some()) {
            work = wake.wait(work).unwrap()
        }
    }
    pub fn needs_rescan(&self) -> bool {
        self.state.0.lock().unwrap().queue.needs_rescan()
    }
    pub fn take_rescan(&self) -> bool {
        let mut w = self.state.0.lock().unwrap();
        std::mem::take(&mut w.queue.overflow)
    }
}
impl<K> Drop for Worker<K> {
    fn drop(&mut self) {
        let mut w = self.state.0.lock().unwrap();
        w.stop = true;
        if let Some((_, token)) = &w.queue.active {
            token.cancel()
        }
        self.state.1.notify_all();
        drop(w);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
/// Keep the charge until the last reader releases the value.
pub struct Cached<T> {
    value: T,
    _lease: Lease,
}
impl<T> std::ops::Deref for Cached<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
/// Small, bounded cache for immutable extracted facts, never whole-project ASTs.
pub struct HotCache<K, T> {
    budget: Arc<Budget>,
    capacity: usize,
    clock: u64,
    items: BTreeMap<K, (u64, Arc<Cached<T>>)>,
}
impl<K: Ord + Clone, T> HotCache<K, T> {
    pub fn new(budget: Arc<Budget>, capacity: usize) -> Self {
        Self {
            budget,
            capacity,
            clock: 0,
            items: BTreeMap::new(),
        }
    }
    pub fn get(&mut self, key: &K) -> Option<Arc<Cached<T>>> {
        let (stamp, value) = self.items.get_mut(key)?;
        self.clock += 1;
        *stamp = self.clock;
        Some(value.clone())
    }
    pub fn reclaim(&mut self) {
        self.items.clear()
    }
    pub fn insert(&mut self, key: K, value: T, bytes: usize) -> Result<()> {
        self.insert_with(key, bytes, || value)
    }
    pub fn insert_with(&mut self, key: K, bytes: usize, build: impl FnOnce() -> T) -> Result<()> {
        if self.capacity == 0 {
            return Err(Error::BudgetExceeded);
        }
        self.items.remove(&key);
        let lease = loop {
            if self.items.len() < self.capacity
                && let Ok(lease) = self.budget.reserve_spare(bytes)
            {
                break lease;
            }
            let victim = self
                .items
                .iter()
                .filter(|(_, (_, v))| Arc::strong_count(v) == 1)
                .min_by_key(|(_, (age, _))| *age)
                .map(|(k, _)| k.clone())
                .ok_or(Error::BudgetExceeded)?;
            self.items.remove(&victim);
        };
        self.clock += 1;
        self.items.insert(
            key,
            (
                self.clock,
                Arc::new(Cached {
                    value: build(),
                    _lease: lease,
                }),
            ),
        );
        Ok(())
    }
}
