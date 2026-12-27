use hyper_lsp_core::{
    shared::{
        Analysis, Runtime, WorkspaceFiles,
        probe::{self, STOP, WIDTH},
    },
    *,
};
use hyper_web_lsp::WebAnalysis;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Instant,
};

const ROOT: &str = "file:///frontend/";
const USER: &str = "file:///frontend/src/api/system/user.js";
struct Files {
    paths: BTreeMap<String, PathBuf>,
    changed: bool,
    reads: AtomicUsize,
}
impl probe::Authority for Files {
    fn pin(&self, uris: &[&str]) -> Result<Box<dyn probe::Pinned + '_>> {
        use std::os::windows::fs::OpenOptionsExt;
        let mut guards = Vec::with_capacity(uris.len());
        for uri in uris {
            let path = self.paths.get(*uri).ok_or(Error::Denied)?;
            guards.push(
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(1)
                    .open(path)
                    .map_err(|_| Error::Conflict)?,
            );
        }
        Ok(Box::new(guards))
    }
}
impl WorkspaceFiles for Files {
    fn authority(&self) -> Option<&dyn probe::Authority> {
        Some(self)
    }
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for uri in self.paths.keys() {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            f(uri)?;
        }
        Ok(())
    }
    fn read(&self, u: &str) -> Result<Arc<str>> {
        let _timer = probe::Tick::new(5);
        self.reads.fetch_add(1, Relaxed);
        let mut text = std::fs::read_to_string(self.paths.get(u).ok_or(Error::Denied)?)
            .map_err(|_| Error::Missing)?;
        if self.changed && u == USER {
            text.push('\n');
        }
        Ok(text.into())
    }
}
fn inputs(single: bool, changed: bool) -> Arc<Files> {
    let paths = std::fs::read_to_string("../inputs.txt")
        .unwrap()
        .lines()
        .filter(|p| !single || *p == "src/api/system/user.js")
        .map(|p| (format!("{ROOT}{p}"), PathBuf::from("../frontend").join(p)))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(paths.len(), if single { 1 } else { 166 });
    Arc::new(Files {
        paths,
        changed,
        reads: 0.into(),
    })
}
fn dir(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("web-core-{}-{label}", std::process::id()));
    std::fs::create_dir(&p).unwrap();
    p
}
fn request(h: &Handle, limit: usize) -> Request {
    serde_json::from_value(json!({"contract":"H1","workspaceId":"W","sessionId":"A","revision":h.revision(),"requestId":"r","operation":"routes","limit":limit,"query":"/"})).unwrap()
}
#[test]
fn web() {
    let mut baseline = [None::<Value>, None];
    let mut counts = [None, None];
    for (trial, widths) in [[0, 8, 32], [32, 0, 8], [8, 32, 0]].into_iter().enumerate() {
        for single in [false, true] {
            let k = single as usize;
            for width in widths {
                let path = dir(&format!("web-{trial}-{single}-{width}"));
                for phase in ["memory", "cold", "reopen", "edit"] {
                    let mem = phase == "memory";
                    if mem && width != 0 {
                        continue;
                    }
                    let files = inputs(single, phase == "edit");
                    let budget = Arc::new(Budget::new(100_000_000));
                    let rt = if mem {
                        Runtime::new("W", ROOT, budget.clone())
                    } else {
                        Runtime::open_cached("W", ROOT, budget.clone(), &path, 100_000_000)
                    }
                    .unwrap();
                    let web = WebAnalysis::install(&rt, ROOT, 2_000_000).unwrap();
                    let p = web
                        .provider_with_files(rt.session("A").unwrap(), files.clone())
                        .unwrap();
                    let h = p.attach("W", json!({}), 2_000_000).unwrap();
                    WIDTH.set(width);
                    let c = Cancellation::default();
                    for limit in [200, 17] {
                        if limit == 17 && (single || phase != "reopen") {
                            continue;
                        }
                        let mut q = request(&h, limit);
                        let before = web.parses();
                        let old = rt.cache_stats().unwrap_or_default();
                        files.reads.store(0, Relaxed);
                        probe::take();
                        probe::MAX_HOLD_US.store(0, Relaxed);
                        let start = Instant::now();
                        let mut pages = 0;
                        let mut rows = vec![];
                        let mut status = None;
                        loop {
                            let page = p.routes_page(&h, &q, &c).unwrap();
                            if !single {
                                assert_eq!(page.status, Status::Partial);
                                assert!(
                                    !page.complete
                                        && page.reason.as_ref().is_some_and(|v| !v.is_empty())
                                );
                            }
                            let tag = json!([page.status, page.complete, page.reason]);
                            assert_eq!(status.get_or_insert_with(|| tag.clone()), &tag);
                            pages += 1;
                            rows.extend(page.items);
                            if page.next_cursor.is_none() {
                                break;
                            }
                            q.cursor = page.next_cursor;
                        }
                        let us = start.elapsed().as_micros() as u64;
                        let mut metrics = probe::take();
                        for t in &mut metrics[..7] {
                            *t /= 1000;
                        }
                        let stats = rt.cache_stats().unwrap_or_default();
                        let writes = stats.writes - old.writes;
                        let parsed = web.parses() - before;
                        let exact = rows
                            .iter()
                            .filter(|x| x.confidence == Confidence::Exact)
                            .count();
                        assert!(
                            rows.iter()
                                .any(|x| x.uri == USER && x.path == "/system/user/list")
                        );
                        if !single {
                            assert_eq!(
                                (rows.len(), exact, pages),
                                (120, 80, if limit == 17 { 8 } else { 1 })
                            );
                        }
                        let value = json!([status, rows]);
                        assert_eq!(baseline[k].get_or_insert_with(|| value.clone()), &value);
                        if phase == "cold" || mem {
                            assert_eq!(*counts[k].get_or_insert(parsed), parsed);
                        }
                        if phase == "reopen" {
                            assert_eq!(parsed, 0);
                        }
                        let expected: u64 = match phase {
                            "cold" if !single => 27,
                            "cold" | "edit" => 1,
                            _ => 0,
                        };
                        if phase == "edit" {
                            assert_eq!(parsed, 1);
                        }
                        assert_eq!(writes, expected);
                        assert_eq!(stats.last_error, None);
                        assert_eq!(metrics[7], expected.div_ceil(width.max(1) as u64));
                        println!(
                            "WEB {}",
                            json!({"trial":trial,"single":single,"width":width,"phase":phase,"limit":limit,"pin_us":probe::MAX_HOLD_US.load(Relaxed),"elapsed_us":us,"commit_us":metrics[0],"save_us":metrics[1],"lookup_us":metrics[2],"analyze_us":metrics[3],"recheck_us":metrics[4],"read_us":metrics[5],"decode_us":metrics[6],"commits":metrics[7],"reads":files.reads.load(Relaxed),"parses":parsed,"hits":stats.hits-old.hits,"writes":writes,"db":stats.database_bytes,"peak":budget.peak(),"pages":pages,"count":rows.len(),"exact":exact})
                        );
                    }
                    p.release(&h, None, "done");
                    drop((p, h, rt, web));
                    assert_eq!(budget.in_use(), 0);
                }
                std::fs::remove_dir_all(path).unwrap();
            }
        }
    }
}
#[test]
fn rollback_at_web_entry() {
    let path = dir("rollback");
    let budget = Arc::new(Budget::new(100_000_000));
    for (stop, expected) in [(2, 0), (0, 27), (0, 0)] {
        let rt = Runtime::open_cached("W", ROOT, budget.clone(), &path, 100_000_000).unwrap();
        let web = WebAnalysis::install(&rt, ROOT, 2_000_000).unwrap();
        let p = web
            .provider_with_files(rt.session("A").unwrap(), inputs(false, false))
            .unwrap();
        let h = p.attach("W", json!({}), 2_000_000).unwrap();
        WIDTH.set(32);
        STOP.set(stop);
        let page = p.routes_page(&h, &request(&h, 200), &Cancellation::default());
        if stop > 0 {
            assert!(matches!(page, Err(Status::Error)));
            assert_eq!(STOP.get(), 0);
        } else {
            let out = page.unwrap();
            assert_eq!(out.status, Status::Partial);
            assert_eq!(out.items.len(), 120);
            if expected == 0 {
                assert_eq!(web.parses(), 0);
            }
        }
        assert_eq!(rt.cache_stats().unwrap().writes, expected);
        p.release(&h, None, "done");
        drop((p, h, web, rt));
        assert_eq!(budget.in_use(), 0);
    }
    std::fs::remove_dir_all(path).unwrap();
}

struct Race {
    rt: Runtime,
    trigger: AtomicUsize,
    cancel: Cancellation,
}
// Synthetic authority only: mutations in this fixture occur synchronously on read.
impl probe::Authority for Race {
    fn pin(&self, _: &[&str]) -> Result<Box<dyn probe::Pinned + '_>> {
        Ok(Box::new(()))
    }
}
impl WorkspaceFiles for Race {
    fn authority(&self) -> Option<&dyn probe::Authority> {
        Some(self)
    }
    fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        f("file:///frontend/0")
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        let action = self.trigger.swap(0, Relaxed);
        match action {
            1 => self.cancel.cancel(),
            2 => self.rt.revoke(),
            3 => self.rt.apply(&[Change::Edit {
                session: "A".into(),
                document: Document {
                    uri: uri.into(),
                    version: 2,
                },
                text: "draft".into(),
            }])?,
            4 => return Ok("other".into()),
            5 => return Err(Error::Denied),
            _ => {}
        }
        Ok("hello".into())
    }
}
#[test]
fn safety() {
    for action in 0..=8 {
        let path = dir(&format!("safety-{action}"));
        let budget = Arc::new(Budget::new(1_000_000));
        let rt = Runtime::open_cached("W", ROOT, budget.clone(), &path, 100_000_000).unwrap();
        let id = Analysis {
            provider: "probe".into(),
            version: 1,
            config: "cfg".into(),
        };
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        rt.install(id.clone(), 2048, move |_, txt, _| {
            calls.fetch_add(1, Relaxed);
            Ok(txt.as_bytes().to_vec())
        })
        .unwrap();
        let c = Cancellation::default();
        let files = Arc::new(Race {
            rt: rt.clone(),
            trigger: 0.into(),
            cancel: c.clone(),
        });
        let session = rt.session("A").unwrap();
        let h = session.handle_with_files(files.clone());
        let rev = h.revision();
        let mut batch = h.probe(&id, "A", rev, &c, 32).unwrap();
        for i in 0..35 {
            let uri = format!("{ROOT}{i}");
            let snap = h.read("A", &uri).unwrap();
            for _ in 0..if i == 0 { 2 } else { 1 } {
                assert_eq!(batch.read(&uri, &snap).unwrap().as_slice(), b"hello");
            }
        }
        assert_eq!(count.load(Relaxed), 35);
        assert_eq!(rt.cache_stats().unwrap().writes, 32);
        let held = if action == 6 {
            Some(h.reserve(1_000_000 - budget.in_use()).unwrap())
        } else {
            None
        };
        if action == 7 {
            STOP.set(2);
        }
        if action == 8 {
            rt.invalidate(&id, &["file:///frontend/32"]).unwrap();
        }
        files.trigger.store(action, Relaxed);
        let outcome = batch.finish();
        drop(held);
        match action {
            0 => outcome.unwrap(),
            1 => assert_eq!(outcome, Err(Error::Cancelled)),
            2 => assert!(matches!(outcome, Err(Error::Stale | Error::Denied))),
            3 | 4 | 8 => assert_eq!(outcome, Err(Error::Stale)),
            5 => assert_eq!(outcome, Err(Error::Denied)),
            6 => assert_eq!(outcome, Err(Error::BudgetExceeded)),
            7 => assert_eq!(outcome, Err(Error::Unavailable)),
            _ => unreachable!(),
        }
        if action != 2 {
            assert_eq!(
                rt.cache_stats().unwrap().writes,
                if action == 0 { 35 } else { 32 }
            );
            let live = session.handle_with_files(files.clone());
            let clean = Cancellation::default();
            let mut retry = live.probe(&id, "A", live.revision(), &clean, 32).unwrap();
            for i in 32..35 {
                let uri = format!("{ROOT}{i}");
                let snap = live.read("A", &uri).unwrap();
                assert_eq!(
                    retry.read(&uri, &snap).unwrap().as_slice(),
                    snap.text.as_bytes()
                );
            }
            retry.finish().unwrap();
            assert_eq!(
                rt.cache_stats().unwrap().writes,
                if action == 3 { 34 } else { 35 }
            );
        }
        drop((h, session, files, rt));
        assert_eq!(budget.in_use(), 0);
        std::fs::remove_dir_all(path).unwrap();
    }
}
#[test]
fn definition() {
    let mut baseline = None;
    for (trial, widths) in [[0, 8, 32], [32, 0, 8], [8, 32, 0]].into_iter().enumerate() {
        for width in widths {
            let path = dir(&format!("def-{trial}-{width}"));
            for phase in ["memory", "cold", "reopen", "edit"] {
                let mem = phase == "memory";
                if mem && width != 0 {
                    continue;
                }
                let files = inputs(false, phase == "edit");
                let budget = Arc::new(Budget::new(100_000_000));
                let rt = if mem {
                    Runtime::new("W", ROOT, budget.clone())
                } else {
                    Runtime::open_cached("W", ROOT, budget.clone(), &path, 100_000_000)
                }
                .unwrap();
                let web = WebAnalysis::install(&rt, ROOT, 2_000_000).unwrap();
                let p = web
                    .provider_with_files(rt.session("A").unwrap(), files.clone())
                    .unwrap();
                let h = p.attach("W", json!({}), 2_000_000).unwrap();
                WIDTH.set(width);
                let q:Request=serde_json::from_value(json!({"contract":"H1","workspaceId":"W","sessionId":"A","revision":h.revision(),"requestId":"q","operation":"definition","document":{"uri":format!("{ROOT}src/views/system/user/index.vue"),"version":1},"position":{"line":247,"character":4}})).unwrap();
                probe::take();
                probe::MAX_HOLD_US.store(0, Relaxed);
                let start = Instant::now();
                let page = collect(&p, &h, &q, &Cancellation::default());
                let us = start.elapsed().as_micros();
                let item = page
                    .direct(&q)
                    .unwrap_or_else(|| panic!("{:?}", page.status));
                assert_eq!(item.uri, USER);
                assert_eq!(
                    item.range.start,
                    Position {
                        line: 4,
                        character: 16
                    }
                );
                let value = json!(item);
                assert_eq!(baseline.get_or_insert_with(|| value.clone()), &value);
                let stats = rt.cache_stats().unwrap_or_default();
                let metrics = probe::take();
                let n = match phase {
                    "reopen" => 0,
                    "edit" => 1,
                    _ => 165,
                };
                let writes = if mem { 0 } else { n as u64 };
                println!(
                    "WEBDEF {}",
                    json!({"phase":phase,"width":width,"trial":trial,"elapsed_us":us,"commits":metrics[7],"commit_us":metrics[0]/1000,"pin_us":probe::MAX_HOLD_US.load(Relaxed),"parses":web.parses(),"writes":stats.writes,"hits":stats.hits,"peak":budget.peak(),"reads":files.reads.load(Relaxed)})
                );
                assert_eq!(web.parses() as usize, if n == 165 { 3149 } else { n });
                assert_eq!(stats.writes, writes);
                assert_eq!(metrics[7], writes.div_ceil(width.max(1) as u64));
                assert_eq!(stats.last_error, None);
                p.release(&h, None, "done");
                drop((p, h, rt, web));
                assert_eq!(budget.in_use(), 0);
            }
            std::fs::remove_dir_all(path).unwrap();
        }
    }
}
