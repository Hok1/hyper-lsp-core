// Private fixture provider: each source is a symbol name.
mod symbol_probe {
    use super::*;
    // Toy provider only. Every non-empty substring has a prefix of 1..3
    // folded Unicode scalars. Recheck the whole predicate at authorized read.
    fn projection(name: &str) -> Vec<String> {
        let folded = name.to_lowercase();
        let mut keys = vec!["complete".to_owned()];
        for (i, _) in folded.char_indices() {
            let mut key = "s:".to_owned();
            for ch in folded[i..].chars().take(3) {
                key.push(ch);
                keys.push(key.clone());
            }
        }
        keys
    }
    fn needle(q: &str) -> String {
        format!("s:{}", q.to_lowercase().chars().take(3).collect::<String>())
    }
    #[test]
    fn exact_key_is_not_a_substring_proof() {
        let dir = CacheDir::new();
        let rt = dir.open();
        let id = key("symbols-v1");
        rt.install_elastic(id.clone(), |_, text, _, out| {
            out.candidate_keys(&projection(text))?;
            out.append(text.as_bytes())
        })
        .unwrap();
        rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
        let s = rt.session("s").unwrap();
        let c = Cancellation::default();
        s.facts_batch(&[s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()], &c)
            .unwrap();
        let files = Arc::new(Inventory {
            tail: false,
            epoch: 1.into(),
            visits: 0.into(),
        });
        let h = s.handle_with_files(files);
        let p = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
        let mut actual = vec![];
        let q = CandidateQuery {
            session: "s",
            revision: h.revision(),
            analysis: &id,
            proven_keys: Some(&[needle("ThE")]),
        };
        assert!(
            h.visit_candidates(&p, q, &c, &mut |u| {
                actual.push(u.to_string());
                Ok(())
            })
            .unwrap()
        );
        assert_eq!(actual, [X], "full name equality lost a valid substring");
    }

    // One source declaration per file. Fixture ordering is URI, not a proposed UI order.
    const HITS: usize = 455;
    const SIZE: usize = 150;
    fn path(prefix: char, i: usize) -> String {
        format!("{ROOT}{prefix}{i:05}")
    }
    fn source(u: &str) -> &'static str {
        if u.starts_with("file:///fixture/z") {
            "R/m"
        } else {
            "other"
        }
    }
    struct Files {
        noise: usize,
        visits: AtomicUsize,
        reads: AtomicUsize,
        bytes: AtomicUsize,
        epoch: AtomicUsize,
    }
    impl WorkspaceFiles for Files {
        fn trusted_epoch(&self) -> Option<u64> {
            let e = self.epoch.load(Ordering::Acquire);
            (e != 0).then_some(e as u64)
        }
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            for (p, n) in [('a', self.noise), ('z', HITS)] {
                for i in 0..n {
                    if c.cancelled() {
                        return Err(Error::Cancelled);
                    }
                    self.visits.fetch_add(1, Ordering::Relaxed);
                    f(&path(p, i))?;
                }
            }
            Ok(())
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            let name = source(u);
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.bytes.fetch_add(name.len(), Ordering::Relaxed);
            Ok(name.into())
        }
        fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
            Ok(Some(if source(u) == "other" {
                OTHER
            } else {
                REFERENCE
            }))
        }
    }
    fn visit(
        h: &Handle,
        p: &CandidateScope,
        id: &Analysis,
        k: String,
        c: &Cancellation,
        mut emit: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let q = CandidateQuery {
            session: "s",
            revision: h.revision(),
            analysis: id,
            proven_keys: Some(&[k]),
        };
        if !h.visit_candidates(p, q, c, &mut emit)? {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
    // Only for clean calibration. A reserved absent key enumerates all unconditional
    // holes. A positive marker then distinguishes a sealed empty key set from
    // the fixture provider's explicit complete (possibly empty) symbol list.
    fn ready(
        h: &Handle,
        p: &CandidateScope,
        id: &Analysis,
        n: usize,
        c: &Cancellation,
    ) -> Result<bool> {
        let mut holes = 0;
        visit(h, p, id, "absent".into(), c, |_| {
            holes += 1;
            Ok(())
        })?;
        if holes != 0 {
            return Ok(false);
        }
        let mut covered = 0;
        visit(h, p, id, "complete".into(), c, |_| {
            covered += 1;
            Ok(())
        })?;
        Ok(covered == n)
    }
    struct Token<'a> {
        scope: &'a CandidateScope,
        query: String,
        last: String,
    }
    struct Window<'a> {
        items: Vec<String>,
        total: usize,
        next: Option<Token<'a>>,
        _lease: Lease,
    }
    fn page<'a>(
        h: &Handle,
        p: &'a CandidateScope,
        id: &Analysis,
        term: &str,
        after: Option<&Token<'_>>,
        c: &Cancellation,
    ) -> Result<Window<'a>> {
        if term.is_empty() {
            return Err(Error::Invalid);
        }
        if after.is_some_and(|t| !std::ptr::eq(p, t.scope) || t.query != term) {
            return Err(Error::Stale);
        }
        let _lease = h.reserve(
            (SIZE + 1) * (std::mem::size_of::<String>() + path('z', 0).len()) + term.len(),
        )?;
        let mut top = std::collections::BinaryHeap::<String>::with_capacity(SIZE + 1);
        let mut total = 0;
        let mut left = 0;
        let folded = term.to_lowercase();
        visit(h, p, id, needle(term), c, |u| {
            let cached = h.read_cached_facts("s", id, u, c)?;
            let name = match &cached.facts {
                Some(f) => std::str::from_utf8(f.as_slice()).map_err(|_| Error::Invalid)?,
                None => cached.snapshot.text.as_ref(),
            };
            if name.to_lowercase().contains(&folded) {
                total += 1;
                if after.is_none_or(|t| u > t.last.as_str()) {
                    left += 1;
                    top.push(u.into());
                    if top.len() > SIZE {
                        top.pop();
                    }
                }
            }
            Ok(())
        })?;
        let items = top.into_sorted_vec();
        let next = (left > SIZE).then(|| Token {
            scope: p,
            query: term.into(),
            last: items.last().unwrap().clone(),
        });
        Ok(Window {
            items,
            total,
            next,
            _lease,
        })
    }

    #[test]
    fn sparse_pages_and_dirty_fences() {
        let dir = CacheDir::new();
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::open_managed(SCOPE, ROOT, budget.clone(), &dir.0, 3 << 30).unwrap();
        let id = key("symbol-fixture-v1");
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        rt.install_elastic(id.clone(), move |_, text, _, out| {
            count.fetch_add(1, Ordering::Relaxed);
            if out.wants_candidate_keys() {
                out.candidate_keys(&projection(text))?;
            }
            out.append(text.as_bytes())
        })
        .unwrap();
        let c = Cancellation::default();
        let s = rt.session("s").unwrap();
        let mut from = 0;
        for n in [100, 10000] {
            for (prefix, start, end) in [
                ('a', from, n),
                ('z', if from == 0 { 0 } else { HITS }, HITS),
            ] {
                for first in (start..end).step_by(32) {
                    let paths = (first..end.min(first + 32))
                        .map(|i| path(prefix, i))
                        .collect::<Vec<_>>();
                    rt.apply(&paths.iter().map(|u| save(u, source(u))).collect::<Vec<_>>())
                        .unwrap();
                    s.facts_batch(
                        &paths
                            .iter()
                            .map(|u| s.view(&id, u).unwrap())
                            .collect::<Vec<_>>(),
                        &c,
                    )
                    .unwrap();
                    rt.release_saved(
                        &s,
                        s.revision(),
                        &paths.iter().map(String::as_str).collect::<Vec<_>>(),
                        &c,
                    )
                    .unwrap();
                }
            }
            from = n;
            let files = Arc::new(Files {
                noise: n,
                visits: 0.into(),
                reads: 0.into(),
                bytes: 0.into(),
                epoch: 1.into(),
            });
            let h = s.handle_with_files(files.clone());
            let t = std::time::Instant::now();
            let p = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
            assert!(ready(&h, &p, &id, n + HITS, &c).unwrap());
            let calibration = t.elapsed();
            let before = rt.cache_stats().unwrap();
            let mut cursor = None;
            let mut offset = 0;
            let mut timings = Vec::new();
            loop {
                let t = std::time::Instant::now();
                let w = page(&h, &p, &id, "r/", cursor.as_ref(), &c).unwrap();
                timings.push(t.elapsed());
                assert_eq!(w.total, HITS);
                for u in w.items {
                    assert_eq!(u, path('z', offset));
                    offset += 1;
                }
                cursor = w.next;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(offset, HITS);
            assert_eq!(timings.len(), 4);
            assert_eq!(files.reads.load(Ordering::Relaxed), HITS * 4);
            let stats = rt.cache_stats().unwrap();
            assert_eq!(stats.hits - before.hits, (HITS * 4) as u64);
            println!(
                "PROBE noise={n} calibration={calibration:?} page_times={timings:?} reads={} bytes={} hits={} db={} peak_lease={}",
                files.reads.load(Ordering::Relaxed),
                files.bytes.load(Ordering::Relaxed),
                stats.hits - before.hits,
                stats.database_bytes,
                budget.peak()
            );
            let before = files.reads.load(Ordering::Relaxed);
            assert_eq!(page(&h, &p, &id, "absent", None, &c).unwrap().total, 0);
            assert_eq!(files.reads.load(Ordering::Relaxed), before);
            let first = page(&h, &p, &id, "/M", None, &c).unwrap();
            assert_eq!(first.total, HITS);
            let token = first.next.as_ref().unwrap();
            assert!(matches!(
                page(&h, &p, &id, "/m", Some(token), &c),
                Err(Error::Stale)
            ));
            assert_eq!(files.visits.load(Ordering::Relaxed), n + HITS);
            assert_eq!(files.reads.load(Ordering::Relaxed) - before, HITS);
            assert_eq!(calls.load(Ordering::Relaxed), n + HITS);
            let cancel = Cancellation::default();
            cancel.cancel();
            assert!(matches!(
                page(&h, &p, &id, "/M", Some(token), &cancel),
                Err(Error::Cancelled)
            ));
            if n == 10000 {
                let edit = |uri: String, text: &str| Change::Edit {
                    session: "s".into(),
                    document: Document { uri, version: 2 },
                    text: text.into(),
                };
                rt.apply(&[
                    edit(path('z', 0), "foo"),
                    edit(path('a', 0), "r/M"),
                    edit(path('b', 0), "R/m"),
                ])
                .unwrap();
                let fresh = s.handle_with_files(files.clone());
                let reb = fresh.rebind_candidates("s", &p, &c).unwrap().unwrap();
                assert!(matches!(
                    page(&fresh, &reb, &id, "/M", Some(token), &c),
                    Err(Error::Stale)
                ));
                let result = page(&fresh, &reb, &id, "/M", None, &c).unwrap();
                assert_eq!(result.total, HITS + 1);
                assert_eq!(
                    &result.items[..3],
                    &[path('a', 0), path('b', 0), path('z', 1)]
                );
                files.epoch.store(0, Ordering::Release);
                assert!(matches!(
                    page(&fresh, &reb, &id, "/M", None, &c),
                    Err(Error::Stale)
                ));
                files.epoch.store(2, Ordering::Release);
                let changed = s.handle_with_files(files.clone());
                assert!(changed.rebind_candidates("s", &p, &c).unwrap().is_none());
                rt.revoke();
                assert!(page(&changed, &reb, &id, "/M", None, &c).is_err());
            }
        }
    }

    #[test]
    fn missing_or_unmarked_projection_never_ready() {
        for kind in ["hole", "empty", "changed"] {
            let dir = CacheDir::new();
            let rt = dir.open();
            let id = key("symbol-fixture-v1");
            rt.install_elastic(id.clone(), move |uri, text, _, out| {
                if uri == X || kind == "changed" {
                    out.candidate_keys(&projection(text))?;
                } else if kind == "empty" {
                    out.candidate_keys(&[])?;
                }
                out.append(text.as_bytes())
            })
            .unwrap();
            rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
            let s = rt.session("s").unwrap();
            let c = Cancellation::default();
            s.facts_batch(&[s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()], &c)
                .unwrap();
            let files = Arc::new(Inventory {
                tail: false,
                epoch: 1.into(),
                visits: 0.into(),
            });
            let h = s.handle_with_files(files.clone());
            let p = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
            assert_eq!(ready(&h, &p, &id, 2, &c).unwrap(), kind == "changed");
            if kind == "changed" {
                let stop = Cancellation::default();
                assert!(matches!(
                    visit(&h, &p, &id, "complete".into(), &stop, |_| {
                        stop.cancel();
                        Ok(())
                    }),
                    Err(Error::Cancelled)
                ));
                rt.apply(&[save(X, "equal")]).unwrap();
                assert!(matches!(
                    page(&h, &p, &id, "The", None, &c),
                    Err(Error::Stale)
                ));
                assert!(
                    s.handle_with_files(files)
                        .rebind_candidates("s", &p, &c)
                        .unwrap()
                        .is_none()
                );
            }
        }
    }
}
