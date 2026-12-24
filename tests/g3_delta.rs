#![cfg(feature = "sqlite")]
//! Desktop integration probe against the pinned public API. No language semantics.
use hyper_lsp_core::{index::Index, *};
use std::{fs, sync::Arc};

const A: &str = "file:///fixture/Probe9996.java";
const B: &str = "file:///fixture/B.java";
const C: &str = "file:///fixture/New.java";

// Synthetic, pre-extracted facts. The tiny fixture has one ASCII identifier per file.
fn row(uri: &str, text: &str) -> Replacement {
    let name = text.trim();
    let mut item = conformance::fixture_host().0.targets.remove(0);
    item.uri = uri.into();
    item.name = name.into();
    item.range = Range {
        start: position(text, text.find(name).unwrap()).unwrap(),
        end: position(text, text.len()).unwrap(),
    };
    Replacement {
        uri: uri.into(),
        facts: vec![
            Fact::File {
                digest: format!("fixture-{text}"),
                complete: true,
            },
            Fact::Symbol {
                item,
                qualified_name: format!("{uri}#{name}"),
                module: "demo".into(),
                signature: "()".into(),
            },
        ],
    }
}

#[test]
fn desktop_symbol_delta_without_directory_scan() {
    let dir = std::env::temp_dir().join(format!("hyper-g3-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let db = Index::open(&dir, "W1").unwrap();
    let base = [
        (A.into(), Arc::from("ObsidianSentinel")),
        (B.into(), Arc::from("ObsidianTwo")),
    ]
    .into();
    let host = MemoryHost::indexed("file:///fixture/", 4096, base, db).unwrap();
    let c = Cancellation::default();
    let rev = host
        .submit(0, &[row(A, "ObsidianSentinel"), row(B, "ObsidianTwo")], &c)
        .unwrap();
    let mut r: Request = serde_json::from_value(serde_json::json!({
        "contract":"H1","workspaceId":"W1","sessionId":"S1","revision":rev,
        "operation":"workspaceSymbol","requestId":"1","query":"Obsidian","limit":1
    }))
    .unwrap();
    let first = host.workspace_symbols(&r, &c).unwrap();
    assert_eq!(first.items[0].uri, A);
    r.cursor = Some(first.next_cursor.unwrap());
    r.request_id = "2".into();
    assert_eq!(host.workspace_symbols(&r, &c).unwrap().items[0].uri, B);
    let saved = host
        .apply(&[Change::Saved {
            uri: A.into(),
            text: "\nObsidianSentinel".into(),
        }])
        .unwrap();
    assert_eq!(host.workspace_symbols(&r, &c), Err(Error::Stale));
    r.revision = saved.revision;
    r.request_id = "3".into();
    assert_eq!(host.workspace_symbols(&r, &c), Err(Error::Stale));
    r.cursor = None;
    r.request_id = "4".into();
    let pending = host.workspace_symbols(&r, &c).unwrap();
    assert_eq!(pending.status, Status::Partial);
    assert_eq!(pending.items[0].uri, B);
    assert_eq!(host.submit(rev, &[row(A, "old")], &c), Err(Error::Stale));
    r.revision = host
        .submit(saved.revision, &[row(A, "\nObsidianSentinel")], &c)
        .unwrap();
    r.request_id = "5".into();
    let updated = host.workspace_symbols(&r, &c).unwrap();
    assert_eq!(updated.items[0].range.start.line, 1);
    assert!(updated.complete);
    host.apply(&[Change::Edit {
        session: "S1".into(),
        document: Document {
            uri: A.into(),
            version: 2,
        },
        text: "draft".into(),
    }])
    .unwrap();
    r.request_id = "6".into();
    let masked = host.workspace_symbols(&r, &c).unwrap();
    assert!(masked.items.is_empty() && masked.next_cursor.is_some());
    assert_eq!(masked.status, Status::Partial);
    r.session_id = "S2".into();
    r.request_id = "7".into();
    assert_eq!(host.workspace_symbols(&r, &c).unwrap().items[0].uri, A);
    let batch = host
        .apply(&[
            Change::Deleted { uri: B.into() },
            Change::Saved {
                uri: C.into(),
                text: "ObsidianThree".into(),
            },
        ])
        .unwrap();
    r.revision = host
        .submit(batch.revision, &[row(C, "ObsidianThree")], &c)
        .unwrap();
    r.limit = Some(50);
    r.request_id = "8".into();
    let page = host.workspace_symbols(&r, &c).unwrap();
    assert_eq!(
        page.items
            .iter()
            .map(|i| i.uri.as_str())
            .collect::<Vec<_>>(),
        [A, C]
    );
    drop(host);
    assert!(matches!(Index::open(&dir, "W2"), Err(Error::Denied)));
    let reopened = Index::open(&dir, "W1").unwrap();
    let view = reopened.snapshot().unwrap();
    assert!(view.get(B).unwrap().is_empty());
    r.request_id = "9".into();
    assert_eq!(view.symbols(&r, &c).unwrap().items, page.items);
    drop(view);
    drop(reopened);
    fs::remove_dir_all(dir).unwrap();
}
