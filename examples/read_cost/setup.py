from pathlib import Path
src=Path('../../src')
def patch(file,a,b):
    p=src/file
    s=p.read_text(encoding='utf8')
    assert s.count(a)==1,(file,a)
    p.write_text(s.replace(a,b),encoding='utf8')
with (src/'lib.rs').open('a',encoding='utf8') as f:
    f.write("""
pub mod timing {
use std::{sync::atomic::{AtomicU64,Ordering::Relaxed},time::Instant};
static TIMES:[AtomicU64;8]=[const{AtomicU64::new(0)};8];
thread_local!{

pub static MODE:String=std::env::var("VARIANT").unwrap();
}
pub fn take()->[u64;8]{std::array::from_fn(|i|TIMES[i].swap(0,Relaxed)/1000)}
pub struct Tick(pub usize,pub Instant);
impl Tick{pub fn new(i:usize)->Self{Self(i,Instant::now())}}
impl Drop for Tick{fn drop(&mut self){TIMES[self.0].fetch_add(self.1.elapsed().as_nanos() as u64,Relaxed);}}
}
""")
patch("shared.rs","let text = self.files.read(uri)?;", "let _t=crate::timing::Tick::new(0); let text=self.files.read(uri)?;drop(_t);")
patch("shared.rs","let source = source_digest(text.as_bytes())?;", "let source={let _t=crate::timing::Tick::new(1);source_digest(text.as_bytes())?};")
patch("shared.rs","text.hash(&mut fingerprint);","{let _t=crate::timing::Tick::new(2);text.hash(&mut fingerprint);}")
f='index/store.rs'
patch(f,'let parts = [','let _tick=crate::timing::Tick::new(5);let parts = [')
patch(f,'pub(crate) fn payload_len(','''pub(crate) fn paired(&self,id:&Analysis,uri:&str,source:&[u8;32],budget:&Budget,header:usize,lease:&mut Lease)->Result<Option<Vec<u8>>> {
    if crate::timing::MODE.with(|x|x=="c") {
        let pre=budget.reserve(131072+header)?;
        if let Some(data)=self.lookup(id,uri,source,131072)?{
            *lease=pre;
            return Ok(Some(data))
        }
    }
    let tx=self.index.0.unchecked_transaction()?;
    let data=if let Some(len)=self.payload_len(id,uri,source)?{
        *lease=budget.reserve(len+header)?;
        self.lookup(id,uri,source,len)?
    }else{None};
    tx.commit()?;
    Ok(data)
}
pub(crate) fn paired_hit(&mut self){self.stats.hits+=1;}
pub(crate) fn payload_len(''')
patch(f,'Ok(self\n            .index\n            .0\n            .prepare_cached(\n                "SELECT length(payload)', 'let _tick=crate::timing::Tick::new(3);Ok(self.index.0.prepare_cached("SELECT length(payload)')
patch(f,'let mut stmt = self.index.0.prepare_cached(\n            "SELECT payload,checksum','let tick=crate::timing::Tick::new(4);let mut stmt = self.index.0.prepare_cached(\n            "SELECT payload,checksum')
patch(f,'if self.checksum(id, uri, source, &payload)?.as_slice()', 'drop(tick);if self.checksum(id, uri, source, &payload)?.as_slice()')
patch("shared_elastic.rs",'let Some(store) = self.store.as_mut() else {','let _tick=crate::timing::Tick::new(6);let Some(store) = self.store.as_mut() else {')
patch("shared_elastic.rs",'match store.payload_len(&analyzer.id, uri, source) {','''if crate::timing::MODE.with(|x|x=="b"||x=="c") {
    let data=store.paired(&analyzer.id,uri,source,budget,header,lease)?.expect("all hits");
    store.paired_hit();return Ok(Some(data))
}
match store.payload_len(&analyzer.id, uri, source) {''')

patch("shared.rs",'let memory = state.store.is_none() && state.disabled.is_none();','let memory=state.disabled.is_none() && (state.store.is_none() || crate::timing::MODE.with(|x|x=="d"));')
patch("shared.rs",'if let Some((key, source)) = admission {','if let Some((key, source)) = admission && (!missed || !crate::timing::MODE.with(|x|x=="d")) {')
