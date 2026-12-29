use super::*;
use std::sync::atomic::AtomicBool;
const MARKER: &str = "fixture/symbols/v1";
const TEXT: &str = "😀Äbc\n😀Äbc";
const NOISE: &str = "other";
struct Inventory {
    noise: usize,
    epoch: AtomicUsize,
    reads: AtomicUsize,
    visits: AtomicUsize,
    deny: AtomicBool,
}
fn path(i: usize) -> String {
    format!("{ROOT}{i:05}")
}
const TAIL: usize = 228;
impl Inventory {
    fn new(noise: usize) -> Arc<Self> {
        Arc::new(Self {
            noise,
            epoch: 1.into(),
            reads: 0.into(),
            visits: 0.into(),
            deny: false.into(),
        })
    }
    fn slot(&self, u: &str) -> Result<usize> {
        let i = u
            .strip_prefix(ROOT)
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or(Error::Denied)?;
        if self.deny.load(Ordering::Acquire) || i >= self.noise + TAIL || u != path(i) {
            return Err(Error::Denied);
        }
        Ok(usize::from(i >= self.noise))
    }
    fn text(&self, u: &str) -> Result<&'static str> {
        Ok([NOISE, TEXT][self.slot(u)?])
    }
}
impl WorkspaceFiles for Inventory {
    fn trusted_epoch(&self) -> Option<u64> {
        let e = self.epoch.load(Ordering::Acquire);
        (e > 0).then_some(e as u64)
    }
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for i in 0..self.noise + TAIL {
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
        Ok(Some(STAMPS[self.slot(u)?]))
    }
}
const STAMPS: [[u8; 32]; 2] = [
    [
        217, 41, 138, 16, 209, 176, 115, 88, 55, 220, 75, 216, 93, 172, 100, 27, 15, 60, 239, 39,
        164, 126, 93, 83, 165, 79, 47, 63, 91, 47, 207, 250,
    ],
    [
        197, 118, 37, 171, 163, 247, 84, 90, 210, 165, 123, 186, 140, 136, 252, 247, 114, 27, 246,
        210, 49, 244, 64, 27, 155, 106, 64, 33, 237, 203, 69, 29,
    ],
];
#[test]
fn verified_saved_hits_do_not_read_sources() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("fixture");
    rt.install_elastic(id.clone(), |_, _, _, w| {
        w.candidate_keys(&[MARKER.into()])?;
        w.append(b"opaque")
    })
    .unwrap();
    let s = rt.session("s").unwrap();
    let c = Cancellation::default();
    let files = Inventory::new(0);
    let u = path(0);
    rt.apply(&[save(&u, TEXT)]).unwrap();
    s.facts(&s.view(&id, &u).unwrap(), &c).unwrap();
    let h = s.handle_with_files(files.clone());
    let snap = h.read_cached_facts("s", &id, &u, &c).unwrap();
    assert_eq!(snap.facts.unwrap().as_slice(), b"opaque");
    assert_eq!(
        files.reads.load(Ordering::Relaxed),
        0,
        "saved payload reread source"
    );
}
