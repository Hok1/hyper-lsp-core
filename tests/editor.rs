use hyper_lsp_core::{editor::*, *};
fn pos(character: u32) -> Position {
    Position { line: 1, character }
}
#[test]
fn legacy_and_utf16() {
    let (_, h) = conformance::fixture_host();
    let ed = Editor::new(&h, "S1", &|| 0, None);
    let q = ed.query("a", None, Action::Diagnostics(Scope::Project), 1);
    assert_eq!(
        ed.run(q, &Cancellation::default()).status,
        Status::Unsupported
    );
    let text = "// 文件\r\n  输出(\"😀\"); service.selectUsr();\r\n";
    let edit = Edit {
        range: Range {
            start: pos(20),
            end: pos(29),
        },
        expected: "selectUsr".into(),
        insert: "selectUser".into(),
    };
    assert_eq!(
        apply_edits(text, std::slice::from_ref(&edit)).unwrap(),
        text.replace("selectUsr", "selectUser")
    );
    assert!(apply_edits(text, &[edit.clone(), edit]).is_err());
    assert!(byte_offset(text, pos(7)).is_err());
}

struct Fake;
impl EditorProvider for Fake {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            provider: "test".into(),
            language: "java".into(),
            major: 1,
            config: "a".into(),
            index_version: 1,
            operations: vec![Kind::Diagnostics, Kind::Format],
            max_page: 2,
        }
    }
    fn query(&self, _: &Handle, q: &Query, _: &Cancellation) -> Outcome<Batch> {
        if q.cursor.is_some() {
            return Ok(Batch::default());
        }
        Ok(Batch {
            items: vec![],
            partial_reason: Some("missing dependency".into()),
            next_cursor: Some("2".into()),
        })
    }
}
#[test]
fn scoped_continuations_and_late_results() {
    let rt = shared::Runtime::new(
        "fixture",
        "file:///fixture/",
        std::sync::Arc::new(Budget::new(4096)),
    )
    .unwrap();
    let session = rt.session("S1").unwrap();
    let h = session.handle();
    let ed = Editor::new(&h, "S1", &|| 0, Some(&Fake));
    let c = Cancellation::default();
    let first = || {
        ed.run(
            ed.query("r", None, Action::Diagnostics(Scope::Project), 1),
            &c,
        )
    };
    let last = ed.run(first().next.unwrap(), &c);
    assert!(!last.complete && last.next.is_none());
    assert_eq!(last.status, Status::Partial);
    let other = Editor::new(&h, "S2", &|| 0, Some(&Fake));
    assert_eq!(other.run(first().next.unwrap(), &c).status, Status::Stale);
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(
        ed.run(first().next.unwrap(), &cancelled).status,
        Status::Cancelled
    );
    let next = first().next.unwrap();
    let doc = Document {
        uri: "file:///fixture/Api.java".into(),
        version: 4,
    };
    rt.apply(&[Change::Edit {
        session: "S1".into(),
        document: doc.clone(),
        text: "abc".into(),
    }])
    .unwrap();
    assert_eq!(ed.run(next, &c).status, Status::Stale);
    assert_eq!(ed.revalidate(&last, &c), Err(Status::Stale));
    let query = |d| {
        ed.query(
            "f",
            Some(d),
            Action::Format {
                selection: None,
                newline: "\n".into(),
                style: "default".into(),
            },
            1,
        )
    };
    assert_eq!(ed.run(query(doc.clone()), &c).status, Status::Partial);
    assert_eq!(
        ed.run(query(Document { version: 3, ..doc }), &c).status,
        Status::Stale
    );
}

#[test]
fn retired_session_cannot_publish_complete_project_diagnostics() {
    struct Empty;
    impl EditorProvider for Empty {
        fn capabilities(&self) -> Capabilities {
            Fake.capabilities()
        }
        fn query(&self, _: &Handle, _: &Query, _: &Cancellation) -> Outcome<Batch> {
            Ok(Batch::default())
        }
    }
    let rt = shared::Runtime::new(
        "fixture",
        "file:///fixture/",
        std::sync::Arc::new(Budget::new(4096)),
    )
    .unwrap();
    let h = rt.session("S1").unwrap().handle();
    let c = Cancellation::default();
    let run = |handle: &Handle| {
        let ed = Editor::new(handle, "S1", &|| 0, Some(&Empty));
        let ticket = ed.query("project", None, Action::Diagnostics(Scope::Project), 1);
        ed.run(ticket, &c)
    };
    assert!(run(&h).complete);
    h.release(Some("S1"));
    let replacement = rt.session("S1").unwrap().handle();
    assert!(run(&replacement).complete);
    let stale = run(&h);
    assert_eq!(stale.status, Status::Stale);
    assert!(!stale.complete && stale.items.is_empty() && stale.next.is_none());
    rt.try_revoke().unwrap();
    assert_eq!(run(&replacement).status, Status::Stale);
}

#[test]
fn formatting_cannot_publish_after_same_version_source_replacement() {
    struct Reopen;
    impl EditorProvider for Reopen {
        fn capabilities(&self) -> Capabilities {
            Fake.capabilities()
        }
        fn query(&self, h: &Handle, q: &Query, _: &Cancellation) -> Outcome<Batch> {
            let doc = q.document.clone().unwrap();
            h.apply(&[
                Change::Close {
                    session: q.session_id.clone(),
                    uri: doc.uri.clone(),
                },
                Change::Edit {
                    session: q.session_id.clone(),
                    document: doc,
                    text: "replacement".into(),
                },
            ])
            .unwrap();
            Ok(Batch::default())
        }
    }
    let (_, h) = conformance::fixture_host();
    let doc = Document {
        uri: "file:///fixture/Caller.java".into(),
        version: 2,
    };
    h.apply(&[Change::Edit {
        session: "S1".into(),
        document: doc.clone(),
        text: "original".into(),
    }])
    .unwrap();
    let revision = h.revision();
    let ed = Editor::new(&h, "S1", &|| 0, Some(&Reopen));
    let ticket = ed.query(
        "format",
        Some(doc),
        Action::Format {
            selection: None,
            newline: "\n".into(),
            style: "default".into(),
        },
        1,
    );
    let page = ed.run(ticket, &Cancellation::default());
    assert_eq!(h.revision(), revision);
    assert_eq!(page.status, Status::Stale);
    assert!(!page.complete && page.items.is_empty() && page.next.is_none());
}

#[test]
fn final_editor_read_discards_the_page_on_cancel_revoke_or_missing_source() {
    use shared::{Runtime, WorkspaceFiles};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Files {
        rt: Runtime,
        token: Cancellation,
        reads: AtomicUsize,
        event: &'static str,
    }
    impl WorkspaceFiles for Files {
        fn visit(&self, _: &Cancellation, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            visit("file:///fixture/Caller.java")
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            if self.reads.fetch_add(1, Ordering::Relaxed) == 1 {
                match self.event {
                    "cancel" => self.token.cancel(),
                    "revoke" => self.rt.try_revoke()?,
                    "missing" => return Err(Error::Missing),
                    _ => {}
                }
            }
            Ok("😀run".into())
        }
    }
    for (event, expected) in [
        ("unchanged", Status::Partial),
        ("cancel", Status::Cancelled),
        ("revoke", Status::Stale),
        ("missing", Status::Stale),
    ] {
        let rt = Runtime::new("fixture", "file:///fixture/", Arc::new(Budget::new(4096))).unwrap();
        let session = rt.session("S1").unwrap();
        let c = Cancellation::default();
        let files = Arc::new(Files {
            rt,
            token: c.clone(),
            reads: 0.into(),
            event,
        });
        let h = session.handle_with_files(files.clone());
        let ed = Editor::new(&h, "S1", &|| 0, Some(&Fake));
        let doc = Document {
            uri: "file:///fixture/Caller.java".into(),
            version: 1,
        };
        let ticket = ed.query(
            "format",
            Some(doc),
            Action::Format {
                selection: None,
                newline: "\n".into(),
                style: "default".into(),
            },
            1,
        );
        let page = ed.run(ticket, &c);
        assert_eq!(files.reads.load(Ordering::Relaxed), 2);
        assert_eq!(page.status, expected);
        assert_eq!(page.next.is_some(), event == "unchanged");
        assert!(!page.complete && page.items.is_empty());
    }
}

#[test]
fn editor_rejects_a_format_selection_inside_a_surrogate_pair() {
    let (_, h) = conformance::fixture_host();
    let doc = Document {
        uri: "file:///fixture/Caller.java".into(),
        version: 2,
    };
    h.apply(&[Change::Edit {
        session: "S1".into(),
        document: doc.clone(),
        text: "😀run".into(),
    }])
    .unwrap();
    let ed = Editor::new(&h, "S1", &|| 0, Some(&Fake));
    let run = |character| {
        let selection = Range {
            start: Position { line: 0, character },
            end: Position {
                line: 0,
                character: 5,
            },
        };
        let ticket = ed.query(
            "format",
            Some(doc.clone()),
            Action::Format {
                selection: Some(selection),
                newline: "\n".into(),
                style: "default".into(),
            },
            1,
        );
        ed.run(ticket, &Cancellation::default())
    };
    assert_eq!(run(2).status, Status::Partial);
    let bad = run(1);
    assert_eq!(bad.status, Status::Error);
    assert!(!bad.complete && bad.items.is_empty() && bad.next.is_none());
}

#[test]
fn editor_fences_events_during_final_capability_check() {
    use shared::{Runtime, WorkspaceFiles};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Files(AtomicUsize);
    impl WorkspaceFiles for Files {
        fn visit(&self, _: &Cancellation, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            visit("file:///fixture/Caller.java")
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok("original".into())
        }
    }
    struct Probe<'a>(&'a (dyn Fn() + Sync));
    impl EditorProvider for Probe<'_> {
        fn capabilities(&self) -> Capabilities {
            (self.0)();
            Fake.capabilities()
        }
        fn query(&self, _: &Handle, _: &Query, _: &Cancellation) -> Outcome<Batch> {
            Ok(Batch::default())
        }
    }
    for (event, expected) in [
        ("unchanged", Status::Ok),
        ("reopen", Status::Stale),
        ("generation", Status::Stale),
        ("revoke", Status::Stale),
        ("cancel", Status::Cancelled),
    ] {
        let rt = Runtime::new("fixture", "file:///fixture/", Arc::new(Budget::new(4096))).unwrap();
        let session = rt.session("S1").unwrap();
        let files = Arc::new(Files(0.into()));
        let h = session.handle_with_files(files.clone());
        let c = Cancellation::default();
        let doc = Document {
            uri: "file:///fixture/Caller.java".into(),
            version: 1,
        };
        let fired = std::sync::atomic::AtomicBool::new(false);
        let replacement = std::sync::OnceLock::new();
        let epoch = std::sync::atomic::AtomicU64::new(0);
        let callback = || {
            if files.0.load(Ordering::SeqCst) != 2 || fired.swap(true, Ordering::SeqCst) {
                return;
            }
            match event {
                "reopen" => {
                    session.release(Some("S1"));
                    let fresh = rt.session("S1").unwrap();
                    rt.apply(&[Change::Edit {
                        session: "S1".into(),
                        document: doc.clone(),
                        text: "replacement".into(),
                    }])
                    .unwrap();
                    assert_eq!(fresh.read("S1", &doc.uri).unwrap().version, doc.version);
                    assert!(replacement.set(fresh).is_ok());
                }
                "generation" => epoch.store(1, Ordering::SeqCst),
                "revoke" => rt.try_revoke().unwrap(),
                "cancel" => c.cancel(),
                _ => {}
            }
        };
        let provider = Probe(&callback);
        let generation = || epoch.load(Ordering::SeqCst);
        let ed = Editor::new(&h, "S1", &generation, Some(&provider));
        let q = ed.query(
            "file",
            Some(doc.clone()),
            Action::Diagnostics(Scope::File),
            1,
        );
        let page = ed.run(q, &c);
        assert!(fired.load(Ordering::SeqCst));
        assert_eq!(page.status, expected, "{event}, complete={}", page.complete);
        assert_eq!(page.complete, event == "unchanged");
        assert!(page.items.is_empty() && page.next.is_none());
    }
}
