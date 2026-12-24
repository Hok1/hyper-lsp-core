#![cfg(feature = "sqlite")]
use hyper_lsp_core::{index::Index, *};
fn files(n: usize) -> Vec<Replacement> {
    (0..n)
        .map(|i| Replacement {
            uri: format!("file:///sample/{i}"),
            facts: vec![Fact::File {
                digest: "a".into(),
                complete: true,
            }],
        })
        .collect()
}
#[test]
fn atomic_replace_restart_and_lock() {
    let dir = std::env::temp_dir().join(format!("hyper-index-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Index::open(&dir, "W1").unwrap();
    let c = Cancellation::default();
    assert_eq!(db.replace(0, &files(2), &c), Ok(1));
    let reader = Index::open(&dir, "W1").unwrap();
    let old = reader.snapshot().unwrap();
    let mut remove = files(1);
    remove[0].facts.clear();
    let stop = Cancellation::default();
    stop.cancel();
    assert_eq!(db.replace(1, &remove, &stop), Err(Error::Cancelled));
    assert_eq!(db.replace(1, &remove, &c), Ok(2));
    assert_eq!(old.get("file:///sample/0").unwrap().len(), 1);
    assert_eq!(db.replace(1, &remove, &c), Err(Error::Stale));
    drop(old);
    drop(reader);
    drop(db);
    let db = Index::open(&dir, "W1").unwrap();
    let now = db.snapshot().unwrap();
    assert_eq!(now.revision, 2);
    assert!(now.get("file:///sample/0").unwrap().is_empty());
    assert!(Index::open(&dir, "W2").is_err());
    drop(now);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn corrupt_cache_is_quarantined_and_rebuilt() {
    let dir = std::env::temp_dir().join(format!("hyper-rebuild-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("index-v1.sqlite"), b"broken database").unwrap();
    let (index, rebuilt) = Index::recover(&dir, "W1").unwrap();
    assert!(rebuilt);
    assert_eq!(index.snapshot().unwrap().revision, 0);
    drop(index);
    assert_eq!(
        std::fs::read(dir.join("index-v1.sqlite.bad")).unwrap(),
        b"broken database"
    );
    std::fs::remove_dir_all(dir).unwrap()
}
#[test]
fn changed_target_invalidates_transitive_dependents_and_preserves_batch() {
    let dir = std::env::temp_dir().join(format!("hyper-deps-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Index::open(&dir, "W").unwrap();
    let c = Cancellation::default();
    let mut input = files(4);
    let point = Position {
        line: 0,
        character: 0,
    };
    for n in 1..=2 {
        let target = input[n - 1].uri.clone();
        let source = input[n].uri.clone();
        input[n].facts.push(Fact::Edge {
            source,
            target,
            relation: "import".into(),
            range: Range {
                start: point,
                end: point,
            },
        });
    }
    db.replace(0, &input, &c).unwrap();
    drop(db);
    let mut db = Index::open(&dir, "W").unwrap();
    db.replace(1, &input[..1], &c).unwrap();
    let read = db.snapshot().unwrap();
    assert!(read.get(&input[1].uri).unwrap().is_empty());
    assert!(read.get(&input[2].uri).unwrap().is_empty());
    assert_eq!(read.get(&input[3].uri).unwrap().len(), 1);
    drop(read);
    db.replace(2, &input, &c).unwrap();
    assert_eq!(db.snapshot().unwrap().get(&input[2].uri).unwrap().len(), 2);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap()
}
#[test]
fn indexed_host_publishes_only_committed_revisions() {
    let dir = std::env::temp_dir().join(format!("hyper-bound-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let db = Index::open(&dir, "W").unwrap();
    let row = files(1);
    let uri = &row[0].uri;
    let host = MemoryHost::indexed(
        "file:///sample/",
        4096,
        [(uri.clone(), "initial".into())].into(),
        db,
    )
    .unwrap();
    let rx = host.subscribe().unwrap();
    assert_eq!(host.submit(0, &row, &Cancellation::default()), Ok(1));
    assert_eq!(rx.recv().unwrap().revision, 1);
    let locker = rusqlite::Connection::open(dir.join("index-v1.sqlite")).unwrap();
    locker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let edit = Change::Saved {
        uri: uri.clone(),
        text: "next".into(),
    };
    assert!(host.apply(std::slice::from_ref(&edit)).is_err());
    assert_eq!(&*host.read("s", uri).unwrap().text, "initial");
    assert!(rx.try_recv().is_err());
    locker.execute_batch("ROLLBACK").unwrap();
    drop(locker);
    assert_eq!(host.apply(&[edit]).unwrap().revision, 2);
    assert_eq!(host.revision(), 2);
    assert!(
        host.submit(
            2,
            &[Replacement {
                uri: "file:///other/a".into(),
                facts: vec![]
            }],
            &Cancellation::default()
        )
        .is_err()
    );
    drop(host);
    let db = Index::open(&dir, "W").unwrap();
    assert!(db.snapshot().unwrap().get(uri).unwrap().is_empty());
    drop(db);
    std::fs::remove_dir_all(dir).unwrap()
}
#[test]
fn cache_pressure_reclaims_only_inactive_derived_data() {
    use hyper_lsp_core::index::trim_caches;
    let dir = std::env::temp_dir().join(format!("hyper-quota-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let a = dir.join("a");
    let b = dir.join("b");
    let mut active = Index::open(&a, "a").unwrap();
    let other = Index::open(&b, "b").unwrap();
    std::fs::write(b.join("keep.txt"), "user").unwrap();
    let dirs = [a.clone(), b.clone()];
    assert_eq!(trim_caches(&dirs, 0), Err(Error::BudgetExceeded));
    drop(other);
    assert_eq!(trim_caches(&dirs, 0), Err(Error::BudgetExceeded));
    assert!(a.join("index-v1.sqlite").exists() && !b.join("index-v1.sqlite").exists());
    assert!(b.join("keep.txt").exists());
    active.limit_bytes(65536).unwrap();
    assert_eq!(
        active.replace(0, &files(10000), &Cancellation::default()),
        Err(Error::BudgetExceeded)
    );
    assert_eq!(active.snapshot().unwrap().revision, 0);
    drop(active);
    assert_eq!(trim_caches(&dirs, 0), Ok(0));
    std::fs::remove_dir_all(dir).unwrap()
}
#[test]
fn unknown_schema_is_never_evicted_or_rewritten() {
    let dir = std::env::temp_dir().join(format!("hyper-newer-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("index-v1.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA user_version=99").unwrap();
    drop(db);
    let original = std::fs::read(&path).unwrap();
    assert!(matches!(Index::open(&dir, "W"), Err(Error::Invalid)));
    let _ = hyper_lsp_core::index::trim_caches(std::slice::from_ref(&dir), 0);
    assert_eq!(std::fs::read(path).unwrap(), original);
    std::fs::remove_dir_all(dir).unwrap()
}
