use super::*;
use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

const STACK: usize = 2 << 20;

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn active() -> bool {
    ACTIVE.get()
}

struct Lane;
impl Drop for Lane {
    fn drop(&mut self) {
        ACTIVE.set(false);
    }
}

impl State {
    pub(super) fn release_batch_claim(&mut self, view: &View) {
        if let Some(cell) = self.slots.get_mut(&view.key)
            && Weak::ptr_eq(&Arc::downgrade(&cell.identity), &view.slot)
        {
            cell.owner = None;
        }
    }
}

impl Session {
    pub(super) fn prepare_batch(
        &self,
        views: &[View],
        cancel: &Cancellation,
        workers: usize,
        results: &mut Vec<Arc<Facts>>,
        staged: &mut Vec<(usize, [u8; 32])>,
    ) -> Result<()> {
        let lanes = workers.min(views.len());
        if lanes == 1 {
            for (i, view) in views.iter().enumerate() {
                let mut digest = None;
                results.push(self.resolve(view, cancel, Some(&mut digest))?);
                if let Some(hash) = digest {
                    staged.push((i, hash));
                }
            }
            return Ok(());
        }

        let budget = &self.rt.budget;
        let work = {
            let state = self.rt.state.lock().unwrap();
            views
                .iter()
                .filter_map(|v| state.analyzers.get(&v.key.0))
                .map(|a| a.bytes)
                .max()
                .unwrap_or(0)
        };
        let mut slots: Vec<_> = views.iter().map(|_| OnceLock::new()).collect();
        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let resolve = |view: &View| {
            // Claims can outlive their helper thread. A retry on the caller
            // must never wait for one of those claims to be published.
            ACTIVE.set(true);
            let _lane = Lane;
            let mut digest = None;
            self.resolve(view, cancel, Some(&mut digest))
                .map(|data| (data, digest))
        };
        let run = || {
            while !failed.load(Ordering::Acquire) && !cancel.cancelled() {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(view) = views.get(i) else { break };
                let row = resolve(view);
                if row.is_err() {
                    failed.store(true, Ordering::Release);
                }
                let _ = slots[i].set(row);
            }
        };
        let before = budget.denials();
        let mut outcome = Ok(());
        let parallel = thread::scope(|scope| {
            let mut helpers = Vec::new();
            for n in 1..lanes {
                if cancel.cancelled()
                    || failed.load(Ordering::Acquire)
                    || next.load(Ordering::Relaxed) >= views.len()
                    || budget.capacity().saturating_sub(budget.in_use())
                        < STACK.saturating_add(work.saturating_mul(n + 1))
                {
                    break;
                }
                let Ok(stack) = budget.reserve_spare(STACK) else {
                    break;
                };
                let Ok(handle) = thread::Builder::new()
                    .stack_size(STACK)
                    .spawn_scoped(scope, run)
                else {
                    break;
                };
                helpers.push((handle, stack));
            }
            run();
            let parallel = !helpers.is_empty();
            for (handle, _stack) in helpers {
                if handle.join().is_err() {
                    outcome = Err(Error::Unavailable);
                }
            }
            parallel
        });
        // Elastic growth can exceed the initial reservation. After stacks
        // return, never retry a non-pressure failure.
        let retry = parallel
            && budget.denials() != before
            && slots
                .iter()
                .all(|s| !matches!(s.get(), Some(Err(e)) if *e != Error::BudgetExceeded));
        // Out-of-order successes can pin enough output to block a scratch
        // request that fits in serial order. Keep only the contiguous prefix.
        if retry
            && outcome.is_ok()
            && !cancel.cancelled()
            && let Some(first) = slots.iter().position(|s| matches!(s.get(), Some(Err(_))))
        {
            let mut state = self.rt.state.lock().unwrap();
            for (view, slot) in views[first..].iter().zip(slots.drain(first..)) {
                if let Some(Ok((_, Some(_)))) = slot.into_inner() {
                    state.release_batch_claim(view);
                }
            }
            self.rt.ready.notify_all();
        }
        // Drain even after errors so publication releases every staged claim.
        let mut prepared = slots.into_iter();
        for (i, view) in views.iter().enumerate() {
            let row = match prepared.next() {
                Some(slot) => match slot.into_inner() {
                    Some(row) => row,
                    None => continue,
                },
                None if outcome.is_ok() => resolve(view),
                None => break,
            };
            match row {
                Ok((data, digest)) => {
                    results.push(data);
                    if let Some(hash) = digest {
                        staged.push((i, hash));
                    }
                }
                Err(e) => outcome = Err(e),
            }
        }
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        outcome?;
        if results.len() != views.len() {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
}
