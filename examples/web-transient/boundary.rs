use hyper_lsp_core::{
    shared::{Analysis, Runtime, WorkspaceFiles, probe::AFTER_INSERT},
    *,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
const ROOT: &str = "file:///boundary/";
const PAIR: [&str; 2] = ["file:///boundary/a", "file:///boundary/b"];
struct Outside(Arc<AtomicUsize>);
impl WorkspaceFiles for Outside {
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for uri in PAIR {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if !self.current() {
                return Err(Error::Stale);
            }
            f(uri)?;
        }
        Ok(())
    }
    fn current(&self) -> bool {
        !matches!(self.0.load(SeqCst), 1 | 2)
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        if !PAIR.contains(&uri) {
            return Err(Error::Denied);
        }
        match self.0.load(SeqCst) {
            1 => Err(Error::Denied),
            2 => Err(Error::Stale),
            3 if uri == PAIR[0] => Ok("new".into()),
            _ => Ok("old".into()),
        }
    }
}
#[test]
fn no_commit_across_unserialized_authority_change() {
    let mut violations = Vec::new();
    for mode in 0..4 {
        let dir =
            std::env::temp_dir().join(format!("commit-boundary-{}-{mode}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let budget = Arc::new(Budget::new(1_000_000));
        let rt = Runtime::open_cached("W", ROOT, budget.clone(), &dir, 100_000_000).unwrap();
        let id = Analysis {
            provider: "synthetic".into(),
            version: 1,
            config: "fixed".into(),
        };
        rt.install(id.clone(), 256, |_, s, _| Ok(s.as_bytes().to_vec()))
            .unwrap();
        let state = Arc::new(AtomicUsize::new(0));
        let h = rt
            .session("S")
            .unwrap()
            .handle_with_files(Arc::new(Outside(state.clone())));
        let c = Cancellation::default();
        let mut batch = h.probe(&id, "S", h.revision(), &c, 32).unwrap();
        for uri in PAIR {
            let snap = h.read("S", uri).unwrap();
            assert_eq!(batch.read(uri, &snap).unwrap().as_slice(), b"old");
        }
        AFTER_INSERT.set(Some(Box::new(move || {
            // A distinct authority can change without ever entering Runtime.
            std::thread::spawn(move || state.store(mode, SeqCst))
                .join()
                .unwrap();
        })));
        let result = batch.finish();
        assert!(AFTER_INSERT.take().is_none());
        let writes = rt.cache_stats().unwrap().writes;
        println!("BOUNDARY mode={mode} finish={result:?} writes={writes}");
        if mode == 0 {
            assert_eq!((result, writes), (Ok(()), 2));
        } else if writes > 0 || result.is_ok() {
            violations.push(mode);
        }
        drop((h, rt));
        assert_eq!(budget.in_use(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    assert!(
        violations.is_empty(),
        "unauthorized or obsolete commits: {violations:?}"
    );
}
