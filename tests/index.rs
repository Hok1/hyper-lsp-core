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
#[test]
fn symbol_search_pages_by_snapshot_and_keeps_overloads() {
    let dir = std::env::temp_dir().join(format!("hyper-symbols-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Index::open(&dir, "W1").unwrap();
    let target = conformance::fixture_host().0.targets.remove(0);
    let facts = ["runner", "run", "run"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let mut item = target.clone();
            item.name = name.into();
            item.symbol_id = Some(format!("W1:m:A.{name}({i})"));
            Fact::Symbol {
                item,
                qualified_name: format!("A.{name}"),
                module: "m".into(),
                signature: i.to_string(),
            }
        })
        .collect();
    let c = Cancellation::default();
    db.replace(
        0,
        &[Replacement {
            uri: target.uri,
            facts,
        }],
        &c,
    )
    .unwrap();
    let snap = db.snapshot().unwrap();
    let mut req:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"a","workspaceId":"W1","sessionId":"s","operation":"workspaceSymbol","query":"Run","revision":1,"limit":2})).unwrap();
    let first = snap.symbols(&req, &c).unwrap();
    assert_eq!(first.items.len(), 2);
    assert!(first.items.iter().all(|i| i.name == "run"));
    assert_ne!(first.items[0].symbol_id, first.items[1].symbol_id);
    req.cursor = first.next_cursor;
    req.request_id = "b".into();
    let last = snap.symbols(&req, &c).unwrap();
    assert_eq!(last.items[0].name, "runner");
    assert!(last.next_cursor.is_none());
    req.session_id = "other".into();
    assert_eq!(snap.symbols(&req, &c), Err(Error::Stale));
    drop(snap);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn non_ascii_symbol_recall_and_replacement_after_restart() {
    let dir = std::env::temp_dir().join(format!("hyper-utf-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Index::open(&dir, "W1").unwrap();
    let mut item = conformance::fixture_host().0.targets.remove(0);
    item.name = "Öffnen".into();
    let uri = item.uri.clone();
    let symbol = Fact::Symbol {
        item,
        qualified_name: "A.Öffnen".into(),
        module: "m".into(),
        signature: "()".into(),
    };
    let c = Cancellation::default();
    db.replace(
        0,
        &[Replacement {
            uri: uri.clone(),
            facts: vec![symbol.clone(), symbol],
        }],
        &c,
    )
    .unwrap();
    drop(db);
    let mut db = Index::open(&dir, "W1").unwrap();
    let mut req:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"a","workspaceId":"W1","sessionId":"s","operation":"workspaceSymbol","query":"öff","revision":1})).unwrap();
    assert_eq!(
        db.snapshot()
            .unwrap()
            .symbols(&req, &c)
            .unwrap()
            .items
            .len(),
        1
    );
    db.replace(1, &[Replacement { uri, facts: vec![] }], &c)
        .unwrap();
    req.revision = 2;
    assert!(
        db.snapshot()
            .unwrap()
            .symbols(&req, &c)
            .unwrap()
            .items
            .is_empty()
    );
    drop(db);
    std::fs::remove_dir_all(dir).unwrap()
}
#[test]
fn overloads_without_provider_ids_keep_distinct_semantic_identities() {
    let dir = std::env::temp_dir().join(format!("hyper-identity-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Index::open(&dir, "W1").unwrap();
    let item = conformance::fixture_host().0.targets.remove(0);
    let symbols = ["(int)", "(long)"].map(|s| Fact::Symbol {
        item: item.clone(),
        qualified_name: "A.run".into(),
        module: "m".into(),
        signature: s.into(),
    });
    let c = Cancellation::default();
    db.replace(
        0,
        &[Replacement {
            uri: item.uri.clone(),
            facts: symbols.into(),
        }],
        &c,
    )
    .unwrap();
    let req:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"a","workspaceId":"W1","sessionId":"s","operation":"workspaceSymbol","query":"run","revision":1})).unwrap();
    let page = db.snapshot().unwrap().symbols(&req, &c).unwrap();
    assert_eq!(page.items.len(), 2);
    assert_ne!(page.items[0].symbol_id, page.items[1].symbol_id);
    assert!(page.direct(&req).is_none());
    drop(db);
    std::fs::remove_dir_all(dir).unwrap()
}
#[test]
fn incomplete_file_prevents_certain_absence() {
    let dir = std::env::temp_dir().join(format!("hyper-partial-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Index::open(&dir, "W1").unwrap();
    let c = Cancellation::default();
    let row = Replacement {
        uri: "file:///sample/0".into(),
        facts: vec![Fact::File {
            digest: "broken".into(),
            complete: false,
        }],
    };
    db.replace(0, &[row], &c).unwrap();
    let req:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"a","workspaceId":"W1","sessionId":"s","operation":"workspaceSymbol","query":"missing","revision":1})).unwrap();
    let page = db.snapshot().unwrap().symbols(&req, &c).unwrap();
    assert_eq!(page.status, Status::Partial);
    assert!(!page.complete && page.reason.is_some());
    drop(db);
    std::fs::remove_dir_all(dir).unwrap()
}
#[test]
fn bound_queries_suppress_shadowed_disk_symbols_for_only_the_editing_session() {
    let dir = std::env::temp_dir().join(format!("hyper-bound-search-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let db = Index::open(&dir, "W1").unwrap();
    let item = conformance::fixture_host().0.targets.remove(0);
    let uri = item.uri.clone();
    let host = MemoryHost::indexed(
        "file:///fixture/",
        4096,
        [(uri.clone(), "saved".into())].into(),
        db,
    )
    .unwrap();
    let row = Replacement {
        uri: uri.clone(),
        facts: vec![Fact::Symbol {
            item,
            module: "m".into(),
            qualified_name: "Api.run".into(),
            signature: "()".into(),
        }],
    };
    let c = Cancellation::default();
    host.submit(0, &[row], &c).unwrap();
    host.apply(&[Change::Edit {
        session: "S1".into(),
        document: Document {
            uri: uri.clone(),
            version: 2,
        },
        text: "renamed".into(),
    }])
    .unwrap();
    let mut req:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"a","workspaceId":"W1","sessionId":"S1","operation":"workspaceSymbol","query":"run","revision":1})).unwrap();
    let page = host.workspace_symbols(&req, &c).unwrap();
    assert!(page.items.is_empty());
    assert_eq!(page.status, Status::Partial);
    req.session_id = "S2".into();
    assert!(
        host.workspace_symbols(&req, &c)
            .unwrap()
            .direct(&req)
            .is_some()
    );
    host.apply(&[Change::Saved {
        uri,
        text: "renamed".into(),
    }])
    .unwrap();
    req.revision = 2;
    assert_eq!(
        host.workspace_symbols(&req, &c).unwrap().status,
        Status::Partial
    );
    drop(host);
    std::fs::remove_dir_all(dir).unwrap()
}

#[test]
fn global_quota_counts_protected_files_but_reclaims_other_idle_worktrees() {
    use hyper_lsp_core::index::trim_caches;
    let root = std::env::temp_dir().join(format!("hyper-aggregate-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let foreign = root.join("foreign");
    let active = root.join("active");
    let idle = root.join("idle");
    let orphan = root.join("orphan");
    std::fs::create_dir(&foreign).unwrap();
    std::fs::create_dir(&orphan).unwrap();
    for dir in [&foreign, &orphan] {
        std::fs::write(dir.join(".hyper-v1.lock"), b"").unwrap();
    }
    let db = foreign.join("index-v1.sqlite");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("PRAGMA user_version=99")
        .unwrap();
    let unknown = std::fs::read(&db).unwrap();
    let isolated = orphan.join("index-v1.sqlite-journal");
    std::fs::write(&isolated, b"no verified owner").unwrap();
    let live = Index::open(&active, "a").unwrap();
    drop(Index::open(&idle, "b").unwrap());
    let quarantined = idle.join("index-v1.sqlite.bad");
    std::fs::write(&quarantined, b"quarantine").unwrap();
    let dirs = [foreign, active.clone(), idle.clone(), orphan, idle.clone()];
    assert_eq!(trim_caches(&dirs, 0), Err(Error::BudgetExceeded));
    for suffix in ["", "-wal", "-shm", "-journal"] {
        assert!(
            !idle.join(format!("index-v1.sqlite{suffix}")).exists(),
            "leftover {suffix}"
        );
    }
    assert!(active.join("index-v1.sqlite").exists());
    assert_eq!(std::fs::read(&db).unwrap(), unknown);
    assert_eq!(std::fs::read(&isolated).unwrap(), b"no verified owner");
    assert_eq!(std::fs::read(&quarantined).unwrap(), b"quarantine");
    drop(live);
    let protected = (unknown.len() + b"no verified owner".len() + b"quarantine".len()) as u64;
    let remaining = trim_caches(&dirs, protected);
    println!(
        "aggregate fixture unknown={} protected={protected} remaining={remaining:?}",
        unknown.len()
    );
    assert_eq!(remaining, Ok(protected));
    assert!(!active.join("index-v1.sqlite").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn indexed_cursor_cannot_skip_restored_symbols_after_overlay_close() {
    let dir = std::env::temp_dir().join(format!("hyper-overlay-cursor-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = Index::open(&dir, "W1").unwrap();
    let item = conformance::fixture_host().0.targets.remove(0);
    let uri = item.uri.clone();
    let facts = ["run", "runner"].map(|name| Fact::Symbol {
        item: Item {
            name: name.into(),
            ..item.clone()
        },
        module: "m".into(),
        qualified_name: format!("Api.{name}"),
        signature: "()".into(),
    });
    let c = Cancellation::default();
    db.replace(
        0,
        &[Replacement {
            uri: uri.clone(),
            facts: facts.into(),
        }],
        &c,
    )
    .unwrap();
    let host = MemoryHost::indexed(
        "file:///fixture/",
        4096,
        [(uri.clone(), "saved".into())].into(),
        db,
    )
    .unwrap();
    let mut r: Request = serde_json::from_value(serde_json::json!({
        "contract":"H1","requestId":"first","workspaceId":"W1","sessionId":"A",
        "operation":"workspaceSymbol","query":"run","revision":1,"limit":1
    }))
    .unwrap();
    let mut peer = r.clone();
    peer.session_id = "B".into();
    peer.cursor = host.workspace_symbols(&peer, &c).unwrap().next_cursor;
    assert!(peer.cursor.is_some());
    host.apply(&[Change::Edit {
        session: "A".into(),
        document: Document {
            uri: uri.clone(),
            version: 2,
        },
        text: "private".into(),
    }])
    .unwrap();
    let first = host.workspace_symbols(&r, &c).unwrap();
    assert_eq!(first.status, Status::Partial);
    assert!(first.items.is_empty() && first.next_cursor.is_some());
    r.cursor = first.next_cursor;
    r.request_id = "next".into();
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(
        host.workspace_symbols(&r, &cancelled),
        Err(Error::Cancelled)
    );
    let mut changed = r.clone();
    changed.query = Some("runner".into());
    assert_eq!(host.workspace_symbols(&changed, &c), Err(Error::Stale));
    changed = r.clone();
    changed.session_id = "B".into();
    assert_eq!(host.workspace_symbols(&changed, &c), Err(Error::Stale));
    assert!(
        host.apply(&[Change::Edit {
            session: "A".into(),
            document: Document {
                uri: uri.clone(),
                version: 1
            },
            text: "late".into(),
        }])
        .is_err()
    );
    assert_eq!(
        host.workspace_symbols(&r, &c).unwrap().status,
        Status::Partial
    );
    host.apply(&[Change::Close {
        session: "A".into(),
        uri,
    }])
    .unwrap();
    assert!(matches!(host.workspace_symbols(&r, &c), Err(Error::Stale)));
    assert_eq!(
        host.workspace_symbols(&peer, &c).unwrap().items[0].name,
        "runner"
    );
    r.cursor = None;
    let fresh = host.workspace_symbols(&r, &c).unwrap();
    assert_eq!(fresh.items[0].name, "run");
    host.release(Some("A"));
    let new_session = host.workspace_symbols(&r, &c).unwrap();
    r.cursor = fresh.next_cursor;
    assert_eq!(host.workspace_symbols(&r, &c), Err(Error::Stale));
    r.cursor = new_session.next_cursor;
    assert_eq!(
        host.workspace_symbols(&r, &c).unwrap().items[0].name,
        "runner"
    );
    drop(host);
    std::fs::remove_dir_all(dir).unwrap();
}
