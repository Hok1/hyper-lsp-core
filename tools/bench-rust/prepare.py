"""Apply a Core-only experiment to disposable CI checkouts."""
from pathlib import Path
import os
assert os.environ.get('GITHUB_ACTIONS')=='true'
assert Path("target/rust/tests/manifest.rs").exists()
def patch(path, old, new):
    p = Path(path)
    body = p.read_text(encoding="utf8")
    assert body.count(old)==1, (path, old)
    p.write_text(body.replace(old,new), encoding="utf8")
def append(path, data):
    with open(path,'a',encoding='utf8') as f:
        f.write('\n'+data+'\n')
pin = '6b9d646ab812585ccf73ab273484b62bfbf13b39'
url = 'https://github.com/Hok1/hyper-lsp-core'
patch('target/rust/Cargo.toml',f'git = "{url}", rev = "{pin}"','path = "../.."')
patch('target/rust/Cargo.lock',f'source = "git+{url}?rev={pin}#{pin}"\n','')
s='src/shared.rs'
db='src/index/store.rs'
root=Path('target/project/examples/epoch')
patch(s,"struct State {","struct State {\n    projection:Weak<()>,")
patch(s,"pub trait WorkspaceFiles: Send + Sync {","pub trait WorkspaceFiles: Send + Sync {\n    fn trusted_epoch(&self)->Option<u64>{None}")
patch(s,"struct BoundFiles {","struct BoundFiles {\n    epoch:Option<u64>,")
patch(s,"host: Arc::new(BoundFiles {","host: Arc::new(BoundFiles {\n                epoch:files.trusted_epoch(),")
patch(s,"|| !self.files.current()", "|| !self.files.current() || self.files.trusted_epoch()!=self.epoch")
append(s,(root/'coverage.inc').read_text(encoding='utf8'))
append(db,(root/'store.inc').read_text(encoding='utf8'))
patch(db,'tx.execute("DELETE FROM shared_facts_v1", [])?;', '''tx.execute("DELETE FROM shared_facts_v1", [])?;
        tx.execute_batch("DROP TABLE IF EXISTS candidate_lookup; DROP TABLE IF EXISTS candidate_doc;")?;''')
r='target/rust/src/core.rs'
patch(r,"pub struct RustProvider {","""pub struct RustProvider {
    pub experiment: Option<(hyper_lsp_core::shared::Coverage,hyper_lsp_core::shared::Analysis,String,Arc<std::sync::atomic::AtomicUsize>)>,""")
patch(r,'        shared: None,','        shared: None, experiment: None,')
patch(r,'            h.visit_files(&r.session_id, r.revision, c, &mut accept)?;', '''            let mut used=false;
            if let (Some(conn),Some((proof,analysis,key,count)))=(&self.shared,&self.experiment)
                && completion.is_none() && r.operation==Operation::Definition && r.session_id=="a"
                && conn.spec==*analysis && let Some(d)=&r.document && d.version==1
            {
                let paths=proof.candidates(r.revision,c,std::slice::from_ref(key))?;
                if paths.binary_search(&d.uri).is_ok(){
                    for path in paths {
                        count.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
                        accept(&path)?;
                    }
                    used=true;
                }
            }
            if !used { h.visit_files(&r.session_id,r.revision,c,&mut accept)?; }''')
Path('target/rust/tests/proof.rs.in').write_text(Path('tools/bench-rust/proof.rs').read_text(encoding='utf8'),encoding='utf8')
append('target/rust/tests/manifest.rs','mod proof { include!("proof.rs.in"); }')
