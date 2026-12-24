#![cfg(all(windows, feature = "sqlite"))]

use hyper_lsp_core::{shared::*, *};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const ROOT: &str = "file:///fixture/";
const SCOPE: &str = "W1/tree1/grant1";
const X: &str = "file:///fixture/x";
const Y: &str = "file:///fixture/y";
const DISK: u64 = 4_000_000;

struct CacheDir(PathBuf);
impl CacheDir {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "core-facts-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn open(&self) -> Runtime {
        Runtime::open_cached(SCOPE, ROOT, Arc::new(Budget::new(2_000_000)), &self.0, DISK).unwrap()
    }
}
impl Drop for CacheDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn save(uri: &str, text: &str) -> Change {
    Change::Saved {
        uri: uri.into(),
        text: text.into(),
    }
}
fn key(provider: &str) -> Analysis {
    Analysis {
        provider: provider.into(),
        version: 1,
        config: "debug".into(),
    }
}
fn install(rt: &Runtime, id: Analysis, calls: &Arc<AtomicUsize>) {
    let n = calls.clone();
    let prefix = format!("{}/{}/{}", id.provider, id.config, id.version);
    rt.install(id, 4096, move |_, text, _| {
        n.fetch_add(1, Ordering::SeqCst);
        // Persist just the first identifier, never the full input.
        Ok(format!("{prefix}:{}", text.split_whitespace().next().unwrap()).into_bytes())
    })
    .unwrap();
}
fn read(s: &Session, id: &Analysis, uri: &str) -> Result<String> {
    let v = s.view(id, uri)?;
    let bytes = s.facts(&v, &Cancellation::default())?;
    Ok(String::from_utf8(bytes.as_slice().to_vec()).unwrap())
}

#[test]
fn restart_requires_authorized_text_and_only_extracts_changed_files() {
    let dir = CacheDir::new();
    for (x, expected) in [
        ("alpha private-source-marker", 2),
        ("alpha private-source-marker", 0),
        ("bravo private-source-marker", 1),
    ] {
        let rt = dir.open();
        let p = key("p");
        let calls = Arc::new(AtomicUsize::new(0));
        install(&rt, p.clone(), &calls);
        let a = rt.session("a").unwrap();
        assert_eq!(read(&a, &p, X), Err(Error::Missing));
        assert_eq!(read(&a, &p, "file:///other/x"), Err(Error::Denied));
        rt.apply(&[save(X, x), save(Y, "other file")]).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(read(&a, &p, X).unwrap(), format!("p/debug/1:{}", &x[..5]));
        assert_eq!(read(&a, &p, Y).unwrap(), "p/debug/1:other");
        assert_eq!(calls.load(Ordering::SeqCst), expected);
        let stats = rt.cache_stats().unwrap();
        assert_eq!(stats.hits, 2 - expected as u64);
        assert_eq!(stats.writes, expected as u64);
        assert_eq!(read(&a, &p, Y).unwrap(), "p/debug/1:other");
        assert_eq!(rt.cache_stats().unwrap().hits, stats.hits);
    }
}
