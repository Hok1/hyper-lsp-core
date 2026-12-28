// Isolated CI experiment on #57's fixed, immutable workspace. This projector
// accepts only explicit members, local path dependencies and simple file modules.
// It cannot certify an arbitrary Cargo workspace or a Windows watcher.
use super::*;
use hyper_lsp_core::shared::{Analysis, Session};
use std::{
    collections::BTreeSet,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    time::Instant,
};

#[derive(Default)]
struct Trace {
    visits: usize,
    entries: usize,
    issued: usize,
    reads: Vec<String>,
    bytes: usize,
}
struct Proof {
    revision: u64,
    epoch: u64,
    id: Analysis,
    paths: Arc<[String]>,
}
struct Host {
    all: Inventory,
    epoch: AtomicU64,
    calibrated: OnceLock<Proof>,
    trusted: bool,
    trace: Mutex<Trace>,
}
impl WorkspaceFiles for Host {
    fn current(&self) -> bool {
        self.epoch.load(SeqCst) == 1
    }
    fn trusted_epoch(&self) -> Option<u64> {
        self.trusted.then(|| self.epoch.load(SeqCst))
    }
    fn definition_inputs(&self, q: &Request, id: &Analysis) -> Option<(u64, Arc<[String]>)> {
        let p = self.calibrated.get()?;
        if p.revision != q.revision
            || q.workspace_id != "w"
            || q.session_id != "a"
            || p.id != *id
            || q.operation != Operation::Definition
            || !q
                .document
                .as_ref()
                .is_some_and(|d| d.version == 1 && p.paths.binary_search(&d.uri).is_ok())
        {
            return None;
        }
        self.trace.lock().unwrap().issued += p.paths.len();
        Some((p.epoch, p.paths.clone()))
    }
    fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        self.trace.lock().unwrap().visits += 1;
        self.all.visit(c, &mut |uri| {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            self.trace.lock().unwrap().entries += 1;
            f(uri)
        })
    }
    fn read(&self, u: &str) -> Result<Arc<str>> {
        let text = self.all.read(u)?;
        let mut t = self.trace.lock().unwrap();
        t.reads.push(u.to_owned());
        t.bytes += text.len();
        Ok(text)
    }
}
impl Host {
    fn take(&self) -> Trace {
        std::mem::take(&mut *self.trace.lock().unwrap())
    }
    fn project(&self, s: &Session, id: &Analysis, c: &Cancellation) -> Option<Proof> {
        let epoch = self.trusted_epoch()?;
        let revision = s.revision();
        let mut all = BTreeSet::new();
        self.visit(c, &mut |u| {
            all.insert(u.to_owned());
            Ok(())
        })
        .ok()?;
        let mut keep = BTreeSet::new();
        let root = format!("{ROOT}Cargo.toml");
        let manifest = self.read(&root).ok()?.parse::<toml::Table>().ok()?;
        keep.insert(root);
        let workspace = manifest.get("workspace")?.as_table()?;
        if manifest.len() != 1 || workspace.len() != 1 {
            return None;
        }
        let members = workspace.get("members")?.as_array()?;
        let mut packages = BTreeMap::new();
        let mut edges = Vec::new();
        let mut pending = Vec::new();
        for member in members {
            let folder = member.as_str()?;
            if folder.is_empty()
                || !folder
                    .chars()
                    .all(|v| v.is_ascii_alphanumeric() || v == '-')
            {
                return None;
            }
            let path = format!("{ROOT}{folder}/Cargo.toml");
            let package = self.read(&path).ok()?.parse::<toml::Table>().ok()?;
            if package
                .keys()
                .any(|k| k != "package" && k != "dependencies")
            {
                return None;
            }
            let meta = package.get("package")?.as_table()?;
            if meta
                .keys()
                .any(|k| !matches!(k.as_str(), "name" | "edition" | "version"))
            {
                return None;
            }
            packages.insert(folder, meta.get("name")?.as_str()?.to_owned());
            if let Some(deps) = package.get("dependencies") {
                for (alias, dep) in deps.as_table()? {
                    let d = dep.as_table()?;
                    if d.keys().any(|k| k != "package" && k != "path") {
                        return None;
                    }
                    let dest = d.get("path")?.as_str()?.strip_prefix("../")?;
                    let name = d
                        .get("package")
                        .map(|v| v.as_str())
                        .unwrap_or(Some(alias))?;
                    edges.push((dest.to_owned(), name.to_owned()));
                }
            }
            keep.insert(path);
            let dir = format!("{ROOT}{folder}/src");
            let mut found = false;
            for entry in ["lib.rs", "main.rs"] {
                let file = format!("{dir}/{entry}");
                if all.contains(&file) {
                    pending.push((file, dir.clone()));
                    found = true;
                }
            }
            if !found {
                return None;
            }
        }
        for (folder, name) in edges {
            if packages.get(folder.as_str())? != &name {
                return None;
            }
        }
        if all
            .iter()
            .any(|u| u.ends_with("/Cargo.toml") && !keep.contains(u))
        {
            return None;
        }
        while let Some((file, dir)) = pending.pop() {
            if c.cancelled() || !keep.insert(file.clone()) {
                return None;
            }
            let source = self.read(&file).ok()?;
            if source.contains("include!") || source.contains("#[path") {
                return None;
            }
            let ast = syn::parse_file(&source).ok()?;
            for item in ast.items {
                match item {
                    syn::Item::Mod(m) => {
                        if m.content.is_some() || !m.attrs.is_empty() {
                            return None;
                        }
                        let next = format!("{dir}/{}", m.ident);
                        let flat = format!("{next}.rs");
                        let nested = format!("{next}/mod.rs");
                        let uri = match (all.contains(&flat), all.contains(&nested)) {
                            (true, false) => flat,
                            (false, true) => nested,
                            _ => return None,
                        };
                        pending.push((uri, next));
                    }
                    syn::Item::Macro(_) => return None,
                    _ => {}
                }
            }
        }
        // Negative control files are generated in a separate, non-member directory.
        // Do not use a guessed module set if another target or path is present.
        if all
            .iter()
            .any(|u| !keep.contains(u) && !u.starts_with(&format!("{ROOT}unrelated/")))
        {
            return None;
        }
        if !self.current()
            || self.trusted_epoch() != Some(epoch)
            || s.revision() != revision
            || c.cancelled()
        {
            return None;
        }
        Some(Proof {
            epoch,
            revision,
            id: id.clone(),
            paths: keep.into_iter().collect::<Vec<_>>().into(),
        })
    }
}

#[test]
fn paired() {
    for count in [100, 10_000] {
        let mut baseline = None;
        for case in ["legacy", "ready", "growth", "missing", "collision"] {
            let mut all = inventory();
            let extra = format!("{ROOT}api/src/extra.rs");
            if case == "growth" {
                let lib = format!("{ROOT}api/src/lib.rs");
                let body = format!("{}\nmod extra;\n", all.0[&lib]);
                all.0.insert(lib, body.into());
                all.0.insert(extra.clone(), "pub struct Added;".into());
            }
            if case == "missing" {
                all.0.remove(MODEL);
            }
            if case == "collision" {
                all.0.insert(
                    format!("{ROOT}api/src/model/mod.rs"),
                    "pub trait Render {}".into(),
                );
            }
            let related = all.0.len();
            for i in 0..count {
                all.0.insert(
                    format!("{ROOT}unrelated/{i}.rs"),
                    "pub trait Render {}".into(),
                );
            }
            let host = Arc::new(Host {
                all,
                epoch: AtomicU64::new(1),
                calibrated: OnceLock::new(),
                trusted: case != "legacy",
                trace: Mutex::default(),
            });
            let budget = Arc::new(Budget::new(32 << 20));
            let rt = Runtime::new("w", ROOT, budget.clone()).unwrap();
            let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
            let s = rt.session("a").unwrap();
            let c = Cancellation::default();
            let now = Instant::now();
            if let Some(proof) = host.project(&s, rust.analysis(), &c) {
                assert!(host.calibrated.set(proof).is_ok())
            }
            let calibration = host.take();
            let trusted = matches!(case, "ready" | "growth");
            assert_eq!(host.calibrated.get().is_some(), trusted);
            println!(
                "CALIBRATION {case} unrelated={count} entries={} reads={} bytes={} us={}",
                calibration.entries,
                calibration.reads.len(),
                calibration.bytes,
                now.elapsed().as_micros()
            );
            let (p, h) = rust
                .bind_with_files(s.clone(), host.clone(), 2 << 20)
                .unwrap();
            let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
            for round in 0..2 {
                let before = rust.parses();
                let start = Instant::now();
                let page = collect(&p, &h, &q, &c);
                let us = start.elapsed().as_micros();
                let trace = host.take();
                println!(
                    "PROBE {case} unrelated={count} round={round} full_visits={} entries={} issued={} reads={} bytes={} parses={} status={:?} complete={} direct={} us={us} peak_lease={}",
                    trace.visits,
                    trace.entries,
                    trace.issued,
                    trace.reads.len(),
                    trace.bytes,
                    rust.parses() - before,
                    page.status,
                    page.complete,
                    page.direct(&q).is_some(),
                    budget.peak()
                );
                assert_eq!(trace.visits, usize::from(!trusted));
                assert_eq!(trace.entries, if trusted { 0 } else { count + related });
                assert_eq!(trace.issued, if trusted { related } else { 0 });
                assert!(trace.reads.iter().all(|u| !u.contains("/unrelated/")));
                if case == "missing" {
                    assert_eq!(page.status, Status::Partial);
                    assert!(page.direct(&q).is_none())
                }
                if matches!(case, "ready" | "legacy" | "growth") {
                    assert_eq!(page.direct(&q).unwrap().uri, MODEL);
                    if case == "legacy" {
                        baseline = Some(page.items.clone())
                    } else {
                        assert_eq!(Some(&page.items), baseline.as_ref())
                    }
                    if case == "growth" {
                        assert!(trace.reads.contains(&extra))
                    }
                }
            }
            let cancelled = Cancellation::default();
            cancelled.cancel();
            assert_eq!(collect(&p, &h, &q, &cancelled).status, Status::Cancelled);
            host.epoch.store(2, SeqCst);
            let rejected = collect(&p, &h, &q, &c);
            assert!(!rejected.complete && rejected.items.is_empty());
            let blocked = host.take();
            assert!(blocked.reads.is_empty() && blocked.entries == 0 && blocked.issued == 0);
            drop((p, h, s, rust, rt));
            assert_eq!(budget.in_use(), 0);
            println!(
                "BLOCKED {case} unrelated={count} stale={:?} cancelled=true reads=0 exit=0",
                rejected.status
            );
        }
    }
}
