use hyper_lsp_core::{hosted::*, *};
fn doc() -> Document {
    Document {
        uri: "file:///fixture/Api.java".into(),
        version: 1,
    }
}
#[test]
fn old_provider_keeps_flat_query_and_needs_no_extension() {
    let (p, h) = conformance::fixture_host();
    conformance::check_definition(&p, &h).unwrap();
    let view = Hosted::new(&h, "S1", &|| 0, None);
    let q = view.query("s", doc(), None, 50);
    let page: StructurePage = view.structure(&q, &Cancellation::default());
    assert_eq!(page.status, Status::Unsupported);
    assert!(page.items.is_empty() && !page.complete);
}
const TEXT: &str =
    "class A {\n class A {}\n void f(\n Long x) {\n  x;\n }\n\n void f(List x) {}\n}";
fn pos(line: u32, character: u32) -> Position {
    Position { line, character }
}
fn span(line: u32, col: u32, last: u32, end: u32) -> Range {
    Range {
        start: pos(line, col),
        end: pos(last, end),
    }
}
fn host() -> Handle {
    let (_, h) = conformance::fixture_host();
    h.apply(&[Change::Saved {
        uri: doc().uri,
        text: TEXT.into(),
    }])
    .unwrap();
    h
}
fn declarations() -> Vec<Declaration> {
    [
        ("A", None, span(0, 0, 8, 1), span(0, 6, 0, 7), None),
        ("A.A", Some("A"), span(1, 1, 1, 11), span(1, 7, 1, 8), None),
        (
            "A.f(Long)",
            Some("A"),
            span(2, 1, 5, 2),
            span(2, 6, 2, 7),
            Some("Long"),
        ),
        (
            "A.f(List)",
            Some("A"),
            span(7, 1, 7, 18),
            span(7, 6, 7, 7),
            Some("List"),
        ),
    ]
    .into_iter()
    .map(|(id, parent, range, selection, ty)| Declaration {
        symbol_id: id.into(),
        parent_id: parent.map(String::from),
        range,
        selection,
        name: if ty.is_some() { "f" } else { "A" }.into(),
        kind: if ty.is_some() { "method" } else { "class" }.into(),
        signature: ty.map(|t| format!("f({t})")),
        parameter_types: ty.map(|t| vec![Some(t.into())]),
        return_type: ty.map(|_| "void".into()),
    })
    .collect()
}
struct Demo;
impl HostedProvider for Demo {
    fn structure(
        &self,
        _: &Handle,
        _: &HostedQuery,
        _: &Cancellation,
    ) -> HostedResult<Declaration> {
        Ok(Batch::complete(declarations()))
    }
}
#[test]
fn nested_overloads_use_full_half_open_ranges() {
    let h = host();
    let v = Hosted::new(&h, "S1", &|| 0, Some(&Demo));
    let p = v.structure(&v.query("s", doc(), None, 10), &Cancellation::default());
    assert_eq!(p.status, Status::Ok);
    let at = |point| {
        p.items
            .iter()
            .filter(|d| d.contains(point))
            .map(|d| d.symbol_id.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(at(pos(1, 7)), ["A", "A.A"]);
    assert_eq!(at(pos(4, 2)), ["A", "A.f(Long)"]);
    assert_eq!(at(pos(5, 2)), ["A"]);
    assert_eq!(at(pos(6, 0)), ["A"]);
    assert_eq!(at(pos(7, 6)), ["A", "A.f(List)"]);
    assert_eq!(p.items[2].parameter_types, Some(vec![Some("Long".into())]));
    assert_eq!(p.items[3].selection, span(7, 6, 7, 7));
    assert_eq!(p.items[1].parent_id.as_deref(), Some("A"));
    assert!(p.items[0].signature.is_none());
}
struct Invalid(fn(&mut Vec<Declaration>));
impl HostedProvider for Invalid {
    fn structure(
        &self,
        _: &Handle,
        _: &HostedQuery,
        _: &Cancellation,
    ) -> HostedResult<Declaration> {
        let mut rows = declarations();
        (self.0)(&mut rows);
        Ok(Batch::complete(rows))
    }
}
#[test]
fn malformed_or_over_limit_structure_is_rejected_as_a_unit() {
    let h = host();
    for bad in [
        Invalid(|d| d[1].selection = d[2].selection),
        Invalid(|d| d[2].range.end = pos(99, 0)),
        Invalid(|d| d[2].symbol_id = "A".into()),
        Invalid(|d| d[2].parent_id = Some("A.A".into())),
        Invalid(|d| d[2].symbol_id.clear()),
    ] {
        let v = Hosted::new(&h, "S1", &|| 0, Some(&bad));
        let p = v.structure(&v.query("s", doc(), None, 10), &Cancellation::default());
        assert_eq!(p.status, Status::Error);
        assert!(p.items.is_empty());
    }
    let v = Hosted::new(&h, "S1", &|| 0, Some(&Demo));
    for limit in [0, 1, 201] {
        assert_eq!(
            v.structure(
                &v.query("limit", doc(), None, limit),
                &Cancellation::default()
            )
            .status,
            Status::Error
        )
    }
}
#[test]
fn same_workspace_name_does_not_authorize_replay_or_late_delivery() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let h = host();
    let other = host();
    let c = Cancellation::default();
    let epoch = AtomicU64::new(5);
    let read = || epoch.load(Ordering::Acquire);
    let v = Hosted::new(&h, "S1", &read, Some(&Demo));
    let q = v.query("q", doc(), None, 10);
    for invalid in [
        Hosted::new(&other, "S1", &read, Some(&Demo)),
        Hosted::new(&h, "S2", &read, Some(&Demo)),
    ] {
        assert_eq!(invalid.structure(&q, &c).status, Status::Stale)
    }
    let mut old = doc();
    old.version = 0;
    assert_eq!(
        v.structure(&v.query("old", old, None, 10), &c).status,
        Status::Stale
    );
    epoch.store(6, Ordering::Release);
    assert_eq!(v.structure(&q, &c).status, Status::Stale);
    struct Late(bool);
    impl HostedProvider for Late {
        fn structure(
            &self,
            h: &Handle,
            _: &HostedQuery,
            c: &Cancellation,
        ) -> HostedResult<Declaration> {
            if self.0 {
                c.cancel()
            } else {
                h.apply(&[Change::Edit {
                    session: "S1".into(),
                    document: doc(),
                    text: "changed".into(),
                }])
                .unwrap();
            }
            Ok(Batch::complete(declarations()))
        }
    }
    for flag in [true, false] {
        let p = Late(flag);
        let v = Hosted::new(&h, "S1", &read, Some(&p));
        let out = v.structure(&v.query("late", doc(), None, 10), &Cancellation::default());
        assert_eq!(
            out.status,
            if flag {
                Status::Cancelled
            } else {
                Status::Stale
            }
        );
        assert!(out.items.is_empty());
    }
}
struct Paged;
impl HostedProvider for Paged {
    fn structure(
        &self,
        _: &Handle,
        q: &HostedQuery,
        _: &Cancellation,
    ) -> HostedResult<Declaration> {
        let mut rows = declarations();
        if q.cursor().is_none() {
            Ok(Batch {
                items: rows.drain(..2).collect(),
                next_cursor: Some("second".into()),
                partial_reason: Some("missing module".into()),
            })
        } else {
            assert_eq!(q.cursor(), Some("second"));
            Ok(Batch::complete(rows.split_off(2)))
        }
    }
}
#[test]
fn continuation_keeps_coverage_and_scope_separate() {
    let h = host();
    let c = Cancellation::default();
    let v = Hosted::new(&h, "S1", &|| 0, Some(&Paged));
    let first = v.structure(&v.query("p1", doc(), None, 2), &c);
    assert_eq!(first.status, Status::Partial);
    assert_eq!(first.reason.as_deref(), Some("missing module"));
    assert!(!first.complete);
    let next = first.next_query("p2").unwrap();
    assert_eq!(next.scope().limit, 2);
    let last = v.structure(&next, &c);
    assert_eq!(last.items.len(), 2);
    assert_eq!(last.status, Status::Partial);
    assert!(last.next_query("none").is_none());
    h.apply(&[Change::Saved {
        uri: doc().uri,
        text: "different".into(),
    }])
    .unwrap();
    assert_eq!(v.structure(&next, &c).status, Status::Stale);
}
fn endpoint(file: &str, id: &str, col: u32, len: u32) -> Endpoint {
    Endpoint {
        document: Document {
            uri: format!("file:///fixture/{file}.java"),
            version: 1,
        },
        symbol_id: id.into(),
        selection: span(0, col, 0, col + len),
    }
}
fn edges() -> Vec<Relation> {
    let mut all = vec![];
    for file in ["Service", "Adapter"] {
        for (from, to, k, reverse) in [
            (
                endpoint("Api", "Api", 10, 3),
                endpoint(file, file, 6, 7),
                RelationKind::ImplementedBy,
                RelationKind::Implements,
            ),
            (
                endpoint("Api", "Api.run()", 21, 3),
                endpoint(file, &format!("{file}.run()"), 43, 3),
                RelationKind::OverriddenBy,
                RelationKind::Override,
            ),
        ] {
            all.push(Relation {
                source: from.clone(),
                target: to.clone(),
                kind: k,
                confidence: Confidence::Exact,
            });
            all.push(Relation {
                source: to,
                target: from,
                kind: reverse,
                confidence: Confidence::Exact,
            });
        }
    }
    all
}
struct Links;
impl HostedProvider for Links {
    fn relations(&self, _: &Handle, q: &HostedQuery, _: &Cancellation) -> HostedResult<Relation> {
        let scope = q.scope();
        let start = q.cursor().map_or(0, |s| s.parse::<usize>().unwrap());
        let mut rows: Vec<_> = edges()
            .into_iter()
            .filter(|edge| {
                edge.source.document == scope.document
                    && scope.visible.is_none_or(|v| {
                        edge.source.selection.start < v.end && edge.source.selection.end > v.start
                    })
            })
            .skip(start)
            .take(scope.limit + 1)
            .collect();
        let next_cursor = (rows.len() > scope.limit).then(|| (start + scope.limit).to_string());
        rows.truncate(scope.limit);
        Ok(Batch {
            items: rows,
            next_cursor,
            partial_reason: None,
        })
    }
}
fn links_host() -> Handle {
    let (_, h) = conformance::fixture_host();
    let text = h.read("S1", "file:///fixture/Service.java").unwrap().text;
    h.apply(&[
        Change::Saved {
            uri: endpoint("Adapter", "", 0, 1).document.uri,
            text: text.replace("Service", "Adapter").into(),
        },
        Change::Saved {
            uri: endpoint("Unrelated", "", 0, 1).document.uri,
            text: "class Unrelated { void run(){} }".into(),
        },
    ])
    .unwrap();
    h
}
#[test]
fn one_visible_window_two_implementors_and_inverse_edges() {
    let h = links_host();
    let c = Cancellation::default();
    let v = Hosted::new(&h, "S1", &|| 0, Some(&Links));
    let first: RelationPage = v.relations(&v.query("a", doc(), Some(span(0, 10, 0, 13)), 1), &c);
    assert_eq!(first.items[0].kind, RelationKind::ImplementedBy);
    assert_eq!(first.items[0].target.symbol_id, "Service");
    let next = first.next_query("b").unwrap();
    assert_eq!(v.structure(&next, &c).status, Status::Stale);
    assert_eq!(v.relations(&next, &c).items[0].target.symbol_id, "Adapter");
    let methods = v.relations(&v.query("methods", doc(), Some(span(0, 21, 0, 24)), 50), &c);
    assert_eq!(methods.items.len(), 2);
    assert!(
        methods
            .items
            .iter()
            .all(|e| e.kind == RelationKind::OverriddenBy)
    );
    let service = first.items[0].target.document.clone();
    let back = v.relations(&v.query("back", service, None, 50), &c);
    assert_eq!(
        back.items.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [RelationKind::Implements, RelationKind::Override]
    );
    let empty = v.relations(
        &v.query("none", endpoint("Unrelated", "", 0, 1).document, None, 50),
        &c,
    );
    assert!(empty.complete && empty.items.is_empty());
}
struct BadLink(fn(&mut Relation));
impl HostedProvider for BadLink {
    fn relations(&self, _: &Handle, _: &HostedQuery, _: &Cancellation) -> HostedResult<Relation> {
        let mut edge = edges().remove(0);
        (self.0)(&mut edge);
        Ok(Batch::complete(vec![edge]))
    }
}
#[test]
fn validate_visible_source_and_authorized_versioned_targets() {
    let h = links_host();
    let c = Cancellation::default();
    for (p, want) in [
        (
            BadLink(|e| e.target.document.uri = "file:///other/Target.java".into()),
            Status::Error,
        ),
        (BadLink(|e| e.source.document.version = 0), Status::Stale),
        (
            BadLink(|e| e.source.document = e.target.document.clone()),
            Status::Error,
        ),
        (BadLink(|e| e.target.selection.end.line = 10), Status::Error),
        (
            BadLink(|e| e.source.selection = span(0, 21, 0, 24)),
            Status::Error,
        ),
        (BadLink(|e| e.target.symbol_id.clear()), Status::Error),
    ] {
        let v = Hosted::new(&h, "S1", &|| 0, Some(&p));
        let page = v.relations(&v.query("bad", doc(), Some(span(0, 10, 0, 13)), 50), &c);
        assert_eq!(page.status, want);
        assert!(page.items.is_empty());
    }
    let v = Hosted::new(&h, "S1", &|| 0, Some(&Links));
    let q = v.query("draft", doc(), None, 50);
    h.apply(&[Change::Edit {
        session: "S1".into(),
        document: Document {
            version: 2,
            ..edges()[0].target.document.clone()
        },
        text: "draft".into(),
    }])
    .unwrap();
    assert_eq!(v.relations(&q, &c).status, Status::Stale);
}
#[test]
fn overload_links_select_only_the_typed_method_and_reject_offscreen_structures() {
    let h = host();
    let c = Cancellation::default();
    let v = Hosted::new(&h, "S1", &|| 0, Some(&Demo));
    let visible = Some(span(2, 0, 5, 2));
    assert_eq!(
        v.structure(&v.query("overflow", doc(), visible, 10), &c)
            .status,
        Status::Error
    );
    struct Overloads;
    impl HostedProvider for Overloads {
        fn relations(
            &self,
            _: &Handle,
            q: &HostedQuery,
            _: &Cancellation,
        ) -> HostedResult<Relation> {
            let mut items = vec![];
            for d in declarations().into_iter().skip(2) {
                if d.symbol_id == "A.f(Long)"
                    && q.scope()
                        .visible
                        .is_none_or(|r| r.start <= d.selection.start && r.end >= d.selection.end)
                {
                    items.push(Relation {
                        kind: RelationKind::OverriddenBy,
                        source: Endpoint {
                            document: doc(),
                            selection: d.selection,
                            symbol_id: d.symbol_id,
                        },
                        target: endpoint("LongImpl", "LongImpl.f(Long)", 5, 1),
                        confidence: Confidence::Exact,
                    });
                }
            }
            Ok(Batch {
                items,
                partial_reason: Some("external implementors not indexed".into()),
                next_cursor: None,
            })
        }
    }
    h.apply(&[Change::Saved {
        uri: "file:///fixture/LongImpl.java".into(),
        text: "void f(Long x) {}".into(),
    }])
    .unwrap();
    let v = Hosted::new(&h, "S1", &|| 0, Some(&Overloads));
    let p = v.relations(&v.query("long", doc(), visible, 10), &c);
    assert_eq!(p.status, Status::Partial);
    assert_eq!(p.items[0].source.symbol_id, "A.f(Long)");
    let other = v.relations(&v.query("list", doc(), Some(span(7, 0, 7, 18)), 10), &c);
    assert!(other.items.is_empty() && !other.complete);
}
#[test]
fn a_changed_generation_wins_over_an_incomplete_reply() {
    use std::sync::atomic::{AtomicU64, Ordering};
    struct Switching(AtomicU64);
    impl HostedProvider for Switching {
        fn relations(
            &self,
            _: &Handle,
            _: &HostedQuery,
            _: &Cancellation,
        ) -> HostedResult<Relation> {
            self.0.fetch_add(1, Ordering::Release);
            Ok(Batch {
                items: vec![],
                partial_reason: Some("changed".into()),
                next_cursor: Some("2".into()),
            })
        }
    }
    let h = links_host();
    let p = Switching(AtomicU64::new(1));
    let epoch = || p.0.load(Ordering::Acquire);
    let v = Hosted::new(&h, "S1", &epoch, Some(&p));
    let c = Cancellation::default();
    let q = v.query("one", doc(), None, 10);
    assert_eq!(v.structure(&q, &c).status, Status::Unsupported);
    let out = v.relations(&v.query("two", doc(), None, 10), &c);
    assert_eq!(out.status, Status::Stale);
    assert!(!out.has_more());
    assert_eq!(out.query().scope().generation, 1);
    assert!(!v.is_current(out.query(), &c));
}
