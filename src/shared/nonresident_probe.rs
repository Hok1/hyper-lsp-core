//! Disposable measurements. No public API.
use super::*;
use crate::index::store::WRITES;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

const ROOT: &str = "file:///probe/";
struct Files {
    root: PathBuf,
    previous: Mutex<Option<Weak<str>>>,
    reads: AtomicUsize,
}
impl Files {
    fn empty(&self) {
        assert!(
            self.previous
                .lock()
                .unwrap()
                .as_ref()
                .and_then(Weak::upgrade)
                .is_none()
        );
    }
}
impl WorkspaceFiles for Files {
    fn visit(&self, _: &Cancellation, _: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        Err(Error::Unavailable)
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        self.empty();
        let name = uri.strip_prefix(ROOT).ok_or(Error::Denied)?;
        if name.len() != 3 || !name.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::Denied);
        }
        let text: Arc<str> = fs::read_to_string(self.root.join(name)).unwrap().into();
        self.reads.fetch_add(1, Ordering::Relaxed);
        *self.previous.lock().unwrap() = Some(Arc::downgrade(&text));
        Ok(text)
    }
}

fn group(
    h: &BoundFiles,
    id: &Analysis,
    uris: &[String],
    c: &Cancellation,
) -> Result<Vec<Arc<Facts>>> {
    if uris.len() == 1 {
        return Ok(vec![h.file_facts("a", id, &uris[0], c)?]);
    }
    if !(2..=32).contains(&uris.len()) {
        return Err(Error::Invalid);
    }
    h.check("a")?;
    let rt = &h.session.rt;
    let _scratch = h.reserve(
        uris.len() * (size_of::<Arc<Facts>>() + size_of::<(usize, [u8; 32])>())
            + uris.len().next_power_of_two().max(4)
                * size_of::<(&Analysis, &str, &[u8; 32], &[u8], [u8; 32])>(),
    )?;
    let mut rows = Vec::with_capacity(uris.len());
    let mut pending = Vec::with_capacity(uris.len());
    for (i, uri) in uris.iter().enumerate() {
        h.check("a")?;
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if uris[..i].contains(uri) {
            return Err(Error::Invalid);
        }
        match h.session.view(id, uri) {
            Err(Error::Missing) => {}
            Err(e) => return Err(e),
            Ok(_) => return Err(Error::Conflict),
        }
        let mut digest = None;
        rows.push(h.transient(id, uri, c, Some(&mut digest))?.facts);
        if let Some(hash) = digest {
            pending.push((i, hash));
        }
    }
    h.check("a")?;
    let mut state = rt.state.lock().unwrap();
    h.validate(&state, c)?;
    let store = state.store.as_mut().ok_or(Error::Unavailable)?;
    if !pending.is_empty() {
        store.save_rows(
            pending
                .iter()
                .map(|(i, hash)| (id, uris[*i].as_str(), hash, rows[*i].as_slice())),
            c,
        )?;
    }
    drop(state);
    h.check("a")?;
    if c.cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(rows)
}

#[test]
#[ignore = "isolated release probe"]
fn compare() {
    let root = std::env::temp_dir().join(format!("transient-probe-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let uris: Vec<_> = (0..101).map(|i| format!("{ROOT}{i:03}")).collect();
    for i in 0..101 {
        fs::write(root.join(format!("{i:03}")), vec![b'a'; 32768]).unwrap();
    }
    let id = Analysis {
        provider: "opaque".into(),
        config: "fixed".into(),
        version: 1,
    };
    let c = Cancellation::default();
    for (round, order) in [[1, 8, 32], [32, 1, 8], [8, 32, 1]].into_iter().enumerate() {
        for width in order {
            let cache = root.join(format!("db-{round}-{width}"));
            for (phase, expected) in [("cold", 101usize), ("warm", 0), ("edit", 1)] {
                let changed = if phase == "edit" { b'b' } else { b'a' };
                fs::write(root.join("050"), vec![changed; 32768]).unwrap();
                let budget = Arc::new(Budget::new(1_000_000));
                let files = Arc::new(Files {
                    root: root.clone(),
                    previous: Mutex::new(None),
                    reads: 0.into(),
                });
                let calls = Arc::new(AtomicUsize::new(0));
                let count = calls.clone();
                let rt =
                    Runtime::open_cached("tree/grant", ROOT, budget.clone(), &cache, 10_000_000)
                        .unwrap();
                rt.install_elastic(id.clone(), move |_, text, _, out| {
                    count.fetch_add(1, Ordering::Relaxed);
                    out.append(&[text.as_bytes()[0]; 8192])
                })
                .unwrap();
                let peer = rt.session("b").unwrap();
                let epoch = peer.revision();
                let session = rt.session("a").unwrap();
                let h = BoundFiles {
                    revision: session.revision(),
                    session,
                    files: files.clone(),
                };
                WRITES.set((0, 0, 0));
                let start = Instant::now();
                for chunk in uris.chunks(width) {
                    let rows = group(&h, &id, chunk, &c).unwrap();
                    assert_eq!(rows.len(), chunk.len());
                    for (uri, row) in chunk.iter().zip(rows) {
                        let marker = if uri.ends_with("050") { changed } else { b'a' };
                        assert_eq!(row.as_slice(), &[marker; 8192]);
                    }
                }
                let us = start.elapsed().as_micros();
                let (n, write_us, commit_us) = WRITES.get();
                files.empty();
                assert_eq!(peer.revision(), epoch);
                assert!(h.list().is_empty());
                assert_eq!(files.reads.load(Ordering::Relaxed), 101);
                assert_eq!(calls.load(Ordering::Relaxed), expected);
                let stats = rt.cache_stats().unwrap();
                assert_eq!(
                    (stats.writes, stats.hits, stats.last_error),
                    (expected as u64, 101 - expected as u64, None)
                );
                drop((h, peer, rt));
                assert_eq!(budget.in_use(), 0);
                println!(
                    "probe r={round} w={width} {phase} us={us} n={n} save={write_us} commit={commit_us} peak={} db={}",
                    budget.peak(),
                    stats.database_bytes
                );
                assert_eq!(n, expected.div_ceil(width));
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}
