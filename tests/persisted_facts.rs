#![cfg(all(windows, feature = "sqlite"))]

use hyper_lsp_core::{shared::*, *};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const ROOT: &str = "file:///fixture/";
const SCOPE: &str = "W1/tree1/grant1";
const X: &str = "file:///fixture/x";
const Y: &str = "file:///fixture/y";
const DISK: u64 = 4_000_000;

struct CacheDir(PathBuf);
impl CacheDir {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "core-facts-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn open(&self) -> Runtime {
        Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(2_000_000)), &self.0, DISK).unwrap()
    }
}
impl Drop for CacheDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn save(uri: &str, text: &str) -> Change {
    Change::Saved {
        uri: uri.into(),
        text: text.into(),
    }
}
fn key(provider: &str) -> Analysis {
    Analysis {
        provider: provider.into(),
        version: 1,
        config: "debug".into(),
    }
}
fn install(rt: &Runtime, id: Analysis, calls: &Arc<AtomicUsize>) {
    let n = calls.clone();
    let prefix = format!("{}/{}/{}", id.provider, id.config, id.version);
    rt.install(id, 4096, move |_, text, _| {
        n.fetch_add(1, Ordering::SeqCst);
        // Persist just the first identifier, never the full input.
        Ok(format!("{prefix}:{}", text.split_whitespace().next().unwrap()).into_bytes())
    })
    .unwrap();
}
fn read(s: &Session, id: &Analysis, uri: &str) -> Result<String> {
    let v = s.view(id, uri)?;
    let bytes = s.facts(&v, &Cancellation::default())?;
    Ok(String::from_utf8(bytes.as_slice().to_vec()).unwrap())
}

#[test]
fn restart_requires_authorized_text_and_only_extracts_changed_files() {
    let dir = CacheDir::new();
    for (x, expected) in [
        ("alpha private-source-marker", 2),
        ("alpha private-source-marker", 0),
        ("bravo private-source-marker", 1),
    ] {
        let rt = dir.open();
        let p = key("p");
        let calls = Arc::new(AtomicUsize::new(0));
        install(&rt, p.clone(), &calls);
        let a = rt.session("a").unwrap();
        assert_eq!(read(&a, &p, X), Err(Error::Missing));
        assert_eq!(read(&a, &p, "file:///other/x"), Err(Error::Denied));
        rt.apply(&[save(X, x), save(Y, "other file")]).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(read(&a, &p, X).unwrap(), format!("p/debug/1:{}", &x[..5]));
        assert_eq!(read(&a, &p, Y).unwrap(), "p/debug/1:other");
        assert_eq!(calls.load(Ordering::SeqCst), expected);
        let stats = rt.cache_stats().unwrap();
        assert_eq!(stats.hits, 2 - expected as u64);
        assert_eq!(stats.writes, expected as u64);
        assert_eq!(read(&a, &p, Y).unwrap(), "p/debug/1:other");
        assert_eq!(rt.cache_stats().unwrap().hits, stats.hits);
    }
}

#[test]
fn dependency_invalidation_is_durable_and_provider_local() {
    let dir = CacheDir::new();
    let p = key("java");
    let q = key("web");
    let pc = Arc::new(AtomicUsize::new(0));
    let qc = Arc::new(AtomicUsize::new(0));
    for step in 0..5 {
        let rt = dir.open();
        let mut spec = p.clone();
        if step >= 1 {
            spec.version = 2;
        }
        if step >= 2 {
            spec.config = "release".into();
        }
        install(&rt, spec.clone(), &pc);
        install(&rt, q.clone(), &qc);
        rt.apply(&[save(X, "alpha beta")]).unwrap();
        let s = rt.session("a").unwrap();
        assert_eq!(
            read(&s, &spec, X).unwrap(),
            format!("java/{}/{}:alpha", spec.config, spec.version)
        );
        assert_eq!(read(&s, &q, X).unwrap(), "web/debug/1:alpha");
        if step == 2 {
            rt.invalidate(&spec, &[X]).unwrap();
        }
        assert_eq!(pc.load(Ordering::SeqCst), (step + 1).min(4));
        assert_eq!(qc.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn revoked_and_private_facts_do_not_survive_reopening() {
    let dir = CacheDir::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let p = key("p");
    {
        let rt = dir.open();
        install(&rt, p.clone(), &calls);
        let a = rt.session("a").unwrap();
        rt.apply(&[save(X, "alpha private-source-marker")]).unwrap();
        read(&a, &p, X).unwrap();
        rt.apply(&[Change::Edit {
            session: "a".into(),
            document: Document {
                uri: X.into(),
                version: 2,
            },
            text: "SECRET-OVERLAY scratch".into(),
        }])
        .unwrap();
        assert_eq!(read(&a, &p, X).unwrap(), "p/debug/1:SECRET-OVERLAY");
        assert_eq!(rt.cache_stats().unwrap().writes, 1);
    }
    for entry in std::fs::read_dir(&dir.0).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        for marker in ["SECRET-OVERLAY", "private-source-marker"] {
            assert!(!bytes.windows(marker.len()).any(|b| b == marker.as_bytes()));
        }
    }
    {
        let rt = dir.open();
        install(&rt, p.clone(), &calls);
        let s = rt.session("a").unwrap();
        rt.apply(&[save(X, "alpha private-source-marker")]).unwrap();
        assert_eq!(read(&s, &p, X).unwrap(), "p/debug/1:alpha");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        rt.try_revoke().unwrap();
        assert_eq!(read(&s, &p, X), Err(Error::Denied));
    }
    assert!(matches!(
        Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(2_000_000)), &dir.0, DISK),
        Err(Error::Denied)
    ));
}

#[test]
fn rename_and_delete_purge_both_locations_without_exposing_a_failed_batch() {
    let dir = CacheDir::new();
    let n = Arc::new(AtomicUsize::new(0));
    let p = key("p");
    for round in 0..3 {
        let rt = dir.open();
        install(&rt, p.clone(), &n);
        let s = rt.session("a").unwrap();
        rt.apply(&[save(X, "same bytes"), save(Y, "same bytes")])
            .unwrap();
        for uri in [X, Y] {
            read(&s, &p, uri).unwrap();
        }
        if round == 0 {
            assert_eq!(
                rt.apply(&[
                    Change::Deleted { uri: X.into() },
                    save("file:///outside", "x")
                ]),
                Err(Error::Denied)
            );
        } else if round == 1 {
            assert_eq!(n.load(Ordering::SeqCst), 2);
            rt.apply(&[Change::Renamed {
                old: X.into(),
                uri: Y.into(),
            }])
            .unwrap();
            assert_eq!(read(&s, &p, X), Err(Error::Missing));
            read(&s, &p, Y).unwrap();
            assert_eq!(n.load(Ordering::SeqCst), 3);
            rt.apply(&[Change::Deleted { uri: Y.into() }]).unwrap();
        }
    }
    assert_eq!(n.load(Ordering::SeqCst), 5);
}

#[test]
fn unknown_and_corrupt_databases_degrade_visibly_without_rewriting_files() {
    for corrupt in [false, true] {
        let dir = CacheDir::new();
        let file = dir.0.join("index-v1.sqlite");
        if corrupt {
            std::fs::write(&file, b"invalid sqlite data").unwrap();
        } else {
            let conn = rusqlite::Connection::open(&file).unwrap();
            conn.execute_batch("PRAGMA user_version=99;").unwrap();
        }
        let before = std::fs::read(&file).unwrap();
        let rt = dir.open();
        let stats = rt.cache_stats().unwrap();
        assert_eq!(
            stats.last_error,
            Some(if corrupt {
                Error::Unavailable
            } else {
                Error::Invalid
            })
        );
        assert_eq!(stats.reserved_bytes, 0);
        let calls = Arc::new(AtomicUsize::new(0));
        install(&rt, key("p"), &calls);
        rt.apply(&[save(X, "ok syntax")]).unwrap();
        assert_eq!(
            read(&rt.session("a").unwrap(), &key("p"), X).unwrap(),
            "p/debug/1:ok"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(rt.cache_stats().unwrap().writes, 0);
        assert_eq!(std::fs::read(file).unwrap(), before);
    }
}

#[test]
fn locked_revoke_cannot_reuse_the_retired_directory() {
    let dir = CacheDir::new();
    let n = Arc::new(AtomicUsize::new(0));
    let rt = dir.open();
    install(&rt, key("p"), &n);
    rt.apply(&[save(X, "old file")]).unwrap();
    let a = rt.session("a").unwrap();
    let view = a.view(&key("p"), X).unwrap();
    read(&a, &key("p"), X).unwrap();
    let writer = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(rt.try_revoke(), Err(Error::Unavailable));
    assert!(matches!(
        a.facts(&view, &Cancellation::default()),
        Err(Error::Denied)
    ));
    assert!(rt.cache_stats().unwrap().last_error.is_some());
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);
    drop(a);
    drop(rt);
    assert!(matches!(
        Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(2_000_000)), &dir.0, DISK),
        Err(Error::Denied)
    ));
}

#[test]
fn a_corrupt_row_cannot_bind_a_different_input_to_old_facts() {
    let dir = CacheDir::new();
    let n = Arc::new(AtomicUsize::new(0));
    let p = key("p");
    {
        let rt = dir.open();
        install(&rt, p.clone(), &n);
        rt.apply(&[save(X, "first file"), save(Y, "other file")])
            .unwrap();
        let s = rt.session("a").unwrap();
        for uri in [X, Y] {
            read(&s, &p, uri).unwrap();
        }
    }
    // Fault injection: a valid blob and its checksum now refer to the wrong input.
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    db.execute("UPDATE shared_facts_v1 SET source=(SELECT source FROM shared_facts_v1 WHERE uri=?1) WHERE uri=?2",[Y,X]).unwrap();
    drop(db);
    let rt = dir.open();
    install(&rt, p.clone(), &n);
    rt.apply(&[save(X, "other file")]).unwrap();
    assert_eq!(
        read(&rt.session("a").unwrap(), &p, X).unwrap(),
        "p/debug/1:other"
    );
    assert_eq!(rt.cache_stats().unwrap().last_error, Some(Error::Invalid));
    assert_eq!(n.load(Ordering::SeqCst), 3);
}

#[test]
fn disk_pressure_keeps_live_facts_and_bounds_cache_leases() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(1_000_000));
    assert!(matches!(
        Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(128)), &dir.0, DISK),
        Err(Error::BudgetExceeded)
    ));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, 524288).unwrap();
    let p = key("p");
    rt.install(p.clone(), 300000, |_, _, _| Ok(vec![1; 210000]))
        .unwrap();
    rt.apply(&[save(X, "one file")]).unwrap();
    let s = rt.session("a").unwrap();
    let v = s.view(&p, X).unwrap();
    let run = || s.facts_batch_diagnosed(std::slice::from_ref(&v), &Cancellation::default(), 1);
    let foreground = budget.reserve(250000).unwrap();
    assert!(matches!(
        run(),
        Err(BatchFailure {
            stage: BatchStage::Prepare,
            error: Error::BudgetExceeded
        })
    ));
    drop(foreground);
    assert!(matches!(
        run(),
        Err(BatchFailure {
            stage: BatchStage::SqliteWrite,
            error: Error::BudgetExceeded
        })
    ));
    let f = s.facts(&v, &Cancellation::default()).unwrap();
    assert_eq!(f.as_slice().len(), 210000);
    let stats = rt.cache_stats().unwrap();
    println!("sqlite {stats:?} lease_peak={}", budget.peak());
    assert!(stats.database_bytes <= stats.database_limit && stats.database_limit <= 524288);
    assert!(stats.page_cache_bytes > 0 && stats.page_cache_bytes <= stats.reserved_bytes);
    assert_eq!(stats.writes, 0);
    assert_eq!(stats.last_error, Some(Error::BudgetExceeded));
    drop(f);
    drop(s);
    assert_eq!(budget.in_use(), stats.reserved_bytes);
    drop(rt);
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn scope_worktree_root_and_writer_are_checked_before_reuse() {
    let dir = CacheDir::new();
    let open = |scope, root| {
        Runtime::open_cached(scope, root, Arc::new(Budget::new(2_000_000)), &dir.0, DISK)
    };
    let rt = dir.open();
    assert!(matches!(open(SCOPE, ROOT), Err(Error::Conflict)));
    drop(rt);
    for (scope, root) in [
        ("W1/tree2/grant1", ROOT),
        ("W1/tree1/grant2", ROOT),
        (SCOPE, "file:///other/"),
    ] {
        assert!(matches!(open(scope, root), Err(Error::Denied)));
    }
    let rt = dir.open();
    assert!(rt.cache_stats().unwrap().last_error.is_none());
}

#[test]
fn late_results_are_neither_published_nor_written() {
    use std::sync::Barrier;
    for action in ["save", "close", "cancel", "revoke", "config", "invalidate"] {
        let dir = CacheDir::new();
        let rt = dir.open();
        let p = key("p");
        let gate = Arc::new(Barrier::new(2));
        let peer = gate.clone();
        rt.install(p.clone(), 4096, move |_, _, _| {
            peer.wait();
            peer.wait();
            Ok(b"late".to_vec())
        })
        .unwrap();
        rt.apply(&[save(X, "old file")]).unwrap();
        let a = rt.session("a").unwrap();
        let view = a.view(&p, X).unwrap();
        let c = Cancellation::default();
        std::thread::scope(|group| {
            let job = group.spawn(|| a.facts(&view, &c).err());
            gate.wait();
            let expected = match action {
                "save" => {
                    rt.apply(&[save(X, "new file")]).unwrap();
                    Error::Stale
                }
                "close" => {
                    rt.apply(&[Change::Close {
                        session: "a".into(),
                        uri: X.into(),
                    }])
                    .unwrap();
                    Error::Stale
                }
                "cancel" => {
                    c.cancel();
                    Error::Cancelled
                }
                "revoke" => {
                    rt.try_revoke().unwrap();
                    Error::Denied
                }
                "config" => {
                    rt.install(p.clone(), 4096, |_, _, _| Ok(vec![2])).unwrap();
                    Error::Stale
                }
                _ => {
                    rt.invalidate(&p, &[X]).unwrap();
                    Error::Stale
                }
            };
            gate.wait();
            assert_eq!(job.join().unwrap(), Some(expected));
        });
        drop(a);
        drop(rt);
        let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
        let rows: i64 = db
            .query_row("SELECT count(*) FROM shared_facts_v1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0, "{action}");
    }
}

#[test]
fn blocked_dependency_purge_falls_back_to_memory_and_fences_stale_rows() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let n = Arc::new(AtomicUsize::new(0));
    let p = key("p");
    install(&rt, p.clone(), &n);
    rt.apply(&[save(X, "alpha file")]).unwrap();
    let a = rt.session("a").unwrap();
    read(&a, &p, X).unwrap();
    let old = a.view(&p, X).unwrap();
    let writer = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    rt.invalidate(&p, &[X]).unwrap();
    assert_eq!(read(&a, &p, X).unwrap(), "p/debug/1:alpha");
    assert!(matches!(
        a.facts(&old, &Cancellation::default()),
        Err(Error::Stale)
    ));
    assert_eq!(n.load(Ordering::SeqCst), 2);
    let stats = rt.cache_stats().unwrap();
    assert_eq!(stats.last_error, Some(Error::Unavailable));
    assert_eq!(stats.reserved_bytes, 0);
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);
    drop(a);
    drop(rt);
    assert!(matches!(
        Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(2_000_000)), &dir.0, DISK),
        Err(Error::Denied)
    ));
}

#[test]
fn legacy_index_is_not_a_file_facts_cache() {
    let dir = CacheDir::new();
    drop(index::Index::open(&dir.0, SCOPE).unwrap());
    let path = dir.0.join("index-v1.sqlite");
    let before = std::fs::read(&path).unwrap();
    let rt = dir.open();
    let stats = rt.cache_stats().unwrap();
    assert_eq!(stats.reserved_bytes, 0);
    assert_eq!(stats.last_error, Some(Error::Invalid));
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[cfg(feature = "parser")]
#[test]
fn real_parser_across_three_processes() {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };
    const PHASE: &str = "HYPER_CORE_INTERNAL_RESTART_PHASE";
    let Ok(phase) = std::env::var(PHASE) else {
        let dir = CacheDir::new();
        for phase in ["cold", "restart", "changed"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "real_parser_across_three_processes",
                    "--nocapture",
                ])
                .current_dir(&dir.0)
                .env(PHASE, phase)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("parses="),
                "{stdout} {}",
                String::from_utf8_lossy(&output.stderr)
            );
            println!("{stdout}");
        }
        return;
    };
    let (source, kind, expected) = match phase.as_str() {
        "cold" => ("[1]", "array", 2),
        "restart" => ("[1]", "array", 0),
        "changed" => ("{ }", "object", 1),
        _ => panic!("invalid child phase"),
    };
    let start = Instant::now();
    let rt = Runtime::open_cached(
        SCOPE,
        ROOT,
        Arc::new(Budget::new(2_000_000)),
        &std::env::current_dir().unwrap(),
        DISK,
    )
    .unwrap();
    let open = start.elapsed();
    let id = key("json");
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    rt.install(id.clone(), 64 * 1024, move |_, text, c| {
        n.fetch_add(1, Ordering::SeqCst);
        let (kind, complete) = parser::parse(
            &tree_sitter_json::LANGUAGE.into(),
            text,
            1024,
            Duration::from_secs(1),
            c,
            |root| root.named_child(0).unwrap().kind().as_bytes().to_vec(),
        )?;
        if !complete {
            return Err(Error::Invalid);
        }
        Ok(kind)
    })
    .unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    rt.apply(&[save(X, source), save(Y, "true")]).unwrap();
    let query = Instant::now();
    assert_eq!(read(&a, &id, X).unwrap(), kind);
    assert_eq!(read(&a, &id, Y).unwrap(), "true");
    let first = query.elapsed();
    let warm = Instant::now();
    assert_eq!(read(&b, &id, X).unwrap(), kind);
    assert_eq!(read(&b, &id, Y).unwrap(), "true");
    let second = warm.elapsed();
    assert_eq!(calls.load(Ordering::SeqCst), expected);
    println!(
        "{phase}: parses={expected} open={open:?} first={first:?} warm={second:?} {:?}",
        rt.cache_stats().unwrap()
    );
}

#[test]
fn abrupt_exit_after_committed_write_leaves_cache_untrusted() {
    const CHILD: &str = "HYPER_CORE_ABRUPT_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let rt = Runtime::open_cached(
            SCOPE,
            ROOT,
            Arc::new(Budget::new(2_000_000)),
            &std::env::current_dir().unwrap(),
            DISK,
        )
        .unwrap();
        let p = key("p");
        install(&rt, p.clone(), &Arc::new(AtomicUsize::new(0)));
        rt.apply(&[save(X, "old file")]).unwrap();
        let s = rt.session("a").unwrap();
        read(&s, &p, X).unwrap();
        assert_eq!(rt.cache_stats().unwrap().writes, 1);
        rt.apply(&[save(Y, "second file")]).unwrap();
        s.facts_batch(
            &[s.view(&p, X).unwrap(), s.view(&p, Y).unwrap()],
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(rt.cache_stats().unwrap().writes, 2);
        std::process::exit(73);
    }
    let dir = CacheDir::new();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "abrupt_exit_after_committed_write_leaves_cache_untrusted",
        ])
        .env(CHILD, "1")
        .current_dir(&dir.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(73));
    for _ in 0..2 {
        assert!(matches!(
            Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(2_000_000)), &dir.0, DISK),
            Err(Error::Denied)
        ));
    }
}

#[test]
fn maintenance_conflict_never_fences_a_clean_grant() {
    let dir = CacheDir::new();
    let p = key("java");
    let calls = Arc::new(AtomicUsize::new(0));
    let open = || {
        Runtime::open_managed(
            SCOPE,
            ROOT,
            Arc::new(Budget::new(2_000_000)),
            &dir.0,
            3 << 30,
        )
    };
    {
        let rt = dir.open();
        install(&rt, p.clone(), &calls);
        rt.apply(&[save(X, "alpha")]).unwrap();
        read(&rt.session("s").unwrap(), &p, X).unwrap();
    }
    let gate = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.0.join(".hyper-v1.lock"))
        .unwrap();
    gate.try_lock().unwrap();
    assert!(matches!(open(), Err(Error::Conflict)));
    drop(gate);
    let rt = open().expect("a maintenance race must not retire a clean database");
    install(&rt, p.clone(), &calls);
    rt.apply(&[save(X, "alpha")]).unwrap();
    read(&rt.session("s").unwrap(), &p, X).unwrap();
    assert_eq!(rt.cache_stats().unwrap().hits, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn soft_target_never_rejects_live_worktrees_or_removes_user_files() {
    use hyper_lsp_core::index::trim_idle_caches;
    let first = CacheDir::new();
    let second = CacheDir::new();
    let dirs = [first.0.clone(), second.0.clone()];
    let user = second.0.join("unrelated.java");
    std::fs::write(&user, "untouched").unwrap();
    let a = first.open();
    let b = second.open();
    let live = a.cache_stats().unwrap().database_bytes;
    assert!(trim_idle_caches(&dirs, 0).unwrap() >= 2 * live);
    drop(b);
    assert_eq!(trim_idle_caches(&dirs, 0), Ok(live));
    assert!(first.0.join("index-v1.sqlite").exists());
    assert!(!second.0.join("index-v1.sqlite").exists());
    assert_eq!(std::fs::read_to_string(user).unwrap(), "untouched");
    a.try_revoke().unwrap();
    assert!(trim_idle_caches(&dirs, 0).unwrap() > 0);
    assert!(first.0.join("index-v1.sqlite").exists());
}

#[test]
fn managed_growth_exceeds_old_project_cap_and_reopens_without_extraction() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(8_000_000));
    let calls = Arc::new(AtomicUsize::new(0));
    let p = key("java");
    let c = Cancellation::default();
    for pass in 0..2 {
        if pass == 1 {
            assert!(matches!(
                Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, 100_000_000),
                Err(Error::BudgetExceeded)
            ));
        }
        let rt = Runtime::open_managed(SCOPE, ROOT, budget.clone(), &dir.0, 3 << 30).unwrap();
        let n = calls.clone();
        rt.install(p.clone(), 550_000, move |_, _, _| {
            n.fetch_add(1, Ordering::SeqCst);
            Ok(vec![7; 524_288])
        })
        .unwrap();
        let s = rt.session("build").unwrap();
        for batch in 0..25 {
            let names: Vec<_> = (0..8).map(|i| format!("{ROOT}{batch}-{i}")).collect();
            let uris: Vec<_> = names.iter().map(String::as_str).collect();
            rt.apply(&uris.iter().map(|u| save(u, "a")).collect::<Vec<_>>())
                .unwrap();
            let revision = s.revision();
            let views: Vec<_> = uris.iter().map(|u| s.view(&p, u).unwrap()).collect();
            let results = s.facts_batch(&views, &c).unwrap();
            assert_eq!(results.len(), 8);
            assert!(results.iter().all(|f| f.as_slice().len() == 524_288));
            drop((results, views));
            rt.release_saved(&s, revision, &uris, &c).unwrap();
        }
        let stats = rt.cache_stats().unwrap();
        println!("managed pass={pass} stats={stats:?} peak={}", budget.peak());
        assert!(stats.database_bytes > 100_000_000);
        assert_eq!(stats.hits, pass * 200);
        assert_eq!(calls.load(Ordering::SeqCst), 200);
    }
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn release_saved_batches_reuse_sqlite_in_one_runtime_and_after_restart() {
    let dir = CacheDir::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let spec = key("p");
    let c = Cancellation::default();
    {
        let rt = dir.open();
        install(&rt, spec.clone(), &calls);
        let a = rt.session("a").unwrap();
        let b = rt.session("b").unwrap();
        for (uri, text, expected) in [
            (X, "alpha file", 1),
            (Y, "beta file", 2),
            (X, "alpha file", 2),
        ] {
            rt.apply(&[save(uri, text)]).unwrap();
            let revision = a.revision();
            let old = b.view(&spec, uri).unwrap();
            assert!(
                read(&a, &spec, uri)
                    .unwrap()
                    .ends_with(text.split_once(' ').unwrap().0)
            );
            assert_eq!(calls.load(Ordering::SeqCst), expected);
            assert_eq!(rt.release_saved(&a, revision, &[uri], &c), Ok(text.len()));
            assert_ne!(b.revision(), revision);
            assert!(b.handle().list().is_empty());
            assert!(matches!(b.facts(&old, &c), Err(Error::Stale)));
            assert_eq!(read(&b, &spec, uri), Err(Error::Missing));
        }
        let stats = rt.cache_stats().unwrap();
        assert_eq!((stats.hits, stats.writes), (1, 2));
    }
    let rt = dir.open();
    install(&rt, spec.clone(), &calls);
    let s = rt.session("a").unwrap();
    assert_eq!(read(&s, &spec, X), Err(Error::Missing));
    rt.apply(&[save(X, "alpha file"), save(Y, "beta file")])
        .unwrap();
    for uri in [X, Y] {
        read(&s, &spec, uri).unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    rt.release_saved(&s, s.revision(), &[X, Y], &c).unwrap();
    rt.apply(&[save(X, "gamma file"), save(Y, "beta file")])
        .unwrap();
    assert_eq!(read(&s, &spec, X).unwrap(), "p/debug/1:gamma");
    assert_eq!(read(&s, &spec, Y).unwrap(), "p/debug/1:beta");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn released_rows_still_obey_deletion_rescan_invalidation_and_revocation() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let calls = Arc::new(AtomicUsize::new(0));
    let p = key("p");
    install(&rt, p.clone(), &calls);
    let s = rt.session("a").unwrap();
    let c = Cancellation::default();
    let query_then_release = || {
        rt.apply(&[save(X, "alpha file")]).unwrap();
        read(&s, &p, X).unwrap();
        rt.release_saved(&s, s.revision(), &[X], &c).unwrap();
    };
    query_then_release();
    rt.apply(&[Change::Deleted { uri: X.into() }]).unwrap();
    query_then_release();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    rt.apply(&[Change::Rescan {
        files: Default::default(),
    }])
    .unwrap();
    query_then_release();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    rt.invalidate(&p, &[X]).unwrap();
    query_then_release();
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    rt.try_revoke().unwrap();
    assert!(matches!(
        Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(2_000_000)), &dir.0, DISK),
        Err(Error::Denied)
    ));
}

#[test]
fn bounded_mixed_workspace_survives_restart_and_one_web_edit() {
    mixed_workspace(false);
}

#[test]
#[ignore = "isolated release process sampled by examples/private.ps1 -Shared"]
fn elastic_mixed_residency() {
    let start = std::time::Instant::now();
    mixed_workspace(true);
    println!("mixed concurrency_start_ms={}", start.elapsed().as_millis());
    mixed_leases(Some(start));
    println!("mixed shutdown_ms={}", start.elapsed().as_millis());
    std::thread::sleep(std::time::Duration::from_millis(250));
}

fn mixed_workspace(elastic: bool) {
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};
    const LIMIT: u64 = 100_000_000;
    let dir = CacheDir::new();
    // Synthetic opaque payloads sized like the measured modules and leaves.
    let mut files = Vec::new();
    for (lang, count, width) in [("java", 3608, 90), ("web", 3334, 90), ("rust", 3332, 92)] {
        for i in 0..count {
            let size = match lang {
                "java" => 913 + usize::from(i % 20 < 3),
                "web" => 942,
                _ if i == 0 => 11390,
                _ if i <= 33 => 35068,
                _ => 635,
            };
            let base = format!("{ROOT}{lang}/");
            files.push((
                format!("{base:x<pad$}{i:06}", pad = width - 6),
                key(lang),
                size,
            ));
        }
    }
    for (phase, expected) in [("cold", 10274usize), ("warm", 0), ("edit", 1)] {
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let path = dir.0.clone();
        let sampler = std::thread::spawn(move || {
            let mut peak = [0; 3];
            while !flag.load(Ordering::Relaxed) {
                let mut total = 0;
                for entry in std::fs::read_dir(&path).unwrap().flatten() {
                    let Ok(meta) = entry.metadata() else { continue };
                    let n = meta.len();
                    total += n;
                    match entry.file_name().to_str() {
                        Some("index-v1.sqlite") => peak[0] = peak[0].max(n),
                        Some("index-v1.sqlite-journal") => peak[1] = peak[1].max(n),
                        _ => {}
                    }
                }
                peak[2] = peak[2].max(total);
                std::thread::sleep(Duration::from_millis(2));
            }
            peak
        });
        let start = Instant::now();
        let calls = Arc::new(AtomicUsize::new(0));
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, LIMIT).unwrap();
        for lang in ["java", "web", "rust"] {
            let n = calls.clone();
            if elastic {
                rt.install_elastic(key(lang), move |_, text, _, out| {
                    n.fetch_add(1, Ordering::Relaxed);
                    let chunk = [text.as_bytes()[0]; 512];
                    let mut left = text[1..].parse::<usize>().unwrap();
                    while left > 0 {
                        let bytes = left.min(chunk.len());
                        out.append(&chunk[..bytes])?;
                        left -= bytes;
                    }
                    Ok(())
                })
                .unwrap();
                continue;
            }
            rt.install(key(lang), 65536, move |_, text, _| {
                n.fetch_add(1, Ordering::Relaxed);
                Ok(vec![
                    text.as_bytes()[0];
                    text[1..].parse::<usize>().unwrap()
                ])
            })
            .unwrap();
        }
        let s = rt.session("reader").unwrap();
        let c = Cancellation::default();
        let mut timings = Vec::new();
        let mut commits = 0;
        let mut query = Duration::ZERO;
        for (batch, chunk) in files.chunks(256).enumerate() {
            let marker = |i| {
                if phase == "edit" && batch * 256 + i == 4001usize {
                    'b'
                } else {
                    'a'
                }
            };
            rt.apply(
                &chunk
                    .iter()
                    .enumerate()
                    .map(|(i, (uri, _, size))| save(uri, &format!("{}{size}", marker(i))))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let rev = s.revision();
            for (part, rows) in chunk.chunks(32).enumerate() {
                let views = rows
                    .iter()
                    .map(|(uri, id, _)| s.view(id, uri).unwrap())
                    .collect::<Vec<_>>();
                let before = rt.cache_stats().unwrap().writes;
                let t = Instant::now();
                let facts = s.facts_batch(&views, &c).unwrap();
                timings.push(t.elapsed());
                assert_eq!(facts.len(), rows.len());
                commits += usize::from(rt.cache_stats().unwrap().writes > before);
                for (i, (f, (_, _, size))) in facts.iter().zip(rows).enumerate() {
                    assert_eq!(f.as_slice().len(), *size);
                    let expected = marker(part * 32 + i) as u8;
                    assert!(f.as_slice().iter().all(|&b| b == expected));
                }
                let t = Instant::now();
                assert!(Arc::ptr_eq(&facts[0], &s.facts(&views[0], &c).unwrap()));
                query = query.max(t.elapsed());
            }
            rt.release_saved(
                &s,
                rev,
                &chunk.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
                &c,
            )
            .unwrap();
        }
        let stats = rt.cache_stats().unwrap();
        drop(s);
        drop(rt);
        let elapsed = start.elapsed();
        done.store(true, Ordering::Relaxed);
        let peak = sampler.join().unwrap();
        assert_eq!(budget.in_use(), 0);
        println!(
            "mixed {phase} elastic={elastic} lease_peak={} remaining=0",
            budget.peak()
        );
        timings.sort();
        println!(
            "mixed {phase} batches={} writing_batches={commits} resolve_total={:?} p95={:?} max={:?} hot_query_max={query:?}",
            timings.len(),
            timings.iter().sum::<Duration>(),
            timings[timings.len() * 95 / 100],
            timings.last().unwrap()
        );
        assert_eq!(commits, expected.div_ceil(32));
        let count = calls.load(Ordering::Relaxed);
        println!(
            "mixed {phase} elapsed={elapsed:?} calls={count} sampled_db_journal_dir={peak:?} {stats:?}"
        );
        assert!(
            peak[2] <= LIMIT
                && stats.database_bytes <= stats.database_limit
                && stats.database_limit <= LIMIT / 3
        );
        assert_eq!(count, expected);
        assert_eq!(stats.writes, expected as u64);
        assert_eq!(stats.hits, (files.len() - expected) as u64);
        assert_eq!(stats.last_error, None);
    }
}

#[test]
fn legacy_four_kib_cache_keeps_authorized_rows_and_page_geometry() {
    let dir = CacheDir::new();
    let p = key("java");
    let calls = Arc::new(AtomicUsize::new(0));
    let check = || {
        let rt = dir.open();
        install(&rt, p.clone(), &calls);
        rt.apply(&[save(X, "alpha")]).unwrap();
        let s = rt.session("a").unwrap();
        assert_eq!(read(&s, &p, X).unwrap(), "java/debug/1:alpha");
        rt.cache_stats().unwrap()
    };
    assert_eq!(check().writes, 1);
    let path = dir.0.join("index-v1.sqlite");
    // Construct the legacy physical format on this disposable fixture only.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA journal_mode=DELETE; PRAGMA page_size=4096; VACUUM;")
        .unwrap();
    assert!(matches!(
        Runtime::open_cached(
            "other",
            ROOT,
            Arc::new(Budget::new(2_000_000)),
            &dir.0,
            DISK
        ),
        Err(Error::Denied)
    ));
    assert_eq!(check().hits, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let db = rusqlite::Connection::open(&path).unwrap();
    let page: i64 = db.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
    assert_eq!(page, 4096);
}
#[test]
fn batch_revalidates_earlier_rows_and_rejects_private_inputs() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let s = rt.session("a").unwrap();
    let c = Cancellation::default();
    let p = key("p");
    let writer = Arc::new(rt.clone());
    let weak = Arc::downgrade(&writer);
    rt.install(p.clone(), 4096, move |uri, _, _| {
        if uri == Y {
            weak.upgrade().unwrap().apply(&[save(X, "new")])?;
        }
        Ok(vec![1])
    })
    .unwrap();
    rt.apply(&[save(X, "old"), save(Y, "two")]).unwrap();
    let views = || [s.view(&p, X).unwrap(), s.view(&p, Y).unwrap()];
    assert!(matches!(s.facts_batch(&views(), &c), Err(Error::Stale)));
    assert_eq!(rt.cache_stats().unwrap().writes, 0);
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: X.into(),
            version: 2,
        },
        text: "private".into(),
    }])
    .unwrap();
    assert!(matches!(s.facts_batch(&views(), &c), Err(Error::Denied)));
    rt.apply(&[Change::Close {
        session: "a".into(),
        uri: X.into(),
    }])
    .unwrap();
    assert_eq!(s.facts_batch(&views(), &c).unwrap().len(), 2);
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
    rt.invalidate(&p, &[X, Y]).unwrap();
    rt.revoke();
}

#[test]
fn batch_cancellation_and_disk_full_leave_no_prefix() {
    let dir = CacheDir::new();
    let rt = Runtime::open_cached(
        SCOPE,
        ROOT,
        Arc::new(Budget::new(2_000_000)),
        &dir.0,
        524288,
    )
    .unwrap();
    let s = rt.session("a").unwrap();
    let p = key("p");
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    rt.install(p.clone(), 300000, move |uri, _, cancel| {
        if uri == Y && first.swap(false, Ordering::Relaxed) {
            cancel.cancel();
        }
        Ok(vec![1; if uri == Y { 210000 } else { 1 }])
    })
    .unwrap();
    rt.apply(&[save(X, "a"), save(Y, "b")]).unwrap();
    let views = [s.view(&p, X).unwrap(), s.view(&p, Y).unwrap()];
    for err in [Error::Cancelled, Error::BudgetExceeded] {
        assert!(matches!(s.facts_batch(&views,&Cancellation::default()),Err(e) if e==err));
        assert_eq!(rt.cache_stats().unwrap().writes, 0);
    }
    drop(s);
    drop(rt);
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM shared_facts_v1", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn failed_single_write_is_not_a_durable_batch_hit() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let s = rt.session("a").unwrap();
    let p = key("p");
    install(&rt, p.clone(), &Arc::new(AtomicUsize::new(0)));
    rt.apply(&[save(X, "alpha")]).unwrap();
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let view = s.view(&p, X).unwrap();
    let c = Cancellation::default();
    let hot = s.facts(&view, &c).unwrap();
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(rt.cache_stats().unwrap().writes, 0);
    assert!(Arc::ptr_eq(&hot, &s.facts(&view, &c).unwrap()));
    assert!(matches!(
        s.facts_batch(&[view], &c),
        Err(Error::Unavailable)
    ));
    rt.invalidate(&p, &[X]).unwrap();
    let fresh = s.view(&p, X).unwrap();
    for _ in 0..2 {
        s.facts_batch(std::slice::from_ref(&fresh), &c).unwrap();
    }
    assert_eq!(rt.cache_stats().unwrap().writes, 1);
}

#[test]
fn q106_saved_batch_boundaries_including_hot_duplicates() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let p = key("java");
    install(&rt, p.clone(), &Arc::new(AtomicUsize::new(0)));
    let s = rt.session("a").unwrap();
    let c = Cancellation::default();
    let names: Vec<_> = (0..33).map(|i| format!("{ROOT}{i}")).collect();
    rt.apply(&names.iter().map(|u| save(u, "name")).collect::<Vec<_>>())
        .unwrap();
    let views: Vec<_> = names.iter().map(|u| s.view(&p, u).unwrap()).collect();
    for n in [0, 33] {
        assert!(matches!(
            s.facts_batch(&views[..n], &c),
            Err(Error::Invalid)
        ))
    }
    for n in [1, 32] {
        assert_eq!(s.facts_batch(&views[..n], &c).unwrap().len(), n);
    }
    let twice = [
        s.view(&p, &names[0]).unwrap(),
        s.view(&p, &names[0]).unwrap(),
    ];
    assert!(matches!(s.facts_batch(&twice, &c), Err(Error::Invalid)));
    assert_eq!(rt.cache_stats().unwrap().writes, 32);
    let old = s.view(&p, &names[0]).unwrap();
    rt.apply(&[save(&names[32], "changed")]).unwrap();
    let new = s.view(&p, &names[1]).unwrap();
    assert!(matches!(s.facts_batch(&[old, new], &c), Err(Error::Stale)));
}

struct Source(&'static str);
impl WorkspaceFiles for Source {
    fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        f(X)
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        if uri == X {
            Ok(self.0.into())
        } else {
            Err(Error::Denied)
        }
    }
}
#[test]
fn lookup_only_returns_authorized_text_without_filling_a_miss() {
    let dir = CacheDir::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let p = key("java");
    let c = Cancellation::default();
    {
        let rt = dir.open();
        install(&rt, p.clone(), &calls);
        let s = rt.session("s").unwrap();
        let h = s.handle_with_files(Arc::new(Source("alpha")));
        h.file_facts("s", &p, X, &c).unwrap();
    }
    let rt = dir.open();
    install(&rt, p.clone(), &calls);
    let s = rt.session("s").unwrap();
    for text in ["bravo", "alpha"] {
        let h = s.handle_with_files(Arc::new(Source(text)));
        let pair = h.read_cached_facts("s", &p, X, &c).unwrap();
        assert_eq!(pair.snapshot.text.as_ref(), text);
        assert_eq!(pair.facts.is_some(), text == "alpha");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "miss must not extract");
        assert_eq!(rt.cache_stats().unwrap().writes, 0);
    }
    assert_eq!(rt.cache_stats().unwrap().hits, 1);
}

#[test]
fn lookup_only_checks_authority_and_releases_each_page() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
    let p = key("java");
    let calls = Arc::new(AtomicUsize::new(0));
    install(&rt, p.clone(), &calls);
    let c = Cancellation::default();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let files = Arc::new(Counted::default());
    let h = a.handle_with_files(files.clone());
    let other = b.handle_with_files(files.clone());
    let last = format!("{ROOT}049.rs");
    assert!(matches!(
        a.handle().read_cached_facts("a", &p, &last, &c),
        Err(Error::Unavailable)
    ));
    assert!(matches!(
        h.read_cached_facts("b", &p, &last, &c),
        Err(Error::Denied)
    ));
    assert!(matches!(
        h.read_cached_facts("a", &key("other"), &last, &c),
        Err(Error::Denied)
    ));
    assert_eq!(files.reads.load(Ordering::Relaxed), 0);
    drop(h.file_facts("a", &p, &last, &c).unwrap());
    let base = budget.in_use();
    for i in 0..50 {
        let uri = format!("{ROOT}{i:03}.rs");
        let pair = h.read_cached_facts("a", &p, &uri, &c).unwrap();
        assert_eq!(pair.facts.is_some(), i == 49);
        assert!(budget.in_use() >= base + pair.snapshot.text.len());
        drop(pair);
        assert_eq!(budget.in_use(), base);
    }
    assert_eq!(files.reads.load(Ordering::Relaxed), 51);
    assert_eq!(rt.cache_stats().unwrap().writes, 1);
    assert_eq!(rt.cache_stats().unwrap().hits, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let hold = budget.reserve(2_000_000 - base - 20).unwrap();
    let miss = h.read_cached_facts("a", &p, &last, &c).unwrap();
    assert!(miss.facts.is_none());
    drop((miss, hold));
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: last.clone(),
            version: 2,
        },
        text: "draft".into(),
    }])
    .unwrap();
    assert!(matches!(
        h.read_cached_facts("a", &p, &last, &c),
        Err(Error::Stale)
    ));
    let draft = a.handle_with_files(files.clone());
    let pair = draft.read_cached_facts("a", &p, &last, &c).unwrap();
    assert_eq!(pair.snapshot.text.as_ref(), "draft");
    assert!(pair.facts.is_none());
    drop(pair);
    let clean = other.read_cached_facts("b", &p, &last, &c).unwrap();
    assert!(
        clean
            .facts
            .as_ref()
            .unwrap()
            .as_slice()
            .ends_with(b"item049.rs")
    );
    drop(clean);
    files.deny.store(true, Ordering::Relaxed);
    assert!(matches!(
        other.read_cached_facts("b", &p, &last, &c),
        Err(Error::Denied)
    ));
    c.cancel();
    assert!(matches!(
        other.read_cached_facts("b", &p, &last, &c),
        Err(Error::Cancelled)
    ));
    rt.try_revoke().unwrap();
    assert_eq!(budget.in_use(), 0);
    assert!(
        draft
            .read_cached_facts("a", &p, &last, &Cancellation::default())
            .is_err()
    );
}
#[test]
fn lookup_only_rejects_a_change_inside_the_manifest_read() {
    struct Changing(Box<dyn Fn() + Send + Sync>, bool);
    impl WorkspaceFiles for Changing {
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f(X)
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            (self.0)();
            if self.1 {
                return Err(Error::Unavailable);
            }
            Ok("alpha".into())
        }
    }
    let dir = CacheDir::new();
    let rt = Arc::new(dir.open());
    let p = key("p");
    let calls = Arc::new(AtomicUsize::new(0));
    install(&rt, p.clone(), &calls);
    let s = rt.session("s").unwrap();
    rt.apply(&[save(X, "alpha")]).unwrap();
    read(&s, &p, X).unwrap();
    let c = Cancellation::default();
    let changed = s.handle_with_files(Arc::new(Source("bravo")));
    assert!(matches!(
        changed.read_cached_facts("s", &p, X, &c),
        Err(Error::Stale)
    ));
    for action in ["cancel", "invalidate", "failed_read", "revoke"] {
        let c = Cancellation::default();
        let token = c.clone();
        let owner = rt.clone();
        let id = p.clone();
        let h = s.handle_with_files(Arc::new(Changing(
            Box::new(move || match action {
                "cancel" | "failed_read" => token.cancel(),
                "invalidate" => owner.invalidate(&id, &[X]).unwrap(),
                _ => owner.try_revoke().unwrap(),
            }),
            action == "failed_read" || action == "revoke",
        )));
        assert!(matches!(
            h.read_cached_facts("s", &p, X, &c),
            Err(Error::Cancelled | Error::Stale | Error::Denied)
        ));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn authorized_nonresident_facts_reuse_and_reconfirm() {
    let dir = CacheDir::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let p = key("p");
    let c = Cancellation::default();
    for (text, count) in [("alpha", 1), ("alpha", 1), ("beta", 2)] {
        let rt = dir.open();
        install(&rt, p.clone(), &calls);
        let a = rt.session("a").unwrap();
        let b = rt.session("b").unwrap();
        let files = Arc::new(Source(text));
        let h = a.handle_with_files(files.clone());
        let rev = h.revision();
        assert!(matches!(h.file_facts("a", &p, Y, &c), Err(Error::Denied)));
        assert!(h.file_facts("b", &p, X, &c).is_err());
        assert!(h.file_facts("a", &key("q"), X, &c).is_err());
        let facts = h.file_facts("a", &p, X, &c).unwrap();
        assert!(facts.as_slice().ends_with(text.as_bytes()));
        assert_eq!(h.revision(), rev);
        assert!(a.list().is_empty());
        let other = b.handle_with_files(files.clone());
        assert_eq!(
            other.file_facts("b", &p, X, &c).unwrap().as_slice(),
            facts.as_slice()
        );
        assert_eq!(calls.load(Ordering::SeqCst), count);
        if text == "beta" {
            rt.apply(&[Change::Edit {
                session: "a".into(),
                document: Document {
                    uri: X.into(),
                    version: 2,
                },
                text: "draft".into(),
            }])
            .unwrap();
            assert!(matches!(h.file_facts("a", &p, X, &c), Err(Error::Stale)));
            let draft = a.handle_with_files(files.clone());
            assert!(
                draft
                    .file_facts("a", &p, X, &c)
                    .unwrap()
                    .as_slice()
                    .ends_with(b"draft")
            );
            assert_eq!(
                other.file_facts("b", &p, X, &c).unwrap().as_slice(),
                facts.as_slice()
            );
            assert_eq!(rt.cache_stats().unwrap().writes, 1);
            rt.invalidate(&p, &[X]).unwrap();
            assert!(matches!(
                other.file_facts("b", &p, X, &c),
                Err(Error::Stale)
            ));
            b.handle_with_files(files.clone())
                .file_facts("b", &p, X, &c)
                .unwrap();
            assert_eq!(rt.cache_stats().unwrap().writes, 2);
            let before = b.handle_with_files(files);
            rt.apply(&[Change::Deleted { uri: X.into() }]).unwrap();
            assert!(before.file_facts("b", &p, X, &c).is_err());
        }
    }
}

#[test]
fn nonresident_stale_cancel_revoke_never_write() {
    for mode in ["delete", "cancel", "revoke"] {
        let dir = CacheDir::new();
        let rt = Arc::new(dir.open());
        let weak = Arc::downgrade(&rt);
        let p = key("p");
        rt.install(p.clone(), 4096, move |_, _, c| {
            let rt = weak.upgrade().unwrap();
            match mode {
                "delete" => rt.apply(&[Change::Deleted { uri: X.into() }])?,
                "cancel" => c.cancel(),
                _ => rt.try_revoke()?,
            }
            Ok(vec![1])
        })
        .unwrap();
        let s = rt.session("a").unwrap();
        let h = s.handle_with_files(Arc::new(Source("base")));
        assert!(h.file_facts("a", &p, X, &Cancellation::default()).is_err());
        drop(h);
        drop(s);
        drop(rt);
        let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM shared_facts_v1", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn nonresident_reuses_released_batches_without_admission() {
    let dir = CacheDir::new();
    let p = key("p");
    let calls = Arc::new(AtomicUsize::new(0));
    let rt = dir.open();
    install(&rt, p.clone(), &calls);
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    rt.apply(&[save(X, "alpha")]).unwrap();
    s.facts_batch(&[s.view(&p, X).unwrap()], &c).unwrap();
    rt.release_saved(&s, s.revision(), &[X], &c).unwrap();
    let h = s.handle_with_files(Arc::new(Source("alpha")));
    let facts = h.file_facts("s", &p, X, &c).unwrap();
    assert_eq!(facts.as_slice(), b"p/debug/1:alpha");
    assert_eq!(rt.cache_stats().unwrap().hits, 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(s.list().is_empty());
    assert!(matches!(s.view(&p, X), Err(Error::Missing)));
}

#[derive(Default)]
struct Counted {
    reads: AtomicUsize,
    deny: std::sync::atomic::AtomicBool,
}
impl WorkspaceFiles for Counted {
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for i in 0..183 {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            f(&format!("{ROOT}{i:03}.rs"))?
        }
        Ok(())
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        if self.deny.load(Ordering::Relaxed) {
            return Err(Error::Denied);
        }
        Ok(format!("item{} body", uri.rsplit('/').next().unwrap()).into())
    }
}
#[test]
fn counted_authorized_reads_after_restart() {
    let dir = CacheDir::new();
    let c = Cancellation::default();
    let p = key("rust");
    let sources = Arc::new(Counted::default());
    let calls = Arc::new(AtomicUsize::new(0));
    for pass in 0..3 {
        let rt = dir.open();
        install(&rt, p.clone(), &calls);
        let s = rt.session("s").unwrap();
        let h = s.handle_with_files(sources.clone());
        let start = std::time::Instant::now();
        h.visit_files("s", h.revision(), &c, &mut |uri| {
            if pass == 2 {
                let pair = h.read_with_facts("s", &p, uri, &c)?;
                assert_eq!(pair.snapshot.revision, h.revision());
                assert_eq!(pair.snapshot.version, 1);
                assert!(
                    pair.facts.as_slice().ends_with(
                        pair.snapshot
                            .text
                            .split_whitespace()
                            .next()
                            .unwrap()
                            .as_bytes()
                    )
                );
                return Ok(());
            }
            let text = h.read("s", uri)?.text;
            let facts = h.file_facts("s", &p, uri, &c)?;
            assert!(
                facts
                    .as_slice()
                    .ends_with(text.split_whitespace().next().unwrap().as_bytes())
            );
            Ok(())
        })
        .unwrap();
        let reads = sources.reads.swap(0, Ordering::Relaxed);
        let hits = rt.cache_stats().unwrap().hits;
        println!(
            "pass={pass} reads={reads} hits={hits} elapsed={:?}",
            start.elapsed()
        );
        assert_eq!(calls.load(Ordering::Relaxed), 183);
        assert_eq!(hits, if pass == 0 { 0 } else { 183 });
        assert_eq!(reads, if pass == 2 { 183 } else { 366 });
        if pass == 2 {
            sources.deny.store(true, Ordering::Relaxed);
            let uri = "file:///fixture/000.rs";
            assert!(matches!(
                h.read_with_facts("s", &p, uri, &c),
                Err(Error::Denied)
            ));
            assert_eq!(rt.cache_stats().unwrap().hits, 183);
            rt.apply(&[Change::Edit {
                session: "s".into(),
                document: Document {
                    uri: uri.into(),
                    version: 7,
                },
                text: "draft body".into(),
            }])
            .unwrap();
            assert!(matches!(
                h.read_with_facts("s", &p, uri, &c),
                Err(Error::Stale)
            ));
            let current = s.handle_with_files(sources.clone());
            let pair = current.read_with_facts("s", &p, uri, &c).unwrap();
            assert_eq!(pair.snapshot.version, 7);
            assert_eq!(&*pair.snapshot.text, "draft body");
            assert!(pair.facts.as_slice().ends_with(b"draft"));
            assert_eq!(rt.cache_stats().unwrap().writes, 0);
            assert_eq!(sources.reads.load(Ordering::Relaxed), 1);
            rt.revoke();
            assert!(current.read_with_facts("s", &p, uri, &c).is_err());
        }
    }
}

#[test]
fn joint_read_rehashes_equal_length_changes_and_releases_source() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
    let p = key("p");
    let calls = Arc::new(AtomicUsize::new(0));
    install(&rt, p.clone(), &calls);
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let base = budget.in_use();
    for text in ["alpha", "bravo"] {
        let h = s.handle_with_files(Arc::new(Source(text)));
        let pair = h.read_with_facts("s", &p, X, &c).unwrap();
        assert_eq!(&*pair.snapshot.text, text);
        assert!(pair.facts.as_slice().ends_with(text.as_bytes()));
        let pinned = budget.in_use();
        let facts = pair.facts.clone();
        drop(pair);
        assert_eq!(budget.in_use() + text.len(), pinned);
        drop(facts);
        assert_eq!(budget.in_use(), base);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let sources = Arc::new(Counted::default());
    let h = s.handle_with_files(sources.clone());
    c.cancel();
    assert!(matches!(
        h.read_with_facts("s", &p, X, &c),
        Err(Error::Cancelled)
    ));
    assert_eq!(sources.reads.load(Ordering::Relaxed), 0);
}

#[test]
fn elastic_dense_output_reopens_without_parsing_or_truncating() {
    let dir = CacheDir::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let p = key("dense");
    let c = Cancellation::default();
    for pass in 0..2 {
        let budget = Arc::new(Budget::new(16_000_000));
        let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, 100_000_000).unwrap();
        let counter = calls.clone();
        rt.install_elastic(p.clone(), move |_, _, _, out| {
            counter.fetch_add(1, Ordering::Relaxed);
            let _scratch = out.scratch(6_780_000)?;
            out.reserve_output(3_000_000)?;
            for i in 0..3000u32 {
                let mut row = [0; 1000];
                row[..4].copy_from_slice(&i.to_le_bytes());
                out.append(&row)?;
            }
            Ok(())
        })
        .unwrap();
        rt.apply(&[save(X, "full")]).unwrap();
        let s = rt.session("s").unwrap();
        let rows = s.facts_batch(&[s.view(&p, X).unwrap()], &c).unwrap();
        let data = rows[0].as_slice();
        assert_eq!(data.len(), 3_000_000);
        verify_dense_pages(&s.handle(), data);
        let stats = rt.cache_stats().unwrap();
        assert_eq!((stats.hits, stats.writes), (pass, 1 - pass));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        println!(
            "elastic pass={pass} peak={} held={} disk={}",
            budget.peak(),
            budget.in_use(),
            stats.database_bytes
        );
        assert!(budget.in_use() < 3_600_000);
        drop(rows);
        rt.release_saved(&s, s.revision(), &[X], &c).unwrap();
        assert_eq!(budget.in_use(), stats.reserved_bytes);
        let h = s.handle_with_files(Arc::new(Source("full")));
        assert_eq!(
            h.file_facts("s", &p, X, &c).unwrap().as_slice().len(),
            3_000_000
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
#[test]
fn elastic_second_row_failure_does_not_publish_first() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(4_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, 100_000_000).unwrap();
    let p = key("dense");
    rt.install_elastic(p.clone(), |uri, _, _, out| {
        let _scratch = out.scratch(512_000)?;
        out.append(b"prefix")?;
        if uri == Y {
            let _ignored = out.reserve_output(4_000_000);
        }
        Ok(())
    })
    .unwrap();
    rt.apply(&[save(X, "a"), save(Y, "b")]).unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let both = [s.view(&p, X).unwrap(), s.view(&p, Y).unwrap()];
    assert!(matches!(
        s.facts_batch(&both, &c),
        Err(Error::BudgetExceeded)
    ));
    assert_eq!(rt.cache_stats().unwrap().writes, 0);
    assert_eq!(budget.in_use(), rt.cache_stats().unwrap().reserved_bytes);
    s.facts_batch(&both[..1], &c).unwrap();
    assert_eq!(rt.cache_stats().unwrap().writes, 1);
}

#[test]
fn elastic_cancel_and_revoke_release_every_lease() {
    for revoke in [false, true] {
        let dir = CacheDir::new();
        let budget = Arc::new(Budget::new(8_000_000));
        let rt = Arc::new(
            Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, 100_000_000).unwrap(),
        );
        let weak = Arc::downgrade(&rt);
        let p = key("dense");
        rt.install_elastic(p.clone(), move |_, _, c, out| {
            let _scratch = out.scratch(1_000_000)?;
            out.reserve_output(3_000_000)?;
            out.append(b"start")?;
            if revoke {
                weak.upgrade().unwrap().try_revoke()?
            } else {
                c.cancel()
            }
            Ok(())
        })
        .unwrap();
        rt.apply(&[save(X, "full")]).unwrap();
        let s = rt.session("s").unwrap();
        assert!(
            s.facts_batch(&[s.view(&p, X).unwrap()], &Cancellation::default())
                .is_err()
        );
        drop(s);
        drop(rt);
        assert_eq!(budget.in_use(), 0);
        let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM shared_facts_v1", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn elastic_oversize_disk_row_rolls_back_and_tight_restart_cannot_materialize() {
    let dir = CacheDir::new();
    let p = key("dense");
    let c = Cancellation::default();
    for (disk, memory) in [
        (4_000_000, 8_000_000),
        (100_000_000, 8_000_000),
        (100_000_000, 2_000_000),
    ] {
        let rt =
            Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(memory)), &dir.0, disk).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        rt.install_elastic(p.clone(), move |uri, _, _, out| {
            counter.fetch_add(1, Ordering::Relaxed);
            if uri == Y {
                out.reserve_output(3_000_000)?;
                for _ in 0..3000 {
                    out.append(&[5; 1000])?
                }
            } else {
                out.append(b"small")?
            }
            Ok(())
        })
        .unwrap();
        rt.apply(&[save(X, "small"), save(Y, "big")]).unwrap();
        let s = rt.session("a").unwrap();
        let result = s.facts_batch(&[s.view(&p, X).unwrap(), s.view(&p, Y).unwrap()], &c);
        let stats = rt.cache_stats().unwrap();
        if disk == 4_000_000 {
            assert!(matches!(result, Err(Error::BudgetExceeded)));
            assert_eq!(stats.writes, 0);
        } else if memory == 2_000_000 {
            assert!(matches!(result, Err(Error::BudgetExceeded)));
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            assert_eq!(stats.hits, 1);
        } else {
            assert_eq!(result.unwrap()[1].as_slice().len(), 3_000_000);
            assert_eq!(stats.writes, 2);
        }
    }
}

fn verify_dense_pages(h: &Handle, data: &[u8]) {
    use hyper_lsp_core::hosted::*;
    struct Dense<'a>(&'a [u8]);
    impl HostedProvider for Dense<'_> {
        fn structure(
            &self,
            _: &Handle,
            q: &HostedQuery,
            _: &Cancellation,
        ) -> HostedResult<Declaration> {
            let start: usize = q.cursor().unwrap_or("0").parse().unwrap();
            let end = (start + q.scope().limit).min(self.0.len() / 1000);
            let range = Range {
                start: Position {
                    line: 0,
                    character: 0,
                },
                end: Position {
                    line: 0,
                    character: 4,
                },
            };
            let items = self.0[start * 1000..end * 1000]
                .as_chunks::<1000>()
                .0
                .iter()
                .map(|row| {
                    let id = u32::from_le_bytes(row[..4].try_into().unwrap());
                    Declaration {
                        symbol_id: id.to_string(),
                        parent_id: None,
                        name: "full".into(),
                        kind: "fixture".into(),
                        range,
                        selection: range,
                        signature: None,
                        parameter_types: None,
                        return_type: None,
                    }
                })
                .collect();
            Ok(Batch {
                items,
                next_cursor: (end < self.0.len() / 1000).then(|| end.to_string()),
                partial_reason: None,
            })
        }
    }
    let provider = Dense(data);
    let host = Hosted::new(h, "s", &|| 0, Some(&provider));
    let mut q = host.query(
        "0",
        Document {
            uri: X.into(),
            version: 1,
        },
        None,
        20,
    );
    for i in 0..150 {
        let page = host.structure(&q, &Cancellation::default());
        assert!(page.complete);
        assert_eq!(page.items.len(), 20);
        for (n, d) in page.items.iter().enumerate() {
            assert_eq!(d.symbol_id, (20 * i + n).to_string())
        }
        if i == 149 {
            assert!(!page.has_more())
        } else {
            q = page.next_query((i + 1).to_string()).unwrap();
        }
    }
}

// Verification-only, synthetic opaque bytes. The host replay covers real codecs.
const LANES: [(&str, &str); 3] = [
    ("java", "file:///fixture/Item.java"),
    ("web", "file:///fixture/app.ts"),
    ("rust", "file:///fixture/src/lib.rs"),
];

#[test]
fn mixed_upgrade_and_atomic_pressure() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(100_000_000));
    let c = Cancellation::default();
    for (step, versions) in [[7, 10, 9], [9, 15, 11], [9, 20, 13], [9, 24, 16]]
        .into_iter()
        .enumerate()
    {
        for warm in [false, true] {
            let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
            let counts = Arc::new([const { AtomicUsize::new(0) }; 3]);
            let ids = std::array::from_fn::<_, 3, _>(|i| Analysis {
                version: versions[i],
                ..key(LANES[i].0)
            });
            for (i, id) in ids.iter().enumerate() {
                let count = counts.clone();
                let version = id.version;
                rt.install_elastic(id.clone(), move |_, _, _, out| {
                    count[i].fetch_add(1, Ordering::Relaxed);
                    let _scratch = out.scratch((i + 1) * 1_000_000)?;
                    out.append(&version.to_le_bytes())
                })
                .unwrap();
            }
            rt.apply(&LANES.map(|(_, uri)| save(uri, "Item"))).unwrap();
            let s = rt.session("s").unwrap();
            let views: Vec<_> = ids
                .iter()
                .zip(LANES)
                .map(|(id, (_, uri))| s.view(id, uri).unwrap())
                .collect();
            if step == 0 && !warm {
                let peer = budget.reserve(98_000_000).unwrap();
                let before = budget.in_use();
                assert!(matches!(
                    s.facts_batch(&views, &c),
                    Err(Error::BudgetExceeded)
                ));
                assert_eq!(rt.cache_stats().unwrap().writes, 0);
                assert_eq!(budget.in_use(), before);
                assert_eq!(
                    counts.each_ref().map(|n| n.swap(0, Ordering::Relaxed)),
                    [1, 1, 0]
                );
                drop(peer);
            }
            let rows = s.facts_batch(&views, &c).unwrap();
            for (r, v) in rows.iter().zip(versions) {
                assert_eq!(r.as_slice(), v.to_le_bytes());
            }
            let calls = counts.each_ref().map(|n| n.load(Ordering::Relaxed));
            assert_eq!(
                calls,
                if warm {
                    [0; 3]
                } else if step < 2 {
                    [1; 3]
                } else {
                    [0, 1, 1]
                }
            );
            let stats = rt.cache_stats().unwrap();
            let writes = calls.iter().sum::<usize>() as u64;
            assert_eq!(
                (stats.writes, stats.hits, stats.last_error),
                (writes, 3 - writes, None)
            );
            drop(rows);
            drop(s);
            drop(rt);
            println!(
                "grant-matrix versions={versions:?} warm={warm} calls={calls:?} hits={} writes={writes} remaining={}",
                stats.hits,
                budget.in_use()
            );
            assert_eq!(budget.in_use(), 0);
        }
    }
}

#[test]
fn mixed_live_leases_cancel_and_revoke() {
    mixed_leases(None);
}

fn mixed_leases(sample: Option<std::time::Instant>) {
    use std::sync::mpsc;
    use std::time::Duration;
    for revoke in [false, true] {
        let dir = CacheDir::new();
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
        let (ready, events) = mpsc::channel();
        for (i, (name, _)) in LANES.iter().enumerate() {
            let ready = ready.clone();
            rt.install_elastic(key(name), move |_, _, _, out| {
                let bytes = (i + 1) * 1_000_000;
                let _scratch = out.scratch(bytes)?;
                let touched = sample.map(|_| vec![42u8; bytes]);
                std::hint::black_box(&touched);
                out.append(b"Item")?;
                let (resume, wait) = mpsc::channel();
                ready.send(resume).map_err(|_| Error::Unavailable)?;
                wait.recv_timeout(Duration::from_secs(15))
                    .map_err(|_| Error::Unavailable)?;
                drop(std::hint::black_box(touched));
                Ok(())
            })
            .unwrap();
        }
        rt.apply(&LANES.map(|(_, uri)| save(uri, "Item"))).unwrap();
        let s = rt.session("s").unwrap();
        let tokens = LANES.map(|_| Cancellation::default());
        let live = std::thread::scope(|scope| {
            let jobs = LANES
                .into_iter()
                .zip(&tokens)
                .map(|((name, uri), c)| {
                    let s = s.clone();
                    scope.spawn(move || {
                        let v = s.view(&key(name), uri)?;
                        s.facts_batch(&[v], c).map(|rows| rows.len())
                    })
                })
                .collect::<Vec<_>>();
            let gates: Vec<_> = (0..3)
                .map(|_| events.recv_timeout(Duration::from_secs(15)).unwrap())
                .collect();
            let live = budget.in_use();
            assert!(live >= 6_000_000 + 524288);
            if let Some(start) = sample {
                println!(
                    "mixed revoke={revoke} held_ms={}",
                    start.elapsed().as_millis()
                );
                std::thread::sleep(Duration::from_millis(250));
            }
            if revoke {
                rt.try_revoke().unwrap()
            } else {
                tokens[1].cancel()
            }
            for gate in gates {
                gate.send(()).unwrap()
            }
            for (i, job) in jobs.into_iter().enumerate() {
                let result = job.join().unwrap();
                if revoke {
                    assert!(result.is_err())
                } else if i == 1 {
                    assert_eq!(result, Err(Error::Cancelled))
                } else {
                    assert_eq!(result, Ok(1))
                }
            }
            live
        });
        drop(s);
        drop(rt);
        assert_eq!(budget.in_use(), 0);
        let db = rusqlite::Connection::open_with_flags(
            dir.0.join("index-v1.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let names:String=db.query_row("SELECT coalesce(group_concat(provider,','),'') FROM (SELECT provider FROM shared_facts_v1 ORDER BY provider)",[],|r|r.get(0)).unwrap();
        drop(db);
        assert_eq!(names, if revoke { "" } else { "java,rust" });
        if revoke {
            assert!(matches!(
                Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK),
                Err(Error::Denied)
            ));
            assert_eq!(budget.in_use(), 0);
        }
        println!(
            "grant-live revoked={revoke} held={live} peak={} remaining={} rows={names:?}",
            budget.peak(),
            budget.in_use()
        );
    }
}

#[test]
fn completed_streams_leave_room_for_later_batch_members() {
    let dir = CacheDir::new();
    let id = key("stream");
    let cancel = Cancellation::default();
    let inputs = [X, Y, "file:///fixture/z"];
    for warm in [false, true] {
        let budget = Arc::new(Budget::new(1_550_000));
        let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
        rt.install_elastic(id.clone(), move |uri, _, _, out| {
            assert!(!warm, "expected durable reuse");
            if uri == inputs[2] {
                let _scratch = out.scratch(350_000)?;
                out.reserve_output(200_001)?;
            }
            for _ in 0..20 {
                out.append(&[42; 10_000])?;
            }
            out.append(&[7])
        })
        .unwrap();
        rt.apply(&inputs.map(|uri| save(uri, "stream"))).unwrap();
        let s = rt.session("batch").unwrap();
        let views = inputs.map(|uri| s.view(&id, uri).unwrap());
        let rows = s.facts_batch(&views, &cancel).unwrap();
        assert_eq!(rows.len(), 3);
        for row in &rows {
            let bytes = row.as_slice();
            assert_eq!(bytes.len(), 200_001);
            assert!(bytes[..200_000].iter().all(|&b| b == 42));
            assert_eq!(bytes[200_000], 7);
        }
        let stats = rt.cache_stats().unwrap();
        assert_eq!(
            (stats.writes, stats.hits),
            if warm { (0, 3) } else { (3, 0) }
        );
        println!(
            "stream warm={warm} peak={} held={}",
            budget.peak(),
            budget.in_use()
        );
        drop(rows);
        drop(s);
        drop(rt);
        assert_eq!(budget.in_use(), 0);
    }
}

#[test]
fn warmed_joint_read_reuses_only_verified_disk_facts_and_rechecks_authority() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
    let id = key("warm");
    let calls = Arc::new(AtomicUsize::new(0));
    install(&rt, id.clone(), &calls);
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let base = budget.in_use();
    let files = Arc::new(Counted::default());
    let h = s.handle_with_files(files.clone());
    let uri = "file:///fixture/000.rs";
    let read = || h.read_with_facts("s", &id, uri, &c);
    drop(read().unwrap());
    assert_eq!(budget.in_use(), base, "a miss is not a verified disk hit");
    let first = read().unwrap();
    let weak = Arc::downgrade(&first.facts);
    drop(first);
    let hot = read().unwrap();
    assert_eq!(files.reads.load(Ordering::Relaxed), 3);
    let stats = rt.cache_stats().unwrap();
    println!(
        "HOT disk_hits={} writes={} lease={} calls={}",
        stats.hits,
        stats.writes,
        budget.in_use(),
        calls.load(Ordering::Relaxed)
    );
    assert_eq!((stats.hits, stats.writes), (1, 1));
    assert!(std::sync::Weak::ptr_eq(&weak, &Arc::downgrade(&hot.facts)));
    files.deny.store(true, Ordering::Relaxed);
    assert!(matches!(read(), Err(Error::Denied)));
    files.deny.store(false, Ordering::Relaxed);
    assert_eq!(files.reads.load(Ordering::Relaxed), 4);
    let stop = Cancellation::default();
    stop.cancel();
    assert!(matches!(
        h.read_with_facts("s", &id, uri, &stop),
        Err(Error::Cancelled)
    ));
    assert_eq!(files.reads.load(Ordering::Relaxed), 4);
    drop(hot);
    let pressure = h.reserve(2_000_000 - base).unwrap();
    assert!(weak.upgrade().is_none());
    drop(pressure);
    drop(read().unwrap());
    assert_eq!(rt.cache_stats().unwrap().hits, 2);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    rt.invalidate(&id, &[uri]).unwrap();
    assert!(matches!(read(), Err(Error::Stale)));
    let h = s.handle_with_files(files);
    drop(h.read_with_facts("s", &id, uri, &c).unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    drop(h.read_with_facts("s", &id, uri, &c).unwrap());
    assert!(budget.in_use() > base);
    rt.try_revoke().unwrap();
    assert!(h.read_with_facts("s", &id, uri, &c).is_err());
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn disk_hit_never_masks_same_length_edit_or_new_draft() {
    let dir = CacheDir::new();
    let budget = Arc::new(Budget::new(2_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &dir.0, DISK).unwrap();
    let id = key("joint");
    let calls = Arc::new(AtomicUsize::new(0));
    install(&rt, id.clone(), &calls);
    let c = Cancellation::default();
    let base = budget.in_use();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let disk = Arc::new(Source("alpha"));
    let old = a.handle_with_files(disk.clone());
    for _ in 0..2 {
        drop(old.read_with_facts("a", &id, X, &c).unwrap());
    }
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: X.into(),
            version: 2,
        },
        text: "draft".into(),
    }])
    .unwrap();
    assert!(matches!(
        old.read_with_facts("a", &id, X, &c),
        Err(Error::Stale)
    ));
    let current = a.handle_with_files(disk.clone());
    assert!(
        current
            .read_with_facts("a", &id, X, &c)
            .unwrap()
            .facts
            .as_slice()
            .ends_with(b"draft")
    );
    let clean = b.handle_with_files(disk);
    assert!(
        clean
            .read_with_facts("b", &id, X, &c)
            .unwrap()
            .facts
            .as_slice()
            .ends_with(b"alpha")
    );
    let changed = b.handle_with_files(Arc::new(Source("bravo")));
    assert!(
        changed
            .read_with_facts("b", &id, X, &c)
            .unwrap()
            .facts
            .as_slice()
            .ends_with(b"bravo")
    );
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    drop(changed.read_with_facts("b", &id, X, &c).unwrap());
    a.release(None);
    b.release(None);
    assert_eq!(budget.in_use(), base);
}

#[test]
fn idle_verified_hits_yield_to_other_worktrees_and_direct_host_reservations() {
    let first = CacheDir::new();
    let second = CacheDir::new();
    let budget = Arc::new(Budget::new(1_048_576));
    let rt = Runtime::open_cached(SCOPE, ROOT, budget.clone(), &first.0, DISK).unwrap();
    let open = || Runtime::open_cached("W1/tree2/grant2", ROOT, budget.clone(), &second.0, DISK);
    let id = key("joint");
    let calls = Arc::new(AtomicUsize::new(0));
    install(&rt, id.clone(), &calls);
    let h = rt
        .session("s")
        .unwrap()
        .handle_with_files(Arc::new(Source("alpha")));
    let read = || {
        h.read_with_facts("s", &id, X, &Cancellation::default())
            .unwrap()
    };
    let connection = rt.cache_stats().unwrap().reserved_bytes;
    assert_eq!(connection * 2, 1_048_576);
    drop(read());
    drop(read());
    assert!(budget.in_use() > connection);
    let other = open().expect("idle cache must yield to another SQLite connection");
    assert_eq!(budget.in_use(), connection * 2);
    drop(other);
    drop(read());
    let work = budget
        .reserve(connection)
        .expect("host allocation must reclaim idle facts");
    drop(work);
    let pinned = read();
    assert!(matches!(open(), Err(Error::BudgetExceeded)));
    assert!(pinned.facts.as_slice().ends_with(b"alpha"));
    drop(pinned);
    drop(open().unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    drop(h);
    drop(rt);
    assert_eq!(budget.in_use(), 0);
}
#[path = "support/ready.rs"]
mod ready;

#[test]
fn managed_layout_separates_keys_without_rewriting_existing_facts() {
    for legacy in [true, false] {
        let dir = CacheDir::new();
        let p = key("rust");
        let calls = Arc::new(AtomicUsize::new(0));
        let path = dir.0.join("index-v1.sqlite");
        for pass in 0..3 {
            let stats = {
                let rt = if (legacy && pass == 0) || (!legacy && pass == 2) {
                    dir.open()
                } else {
                    Runtime::open_managed(
                        SCOPE,
                        ROOT,
                        Arc::new(Budget::new(2_000_000)),
                        &dir.0,
                        3 << 30,
                    )
                    .unwrap()
                };
                let n = calls.clone();
                rt.install(p.clone(), 300_000, move |_, text, _| {
                    n.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![text.as_bytes()[0]; 210_000])
                })
                .unwrap();
                let text = if pass == 2 { "bravo" } else { "alpha" };
                rt.apply(&[save(X, text)]).unwrap();
                let session = rt.session("s").unwrap();
                let view = session.view(&p, X).unwrap();
                let facts = session
                    .facts_batch(&[view], &Cancellation::default())
                    .unwrap();
                assert_eq!(facts[0].as_slice(), vec![text.as_bytes()[0]; 210_000]);
                rt.cache_stats().unwrap()
            };
            assert_eq!(stats.hits, u64::from(pass == 1));
            assert_eq!(stats.writes, u64::from(pass != 1));
            let db = rusqlite::Connection::open(&path).unwrap();
            let (wr,integrity):(bool,String)=db.query_row(
                "SELECT wr,(SELECT integrity_check FROM pragma_integrity_check) FROM pragma_table_list WHERE name='shared_facts_v1'",[],
                |r|Ok((r.get(0)?,r.get(1)?))).unwrap();
            assert_eq!(wr, legacy, "must retain the initial physical layout");
            assert_eq!(integrity, "ok");
            assert!(!dir.0.join("index-v1.sqlite-journal").exists());
            println!(
                "layout legacy={legacy} pass={pass} bytes={} hits={} writes={}",
                stats.database_bytes, stats.hits, stats.writes
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn managed_secondary_index_rolls_back_with_the_rows_after_an_insert_error() {
    let dir = CacheDir::new();
    let db_path = dir.0.join("index-v1.sqlite");
    let p = key("rust");
    let open = || {
        Runtime::open_managed(
            SCOPE,
            ROOT,
            Arc::new(Budget::new(2_000_000)),
            &dir.0,
            3 << 30,
        )
        .unwrap()
    };
    drop(open());
    {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch("CREATE TRIGGER fail_second BEFORE INSERT ON shared_facts_v1
             WHEN (SELECT count(*) FROM shared_facts_v1)=1 BEGIN SELECT RAISE(ABORT,'second'); END;").unwrap();
    }
    for pass in 0..3 {
        {
            let rt = open();
            rt.install(p.clone(), 300_000, |_, text, _| {
                Ok(vec![text.as_bytes()[0]; 210_000])
            })
            .unwrap();
            rt.apply(&[save(X, "a"), save(Y, "b")]).unwrap();
            let s = rt.session("s").unwrap();
            let batch = s.facts_batch(
                &[s.view(&p, X).unwrap(), s.view(&p, Y).unwrap()],
                &Cancellation::default(),
            );
            if pass == 0 {
                assert!(batch.is_err())
            } else {
                let rows = batch.unwrap();
                assert_eq!(rows[0].as_slice(), vec![b'a'; 210_000]);
                assert_eq!(rows[1].as_slice(), vec![b'b'; 210_000]);
            }
            let stats = rt.cache_stats().unwrap();
            assert_eq!((stats.writes, stats.hits), [(0, 0), (2, 0), (0, 2)][pass]);
        }
        let db = rusqlite::Connection::open(&db_path).unwrap();
        if pass == 0 {
            db.execute_batch("DROP TRIGGER fail_second;").unwrap();
        }
        assert_eq!(
            db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM shared_facts_v1", [], |r| r
                .get::<_, usize>(0))
                .unwrap(),
            if pass == 0 { 0 } else { 2 }
        );
    }
}

#[path = "support/parallel_batch.rs"]
mod parallel_batch;

#[test]
fn cold_projection_and_payload_publish_together_without_second_extraction() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("p");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    rt.install_elastic(id.clone(), move |_, text, _, out| {
        count.fetch_add(1, Ordering::Relaxed);
        assert!(out.wants_candidate_keys());
        out.candidate_keys(&[text.to_owned()])?;
        out.append(text.as_bytes())
    })
    .unwrap();
    let session = rt.session("s").unwrap();
    let c = Cancellation::default();
    rt.apply(&[save(X, "alpha"), save(Y, "omega")]).unwrap();
    let batch = || session.facts_batch(&[session.view(&id, X)?, session.view(&id, Y)?], &c);
    batch().unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    let check = || {
        db.query_row("SELECT count(*) FROM candidate_lookup k JOIN candidate_doc d ON d.id=k.id JOIN shared_facts_v1 f USING(uri,provider) WHERE CAST(f.payload AS TEXT)=k.k",[], |r|r.get::<_,usize>(0)).unwrap_or_default()
    };
    assert_eq!(check(), 2);
    db.execute_batch("CREATE TRIGGER stop_key BEFORE INSERT ON candidate_lookup WHEN NEW.k='zeta' BEGIN SELECT RAISE(ABORT,'key failure'); END;").unwrap();
    rt.apply(&[save(X, "beta"), save(Y, "zeta")]).unwrap();
    assert!(batch().is_err());
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM shared_facts_v1 WHERE CAST(payload AS TEXT) IN ('beta','zeta')",
            [],
            |r| r.get::<_, usize>(0)
        )
        .unwrap(),
        0
    );
    db.execute_batch("DROP TRIGGER stop_key").unwrap();
    batch().unwrap();
    assert_eq!(check(), 2);
    rt.try_revoke().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM candidate_lookup", [], |r| r
            .get::<_, usize>(0))
            .unwrap(),
        0
    );
}

#[test]
fn managed_projection_admits_overflow_pages_and_expires_on_legacy_replace() {
    let dir = CacheDir::new();
    let id = key("long");
    let budget = Arc::new(Budget::new(4_000_000));
    let open = || Runtime::open_managed(SCOPE, ROOT, budget.clone(), &dir.0, 3 << 30).unwrap();
    {
        let rt = open();
        rt.install_elastic(id.clone(), |_, _, _, out| {
            let _tmp = out.scratch(200_000)?;
            out.candidate_keys(
                &(0..64)
                    .map(|i| format!("{i}{}", "x".repeat(2200)))
                    .collect::<Vec<_>>(),
            )?;
            out.append(b"x")
        })
        .unwrap();
        rt.apply(&[save(X, "one")]).unwrap();
        let s = rt.session("s").unwrap();
        s.facts_batch(&[s.view(&id, X).unwrap()], &Cancellation::default())
            .expect("disk has room for both index trees");
    }
    let count = || {
        rusqlite::Connection::open(dir.0.join("index-v1.sqlite"))
            .unwrap()
            .query_row("SELECT count(*) FROM candidate_lookup", [], |r| {
                r.get::<_, usize>(0)
            })
            .unwrap()
    };
    assert_eq!(count(), 64);
    {
        let rt = open();
        install(&rt, id.clone(), &Arc::new(AtomicUsize::new(0)));
        rt.apply(&[save(X, "two")]).unwrap();
        let s = rt.session("t").unwrap();
        assert!(read(&s, &id, X).unwrap().ends_with("two"));
        assert_eq!(rt.cache_stats().unwrap().writes, 1);
    }
    assert_eq!(count(), 0);
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn incomplete_projection_never_publishes_and_no_keys_differs_from_empty() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("p");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        match text {
            "empty" => out.candidate_keys(&[])?,
            "twice" => {
                out.candidate_keys(&[])?;
                let _ = out.candidate_keys(&[]);
            }
            "big" => {
                let _ = out.candidate_keys(&["x".repeat(2_000_001)]);
            }
            _ => {}
        }
        out.append(b"unit")
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let write = |y: &str| {
        rt.apply(&[save(X, "empty"), save(Y, y)])?;
        s.facts_batch_parallel(&[s.view(&id, X)?, s.view(&id, Y)?], &c, 2)
    };
    assert!(matches!(write("twice"), Err(Error::Invalid)));
    assert!(matches!(write("big"), Err(Error::BudgetExceeded)));
    assert_eq!(rt.cache_stats().unwrap().writes, 0);
    write("missing").unwrap();
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    assert_eq!(
        db.query_row("SELECT group_concat(uri) FROM candidate_doc", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        X
    );
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
}

#[test]
fn inline_segments_preserve_tail_and_expire_only_the_replaced_file() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("p");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into(), text.into()])?;
        out.append(b"facts")
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let paths: Vec<_> = (0..65).map(|i| format!("{ROOT}file{i}")).collect();
    for batch in paths.chunks(32) {
        rt.apply(&batch.iter().map(|u| save(u, "same")).collect::<Vec<_>>())
            .unwrap();
        let views = batch
            .iter()
            .map(|u| s.view(&id, u).unwrap())
            .collect::<Vec<_>>();
        s.facts_batch_parallel(&views, &c, 4).unwrap();
    }
    let db = rusqlite::Connection::open(dir.0.join("index-v1.sqlite")).unwrap();
    let hits = || {
        db.query_row(
            "SELECT count(*),count(DISTINCT segment) FROM candidate_lookup WHERE k='same'",
            [],
            |r| Ok((r.get::<_, usize>(0)?, r.get::<_, usize>(1)?)),
        )
        .unwrap()
    };
    assert_eq!(hits(), (65, 3));
    rt.apply(&[save(&paths[31], "changed")]).unwrap();
    s.facts_batch(&[s.view(&id, &paths[31]).unwrap()], &c)
        .unwrap();
    assert_eq!(hits(), (64, 3));
    assert_eq!(
        db.query_row(
            "SELECT uri FROM candidate_doc JOIN candidate_lookup USING(id) WHERE k='changed'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        paths[31]
    );
    assert_eq!(
        db.query_row(
            "SELECT k FROM candidate_doc JOIN candidate_lookup USING(id) WHERE uri=?",
            [&paths[64]],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "same"
    );
}

#[path = "support/candidate_scope.rs"]
mod candidate_scope;

#[path = "support/verified_projection.rs"]
mod verified_projection;

#[test]
fn foreground_lease_and_cancellation_leave_saved_epoch_retryable() {
    let dir = CacheDir::new();
    let pool = Arc::new(Budget::new(1_000_000));
    let rt = Runtime::open_cached(SCOPE, ROOT, pool.clone(), &dir.0, DISK).unwrap();
    let id = key("retry");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    rt.install(id.clone(), 300_000, move |_, text, _| {
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(text.as_bytes().to_vec())
    })
    .unwrap();
    rt.apply(&[save(X, "old"), save(Y, "new")]).unwrap();
    let s = rt.session("a").unwrap();
    let views = [s.view(&id, X).unwrap(), s.view(&id, Y).unwrap()];
    let c = Cancellation::default();
    s.facts_batch_diagnosed(&views[..1], &c, 1).unwrap();
    let saved = s.facts(&views[0], &c).unwrap();
    let foreground = pool.admit(250_000).unwrap();
    assert!(matches!(
        s.facts_batch_diagnosed(&views, &c, 1),
        Err(BatchFailure {
            stage: BatchStage::Prepare,
            error: Error::BudgetExceeded
        })
    ));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(rt.cache_stats().unwrap().writes, 1);
    drop(foreground);
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert!(matches!(
        s.facts_batch_diagnosed(&views, &cancelled, 1),
        Err(BatchFailure {
            error: Error::Cancelled,
            ..
        })
    ));
    let ready = s.facts_batch_diagnosed(&views, &c, 1).unwrap();
    assert!(Arc::ptr_eq(&saved, &ready[0]));
    assert_eq!(ready[1].as_slice(), b"new");
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(rt.cache_stats().unwrap().writes, 2);
    drop((ready, saved, s, rt));
    assert_eq!(pool.in_use(), 0);
}
