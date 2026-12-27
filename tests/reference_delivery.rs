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

// Same callbacks with no snapshot-manifest guarantee, as on a legacy host.
struct Legacy(Handle);
impl HostServices for Legacy {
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

fn setup() -> (Runtime, Arc<Session>, Request) {
    let mut r: Request =
        serde_json::from_value(
            serde_json::from_str::<serde_json::Value>(include_str!("../docs/fixtures.json"))
                .unwrap()["request"]
                .clone(),
        )
        .unwrap();
    let rt = Runtime::new(
        &r.workspace_id,
        "file:///fixture/",
        Arc::new(Budget::new(2_000_000)),
    )
    .unwrap();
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
    r.operation = Operation::References;
    r.include_declaration = Some(false);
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
    let (_, session, r) = setup();
    let dir = std::env::temp_dir().join(format!("core-delivery-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for file in ["A.java", "B.java"] {
        std::fs::write(dir.join(file), "😀run\r\n".repeat(5003)).unwrap();
    }
    let files = Arc::new(Files {
        dir,
        reads: 0.into(),
    });
    let legacy = Handle {
        workspace: r.workspace_id.clone(),
        host: Arc::new(Legacy(session.handle_with_files(files.clone()))),
    };
    let bound = session.handle_with_files(files.clone());
    let c = Cancellation::default();
    let mut counts = vec![];
    for h in [&legacy, &bound] {
        let mut elapsed = std::time::Duration::ZERO;
        let mut delivered = 0;
        for first in (0..10006).step_by(200) {
            let expected = items(first, (10006 - first).min(200));
            let page = r.page(Status::Ok, expected.clone());
            let start = Instant::now();
            let result = Delivery::begin(h, &r, &c).finish(page);
            elapsed += start.elapsed();
            assert_eq!(result.status, Status::Ok);
            assert_eq!(result.items, expected);
            delivered += result.items.len();
        }
        let reads = files.reads.swap(0, Ordering::Relaxed);
        println!(
            "manifest={} delivered={delivered} target_reads={reads} elapsed={elapsed:?}",
            h.has_manifest()
        );
        counts.push(reads);
    }
    std::fs::remove_dir_all(&files.dir).unwrap();
    assert_eq!(counts, [10006, 102]);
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
    let (rt, session, mut r) = setup();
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

#[test]
fn repeated_target_keeps_every_utf16_endpoint_and_path_check() {
    let (_, session, r) = setup();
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

#[test]
fn cancel_revoke_or_edit_during_manifest_reads_discards_the_whole_page() {
    for (action, expected) in [
        ("cancel", Status::Cancelled),
        ("revoke", Status::Stale),
        ("edit", Status::Stale),
    ] {
        let (rt, session, r) = setup();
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
