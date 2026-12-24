use hyper_lsp_core::*;
const U: &str = "file:///fixture/Caller.java";
fn edit(session: &str, version: i64, text: &str) -> Change {
    Change::Edit {
        session: session.into(),
        document: Document {
            uri: U.into(),
            version,
        },
        text: text.into(),
    }
}
#[test]
fn overlays_survive_disk_changes_and_close_independently() {
    let (p, h) = conformance::fixture_host();
    let before = h.read("S1", U).unwrap();
    p.apply(&h, &[edit("S1", 2, "local"), edit("S2", 2, "other")])
        .unwrap();
    assert!(p.apply(&h, &[edit("S1", 1, "old")]).is_err());
    assert!(p.apply(&h, &[edit("S1", 2, "conflict")]).is_err());
    let mut r: Request =
        serde_json::from_value(
            serde_json::from_str::<serde_json::Value>(include_str!("../docs/fixtures.json"))
                .unwrap()["request"]
                .clone(),
        )
        .unwrap();
    assert_eq!(
        collect(&p, &h, &r, &Cancellation::default()).status,
        Status::Stale
    );
    r.document.as_mut().unwrap().version = 2;
    assert!(
        collect(&p, &h, &r, &Cancellation::default())
            .items
            .is_empty()
    );
    assert_eq!(
        p.apply(
            &h,
            &[Change::Saved {
                uri: U.into(),
                text: "saved".into()
            }]
        )
        .unwrap()
        .revision,
        8
    );
    assert_eq!(&*h.read("S1", U).unwrap().text, "local");
    p.release(&h, Some("S1"), "close");
    assert_eq!(&*h.read("S1", U).unwrap().text, "saved");
    assert_eq!(&*h.read("S2", U).unwrap().text, "other");
    assert!(before.text.starts_with("class Caller"));
}
#[test]
fn scoped_attach_and_events() {
    let (p, h) = conformance::fixture_host();
    assert_eq!(p.describe().operations, [Operation::Definition]);
    let other = p.attach("W1", serde_json::Value::Null, 1024).unwrap();
    let events = h.subscribe().unwrap();
    for uri in [
        "file:///fixture/../x",
        "file:///fixture/%2e%2e/x",
        "file:///fixture2/x",
        "file:///fixture/a%2Fb",
    ] {
        assert_eq!(h.read("S", uri).unwrap_err(), Error::Denied);
    }
    let new = "file:///fixture/A%20B.java";
    let rename = Change::Renamed {
        old: U.into(),
        uri: new.into(),
    };
    p.apply(&h, &[rename.clone(), rename]).unwrap();
    assert_eq!(events.recv().unwrap().revision, 8);
    assert!(other.read("S", new).is_ok());
    assert!(!other.list().contains(&U.to_string()));
    p.apply(&h, &[Change::Deleted { uri: new.into() }]).unwrap();
    assert!(other.read("S", new).is_err());
    assert!(p.attach("W2", serde_json::Value::Null, 1024).is_err());
}
#[test]
fn leases_are_shared_and_reclaimed() {
    let (p, h) = conformance::fixture_host();
    let second = p.attach("W1", serde_json::Value::Null, 1024).unwrap();
    let lease = h.reserve(1024).unwrap();
    assert!(second.reserve(1).is_err());
    drop(lease);
    assert!(second.reserve(1024).is_ok());
    assert!(h.read_dependency("file:///sdk/other").is_err());
    assert!(h.submit(7, &[], &Cancellation::default()).is_err());
}
#[test]
fn dependency_grants_are_read_only_and_not_discoverable() {
    let uri = "file:///sdk/library";
    let host = MemoryHost::new("file:///C:/work%20tree/", 4096, 0, Default::default())
        .with_dependencies([(uri.to_owned(), "sdk".into())].into());
    assert_eq!(&*host.read_dependency(uri).unwrap(), "sdk");
    assert!(host.list().is_empty() && host.read("S", uri).is_err());
    assert!(
        host.apply(&[Change::Saved {
            uri: uri.into(),
            text: "attempt".into()
        }])
        .is_err()
    );
    assert!(
        host.apply(&[Change::Saved {
            uri: "file:///C:/work%20tree/a.rs".into(),
            text: "ok".into()
        }])
        .is_ok()
    );
}
#[test]
fn releasing_one_attachment_preserves_another_session() {
    let (p, h) = conformance::fixture_host();
    let second = p.attach("W1", serde_json::Value::Null, 1024).unwrap();
    p.apply(&second, &[edit("S2", 2, "keep")]).unwrap();
    p.release(&h, None, "detach");
    assert_eq!(&*second.read("S2", U).unwrap().text, "keep");
    p.release(&second, None, "detach");
    let fresh = p.attach("W1", serde_json::Value::Null, 1024).unwrap();
    assert!(
        fresh
            .read("S2", U)
            .unwrap()
            .text
            .starts_with("class Caller")
    );
}
#[test]
#[cfg(feature = "disk")]
fn scoped_disk_reads_reject_traversal_and_links() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("hyper-root-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let root = dir.join("root");
    fs::create_dir(&root).unwrap();
    fs::write(dir.join("private"), "secret").unwrap();
    fs::write(root.join("safe file"), "safe").unwrap();
    let scope = ReadRoot::open(&root).unwrap();
    assert_eq!(&*scope.read("safe file", 4).unwrap(), "safe");
    assert_eq!(scope.read("safe file", 3), Err(Error::BudgetExceeded));
    assert!(scope.read("../private", 32).is_err());
    assert!(scope.read(dir.join("private"), 32).is_err());
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dir, root.join("link")).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .current_dir(&root)
            .args(["/d", "/c", "mklink", "/J", "link", ".."])
            .status()
            .unwrap();
        assert!(status.success());
    }
    assert!(scope.read("link/private", 32).is_err());
    drop(scope);
    #[cfg(windows)]
    fs::remove_dir(root.join("link")).unwrap();
    fs::remove_dir_all(dir).unwrap();
}
#[cfg(feature = "disk")]
#[test]
fn metadata_reconciliation_detects_lost_events_and_renames() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("hyper-scan-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("file"), "v1").unwrap();
    fs::write(dir.join("sub/a"), "a").unwrap();
    let root = ReadRoot::open(&dir).unwrap();
    let c = Cancellation::default();
    let before = root.scan(10, &c).unwrap();
    assert_eq!(before.len(), 2);
    assert!(root.scan(1, &c).is_err());
    assert!(before.changes(&root.scan(10, &c).unwrap()).is_empty());
    fs::rename(dir.join("sub/a"), dir.join("b")).unwrap();
    fs::write(dir.join("file"), "longer").unwrap();
    let after = root.scan(10, &c).unwrap();
    assert_eq!(
        before.changes(&after),
        ["b", "file", "sub/a"].map(std::path::PathBuf::from)
    );
    c.cancel();
    assert!(root.scan(10, &c).is_err());
    drop(root);
    fs::remove_dir_all(dir).unwrap()
}
