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
fn joint_memory_reads_reuse_facts_and_evict_only_unpinned_entries() {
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

#[cfg(windows)]
#[test]
fn joint_hits_reauthorize_compare_content_and_fence_drafts() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    struct Source {
        reads: AtomicUsize,
        action: AtomicUsize,
        cancel: Cancellation,
        rt: Runtime,
    }
    impl WorkspaceFiles for Source {
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            Files.visit(c, f)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            self.reads.fetch_add(1, Relaxed);
            match self.action.load(Relaxed) {
                0 => return Files.read(uri),
                1 => return Err(Error::Denied),
                2 => self.cancel.cancel(),
                3 => self.rt.revoke(),
                _ => {}
            }
            Ok("next".into())
        }
    }
    let budget = Arc::new(Budget::new(65536));
    let rt = Runtime::new("tree", "file:///w/", budget.clone()).unwrap();
    let files = Arc::new(Source {
        reads: 0.into(),
        action: 0.into(),
        cancel: Cancellation::default(),
        rt: rt.clone(),
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let id = Analysis {
        provider: "demo".into(),
        version: 1,
        config: "a".into(),
    };
    rt.install(id.clone(), 512, move |_, text, _| {
        count.fetch_add(1, Relaxed);
        Ok(text.as_bytes().to_vec())
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let uri = "file:///w/00000";
    let c = Cancellation::default();
    let read = |h: &Handle, session: &str| {
        let pair = h.read_with_facts(session, &id, uri, &c)?;
        assert_eq!(pair.snapshot.text.as_bytes(), pair.facts.as_slice());
        Ok::<_, Error>(pair.snapshot.text.to_string())
    };
    let first = a.handle_with_files(files.clone());
    let peer = b.handle_with_files(files.clone());
    assert_eq!(read(&first, "a").unwrap(), "base");
    assert_eq!(read(&peer, "b").unwrap(), "base");
    assert_eq!(calls.load(Relaxed), 1);
    files.action.store(1, Relaxed);
    assert_eq!(read(&first, "a"), Err(Error::Denied));
    files.action.store(4, Relaxed);
    assert_eq!(read(&first, "a").unwrap(), "next");
    assert_eq!(files.reads.load(Relaxed), 4);
    assert_eq!(calls.load(Relaxed), 2);
    let edit = |text: &str| Change::Edit {
        session: "a".into(),
        document: Document {
            uri: uri.into(),
            version: 2,
        },
        text: text.into(),
    };
    rt.apply(&[edit("private")]).unwrap();
    let draft = a.handle_with_files(files.clone());
    assert_eq!(read(&draft, "a").unwrap(), "private");
    assert_eq!(read(&peer, "b").unwrap(), "next");
    rt.apply(&[Change::Close {
        session: "a".into(),
        uri: uri.into(),
    }])
    .unwrap();
    rt.apply(&[edit("other")]).unwrap();
    assert_eq!(read(&draft, "a"), Err(Error::Stale));
    assert_eq!(
        read(&a.handle_with_files(files.clone()), "a").unwrap(),
        "other"
    );
    assert_eq!(read(&peer, "b").unwrap(), "next");
    assert_eq!(calls.load(Relaxed), 4);
    rt.invalidate(&id, &[uri]).unwrap();
    assert_eq!(read(&peer, "b"), Err(Error::Stale));
    let live = b.handle_with_files(files.clone());
    assert_eq!(read(&live, "b").unwrap(), "next");
    assert_eq!(calls.load(Relaxed), 5);
    files.action.store(2, Relaxed);
    assert!(matches!(
        live.read_with_facts("b", &id, uri, &files.cancel),
        Err(Error::Cancelled)
    ));
    files.action.store(3, Relaxed);
    assert!(matches!(
        read(&live, "b"),
        Err(Error::Stale | Error::Denied)
    ));
    assert_eq!(calls.load(Relaxed), 5);
    assert_eq!(budget.in_use(), 0);
}

#[cfg(windows)]
#[test]
fn joint_memory_scan_returns_every_row_even_when_admission_cannot_fit() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    for (bytes, expected) in [(1_000_000, 222), (260, 444)] {
        let budget = Arc::new(Budget::new(bytes));
        let rt = Runtime::new("tree", "file:///w/", budget.clone()).unwrap();
        let id = Analysis {
            provider: "demo".into(),
            version: 1,
            config: "a".into(),
        };
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        rt.install(id.clone(), 256, move |uri, _, _| {
            calls.fetch_add(1, Relaxed);
            Ok(uri.repeat(10).into_bytes())
        })
        .unwrap();
        let s = rt.session("s").unwrap();
        let c = Cancellation::default();
        for _ in 0..2 {
            let h = s.handle_with_files(Arc::new(Files));
            for i in 0..222 {
                let uri = format!("file:///w/{i:05}");
                let pair = h.read_with_facts("s", &id, &uri, &c).unwrap();
                assert_eq!(pair.facts.as_slice(), uri.repeat(10).as_bytes());
            }
        }
        assert_eq!(count.load(Relaxed), expected);
        println!(
            "manifest joint budget={bytes} calls={expected} peak={} retained={}",
            budget.peak(),
            budget.in_use()
        );
        drop(s);
        assert_eq!(budget.in_use(), 0);
    }
}

#[cfg(windows)]
#[test]
fn pinned_joint_result_does_not_pin_optional_cache_metadata() {
    let budget = Arc::new(Budget::new(600));
    let rt = Runtime::new("tree", "file:///w/", budget.clone()).unwrap();
    let id = Analysis {
        provider: "demo".into(),
        version: 1,
        config: "a".into(),
    };
    rt.install(id.clone(), 512, |uri, _, _| Ok(uri.as_bytes().to_vec()))
        .unwrap();
    let s = rt.session("s").unwrap();
    let h = s.handle_with_files(Arc::new(Files));
    let c = Cancellation::default();
    let first = h.read_with_facts("s", &id, "file:///w/00000", &c).unwrap();
    let second = h.read_with_facts("s", &id, "file:///w/00001", &c).unwrap();
    assert_eq!(first.facts.as_slice(), b"file:///w/00000");
    assert_eq!(second.facts.as_slice(), b"file:///w/00001");
    h.release(Some("s"));
    assert!(budget.in_use() >= 2 * (15 + 4));
    assert!(budget.peak() <= 600);
    println!(
        "joint pinned peak={} after_detach={}",
        budget.peak(),
        budget.in_use()
    );
    drop((first, second));
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn a_lost_manifest_does_not_revive_on_recalibration() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    struct Host(AtomicBool, AtomicUsize);
    impl WorkspaceFiles for Host {
        fn current(&self) -> bool {
            self.0.load(SeqCst)
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            self.1.fetch_add(1, SeqCst);
            Ok("saved".into())
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f("file:///w/x")
        }
    }
    let files = Arc::new(Host(AtomicBool::new(true), AtomicUsize::new(0)));
    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(2_000_000))).unwrap();
    let session = rt.session("s").unwrap();
    let old = session.handle_with_files(files.clone());
    let r = old.revision();
    files.0.store(false, SeqCst);
    assert_eq!(old.revision(), u64::MAX);
    files.0.store(true, SeqCst);
    let new = session.handle_with_files(files.clone());
    assert_eq!(new.revision(), r);
    assert!(matches!(old.read("s", "file:///w/x"), Err(Error::Stale)));
    assert_eq!(files.1.load(SeqCst), 0);
    assert_eq!(new.read("s", "file:///w/x").unwrap().text.as_ref(), "saved");
}

#[test]
fn trusted_epoch_is_optional_and_checked_on_both_sides_of_a_read() {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
    struct Changing {
        epoch: AtomicU64,
        reads: AtomicUsize,
    }
    impl WorkspaceFiles for Changing {
        fn trusted_epoch(&self) -> Option<u64> {
            match self.epoch.load(SeqCst) {
                0 => None,
                n => Some(n),
            }
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f("file:///w/x")
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            self.reads.fetch_add(1, SeqCst);
            self.epoch.fetch_add(1, SeqCst);
            Ok("saved".into())
        }
    }
    assert_eq!(Files.trusted_epoch(), None);
    let files = Arc::new(Changing {
        epoch: 1.into(),
        reads: 0.into(),
    });
    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(2_000_000))).unwrap();
    let session = rt.session("s").unwrap();
    let bind = || session.handle_with_files(files.clone());
    let old = bind();
    files.epoch.store(2, SeqCst);
    assert!(matches!(old.read("s", "file:///w/x"), Err(Error::Stale)));
    assert_eq!(files.reads.load(SeqCst), 0);
    let changed = bind();
    assert!(matches!(
        changed.read("s", "file:///w/x"),
        Err(Error::Stale)
    ));
    assert_eq!(files.reads.load(SeqCst), 1);
    let lost = bind();
    files.epoch.store(0, SeqCst);
    assert_eq!(lost.revision(), u64::MAX);
    let during_recovery = bind();
    files.epoch.store(4, SeqCst);
    assert_eq!(during_recovery.revision(), u64::MAX);
    let fresh = bind();
    let rev = fresh.revision();
    let result = fresh.visit_files("s", rev, &Cancellation::default(), &mut |_| {
        files.epoch.store(5, SeqCst);
        Ok(())
    });
    assert_eq!(result, Err(Error::Stale));
    let rebound = bind();
    assert_eq!(rebound.revision(), session.revision());
    rt.revoke();
    assert!(rebound.read("s", "file:///w/x").is_err());
    assert_eq!(files.reads.load(SeqCst), 1);
}

#[test]
fn stale_origin_is_distinct_from_a_stale_visitor() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    struct Once(AtomicBool);
    impl WorkspaceFiles for Once {
        fn read(&self, _: &str) -> Result<Arc<str>> {
            if self.0.swap(false, SeqCst) {
                return Err(Error::Stale);
            }
            Ok("fresh".into())
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            if self.0.swap(false, SeqCst) {
                return Err(Error::Stale);
            }
            f("file:///w/x")
        }
    }
    let rt = Runtime::new("tree", "file:///w/", Arc::new(Budget::new(2_000_000))).unwrap();
    let s = rt.session("s").unwrap();
    let files = Arc::new(Once(false.into()));
    let bind = || s.handle_with_files(files.clone());
    let h = bind();
    let c = Cancellation::default();
    let rev = h.revision();
    assert_eq!(
        h.visit_files("s", rev, &c, &mut |_| Err(Error::Stale)),
        Err(Error::Stale)
    );
    assert_eq!(h.revision(), rev);
    files.0.store(true, SeqCst);
    assert!(matches!(h.read("s", "file:///w/x"), Err(Error::Stale)));
    assert_eq!(h.revision(), u64::MAX);
    let fresh = bind();
    files.0.store(true, SeqCst);
    assert_eq!(
        fresh.visit_files("s", rev, &c, &mut |_| Ok(())),
        Err(Error::Stale)
    );
    assert_eq!(fresh.revision(), u64::MAX);
    assert!(bind().read("s", "file:///w/x").is_ok());
}
