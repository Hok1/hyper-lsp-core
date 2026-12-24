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
