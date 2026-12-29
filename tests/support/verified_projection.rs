use super::*;
use std::sync::atomic::AtomicBool;
const MARKER: &str = "fixture/symbols/v1";
const TEXT: &str = "😀Äbc\n😀Äbc";
const NOISE: &str = "other";
struct Inventory {
    noise: usize,
    total: usize,
    epoch: AtomicUsize,
    reads: AtomicUsize,
    visits: AtomicUsize,
    deny: AtomicBool,
}
fn path(i: usize) -> String {
    format!("{ROOT}{i:05}")
}
const TAIL: usize = 228;
impl Inventory {
    fn new(noise: usize) -> Arc<Self> {
        Arc::new(Self {
            noise,
            total: noise + TAIL,
            epoch: 1.into(),
            reads: 0.into(),
            visits: 0.into(),
            deny: false.into(),
        })
    }
    fn slot(&self, u: &str) -> Result<usize> {
        let i = u
            .strip_prefix(ROOT)
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or(Error::Denied)?;
        if self.deny.load(Ordering::Acquire) || i >= self.total || u != path(i) {
            return Err(Error::Denied);
        }
        Ok(usize::from(i >= self.noise))
    }
    fn text(&self, u: &str) -> Result<&'static str> {
        Ok([NOISE, TEXT][self.slot(u)?])
    }
}
impl WorkspaceFiles for Inventory {
    fn authorized_digest(&self, u: &str, epoch: u64) -> Result<Option<[u8; 32]>> {
        if self.trusted_epoch() != Some(epoch) {
            return Err(Error::Stale);
        }
        self.confirmed_digest(u)
    }

    fn trusted_epoch(&self) -> Option<u64> {
        let e = self.epoch.load(Ordering::Acquire);
        (e > 0).then_some(e as u64)
    }
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for i in 0..self.total {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            self.visits.fetch_add(1, Ordering::Relaxed);
            f(&path(i))?
        }
        Ok(())
    }
    fn read(&self, u: &str) -> Result<Arc<str>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(self.text(u)?.into())
    }
    fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
        Ok(Some(STAMPS[self.slot(u)?]))
    }
}
const STAMPS: [[u8; 32]; 2] = [
    [
        217, 41, 138, 16, 209, 176, 115, 88, 55, 220, 75, 216, 93, 172, 100, 27, 15, 60, 239, 39,
        164, 126, 93, 83, 165, 79, 47, 63, 91, 47, 207, 250,
    ],
    [
        197, 118, 37, 171, 163, 247, 84, 90, 210, 165, 123, 186, 140, 136, 252, 247, 114, 27, 246,
        210, 49, 244, 64, 27, 155, 106, 64, 33, 237, 203, 69, 29,
    ],
];
#[test]
fn verified_saved_hits_do_not_read_sources() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
    let id = key("fixture");
    rt.install_elastic(id.clone(), |_, _, _, w| {
        w.candidate_keys(&[MARKER.into()])?;
        w.append(b"opaque")
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let mut files = Inventory::new(0);
    Arc::get_mut(&mut files).unwrap().total = 1;
    let u = path(0);
    rt.apply(&[save(&u, TEXT)]).unwrap();
    s.facts(&s.view(&id, &u).unwrap(), &c).unwrap();
    let h = s.handle_with_files(files.clone());
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&[MARKER.into()]),
    };
    let ordinary = h.prepare_candidates("s", &id, &c).unwrap().unwrap();
    assert!(
        !h.visit_projected(&ordinary, MARKER, q, &c, &mut |_, _| panic!())
            .unwrap()
    );
    assert!(
        h.prepare_projection("s", &id, "unknown", &c)
            .unwrap()
            .is_none()
    );
    let p = h.prepare_projection("s", &id, MARKER, &c).unwrap().unwrap();
    assert!(
        !h.visit_projected(&p, "different", q, &c, &mut |_, _| panic!())
            .unwrap()
    );
    let mut seen = 0;
    assert!(
        h.visit_projected(&p, MARKER, q, &c, &mut |uri, value| {
            assert_eq!(uri, u);
            assert!(matches!(value, Projected::Saved(b"opaque")));
            seen += 1;
            Ok(())
        })
        .unwrap()
    );
    assert_eq!(seen, 1);
    let before = budget.in_use();
    let pressure = budget.reserve(2_000_000 - before).unwrap();
    assert!(
        h.visit_projected(&p, MARKER, q, &c, &mut |_, _| panic!())
            .is_err()
    );
    drop(pressure);
    assert_eq!(budget.in_use(), before);
    let stopped = Cancellation::default();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|threads| {
        let barrier = &barrier;
        let token = stopped.clone();
        threads.spawn(move || {
            barrier.wait();
            token.cancel();
            barrier.wait();
        });
        assert!(matches!(
            h.visit_projected(&p, MARKER, q, &stopped, &mut |_, _| {
                barrier.wait();
                barrier.wait();
                Ok(())
            }),
            Err(Error::Cancelled)
        ));
    });
    assert_eq!(budget.in_use(), before);
    rt.apply(&[save(&u, "😀Öbc\n😀Öbc")]).unwrap();
    assert!(matches!(
        h.visit_projected(&p, MARKER, q, &c, &mut |_, _| panic!()),
        Err(Error::Stale)
    ));
    assert_eq!(
        files.reads.load(Ordering::Relaxed),
        0,
        "saved payload reread source"
    );
}

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
struct Row {
    matched: String,
    display: String,
    kind: String,
    range: Range,
}
fn rows(text: &str) -> Vec<Row> {
    text.lines()
        .enumerate()
        .map(|(i, line)| {
            let name = line.trim_start_matches('😀');
            let start = Position {
                line: i as u32,
                character: (line.len() != name.len()) as u32 * 2,
            };
            Row {
                matched: name.into(),
                display: format!("{name}({i})"),
                kind: "method".into(),
                range: Range {
                    start,
                    end: Position {
                        character: line.encode_utf16().count() as u32,
                        ..start
                    },
                },
            }
        })
        .collect()
}

struct Ready(CandidateScope, Analysis);
type Hit = (String, Range, String, String);
struct Cursor<'a> {
    p: &'a Ready,
    term: String,
    ticket: u64,
    size: usize,
    offset: usize,
    last: Hit,
}
struct Page<'a> {
    rows: Vec<Hit>,
    next: Option<Cursor<'a>>,
    total: usize,
    _lease: Lease,
}
fn page<'a, const SIZE: usize>(
    h: &Handle,
    p: &'a Ready,
    term: &str,
    ticket: u64,
    offset: usize,
    after: Option<&Cursor<'_>>,
    c: &Cancellation,
) -> Result<Page<'a>> {
    if c.cancelled() {
        return Err(Error::Cancelled);
    }
    if after.map_or(offset != 0, |a| {
        !std::ptr::eq(a.p, p)
            || a.term != term
            || a.offset != offset
            || a.ticket != ticket
            || a.size != SIZE
    }) {
        return Err(Error::Stale);
    }
    let lower = term.to_lowercase();
    let ch = lower.chars().next().ok_or(Error::Invalid)?;
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &p.1,
        proven_keys: Some(&[format!("s:{ch}")]),
    };

    let _lease = h.reserve((SIZE + 2) * (std::mem::size_of::<Hit>() + 128) + term.len())?;
    let mut heap = std::collections::BinaryHeap::with_capacity(SIZE + 1);
    let mut total = 0;
    if !h.visit_projected(&p.0, "sealed", q, c, &mut |u, value| {
        let _scratch = h.reserve(2048)?;
        let decoded: Vec<Row> = match value {
            Projected::Saved(data) => serde_json::from_slice(data).map_err(|_| Error::Invalid)?,
            Projected::Draft => rows(&h.read("s", u)?.text),
        };
        for r in decoded {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if !r.matched.to_lowercase().contains(&lower) {
                continue;
            }
            total += 1;
            let hit = (u.to_string(), r.range, r.display, r.kind);
            if after.is_none_or(|a| hit > a.last) {
                heap.push(hit);
                if heap.len() > SIZE {
                    heap.pop();
                }
            }
        }
        Ok(())
    })? {
        return Err(Error::Unavailable);
    }
    let rows = heap.into_sorted_vec();
    let offset = offset + rows.len();
    let next = (offset < total).then(|| Cursor {
        p,
        term: term.into(),
        ticket,
        size: SIZE,
        offset,
        last: rows.last().unwrap().clone(),
    });
    Ok(Page {
        rows,
        next,
        total,
        _lease,
    })
}
#[test]
fn ready_reads_persisted_rows_without_source() {
    const NAMES: &str = "names/v1/fixture";
    for n in [100, 10000] {
        let dir = CacheDir::new();
        {
            let budget = Arc::new(Budget::new(100_000_000));
            let rt =
                Runtime::open_managed("test/tree/grant", ROOT, budget.clone(), &dir.0, 3 << 30)
                    .unwrap();
            let id = Analysis {
                provider: "fixture".into(),
                config: "symbols".into(),
                version: 1,
            };
            rt.install_elastic(id.clone(), |_, text, _, w| {
                let r = rows(text);
                let mut keys = vec!["sealed".to_string(), NAMES.into()];
                for item in &r {
                    keys.push(format!("{NAMES}:{}", item.matched.to_lowercase()));
                    for ch in item.matched.to_lowercase().chars() {
                        keys.push(format!("s:{ch}"));
                    }
                }
                w.candidate_keys(&keys)?;
                let encoded = serde_json::to_vec(&r).unwrap();
                w.candidate_section(NAMES, &encoded)?;
                w.append(&encoded)
            })
            .unwrap();
            let s = rt.session("s").unwrap();
            let c = Cancellation::default();

            let files = Inventory::new(n);
            for start in (0..n + TAIL).step_by(32) {
                let batch = (start..(start + 32).min(n + TAIL))
                    .map(path)
                    .collect::<Vec<_>>();
                rt.apply(
                    &batch
                        .iter()
                        .map(|u| Change::Saved {
                            uri: u.clone(),
                            text: files.text(u).unwrap().into(),
                        })
                        .collect::<Vec<_>>(),
                )
                .unwrap();
                s.facts_batch(
                    &batch
                        .iter()
                        .map(|u| s.view(&id, u).unwrap())
                        .collect::<Vec<_>>(),
                    &c,
                )
                .unwrap();
                rt.release_saved(
                    &s,
                    s.revision(),
                    &batch.iter().map(String::as_str).collect::<Vec<_>>(),
                    &c,
                )
                .unwrap();
            }
            let h = s.handle_with_files(files.clone());

            let t = std::time::Instant::now();
            let p = Ready(
                h.prepare_partition("s", &id, "sealed", &c, &mut |_, _| {
                    Ok(ProjectionRole::Member)
                })
                .unwrap()
                .unwrap(),
                id.clone(),
            );
            let calibration = t.elapsed();
            let before = rt.cache_stats().unwrap().hits;
            let mut times = vec![];
            let mut cursor = None;
            let mut seen = 0;
            loop {
                let t = std::time::Instant::now();
                let w = page::<150>(&h, &p, "äB", 7, seen, cursor.as_ref(), &c).unwrap();
                times.push(t.elapsed());
                assert_eq!(w.total, TAIL * 2);
                for (uri, range, display, kind) in w.rows {
                    let line = (seen % 2) as u32;
                    assert_eq!(uri, path(n + seen / 2));
                    assert_eq!(
                        range,
                        Range {
                            start: Position { line, character: 2 },
                            end: Position { line, character: 5 }
                        }
                    );
                    assert_eq!(display, format!("Äbc({line})"));
                    assert_eq!(kind, "method");
                    seen += 1;
                }
                cursor = w.next;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(seen, 456);
            assert_eq!(times.len(), 4);
            let stats = rt.cache_stats().unwrap();
            assert_eq!(stats.hits - before, 4 * TAIL as u64);
            println!(
                "SNAP noise={n} calibration={calibration:?} pages={times:?} hit={} reads={} db={} peak={}",
                stats.hits - before,
                files.reads.load(Ordering::Relaxed),
                stats.database_bytes,
                budget.peak()
            );
            // Model 100-row provider windows independently of 150-row host windows.
            let mut provider_token = None;
            let mut pos = 0;
            let mut windows = Vec::new();
            loop {
                let w = page::<100>(&h, &p, "äB", 12, pos, provider_token.as_ref(), &c).unwrap();
                windows.push(w.rows.len());
                for row in w.rows {
                    assert_eq!(row.0, path(n + pos / 2));
                    assert_eq!(row.1.start.line, (pos % 2) as u32);
                    pos += 1;
                }
                provider_token = w.next;
                if provider_token.is_none() {
                    break;
                }
            }
            assert_eq!(windows, [100, 100, 100, 100, 56]);
            let first = page::<150>(&h, &p, "Ä", 8, 0, None, &c).unwrap();
            assert_eq!(first.total, 456);
            let token = first.next.as_ref();
            assert!(matches!(
                page::<100>(&h, &p, "Ä", 8, 150, token, &c),
                Err(Error::Stale)
            ));
            for (term, ticket, offset) in [("Ä", 8, 300), ("Ä", 7, 150), ("ä", 8, 150)] {
                assert!(matches!(
                    page::<150>(&h, &p, term, ticket, offset, token, &c),
                    Err(Error::Stale)
                ));
            }
            assert_eq!(page::<150>(&h, &p, "äX", 9, 0, None, &c).unwrap().total, 0);
            let stop = Cancellation::default();
            stop.cancel();
            assert!(matches!(
                page::<150>(&h, &p, "Ä", 8, 150, token, &stop),
                Err(Error::Cancelled)
            ));
            assert_eq!(files.visits.load(Ordering::Relaxed), n + TAIL);
            assert_eq!(files.reads.load(Ordering::Relaxed), 0);
            if n == 10000 {
                let t = std::time::Instant::now();
                let broad = page::<150>(&h, &p, "O", 13, 0, None, &c).unwrap();
                let first_ms = t.elapsed();
                assert_eq!(broad.total, n);
                let second = page::<150>(&h, &p, "O", 13, 150, broad.next.as_ref(), &c).unwrap();
                assert_eq!(second.rows[0].0, path(150));
                assert_eq!(second.total, n);
                assert_eq!(files.reads.load(Ordering::Relaxed), 0);
                println!(
                    "BROAD count={n} first={first_ms:?} two={:?} reads=0",
                    t.elapsed()
                );
            }
            for (term, expected) in [("äB", 456), ("O", n)] {
                let keys = [format!("s:{}", term.to_lowercase().chars().next().unwrap())];
                let q = CandidateQuery {
                    session: "s",
                    revision: h.revision(),
                    analysis: &id,
                    proven_keys: Some(&keys),
                };
                let before = rt.cache_stats().unwrap().hits;
                let used = budget.in_use();
                let t = std::time::Instant::now();
                let mut plan = h.plan_projection(&p.0, "sealed", q, &c).unwrap().unwrap();
                let planned = t.elapsed();
                let charged = budget.in_use() - used;
                let mut total = 0;
                let mut first = None;
                let mut last = t.elapsed();
                let mut pages = 0;
                while h
                    .next_projected(&p.0, &mut plan, &c, &mut |uri, value| {
                        let Projected::Saved(bytes) = value else {
                            panic!()
                        };
                        let _lease = h.reserve(2048)?;
                        let rows: Vec<Row> = serde_json::from_slice(bytes).unwrap();
                        for row in rows {
                            assert!(row.matched.to_lowercase().contains(&term.to_lowercase()));
                            let (file, line) = if term == "O" {
                                (total, 0)
                            } else {
                                (n + total / 2, total % 2)
                            };
                            assert_eq!(uri, path(file));
                            assert_eq!(row.range.start.line, line as u32);
                            total += 1;
                            if total.is_multiple_of(150) || total == expected {
                                let now = t.elapsed();
                                first.get_or_insert(now);
                                pages += 1;
                                last = now;
                            }
                        }
                        Ok(())
                    })
                    .unwrap()
                {}
                assert_eq!(total, expected);
                assert_eq!(pages, expected.div_ceil(150));
                assert_eq!(budget.in_use(), used);
                let hits = rt.cache_stats().unwrap().hits - before;
                assert_eq!(hits, if term == "O" { n as u64 } else { TAIL as u64 });
                assert_eq!(files.reads.load(Ordering::Relaxed), 0);
                println!(
                    "ORDER term={term} noise={n} pages={pages} matches={total} plan={planned:?} first={:?} tail={last:?} hits={hits} reads=0 plan_charge={charged}",
                    first.unwrap()
                );
            }
            let section = h
                .prepare_section("s", &id, NAMES, &c, &mut |_, _| Ok(ProjectionRole::Member))
                .unwrap()
                .unwrap();
            let visits = files.visits.load(Ordering::Acquire);
            for (term, expected, start) in [("äb", TAIL, n), ("o", n, 0), ("absent", 0, 0)] {
                let query = CandidateQuery {
                    session: "s",
                    revision: h.revision(),
                    analysis: &id,
                    proven_keys: Some(&[term.into()]),
                };
                let used = budget.in_use();
                let t = std::time::Instant::now();
                let mut plan = h.plan_names(&section, NAMES, query, &c).unwrap().unwrap();
                let mut count = 0;
                let mut matches = 0;
                let mut first = None;
                while h
                    .next_section(&section, &mut plan, &c, &mut |uri, value| {
                        let Projected::Saved(bytes) = value else {
                            panic!()
                        };
                        assert_eq!(uri, path(start + count));
                        let decls: Vec<Row> = serde_json::from_slice(bytes).unwrap();
                        for row in decls {
                            assert!(row.matched.to_lowercase().contains(term));
                            matches += 1;
                            if matches == 150 {
                                first = Some(t.elapsed());
                            }
                        }
                        count += 1;
                        Ok(())
                    })
                    .unwrap()
                {}
                assert_eq!(count, expected);
                assert_eq!(matches, if term == "äb" { 456 } else { expected });
                assert_eq!(budget.in_use(), used);
                assert_eq!(files.visits.load(Ordering::Acquire), visits);
                assert_eq!(files.reads.load(Ordering::Acquire), 0);
                println!(
                    "NAMES noise={n} term={term} docs={count} matches={matches} first150={first:?} full={:?} reads=0",
                    t.elapsed()
                );
            }
            let edit = |uri: String, text: &str| Change::Edit {
                session: "s".into(),
                document: Document { uri, version: 2 },
                text: text.into(),
            };
            rt.apply(&[
                edit(path(n), "removed"),
                edit(path(0), "Äbc"),
                edit(format!("{ROOT}draft"), "Äbc"),
            ])
            .unwrap();
            let next = s.handle_with_files(files.clone());
            let reb = Ready(
                next.rebind_candidates("s", &p.0, &c).unwrap().unwrap(),
                id.clone(),
            );
            assert!(matches!(
                page::<150>(&next, &reb, "Ä", 8, 150, token, &c),
                Err(Error::Stale)
            ));
            let draft = page::<150>(&next, &reb, "ä", 10, 0, None, &c).unwrap();
            assert_eq!(draft.total, 456);
            assert_eq!(draft.rows[0].0, path(0));
            assert_eq!(draft.rows[1].0, path(n + 1));
            files.deny.store(true, Ordering::Release);
            assert!(matches!(
                page::<150>(&next, &reb, "Ä", 11, 0, None, &c),
                Err(Error::Denied)
            ));
            files.epoch.store(0, Ordering::Release);
            assert!(matches!(
                page::<150>(&next, &reb, "Ä", 11, 0, None, &c),
                Err(Error::Stale)
            ));
            rt.revoke();
            assert!(page::<150>(&next, &reb, "Ä", 11, 0, None, &c).is_err());
        }
    }
}

#[test]
fn unmarked_and_legacy_rows_require_rebuild_then_reopen_without_extraction() {
    let dir = CacheDir::new();
    let c = Cancellation::default();
    let mut files = Inventory::new(0);
    Arc::get_mut(&mut files).unwrap().total = 3;
    for (version, reopen) in [(1, false), (2, false), (2, true)] {
        let rt = dir.open();
        let mut id = key("fixture");
        id.version = version;
        let before = rt.cache_stats().unwrap().hits;
        rt.install_elastic(id.clone(), move |uri, _, _, w| {
            if version == 2 || uri == path(0) {
                w.candidate_keys(&[MARKER.into()])?;
            } else if uri == path(1) {
                w.candidate_keys(&[])?;
            }
            w.append(b"opaque")
        })
        .unwrap();
        let s = rt.session("s").unwrap();
        rt.apply(&(0..3).map(|i| save(&path(i), TEXT)).collect::<Vec<_>>())
            .unwrap();
        s.facts_batch(
            &(0..3)
                .map(|i| s.view(&id, &path(i)).unwrap())
                .collect::<Vec<_>>(),
            &c,
        )
        .unwrap();
        let h = s.handle_with_files(files.clone());
        assert_eq!(
            h.prepare_projection("s", &id, MARKER, &c)
                .unwrap()
                .is_some(),
            version == 2
        );
        if reopen {
            assert_eq!(rt.cache_stats().unwrap().hits - before, 3);
            assert_eq!(rt.cache_stats().unwrap().writes, 0);
        }
    }
}

fn three_files() -> Arc<Inventory> {
    let mut files = Inventory::new(0);
    Arc::get_mut(&mut files).unwrap().total = 3;
    files
}
fn fixture(rt: &Runtime, id: &Analysis) {
    rt.install_elastic(id.clone(), |_, _, _, w| {
        w.candidate_keys(&[MARKER.into()])?;
        w.append(b"payload")
    })
    .unwrap();
}
#[test]
fn mixed_authorized_inventory_requires_explicit_context_proof() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("source");
    let other = key("mapper");
    fixture(&rt, &id);
    fixture(&rt, &other);
    let c = Cancellation::default();
    let s = rt.session("s").unwrap();
    let files = three_files();
    // 0 source, 1 separate mapper, 2 project configuration without symbols.
    rt.apply(&(0..3).map(|i| save(&path(i), TEXT)).collect::<Vec<_>>())
        .unwrap();
    s.facts_batch(
        &[
            s.view(&id, &path(0)).unwrap(),
            s.view(&other, &path(1)).unwrap(),
        ],
        &c,
    )
    .unwrap();
    let h = s.handle_with_files(files.clone());
    assert!(
        h.prepare_projection("s", &id, MARKER, &c)
            .unwrap()
            .is_none()
    );
    use ProjectionRole::*;
    for role in [Member, Unknown] {
        let mut choice = Some(role);
        assert!(
            h.prepare_partition("s", &id, MARKER, &c, &mut |u, _| Ok(if u == path(0) {
                Member
            } else if u == path(1) {
                choice.take().unwrap()
            } else {
                VerifiedContext
            }))
            .unwrap()
            .is_none()
        );
    }
    let mut checked = 0;
    let p = h
        .prepare_partition("s", &id, MARKER, &c, &mut |u, hash| {
            assert_eq!(hash, STAMPS[1]);
            checked += 1;
            Ok(if u == path(0) {
                Member
            } else {
                VerifiedContext
            })
        })
        .unwrap()
        .unwrap();
    assert_eq!(checked, 3);
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&[MARKER.into()]),
    };
    // A mapper may be context here but a necessary input for another operation.
    let refs = CandidateQuery {
        proven_keys: Some(&["references".into()]),
        ..q
    };
    let mut visited = Vec::new();
    assert!(
        !h.visit_candidates(&p, refs, &c, &mut |u| {
            visited.push(u.to_owned());
            Ok(())
        })
        .unwrap(),
        "unmarked consumer must not inherit partition exclusions"
    );
    assert!(visited.is_empty());
    let mut plan = h.plan_projection(&p, MARKER, q, &c).unwrap().unwrap();
    assert!(
        h.next_projected(&p, &mut plan, &c, &mut |u, _| {
            assert_eq!(u, path(0));
            Ok(())
        })
        .unwrap()
    );
    assert!(
        !h.next_projected(&p, &mut plan, &c, &mut |_, _| panic!())
            .unwrap()
    );
    assert_eq!(files.reads.load(Ordering::Relaxed), 0);
    rt.apply(&[save(&path(2), "😀Öbc\n😀Öbc")]).unwrap();
    assert!(matches!(
        h.next_projected(&p, &mut plan, &c, &mut |_, _| panic!()),
        Err(Error::Stale)
    ));
    assert!(
        s.handle_with_files(files)
            .rebind_candidates("s", &p, &c)
            .unwrap()
            .is_none()
    );
}
#[test]
fn projection_order_survives_reverse_index_and_draft_mask() {
    let dir = CacheDir::new();
    let pool = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, pool.clone(), &dir.0, DISK).unwrap();
    let id = key("source");
    fixture(&rt, &id);
    let c = Cancellation::default();
    let s = rt.session("s").unwrap();
    let files = three_files();
    rt.apply(&(0..3).map(|i| save(&path(i), TEXT)).collect::<Vec<_>>())
        .unwrap();
    for i in (0..3).rev() {
        s.facts(&s.view(&id, &path(i)).unwrap(), &c).unwrap();
    }
    let p = s
        .handle_with_files(files.clone())
        .prepare_partition("s", &id, MARKER, &c, &mut |_, _| Ok(ProjectionRole::Member))
        .unwrap()
        .unwrap();
    rt.apply(&[Change::Edit {
        session: "s".into(),
        document: Document {
            uri: path(1),
            version: 2,
        },
        text: "draft".into(),
    }])
    .unwrap();
    let h = s.handle_with_files(files);
    let p = h.rebind_candidates("s", &p, &c).unwrap().unwrap();
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&[MARKER.into()]),
    };
    let mut got = vec![];
    let mut plan = h.plan_projection(&p, MARKER, q, &c).unwrap().unwrap();
    while h
        .next_projected(&p, &mut plan, &c, &mut |u, v| {
            got.push((u.to_owned(), matches!(v, Projected::Draft)));
            Ok(())
        })
        .unwrap()
    {}
    let before = pool.in_use();
    let pressure = pool.reserve(2_000_000 - before).unwrap();
    assert!(
        !h.next_projected(&p, &mut plan, &c, &mut |_, _| panic!())
            .unwrap()
    );
    assert!(matches!(
        h.plan_projection(&p, MARKER, q, &c),
        Err(Error::BudgetExceeded)
    ));
    drop(pressure);
    let mut abandoned = h.plan_projection(&p, MARKER, q, &c).unwrap().unwrap();
    let stop = Cancellation::default();
    assert!(matches!(
        h.next_projected(&p, &mut abandoned, &stop, &mut |_, _| {
            stop.cancel();
            Ok(())
        }),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        h.next_projected(&p, &mut abandoned, &c, &mut |_, _| panic!()),
        Err(Error::Stale)
    ));
    assert_eq!(pool.in_use(), before);
    rt.revoke();
    assert!(
        h.next_projected(&p, &mut plan, &c, &mut |_, _| panic!())
            .is_err()
    );
    assert_eq!(got, [(path(0), false), (path(1), true), (path(2), false)]);
}

#[test]
fn compact_delivery_fits_when_the_full_unit_cannot_be_leased() {
    let dir = CacheDir::new();
    let pool = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, pool.clone(), &dir.0, DISK).unwrap();
    let id = key("compact");
    rt.install_elastic(id.clone(), |_, _, _, w| {
        w.candidate_keys(&[MARKER.into()])?;
        w.candidate_section(MARKER, b"small")?;
        w.append(&[7; 65536])
    })
    .unwrap();
    let c = Cancellation::default();
    let s = rt.session("s").unwrap();
    let files = three_files();
    rt.apply(&(0..3).map(|i| save(&path(i), TEXT)).collect::<Vec<_>>())
        .unwrap();
    s.facts_batch(
        &(0..3)
            .map(|i| s.view(&id, &path(i)).unwrap())
            .collect::<Vec<_>>(),
        &c,
    )
    .unwrap();
    let h = s.handle_with_files(files.clone());
    let p = h
        .prepare_section("s", &id, MARKER, &c, &mut |_, _| Ok(ProjectionRole::Member))
        .unwrap()
        .unwrap();
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&[MARKER.into()]),
    };
    let mut plan = h.plan_projection(&p, MARKER, q, &c).unwrap().unwrap();
    let pressure = pool.reserve(2_000_000 - pool.in_use() - 4096).unwrap();
    let mut count = 0;
    while h
        .next_section(&p, &mut plan, &c, &mut |_, v| {
            assert!(matches!(v, Projected::Saved(b"small")));
            count += 1;
            Ok(())
        })
        .expect("compact symbols should not require the 64 KiB unit")
    {}
    drop(pressure);
    rt.apply(&[Change::Edit {
        session: "s".into(),
        document: Document {
            uri: path(1),
            version: 2,
        },
        text: "new draft".into(),
    }])
    .unwrap();
    let fresh = s.handle_with_files(files.clone());
    let rebound = fresh.rebind_candidates("s", &p, &c).unwrap().unwrap();
    let q = CandidateQuery {
        revision: fresh.revision(),
        ..q
    };
    let mut work = fresh
        .plan_projection(&rebound, MARKER, q, &c)
        .unwrap()
        .unwrap();
    let mut pos = 0;
    while fresh
        .next_section(&rebound, &mut work, &c, &mut |uri, v| {
            assert_eq!(uri, path(pos));
            assert_eq!(matches!(v, Projected::Draft), pos == 1);
            pos += 1;
            Ok(())
        })
        .unwrap()
    {}
    assert_eq!(pos, 3);
    let mut work = fresh
        .plan_projection(&rebound, MARKER, q, &c)
        .unwrap()
        .unwrap();
    assert!(matches!(
        fresh.next_section(&rebound, &mut work, &c, &mut |_, _| {
            files.epoch.store(0, Ordering::Release);
            Ok(())
        }),
        Err(Error::Stale)
    ));
    assert_eq!(count, 3);
    assert_eq!(files.reads.load(Ordering::Relaxed), 0);
}

fn compact_fixture(rt: &Runtime, id: &Analysis) {
    rt.install_elastic(id.clone(), |u, _, _, w| {
        w.candidate_keys(&[MARKER.into()])?;
        w.candidate_section(MARKER, u.as_bytes())?;
        w.append(b"full")
    })
    .unwrap();
}

#[test]
fn ignored_section_insert_rolls_back_the_group_and_revoke_clears_all() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("fixture");
    compact_fixture(&rt, &id);
    let c = Cancellation::default();
    let s = rt.session("s").unwrap();
    rt.apply(&(0..3).map(|i| save(&path(i), TEXT)).collect::<Vec<_>>())
        .unwrap();
    s.facts(&s.view(&id, &path(0)).unwrap(), &c).unwrap();
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    let check = |expected: usize| {
        for name in [
            "shared_facts_v1",
            "candidate_doc",
            "candidate_lookup",
            "candidate_check",
            "candidate_section",
        ] {
            assert_eq!(
                db.query_row(&format!("SELECT count(*) FROM {name}"), [], |r| r
                    .get::<_, usize>(0))
                    .unwrap(),
                expected,
                "{name}"
            );
        }
    };
    check(1);
    db.execute_batch("CREATE TRIGGER lose_tail BEFORE INSERT ON candidate_section WHEN (SELECT count(*) FROM candidate_section)=2 BEGIN SELECT RAISE(IGNORE); END;").unwrap();
    let batch = || {
        s.facts_batch(
            &[
                s.view(&id, &path(1)).unwrap(),
                s.view(&id, &path(2)).unwrap(),
            ],
            &c,
        )
    };
    assert!(batch().is_err());
    check(1);
    db.execute_batch("DROP TRIGGER lose_tail").unwrap();
    batch().unwrap();
    check(3);
    let h = s.handle_with_files(three_files());
    let p = h
        .prepare_section("s", &id, MARKER, &c, &mut |_, _| Ok(ProjectionRole::Member))
        .unwrap()
        .unwrap();
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&[MARKER.into()]),
    };
    let mut wrong = h.plan_projection(&p, MARKER, q, &c).unwrap().unwrap();
    assert!(matches!(
        h.next_projected(&p, &mut wrong, &c, &mut |_, _| panic!()),
        Err(Error::Stale)
    ));
    let full = h
        .prepare_partition("s", &id, MARKER, &c, &mut |_, _| Ok(ProjectionRole::Member))
        .unwrap()
        .unwrap();
    let mut wrong = h.plan_projection(&full, MARKER, q, &c).unwrap().unwrap();
    assert!(matches!(
        h.next_section(&full, &mut wrong, &c, &mut |_, _| panic!()),
        Err(Error::Stale)
    ));
    let mut plan = h.plan_projection(&p, MARKER, q, &c).unwrap().unwrap();
    assert!(
        h.next_section(&p, &mut plan, &c, &mut |u, b| {
            assert!(matches!(b,Projected::Saved(bytes) if bytes==u.as_bytes()));
            Ok(())
        })
        .unwrap()
    );
    rt.try_revoke().unwrap();
    assert!(
        h.next_section(&p, &mut plan, &c, &mut |_, _| panic!())
            .is_err()
    );
    check(0);
}

#[test]
fn legacy_missing_corrupt_and_replaced_sections_cannot_assert_coverage() {
    let c = Cancellation::default();
    let dir = CacheDir::new();
    for version in [1, 2, 3, 4, 5] {
        let rt = dir.open();
        let mut id = key("fixture");
        id.version = version;
        if version == 1 || version == 5 {
            fixture(&rt, &id)
        } else {
            compact_fixture(&rt, &id)
        }
        let s = rt.session("s").unwrap();
        rt.apply(&(0..3).map(|i| save(&path(i), TEXT)).collect::<Vec<_>>())
            .unwrap();
        s.facts_batch(
            &(0..3)
                .map(|i| s.view(&id, &path(i)).unwrap())
                .collect::<Vec<_>>(),
            &c,
        )
        .unwrap();
        let h = s.handle_with_files(three_files());
        let prepare =
            || h.prepare_section("s", &id, MARKER, &c, &mut |_, _| Ok(ProjectionRole::Member));
        let p = prepare().unwrap();
        if version == 1 || version == 5 {
            assert!(p.is_none());
            continue;
        }
        let p = p.unwrap();
        let q = CandidateQuery {
            session: "s",
            revision: h.revision(),
            analysis: &id,
            proven_keys: Some(&[MARKER.into()]),
        };
        let mut plan = h.plan_projection(&p, MARKER, q, &c).unwrap().unwrap();
        let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
        let fault = match version {
            2 => "UPDATE candidate_section SET body=zeroblob(length(body))",
            3 => "UPDATE candidate_section SET marker='different'",
            _ => "DELETE FROM candidate_section",
        };
        assert_eq!(db.execute(fault, []).unwrap(), 3);
        assert!(matches!(
            h.next_section(&p, &mut plan, &c, &mut |_, _| panic!()),
            Err(Error::Stale)
        ));
        assert!(prepare().unwrap().is_none());
        assert!(
            h.prepare_projection("s", &id, MARKER, &c)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn whole_names_select_only_matching_sections_in_uri_order() {
    const M: &str = "names/v1/fixture";
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("names");
    rt.install_elastic(id.clone(), |u, _, _, w| {
        let mut keys = vec![M.into(), "usage:äbc".into(), format!("{M}:other")];
        if u != path(1) {
            keys.push(format!("{M}:前äbc後"));
            keys.push(format!("{M}:äbc"));
        }
        w.candidate_keys(&keys)?;
        w.candidate_section(M, u.as_bytes())?;
        w.append(b"unit")
    })
    .unwrap();
    let c = Cancellation::default();
    let s = rt.session("s").unwrap();
    let files = three_files();
    rt.apply(&(0..3).map(|i| save(&path(i), TEXT)).collect::<Vec<_>>())
        .unwrap();
    s.facts_batch(
        &(0..3)
            .rev()
            .map(|i| s.view(&id, &path(i)).unwrap())
            .collect::<Vec<_>>(),
        &c,
    )
    .unwrap();
    let h = s.handle_with_files(files.clone());
    let p = h
        .prepare_section("s", &id, M, &c, &mut |_, _| Ok(ProjectionRole::Member))
        .unwrap()
        .unwrap();
    let q = CandidateQuery {
        session: "s",
        revision: h.revision(),
        analysis: &id,
        proven_keys: Some(&["äb".into()]),
    };
    let mut plan = h.plan_names(&p, M, q, &c).unwrap().expect("complete names");
    let mut hits = Vec::new();
    while h
        .next_section(&p, &mut plan, &c, &mut |u, b| {
            assert!(matches!(b,Projected::Saved(v) if v==u.as_bytes()));
            hits.push(u.to_owned());
            Ok(())
        })
        .unwrap()
    {}
    assert_eq!(hits, [path(0), path(2)]);
    assert_eq!(files.reads.load(Ordering::Acquire), 0);
    assert!(
        h.plan_names(
            &p,
            M,
            CandidateQuery {
                proven_keys: None,
                ..q
            },
            &c
        )
        .unwrap()
        .is_none()
    );
    assert!(h.plan_names(&p, MARKER, q, &c).unwrap().is_none());
    c.cancel();
    assert!(matches!(h.plan_names(&p, M, q, &c), Err(Error::Cancelled)));
}
