use hyper_lsp_core::{shared::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
fn setup() -> (Runtime, Analysis, Arc<Budget>, Arc<AtomicUsize>) {
    let budget = Arc::new(Budget::new(100_000_000));
    let rt = Runtime::new("W/tree/grant", "file:///root/", budget.clone()).unwrap();
    let id = Analysis {
        provider: "rust-fixture".into(),
        config: "crate".into(),
        version: 1,
    };
    let parses = Arc::new(AtomicUsize::new(0));
    let calls = parses.clone();
    rt.install(id.clone(), 4096, move |_, text, _| {
        calls.fetch_add(1, SeqCst);
        Ok(text.as_bytes().to_vec())
    })
    .unwrap();
    (rt, id, budget, parses)
}
fn saved(i: usize, text: &str) -> Change {
    Change::Saved {
        uri: format!("file:///root/{i}.rs"),
        text: text.into(),
    }
}
fn facts(s: &Session, id: &Analysis, i: usize) -> Arc<Facts> {
    let view = s.view(id, &format!("file:///root/{i}.rs")).unwrap();
    s.facts(&view, &Cancellation::default()).unwrap()
}
#[test]
fn fresh_clean_session_keeps_authorized_saved_facts_and_nothing_private() {
    let (rt, id, budget, parses) = setup();
    let old = rt.session("scope").unwrap();
    let files = (0..222).map(|i| saved(i, "disk")).collect::<Vec<_>>();
    rt.apply(&files).unwrap();
    for i in 0..222 {
        assert_eq!(facts(&old, &id, i).as_slice(), b"disk");
    }
    let lease = budget.in_use();
    rt.apply(&[Change::Edit {
        session: "scope".into(),
        document: Document {
            uri: "file:///root/0.rs".into(),
            version: 2,
        },
        text: "draft".into(),
    }])
    .unwrap();
    assert_eq!(facts(&old, &id, 0).as_slice(), b"draft");
    let view = old.view(&id, "file:///root/1.rs").unwrap();
    let overlay = old.view(&id, "file:///root/0.rs").unwrap();
    let previous = old.revision();
    let before = parses.load(SeqCst);
    old.release(None);
    let clean = rt.session("scope").unwrap();
    assert_ne!(clean.revision(), previous);
    assert!(old.read("scope", "file:///root/0.rs").is_err());
    for ticket in [&view, &overlay] {
        assert!(clean.facts(ticket, &Cancellation::default()).is_err());
    }
    old.release(None);
    rt.apply(&files).unwrap();
    for i in 0..222 {
        assert_eq!(facts(&clean, &id, i).as_slice(), b"disk");
    }
    let extra = parses.load(SeqCst) - before;
    println!(
        "HANDOFF extra={extra} saved_lease={lease} active={} peak={}",
        budget.in_use(),
        budget.peak()
    );
    assert_eq!(extra, 0);
    assert_eq!(budget.in_use(), lease);
    rt.apply(&[saved(1, "edit")]).unwrap();
    assert_eq!(facts(&clean, &id, 1).as_slice(), b"edit");
    assert_eq!(parses.load(SeqCst), before + 1);
    clean.release(None);
    assert_eq!(budget.in_use(), 0);
}
