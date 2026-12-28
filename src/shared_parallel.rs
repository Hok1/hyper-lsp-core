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
        let slots: Vec<_> = views.iter().map(|_| OnceLock::new()).collect();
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
        // return, retry only missing rows, never a non-pressure failure.
        let retry = parallel
            && budget.denials() != before
            && slots
                .iter()
                .all(|s| !matches!(s.get(), Some(Err(e)) if *e != Error::BudgetExceeded));
        // Drain even after errors so publication releases every staged claim.
        for (i, slot) in slots.into_iter().enumerate() {
            let row = match slot.into_inner() {
                Some(Ok(ready)) => Ok(ready),
                _ if retry && outcome.is_ok() && !cancel.cancelled() => resolve(&views[i]),
                Some(Err(e)) => Err(e),
                None => continue,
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
