use hyper_lsp_core::{shared::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const FILE: &str = "file:///fixture/a";
fn saved(text: &str) -> Change {
    Change::Saved {
        uri: FILE.into(),
        text: text.into(),
    }
}
fn runtime(budget: Arc<Budget>) -> Runtime {
    let rt = Runtime::new("W1/tree1/grant1", "file:///fixture/", budget).unwrap();
    rt.apply(&[saved("base")]).unwrap();
    rt
}
fn key(id: &str) -> Analysis {
    Analysis {
        provider: id.into(),
        version: 1,
        config: "debug".into(),
    }
}

#[test]
fn two_providers_keep_their_own_facts_on_one_uri() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let calls = Arc::new(AtomicUsize::new(0));
    for provider in ["p", "q"] {
        let calls = calls.clone();
        rt.install(key(provider), 512, move |_, text, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(format!("{provider}:{text}").into_bytes())
        })
        .unwrap();
    }
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    for (session, id, expected) in [
        (&a, "p", "p:base"),
        (&b, "q", "q:base"),
        (&b, "p", "p:base"),
    ] {
        let view = session.view(&key(id), FILE).unwrap();
        assert_eq!(
            session
                .facts(&view, &Cancellation::default())
                .unwrap()
                .as_slice(),
            expected.as_bytes()
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

fn edit(text: &str, version: i64) -> Change {
    Change::Edit {
        session: "a".into(),
        document: Document {
            uri: FILE.into(),
            version,
        },
        text: text.into(),
    }
}
fn read(s: &Session, v: &View) -> Result<Vec<u8>> {
    s.facts(v, &Cancellation::default())
        .map(|f| f.as_slice().to_vec())
}
#[test]
fn draft_never_replaces_shared_base_even_if_session_ids_are_reused() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    rt.install(key("p"), 512, move |_, t, _| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(t.as_bytes().to_vec())
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let view = |s: &Session| s.view(&key("p"), FILE).unwrap();
    let old = view(&a);
    assert_eq!(read(&a, &old).unwrap(), b"base");
    rt.apply(&[edit("draft", 2)]).unwrap();
    let draft = view(&a);
    assert_eq!(read(&a, &draft).unwrap(), b"draft");
    assert_eq!(read(&b, &draft), Err(Error::Denied));
    assert_eq!(read(&a, &old), Err(Error::Stale));
    for s in [&b, &a, &b] {
        read(s, &view(s)).unwrap();
    }
    assert_eq!(read(&b, &view(&b)).unwrap(), b"base");
    drop(a);
    let again = rt.session("a").unwrap();
    assert_eq!(read(&again, &draft), Err(Error::Denied));
    assert_eq!(read(&again, &view(&again)).unwrap(), b"base");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn a_racing_save_cannot_commit_or_deliver_an_obsolete_analysis() {
    use std::sync::Barrier;
    let rt = runtime(Arc::new(Budget::new(4096)));
    let gate = Arc::new(Barrier::new(2));
    let rendezvous = gate.clone();
    rt.install(key("p"), 512, move |_, t, _| {
        if t == "base" {
            rendezvous.wait();
            rendezvous.wait();
        }
        Ok(t.as_bytes().to_vec())
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let old = a.view(&key("p"), FILE).unwrap();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| read(&a, &old));
        gate.wait();
        rt.apply(&[saved("next")]).unwrap();
        gate.wait();
        assert_eq!(task.join().unwrap(), Err(Error::Stale));
    });
    assert_eq!(read(&a, &old), Err(Error::Stale));
    assert_eq!(
        read(&a, &a.view(&key("p"), FILE).unwrap()).unwrap(),
        b"next"
    );
}

#[test]
fn config_replacement_and_failed_batch_have_opposite_effects_on_views() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    rt.install(key("p"), 512, |_, t, _| Ok(t.as_bytes().to_vec()))
        .unwrap();
    let a = rt.session("a").unwrap();
    let v = a.view(&key("p"), FILE).unwrap();
    assert_eq!(
        rt.apply(&[
            saved("bad"),
            Change::Deleted {
                uri: "file:///outside".into()
            }
        ]),
        Err(Error::Denied)
    );
    assert_eq!(read(&a, &v).unwrap(), b"base");
    let mut changed = key("p");
    changed.config = "release".into();
    rt.install(changed.clone(), 512, |_, _, _| Ok(vec![1]))
        .unwrap();
    assert_eq!(read(&a, &v), Err(Error::Stale));
    assert!(matches!(a.view(&key("p"), FILE), Err(Error::Denied)));
    let live = a.view(&changed, FILE).unwrap();
    assert_eq!(read(&a, &live).unwrap(), vec![1]);
    let renamed = "file:///fixture/b";
    rt.apply(&[Change::Renamed {
        old: FILE.into(),
        uri: renamed.into(),
    }])
    .unwrap();
    assert_eq!(read(&a, &live), Err(Error::Stale));
    assert!(matches!(a.view(&changed, FILE), Err(Error::Missing)));
    let moved = a.view(&changed, renamed).unwrap();
    rt.apply(&[Change::Deleted {
        uri: renamed.into(),
    }])
    .unwrap();
    assert_eq!(read(&a, &moved), Err(Error::Stale));
    rt.apply(&[saved("base")]).unwrap();
    assert_eq!(read(&a, &live), Err(Error::Stale));
}

#[test]
fn dependency_event_invalidates_only_named_consumers_and_revoke_is_terminal() {
    let budget = Arc::new(Budget::new(4096));
    let rt = runtime(budget.clone());
    let other = runtime(budget.clone());
    for r in [&rt, &other] {
        for p in ["p", "q"] {
            r.install(key(p), 512, |_, _, _| Ok(vec![7])).unwrap();
        }
    }
    let a = rt.session("a").unwrap();
    let b = other.session("a").unwrap();
    let p = a.view(&key("p"), FILE).unwrap();
    let q = a.view(&key("q"), FILE).unwrap();
    assert_eq!(read(&b, &p), Err(Error::Denied));
    assert_eq!(read(&a, &p).unwrap(), vec![7]);
    rt.invalidate(&key("p"), &[FILE]).unwrap();
    assert_eq!(read(&a, &p), Err(Error::Stale));
    assert_eq!(read(&a, &q).unwrap(), vec![7]);
    rt.revoke();
    assert_eq!(read(&a, &q), Err(Error::Denied));
    assert!(matches!(a.view(&key("q"), FILE), Err(Error::Denied)));
    assert_eq!(rt.apply(&[saved("new")]), Err(Error::Denied));
    assert!(matches!(rt.session("x"), Err(Error::Denied)));
    assert_eq!(budget.in_use(), 0);
    assert_eq!(
        read(&b, &b.view(&key("p"), FILE).unwrap()).unwrap(),
        vec![7]
    );
}

#[test]
fn cancellation_and_lease_failure_never_publish_results() {
    let budget = Arc::new(Budget::new(512));
    let rt = runtime(budget.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    let observed = budget.clone();
    rt.install(key("p"), 512, move |_, _, cancel| {
        assert_eq!(observed.in_use(), 512);
        let i = n.fetch_add(1, Ordering::SeqCst);
        if i == 0 {
            cancel.cancel();
        }
        if i == 1 {
            return Ok(vec![0; 513]);
        }
        Ok(vec![2])
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let v = a.view(&key("p"), FILE).unwrap();
    let busy = budget.reserve(1).unwrap();
    assert_eq!(read(&a, &v), Err(Error::BudgetExceeded));
    drop(busy);
    assert_eq!(read(&a, &v), Err(Error::Cancelled));
    assert_eq!(read(&a, &v), Err(Error::BudgetExceeded));
    assert_eq!(budget.in_use(), 0);
    let held = a.facts(&v, &Cancellation::default()).unwrap();
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert!(matches!(a.facts(&v, &cancelled), Err(Error::Cancelled)));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    drop(a);
    assert!(budget.in_use() > 0);
    drop(held);
    assert_eq!(budget.in_use(), 0);
}

use hyper_lsp_core::hosted::{
    Batch, Declaration, Hosted, HostedProvider, HostedQuery, HostedResult,
};
struct Consumer(Arc<Session>);
impl Consumer {
    fn item(&self, c: &Cancellation) -> Item {
        let v = self.0.view(&key("p"), FILE).unwrap();
        let f = self.0.facts(&v, c).unwrap();
        let name = std::str::from_utf8(f.as_slice()).unwrap();
        Item {
            uri: FILE.into(),
            range: Range {
                start: Position {
                    line: 0,
                    character: 0,
                },
                end: Position {
                    line: 0,
                    character: name.encode_utf16().count() as u32,
                },
            },
            name: name.into(),
            kind: "field".into(),
            confidence: Confidence::Exact,
            provider_id: "p".into(),
            detail: None,
            symbol_id: Some("p.field".into()),
            reason: None,
            parent_symbol_id: None,
        }
    }
}
impl LanguageProvider for Consumer {
    fn describe(&self) -> Description {
        Description {
            provider_id: "p".into(),
            version: "1".into(),
            languages: vec![],
            operations: vec![Operation::DocumentSymbol],
            config_version: 1,
            index_version: 1,
        }
    }
    fn attach(&self, _: &str, _: serde_json::Value, _: usize) -> Result<Handle> {
        Err(Error::Unavailable)
    }
    fn query(&self, _: &Handle, r: &Request, c: &Cancellation, send: &mut dyn FnMut(Page)) {
        send(r.page(Status::Ok, vec![self.item(c)]))
    }
}
impl HostedProvider for Consumer {
    fn structure(
        &self,
        _: &Handle,
        _: &HostedQuery,
        c: &Cancellation,
    ) -> HostedResult<Declaration> {
        let i = self.item(c);
        Ok(Batch::complete(vec![Declaration {
            symbol_id: i.symbol_id.unwrap(),
            parent_id: None,
            name: i.name,
            kind: i.kind,
            range: i.range,
            selection: i.range,
            signature: None,
            parameter_types: None,
            return_type: None,
        }]))
    }
}
#[test]
fn h1_and_hosted_consume_one_extraction_and_observe_the_same_revision() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    rt.install(key("p"), 512, move |_, t, _| {
        n.fetch_add(1, Ordering::SeqCst);
        Ok(t.as_bytes().to_vec())
    })
    .unwrap();
    let s = rt.session("a").unwrap();
    let h = s.handle();
    assert!(matches!(h.read("b", FILE), Err(Error::Denied)));
    assert!(matches!(h.apply(&[saved("injected")]), Err(Error::Denied)));
    let provider = Consumer(s);
    let r:Request=serde_json::from_value(serde_json::json!({
      "contract":"H1","workspaceId":rt.scope(),"sessionId":"a","requestId":"r","revision":h.revision(),
      "document":{"uri":FILE,"version":1},"operation":"documentSymbol"
    })).unwrap();
    let c = Cancellation::default();
    assert_eq!(collect(&provider, &h, &r, &c).items[0].name, "base");
    let generation = || h.revision();
    let hosted = Hosted::new(&h, "a", &generation, Some(&provider));
    let q = hosted.query("h", r.document.clone().unwrap(), None, 10);
    assert_eq!(hosted.structure(&q, &c).items[0].name, "base");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    rt.apply(&[edit("other", 2)]).unwrap();
    assert_eq!(hosted.structure(&q, &c).status, Status::Stale);
    assert_eq!(collect(&provider, &h, &r, &c).status, Status::Stale);
}

#[test]
fn concurrent_readers_share_one_run_and_cancelled_waiter_exits_before_owner() {
    use std::sync::{Barrier, mpsc};
    use std::time::Duration;
    let rt = runtime(Arc::new(Budget::new(4096)));
    let gate = Arc::new(Barrier::new(2));
    let sync = gate.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    rt.install(key("p"), 512, move |_, _, _| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            sync.wait();
            sync.wait();
        }
        Ok(vec![1])
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let av = a.view(&key("p"), FILE).unwrap();
    let bv = b.view(&key("p"), FILE).unwrap();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| read(&a, &av));
        gate.wait();
        let second = scope.spawn(|| read(&b, &bv));
        let cancel = Cancellation::default();
        let c = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let s = b.clone();
        let v = b.view(&key("p"), FILE).unwrap();
        scope.spawn(move || {
            let _ = tx.send(s.facts(&v, &c).err());
        });
        std::thread::sleep(Duration::from_millis(30));
        cancel.cancel();
        let result = rx.recv_timeout(Duration::from_secs(1));
        gate.wait();
        assert_eq!(result.unwrap(), Some(Error::Cancelled));
        assert_eq!(first.join().unwrap().unwrap(), vec![1]);
        assert_eq!(second.join().unwrap().unwrap(), vec![1]);
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn pressure_evicts_only_unpinned_results_and_releases_on_final_detach() {
    let budget = Arc::new(Budget::new(512));
    let rt = runtime(budget.clone());
    for p in ["p", "q"] {
        rt.install(key(p), 512, |_, _, _| Ok(vec![42])).unwrap();
    }
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let p = a.view(&key("p"), FILE).unwrap();
    let q = b.view(&key("q"), FILE).unwrap();
    let held = a.facts(&p, &Cancellation::default()).unwrap();
    assert_eq!(read(&b, &q), Err(Error::BudgetExceeded));
    drop(held);
    assert_eq!(read(&b, &q).unwrap(), vec![42]);
    drop(a);
    assert!(budget.in_use() > 0);
    assert_eq!(budget.peak(), 512);
    drop(b);
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn replay_of_identical_saved_bytes_does_not_reparse_or_invalidate_a_view() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let n = Arc::new(AtomicUsize::new(0));
    let calls = n.clone();
    rt.install(key("p"), 512, move |_, text, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(text.as_bytes().to_vec())
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let v = a.view(&key("p"), FILE).unwrap();
    read(&a, &v).unwrap();
    rt.apply(&[saved("base")]).unwrap();
    assert_eq!(read(&a, &v).unwrap(), b"base");
    rt.apply(&[Change::Rescan {
        files: [
            (FILE.into(), "base".into()),
            ("file:///fixture/other".into(), "other".into()),
        ]
        .into(),
    }])
    .unwrap();
    assert_eq!(read(&a, &v).unwrap(), b"base");
    assert_eq!(n.load(Ordering::SeqCst), 1);
    rt.apply(&[saved("BASE")]).unwrap();
    assert_eq!(read(&a, &v), Err(Error::Stale));
}

#[test]
fn explicit_release_expires_every_handle_of_that_attachment_only() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    rt.install(key("p"), 512, |_, t, _| Ok(t.as_bytes().to_vec()))
        .unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let h = a.handle();
    rt.apply(&[edit("private", 2)]).unwrap();
    let old = a.view(&key("p"), FILE).unwrap();
    h.release(Some("a"));
    assert_eq!(read(&a, &old), Err(Error::Denied));
    assert!(matches!(h.read("a", FILE), Err(Error::Denied)));
    let new = rt.session("a").unwrap();
    rt.apply(&[edit("fresh", 1)]).unwrap();
    drop(a);
    drop(h);
    assert_eq!(
        read(&new, &new.view(&key("p"), FILE).unwrap()).unwrap(),
        b"fresh"
    );
    assert_eq!(
        read(&b, &b.view(&key("p"), FILE).unwrap()).unwrap(),
        b"base"
    );
}

#[test]
fn an_edit_advances_only_its_own_request_generation() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let before = b.revision();
    rt.apply(&[edit("draft", 2)]).unwrap();
    assert_ne!(a.revision(), before);
    assert_eq!(b.revision(), before);
    rt.apply(&[saved("shared")]).unwrap();
    assert_eq!(a.revision(), b.revision());
    assert_ne!(before, b.revision());
}

#[test]
fn revocation_while_analyzer_runs_denies_publication_and_drops_its_captures() {
    use std::sync::Barrier;
    let gate = Arc::new(Barrier::new(2));
    let sync = gate.clone();
    let budget = Arc::new(Budget::new(4096));
    let rt = runtime(budget.clone());
    rt.install(key("p"), 512, move |_, _, _| {
        sync.wait();
        sync.wait();
        Ok(vec![7])
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let v = a.view(&key("p"), FILE).unwrap();
    std::thread::scope(|scope| {
        let job = scope.spawn(|| read(&a, &v));
        gate.wait();
        rt.revoke();
        gate.wait();
        assert_eq!(job.join().unwrap(), Err(Error::Denied));
    });
    assert_eq!(budget.in_use(), 0);
    assert_eq!(Arc::strong_count(&gate), 1);
    assert_eq!(read(&a, &v), Err(Error::Denied));
}

#[test]
fn source_fingerprint_tracks_input_even_when_payload_is_identical() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    rt.install(key("p"), 512, |_, _, _| Ok(vec![1])).unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let digest = |s: &Session| {
        s.facts(&s.view(&key("p"), FILE).unwrap(), &Cancellation::default())
            .unwrap()
            .source_fingerprint()
    };
    let base = digest(&a);
    assert_eq!(digest(&b), base);
    rt.apply(&[edit("BASE", 2)]).unwrap();
    assert_ne!(digest(&a), base);
    assert_eq!(digest(&b), base);
    rt.apply(&[saved("BASE")]).unwrap();
    assert_eq!(digest(&a), digest(&b));
}

#[test]
fn close_does_not_resurrect_a_pre_edit_ticket_or_publish_an_inflight_draft() {
    use std::sync::Barrier;
    let rt = runtime(Arc::new(Budget::new(4096)));
    let gate = Arc::new(Barrier::new(2));
    let sync = gate.clone();
    rt.install(key("p"), 512, move |_, t, _| {
        if t == "private" {
            sync.wait();
            sync.wait();
        }
        Ok(t.as_bytes().to_vec())
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let base = a.view(&key("p"), FILE).unwrap();
    rt.apply(&[edit("private", 2)]).unwrap();
    let draft = a.view(&key("p"), FILE).unwrap();
    std::thread::scope(|scope| {
        let job = scope.spawn(|| read(&a, &draft));
        gate.wait();
        rt.apply(&[Change::Close {
            session: "a".into(),
            uri: FILE.into(),
        }])
        .unwrap();
        gate.wait();
        assert_eq!(job.join().unwrap(), Err(Error::Stale));
    });
    assert_eq!(read(&a, &base), Err(Error::Stale));
    assert_eq!(
        read(&a, &a.view(&key("p"), FILE).unwrap()).unwrap(),
        b"base"
    );
}

#[test]
fn oversized_job_cannot_flush_another_providers_cache() {
    let rt = runtime(Arc::new(Budget::new(512)));
    let n = Arc::new(AtomicUsize::new(0));
    let calls = n.clone();
    rt.install(key("p"), 512, move |_, _, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![1])
    })
    .unwrap();
    rt.install(key("q"), 513, |_, _, _| panic!("must not execute"))
        .unwrap();
    let a = rt.session("a").unwrap();
    let p = a.view(&key("p"), FILE).unwrap();
    read(&a, &p).unwrap();
    assert_eq!(
        read(&a, &a.view(&key("q"), FILE).unwrap()),
        Err(Error::BudgetExceeded)
    );
    read(&a, &p).unwrap();
    assert_eq!(n.load(Ordering::SeqCst), 1);
}

#[test]
fn equal_editor_versions_keep_two_drafts_and_a_clean_reader_isolated() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    let p = key("p");
    rt.install(p.clone(), 512, move |_, text, _| {
        n.fetch_add(1, Ordering::SeqCst);
        Ok(text.as_bytes().to_vec())
    })
    .unwrap();
    let a = rt.session("S1").unwrap();
    let b = rt.session("S2").unwrap();
    let clean = rt.session("S3").unwrap();
    let base = clean.view(&p, FILE).unwrap();
    assert_eq!(read(&clean, &base).unwrap(), b"base");
    for (id, text) in [("S1", "alpha"), ("S2", "bravo")] {
        rt.apply(&[Change::Edit {
            session: id.into(),
            document: Document {
                uri: FILE.into(),
                version: 2,
            },
            text: text.into(),
        }])
        .unwrap();
    }
    let first = a.view(&p, FILE).unwrap();
    let second = b.view(&p, FILE).unwrap();
    for _ in 0..2 {
        assert_eq!(read(&a, &first).unwrap(), b"alpha");
        assert_eq!(read(&b, &second).unwrap(), b"bravo");
        assert_eq!(read(&clean, &base).unwrap(), b"base");
    }
    assert_eq!(read(&b, &first), Err(Error::Denied));
    assert_eq!(read(&a, &second), Err(Error::Denied));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    rt.apply(&[Change::Close {
        session: "S1".into(),
        uri: FILE.into(),
    }])
    .unwrap();
    assert_eq!(read(&a, &first), Err(Error::Stale));
    assert_eq!(read(&a, &a.view(&p, FILE).unwrap()).unwrap(), b"base");
    drop(a);
    assert_eq!(read(&b, &second).unwrap(), b"bravo");
    assert_eq!(read(&clean, &base).unwrap(), b"base");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn provider_changes_preserve_sibling_facts_until_the_file_is_deleted() {
    let rt = runtime(Arc::new(Budget::new(4096)));
    let p_calls = Arc::new(AtomicUsize::new(0));
    let q_calls = Arc::new(AtomicUsize::new(0));
    let install = |id: Analysis, calls: &Arc<AtomicUsize>| {
        let n = calls.clone();
        let label = format!("{}:{}:{}", id.provider, id.config, id.version);
        rt.install(id, 512, move |_, _, _| {
            n.fetch_add(1, Ordering::SeqCst);
            Ok(label.as_bytes().to_vec())
        })
        .unwrap();
    };
    let mut p = key("p");
    let q = key("q");
    install(p.clone(), &p_calls);
    install(q.clone(), &q_calls);
    let s = rt.session("S1").unwrap();
    let sibling = s.view(&q, FILE).unwrap();
    let check_q = || {
        assert_eq!(read(&s, &sibling).unwrap(), b"q:debug:1");
        assert_eq!(read(&s, &s.view(&q, FILE).unwrap()).unwrap(), b"q:debug:1");
        assert_eq!(q_calls.load(Ordering::SeqCst), 1);
    };
    let mut current = s.view(&p, FILE).unwrap();
    assert_eq!(read(&s, &current).unwrap(), b"p:debug:1");
    check_q();
    for (config, version, expected) in
        [("release", 1, "p:release:1"), ("release", 2, "p:release:2")]
    {
        let before = s.revision();
        p.config = config.into();
        p.version = version;
        install(p.clone(), &p_calls);
        assert_ne!(s.revision(), before);
        assert_eq!(read(&s, &current), Err(Error::Stale));
        current = s.view(&p, FILE).unwrap();
        assert_eq!(read(&s, &current).unwrap(), expected.as_bytes());
        check_q();
    }
    let before = s.revision();
    rt.invalidate(&p, &[FILE]).unwrap();
    assert_ne!(s.revision(), before);
    assert_eq!(read(&s, &current), Err(Error::Stale));
    current = s.view(&p, FILE).unwrap();
    assert_eq!(read(&s, &current).unwrap(), b"p:release:2");
    check_q();
    assert_eq!(p_calls.load(Ordering::SeqCst), 4);
    rt.apply(&[Change::Deleted { uri: FILE.into() }]).unwrap();
    for (id, ticket) in [(&p, &current), (&q, &sibling)] {
        assert_eq!(read(&s, ticket), Err(Error::Stale));
        assert!(matches!(s.view(id, FILE), Err(Error::Missing)));
    }
    assert_eq!(q_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn session_inventory_discovers_only_visible_drafts_and_tracks_their_lifecycle() {
    const X: &str = "file:///fixture/x.java";
    let rt = runtime(Arc::new(Budget::new(4096)));
    rt.install(key("p"), 512, |_, text, _| Ok(text.as_bytes().to_vec()))
        .unwrap();
    let s1 = rt.session("S1").unwrap();
    let s2 = rt.session("S2").unwrap();
    let s3 = rt.session("S3").unwrap();
    let (h1, h2, h3) = (s1.handle(), s2.handle(), s3.handle());
    let draft = |id: &str, version, text: &str| Change::Edit {
        session: id.into(),
        document: Document {
            uri: X.into(),
            version,
        },
        text: text.into(),
    };
    let close = |id: &str| Change::Close {
        session: id.into(),
        uri: X.into(),
    };
    // Discover files exclusively through the consumer handle, with no URI hints.
    let query = |s: &Session, h: &Handle| {
        h.list()
            .into_iter()
            .map(|uri| {
                let ticket = s.view(&key("p"), &uri).unwrap();
                String::from_utf8(read(s, &ticket).unwrap()).unwrap()
            })
            .collect::<Vec<_>>()
    };
    rt.apply(&[draft("S1", 2, "one")]).unwrap();
    assert_eq!(h1.list(), [FILE, X]);
    assert_eq!(query(&s1, &h1), ["base", "one"]);
    assert_eq!(h2.list(), [FILE]);
    assert_eq!(h3.list(), [FILE]);
    assert!(matches!(h2.read("S2", X), Err(Error::Missing)));
    let first = s1.view(&key("p"), X).unwrap();
    rt.apply(&[draft("S2", 2, "two")]).unwrap();
    assert_eq!(query(&s1, &h1), ["base", "one"]);
    assert_eq!(query(&s2, &h2), ["base", "two"]);
    assert_eq!(rt.apply(&[draft("S2", 1, "stale")]), Err(Error::Stale));
    rt.apply(&[close("S1")]).unwrap();
    assert_eq!(h1.list(), [FILE]);
    assert_eq!(read(&s1, &first), Err(Error::Stale));
    assert_eq!(query(&s2, &h2), ["base", "two"]);
    assert_eq!(h3.list(), [FILE]);
    rt.apply(&[Change::Saved {
        uri: X.into(),
        text: "disk".into(),
    }])
    .unwrap();
    for h in [&h1, &h2, &h3] {
        assert_eq!(h.list(), [FILE, X]);
    }
    assert_eq!(query(&s1, &h1), ["base", "disk"]);
    assert_eq!(query(&s2, &h2), ["base", "two"]);
    assert_eq!(query(&s3, &h3), ["base", "disk"]);
    let disk = s3.view(&key("p"), X).unwrap();
    rt.apply(&[Change::Deleted { uri: X.into() }]).unwrap();
    assert_eq!(read(&s3, &disk), Err(Error::Stale));
    assert_eq!(h1.list(), [FILE]);
    assert_eq!(h3.list(), [FILE]);
    assert_eq!(query(&s2, &h2), ["base", "two"]);
    rt.apply(&[close("S2")]).unwrap();
    assert_eq!(h2.list(), [FILE]);
    rt.apply(&[draft("S1", 3, "secret")]).unwrap();
    rt.revoke();
    assert_eq!(rt.apply(&[draft("S1", 2, "old")]), Err(Error::Denied));
    for h in [&h1, &h2, &h3] {
        assert!(h.list().is_empty());
    }
}

#[test]
fn legacy_host_inventory_stays_base_only_and_stale_batches_add_no_private_uris() {
    let legacy = MemoryHost::new("file:///fixture/", 4096, 0, Default::default());
    legacy.apply(&[edit("private", 2)]).unwrap();
    assert!(legacy.list().is_empty());
    assert_eq!(&*legacy.read("a", FILE).unwrap().text, "private");

    let rt = runtime(Arc::new(Budget::new(4096)));
    let h = rt.session("a").unwrap().handle();
    rt.apply(&[edit("latest", 3)]).unwrap();
    let before = h.revision();
    let extra = Change::Edit {
        session: "a".into(),
        document: Document {
            uri: "file:///fixture/0.java".into(),
            version: 1,
        },
        text: "extra".into(),
    };
    assert_eq!(
        rt.apply(&[extra.clone(), edit("old", 2)]),
        Err(Error::Stale)
    );
    assert_eq!(h.revision(), before);
    assert_eq!(h.list(), [FILE]);
    rt.apply(&[extra]).unwrap();
    assert_eq!(h.list(), ["file:///fixture/0.java", FILE]);
    h.release(Some("a"));
    assert!(h.list().is_empty());
    assert_eq!(rt.session("a").unwrap().handle().list(), [FILE]);
}

#[test]
fn one_budget_can_reclaim_idle_facts_across_worktrees_but_never_pinned_readers() {
    let budget = Arc::new(Budget::new(512));
    let a = Runtime::new("W/tree-a/grant", "file:///fixture/", budget.clone()).unwrap();
    let b = Runtime::new("W/tree-b/grant", "file:///fixture/", budget.clone()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    for (rt, text) in [(&a, "first"), (&b, "second")] {
        rt.apply(&[saved(text)]).unwrap();
        for provider in ["p", "q"] {
            let n = calls.clone();
            rt.install(key(provider), 512, move |_, source, _| {
                n.fetch_add(1, Ordering::SeqCst);
                Ok(format!("{provider}/{source}").into_bytes())
            })
            .unwrap();
        }
    }
    let left = a.session("same").unwrap();
    let right = b.session("same").unwrap();
    let p = left.view(&key("p"), FILE).unwrap();
    let q = right.view(&key("q"), FILE).unwrap();
    let pinned = left.facts(&p, &Cancellation::default()).unwrap();
    assert_eq!(read(&right, &q), Err(Error::BudgetExceeded));
    assert_eq!(read(&right, &p), Err(Error::Denied));
    assert_eq!(pinned.as_slice(), b"p/first");
    drop(pinned);
    // With only local eviction, B remains blocked until A disconnects.
    assert_eq!(read(&right, &q).unwrap(), b"q/second");
    assert_eq!(read(&left, &p).unwrap(), b"p/first");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(budget.peak(), 512);
    drop(left);
    drop(right);
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn release_saved_checks_authority_revision_cancellation_and_all_readers_atomically() {
    const OTHER: &str = "file:///fixture/b";
    let budget = Arc::new(Budget::new(8192));
    let rt = runtime(budget.clone());
    let other = Runtime::new("W1/tree2/grant1", "file:///fixture/", budget.clone()).unwrap();
    other.apply(&[saved("other")]).unwrap();
    let foreign = other.session("a").unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let c = Cancellation::default();
    let batch = [FILE, OTHER];
    let rev = a.revision();
    rt.apply(&[Change::Saved {
        uri: OTHER.into(),
        text: "beta".into(),
    }])
    .unwrap();
    assert_eq!(rt.release_saved(&a, rev, &batch, &c), Err(Error::Stale));
    let rev = a.revision();
    assert_eq!(
        rt.release_saved(&foreign, rev, &batch, &c),
        Err(Error::Denied)
    );
    assert_eq!(
        rt.release_saved(&a, rev, &[FILE, "file:///outside/x"], &c),
        Err(Error::Denied)
    );
    assert_eq!(
        rt.release_saved(&a, rev, &[FILE, FILE], &c),
        Err(Error::Invalid)
    );
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(
        rt.release_saved(&a, rev, &batch, &cancelled),
        Err(Error::Cancelled)
    );
    let held = b.read("b", OTHER).unwrap();
    assert_eq!(rt.release_saved(&a, rev, &batch, &c), Err(Error::Conflict));
    assert_eq!(held.text.as_ref(), "beta");
    drop(held);
    rt.apply(&[Change::Edit {
        session: "b".into(),
        document: Document {
            uri: OTHER.into(),
            version: 2,
        },
        text: "private".into(),
    }])
    .unwrap();
    assert_eq!(rt.release_saved(&a, rev, &batch, &c), Err(Error::Conflict));
    assert_eq!(a.list(), batch);
    assert_eq!(a.revision(), rev);
    assert_eq!(rt.release_saved(&a, rev, &[FILE], &c), Ok(4));
    assert_eq!(b.read("b", OTHER).unwrap().text.as_ref(), "private");
    assert_eq!(foreign.read("a", FILE).unwrap().text.as_ref(), "other");
    rt.apply(&[Change::Close {
        session: "b".into(),
        uri: OTHER.into(),
    }])
    .unwrap();
    assert_eq!(rt.release_saved(&a, a.revision(), &[OTHER], &c), Ok(4));
    assert!(a.list().is_empty());
    rt.revoke();
    assert_eq!(rt.release_saved(&a, rev, &batch, &c), Err(Error::Denied));
}

#[test]
fn memory_release_drops_idle_leases_and_requires_reanalysis_after_readmission() {
    let budget = Arc::new(Budget::new(4096));
    let reservation = budget.reserve(4).unwrap();
    let rt = runtime(budget.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    rt.install(key("p"), 512, move |_, _, _| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(vec![1])
    })
    .unwrap();
    let s = rt.session("a").unwrap();
    let old = s.view(&key("p"), FILE).unwrap();
    read(&s, &old).unwrap();
    let before = s.revision();
    assert!(budget.in_use() > 4);
    assert_eq!(
        rt.release_saved(&s, before, &[FILE], &Cancellation::default()),
        Ok(4)
    );
    assert_eq!(budget.in_use(), 4);
    drop(reservation);
    assert_eq!(budget.in_use(), 0);
    assert!(matches!(s.view(&key("p"), FILE), Err(Error::Missing)));
    rt.apply(&[saved("base")]).unwrap();
    assert_eq!(read(&s, &old), Err(Error::Stale));
    assert_eq!(
        rt.release_saved(&s, before, &[FILE], &Cancellation::default()),
        Err(Error::Stale)
    );
    read(&s, &s.view(&key("p"), FILE).unwrap()).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn delayed_batch_release_cannot_evict_a_busy_or_newer_source() {
    use std::sync::Barrier;
    let rt = runtime(Arc::new(Budget::new(4096)));
    let gate = Arc::new(Barrier::new(2));
    let peer = gate.clone();
    rt.install(key("p"), 512, move |_, _, _| {
        peer.wait();
        peer.wait();
        Ok(vec![1])
    })
    .unwrap();
    let reader = rt.session("reader").unwrap();
    let writer = rt.session("writer").unwrap();
    let c = Cancellation::default();
    let rev = writer.revision();
    let old = reader.view(&key("p"), FILE).unwrap();
    std::thread::scope(|group| {
        let job = group.spawn(|| read(&reader, &old));
        gate.wait();
        let busy = rt.release_saved(&writer, rev, &[FILE], &c);
        let changed = rt.apply(&[saved("new")]);
        let stale = rt.release_saved(&writer, rev, &[FILE], &c);
        gate.wait();
        assert_eq!(busy, Err(Error::Conflict));
        changed.unwrap();
        assert_eq!(stale, Err(Error::Stale));
        assert_eq!(job.join().unwrap(), Err(Error::Stale));
    });
    assert_eq!(reader.read("reader", FILE).unwrap().text.as_ref(), "new");
}

#[test]
fn elastic_stream_uses_exact_growth_when_spare_capacity_would_exhaust_budget() {
    let budget = Arc::new(Budget::new(2300));
    let rt = runtime(budget.clone());
    let p = key("stream");
    rt.install_elastic(p.clone(), |_, _, _, out| {
        use std::io::Write;
        out.write_all(&[1; 1000]).map_err(|_| Error::Invalid)?;
        out.write_all(&[2; 100]).map_err(|_| Error::Invalid)
    })
    .unwrap();
    let s = rt.session("a").unwrap();
    let value = read(&s, &s.view(&p, FILE).unwrap()).unwrap();
    assert_eq!(value.len(), 1100);
    assert_eq!(value[1099], 2);
    assert!(budget.peak() <= 2300);
    drop(s);
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn delayed_release_cannot_cross_reconnect_or_invalidate_a_peer() {
    let budget = Arc::new(Budget::new(4096));
    let rt = runtime(budget.clone());
    let other = Runtime::new("W2/tree/grant", "file:///other/", budget.clone()).unwrap();
    let busy = other.session("busy").unwrap();
    let peer = rt.session("b").unwrap();
    let p = key("reader");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    rt.install(p.clone(), 512, move |_, text, _| {
        count.fetch_add(1, Ordering::Relaxed);
        Ok(text.as_bytes().to_vec())
    })
    .unwrap();
    let view = peer.view(&p, FILE).unwrap();
    let held = busy.reserve(4096).unwrap();
    assert_eq!(read(&peer, &view), Err(Error::BudgetExceeded));
    drop(held);
    assert_eq!(read(&peer, &view).unwrap(), b"base");
    let peer_revision = peer.revision();
    let mut a = rt.session("a").unwrap();
    let c = Cancellation::default();
    for version in 2..130 {
        if version % 2 == 0 {
            rt.apply(&[edit("private", version)]).unwrap();
        }
        let prior = a.revision();
        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert_eq!(
            rt.release_saved(&a, prior, &[FILE], &cancelled),
            Err(Error::Cancelled)
        );
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| read(&peer, &view));
            a.release(Some("a"));
            a = rt.session("a").unwrap();
            assert_eq!(rt.release_saved(&a, prior, &[FILE], &c), Err(Error::Stale));
            assert_eq!(reader.join().unwrap().unwrap(), b"base");
        });
        assert_eq!(peer.revision(), peer_revision);
        assert_eq!(read(&a, &a.view(&p, FILE).unwrap()).unwrap(), b"base");
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(rt.release_saved(&a, a.revision(), &[FILE], &c), Ok(4));
    assert_eq!(budget.in_use(), 0);
}
