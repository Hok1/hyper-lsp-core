//! Standalone probe compiled against the pinned remote package.
use hyper_lsp_core::*;
use std::{collections::BTreeMap, sync::Arc, time::Instant};
fn uri(id: usize) -> String {
    format!("file:///generated/unit-{id}.rs")
}
fn main() {
    let (p, h) = conformance::fixture_host();
    conformance::check_definition(&p, &h).unwrap();
    let files: BTreeMap<_, Arc<str>> = (0..10000).map(|i| (uri(i), "initial".into())).collect();
    let a = MemoryHost::new("file:///generated/", 1_000_000, 0, files.clone());
    let b = MemoryHost::new("file:///generated/", 1_000_000, 0, files);
    let events = a.subscribe().unwrap();
    for i in 0..30 {
        a.apply(&[Change::Edit {
            session: "S1".into(),
            document: Document {
                uri: uri(i),
                version: 2,
            },
            text: "draft".into(),
        }])
        .unwrap();
    }
    let mut changes = Vec::new();
    for i in 0..10000 {
        let change = match i % 4 {
            0 => Change::Saved {
                uri: uri(i),
                text: "saved".into(),
            },
            1 => Change::Deleted { uri: uri(i) },
            2 => Change::Renamed {
                old: uri(i),
                uri: uri(i + 10000),
            },
            _ => Change::Saved {
                uri: uri(i),
                text: "initial".into(),
            },
        };
        changes.extend([change.clone(), change])
    }
    let start = Instant::now();
    assert_eq!(a.apply(&changes).unwrap().revision, 1);
    let bulk = start.elapsed().as_micros();
    assert_eq!(a.apply(&changes).unwrap().revision, 1);
    assert_eq!(events.try_recv().unwrap().revision, 1);
    assert!(events.try_recv().is_err());
    for i in 0..10000 {
        assert_eq!(&*b.read("S1", &uri(i)).unwrap().text, "initial");
        if i < 30 {
            assert_eq!(&*a.read("S1", &uri(i)).unwrap().text, "draft")
        }
        match i % 4 {
            0 => assert_eq!(&*a.read("S2", &uri(i)).unwrap().text, "saved"),
            1 => assert!(a.read("S2", &uri(i)).is_err()),
            2 => {
                assert!(a.read("S2", &uri(i)).is_err());
                assert_eq!(&*a.read("S2", &uri(i + 10000)).unwrap().text, "initial")
            }
            _ => assert_eq!(&*a.read("S2", &uri(i)).unwrap().text, "initial"),
        }
    }
    for i in 0..70 {
        a.apply(&[Change::Saved {
            uri: uri(0),
            text: i.to_string().into(),
        }])
        .unwrap();
    }
    while events.try_recv().is_ok() {}
    assert!(matches!(
        events.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    let fresh = a.subscribe().unwrap();
    let rescan = Change::Rescan {
        files: (0..10000).map(|i| (uri(i), "verified".into())).collect(),
    };
    let start = Instant::now();
    a.apply(&[rescan]).unwrap();
    let recover = start.elapsed().as_micros();
    assert_eq!(fresh.try_recv().unwrap().revision, 72);
    assert_eq!(a.list().len(), 10000);
    a.release(Some("S1"));
    for i in 0..30 {
        assert_eq!(&*a.read("S1", &uri(i)).unwrap().text, "verified")
    }
    println!(
        "{{\"paths\":10000,\"events\":20000,\"drafts\":30,\"bulkUs\":{bulk},\"recoveryUs\":{recover},\"revision\":72}}"
    );
}
