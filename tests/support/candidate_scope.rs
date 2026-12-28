use super::*;

struct Inventory {
    epoch: AtomicUsize,
    visits: AtomicUsize,
}
impl WorkspaceFiles for Inventory {
    fn trusted_epoch(&self) -> Option<u64> {
        match self.epoch.load(Ordering::Acquire) {
            0 => None,
            e => Some(e as u64),
        }
    }
    fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        self.visits.fetch_add(1, Ordering::Relaxed);
        f(X)?;
        f(Y)
    }
    fn read(&self, _: &str) -> Result<Arc<str>> {
        Err(Error::Denied)
    }
}
// Red control: legacy callers can only enumerate every file.
trait BeforeScope {
    fn prepare_candidates(
        &self,
        session: &str,
        id: &Analysis,
        c: &Cancellation,
    ) -> Result<Option<()>>;
}
impl BeforeScope for Handle {
    fn prepare_candidates(&self, _: &str, _: &Analysis, _: &Cancellation) -> Result<Option<()>> {
        Ok(None)
    }
}

#[test]
fn ready_candidates_keep_drafts_and_require_language_proof() {
    let dir = CacheDir::new();
    let rt = dir.open();
    let id = key("java");
    rt.install_elastic(id.clone(), |_, text, _, out| {
        out.candidate_keys(&[text.into()])?;
        out.append(b"unit")
    })
    .unwrap();
    rt.apply(&[save(X, "other"), save(Y, "R/m")]).unwrap();
    let a = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let c = Cancellation::default();
    a.facts_batch(&[a.view(&id, X).unwrap(), a.view(&id, Y).unwrap()], &c)
        .unwrap();
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: X.into(),
            version: 2,
        },
        text: "draft implementation".into(),
    }])
    .unwrap();
    let files = Arc::new(Inventory {
        epoch: 1.into(),
        visits: 0.into(),
    });
    let ha = a.handle_with_files(files.clone());
    let hb = b.handle_with_files(files.clone());
    let sa = ha
        .prepare_candidates("a", &id, &c)
        .unwrap()
        .expect("ready scope");
    let sb = hb
        .prepare_candidates("b", &id, &c)
        .unwrap()
        .expect("ready scope");
    assert_eq!((sa, sb), ((), ()));
}
