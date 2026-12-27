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
    let clean = old
        .replace_clean(previous, &Cancellation::default())
        .unwrap();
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

#[test]
fn rejected_transition_changes_nothing_and_peer_keeps_its_overlay() {
    let (rt, id, budget, parses) = setup();
    let old = rt.session("scope").unwrap();
    let peer = rt.session("peer").unwrap();
    rt.apply(&[saved(0, "disk")]).unwrap();
    let previous = old.revision();
    for session in ["scope", "peer"] {
        rt.apply(&[Change::Edit {
            session: session.into(),
            document: Document {
                uri: "file:///root/0.rs".into(),
                version: 2,
            },
            text: session.into(),
        }])
        .unwrap();
    }
    assert!(matches!(
        old.replace_clean(previous, &Cancellation::default()),
        Err(Error::Stale)
    ));
    let stop = Cancellation::default();
    stop.cancel();
    assert!(matches!(
        old.replace_clean(old.revision(), &stop),
        Err(Error::Cancelled)
    ));
    assert_eq!(facts(&old, &id, 0).as_slice(), b"scope");
    assert_eq!(facts(&peer, &id, 0).as_slice(), b"peer");
    let peer_rev = peer.revision();
    let clean = old
        .replace_clean(old.revision(), &Cancellation::default())
        .unwrap();
    assert!(matches!(
        old.replace_clean(previous, &Cancellation::default()),
        Err(Error::Denied)
    ));
    assert_eq!(facts(&clean, &id, 0).as_slice(), b"disk");
    assert_eq!(facts(&peer, &id, 0).as_slice(), b"peer");
    assert_eq!(peer.revision(), peer_rev);
    assert_eq!(parses.load(SeqCst), 3);
    rt.revoke();
    assert!(matches!(
        clean.replace_clean(clean.revision(), &Cancellation::default()),
        Err(Error::Denied)
    ));
    assert_eq!(budget.in_use(), 0);
}
#[test]
fn late_analysis_cannot_publish_to_successor() {
    let (rt, mut id, budget, _) = setup();
    id.provider = "slow".into();
    let start = Arc::new(std::sync::Barrier::new(2));
    let wait = start.clone();
    rt.install(id.clone(), 4096, move |_, text, _| {
        if text == "draft" {
            wait.wait();
            wait.wait();
        }
        Ok(text.as_bytes().to_vec())
    })
    .unwrap();
    let old = rt.session("scope").unwrap();
    rt.apply(&[
        saved(0, "disk"),
        Change::Edit {
            session: "scope".into(),
            document: Document {
                uri: "file:///root/0.rs".into(),
                version: 2,
            },
            text: "draft".into(),
        },
    ])
    .unwrap();
    let ticket = old.view(&id, "file:///root/0.rs").unwrap();
    std::thread::scope(|scope| {
        let pending = scope.spawn(|| old.facts(&ticket, &Cancellation::default()));
        start.wait();
        let clean = old
            .replace_clean(old.revision(), &Cancellation::default())
            .unwrap();
        start.wait();
        assert!(matches!(pending.join().unwrap(), Err(Error::Denied)));
        assert_eq!(facts(&clean, &id, 0).as_slice(), b"disk");
    });
    assert_eq!(budget.in_use(), 0);
}
