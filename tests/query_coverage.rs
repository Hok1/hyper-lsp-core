#[path = "support/query_coverage.rs"]
pub mod coverage;
use coverage::{Expected, check};
use hyper_lsp_core::*;

fn request() -> Request {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap();
    serde_json::from_value(fixture["request"].clone()).unwrap()
}
const SOURCE: &str = "file:///fixture/Caller.java";
const TARGET: &str = "file:///fixture/Api.java";
const UNRELATED: &str = "file:///fixture/Service.java";
const RUN: Range = Range {
    start: Position {
        line: 0,
        character: 21,
    },
    end: Position {
        line: 0,
        character: 24,
    },
};
#[test]
fn unrelated_gap_does_not_block_a_proven_definition() {
    let (provider, h) = conformance::fixture_host();
    let revision = provider
        .apply(
            &h,
            &[Change::Deleted {
                uri: UNRELATED.into(),
            }],
        )
        .unwrap()
        .revision;
    assert!(matches!(h.read("S1", UNRELATED), Err(Error::Missing)));
    let mut r = request();
    r.revision = revision;
    let page = collect(&provider, &h, &r, &Cancellation::default());
    let expected = Expected::Direct(TARGET, RUN);
    check(&r, &page, expected).unwrap();
    let mut blocked = page.clone();
    blocked.status = Status::Partial;
    blocked.complete = false;
    blocked.reason = Some("unrelated dependency missing".into());
    assert!(check(&r, &blocked, expected).is_err());
    let mut wrong = page;
    wrong.items[0].range.end.character += 1;
    assert!(check(&r, &wrong, expected).is_err());
}
#[test]
fn missing_binding_is_not_certain_absence_or_a_fallback_jump() {
    let (provider, h) = conformance::fixture_host();
    let mut r = request();
    r.revision = provider
        .apply(&h, &[Change::Deleted { uri: TARGET.into() }])
        .unwrap()
        .revision;
    assert!(h.read("S1", SOURCE).is_ok());
    assert!(matches!(h.read("S1", TARGET), Err(Error::Missing)));
    let page = collect(&provider, &h, &r, &Cancellation::default());
    check(&r, &page, Expected::Unresolved).unwrap();
    for bad in [
        r.page(Status::Ok, vec![]),
        r.page(Status::Ok, provider.targets.clone()),
        r.page(Status::Partial, vec![]),
        r.page(Status::Cancelled, vec![]),
        r.page(Status::Stale, vec![]),
    ] {
        assert!(check(&r, &bad, Expected::Unresolved).is_err(), "{bad:?}");
    }
}
#[test]
fn unknown_competitor_can_leave_a_candidate_but_never_a_certain_jump() {
    let (mut p, h) = conformance::fixture_host();
    let r = request();
    let exact = collect(&p, &h, &r, &Cancellation::default());
    assert!(check(&r, &exact, Expected::Competition).is_err());
    p.targets[0].confidence = Confidence::Inferred;
    p.targets[0].reason = Some("alternative binding depends on unknown target".into());
    let mut candidate_request = r.clone();
    candidate_request.request_id = "candidate".into();
    let candidate = collect(&p, &h, &candidate_request, &Cancellation::default());
    check(&candidate_request, &candidate, Expected::Competition).unwrap();
    assert!(
        check(
            &candidate_request,
            &candidate,
            Expected::Direct(TARGET, RUN)
        )
        .is_err()
    );
    let mut partial = exact.clone();
    partial.status = Status::Partial;
    partial.complete = false;
    partial.reason = Some("unresolved competing import".into());
    check(&r, &partial, Expected::Competition).unwrap();
    let mut next = exact.clone();
    next.next_cursor = Some("not evidence".into());
    for bad in [
        next,
        r.page(Status::Ok, vec![]),
        r.page(Status::Error, vec![]),
        r.page(Status::BudgetExceeded, vec![]),
    ] {
        assert!(check(&r, &bad, Expected::Competition).is_err(), "{bad:?}");
    }
}
#[test]
fn global_enumeration_cannot_inherit_local_definition_coverage() {
    let (_, h) = conformance::fixture_host();
    let c = Cancellation::default();
    for op in [Operation::References, Operation::WorkspaceSymbol] {
        let mut r = request();
        r.operation = op;
        r.request_id = format!("global-{op:?}");
        if op == Operation::References {
            r.include_declaration = Some(false)
        } else {
            r.document = None;
            r.position = None;
            r.query = Some("run".into())
        }
        let mut partial = r.page(Status::Partial, vec![]);
        partial.reason = Some("a source file could not be indexed".into());
        let delivered = Delivery::begin(&h, &r, &c).finish(partial);
        check(&r, &delivered, Expected::IncompleteEnumeration).unwrap();
        assert!(
            check(
                &r,
                &r.page(Status::Ok, vec![]),
                Expected::IncompleteEnumeration
            )
            .is_err()
        );
    }
}
#[test]
fn a_mismatched_page_cannot_pass_by_being_partial() {
    let r = request();
    let mut page = r.page(Status::Partial, vec![]);
    page.reason = Some("missing".into());
    page.session_id = "S2".into();
    assert!(check(&r, &page, Expected::Unresolved).is_err());
    page.session_id = r.session_id.clone();
    page.revision -= 1;
    assert!(check(&r, &page, Expected::Unresolved).is_err());
}
#[cfg(feature = "sqlite")]
#[test]
fn same_snapshot_supports_direct_definition_and_incomplete_workspace_search() {
    use std::{fs, sync::Arc};
    let dir = std::env::temp_dir().join(format!("hyper-query-coverage-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../docs/fixtures.json")).unwrap();
    let documents = fixture["documents"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, text)| {
            (
                format!("file:///fixture/{name}"),
                Arc::from(text.as_str().unwrap()),
            )
        })
        .collect();
    let host = Arc::new(
        MemoryHost::indexed(
            "file:///fixture/",
            65536,
            documents,
            index::Index::open(&dir, "W1").unwrap(),
        )
        .unwrap(),
    );
    let h = Handle {
        workspace: "W1".into(),
        host: host.clone(),
    };
    let (p, _) = conformance::fixture_host();
    let c = Cancellation::default();
    let mut local = request();
    local.revision = host
        .submit(
            0,
            &[
                Replacement {
                    uri: UNRELATED.into(),
                    facts: vec![Fact::File {
                        digest: "missing-dependency".into(),
                        complete: false,
                    }],
                },
                Replacement {
                    uri: TARGET.into(),
                    facts: vec![Fact::Symbol {
                        item: p.targets[0].clone(),
                        qualified_name: "Api.run".into(),
                        module: "fixture".into(),
                        signature: "()".into(),
                    }],
                },
            ],
            &c,
        )
        .unwrap();
    let mut search = local.clone();
    search.operation = Operation::WorkspaceSymbol;
    search.request_id = "search".into();
    search.document = None;
    search.position = None;
    search.query = Some("run".into());
    let global = host.workspace_symbols(&search, &c).unwrap();
    assert_eq!(global.items.len(), 1);
    assert_eq!(global.items[0].confidence, Confidence::Exact);
    let definition = collect(&p, &h, &local, &c);
    coverage::check_pair((&local, &definition), (&search, &global), TARGET, RUN).unwrap();
    let mut later = search.clone();
    later.revision += 1;
    let mut other = global.clone();
    other.revision += 1;
    assert!(coverage::check_pair((&local, &definition), (&later, &other), TARGET, RUN).is_err());
    drop(h);
    drop(host);
    fs::remove_dir_all(dir).unwrap()
}
