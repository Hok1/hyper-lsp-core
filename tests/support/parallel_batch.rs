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
