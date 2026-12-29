use super::*;
const REFERENCE: [u8; 32] = [
    47, 31, 33, 226, 34, 79, 94, 15, 22, 141, 67, 5, 87, 98, 242, 112, 49, 36, 17, 183, 57, 208,
    149, 247, 133, 61, 97, 75, 207, 54, 89, 85,
];
const OTHER: [u8; 32] = [
    217, 41, 138, 16, 209, 176, 115, 88, 55, 220, 75, 216, 93, 172, 100, 27, 15, 60, 239, 39, 164,
    126, 93, 83, 165, 79, 47, 63, 91, 47, 207, 250,
];

struct Inventory {
    tail: bool,
    epoch: AtomicUsize,
    visits: AtomicUsize,
}
impl WorkspaceFiles for Inventory {
    fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
        if self.tail && u == X {
            return Ok(None);
        }
        Ok(Some(if (self.tail && u == Y) || (!self.tail && u == X) {
            OTHER
        } else {
            REFERENCE
        }))
    }
    fn trusted_epoch(&self) -> Option<u64> {
        match self.epoch.load(Ordering::Acquire) {
            0 => None,
            e => Some(e as u64),
        }
    }
    fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        self.visits.fetch_add(1, Ordering::Relaxed);
        f(X)?;
        f(Y)
    }
    fn read(&self, _: &str) -> Result<Arc<str>> {
        Err(Error::Denied)
    }
}
#[test]
fn ready_candidates_keep_drafts_and_require_language_proof() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("java");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"unit")
    })
    .unwrap();
    rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let c = Cancellation::default();
    a.facts_batch(&[a.view(&id, X).unwrap(), a.view(&id, Y).unwrap()], &c)
        .unwrap();
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: X.into(),
            version: 2,
        },
        text: "draft implementation".into(),
    }])
    .unwrap();
    let files = Arc::new(Inventory {
        tail: false,
        epoch: 1.into(),
        visits: 0.into(),
    });
    let ha = a.handle_with_files(files.clone());
    let hb = b.handle_with_files(files.clone());
    let sa = ha
        .prepare_candidates("a", &id, &c)
        .unwrap()
        .expect("ready scope");
    let sb = hb
        .prepare_candidates("b", &id, &c)
        .unwrap()
        .expect("ready scope");
    let relevant = ["R/m".to_owned()];
    let plan = |session, revision| CandidateQuery {
        session,
        revision,
        analysis: &id,
        proven_keys: Some(&relevant),
    };
    let collect = |h: &Handle, scope: &CandidateScope, q: CandidateQuery<'_>| {
        let mut hits = vec![];
        let filtered = h.visit_candidates(scope, q, &c, &mut |u| {
            hits.push(u.to_owned());
            Ok(())
        })?;
        hits.sort();
        Ok::<_, Error>((filtered, hits))
    };
    let qa = plan("a", ha.revision());
    let qb = plan("b", hb.revision());
    assert_eq!(
        collect(&ha, &sa, qa).unwrap(),
        (true, vec![X.into(), Y.into()])
    );
    assert_eq!(collect(&hb, &sb, qb).unwrap(), (true, vec![Y.into()]));
    assert_eq!(collect(&hb, &sa, qb), Err(Error::Stale));
    let reopened = b.handle_with_files(files.clone());
    assert_eq!(collect(&reopened, &sb, qb), Err(Error::Stale));
    assert_eq!(
        collect(
            &hb,
            &sb,
            CandidateQuery {
                revision: qb.revision + 1,
                ..qb
            }
        ),
        Err(Error::Stale)
    );
    let mut wrong = id.clone();
    wrong.config = "other".into();
    assert_eq!(
        collect(
            &hb,
            &sb,
            CandidateQuery {
                analysis: &wrong,
                ..qb
            }
        ),
        Err(Error::Stale)
    );
    // An unsupported language proof cannot turn a wrong key into a negative answer.
    for keys in [None, Some([].as_slice())] {
        assert_eq!(
            collect(
                &hb,
                &sb,
                CandidateQuery {
                    proven_keys: keys,
                    ..qb
                }
            )
            .unwrap(),
            (false, vec![])
        );
    }
    assert_eq!(files.visits.load(Ordering::Relaxed), 2);
    let stop = Cancellation::default();
    assert_eq!(
        hb.visit_candidates(&sb, qb, &stop, &mut |_| {
            stop.cancel();
            Ok(())
        }),
        Err(Error::Cancelled)
    );
    assert_eq!(
        ha.visit_candidates(&sa, qa, &c, &mut |_| {
            files.epoch.store(0, Ordering::Release);
            Ok(())
        }),
        Err(Error::Stale)
    );
    files.epoch.store(2, Ordering::Release);
    assert_eq!(collect(&ha, &sa, qa), Err(Error::Stale));
    assert_eq!(collect(&hb, &sb, qb), Err(Error::Stale));
    let active = b.handle_with_files(files);
    let sc = active.prepare_candidates("b", &id, &c).unwrap().unwrap();
    rt.try_revoke().unwrap();
    assert!(collect(&active, &sc, qb).is_err());
}
#[test]
fn proven_stream_keeps_all_455_targets_and_unprojected_holes() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(12_000_000));
    let rt = Runtime::open_managed(SCOPE, ROOT, budget.clone(), &dir.0, 3 << 30).unwrap();
    let id = key("refs");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        if text != "legacy" {
            out.candidate_keys(&[text.into(), "second".into()])?;
        }
        out.append(b"row")
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let mut names = (0..455)
        .map(|i| format!("{ROOT}{i:04}"))
        .collect::<Vec<_>>();
    names.extend([X.into(), Y.into()]);
    for part in names.chunks(32) {
        rt.apply(
            &part
                .iter()
                .map(|u| {
                    save(
                        u,
                        if u == X {
                            "legacy"
                        } else if u == Y {
                            "other"
                        } else {
                            "R/m"
                        },
                    )
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let views = part
            .iter()
            .map(|u| s.view(&id, u).unwrap())
            .collect::<Vec<_>>();
        s.facts_batch(&views, &c).unwrap();
    }
    let files = Arc::new(Inventory {
        tail: true,
        epoch: 1.into(),
        visits: 0.into(),
    });
    let h = s.handle_with_files(files.clone());
    let before = budget.in_use();
    let scope = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
    let keys = ["R/m".into(), "R/m".into()];
    let query = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&keys),
    };
    for _ in 0..2 {
        let mut seen = vec![];
        assert!(
            h.visit_candidates(&scope, query, &c, &mut |u| {
                seen.push(u.to_owned());
                Ok(())
            })
            .unwrap()
        );
        seen.sort();
        assert_eq!(seen, names[..456]);
        assert_eq!(
            seen.chunks(200).map(|p| p.len()).collect::<Vec<_>>(),
            [200, 200, 56]
        );
    }
    assert_eq!(files.visits.load(Ordering::Acquire), 1);
    rt.apply(&[save(Y, "R/new")]).unwrap();
    assert_eq!(
        h.visit_candidates(&scope, query, &c, &mut |_| panic!("stale")),
        Err(Error::Stale)
    );
    drop(scope);
    assert!(budget.in_use() <= before);
}

#[test]
fn released_scope_rechecks_verified_content_and_never_trusts_legacy_manifest() {
    struct Saved {
        epoch: AtomicUsize,
    }
    impl WorkspaceFiles for Saved {
        fn trusted_epoch(&self) -> Option<u64> {
            Some(self.epoch.load(Ordering::Acquire) as u64)
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f(X)?;
            f(Y)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            Ok(if uri == Y {
                "R/m"
            } else if self.epoch.load(Ordering::Acquire) == 1 {
                "other"
            } else {
                "added"
            }
            .into())
        }
        fn confirmed_digest(&self, uri: &str) -> Result<Option<[u8; 32]>> {
            // Known-answer SHA-256 of "other", "added" and "R/m".
            Ok(Some(match self.read(uri)?.as_ref() {
                "other" => OTHER,
                "added" => [
                    39, 155, 138, 96, 244, 68, 250, 139, 98, 117, 104, 124, 231, 228, 67, 99, 217,
                    127, 114, 248, 142, 74, 50, 133, 186, 240, 217, 237, 129, 46, 64, 97,
                ],
                _ => REFERENCE,
            }))
        }
    }
    let dir = CacheDir::new();
    let id = key("rust");
    let open = || {
        let rt = dir.open();
        rt.install_elastic(id.clone(), |_, text, _, out| {
            out.candidate_keys(&[text.into()])?;
            out.append(b"q")
        })
        .unwrap();
        rt
    };
    let c = Cancellation::default();
    {
        let rt = open();
        rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
        let s = rt.session("a").unwrap();
        s.facts_batch(&[s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()], &c)
            .unwrap();
        rt.release_saved(&s, s.revision(), &[X, Y], &c).unwrap();
    }
    let rt = open();
    let s = rt.session("a").unwrap();
    assert!(
        s.handle_with_files(Arc::new(Source("other")))
            .prepare_candidates("a", &id, &c)
            .unwrap()
            .is_none()
    );
    let files = Arc::new(Saved { epoch: 1.into() });
    let keys = ["R/m".into()];
    let hits = |h: &Handle, scope: &CandidateScope| {
        let mut out = vec![];
        let q = CandidateQuery {
            session: "a",
            revision: s.revision(),
            analysis: &id,
            proven_keys: Some(&keys),
        };
        assert!(h.visit_candidates(scope, q, &c, &mut |u| {
            out.push(u.to_string());
            Ok(())
        })?);
        out.sort();
        Ok::<_, Error>(out)
    };
    let h = s.handle_with_files(files.clone());
    let scope = h.prepare_candidates("a", &id, &c).unwrap().unwrap();
    assert_eq!(hits(&h, &scope).unwrap(), [Y]);
    files.epoch.store(2, Ordering::Release);
    assert_eq!(hits(&h, &scope), Err(Error::Stale));
    let h = s.handle_with_files(files);
    let scope = h.prepare_candidates("a", &id, &c).unwrap().unwrap();
    assert_eq!(hits(&h, &scope).unwrap(), [X, Y]);
    rt.invalidate(&id, &[X]).unwrap();
    assert_eq!(hits(&h, &scope), Err(Error::Stale));
}

#[test]
fn missing_or_mutated_key_cannot_exclude_a_target() {
    for damage in [
        "DELETE FROM candidate_lookup WHERE k='R/m'",
        "UPDATE candidate_lookup SET k='R/x' WHERE k='R/m'",
    ] {
        let dir = CacheDir::new();
        let rt = dir.open();
        let id = key("refs");
        rt.install_elastic(id.clone(), |_, text, _, out| {
            out.candidate_keys(&[text.into()])?;
            out.append(b"row")
        })
        .unwrap();
        rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
        let s = rt.session("s").unwrap();
        let c = Cancellation::default();
        s.facts_batch(&[s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()], &c)
            .unwrap();
        let h = s.handle_with_files(Arc::new(Inventory {
            tail: false,
            epoch: 1.into(),
            visits: 0.into(),
        }));
        let old = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
        let keys = ["R/m".into()];
        let q = CandidateQuery {
            session: "s",
            revision: h.revision(),
            analysis: &id,
            proven_keys: Some(&keys),
        };
        rusqlite::Connection::open(dir.0.join("index-v1.sqlite"))
            .unwrap()
            .execute_batch(damage)
            .unwrap();
        let fresh = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
        let mut paths = vec![];
        assert!(
            h.visit_candidates(&fresh, q, &c, &mut |u| {
                paths.push(u.to_owned());
                Ok(())
            })
            .unwrap()
        );
        assert_eq!(paths, [Y]);
        assert_eq!(
            h.visit_candidates(&old, q, &c, &mut |_| panic!("expired projection")),
            Err(Error::Stale)
        );
    }
}

#[test]
fn suppressed_key_insert_cannot_seal_an_incomplete_projection() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("claims");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into(), text.into()])?;
        out.append(b"facts")
    })
    .unwrap();
    rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    s.facts_batch(&[s.view(&id, X).unwrap()], &c).unwrap();
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    db.execute_batch("CREATE TRIGGER suppress BEFORE INSERT ON candidate_lookup WHEN NEW.k='R/m' BEGIN SELECT RAISE(IGNORE); END;").unwrap();
    let write = || s.facts_batch(&[s.view(&id, Y).unwrap()], &c);
    assert!(write().is_err());
    assert_eq!(rt.cache_stats().unwrap().writes, 1);
    db.execute_batch("DROP TRIGGER suppress").unwrap();
    write().unwrap();
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
}

#[test]
fn resident_content_cannot_override_a_conflicting_inventory_stamp() {
    struct Newer;
    impl WorkspaceFiles for Newer {
        fn trusted_epoch(&self) -> Option<u64> {
            Some(2)
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f(X)
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            Ok("R/m".into())
        }
        fn confirmed_digest(&self, _: &str) -> Result<Option<[u8; 32]>> {
            Ok(Some(REFERENCE))
        }
    }
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("claims");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"facts")
    })
    .unwrap();
    rt.apply(&[save(X, "R/x")]).unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    s.facts_batch(&[s.view(&id, X).unwrap()], &c).unwrap();
    let h = s.handle_with_files(Arc::new(Newer));
    assert!(matches!(
        h.prepare_candidates("s", &id, &c),
        Err(Error::Stale)
    ));
    assert_eq!(h.revision(), u64::MAX);
}

#[test]
fn trusted_first_and_repeat_do_not_revisit_unrelated_inventory() {
    struct Graph {
        n: usize,
        visits: AtomicUsize,
        reads: AtomicUsize,
    }
    const TAIL: &str = "file:///fixture/z";
    impl WorkspaceFiles for Graph {
        fn trusted_epoch(&self) -> Option<u64> {
            Some(1)
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            for i in 0..self.n {
                self.visits.fetch_add(1, Ordering::Relaxed);
                f(&format!("{ROOT}a{i:05}"))?;
            }
            self.visits.fetch_add(1, Ordering::Relaxed);
            f(TAIL)
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Ok(if u == TAIL { "R/m" } else { "other" }.into())
        }
        fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
            Ok(Some(if u == TAIL { REFERENCE } else { OTHER }))
        }
    }
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(5_000_000));
    let rt = Runtime::open_managed(SCOPE, ROOT, budget.clone(), &dir.0, 3 << 30).unwrap();
    let id = key("inventory");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"unit")
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let mut from = 0;
    for n in [100, 10000] {
        let paths = (from..n)
            .map(|i| format!("{ROOT}a{i:05}"))
            .chain(std::iter::once(TAIL.into()))
            .collect::<Vec<_>>();
        for batch in paths.chunks(32) {
            rt.apply(
                &batch
                    .iter()
                    .map(|u| save(u, if u == TAIL { "R/m" } else { "other" }))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let views = batch
                .iter()
                .map(|u| s.view(&id, u).unwrap())
                .collect::<Vec<_>>();
            s.facts_batch(&views, &c).unwrap();
            rt.release_saved(
                &s,
                s.revision(),
                &batch.iter().map(String::as_str).collect::<Vec<_>>(),
                &c,
            )
            .unwrap();
        }
        from = n;
        let files = Arc::new(Graph {
            n,
            visits: 0.into(),
            reads: 0.into(),
        });
        let h = s.handle_with_files(files.clone());
        let before = budget.in_use();
        let scope = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
        let keys = ["R/m".into()];
        for pass in 0..2 {
            let t = std::time::Instant::now();
            let q = CandidateQuery {
                session: "s",
                revision: h.revision(),
                analysis: &id,
                proven_keys: Some(&keys),
            };
            let mut result = vec![];
            assert!(
                h.visit_candidates(&scope, q, &c, &mut |u| {
                    result.push(u.to_string());
                    Ok(())
                })
                .unwrap()
            );
            assert_eq!(result, [TAIL]);
            let pair = h.read_cached_facts("s", &id, &result[0], &c).unwrap();
            assert_eq!(pair.facts.as_ref().unwrap().as_slice(), b"unit");
            assert_eq!(files.visits.load(Ordering::Relaxed), n + 1);
            assert_eq!(files.reads.swap(0, Ordering::Relaxed), result.len());
            println!(
                "candidate n={n} pass={pass} time_us={} uri_visits=0 source_calls={} source_bytes={} proof_plus_hit={}",
                t.elapsed().as_micros(),
                result.len(),
                pair.snapshot.text.len(),
                budget.in_use() - before
            );
        }
    }
}

#[test]
fn another_producer_may_fill_cache_without_expiring_proven_rows() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("java");
    let mapper = key("java-mybatis");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"unit")
    })
    .unwrap();
    install(&rt, mapper.clone(), &Arc::new(AtomicUsize::new(0)));
    rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    s.facts_batch(&[s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()], &c)
        .unwrap();
    let h = s.handle_with_files(Arc::new(Inventory {
        tail: false,
        epoch: 1.into(),
        visits: 0.into(),
    }));
    let scope = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
    let keys = ["R/m".into()];
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&keys),
    };
    let check = || {
        let mut found = vec![];
        assert!(h.visit_candidates(&scope, q, &c, &mut |uri| {
            found.push(uri.to_owned());
            Ok(())
        })?);
        assert_eq!(found, [Y]);
        Ok::<_, Error>(())
    };
    check().unwrap();
    s.facts(&s.view(&mapper, X).unwrap(), &c).unwrap();
    check().expect("other producer single write");
    s.facts_batch(&[s.view(&mapper, Y).unwrap()], &c).unwrap();
    check().expect("other producer batch");
    rt.invalidate(&id, &[X]).unwrap();
    assert_eq!(check(), Err(Error::Stale));
}

#[test]
fn early_saved_reads_leave_verified_candidates_for_background_hits() {
    struct Inputs;
    impl WorkspaceFiles for Inputs {
        fn trusted_epoch(&self) -> Option<u64> {
            Some(1)
        }
        fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
            Ok(Some(if u == X { OTHER } else { REFERENCE }))
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f(X)?;
            f(Y)
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            Ok(if u == X { "other" } else { "R/m" }.into())
        }
    }
    for route in ["background", "resident", "joint", "facts"] {
        let dir = CacheDir::new();
        let id = key("java");
        let calls = Arc::new(AtomicUsize::new(0));
        let open = || {
            let rt = dir.open();
            let count = calls.clone();
            rt.install_elastic(id.clone(), move |_, text, _, out| {
                count.fetch_add(1, Ordering::Relaxed);
                if out.wants_candidate_keys() {
                    out.candidate_keys(&[text.into()])?;
                }
                out.append(b"unit")
            })
            .unwrap();
            rt
        };
        let c = Cancellation::default();
        {
            let rt = open();
            let s = rt.session("s").unwrap();
            let h = s.handle_with_files(Arc::new(Inputs));
            for u in [X, Y] {
                if route == "joint" {
                    h.read_with_facts("s", &id, u, &c).unwrap();
                }
                if route == "facts" {
                    h.file_facts("s", &id, u, &c).unwrap();
                }
            }
            rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
            let views = [X, Y].map(|u| s.view(&id, u).unwrap());
            if route == "resident" {
                for v in &views {
                    s.facts(v, &c).unwrap();
                }
            }
            s.facts_batch(&views, &c).unwrap();
            assert_eq!(rt.cache_stats().unwrap().writes, 2);
        }
        let rt = open();
        let s = rt.session("new").unwrap();
        let h = s.handle_with_files(Arc::new(Inputs));
        let scope = h.prepare_candidates("new", &id, &c).unwrap();
        let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
        for table in [
            "shared_facts_v1",
            "candidate_doc",
            "candidate_check",
            "candidate_lookup",
        ] {
            let rows = db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                r.get::<_, usize>(0)
            });
            println!("handoff {route} {table} {rows:?}");
        }
        let scope = scope.expect("early write must be selectable");
        for _ in 0..2 {
            let mut hits = vec![];
            let keys = ["R/m".to_string()];
            let q = CandidateQuery {
                session: "new",
                revision: h.revision(),
                analysis: &id,
                proven_keys: Some(&keys),
            };
            assert!(
                h.visit_candidates(&scope, q, &c, &mut |uri| {
                    hits.push(uri.to_owned());
                    Ok(())
                })
                .unwrap()
            );
            assert_eq!(hits, [Y]);
            assert!(
                h.read_cached_facts("new", &id, Y, &c)
                    .unwrap()
                    .facts
                    .is_some()
            );
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn early_projection_rejects_drafts_and_interrupted_publication() {
    for mode in ["draft", "cancel", "revoke", "delete", "sql"] {
        let dir = CacheDir::new();
        let rt = Arc::new(dir.open());
        let weak = Arc::downgrade(&rt);
        let id = key("java");
        rt.install_elastic(id.clone(), move |_, text, c, out| {
            assert_eq!(out.wants_candidate_keys(), text != "draft");
            if out.wants_candidate_keys() {
                out.candidate_keys(&[text.into()])?;
            }
            out.append(b"unit")?;
            if text == "new" {
                let rt = weak.upgrade().unwrap();
                match mode {
                    "cancel" => c.cancel(),
                    "revoke" => rt.try_revoke()?,
                    "delete" => rt.apply(&[Change::Deleted { uri: X.into() }])?,
                    _ => {}
                }
            }
            Ok(())
        })
        .unwrap();
        let s = rt.session("a").unwrap();
        let c = Cancellation::default();
        rt.apply(&[save(Y, "seed")]).unwrap();
        s.facts_batch(&[s.view(&id, Y).unwrap()], &c).unwrap();
        let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
        if mode == "draft" {
            rt.apply(&[Change::Edit {
                session: "a".into(),
                document: Document {
                    uri: X.into(),
                    version: 2,
                },
                text: "draft".into(),
            }])
            .unwrap();
        }
        if mode == "sql" {
            db.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON candidate_lookup WHEN NEW.k='new' BEGIN SELECT RAISE(ABORT,'key fault'); END;").unwrap();
        }
        let h = s.handle_with_files(Arc::new(Source("new")));
        let result = h.read_with_facts("a", &id, X, &c);
        if matches!(mode, "draft" | "sql") {
            assert_eq!(result.unwrap().facts.as_slice(), b"unit");
            let stats = rt.cache_stats().unwrap();
            assert_eq!(stats.writes, 1);
            assert_eq!(stats.last_error.is_some(), mode == "sql");
        } else {
            assert!(result.is_err());
        }
        for table in [
            "shared_facts_v1",
            "candidate_doc",
            "candidate_check",
            "candidate_lookup",
        ] {
            let count = db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                    r.get::<_, usize>(0)
                })
                .unwrap();
            assert_eq!(count, usize::from(mode != "revoke"), "{mode} {table}");
        }
    }
}

#[test]
fn edit_rebind_keeps_only_saved_proof_and_includes_every_current_overlay() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("rust");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"unit")
    })
    .unwrap();
    rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
    let s = rt.session("s").unwrap();
    let b = rt.session("b").unwrap();
    let c = Cancellation::default();
    let views = [X, Y].map(|u| s.view(&id, u).unwrap());
    s.facts_batch(&views, &c).unwrap();
    let files = Arc::new(Inventory {
        tail: false,
        epoch: 1.into(),
        visits: 0.into(),
    });
    let bind = || s.handle_with_files(files.clone());
    let old = bind();
    let base = old.prepare_candidates("s", &id, &c).unwrap().unwrap();
    let keys = ["R/m".to_string()];
    let run = |h: &Handle, p: &CandidateScope| {
        let q = CandidateQuery {
            session: "s",
            revision: h.revision(),
            analysis: &id,
            proven_keys: Some(&keys),
        };
        let mut hits = vec![];
        assert!(h.visit_candidates(p, q, &c, &mut |u| {
            hits.push(u.to_owned());
            Ok(())
        })?);
        hits.sort();
        Ok::<_, Error>(hits)
    };
    assert_eq!(run(&old, &base).unwrap(), [Y]);
    const Z: &str = "file:///fixture/z";
    let edit = |uri: &str, version| Change::Edit {
        session: "s".into(),
        document: Document {
            uri: uri.into(),
            version,
        },
        text: "new module".into(),
    };
    rt.apply(&[edit(X, 2), edit(Y, 2), edit(Z, 1)]).unwrap();
    let h = bind();
    assert_eq!(run(&old, &base), Err(Error::Stale));
    assert_eq!(run(&h, &base), Err(Error::Stale));
    let next = h
        .rebind_candidates("s", &base, &c)
        .unwrap()
        .expect("reuse saved proof across edit");
    assert_eq!(run(&h, &next).unwrap(), [X, Y, Z]);
    assert_eq!(&*h.read("s", Z).unwrap().text, "new module");
    assert!(b.read("b", Z).is_err());
    assert!(matches!(s.facts(&views[0], &c), Err(Error::Stale)));
    rt.apply(&[X, Y, Z].map(|u| Change::Close {
        session: "s".into(),
        uri: u.into(),
    }))
    .unwrap();
    let clean = bind();
    let restored = clean.rebind_candidates("s", &next, &c).unwrap().unwrap();
    assert_eq!(run(&clean, &restored).unwrap(), [Y]);
    assert_eq!(files.visits.load(Ordering::Relaxed), 1);
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
}

#[test]
fn rebind_fences_attachment_inventory_cancellation_and_saved_mutation() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("rust");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"unit")
    })
    .unwrap();
    rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
    let s = rt.session("s").unwrap();
    let b = rt.session("b").unwrap();
    let c = Cancellation::default();
    s.facts_batch(&[s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()], &c)
        .unwrap();
    let inventory = || {
        Arc::new(Inventory {
            tail: false,
            epoch: 1.into(),
            visits: 0.into(),
        })
    };
    let files = inventory();
    let bind = || s.handle_with_files(files.clone());
    let base = bind().prepare_candidates("s", &id, &c).unwrap().unwrap();
    assert!(bind().rebind_candidates("s", &base, &c).unwrap().is_none());
    assert!(matches!(
        b.handle_with_files(files.clone())
            .rebind_candidates("b", &base, &c),
        Err(Error::Denied)
    ));
    let cancelled = Cancellation::default();
    cancelled.cancel();
    for version in 2..66 {
        rt.apply(&[Change::Edit {
            session: "s".into(),
            document: Document {
                uri: X.into(),
                version,
            },
            text: format!("module{version}").into(),
        }])
        .unwrap();
        let h = bind();
        assert!(matches!(
            h.rebind_candidates("s", &base, &cancelled),
            Err(Error::Cancelled)
        ));
        assert!(h.rebind_candidates("s", &base, &c).unwrap().is_some());
    }
    assert_eq!(files.visits.load(Ordering::Relaxed), 1);
    assert!(
        s.handle_with_files(inventory())
            .rebind_candidates("s", &base, &c)
            .unwrap()
            .is_none()
    );
    let dirty = bind().prepare_candidates("s", &id, &c).unwrap().unwrap();
    rt.apply(&[Change::Close {
        session: "s".into(),
        uri: X.into(),
    }])
    .unwrap();
    assert!(bind().rebind_candidates("s", &dirty, &c).unwrap().is_none());
    let h = bind();
    files.epoch.store(0, Ordering::Release);
    assert!(matches!(
        h.rebind_candidates("s", &base, &c),
        Err(Error::Stale)
    ));
    assert!(bind().rebind_candidates("s", &base, &c).unwrap().is_none());
    files.epoch.store(2, Ordering::Release);
    assert!(bind().rebind_candidates("s", &base, &c).unwrap().is_none());
    let fresh = bind().prepare_candidates("s", &id, &c).unwrap().unwrap();
    rt.apply(&[save(X, "equal")]).unwrap();
    assert!(bind().rebind_candidates("s", &fresh, &c).unwrap().is_none());
    let reopened = s.replace_clean(bind().revision(), &c).unwrap();
    let h = reopened.handle_with_files(files);
    assert!(matches!(
        h.rebind_candidates("s", &fresh, &c),
        Err(Error::Denied)
    ));
    rt.revoke();
    assert!(h.rebind_candidates("s", &fresh, &c).is_err());
}

#[test]
fn rebind_reclaims_draft_leases_and_rejects_intervening_projection_writes() {
    let dir = CacheDir::new();
    let pool = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, pool.clone(), &dir.0, DISK).unwrap();
    let id = key("rust");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"unit")
    })
    .unwrap();
    rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    s.facts(&s.view(&id, X).unwrap(), &c).unwrap();
    let files = Arc::new(Inventory {
        tail: false,
        epoch: 1.into(),
        visits: 0.into(),
    });
    let base = s
        .handle_with_files(files.clone())
        .prepare_candidates("s", &id, &c)
        .unwrap()
        .unwrap();
    rt.apply(&[Change::Edit {
        session: "s".into(),
        document: Document {
            uri: X.into(),
            version: 2,
        },
        text: "new".into(),
    }])
    .unwrap();
    let h = s.handle_with_files(files);
    let before = pool.in_use();
    let pressure = pool.reserve(2_000_000 - before).unwrap();
    assert!(matches!(
        h.rebind_candidates("s", &base, &c),
        Err(Error::BudgetExceeded)
    ));
    drop(pressure);
    let p = h.rebind_candidates("s", &base, &c).unwrap().unwrap();
    assert!(pool.in_use() > before);
    drop(p);
    assert_eq!(pool.in_use(), before);
    s.facts(&s.view(&id, Y).unwrap(), &c).unwrap();
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
    assert!(matches!(
        h.rebind_candidates("s", &base, &c),
        Err(Error::Stale)
    ));
}

include!("symbol_probe.rs");
