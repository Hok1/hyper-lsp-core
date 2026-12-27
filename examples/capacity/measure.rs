//! Installed only in the throwaway Windows consumer. Never run project code.
use hyper_java_lsp::JavaFacts;
use hyper_lsp_core::{shared::Runtime, *};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[test]
fn capacity() {
    let root = fs::canonicalize("target/real/hadoop").unwrap();
    let mut entries = BTreeMap::new();
    for rel in fs::read_to_string("target/real/hadoop.txt")
        .unwrap()
        .lines()
    {
        let path = root.join(rel).canonicalize().unwrap();
        assert!(path.starts_with(&root));
        let uri = format!(
            "file:///fixture/{}",
            rel.replace(' ', "%20").replace('#', "%23")
        );
        assert!(entries.insert(uri, path).is_none());
    }
    assert_eq!(entries.len(), 12509);
    let inputs: Vec<_> = entries.keys().map(String::as_str).collect();
    let cancel = Cancellation::default();
    let dir = std::env::current_dir().unwrap().join("target/actual");
    fs::create_dir(&dir).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let sample = dir.clone();
    let sampler = std::thread::spawn(move || {
        let mut peaks = [0u64; 4];
        while !flag.load(Ordering::Relaxed) {
            let mut total = 0;
            for e in fs::read_dir(&sample).unwrap().flatten() {
                let Ok(meta) = e.metadata() else { continue };
                let len = meta.len();
                total += len;
                let i = match e.file_name().to_str() {
                    Some("index-v1.sqlite") => 0,
                    Some("index-v1.sqlite-journal") => 1,
                    Some("index-v1.sqlite-wal") => 2,
                    _ => continue,
                };
                peaks[i] = peaks[i].max(len);
            }
            peaks[3] = peaks[3].max(total);
            std::thread::sleep(Duration::from_millis(2));
        }
        peaks
    });
    for live in [true, false] {
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = if live {
            Runtime::open_cached("W", "file:///fixture/", budget.clone(), &dir, 100_000_000)
        } else {
            Runtime::new("W", "file:///fixture/", budget.clone())
        }
        .unwrap();
        let java = JavaFacts::install(&rt, 4_000_000).unwrap();
        let s = rt.session("S").unwrap();
        let mut pipe = (!live).then(|| {
            Command::new("python")
                .args(["-I", "capacity.py"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap()
        });
        let mut failures = 0;
        let mut groups = 0;
        let mut first = None;
        let t = Instant::now();
        for (i, chunk) in inputs.chunks(32).enumerate() {
            let changes: Vec<_> = chunk
                .iter()
                .map(|&uri| Change::Saved {
                    uri: uri.into(),
                    text: fs::read_to_string(&entries[uri]).unwrap().into(),
                })
                .collect();
            rt.apply(&changes).unwrap();
            drop(changes);
            let mut views = Vec::new();
            for &uri in chunk.iter().filter(|u| u.ends_with(".java")) {
                let view = s.view(java.analysis(), uri).unwrap();
                if let Some(proc) = pipe.as_mut() {
                    let facts = s.facts(&view, &cancel).unwrap();
                    let data = facts.as_slice();
                    let input = proc.stdin.as_mut().unwrap();
                    writeln!(input, "{} {} {}", i, uri.len(), data.len()).unwrap();
                    input.write_all(uri.as_bytes()).unwrap();
                    input.write_all(data).unwrap();
                }
                views.push(view);
            }
            if live && !views.is_empty() {
                groups += 1;
                if let Err(e) = s.facts_batch(&views, &cancel) {
                    if first.is_none() {
                        first = Some((i, e));
                    }
                    failures += views.len();
                }
            }
            drop(views);
            rt.release_saved(&s, s.revision(), chunk, &cancel).unwrap();
        }
        assert_eq!(java.parses(), 11992);
        if live {
            let st = rt.cache_stats().unwrap();
            assert_eq!(st.writes as usize + failures, 11992);
            println!(
                "CAP cold_ms={} groups={groups} failed_files={failures} first={first:?} stats={st:?} lease_peak={} denials={}",
                t.elapsed().as_millis(),
                budget.peak(),
                budget.denials()
            );
        }
        drop((s, java, rt));
        assert_eq!(budget.in_use(), 0);
        if let Some(mut proc) = pipe {
            drop(proc.stdin.take());
            assert!(proc.wait().unwrap().success());
        }
        if live {
            done.store(true, Ordering::Relaxed);
        }
    }
    println!(
        "CAP peaks_db_journal_wal_directory={:?}",
        sampler.join().unwrap()
    );
}
