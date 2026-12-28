use hyper_lsp_core::{shared::*, *};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Instant,
};

const A: &str = "file:///fixture/A.java";
const B: &str = "file:///fixture/B.java";
struct Files {
    dir: PathBuf,
    reads: AtomicUsize,
}
impl WorkspaceFiles for Files {
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        let file = match uri {
            A => "A.java",
            B => "B.java",
            _ => return Err(Error::Denied),
        };
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(std::fs::read_to_string(self.dir.join(file)).unwrap().into())
    }
    fn visit(&self, _: &Cancellation, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        visit(A)?;
        visit(B)
    }
}

const EXTERNAL: &str = "file:///dependency/External.java";
// The legacy control hides the binding. The dependency case forwards it.
type Dependency = Box<dyn Fn() -> Result<Arc<str>> + Send + Sync>;
struct Adapter(Handle, Option<Dependency>);
impl HostServices for Adapter {
    fn has_manifest(&self) -> bool {
        self.1.is_some() && self.0.has_manifest()
    }
    fn read_dependency(&self, uri: &str) -> Result<Arc<str>> {
        if uri == EXTERNAL
            && let Some(read) = &self.1
        {
            return read();
        }
        Err(Error::Denied)
    }
    fn read(&self, s: &str, uri: &str) -> Result<Snapshot> {
        self.0.read(s, uri)
    }
    fn revision(&self) -> u64 {
        self.0.revision()
    }
    fn reserve(&self, n: usize) -> Result<Lease> {
        self.0.reserve(n)
    }
    fn list(&self) -> Vec<String> {
        self.0.list()
    }
    fn subscribe(&self) -> Result<mpsc::Receiver<Applied>> {
        Err(Error::Unavailable)
    }
    fn apply(&self, _: &[Change]) -> Result<Applied> {
        Err(Error::Denied)
    }
    fn release(&self, _: Option<&str>) {}
}

fn setup(operation: Operation) -> (Runtime, Arc<Session>, Request) {
    setup_with_budget(Arc::new(Budget::new(2_000_000)), operation)
}
fn setup_with_budget(
    budget: Arc<Budget>,
    operation: Operation,
) -> (Runtime, Arc<Session>, Request) {
    let mut r: Request =
        serde_json::from_value(
            serde_json::from_str::<serde_json::Value>(include_str!("../docs/fixtures.json"))
                .unwrap()["request"]
                .clone(),
        )
        .unwrap();
    let rt = Runtime::new(&r.workspace_id, "file:///fixture/", budget).unwrap();
    let session = rt.session(&r.session_id).unwrap();
    let doc = r.document.as_mut().unwrap();
    doc.version = 1;
    rt.apply(&[Change::Saved {
        uri: doc.uri.clone(),
        text: "run".into(),
    }])
    .unwrap();
    r.position = Some(Position {
        line: 0,
        character: 0,
    });
    r.operation = operation;
    r.include_declaration = (operation == Operation::References).then_some(false);
    r.revision = session.revision();
    r.limit = Some(200);
    (rt, session, r)
}
fn items(start: usize, count: usize) -> Vec<Item> {
    let target = conformance::fixture_host().0.targets.remove(0);
    (start..start + count)
        .map(|i| {
            let line = (i / 2) as u32;
            Item {
                uri: if i % 2 == 0 { A } else { B }.into(),
                range: Range {
                    start: Position { line, character: 2 },
                    end: Position { line, character: 5 },
                },
                ..target.clone()
            }
        })
        .collect()
}

#[test]
fn references_read_each_manifest_target_once_per_page() {
    measure_delivery(Operation::References, false);
    measure_delivery(Operation::References, true);
}

#[test]
fn implementation_legacy() {
    measure_delivery(Operation::Implementation, false);
}

#[test]
fn implementation_manifest() {
    measure_delivery(Operation::Implementation, true);
}

fn measure_delivery(operation: Operation, manifest: bool) {
    let budget = Arc::new(Budget::new(2_000_000));
    let (_, session, r) = setup_with_budget(budget.clone(), operation);
    let dir = std::env::temp_dir().join(format!(
        "core-delivery-{}-{operation:?}-{manifest}",
        std::process::id()
    ));
    std::fs::create_dir(&dir).unwrap();
    for file in ["A.java", "B.java"] {
        std::fs::write(dir.join(file), "😀run\r\n".repeat(5003)).unwrap();
    }
    let files = Arc::new(Files {
        dir,
        reads: 0.into(),
    });
    let bound = session.handle_with_files(files.clone());
    let h = if manifest {
        bound
    } else {
        Handle {
            workspace: r.workspace_id.clone(),
            host: Arc::new(Adapter(bound, None)),
        }
    };
    let c = Cancellation::default();
    let mut elapsed = std::time::Duration::ZERO;
    let mut delivered = 0;
    for first in (0..10006).step_by(200) {
        let expected = items(first, (10006 - first).min(200));
        let page = r.page(Status::Ok, expected.clone());
        let start = Instant::now();
        let result = Delivery::begin(&h, &r, &c).finish(page);
        elapsed += start.elapsed();
        assert_eq!(result.status, Status::Ok);
        assert_eq!(result.items, expected);
        delivered += result.items.len();
    }
    let reads = files.reads.swap(0, Ordering::Relaxed);
    println!(
        "operation={operation:?} manifest={manifest} delivered={delivered} target_reads={reads} elapsed_us={} lease_peak={} remaining={}",
        elapsed.as_micros(),
        budget.peak(),
        budget.in_use()
    );
    std::fs::remove_dir_all(&files.dir).unwrap();
    assert_eq!(delivered, 10006);
    assert_eq!(budget.in_use(), 0);
    assert_eq!(reads, if manifest { 102 } else { 10006 });
}

struct TargetFiles<F>(F);
const SOURCE: &str = "file:///fixture/Caller.java";
impl<F: Fn(&str) + Send + Sync> WorkspaceFiles for TargetFiles<F> {
    fn visit(&self, _: &Cancellation, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        visit(A)?;
        visit(B)?;
        visit(SOURCE)
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        (self.0)(uri);
        match uri {
            A | B => Ok("😀run\r\n😀run".into()),
            SOURCE => Ok("run".into()),
            _ => Err(Error::Denied),
        }
    }
}

#[test]
fn cancellation_in_final_source_confirmation_wins() {
    for operation in [Operation::References, Operation::Implementation] {
        let (rt, session, mut r) = setup(operation);
        rt.apply(&[Change::Deleted { uri: SOURCE.into() }]).unwrap();
        r.revision = session.revision();
        let c = Cancellation::default();
        let token = c.clone();
        let reads = AtomicUsize::new(0);
        let h = session.handle_with_files(Arc::new(TargetFiles(move |uri: &str| {
            if uri == SOURCE && reads.fetch_add(1, Ordering::Relaxed) == 1 {
                token.cancel();
            }
        })));
        let page = Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, items(0, 4)));
        assert_eq!(page.status, Status::Cancelled);
        assert!(page.items.is_empty() && !page.complete);
    }
}

#[test]
fn repeated_target_keeps_every_utf16_endpoint_and_path_check() {
    for operation in [Operation::References, Operation::Implementation] {
        let (_, session, r) = setup(operation);
        let h = session.handle_with_files(Arc::new(TargetFiles(|_: &str| {})));
        let c = Cancellation::default();
        let run = |items| Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, items));
        let mut valid = items(0, 4);
        valid.reverse();
        assert_eq!(run(valid.clone()).items, valid);
        for (line, character) in [(0, 1), (0, 6), (2, 0)] {
            let mut invalid = valid.clone();
            invalid[3].range.end = Position { line, character };
            invalid[3].range.start.character = 0;
            let page = run(invalid);
            assert_eq!(page.status, Status::Error);
            assert!(page.items.is_empty() && !page.complete);
        }
        for uri in ["file:///outside/A.java", "file:///fixture/unknown"] {
            let mut invalid = valid.clone();
            invalid[3].uri = uri.into();
            assert_eq!(run(invalid).status, Status::Error);
        }
    }
}

#[test]
fn cancel_revoke_or_edit_during_manifest_reads_discards_the_whole_page() {
    for operation in [Operation::References, Operation::Implementation] {
        for (action, expected) in [
            ("cancel", Status::Cancelled),
            ("revoke", Status::Stale),
            ("edit", Status::Stale),
        ] {
            let (rt, session, r) = setup(operation);
            let c = Cancellation::default();
            let token = c.clone();
            let h = session.handle_with_files(Arc::new(TargetFiles(move |uri: &str| {
                if uri == B {
                    match action {
                        "cancel" => token.cancel(),
                        "revoke" => rt.try_revoke().unwrap(),
                        _ => {
                            rt.apply(&[Change::Saved {
                                uri: A.into(),
                                text: "changed".into(),
                            }])
                            .unwrap();
                        }
                    }
                }
            })));
            let page = Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, items(0, 4)));
            assert_eq!(page.status, expected);
            assert!(page.items.is_empty() && !page.complete && page.next_cursor.is_none());
        }
    }
}

#[test]
fn implementations_preserve_partial_and_reauthorize_every_dependency() {
    let (_, session, mut r) = setup(Operation::Implementation);
    let reads = Arc::new(AtomicUsize::new(0));
    let bound = session.handle_with_files(Arc::new(TargetFiles(|_: &str| {})));
    let h = Handle {
        workspace: r.workspace_id.clone(),
        host: Arc::new(Adapter(
            bound,
            Some(Box::new({
                let reads = reads.clone();
                move || {
                    if reads.fetch_add(1, Ordering::Relaxed) < 2 {
                        Ok("😀run\r\n😀run".into())
                    } else {
                        Err(Error::Denied)
                    }
                }
            })),
        )),
    };
    let c = Cancellation::default();
    let mut mixed = items(0, 4);
    mixed[1].uri = EXTERNAL.into();
    mixed[3].uri = EXTERNAL.into();
    let mut partial = r.page(Status::Partial, mixed[..3].to_vec());
    partial.reason = Some("unresolved hierarchy".into());
    assert_eq!(Delivery::begin(&h, &r, &c).finish(partial.clone()), partial);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    let rejected = Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, mixed.clone()));
    assert_eq!(reads.load(Ordering::Relaxed), 3);
    assert_eq!(rejected.status, Status::Error);
    assert!(!rejected.complete && rejected.items.is_empty());
    r.operation = Operation::References;
    r.include_declaration = Some(false);
    let denied = Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, mixed));
    assert_eq!(denied.status, Status::Error);
    assert_eq!(reads.load(Ordering::Relaxed), 3);
}

#[test]
fn ungrouped_navigation_rejects_a_split_surrogate_in_any_target() {
    for operation in [
        Operation::Definition,
        Operation::TypeDefinition,
        Operation::Implementation,
        Operation::References,
    ] {
        let (_, session, r) = setup(operation);
        let bound = session.handle_with_files(Arc::new(TargetFiles(|_: &str| {})));
        let legacy = Handle {
            workspace: r.workspace_id.clone(),
            host: Arc::new(Adapter(
                session.handle_with_files(Arc::new(TargetFiles(|_: &str| {}))),
                None,
            )),
        };
        for h in [&legacy, &bound] {
            if h.has_manifest()
                && matches!(operation, Operation::Implementation | Operation::References)
            {
                continue;
            }
            let c = Cancellation::default();
            let run = |items| Delivery::begin(h, &r, &c).finish(r.page(Status::Ok, items));
            let mut rows = items(0, 3);
            assert_eq!(run(rows.clone()).items, rows);
            rows[2].range.start.character = 1;
            let bad = run(rows);
            assert_eq!(
                bad.status,
                Status::Error,
                "{operation:?} manifest={}",
                h.has_manifest()
            );
            assert!(!bad.complete && bad.items.is_empty() && bad.next_cursor.is_none());
        }
    }
}

#[test]
fn definition_checks_the_granted_dependency_text_and_rejects_missing_paths() {
    let (_, _, r) = setup(Operation::Definition);
    let host = MemoryHost::new(
        "file:///fixture/",
        4096,
        r.revision,
        [(SOURCE.into(), "run".into())].into(),
    )
    .with_dependencies([(EXTERNAL.into(), "😀run".into())].into());
    let h = Handle {
        workspace: r.workspace_id.clone(),
        host: Arc::new(host),
    };
    let c = Cancellation::default();
    let run = |items| Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, items));
    let mut rows = items(0, 1);
    rows[0].uri = EXTERNAL.into();
    assert_eq!(run(rows.clone()).items, rows);
    rows[0].range.end.character = 6;
    assert_eq!(run(rows.clone()).status, Status::Error);
    rows[0].range.end.character = 5;
    rows[0].uri = "file:///dependency/missing".into();
    assert_eq!(run(rows).status, Status::Error);
}

#[test]
fn legacy_final_source_failure_discards_every_navigation_result() {
    struct FilesAtExit {
        seen: AtomicUsize,
        event: &'static str,
        cancel: Cancellation,
        rt: Runtime,
    }
    impl WorkspaceFiles for FilesAtExit {
        fn visit(&self, _: &Cancellation, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            visit(A)?;
            visit(SOURCE)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            if uri == SOURCE && self.seen.fetch_add(1, Ordering::Relaxed) == 1 {
                match self.event {
                    "cancel" => self.cancel.cancel(),
                    "revoke" => self.rt.try_revoke()?,
                    _ => return Err(Error::Missing),
                }
            }
            Ok("😀run".into())
        }
    }
    for operation in [
        Operation::Definition,
        Operation::Implementation,
        Operation::References,
    ] {
        for (event, expected) in [
            ("cancel", Status::Cancelled),
            ("revoke", Status::Stale),
            ("missing", Status::Stale),
        ] {
            let (rt, s, mut r) = setup(operation);
            rt.apply(&[Change::Deleted { uri: SOURCE.into() }]).unwrap();
            r.revision = s.revision();
            let c = Cancellation::default();
            let files = Arc::new(FilesAtExit {
                seen: 0.into(),
                event,
                cancel: c.clone(),
                rt,
            });
            let h = Handle {
                workspace: r.workspace_id.clone(),
                host: Arc::new(Adapter(s.handle_with_files(files.clone()), None)),
            };
            let result = Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, items(0, 1)));
            assert_eq!(files.seen.load(Ordering::Relaxed), 2);
            assert_eq!(result.status, expected);
            assert!(!result.complete && result.items.is_empty() && result.next_cursor.is_none());
        }
    }
}

// Mirror providers that validate their own page before collect checks it again.
struct Guarded(Page);
impl LanguageProvider for Guarded {
    fn describe(&self) -> Description {
        unreachable!()
    }
    fn attach(&self, _: &str, _: serde_json::Value, _: usize) -> Result<Handle> {
        unreachable!()
    }
    fn query(&self, h: &Handle, r: &Request, c: &Cancellation, send: &mut dyn FnMut(Page)) {
        send(Delivery::begin(h, r, c).finish(self.0.clone()));
    }
}

fn dependency_cases(operation: Operation, manifest: bool, outer: bool) {
    for (deny, advance, cancel, expected) in [
        (false, false, false, Status::Ok),
        (true, false, false, Status::Error),
        (false, true, false, Status::Stale),
        (true, true, false, Status::Stale),
        (true, true, true, Status::Cancelled),
        (true, false, true, Status::Cancelled),
    ] {
        let (rt, session, r) = setup(operation);
        let base = if manifest {
            session.handle_with_files(Arc::new(TargetFiles(|_: &str| {})))
        } else {
            session.handle()
        };
        let c = Cancellation::default();
        let reads = Arc::new(AtomicUsize::new(0));
        let read = {
            let token = c.clone();
            let reads = reads.clone();
            move || {
                if reads.fetch_add(1, Ordering::SeqCst) == 1 {
                    if advance {
                        rt.apply(&[Change::Saved {
                            uri: SOURCE.into(),
                            text: "new".into(),
                        }])
                        .unwrap();
                    }
                    if cancel {
                        token.cancel();
                    }
                    if deny {
                        return Err(Error::Denied);
                    }
                }
                Ok(Arc::<str>::from("😀run\r\n😀run"))
            }
        };
        let h = Handle {
            workspace: r.workspace_id.clone(),
            host: Arc::new(Adapter(base, Some(Box::new(read)))),
        };
        assert_eq!(h.has_manifest(), manifest);
        let mut rows = items(0, 2);
        for (line, row) in rows.iter_mut().enumerate() {
            row.uri = EXTERNAL.into();
            row.range.start.line = line as u32;
            row.range.end.line = line as u32;
        }
        let mut page = r.page(Status::Ok, rows);
        page.next_cursor = Some("more".into());
        page.complete = false;
        let output = if outer {
            collect(&Guarded(page.clone()), &h, &r, &c)
        } else {
            Delivery::begin(&h, &r, &c).finish(page.clone())
        };
        assert_eq!(
            reads.load(Ordering::SeqCst),
            if outer && expected == Status::Ok {
                4
            } else {
                2
            }
        );
        assert_eq!(
            output.status, expected,
            "{operation:?} deny={deny} advance={advance} cancel={cancel}"
        );
        if expected == Status::Ok {
            assert_eq!(output, page);
        } else {
            assert_eq!(output, r.page(expected, vec![]));
        }
    }
}

#[test]
fn manifest_dependency_revision_after_denial() {
    dependency_cases(Operation::Implementation, true, false);
}

#[test]
fn legacy_dependency_revision_after_denial() {
    for op in [
        Operation::Implementation,
        Operation::Definition,
        Operation::TypeDefinition,
    ] {
        dependency_cases(op, false, false);
    }
}

#[test]
fn collect_rechecks_guarded_dependencies() {
    for manifest in [true, false] {
        dependency_cases(Operation::Implementation, manifest, true);
    }
}

#[test]
fn cancelled_before_delivery_reads_no_source() {
    for operation in [
        Operation::Definition,
        Operation::References,
        Operation::Implementation,
    ] {
        let (rt, session, mut r) = setup(operation);
        rt.apply(&[Change::Deleted { uri: SOURCE.into() }]).unwrap();
        r.revision = session.revision();
        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let h = session.handle_with_files(Arc::new(TargetFiles(move |_: &str| {
            count.fetch_add(1, Ordering::SeqCst);
        })));
        let c = Cancellation::default();
        c.cancel();
        let provider = conformance::fixture_host().0;
        for page in [
            collect(&provider, &h, &r, &c),
            Delivery::begin(&h, &r, &c).finish(r.page(Status::Ok, items(0, 1))),
        ] {
            assert_eq!(page.status, Status::Cancelled);
            assert!(!page.complete && page.items.is_empty() && page.next_cursor.is_none());
        }
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }
}
