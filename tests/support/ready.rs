// Core fixture only. A supplied sparse candidate list models a resolved language query.
// Exercise actual bound handles, source verification, SQL, and invalidation.
use super::*;
use std::sync::{Mutex, atomic::AtomicBool};

struct Inputs {
    unrelated: usize,
    related: usize,
    live: AtomicBool,
    calls: Mutex<Vec<String>>,
    visits: AtomicUsize,
}

impl WorkspaceFiles for Inputs {
    fn current(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        self.calls.lock().unwrap().push(uri.into());
        Ok(if uri.contains("/z") { "tail" } else { "junk" }.into())
    }
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        self.visits.fetch_add(1, Ordering::SeqCst);
        for (prefix, count) in [('a', self.unrelated), ('z', self.related)] {
            for i in 0..count {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                f(&format!("{ROOT}{prefix}{i:05}"))?;
            }
        }
        Ok(())
    }
}

#[test]
fn sparse_coverage() {
    for (unrelated, related) in [(100, 2), (10000, 2), (10000, 5)] {
        let dir = CacheDir::new();
        let analyzer = key("fixture");
        let parsed = Arc::new(AtomicUsize::new(0));
        let files = Arc::new(Inputs {
            unrelated,
            related,
            live: AtomicBool::new(true),
            calls: Mutex::default(),
            visits: AtomicUsize::new(0),
        });
        let paths: Vec<_> = (0..related).map(|i| format!("{ROOT}z{i:05}")).collect();
        let c = Cancellation::default();
        for reopen in [false, true] {
            let rt = dir.open();
            install(&rt, analyzer.clone(), &parsed);
            let session = rt.session("s").unwrap();
            if !reopen {
                rt.apply(&paths.iter().map(|u| save(u, "tail")).collect::<Vec<_>>())
                    .unwrap();
                let views: Vec<_> = paths
                    .iter()
                    .map(|u| session.view(&analyzer, u).unwrap())
                    .collect();
                drop(session.facts_batch(&views, &c).unwrap());
                drop(views);
                rt.release_saved(
                    &session,
                    session.revision(),
                    &paths.iter().map(String::as_str).collect::<Vec<_>>(),
                    &c,
                )
                .unwrap();
            }
            let h = session.handle_with_files(files.clone());
            let rev = h.revision();
            for stage in if reopen {
                &["reopened"][..]
            } else {
                &["ready", "repeat", "control"][..]
            } {
                let before = rt.cache_stats().unwrap().hits;
                let now = std::time::Instant::now();
                let mut rows = vec![];
                if *stage == "control" {
                    h.visit_files("s", rev, &c, &mut |u| {
                        if h.read("s", u)?.text.as_ref() == "tail" {
                            rows.push(u.to_string())
                        }
                        Ok(())
                    })
                    .unwrap();
                } else {
                    for path in &paths {
                        let pair = h.read_cached_facts("s", &analyzer, path, &c).unwrap();
                        assert!(pair.facts.unwrap().as_slice().ends_with(b":tail"));
                        rows.push(path.clone());
                    }
                }
                assert_eq!(rows, paths);
                let calls = std::mem::take(&mut *files.calls.lock().unwrap());
                let visits = files.visits.swap(0, Ordering::SeqCst);
                let hits = rt.cache_stats().unwrap().hits - before;
                assert_eq!(parsed.load(Ordering::SeqCst), related);
                let elapsed = now.elapsed().as_micros();
                if *stage == "control" {
                    assert_eq!(calls.len(), unrelated + related);
                    assert_eq!(visits, 1);
                } else {
                    assert_eq!(calls, paths);
                    assert_eq!(visits, 0);
                    assert_eq!(hits as usize, related);
                }
                println!(
                    "READY_TRACE {}",
                    serde_json::json!({
                        "stage":stage,"unrelated":unrelated,"related":related,"rows":rows,
                        "reads":calls,"source_bytes":calls.len()*4,"enumerations":visits,
                        "hits":hits,"elapsed_us":elapsed,"revision":rev,"delivered_revision":h.revision()
                    })
                );
            }
            files.live.store(false, Ordering::SeqCst);
            assert!(matches!(
                h.read_cached_facts("s", &analyzer, &paths[0], &c),
                Err(Error::Stale)
            ));
            assert!(files.calls.lock().unwrap().is_empty());
            // Never revive the previous binding after loss of coverage.
            drop(h);
            files.live.store(true, Ordering::SeqCst);
        }
    }
}
