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
patch(p,'    let start = Instant::now();','    let start = Instant::now();\n'+(base/'start.inc').read_text())
patch(p,'''            let blob = h.file_facts("S", j.analysis(), &u, &c).unwrap();
            nanos += t.elapsed().as_nanos();
            decode(blob.as_slice())''','''            let snap=h.read("S",&u).unwrap();
            let _work=h.reserve(4_000_000+snap.text.len()).unwrap();
            let clock=Instant::now();
            let tree=parser.parse(&*snap.text,None).unwrap();
            tree_ns+=clock.elapsed().as_nanos();
            let clock=Instant::now();
            let unit=crate::java::from_tree(&tree,&snap.text);
            unit_ns+=clock.elapsed().as_nanos();
            direct_parses+=1;
            nanos+=t.elapsed().as_nanos();
            unit''')
patch(p,'        rows.insert(u, record(&mut pool, unit, &mut sizes));',(base/'preview.inc').read_text()+'\n        rows.insert(u, record(&mut pool, unit, &mut sizes));')
patch(p,'    drop(pool);let pool=restored;','    drop(pool);drop(parser);\n'+(base/'oracle.inc').read_text()+'\n    let pool=restored;')
patch(p,'                    served+=out.items.len();','''                    let identities=out.items.iter().map(|x|(&x.uri,x.range.start.line,x.range.start.character,x.range.end.character)).collect::<Vec<_>>();
                    assert_eq!(digest(&serde_json::to_vec(&identities).unwrap()).unwrap(),chunks[skip/200]);
                    if skip==0{
                        assert_eq!(out.items,delivered.items);
                        assert_eq!(out.next_cursor,delivered.next_cursor);
                        assert!(out.complete && out.status==Status::Ok);
                    }
                    served+=out.items.len();''')
patch(p,'    let fresh=s.handle_with_files(files.clone());','''    let fresh=s.handle_with_files(files.clone());
    let mut retry=first_request.clone();retry.cursor=delivered.next_cursor.clone();
    retry.revision=fresh.revision();
    assert!(matches!(SymbolPage::new(&retry,1),Err(Error::Stale)));
    retry.revision=first_request.revision;
    assert!(matches!(SymbolPage::new(&retry,2),Err(Error::Stale)));
    let rejected=Delivery::begin(&h,&first_request,&c).finish(delivered);
    assert!(rejected.status==Status::Stale && rejected.items.is_empty() && rejected.next_cursor.is_none());
    println!("DIRECT rejected_old_generation=true rejected_old_revision=true rejected_old_page=true");''')
# Use the exact Java staging/summary codec, then vary only the number of parser lanes.
import runpy
runpy.run_path(str(src/'scripts/direct.py'))
s=(app/p).read_text()
a=s.index('    for u in paths {')
b=s.index('        } else {',a)
patch(p,s[a:b],(base/'parallel.inc').read_text()+'\n')
patch(p,'    model.resolve();','    });drop(paths);model.resolve();')
patch(p,'    let mut parser=tree_sitter::Parser::new();\n    parser.set_language(&tree_sitter_java::LANGUAGE.into()).unwrap();','''    let width=std::env::var("EXTRACT").unwrap().parse::<usize>().unwrap();
    assert!(matches!(width,1|2));
    println!("LANES width={width} cpu={:?}",std::thread::available_parallelism());''')
patch(p,'drop(pool);drop(parser);','drop(pool);')
patch(p,'if !light{return;}','assert!(light);')
patch(p,'std::env::var("EXTRACT").unwrap()=="direct"','true')
