//! Public consumer checks. No additional runtime or persistent cache.
use hyper_lsp_core::{shared::*, *};
use std::sync::Arc;

const ROOT: &str = "file:///fixture/";
const FILE: &str = "file:///fixture/Api.java";

fn save(text: Arc<str>) -> Change {
    Change::Saved {
        uri: FILE.into(),
        text,
    }
}

#[test]
fn source_admission_precedes_io_and_shares_worker_and_fact_budget() {
    let budget = Arc::new(Budget::new(8192));
    let a = Runtime::new("workspace/tree-a/grant1", ROOT, budget.clone()).unwrap();
    let b = Runtime::new("workspace/tree-b/grant2", ROOT, budget.clone()).unwrap();
    let worker = budget.reserve(1024).unwrap();
    // The trusted owner can reserve the known file length before loading it.
    // Keep the lease until the last snapshot and the owning runtime are gone.
    let source = budget.reserve(4096).unwrap();
    let text: Arc<str> = "a".repeat(4096).into();
    let weak = Arc::downgrade(&text);
    a.apply(&[save(text)]).unwrap();
    let s = a.session("one").unwrap();
    let t = a.session("two").unwrap();
    let held = s.read("one", FILE).unwrap();
    assert!(Arc::ptr_eq(&held.text, &t.read("two", FILE).unwrap().text));
    let other = b.session("one").unwrap();
    assert!(matches!(other.read("one", FILE), Err(Error::Missing)));
    assert!(matches!(budget.reserve(4096), Err(Error::BudgetExceeded)));
    let spec = Analysis {
        provider: "probe".into(),
        version: 1,
        config: "default".into(),
    };
    a.install(spec.clone(), 3072, |_, text, _| {
        Ok(text.len().to_le_bytes().to_vec())
    })
    .unwrap();
    let v = s.view(&spec, FILE).unwrap();
    assert_eq!(
        s.facts(&v, &Cancellation::default()).unwrap().as_slice(),
        4096usize.to_le_bytes()
    );
    println!(
        "source fixture peak={} held={}",
        budget.peak(),
        budget.in_use()
    );
    assert_eq!(budget.peak(), 8192);
    drop((s, t));
    println!("source fixture detached={}", budget.in_use());
    assert_eq!(budget.in_use(), 5120);
    drop(a);
    assert!(weak.upgrade().is_some());
    drop(held);
    assert!(weak.upgrade().is_none());
    drop((worker, source));
    println!("source fixture released={}", budget.in_use());
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn same_request_can_decode_a_shared_payload_once_but_must_check_generation() {
    // Use the public H1 response as a sample opaque payload. No project bindings.
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap();
    let budget = Arc::new(Budget::new(64 * 1024));
    let rt = Runtime::new("workspace/tree-a/grant", ROOT, budget.clone()).unwrap();
    let spec = Analysis {
        provider: "probe".into(),
        version: 1,
        config: "fixture".into(),
    };
    let data = serde_json::to_vec(&fixture["response"]).unwrap();
    rt.install(spec.clone(), 8192, move |_, _, _| Ok(data.clone()))
        .unwrap();
    rt.apply(&[save(
        fixture["documents"]["Api.java"].as_str().unwrap().into(),
    )])
    .unwrap();
    let s = rt.session("a").unwrap();
    let revision = s.revision();
    let view = s.view(&spec, FILE).unwrap();
    let c = Cancellation::default();
    let first = s.facts(&view, &c).unwrap();
    let second = s.facts(&view, &c).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    // One bounded request-local decode can feed both consumers.
    let decode = s.reserve(8192).unwrap();
    let page: Page = serde_json::from_slice(first.as_slice()).unwrap();
    let item = &page.items[0];
    assert_eq!(item.name, "run");
    assert_eq!(item.range.start.character, 21);
    assert_eq!(s.revision(), revision);
    rt.invalidate(&spec, &[FILE]).unwrap();
    assert_ne!(s.revision(), revision);
    assert!(matches!(s.facts(&view, &c), Err(Error::Stale)));
    drop((first, second, page, decode));
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn opposing_worktree_pressure_finishes_without_waiting_on_a_peer_lock() {
    use std::{
        sync::{Barrier, mpsc},
        time::Duration,
    };

    let budget = Arc::new(Budget::new(512));
    let pinned = budget.reserve(512).unwrap();
    let views = ["one", "two"].map(|scope| {
        let rt = Runtime::new(scope, ROOT, budget.clone()).unwrap();
        rt.session("a").unwrap()
    });
    let start = Arc::new(Barrier::new(2));
    let (tx, rx) = mpsc::channel();
    let tasks = views.map(|session| {
        let start = start.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            for _ in 0..128 {
                start.wait();
                assert!(matches!(session.reserve(1), Err(Error::BudgetExceeded)));
            }
            tx.send(session).unwrap();
        })
    });
    drop(tx);
    // A blocking second lock would also try to re-enter the caller's lock.
    // Avoid a scoped join on timeout so that the regression fails promptly.
    let a = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let b = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    for task in tasks {
        task.join().unwrap();
    }
    assert_eq!(budget.in_use(), 512);
    drop(pinned);
    let left = a.reserve(256).unwrap();
    let right = b.reserve(256).unwrap();
    assert_eq!(budget.peak(), 512);
    drop((left, right));
    assert_eq!(budget.in_use(), 0);
}
