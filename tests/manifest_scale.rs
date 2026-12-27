#![cfg(all(windows, feature = "sqlite", feature = "disk"))]
//! Isolated Windows benchmark. Never point this driver at a user workspace.
use hyper_lsp_core::{shared::*, *};
use serde_json::json;
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Instant,
};

const ROOT: &str = "file:///fixture/";
const LIMIT: usize = 100_000_000;
const PAGE: usize = 128;
const TRIALS: usize = 20;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetProcessTimes(
        process: isize,
        created: *mut u64,
        exit: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
}
#[link(name = "psapi")]
unsafe extern "system" {
    fn GetProcessMemoryInfo(process: isize, counters: *mut u64, size: u32) -> i32;
}
fn cpu() -> u64 {
    let (mut a, mut b, mut kernel, mut user) = (0, 0, 0, 0);
    // SAFETY: four disjoint FILETIME outputs and the current process pseudo-handle.
    assert_ne!(
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) },
        0
    );
    (kernel + user) / 10
}
fn private_ws() -> u64 {
    assert_eq!(size_of::<usize>(), 8);
    let mut counters = [0_u64; 12];
    counters[0] = 96;
    // SAFETY: x64 PROCESS_MEMORY_COUNTERS_EX2, PrivateWorkingSetSize at offset 80.
    assert_ne!(
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), counters.as_mut_ptr(), 96) },
        0
    );
    assert!(counters[10] > 0);
    counters[10]
}
fn measured(n: usize, mode: &str, phase: &str, f: impl FnOnce() -> serde_json::Value) {
    let (tx, rx) = std::sync::mpsc::channel();
    let before = private_ws();
    let sampler = std::thread::spawn(move || {
        let mut peak = before;
        let mut samples = 0;
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            rx.recv_timeout(std::time::Duration::from_millis(10))
        {
            peak = peak.max(private_ws());
            samples += 1;
        }
        (peak, samples)
    });
    let begin = cpu();
    let t = Instant::now();
    let result = f();
    let us = t.elapsed().as_micros() as u64;
    let used = cpu() - begin;
    let after = private_ws();
    tx.send(()).unwrap();
    let (peak, samples) = sampler.join().unwrap();
    println!(
        "SCALE {}",
        json!({"files":n,"mode":mode,"phase":phase,"elapsed_us":us,"cpu_us":used,"ws_start":before,"ws_end":after,"ws_sample_peak":peak.max(after),"ws_samples":samples+2,"data":result})
    );
}

fn fixture(i: usize, edited: bool) -> (usize, String, String) {
    let module = i / 100;
    let symbol = format!("{}{:05}", if edited { 'B' } else { 'A' }, i);
    let (kind, ext, body) = match i % 100 {
        0 => (
            2,
            "properties",
            format!("module=m{module}\nname={symbol}\n"),
        ),
        1..=19 => (
            1,
            "xml",
            format!(
                "<mapper namespace=\"m{module}\">\n  <select id=\"{symbol}\">SELECT 1</select>\n</mapper>\n"
            ),
        ),
        _ => (
            0,
            "java",
            format!("package m{module};\nclass {symbol} {{\n  int value() {{ return {i}; }}\n}}\n"),
        ),
    };
    (kind, format!("m{module:03}/f{i:05}.{ext}"), body)
}
struct Manifest {
    root: ReadRoot,
    uris: Vec<String>,
    reads: AtomicUsize,
}
impl WorkspaceFiles for Manifest {
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for uri in &self.uris {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            f(uri)?;
        }
        Ok(())
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        self.uris
            .binary_search_by(|u| u.as_str().cmp(uri))
            .map_err(|_| Error::Denied)?;
        let bytes = self
            .root
            .read(uri.strip_prefix(ROOT).ok_or(Error::Denied)?, usize::MAX / 2)?;
        self.reads.fetch_add(1, Relaxed);
        Ok(bytes)
    }
}
fn encode(text: &str) -> [u8; 512] {
    let start = text.find(['A', 'B']).unwrap();
    let mut bytes = [0; 512];
    bytes[..6].copy_from_slice(&text.as_bytes()[start..start + 6]);
    bytes
}
fn assert_row(row: &Facts, i: usize, changed: bool) {
    assert_eq!(row.as_slice(), encode(&fixture(i, changed).2));
}
fn stats(rt: &Runtime) -> CacheStats {
    let stats = rt.cache_stats().unwrap();
    assert!(stats.last_error.is_none());
    stats
}
fn persisted(rt: &Runtime, s: &Session, manifest: &Manifest, id: &Analysis, c: &Cancellation) {
    for group in manifest.uris.chunks(32) {
        let mut leases = Vec::new();
        let changes: Vec<_> = group
            .iter()
            .map(|uri| {
                let text = manifest.read(uri).unwrap();
                leases.push(s.reserve(text.len()).unwrap());
                Change::Saved {
                    uri: uri.clone(),
                    text,
                }
            })
            .collect();
        rt.apply(&changes).unwrap();
        drop(changes);
        let revision = s.revision();
        let views: Vec<_> = group.iter().map(|uri| s.view(id, uri).unwrap()).collect();
        let rows = s.facts_batch(&views, c).unwrap();
        assert_eq!(rows.len(), group.len());
        for (uri, row) in group.iter().zip(rows) {
            assert_row(&row, manifest.uris.binary_search(uri).unwrap(), false);
        }
        drop(views);
        rt.release_saved(
            s,
            revision,
            &group.iter().map(String::as_str).collect::<Vec<_>>(),
            c,
        )
        .unwrap();
        drop(leases);
    }
}
fn traverse(
    s: &Arc<Session>,
    files: &Arc<Manifest>,
    id: &Analysis,
    edit: bool,
    c: &Cancellation,
) -> usize {
    let h = s.handle_with_files(files.clone());
    let mut seen = 0;
    h.visit_files("s", h.revision(), c, &mut |uri| {
        assert_eq!(uri, files.uris[seen]);
        let pair = h.read_with_facts("s", id, uri, c)?;
        assert_row(&pair.facts, seen, edit && seen + 1 == files.uris.len());
        seen += 1;
        Ok(())
    })
    .unwrap();
    seen
}
fn symbol_query(h: &Handle) -> Request {
    Request {
        contract: "H1".into(),
        request_id: "1".into(),
        workspace_id: h.workspace.clone(),
        session_id: "s".into(),
        revision: h.revision(),
        operation: Operation::WorkspaceSymbol,
        query: Some("A".into()),
        document: None,
        position: None,
        include_declaration: None,
        limit: Some(PAGE),
        cursor: None,
    }
}

fn pages(s: &Arc<Session>, files: &Arc<Manifest>, id: &Analysis) -> serde_json::Value {
    let mut first = Vec::new();
    let mut durations = Vec::new();
    let mut full = 0;
    for trial in 0..TRIALS {
        let begin = Instant::now();
        let h = s.handle_with_files(files.clone());
        let c = Cancellation::default();
        let mut r = symbol_query(&h);
        let scope = serde_json::to_string(&r).unwrap();
        let mut seen = 0;
        let mut item = conformance::fixture_host().0.targets.remove(0);
        item.provider_id = id.provider.clone();
        loop {
            let t = Instant::now();
            let offset = r.cursor.as_ref().map_or(0, |token| {
                let (at, binding) = token.split_once(':').unwrap();
                assert_eq!(binding, scope);
                at.parse::<usize>().unwrap()
            });
            assert_eq!(offset, seen);
            let group = &files.uris[offset..(offset + PAGE).min(files.uris.len())];
            let guard = Delivery::begin(&h, &r, &c);
            let mut items = Vec::new();
            for uri in group {
                let pair = h.read_with_facts("s", id, uri, &c).unwrap();
                assert_row(&pair.facts, seen, false);
                item.uri = uri.clone();
                item.name = std::str::from_utf8(&pair.facts.as_slice()[..6])
                    .unwrap()
                    .into();
                let (line, txt) = pair
                    .snapshot
                    .text
                    .lines()
                    .enumerate()
                    .find(|(_, v)| v.contains(&item.name))
                    .unwrap();
                let pos = |character| Position {
                    line: line as u32,
                    character,
                };
                let start = txt.find(&item.name).unwrap() as u32;
                item.range = Range {
                    start: pos(start),
                    end: pos(start + 6),
                };
                items.push(item.clone());
                seen += 1;
            }
            let mut page = r.page(Status::Ok, items);
            if seen < files.uris.len() {
                page.next_cursor = Some(format!("{seen}:{scope}"));
            }
            let page = guard.finish(page);
            assert_eq!(page.status, Status::Ok);
            assert!(page.complete);
            assert_eq!(page.items.len(), group.len());
            for (it, uri) in page.items.iter().zip(group) {
                assert_eq!(&it.uri, uri);
            }
            r.cursor = page.next_cursor;
            assert_eq!(r.cursor.is_some(), seen < files.uris.len());
            if offset == 0 {
                first.push(begin.elapsed().as_micros() as u64);
            }
            if trial == 0 {
                durations.push(t.elapsed().as_micros() as u64);
            }
            if r.cursor.is_none() || trial != 0 {
                break;
            }
        }
        if trial != 0 {
            assert_eq!(seen, PAGE);
            assert!(r.cursor.is_some());
            continue;
        }
        full = begin.elapsed().as_micros() as u64;
        assert_eq!(seen, files.uris.len());
        assert_eq!(item.name, format!("A{:05}", seen - 1));
        let mut visited = 0;
        let guard = Delivery::begin(&h, &r, &c);
        let result = h.visit_files("s", h.revision(), &c, &mut |uri| {
            let _row = h.read_with_facts("s", id, uri, &c)?;
            visited += 1;
            if visited == PAGE {
                c.cancel();
            }
            Ok(())
        });
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(visited, PAGE);
        let mut late = r.page(Status::Ok, vec![item]);
        late.next_cursor = Some("late".into());
        let cancelled = guard.finish(late);
        assert_eq!(cancelled.status, Status::Cancelled);
        assert!(cancelled.items.is_empty() && cancelled.next_cursor.is_none());
    }
    let mut sorted = first.clone();
    sorted.sort_unstable();
    json!({"first_us":first,"first_p95_us":sorted[18],"all_us":full,"each_page_us":durations})
}

fn cycle(n: usize, mode: &str, root: &Path, db: &Path, files: &Arc<Manifest>, reopen: bool) {
    let disk = mode == "sqlite";
    let budget = Arc::new(Budget::new(LIMIT));
    let calls = Arc::new(AtomicUsize::new(0));
    let id = Analysis {
        provider: "synthetic".into(),
        version: 1,
        config: "512".into(),
    };
    let c = Cancellation::default();
    let mut live = None;
    let phases: &[&str] = if reopen {
        &["reopen", "edit"]
    } else {
        &["cold", "warm", "pages", "read_control"]
    };
    for &phase in phases {
        let mut previous = CacheStats::default();
        if disk && let Some((rt, _)) = &live {
            previous = stats(rt);
        }
        let before = calls.load(Relaxed);
        let reads = files.reads.load(Relaxed);
        measured(n, mode, phase, || {
            let (rt, s) = live.get_or_insert_with(|| {
                let rt = if disk {
                    Runtime::open_cached("tree", ROOT, budget.clone(), db, LIMIT as u64)
                } else {
                    Runtime::new("tree", ROOT, budget.clone())
                }
                .unwrap();
                let tally = calls.clone();
                rt.install_elastic(id.clone(), move |_, txt, _, out| {
                    tally.fetch_add(1, Relaxed);
                    out.append(&encode(txt))
                })
                .unwrap();
                let s = rt.session("s").unwrap();
                (rt, s)
            });
            if phase == "edit" {
                let old = s.handle_with_files(files.clone());
                let (_, file, body) = fixture(n - 1, true);
                fs::write(root.join(file), body).unwrap();
                rt.invalidate(&id, &[&files.uris[n - 1]]).unwrap();
                assert!(matches!(
                    old.read_with_facts("s", &id, &files.uris[n - 1], &c),
                    Err(Error::Stale)
                ));
            }
            let batch = disk && phase == "cold";
            let mut streaming = serde_json::Value::Null;
            if batch {
                persisted(rt, s, files, &id, &c);
            } else if phase == "pages" {
                streaming = pages(s, files, &id);
            } else if phase == "read_control" {
                let h = s.handle_with_files(files.clone());
                let mut seen = 0;
                h.visit_files("s", h.revision(), &c, &mut |uri| {
                    assert_eq!(uri, files.uris[seen]);
                    let snap = h.read("s", uri)?;
                    assert_eq!(&*snap.text, fixture(seen, false).2);
                    seen += 1;
                    Ok(())
                })
                .unwrap();
                assert_eq!(seen, n);
            } else {
                assert_eq!(traverse(s, files, &id, phase == "edit", &c), n);
            }
            assert!(s.list().is_empty());
            let after = if disk {
                stats(rt)
            } else {
                CacheStats::default()
            };
            let parsed = calls.load(Relaxed) - before;
            let authorized = files.reads.load(Relaxed) - reads;
            assert_eq!(
                authorized,
                if phase == "pages" {
                    2 * (n + PAGE * (TRIALS - 1)) + PAGE
                } else {
                    n
                }
            );
            let expected = match phase {
                "cold" => n,
                "reopen" if !disk => n,
                "edit" => 1,
                _ => 0,
            };
            assert_eq!(parsed, expected);
            if disk {
                assert_eq!(after.writes - previous.writes, expected as u64);
                assert_eq!(
                    after.hits - previous.hits,
                    if phase == "read_control" {
                        0
                    } else {
                        (n - expected + if phase == "pages" { PAGE * TRIALS } else { 0 }) as u64
                    }
                );
            }
            let dir_bytes: u64 = fs::read_dir(db)
                .unwrap()
                .map(|e| e.unwrap().metadata().unwrap().len())
                .sum();
            if !disk {
                assert_eq!(dir_bytes, 0);
            }
            json!({"stream":streaming,"verified":n,"reads":authorized,"extractions":parsed,"batch32":if batch{n.div_ceil(32)}else{0},"pages":if phase=="pages"{n.div_ceil(PAGE)}else{0},"tail_page":if phase=="pages"{n%PAGE}else{0},"cancel_at":if phase=="pages"{PAGE}else{0},"hits":after.hits-previous.hits,"writes":after.writes-previous.writes,"db_bytes":after.database_bytes,"dir_bytes":dir_bytes,"page_cache":after.page_cache_bytes,"lease_live":budget.in_use(),"cycle_peak":budget.peak()})
        });
    }
    let (rt, s) = live.unwrap();
    if reopen {
        let tail = &files.uris[n - 1];
        let edit = |text: &str| Change::Edit {
            session: "s".into(),
            document: Document {
                uri: tail.clone(),
                version: 2,
            },
            text: text.into(),
        };
        rt.apply(&[edit("A00000")]).unwrap();
        let old = s.handle_with_files(files.clone());
        assert_eq!(
            old.read_with_facts("s", &id, tail, &c)
                .unwrap()
                .facts
                .as_slice(),
            encode("A00000")
        );
        rt.apply(&[Change::Close {
            session: "s".into(),
            uri: tail.clone(),
        }])
        .unwrap();
        rt.apply(&[edit("B00000")]).unwrap();
        assert!(matches!(
            old.read_with_facts("s", &id, tail, &c),
            Err(Error::Stale)
        ));
        let current = s.handle_with_files(files.clone());
        assert_eq!(
            current
                .read_with_facts("s", &id, tail, &c)
                .unwrap()
                .facts
                .as_slice(),
            encode("B00000")
        );
        rt.apply(&[Change::Close {
            session: "s".into(),
            uri: tail.clone(),
        }])
        .unwrap();
        let clean = s.handle_with_files(files.clone());
        assert_row(
            &clean.read_with_facts("s", &id, tail, &c).unwrap().facts,
            n - 1,
            true,
        );
        let request = symbol_query(&clean);
        let pending = Delivery::begin(&clean, &request, &c);
        let mut page = request.page(
            Status::Ok,
            vec![conformance::fixture_host().0.targets.remove(0)],
        );
        page.next_cursor = Some("late".into());
        rt.revoke();
        let rejected = pending.finish(page);
        assert_eq!(rejected.status, Status::Stale);
        assert!(rejected.items.is_empty() && rejected.next_cursor.is_none());
        assert!(clean.read_with_facts("s", &id, tail, &c).is_err());
    } else if !disk {
        let peer = Runtime::new("peer", ROOT, budget.clone()).unwrap();
        let other = peer.session("other").unwrap();
        let before = budget.in_use();
        let claim = other.reserve(LIMIT - before + 1).unwrap();
        drop(claim);
        assert!(budget.in_use() < before);
        let parses = calls.load(Relaxed);
        assert_eq!(traverse(&s, files, &id, false, &c), n);
        assert_eq!(calls.load(Relaxed) - parses, 1);
        println!(
            "SCALE {}",
            json!({"files":n,"mode":mode,"phase":"peer_eviction","verified":n,"recomputed":1,"logical_peak":budget.peak()})
        );
    }
    drop(s);
    drop(rt);
    assert_eq!(budget.in_use(), 0);
    println!(
        "SCALE {}",
        json!({"files":n,"mode":mode,"phase":"close","after_reopen":reopen,"lease":budget.in_use(),"ws":private_ws()})
    );
}
#[test]
#[ignore = "explicit scale run on Windows x64"]
fn scale() {
    let n: usize = std::env::var("SCALE_N").unwrap().parse().unwrap();
    assert!(matches!(n, 10000 | 30000));
    let mode = std::env::var("SCALE_MODE").unwrap();
    assert!(matches!(mode.as_str(), "sqlite" | "memory"));
    let tmp =
        std::env::temp_dir().join(format!("manifest-scale-{n}-{mode}-{}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    let root = tmp.join("src");
    let db = tmp.join("db");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&db).unwrap();
    let mut totals = [[0usize; 3]; 3];
    for i in 0..n {
        let (kind, file, body) = fixture(i, false);
        if i % 100 == 0 {
            fs::create_dir(root.join(format!("m{:03}", i / 100))).unwrap();
        }
        totals[kind][0] += 1;
        totals[kind][1] += body.lines().count();
        totals[kind][2] += body.len();
        fs::write(root.join(file), body).unwrap();
    }
    let mut uris = Vec::new();
    let disk = ReadRoot::open(&root).unwrap();
    measured(n, &mode, "inventory", || {
        assert_eq!(
            disk.scan(n + n / 100, &Cancellation::default())
                .unwrap()
                .len(),
            n
        );
        for entry in fs::read_dir(&root).unwrap() {
            for file in fs::read_dir(entry.unwrap().path()).unwrap() {
                let path = file.unwrap().path();
                uris.push(format!(
                    "{ROOT}{}",
                    path.strip_prefix(&root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .replace('\\', "/")
                ));
            }
        }
        uris.sort();
        assert_eq!(uris.len(), n);
        for (i, uri) in uris.iter().enumerate() {
            assert_eq!(uri, &format!("{ROOT}{}", fixture(i, false).1));
        }
        json!({"modules":n/100,"external":0,"java":totals[0],"xml":totals[1],"properties":totals[2]})
    });
    let files = Arc::new(Manifest {
        root: disk,
        uris,
        reads: 0.into(),
    });
    assert!(matches!(
        files.read("file:///fixture/outside"),
        Err(Error::Denied)
    ));
    cycle(n, &mode, &root, &db, &files, false);
    cycle(n, &mode, &root, &db, &files, true);
    drop(files);
    fs::remove_dir_all(tmp).unwrap();
}

#[path = "probes/names.rs"]
mod probe;
