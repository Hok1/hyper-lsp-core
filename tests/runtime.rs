use hyper_lsp_core::scheduler::*;
#[test]
fn bounded_priority_queue_coalesces_large_rescan() {
    let mut q = Queue::new(128);
    for i in 0..100000 {
        let _ = q.push(i, Priority::Background);
    }
    assert!(q.needs_rescan());
    let (_, token) = q.start().unwrap();
    q.push(42, Priority::Visible).unwrap();
    q.push(42, Priority::Jump).unwrap();
    assert!(token.cancelled());
    assert_eq!(q.start().unwrap().0, 42);
    let mut count = 0;
    while let Some((id, _)) = q.start() {
        assert_ne!(id, 42);
        count += 1;
    }
    assert_eq!(count, 126);
}
#[cfg(feature = "parser")]
#[test]
fn malformed_syntax_is_partial_and_over_budget_is_rejected() {
    use hyper_lsp_core::*;
    let lang = tree_sitter_json::LANGUAGE.into();
    let c = Cancellation::default();
    let parse = |max| {
        parser::parse(
            &lang,
            "[1,",
            max,
            std::time::Duration::from_secs(1),
            &c,
            |node| node.kind().to_owned(),
        )
    };
    assert_eq!(parse(2), Err(Error::BudgetExceeded));
    assert_eq!(parse(3), Ok(("document".into(), false)));
    c.cancel();
    assert_eq!(parse(3), Err(Error::Cancelled));
}
#[test]
fn repeated_events_flush_after_quiet_period_or_hard_deadline() {
    use std::time::Duration;
    let ms = Duration::from_millis;
    let mut batch = Events::new(2);
    batch.notify(ms(0), "a");
    batch.notify(ms(250), "a");
    assert_eq!(batch.flush(ms(549)), None);
    assert_eq!(batch.flush(ms(550)), Some(Batch::Paths(vec!["a"])));
    for i in 0..=10 {
        batch.notify(ms(1000 + i * 100), "b")
    }
    assert_eq!(batch.flush(ms(2000)), Some(Batch::Paths(vec!["b"])));
    for key in ["1", "2", "3"] {
        batch.notify(ms(3000), key)
    }
    assert_eq!(batch.flush(ms(3300)), Some(Batch::Rescan));
}
#[test]
fn worker_preempts_and_releases_lease_on_idle() {
    use hyper_lsp_core::Budget;
    use std::{
        sync::{Arc, mpsc},
        time::Duration,
    };
    let budget = Arc::new(Budget::new(20));
    let (tx, rx) = mpsc::channel();
    let worker = Worker::new(8, budget.clone(), 20, move |key, cancel| {
        tx.send(key).unwrap();
        if key == 1 {
            while !cancel.cancelled() {
                std::thread::yield_now()
            }
        }
    })
    .unwrap();
    worker.push(1, Priority::Background).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    assert!(budget.reserve(1).is_err());
    worker.push(2, Priority::Jump).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
    worker.wait_idle();
    assert!(budget.reserve(20).is_ok());
    assert!(worker.needs_rescan());
}
#[test]
fn hot_cache_preserves_pins_and_yields_idle_budget() {
    use hyper_lsp_core::*;
    use std::sync::Arc;
    let budget = Arc::new(Budget::new(10));
    let mut cache = HotCache::new(budget.clone(), 2);
    cache.insert(1, "one", 5).unwrap();
    cache.insert(2, "two", 5).unwrap();
    let pin = cache.get(&1).unwrap();
    cache.insert(3, "three", 5).unwrap();
    assert!(cache.get(&2).is_none());
    assert_eq!(**pin, "one");
    cache.reclaim();
    assert!(budget.reserve(6).is_err());
    drop(pin);
    assert!(budget.reserve(10).is_ok());
}
#[test]
fn desktop_can_observe_lease_pressure_without_retaining_tasks() {
    use hyper_lsp_core::Budget;
    let budget = Budget::new(100);
    let a = budget.reserve(60).unwrap();
    assert!(budget.reserve(41).is_err());
    let b = budget.reserve(20).unwrap();
    assert_eq!(budget.in_use(), 80);
    drop(a);
    drop(b);
    assert_eq!(budget.in_use(), 0);
    assert_eq!(budget.peak(), 80);
    assert_eq!(budget.denials(), 1);
}

#[test]
fn contention_allows_retry_and_only_impossible_requests_exceed_capacity() {
    use hyper_lsp_core::{AdmissionFailure, Budget};
    let pool = Budget::new(100);
    let foreground = pool.admit(60).unwrap();
    assert!(matches!(pool.admit(50), Err(AdmissionFailure::Busy)));
    assert!(matches!(
        pool.admit(101),
        Err(AdmissionFailure::ExceedsCapacity)
    ));
    assert_eq!(pool.in_use(), 60);
    drop(foreground);
    drop(pool.admit(100).unwrap());
    assert_eq!(pool.in_use(), 0);
}
