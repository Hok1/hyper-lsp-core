use super::*;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[test]
fn saved_rows_overlap_and_publish_in_input_order() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(8_000_000));
    let id = key("concurrent");
    let c = Cancellation::default();
    {
        let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
        let gate = (Mutex::new(0), Condvar::new());
        rt.install(id.clone(), 4096, move |_, text, _| {
            let mut active = gate.0.lock().unwrap();
            *active += 1;
            gate.1.notify_all();
            let (active, _) = gate
                .1
                .wait_timeout_while(active, Duration::from_secs(4), |n| *n < 2)
                .unwrap();
            if *active < 2 {
                return Err(Error::Unavailable);
            }
            Ok(text.as_bytes().to_vec())
        })
        .unwrap();
        rt.apply(&[save(X, "one"), save(Y, "two")]).unwrap();
        let s = rt.session("a").unwrap();
        let views = [Y, X].map(|u| s.view(&id, u).unwrap());
        assert!(matches!(
            s.facts_batch_parallel(&views, &c, 0),
            Err(Error::Invalid)
        ));
        let rows = s
            .facts_batch_parallel(&views, &c, 2)
            .expect("both extractions must overlap");
        assert_eq!(rows[0].as_slice(), b"two");
        assert_eq!(rows[1].as_slice(), b"one");
        assert_eq!(rt.cache_stats().unwrap().writes, 2);
        assert!(budget.peak() >= rt.cache_stats().unwrap().reserved_bytes + (2 << 20));
        println!(
            "parallel {} peak={} active={}",
            rows.len(),
            budget.peak(),
            budget.in_use()
        );
    }
    assert_eq!(budget.in_use(), 0);
    let rt = dir.open();
    rt.install(id.clone(), 4096, |_, _, _| {
        panic!("warm batch must not extract")
    })
    .unwrap();
    rt.apply(&[save(X, "one"), save(Y, "two")]).unwrap();
    let s = rt.session("a").unwrap();
    let views = [X, Y].map(|u| s.view(&id, u).unwrap());
    let rows = s.facts_batch(&views, &c).unwrap();
    assert_eq!(rows[0].as_slice(), b"one");
    assert_eq!(rows[1].as_slice(), b"two");
    assert_eq!(rt.cache_stats().unwrap().hits, 2);
}

#[test]
fn insufficient_stack_room_uses_caller_without_dropping_rows() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("small");
    let caller = std::thread::current().id();
    rt.install(id.clone(), 4096, move |_, _, _| {
        assert_eq!(std::thread::current().id(), caller);
        Ok(vec![1])
    })
    .unwrap();
    rt.apply(&[save(X, "one"), save(Y, "two")]).unwrap();
    let s = rt.session("a").unwrap();
    let views = [X, Y].map(|u| s.view(&id, u).unwrap());
    assert_eq!(
        s.facts_batch_parallel(&views, &Cancellation::default(), usize::MAX)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
}

#[test]
fn late_failures_publish_no_prefix_and_release_claims() {
    for (mode, expected) in [
        ("cancel", Error::Cancelled),
        ("change", Error::Stale),
        ("revoke", Error::Denied),
        ("provider", Error::Unavailable),
    ] {
        let dir = CacheDir::new();
        let budget = Arc::new(Budget::new(8_000_000));
        let rt = Arc::new(Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap());
        let owner = Arc::downgrade(&rt);
        let id = key("late");
        let first = std::sync::atomic::AtomicBool::new(true);
        rt.install(id.clone(), 4096, move |uri, _, c| {
            if uri == Y && first.swap(false, Ordering::Relaxed) {
                match mode {
                    "cancel" => c.cancel(),
                    "change" => owner.upgrade().unwrap().apply(&[save(X, "new")])?,
                    "revoke" => owner.upgrade().unwrap().try_revoke()?,
                    _ => return Err(Error::Unavailable),
                }
            }
            Ok(vec![1])
        })
        .unwrap();
        rt.apply(&[save(X, "one"), save(Y, "two")]).unwrap();
        let s = rt.session("a").unwrap();
        let views = || [X, Y].map(|u| s.view(&id, u).unwrap());
        let err = s
            .facts_batch_parallel(&views(), &Cancellation::default(), 2)
            .err();
        assert_eq!(err, Some(expected), "{mode}");
        if mode != "revoke" {
            assert_eq!(rt.cache_stats().unwrap().writes, 0);
            assert_eq!(
                s.facts_batch(&views(), &Cancellation::default())
                    .unwrap()
                    .len(),
                2
            );
            assert_eq!(rt.cache_stats().unwrap().writes, 2);
        }
        drop(s);
        drop(rt);
        assert_eq!(budget.in_use(), 0);
    }
}

#[test]
fn elastic_retry_after_join_keeps_recursive_call_guard() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(4_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
    let id = key("elastic");
    let s = Arc::new(rt.session("a").unwrap());
    let weak = Arc::downgrade(&s);
    rt.install_elastic(id.clone(), move |_, _, c, out| {
        let _scratch = out.scratch(2_000_000)?;
        let session = weak.upgrade().unwrap();
        assert!(matches!(session.facts_batch(&[], c), Err(Error::Conflict)));
        out.append(b"fact")
    })
    .unwrap();
    rt.apply(&[save(X, "one"), save(Y, "two")]).unwrap();
    let views = [X, Y].map(|u| s.view(&id, u).unwrap());
    let rows = s
        .facts_batch_parallel(&views, &Cancellation::default(), 2)
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(budget.denials() > 0);
    assert!(budget.peak() <= 4_000_000);
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
}

#[test]
fn pressure_releases_later_successes_before_retrying_in_input_order() {
    for lanes in [1, 2] {
        let dir = CacheDir::new();
        let budget = Arc::new(Budget::new(5_000_000));
        let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, 12_000_000).unwrap();
        let id = key("suffix");
        let s = Arc::new(rt.session("a").unwrap());
        let weak = Arc::downgrade(&s);
        let other = id.clone();
        let gate = (Mutex::new(0), Condvar::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let attempts = calls.clone();
        rt.install_elastic(id.clone(), move |uri, _, c, out| {
            let initial = attempts.fetch_add(1, Ordering::SeqCst) < 2;
            if lanes == 2 && initial {
                let mut count = gate.0.lock().unwrap();
                *count += 1;
                gate.1.notify_all();
                let (count, _) = gate
                    .1
                    .wait_timeout_while(count, Duration::from_secs(4), |n| *n < 2)
                    .unwrap();
                assert_eq!(*count, 2);
                drop(count);
                if uri == X {
                    let session = weak.upgrade().unwrap();
                    let peer = session.view(&other, Y)?;
                    assert!(matches!(session.facts(&peer, c), Err(Error::Conflict)));
                }
            }
            if uri == X {
                let _scratch = out.scratch(4_000_000)?;
                out.append(b"x")
            } else {
                out.reserve_output(1_000_000)?;
                for _ in 0..1000 {
                    out.append(&[1; 1000])?;
                }
                Ok(())
            }
        })
        .unwrap();
        rt.apply(&[save(X, "one"), save(Y, "two")]).unwrap();
        let views = [X, Y].map(|u| s.view(&id, u).unwrap());
        let rows = s
            .facts_batch_parallel(&views, &Cancellation::default(), lanes)
            .expect("affordable in serial order");
        assert_eq!(rows[0].as_slice(), b"x");
        assert_eq!(rows[1].as_slice().len(), 1_000_000);
        assert_eq!(calls.load(Ordering::SeqCst), lanes * 2);
        assert_eq!(rt.cache_stats().unwrap().writes, 2);
        println!(
            "suffix lanes={lanes} peak={} active={}",
            budget.peak(),
            budget.in_use()
        );
    }
}
