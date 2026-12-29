// Isolated provider. A single existing fact contains the complete file symbols.
use super::*;
use crate::{Document, Position, Range};
use std::sync::atomic::{AtomicBool, AtomicUsize};
const ROOT: &str = "file:///symbols/";
const TAIL: usize = 228;
fn path(i: usize) -> String {
    format!("{ROOT}{i:05}")
}
const TEXT: &str = "😀Äbc\n😀Äbc";
const NOISE: &str = "other";
fn digest(text: &str) -> [u8; 32] {
    source_digest(text.as_bytes()).unwrap()
}
struct Inventory {
    n: usize,
    epoch: AtomicUsize,
    reads: AtomicUsize,
    visits: AtomicUsize,
    deny: AtomicBool,
}
impl Inventory {
    fn text(&self, u: &str) -> Result<&'static str> {
        let i = u
            .strip_prefix(ROOT)
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(Error::Denied)?;
        if self.deny.load(Ordering::Acquire) || i >= self.n + TAIL {
            return Err(Error::Denied);
        }
        Ok(if i < self.n { NOISE } else { TEXT })
    }
}
impl WorkspaceFiles for Inventory {
    fn trusted_epoch(&self) -> Option<u64> {
        let e = self.epoch.load(Ordering::Acquire);
        (e > 0).then_some(e as u64)
    }
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for i in 0..self.n + TAIL {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            self.visits.fetch_add(1, Ordering::Relaxed);
            f(&path(i))?
        }
        Ok(())
    }
    fn read(&self, u: &str) -> Result<Arc<str>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(self.text(u)?.into())
    }
    fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
        Ok(Some(digest(self.text(u)?)))
    }
}
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
struct Row {
    matched: String,
    display: String,
    kind: String,
    range: Range,
}
fn rows(text: &str) -> Vec<Row> {
    text.lines()
        .enumerate()
        .map(|(i, line)| {
            let name = line.trim_start_matches('😀');
            let start = Position {
                line: i as u32,
                character: (line.len() != name.len()) as u32 * 2,
            };
            Row {
                matched: name.into(),
                display: format!("{name}({i})"),
                kind: "method".into(),
                range: Range {
                    start,
                    end: Position {
                        character: line.encode_utf16().count() as u32,
                        ..start
                    },
                },
            }
        })
        .collect()
}
fn bind(s: &Arc<Session>, f: &Arc<Inventory>) -> BoundFiles {
    BoundFiles {
        binding: Arc::new(()),
        session: s.clone(),
        revision: s.revision(),
        epoch: f.trusted_epoch(),
        stale: false.into(),
        files: f.clone(),
    }
}
fn consume(h: &BoundFiles, p: &CandidateScope, u: &str, c: &Cancellation) -> Result<Vec<Row>> {
    let snap = h.read_cached_facts("s", &p.analysis, u, c)?;
    let f = snap.facts.ok_or(Error::Unavailable)?;
    serde_json::from_slice(f.as_slice()).map_err(|_| Error::Invalid)
}
#[test]
fn ready_reads_persisted_rows_without_source() {
    let dir = std::env::temp_dir().join(format!(
        "scope-symbols-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    {
        let budget = Arc::new(Budget::new(100_000_000));
        let rt =
            Runtime::open_managed("test/tree/grant", ROOT, budget.clone(), &dir, 3 << 30).unwrap();
        let id = Analysis {
            provider: "fixture".into(),
            config: "symbols".into(),
            version: 1,
        };
        rt.install_elastic(id.clone(), |_, text, _, w| {
            let r = rows(text);
            let mut keys = vec!["sealed".to_string()];
            for item in &r {
                for ch in item.matched.to_lowercase().chars() {
                    keys.push(format!("s:{ch}"));
                }
            }
            w.candidate_keys(&keys)?;
            w.append(&serde_json::to_vec(&r).unwrap())
        })
        .unwrap();
        let s = rt.session("s").unwrap();
        let c = Cancellation::default();
        let n = 100;
        let files = Arc::new(Inventory {
            n,
            epoch: 1.into(),
            reads: 0.into(),
            visits: 0.into(),
            deny: false.into(),
        });
        for start in (0..n + TAIL).step_by(32) {
            let batch = (start..(start + 32).min(n + TAIL))
                .map(path)
                .collect::<Vec<_>>();
            rt.apply(
                &batch
                    .iter()
                    .map(|u| Change::Saved {
                        uri: u.clone(),
                        text: files.text(u).unwrap().into(),
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            s.facts_batch(
                &batch
                    .iter()
                    .map(|u| s.view(&id, u).unwrap())
                    .collect::<Vec<_>>(),
                &c,
            )
            .unwrap();
            rt.release_saved(
                &s,
                s.revision(),
                &batch.iter().map(String::as_str).collect::<Vec<_>>(),
                &c,
            )
            .unwrap();
        }
        let h = bind(&s, &files);
        let p = h.calibrate("s", &id, &c).unwrap().unwrap();
        assert_eq!(consume(&h, &p, &path(n), &c).unwrap(), rows(TEXT));
        assert_eq!(
            files.reads.load(Ordering::Relaxed),
            0,
            "ready projection unexpectedly read source"
        );
        let _doc = Document {
            uri: path(n),
            version: 2,
        };
    }
    std::fs::remove_dir_all(dir).unwrap();
}
