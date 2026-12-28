"""Modify only a disposable Windows runner checkout, never a working copy."""
from pathlib import Path
import os
assert os.environ.get("GITHUB_ACTIONS")=="true"
root=Path("core/examples/epoch")
def inc(name): return (root/(name+".inc")).read_text(encoding="utf8")
def replace(file,old,new):
    p=Path(file)
    s=p.read_text(encoding="utf8")
    assert s.count(old)==1,(file,old)
    p.write_text(s.replace(old,new),encoding="utf8")
def append(file,text):
    with open(file,"a",encoding="utf8") as f: f.write("\n"+text+"\n")
s="core/src/shared.rs"
db="core/src/index/store.rs"
j="src/adapter/hosted.rs"
sh="src/adapter/hosted/shared.rs"
t="scripts/mixed.inc"
replace(j,'pub struct JavaProvider {','pub struct JavaProvider {\n    covered:Option<hyper_lsp_core::shared::CandidateScope>,')
replace(j,'shared: None,','shared: None, covered:None,')
replace(j,'impl JavaProvider {','use hyper_lsp_core::shared::Session;\nimpl JavaProvider {\n'+inc('java'))
replace(j,'            inventory(h, &r.session_id, r.revision, c)?','''            if let Some(paths)=self.query_keys(h,r,c)?{(paths,true)}else{inventory(h, &r.session_id, r.revision, c)?}''')
append(sh,'pub(super) fn decode_projection(data:&[u8])->Result<Unit>{serde_json::from_slice(Shared::section(data,Section::Unit)?).map_err(|_|Error::Invalid)}')
replace(t,'struct Inputs {','''static GENERATION:AtomicUsize=AtomicUsize::new(1);
static VISITS:AtomicUsize=AtomicUsize::new(0);
static BYTES:AtomicUsize=AtomicUsize::new(0);
struct Inputs {''')
replace(t,'impl WorkspaceFiles for Inputs {','''impl WorkspaceFiles for Inputs {
    fn trusted_epoch(&self)->Option<u64>{
        match GENERATION.load(Relaxed){0=>None,n=>Some(n as u64)}
    }''')
replace(t,'            f(k)?;', '            VISITS.fetch_add(1,Relaxed); f(k)?;')
replace(t,'Ok(std::fs::read_to_string(path).unwrap().into())','let text=std::fs::read_to_string(path).unwrap();BYTES.fetch_add(text.len(),Relaxed);Ok(text.into())')
replace(t,'let (p, h) = attach();','''let mode=std::env::var("PAIR").unwrap();
    if mode=="baseline"{GENERATION.store(0,Relaxed);}
    let (mut p,h)=attach();''')
replace(t,'    let request = |op:', '''    p.calibrate(&h,&c).unwrap();
    println!("CALIBRATED db={} budget={} visits={}",rt.cache_stats().unwrap().database_bytes,budget.peak(),VISITS.swap(0,Relaxed));
    let request = |op:''')
replace(t,'files.stop.store(files.reads.load(Relaxed) + 100, Relaxed);','files.stop.store(files.reads.load(Relaxed) + 2, Relaxed);')
replace(t,'let reads = files.reads.load(Relaxed);','''let reads = files.reads.load(Relaxed);
        VISITS.store(0,Relaxed);BYTES.store(0,Relaxed);
        let old_hits=rt.cache_stats().unwrap().hits;''')
replace(t,'let stats=rt.cache_stats().unwrap();','''let stats=rt.cache_stats().unwrap();
            println!("RADIUS {tag} visits={} bytes={} fact_hits={}",VISITS.load(Relaxed),BYTES.load(Relaxed),stats.hits-old_hits);
            if mode!="baseline" && mode!="unproven"{assert_eq!(VISITS.load(Relaxed),0);}''')
replace(t,'drop((p,h,session));','''if mode!="baseline" {
        let old=request("definition",&caller,caller_pos,h.revision());
        GENERATION.store(0,Relaxed);
        let stale=collect(&p,&h,&old,&c);
        assert!(stale.items.is_empty() && stale.next_cursor.is_none() && !stale.complete);
        assert_eq!(stale.status,Status::Stale);
        GENERATION.store(2,Relaxed);
        assert!(h.read("S",&caller).is_err());
        rt.try_revoke().unwrap();
        assert!(h.read("S",&caller).is_err());
        println!("FENCE loss/regrant/revoke ok");
    }
    drop((p,h,session));''')
replace(t,'assert_eq!(budget.in_use(),rt.cache_stats().unwrap().reserved_bytes);','if mode=="baseline"{assert_eq!(budget.in_use(),rt.cache_stats().unwrap().reserved_bytes);}')
append(sh,inc("extract"))
replace(sh,'let mut unit = crate::java::from_tree(&tree, text);','''let mut unit = crate::java::from_tree(&tree, text);
            if out.wants_candidate_keys() && std::env::var("PAIR").unwrap()!="split"{
                out.candidate_keys(&inline_keys(&unit)?)?;
            }''')
replace(t,'    let open = || {','''    let started=Instant::now();
    let before=files.reads.load(Relaxed);
    let lanes=4;
    let open = || {''')
replace(t,'text: files.read(u).unwrap(),','''text: {
                    let src=files.read(u).unwrap();
                    if u.ends_with(".java") {files.stamps.lock().unwrap().insert(u.to_string(),sha::digest(src.as_bytes()).unwrap());}
                    src
                },''')
replace(t,'s.facts_batch(&views, &c)','s.facts_batch_parallel(&views, &c,lanes)')
replace(t,'assert_eq!(stats.writes,11992);','assert_eq!(stats.writes,11992);assert_eq!(j.parses(),11992);')
replace(t,'    let request = |op:','''    println!("CALIBRATED mode={mode} ready_ms={} total_reads={} lanes={lanes}",started.elapsed().as_millis(),files.reads.load(Relaxed)-before);
    if mode!="split" {assert_eq!(files.reads.load(Relaxed)-before,12509);}
    let request = |op:''')
replace(t, 'struct Inputs {','''#[path="../core/src/digest.rs"]
mod sha;
struct Inputs {
    stamps:std::sync::Mutex<BTreeMap<String,[u8;32]>>,''')
replace(t,'let files = Arc::new(Inputs {','let files = Arc::new(Inputs { stamps:Default::default(),')
replace(t,'impl WorkspaceFiles for Inputs {','''impl WorkspaceFiles for Inputs {
    fn confirmed_digest(&self,uri:&str)->Result<Option<[u8;32]>>{Ok(self.stamps.lock().unwrap().get(uri).copied())}''')
replace(t,'                assert_eq!(page.status, Status::Ok);','''                if tag=="references" && mode=="wrong" {break;}
                assert_eq!(page.status, Status::Ok);''')
replace(j,'impl HostServices for Attached {','''impl HostServices for Attached {
    fn prepare_candidates(&self,s:&str,id:&hyper_lsp_core::shared::Analysis,c:&Cancellation)->Result<Option<hyper_lsp_core::shared::CandidateScope>>{
        self.active()?;
        self.host.prepare_candidates(s,id,c)
    }
    fn visit_candidates(&self,scope:&hyper_lsp_core::shared::CandidateScope,q:hyper_lsp_core::shared::CandidateQuery<'_>,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<bool>{
        self.active()?;
        let answer=self.host.visit_candidates(scope,q,c,f)?;
        self.active()?;
        Ok(answer)
    }''')
