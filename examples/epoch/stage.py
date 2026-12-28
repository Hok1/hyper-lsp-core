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
replace(s,"struct State {","struct State {\n    projection:Weak<()>,")
replace(s,"pub trait WorkspaceFiles: Send + Sync {","pub trait WorkspaceFiles: Send + Sync {\n    fn trusted_epoch(&self)->Option<u64>{None}")
replace(s,"struct BoundFiles {","struct BoundFiles {\n    epoch:Option<u64>,")
replace(s,"host: Arc::new(BoundFiles {","host: Arc::new(BoundFiles {\n                epoch:files.trusted_epoch(),")
replace(s,"|| !self.files.current()", "|| !self.files.current() || self.files.trusted_epoch()!=self.epoch")
append(s,inc("coverage"))
append(db,inc("store"))
replace(db,'tx.execute("DELETE FROM shared_facts_v1", [])?;', '''tx.execute("DELETE FROM shared_facts_v1", [])?;
        tx.execute_batch("DROP TABLE IF EXISTS candidate_lookup; DROP TABLE IF EXISTS candidate_doc;")?;''')
replace(j,'pub struct JavaProvider {','pub struct JavaProvider {\n    covered:Option<hyper_lsp_core::shared::Coverage>,')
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
    if matches!(mode.as_str(),"baseline"|"rowid"){GENERATION.store(0,Relaxed);}
    let (mut p,h)=attach();''')
replace(t,'    let request = |op:', '''    p.calibrate(session.clone(),files.clone(),&c,mode=="holes").unwrap();
    println!("CALIBRATED db={} budget={} visits={}",rt.cache_stats().unwrap().database_bytes,budget.peak(),VISITS.swap(0,Relaxed));
    let request = |op:''')
replace(t,'files.stop.store(files.reads.load(Relaxed) + 100, Relaxed);','files.stop.store(files.reads.load(Relaxed) + 2, Relaxed);')
replace(t,'let reads = files.reads.load(Relaxed);','''let reads = files.reads.load(Relaxed);
        VISITS.store(0,Relaxed);BYTES.store(0,Relaxed);
        let old_hits=rt.cache_stats().unwrap().hits;''')
replace(t,'let stats=rt.cache_stats().unwrap();','''let stats=rt.cache_stats().unwrap();
            println!("RADIUS {tag} visits={} bytes={} fact_hits={}",VISITS.load(Relaxed),BYTES.load(Relaxed),stats.hits-old_hits);
            if !matches!(mode.as_str(),"baseline"|"rowid"){assert_eq!(VISITS.load(Relaxed),0);}''')
replace(t,'drop((p,h,session));','''if !matches!(mode.as_str(),"baseline"|"rowid") {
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
replace(t,'assert_eq!(budget.in_use(),rt.cache_stats().unwrap().reserved_bytes);','if matches!(mode.as_str(),"baseline"|"rowid"){assert_eq!(budget.in_use(),rt.cache_stats().unwrap().reserved_bytes);}')
# Keep SQLite journal, page size, payload and all identity checks unchanged.
start='''index.0.execute_batch(
            "CREATE TABLE IF NOT EXISTS shared_facts_v1('''
replace(db,start,'''let ddl=
            "CREATE TABLE IF NOT EXISTS shared_facts_v1(''')
replace(db,'''PRIMARY KEY(uri,provider)) WITHOUT ROWID;",
        )?;''','''PRIMARY KEY(uri,provider)) WITHOUT ROWID;";
        if std::env::var("ROWID").unwrap()=="1"{
            index.0.execute_batch(&ddl.replace(" WITHOUT ROWID",""))?;
        }else{index.0.execute_batch(ddl)?;}''')
