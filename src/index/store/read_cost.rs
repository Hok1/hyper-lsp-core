use crate::{
    Budget, Cancellation, Change, Error, Result,
    shared::{Analysis, Runtime, WorkspaceFiles},
};
use rusqlite::{Connection, ffi};
use std::sync::Arc;

// Count executions of the live prepared statements and physical page reads.
// The cache holds only a handful of statements throughout this isolated test.
pub(super) fn counters(db: &Connection) -> (i32, i32) {
    let mut runs = 0;
    let (mut misses, mut high) = (0, 0);
    // SAFETY: the connection is live under the runtime lock. No statement is
    // modified, stepped or finalized during traversal. No pointer escapes.
    unsafe {
        let raw = db.handle();
        let mut stmt = ffi::sqlite3_next_stmt(raw, std::ptr::null_mut());
        while !stmt.is_null() {
            runs += ffi::sqlite3_stmt_status(stmt, ffi::SQLITE_STMTSTATUS_RUN, 0);
            stmt = ffi::sqlite3_next_stmt(raw, stmt);
        }
        assert_eq!(
            ffi::sqlite3_db_status(
                raw,
                ffi::SQLITE_DBSTATUS_CACHE_MISS,
                &mut misses,
                &mut high,
                0
            ),
            ffi::SQLITE_OK
        );
    }
    (runs, misses)
}

const URI: &str = "file:///test/x";
struct Files;
impl WorkspaceFiles for Files {
    fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        f(URI)
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        assert_eq!(uri, URI);
        Ok("text".into())
    }
}

#[test]
fn leased_read_cost() {
    let dir = std::env::temp_dir().join(format!("core-read-cost-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let id = Analysis {
        provider: "demo".into(),
        config: "test".into(),
        version: 1,
    };
    let c = Cancellation::default();
    let open =
        |budget| Runtime::open_cached("grant", "file:///test/", budget, &dir, 6_000_000).unwrap();
    for len in [800_000, 1_024] {
        {
            let rt = open(Arc::new(Budget::new(3_000_000)));
            rt.install_elastic(id.clone(), move |_, _, _, out| out.append(&vec![7; len]))
                .unwrap();
            rt.apply(&[Change::Saved {
                uri: URI.into(),
                text: "text".into(),
            }])
            .unwrap();
            rt.invalidate(&id, &[URI]).unwrap();
            let s = rt.session("s").unwrap();
            s.facts_batch(&[s.view(&id, URI).unwrap()], &c).unwrap();
        }
        for probe in [true, false] {
            let budget = Arc::new(Budget::new(600_000));
            let rt = open(budget.clone());
            rt.install_elastic(id.clone(), |_, _, _, _| panic!("unexpected reanalysis"))
                .unwrap();
            rt.apply(&[Change::Saved {
                uri: URI.into(),
                text: "text".into(),
            }])
            .unwrap();
            let s = rt.session("s").unwrap();
            let before = rt.cache_stats().unwrap().read_cost;
            let result = if probe {
                let h = s.handle_with_files(Arc::new(Files));
                h.read_cached_facts("s", &id, URI, &c).unwrap().facts
            } else {
                let result = s.facts(&s.view(&id, URI).unwrap(), &c);
                if len == 800_000 {
                    assert!(matches!(result, Err(Error::BudgetExceeded)));
                    None
                } else {
                    Some(result.unwrap())
                }
            };
            let after = rt.cache_stats().unwrap().read_cost;
            let (runs, misses) = (after.0 - before.0, after.1 - before.1);
            println!(
                "read-cost probe={probe} len={len} runs={runs} page_misses={misses} peak={}",
                budget.peak()
            );
            if len == 800_000 {
                assert!(result.is_none());
                // A premature BLOB read would require over 90 overflow pages.
                assert!(misses < 16);
            } else {
                assert_eq!(result.unwrap().as_slice(), &[7; 1024]);
                assert_eq!(runs, 1);
            }
            drop(s);
            drop(rt);
            assert_eq!(budget.in_use(), 0);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
