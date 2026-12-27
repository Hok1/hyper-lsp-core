"""Generate a disposable consumer. Never edit either checked-out tree."""
from pathlib import Path
import shutil
base=Path('examples/fields')
src=Path('target/java')
app=Path('target/app')
app.mkdir()
for name in ('src','scripts'):
    shutil.copytree(src/name,app/name)
for name in ('Cargo.toml','Cargo.lock'):
    shutil.copyfile(src/name,app/name)
def patch(path,a,b,n=1):
    p=app/path
    s=p.read_text(encoding='utf8')
    assert s.count(a)==n,a
    p.write_text(s.replace(a,b),encoding='utf8')
patch('Cargo.toml','[dependencies]','[dependencies]\nrusqlite={version="0.37",features=["bundled"]}')
patch('Cargo.lock',' "roxmltree",\n "serde",',' "roxmltree",\n "rusqlite",\n "serde",')
p='src/adapter/hosted/plan.rs'
patch(p,'#[derive(Default)]\nstruct Row','#[derive(Default,Debug,PartialEq)]\nstruct Row')
patch(p,'    drop(pool.map);','')
patch(p,'    let request = |op:', '''    let (db, stamps, kinds, restored)=store(&rows,&pool,&files);
    assert_eq!(restored.v,pool.v);
    let pool=restored;
    let request = |op:''')
patch(p,'    for needle in queries {','''    let expected:Vec<_>=queries.iter().map(|needle|{
        let key=needle.to_lowercase();
        rows.values().flat_map(|r| r.decls.iter()).filter(|d| pool.v[d.0 as usize].to_lowercase().contains(&key)).count()
    }).collect();
    drop(rows);
    for (needle,expected_count) in queries.into_iter().zip(expected) {''')
s=(app/p).read_text()
a=s.index('        let total = rows')
b=s.index('        match needle',a)
patch(p,s[a:b],'        let total = expected_count;\n')
patch(p,'h.visit_files("S", revision, &c, &mut |uri| {','''let mut stmt=db.prepare_cached(SCAN).unwrap();
                let mut cursor=stmt.query([]).unwrap();
                h.visit_files("S", revision, &c, &mut |uri| {''',2)
patch(p,'let row = &rows[uri];','''let row=&fetch(cursor.next().unwrap(),uri,&stamps,&pool,&kinds)?;''',2)
digest=Path("src/digest.rs").read_text().replace('use crate::{Error, Result};','')
with (app/p).open('a') as f:
    f.write('\n'+digest+'\n'+(base/'codec.rs').read_text())
patch(p,'    let pool=restored;','    drop(pool);let pool=restored;')
patch(p,'\n}\n\nfn needed(', '\n'+(base/'controls.inc').read_text()+'\n}\n\nfn needed(')
# Consume the exact next_cursor chain, then retain the independent first/last P95 controls.
patch(p,'        for skip in offsets {','''        let mut next=None;
        let mut served=0;
        let page_count=if needle=="get"{total.div_ceil(200)}else{0};
        let chain=Instant::now();
        for (walk,skip) in (0..page_count).map(|i|(true,i*200)).chain(offsets.into_iter().map(|s|(false,s))) {''')
patch(p,'            if skip > 0 {','''            if walk {q.cursor=next.take();assert_eq!(skip,served);}
            else if skip > 0 {''')
patch(p,'            for _ in 0..20 {','            for _ in 0..(if walk{1}else{20}) {')
patch(p,'                assert_eq!(out.next_cursor.is_some(), total > skip + 200);','''                assert_eq!(out.next_cursor.is_some(), total > skip + 200);
                if walk {
                    served+=out.items.len();
                    next=out.next_cursor;
                    if next.is_none(){
                        assert_eq!((served,page_count),(36942,185));
                        println!("CONTROL cursor_pages={page_count} served={served} all_us={}",chain.elapsed().as_micros());
                    }
                }''')
patch(p,'            times.sort_unstable();','            if walk {continue;} times.sort_unstable();')
