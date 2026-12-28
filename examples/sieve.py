"""Disposable runner only. No changes to the product SDK. Never use real caches."""
from pathlib import Path
def edit(path,old,new):
    p=Path(path)
    s=p.read_text()
    assert s.count(old)==1,(path,old)
    p.write_text(s.replace(old,new))
shared="core/src/shared.rs"
store="core/src/index/store.rs"
java="src/adapter/hosted/shared.rs"

with open(shared,"a") as f:
    f.write("""
pub static PROJECT: std::sync::OnceLock<fn(&[u8])->Option<Vec<u8>>> = std::sync::OnceLock::new();
pub static SKIPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static FALLBACKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
""")
edit(store,'PRIMARY KEY(uri,provider)) WITHOUT ROWID;",','''PRIMARY KEY(uri,provider)) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS hints(uri TEXT,provider TEXT,version INTEGER,config TEXT,source BLOB,payload BLOB,checksum BLOB,PRIMARY KEY(uri,provider));
            CREATE TRIGGER IF NOT EXISTS forget_hint AFTER DELETE ON shared_facts_v1 BEGIN DELETE FROM hints WHERE uri=old.uri AND provider=old.provider; END;",''')
edit(store,'let count = checked.len();','''let mut sizes = 0u64;
        let hints = checked.iter().map(|&(id,uri,source,data,_)| -> Result<_> {
            let Some(payload) = crate::shared::PROJECT.get().and_then(|project|project(data)) else{return Ok(None)};
            sizes+=payload.len() as u64;
            let hash=self.checksum(id,uri,source,&payload)?;
            Ok(Some((payload,hash)))
        }).collect::<Result<Vec<_>>>()?;
        let count = checked.len();''')
edit(store,'self.admit(growth)?;', 'self.admit(growth+sizes*2)?;')
edit(store,'for (id, uri, source, data, checksum) in checked {','''for ((id, uri, source, data, checksum),hint) in checked.into_iter().zip(hints) {
                tx.execute("DELETE FROM hints WHERE uri=?1 AND provider=?2",params![uri,id.provider])?;
                if let Some((payload,hash))=hint {
                    tx.execute("INSERT INTO hints VALUES(?1,?2,?3,?4,?5,?6,?7)", params![uri,id.provider,id.version,id.config,source.as_slice(),payload,hash.as_slice()])?;
                }''')
# Only the explicit probe branch of the disposable adapter asks for projections.
edit(store,'let Some(len) = self.payload_len(id, uri, source)? else {','''if crate::shared::PROJECT.get().is_some() {
            let Some(mut lease)=budget.reserve_spare(64*1024).ok() else {return Ok(None)};
            let row = self.index.0.prepare_cached("SELECT payload,checksum FROM hints WHERE uri=?1 AND provider=?2 AND version=?3 AND config=?4 AND source=?5 AND length(payload)<65000 AND length(checksum)=32")?
                .query_row(params![uri,id.provider,id.version,id.config,source.as_slice()],|r|Ok((r.get::<_,Vec<u8>>(0)?,r.get::<_,Vec<u8>>(1)?))).optional()?;
            if let Some((bytes,hash))=row {
                if self.checksum(id,uri,source,&bytes)?.as_slice()==hash.as_slice(){return Ok(Some((bytes,lease)))}
            }
            return Ok(None);
        }
        let Some(len) = self.payload_len(id, uri, source)? else {'''.replace("mut lease","lease"))
edit(java,'if config.trim().is_empty()', '''if std::env::var("PAIR").unwrap()!="baseline" {
            let _ = hyper_lsp_core::shared::PROJECT.set(|data| {
                let unit:Unit=serde_json::from_slice(Shared::section(data,Section::Unit).ok()?).ok()?;
                let mut keys=std::collections::BTreeSet::new();
                for s in &unit.sites {keys.insert(s.name.as_str());keys.insert(s.owner.as_ref());}
                for (_,key,_) in unit.accessors.keys(){keys.insert(key.as_str());}
                serde_json::to_vec(&(keys,unit.syntax_gap,unit.parents,unit.base)).ok()
            });
        }
        if config.trim().is_empty()''')
edit(java,'if method.row_bytes <= self.store_limit', '''if hyper_lsp_core::shared::PROJECT.get().is_some() {
            let projection=h.read_cached_facts(&r.session_id,&self.analysis,uri,c)?;
            if projection.snapshot.revision != r.revision {return Err(Error::Stale)}
            if let Some(row)=projection.facts.as_ref(){
                type Map<T> = std::collections::BTreeMap<String,T>;
                if let Ok((keys,syntax_gap,parents,base))=serde_json::from_slice::<(Vec<String>,bool,Map<Vec<String>>,Map<String>)>(row.as_slice()){
                    if !keys.iter().any(|k| k==&method.name || (r.operation==hyper_lsp_core::Operation::References && k==method.owner.as_ref())){
                        hyper_lsp_core::shared::SKIPS.fetch_add(1,Ordering::Relaxed);
                        return Ok(Unit{syntax_gap,parents,base,..Unit::default()})
                    }
                }
            }else{hyper_lsp_core::shared::FALLBACKS.fetch_add(1,Ordering::Relaxed);}
        }
        if method.row_bytes <= self.store_limit''')
edit(java,'if method.row_bytes <= self.store_limit || self.working_bytes < 65536','if hyper_lsp_core::shared::PROJECT.get().is_some() || method.row_bytes <= self.store_limit || self.working_bytes < 65536')
edit(store,'if let Some((payload,hash))=hint {','if let Some((payload,hash))=hint.filter(|_|std::env::var("PAIR").unwrap()!="holes" || (!uri.contains("Clock") && source[0]>=20)) {')
edit("scripts/mixed.inc",'let stats=rt.cache_stats().unwrap();','''let stats=rt.cache_stats().unwrap();println!("SIEVE tag={tag} skips={} fallback={}",hyper_lsp_core::shared::SKIPS.swap(0,Relaxed),hyper_lsp_core::shared::FALLBACKS.swap(0,Relaxed));''')
# Synthetic same-length external replacement, denied read and explicit invalidation
# on the public fixture; never modify a project file.
test="scripts/mixed.inc"
edit(test,"struct Inputs {","static FAULT:AtomicUsize=AtomicUsize::new(0);\nstruct Inputs {")
edit(test,'Ok(std::fs::read_to_string(path).unwrap().into())','''let text=std::fs::read_to_string(path).unwrap();
        if u.ends_with("/hadoop/yarn/util/ControlledClock.java") {
            match FAULT.load(Relaxed) {
                1=>{let new=text.replace("getTime","notTime");assert_ne!(new,text);assert_eq!(new.len(),text.len());return Ok(new.into())},
                2=>return Err(Error::Denied),
                _=>{}
            }
        }
        Ok(text.into())''')
edit(test,'drop((p,h,session));','''if std::env::var("PAIR").unwrap()=="projected" {
        let probe=||h.read_cached_facts("S",j.analysis(),&caller,&c);
        assert!(probe().unwrap().facts.is_some());
        FAULT.store(1,Relaxed);
        assert!(probe().unwrap().facts.is_none());
        FAULT.store(2,Relaxed);
        assert!(matches!(probe(),Err(Error::Denied)));
        FAULT.store(0,Relaxed);
        assert!(probe().unwrap().facts.is_some());
        rt.invalidate(j.analysis(),&[&caller]).unwrap();
        assert!(matches!(probe(),Err(Error::Stale)));
        let (next,next_handle)=attach();
        assert!(next_handle.read_cached_facts("S",j.analysis(),&caller,&c).unwrap().facts.is_none());
        drop((next,next_handle));
        println!("SIEVE verified digest, deny, restore, invalidate and rebind");
    }
    drop((p,h,session));''')

