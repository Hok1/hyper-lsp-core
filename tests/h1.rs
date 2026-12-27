use hyper_lsp_core::*;
use serde_json::{Value, json};
fn fixture() -> Value {
    serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap()
}
#[test]
fn definition_matches_h1() {
    let f = fixture();
    let req: Request = serde_json::from_value(f["request"].clone()).unwrap();
    let (provider, h) = conformance::fixture_host();
    let page = collect(&provider, &h, &req, &Cancellation::default());
    assert_eq!(serde_json::to_value(page).unwrap(), f["response"]);
}
fn request() -> Request {
    serde_json::from_value(fixture()["request"].clone()).unwrap()
}
#[test]
fn invalidated_requests_never_publish_targets() {
    let (p, h) = conformance::fixture_host();
    let c = Cancellation::default();
    let mut r = request();
    for (key, val, status) in [
        ("revision", json!(6), Status::Stale),
        ("workspaceId", json!("W2"), Status::Error),
        ("operation", json!("future"), Status::Unsupported),
        ("limit", json!(201), Status::Error),
    ] {
        let mut v = fixture()["request"].clone();
        v[key] = val;
        let page = collect(&p, &h, &serde_json::from_value(v).unwrap(), &c);
        assert_eq!((page.status, page.items), (status, vec![]));
    }
    r.position = None;
    assert_eq!(collect(&p, &h, &r, &c).status, Status::Error);
    c.cancel();
    assert_eq!(collect(&p, &h, &request(), &c).status, Status::Cancelled);
}
#[test]
fn overloads_survive_dedup_and_cursor_is_scoped() {
    let (mut p, h) = conformance::fixture_host();
    let c = Cancellation::default();
    let mut r = request();
    assert!(collect(&p, &h, &r, &c).direct(&r).is_some());
    let mut a = p.targets[0].clone();
    a.confidence = Confidence::Inferred;
    a.symbol_id = Some("W1:m:A.run(int)".into());
    let mut b = a.clone();
    b.symbol_id = Some("W1:m:A.run(long)".into());
    p.targets = vec![b.clone(), a.clone(), a.clone()];
    r.limit = Some(1);
    let first = collect(&p, &h, &r, &c);
    assert_eq!(first.items, [a]);
    assert!(first.direct(&r).is_none());
    r.cursor = first.next_cursor;
    r.request_id = "r2".into();
    let last = collect(&p, &h, &r, &c);
    assert_eq!(last.items, [b]);
    assert!(last.next_cursor.is_none() && last.direct(&r).is_none());
    r.session_id = "S2".into();
    assert_eq!(collect(&p, &h, &r, &c).status, Status::Stale);
}
#[test]
fn utf16_fixture_ranges_select_identifiers() {
    let f = fixture();
    for (key, file, expected) in [
        ("utf16", "unicode.ts", "openFile"),
        ("expectedImplementation", "Service.java", "run"),
    ] {
        let text = f["documents"][file].as_str().unwrap();
        let range: Range = serde_json::from_value(f[key]["range"].clone()).unwrap();
        assert_eq!(
            &text[byte_offset(text, range.start).unwrap()..byte_offset(text, range.end).unwrap()],
            expected
        );
    }
    let s = "中🚀\r\n\r\nx";
    assert_eq!(
        position(s, 7).unwrap(),
        Position {
            line: 0,
            character: 3
        }
    );
    assert_eq!(
        position(s, 9).unwrap(),
        Position {
            line: 1,
            character: 0
        }
    );
    assert!(
        byte_offset(
            s,
            Position {
                line: 0,
                character: 2
            }
        )
        .is_err()
    );
    assert_eq!(
        byte_offset(
            s,
            Position {
                line: 2,
                character: 1
            }
        )
        .unwrap(),
        12
    );
}
#[test]
fn route_facts_preserve_paths_and_scope() {
    let f = fixture();
    let routes: Vec<Route> = serde_json::from_value(f["routes"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&routes).unwrap(), f["routes"]);
    for case in f["cases"].as_array().unwrap().iter().take(4) {
        let mut call = routes[1].clone();
        let mut fields = case[0].as_str().unwrap().rsplit(' ');
        call.path = fields.next().unwrap().into();
        call.method = fields.next().unwrap().into();
        if let Some(root) = fields.next() {
            call.workspace_id = root.into()
        }
        assert_eq!(routes[0].compatible(&call), case[1] == "match");
    }
}
#[test]
fn reject_late_pages_after_same_version_reopen() {
    let (p, h) = conformance::fixture_host();
    let r = request();
    let c = Cancellation::default();
    let guard = Delivery::begin(&h, &r, &c);
    let page = collect(&p, &h, &r, &c);
    p.apply(
        &h,
        &[Change::Edit {
            session: "S1".into(),
            document: r.document.clone().unwrap(),
            text: "new text".into(),
        }],
    )
    .unwrap();
    assert_eq!(guard.finish(page).status, Status::Stale);
    let guard = Delivery::begin(&h, &r, &c);
    let page = r.page(Status::Ok, p.targets.clone());
    c.cancel();
    assert_eq!(guard.finish(page).status, Status::Cancelled);
}
#[test]
fn reusable_suite_checks_empty_partial_and_budget() {
    let (p, h) = conformance::fixture_host();
    conformance::check_definition(&p, &h).unwrap();
    let r = request();
    let lease = h.reserve(1024).unwrap();
    assert_eq!(
        collect(&p, &h, &r, &Cancellation::default()).status,
        Status::BudgetExceeded
    );
    drop(lease);
    p.apply(
        &h,
        &[Change::Edit {
            session: "S1".into(),
            document: Document {
                uri: p.targets[0].uri.clone(),
                version: 2,
            },
            text: "changed".into(),
        }],
    )
    .unwrap();
    let page = collect(&p, &h, &r, &Cancellation::default());
    assert_eq!(page.status, Status::Partial);
    assert!(!page.complete && page.reason.is_some() && page.items.is_empty());
}
#[test]
fn reject_provider_pages_targeting_another_root() {
    let (_, h) = conformance::fixture_host();
    let c = Cancellation::default();
    let r = request();
    let mut items = conformance::fixture_host().0.targets;
    items[0].uri = "file:///another-worktree/Api.java".into();
    let result = Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, items));
    assert!(result.items.is_empty() && result.status == Status::Error);
}

#[test]
fn retired_workspace_cannot_deliver_a_complete_empty_search() {
    let mut r = request();
    r.operation = Operation::WorkspaceSymbol;
    r.document = None;
    r.position = None;
    r.query = Some("absent".into());
    let rt = shared::Runtime::new(
        &r.workspace_id,
        "file:///fixture/",
        std::sync::Arc::new(Budget::new(4096)),
    )
    .unwrap();
    let h = rt.session(&r.session_id).unwrap().handle();
    let c = Cancellation::default();
    let search = |mut r: Request| {
        r.revision = h.revision();
        Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, vec![]))
    };
    assert!(search(r.clone()).complete);
    rt.try_revoke().unwrap();
    let result = search(r);
    assert_eq!(result.status, Status::Stale);
    assert!(!result.complete);
}
