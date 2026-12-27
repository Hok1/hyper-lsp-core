use hyper_lsp_core::{shared::*, *};
use std::sync::Arc;
struct Files;
impl WorkspaceFiles for Files {
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for i in 0..10274 {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            f(&format!("file:///w/{i:05}"))?;
        }
        Ok(())
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        if uri == "file:///w/10273" {
            return Ok(format!("{}target", " ".repeat(2 * 1024 * 1024)).into());
        }
        if !uri
            .strip_prefix("file:///w/")
            .is_some_and(|p| p.len() == 5 && p.parse::<usize>().is_ok_and(|i| i < 10274))
        {
            return Err(Error::Missing);
        }
        Ok("base".into())
    }
}
#[test]
fn across_batches() {
    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(100_000_000))).unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let c = Cancellation::default();
    let uri = "file:///w/00000";
    rt.apply(&[Change::Saved {
        uri: uri.into(),
        text: "base".into(),
    }])
    .unwrap();
    rt.release_saved(&a, a.revision(), &[uri], &c).unwrap();
    for path in [uri, "file:///w/new"] {
        rt.apply(&[Change::Edit {
            session: "a".into(),
            document: Document {
                uri: path.into(),
                version: 2,
            },
            text: "private".into(),
        }])
        .unwrap();
    }
    let h = a.handle_with_files(Arc::new(Files));
    let mut n = 0;
    let mut hits = 0;
    h.visit_files("a", h.revision(), &c, &mut |path| {
        let snap = h.read("a", path)?;
        n += 1;
        if snap.text.ends_with("target") {
            hits += 1
        }
        if path == uri {
            assert_eq!(&*snap.text, "private")
        }
        Ok(())
    })
    .unwrap();
    assert_eq!((n, hits), (10275, 1));
    let peer = b.handle_with_files(Arc::new(Files));
    assert_eq!(&*peer.read("b", uri).unwrap().text, "base");
    assert!(peer.read("b", "file:///w/new").is_err());
    assert!(peer.read("a", uri).is_err());
    assert_eq!(
        h.visit_files("a", h.revision(), &c, &mut |_| {
            c.cancel();
            Ok(())
        }),
        Err(Error::Cancelled)
    );
    rt.revoke();
    assert!(h.read("a", uri).is_err());
}

#[test]
fn repeated_uri_or_changed_generation_invalidates_traversal() {
    struct Duplicate;
    impl WorkspaceFiles for Duplicate {
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f("file:///w/a")?;
            f("file:///w/a")
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            Err(Error::Denied)
        }
    }
    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(4096))).unwrap();
    let s = rt.session("s").unwrap();
    let h = s.handle_with_files(Arc::new(Duplicate));
    let c = Cancellation::default();
    assert_eq!(
        h.visit_files("s", h.revision(), &c, &mut |_| Ok(())),
        Err(Error::Invalid)
    );
    let h = s.handle_with_files(Arc::new(Files));
    assert_eq!(
        h.visit_files("s", h.revision(), &c, &mut |uri| {
            rt.apply(&[Change::Saved {
                uri: uri.into(),
                text: "changed".into(),
            }])?;
            Ok(())
        }),
        Err(Error::Stale)
    );
    assert!(matches!(h.read("s", "file:///w/00000"), Err(Error::Stale)));
}

#[test]
fn hosted_reverse_uses_nonresident_source_and_target() {
    use hyper_lsp_core::hosted::*;
    struct Reverse;
    impl HostedProvider for Reverse {
        fn relations(
            &self,
            h: &Handle,
            q: &HostedQuery,
            c: &Cancellation,
        ) -> HostedResult<Relation> {
            let s = q.scope();
            let mut rows = vec![];
            h.visit_files(&s.session_id, s.revision, c, &mut |uri| {
                let snap = h.read(&s.session_id, uri)?;
                if snap.text.ends_with("target") {
                    let endpoint = |document: Document, start, character, name: &str| Endpoint {
                        document,
                        selection: Range {
                            start: Position {
                                line: 0,
                                character: start,
                            },
                            end: Position { line: 0, character },
                        },
                        symbol_id: name.into(),
                    };
                    let start = snap.text.len() as u32 - 6;
                    rows.push(Relation {
                        source: endpoint(s.document.clone(), 0, 4, "base"),
                        target: endpoint(
                            Document {
                                uri: uri.into(),
                                version: snap.version,
                            },
                            start,
                            start + 6,
                            "target",
                        ),
                        kind: RelationKind::ImplementedBy,
                        confidence: Confidence::Exact,
                    });
                }
                Ok(())
            })
            .map_err(|_| Status::Error)?;
            Ok(Batch::complete(rows))
        }
    }
    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(100_000_000))).unwrap();
    let s = rt.session("s").unwrap();
    let h = s.handle_with_files(Arc::new(Files));
    assert!(h.list().is_empty());
    let hosted = Hosted::new(&h, "s", &|| 0, Some(&Reverse));
    let q = hosted.query(
        "r",
        Document {
            uri: "file:///w/00000".into(),
            version: 1,
        },
        None,
        1,
    );
    let page = hosted.relations(&q, &Cancellation::default());
    assert!(page.complete);
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].target.document.uri, "file:///w/10273");
    assert!(s.list().is_empty());
}

#[test]
fn binding_is_explicit_even_before_first_callback_or_after_revocation() {
    struct Failed;
    impl WorkspaceFiles for Failed {
        fn visit(&self, _: &Cancellation, _: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            Err(Error::Unavailable)
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            Err(Error::Unavailable)
        }
    }
    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(4096))).unwrap();
    let s = rt.session("s").unwrap();
    let legacy = s.handle();
    let bound = s.handle_with_files(Arc::new(Failed));
    assert!(!legacy.has_manifest());
    for h in [&legacy, &bound] {
        assert_eq!(
            h.visit_files(
                "s",
                h.revision(),
                &Cancellation::default(),
                &mut |_| panic!()
            ),
            Err(Error::Unavailable)
        );
    }
    assert!(bound.has_manifest());
    rt.revoke();
    assert!(bound.has_manifest());
    assert!(
        bound
            .visit_files(
                "s",
                bound.revision(),
                &Cancellation::default(),
                &mut |_| panic!()
            )
            .is_err()
    );
}

#[test]
fn transient_facts_release_leases_even_without_sqlite() {
    let budget = Arc::new(Budget::new(4096));
    let rt = Runtime::new("tree", "file:///w/", budget.clone()).unwrap();
    let id = Analysis {
        provider: "demo".into(),
        version: 1,
        config: "a".into(),
    };
    rt.install(id.clone(), 512, |_, text, _| Ok(text.as_bytes().to_vec()))
        .unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let uri = "file:///w/00000";
    assert!(matches!(
        s.handle().file_facts("s", &id, uri, &c),
        Err(Error::Unavailable)
    ));
    let h = s.handle_with_files(Arc::new(Files));
    let facts = h.file_facts("s", &id, uri, &c).unwrap();
    assert_eq!(facts.as_slice(), b"base");
    assert!(budget.in_use() > 0);
    drop(facts);
    assert_eq!(budget.in_use(), 0);
    assert!(matches!(
        h.file_facts("s", &id, "file:///w/10273", &c),
        Err(Error::BudgetExceeded)
    ));
    assert_eq!(budget.in_use(), 0);
    assert!(s.list().is_empty());
}

#[test]
fn manifest_read_cannot_deliver_after_revocation_during_validation() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct RevokingFiles {
        rt: Runtime,
        read_pending: AtomicBool,
    }
    impl WorkspaceFiles for RevokingFiles {
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            Files.visit(c, f)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            let text = Files.read(uri)?;
            self.read_pending.store(true, Ordering::Release);
            Ok(text)
        }
        fn current(&self) -> bool {
            // The inventory is unchanged, but the grant expires during validation.
            if self.read_pending.swap(false, Ordering::AcqRel) {
                self.rt.try_revoke().unwrap();
            }
            true
        }
    }

    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(4096))).unwrap();
    let s = rt.session("s").unwrap();
    let uri = "file:///w/00000";
    let live = s.handle_with_files(Arc::new(Files));
    assert_eq!(&*live.read("s", uri).unwrap().text, "base");
    let h = s.handle_with_files(Arc::new(RevokingFiles {
        rt,
        read_pending: AtomicBool::new(false),
    }));
    let result = h.read("s", uri);
    assert!(matches!(s.read("s", uri), Err(Error::Denied)));
    assert!(matches!(result, Err(Error::Stale | Error::Denied)));
}

#[cfg(windows)]
#[test]
fn joint_memory_reads_reuse_only_unpinned_budgeted_facts() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let budget = Arc::new(Budget::new(4096));
    let rt = Runtime::new("tree", "file:///w/", budget.clone()).unwrap();
    let id = Analysis {
        provider: "demo".into(),
        version: 1,
        config: "a".into(),
    };
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    rt.install(id.clone(), 512, move |_, text, _| {
        calls.fetch_add(1, Ordering::Relaxed);
        Ok(text.repeat(64).into_bytes())
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let h = s.handle_with_files(Arc::new(Files));
    let c = Cancellation::default();
    let read = |i| {
        let uri = format!("file:///w/{i:05}");
        let pair = h.read_with_facts("s", &id, &uri, &c).unwrap();
        assert_eq!(pair.facts.as_slice(), b"base".repeat(64));
        assert!(budget.in_use() <= 4096);
        pair
    };
    drop(read(0));
    let pinned = read(0);
    assert_eq!(count.load(Ordering::Relaxed), 1);
    for i in 1..=222 {
        drop(read(i));
    }
    drop(read(0));
    assert_eq!(count.load(Ordering::Relaxed), 223);
    drop(read(1));
    assert_eq!(count.load(Ordering::Relaxed), 224);
    assert!(s.list().is_empty());
    drop(pinned);
    drop(h);
    drop(s);
    assert_eq!(budget.in_use(), 0);
}
