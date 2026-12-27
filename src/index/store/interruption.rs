//! Process interruption only. No attempt to emulate a device losing power.
use crate::{
    Budget, Cancellation, Change, Error,
    shared::{Analysis, Runtime},
};
use std::{cell::Cell, path::Path, process, sync::Arc};

thread_local! {
    static STOP: Cell<bool> = const { Cell::new(false) };
}
pub(super) fn after_insert() {
    if STOP.get() {
        process::exit(71);
    }
}

const PHASE: &str = "HYPER_CORE_INTERRUPTION_PHASE";
const GRANT: &str = "work/tree/grant1";
fn open(dir: &Path, grant: &str) -> crate::Result<Runtime> {
    Runtime::open_cached(
        grant,
        "file:///test/",
        Arc::new(Budget::new(4_000_000)),
        dir,
        4_000_000,
    )
}

fn child(dir: &Path, phase: &str) -> ! {
    std::fs::create_dir(dir).unwrap();
    let rt = open(dir, GRANT).unwrap();
    let uris = ["file:///test/a", "file:///test/b"];
    rt.apply(&uris.map(|uri| Change::Saved {
        uri: uri.into(),
        text: "fixture".into(),
    }))
    .unwrap();
    let session = rt.session("reader").unwrap();
    for version in [1, 2] {
        let id = Analysis {
            provider: "probe".into(),
            config: "test".into(),
            version,
        };
        let before_write = version == 2 && phase == "before";
        rt.install(id.clone(), 800_000, move |uri, _, _| {
            if before_write && uri == uris[1] {
                process::exit(70);
            }
            // Force dirty pages beyond the SQLite page cache before COMMIT.
            let size = if version == 2 && uri == uris[0] {
                700_000
            } else {
                1
            };
            Ok(vec![version as u8; size])
        })
        .unwrap();
        let views = uris.map(|uri| session.view(&id, uri).unwrap());
        STOP.set(version == 2 && phase == "during");
        let rows = session
            .facts_batch(&views, &Cancellation::default())
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rt.cache_stats().unwrap().writes, 2 * u64::from(version));
    }
    process::exit(72)
}

#[test]
fn interrupted_batch_never_reopens_a_mixed_generation() {
    let path = |pid| std::env::temp_dir().join(format!("core-interrupted-{pid}"));
    if let Ok(phase) = std::env::var(PHASE) {
        child(&path(process::id()), &phase);
    }
    for (phase, code, expected) in [("before", 70, 1), ("during", 71, 1), ("after", 72, 2)] {
        let mut worker = process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "index::store::interruption::interrupted_batch_never_reopens_a_mixed_generation",
            ])
            .env(PHASE, phase)
            .spawn()
            .unwrap();
        let dir = path(worker.id());
        assert_eq!(worker.wait().unwrap().code(), Some(code));
        let journal = dir.join("index-v1.sqlite-journal");
        let bytes = journal.metadata().map_or(0, |m| m.len());
        assert_eq!(bytes > 512, phase == "during");
        for grant in [GRANT, "work/tree/grant2"] {
            match open(&dir, grant) {
                Err(Error::Denied) => {}
                Err(err) => panic!("{phase} {grant}: {err:?}"),
                Ok(rt) => panic!("{phase} {grant}: {:?}", rt.cache_stats()),
            }
        }
        // Only after the Core checks, allow SQLite to recover this test database.
        let db = rusqlite::Connection::open(dir.join("index-v1.sqlite")).unwrap();
        let integrity: String = db
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        let versions: (i64, i64, i64) = db
            .query_row(
                "SELECT count(*),min(version),max(version) FROM shared_facts_v1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(versions, (2, expected, expected));
        drop(db);
        assert!(matches!(open(&dir, GRANT), Err(Error::Denied)));
        println!("phase={phase} journal_bytes={bytes} rows_min_max={versions:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
