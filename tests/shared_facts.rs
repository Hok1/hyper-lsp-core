use hyper_lsp_core::{shared::*, *};
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

const FILE: &str = "file:///fixture/a";
fn saved(text: &str) -> Change {
    Change::Saved { uri: FILE.into(), text: text.into() }
}
fn runtime(budget: Arc<Budget>) -> Runtime {
    let rt = Runtime::new("W1/tree1/grant1", "file:///fixture/", budget).unwrap();
    rt.apply(&[saved("base")]).unwrap();
    rt
}
fn key(id: &str) -> Analysis {
    Analysis { provider: id.into(), version: 1, config: "debug".into() }
}

#[test]
fn two_providers_keep_their_own_facts_on_one_uri() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let calls = Arc::new(AtomicUsize::new(0));
    for provider in ["p","q"] {
        let calls = calls.clone();
        rt.install(key(provider), 512, move |_, text, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(format!("{provider}:{text}").into_bytes())
        }).unwrap();
    }
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    for (session,id,expected) in [(&a,"p","p:base"),(&b,"q","q:base"),(&b,"p","p:base")] {
        let view = session.view(&key(id), FILE).unwrap();
        assert_eq!(session.facts(&view, &Cancellation::default()).unwrap().as_slice(), expected.as_bytes());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
