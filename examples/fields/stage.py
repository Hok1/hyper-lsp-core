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
patch(p,'    let mut offsets = vec![0, total.saturating_sub(1) / 200 * 200];','    let mut offsets = vec![0, total.saturating_sub(1) / 200 * 200];')
digest=Path("src/digest.rs").read_text().replace('use crate::{Error, Result};','')
with (app/p).open('a') as f:
    f.write('\n'+digest+'\n'+(base/'codec.rs').read_text())
