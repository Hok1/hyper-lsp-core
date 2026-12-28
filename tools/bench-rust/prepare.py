"""Only in the disposable CI checkout. No changes to production pins or source."""
from pathlib import Path
assert Path("target/rust/tests/manifest.rs").exists()
def patch(path, old, new):
    p = Path(path)
    body = p.read_text(encoding="utf8")
    assert body.count(old)==1, (path, old)
    p.write_text(body.replace(old,new), encoding="utf8")
pin = '6b9d646ab812585ccf73ab273484b62bfbf13b39'
url = 'https://github.com/Hok1/hyper-lsp-core'
patch('target/rust/Cargo.toml',f'git = "{url}", rev = "{pin}"','path = "../.."')
patch('target/rust/Cargo.lock',f'source = "git+{url}?rev={pin}#{pin}"\n','')
patch('src/host.rs','pub trait HostServices: Send + Sync {','''pub trait HostServices: Send + Sync {
    fn visit_definition_inputs(&self, _q:&crate::Request, _id:&crate::shared::Analysis,
        _c:&Cancellation, _visit:&mut dyn FnMut(&str)->Result<()>) -> Result<bool> {
        Ok(false)
    }
''')
patch('src/shared.rs','pub trait WorkspaceFiles: Send + Sync {','''pub trait WorkspaceFiles: Send + Sync {
    fn trusted_epoch(&self) -> Option<u64> { None }
    fn definition_inputs(&self, _q:&crate::Request, _id:&Analysis) -> Option<(u64,Arc<[String]>)> { None }
''')
patch('src/shared.rs','impl HostServices for BoundFiles {','''impl HostServices for BoundFiles {
    fn visit_definition_inputs(&self, q:&crate::Request, id:&Analysis, c:&Cancellation,
        visit:&mut dyn FnMut(&str)->Result<()>) -> Result<bool> {
        if q.operation != crate::Operation::Definition || q.contract!="H1" { return Ok(false) }
        if q.workspace_id!=self.session.rt.scope || q.session_id!=self.session.id { return Err(Error::Denied) }
        let check=|| {
            self.check(&q.session_id)?;
            let state=self.session.rt.state.lock().unwrap();
            self.validate(&state,c)?;
            if q.revision!=self.revision {return Err(Error::Stale)}
            if !state.analyzers.get(&id.provider).is_some_and(|a|a.id==*id) {return Err(Error::Denied)}
            Ok(())
        };
        check()?;
        let Some(epoch)=self.files.trusted_epoch() else {check()?; return Ok(false)};
        let Some((bound,paths))=self.files.definition_inputs(q,id) else {check()?; return Ok(false)};
        let valid=|| {
            if epoch!=bound || self.files.trusted_epoch()!=Some(epoch) {return Err(Error::Stale)}
            check()
        };
        valid()?;
        if paths.is_empty() || paths.windows(2).any(|p|p[0]>=p[1]) ||
            !q.document.as_ref().is_some_and(|d|paths.binary_search(&d.uri).is_ok()) {return Err(Error::Invalid)}
        for u in paths.iter() {
            valid()?;
            self.session.rt.host.check(u)?;
            visit(u)?;
        }
        valid()?;
        Ok(true)
    }
''')
# Keep the real provider's accept(), Cargo traversal, parsing, semantic query and delivery.
patch('target/rust/src/core.rs','            h.visit_files(&r.session_id, r.revision, c, &mut accept)?;', '''            let scoped=if let Some(conn)=&self.shared && completion.is_none() {
                h.visit_definition_inputs(r,&conn.spec,c,&mut accept)?
            } else {false};
            if !scoped { h.visit_files(&r.session_id,r.revision,c,&mut accept)?; }''')
Path('target/rust/tests/proof.rs.in').write_text(Path('tools/bench-rust/proof.rs').read_text(encoding='utf8'),encoding='utf8')
with Path('target/rust/tests/manifest.rs').open('a',encoding='utf8') as f:
    f.write('\nmod proof { include!("proof.rs.in"); }\n')
