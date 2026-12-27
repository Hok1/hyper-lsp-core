"""Build throwaway copies only. Neither consumer nor SDK source tree is edited."""
import shutil
from pathlib import Path
import subprocess
base=Path('examples/web-transient')
sdk=Path('target/sdk')
app=Path('target/app')
sdk.mkdir()
app.mkdir()
def copy(root,dst):
    shutil.copytree(root/'src',dst/'src')
    for file in ['Cargo.toml','Cargo.lock']:
        shutil.copyfile(root/file,dst/file)
copy(Path('.'),sdk)
copy(Path('target/web'),app)
def patch(path,*pairs):
    text=path.read_text(encoding='utf8')
    for old,new in pairs:
        assert text.count(old)==1,(path,old)
        text=text.replace(old,new,1)
    path.write_text(text,encoding='utf8')
rev="3876c56f11deab65f8e7d95dd2940c8040a31fe2"
patch(app/'Cargo.toml',(f'git = "https://github.com/Hok1/hyper-lsp-core", rev = "{rev}"','path = "../sdk"'))
patch(app/'Cargo.lock',(f'source = "git+https://github.com/Hok1/hyper-lsp-core?rev={rev}#{rev}"\n',''))
(sdk/'src/shared').mkdir(exist_ok=True)
shutil.copyfile(base/'batch.rs',sdk/'src/shared/probe.rs')
sig="fn probe<'a>(&'a self,id:&crate::shared::Analysis,s:&str,rev:u64,c:&'a crate::Cancellation,width:usize)->crate::Result<crate::shared::probe::Batch<'a>>"
patch(sdk/'src/host.rs',('pub trait HostServices: Send + Sync {','pub trait HostServices: Send + Sync {\n'+sig+'{let _=(id,s,rev,c,width);Err(Error::Unavailable)}'))
patch(sdk/'src/shared.rs',
 ('pub trait WorkspaceFiles: Send + Sync {','pub trait WorkspaceFiles: Send + Sync { fn authority(&self)->Option<&dyn probe::Authority>{None}'),
 ('impl HostServices for BoundFiles {','pub mod probe;\nimpl HostServices for BoundFiles {\n'+sig+'{probe::Batch::start(self,id,s,rev,c,width)}'),
 ('_retain: bool,','_retain: bool, stage: Option<&mut Option<[u8;32]>>,'),
 ('self.transient(id, uri, c, retain)?','self.transient(id, uri, c, retain,None)?'),
 ('let missed = cached.is_none();','let missed=if let Some(dst)=stage{*dst=cached.is_none().then_some(source);false}else{cached.is_none()};'),
 ('state.load_facts(&rt.budget, &analyzer, uri, &source, &mut lease)?','let _t=probe::Tick::new(2); state.load_facts(&rt.budget, &analyzer, uri, &source, &mut lease)?'),
 ('analyzer.run(rt, uri, text, c, &mut lease)','let _t=probe::Tick::new(3);analyzer.run(rt, uri, text, c, &mut lease)'))
patch(sdk/'src/index/store.rs',
 ('let mut checked = Vec::new();','let _save=crate::shared::probe::Tick::new(1);let mut checked = Vec::new();'),
 ('interruption::after_insert();','''interruption::after_insert();
                if let Some(action)=crate::shared::probe::AFTER_INSERT.take(){action();}
                use crate::shared::probe::STOP;
                if STOP.get()>0 {
                    STOP.set(STOP.get()-1);
                    if STOP.get()==0 {return Err(Error::Unavailable);}
                }'''),
 ('tx.commit()?;\n        self.stats.writes','{let _t=crate::shared::probe::Tick::new(0);tx.commit()?;}\n        self.stats.writes'))
patch(app/'src/provider/shared_web.rs',
 ('    spec: Analysis,\n}', '    pub(super) spec: Analysis,\n}'),
 ('    fn fact_error(err:', '    pub(super) fn fact_error(err:'),
 ('let data = self.facts(h, session, uri, c)?;', '''let data = self.facts(h, session, uri, c)?;
        Self::project(&data, routes_only)
    }
    pub(super) fn project(data:&Facts,routes_only:bool)->std::result::Result<crate::File,Status>{
        let _t=hyper_lsp_core::shared::probe::Tick::new(6);'''))
patch(app/'src/provider.rs',
 ('let mut declarations = std::collections::BTreeMap::new();','''let mut declarations = std::collections::BTreeMap::new();
        let width=hyper_lsp_core::shared::probe::WIDTH.get();
        let mut nav=if width==0 || !manifest || r.operation!=Operation::Definition {None}else{
            let binding=self.shared.as_ref().ok_or(Status::Error)?;
            match h.probe(&binding.spec,&r.session_id,r.revision,c,width) {
                Ok(batch)=>Some(batch),
                Err(Error::Unavailable)=>None,
                Err(e)=>return Err(shared_web::Binding::fact_error(e)),
            }
        };'''),
 ('match binding.navigation_input(h, &r.session_id, uri, c) {','''let pair=if let Some(batch)=nav.as_mut(){
                    Ok(batch.joint(uri,None).map_err(shared_web::Binding::fact_error)?)
                }else{binding.navigation_input(h,&r.session_id,uri,c)};
                match pair {'''),
 ('// A matching dynamic call takes precedence','''if let Some(batch)=nav {batch.finish().map_err(shared_web::Binding::fact_error)?;}
        // A matching dynamic call takes precedence'''),
 ('let mut visited = false;', '''let mut visited=false;
        let width=hyper_lsp_core::shared::probe::WIDTH.get();
        let mut probe=if width==0 {None}else{
            let binding=self.shared.as_ref().ok_or(Status::Error)?;
            match h.probe(&binding.spec,&r.session_id,r.revision,c,width) {
                Ok(batch)=>Some(batch),
                Err(Error::Unavailable)=>None,
                Err(e)=>return Err(shared_web::Binding::fact_error(e)),
            }
        };'''),
 ('match b.file(h, &r.session_id, uri, c, true) {','''let projected=if let Some(batch)=probe.as_mut(){
                    let data=batch.read(uri,&snap)?;
                    shared_web::Binding::project(&data,true)
                }else{b.file(h,&r.session_id,uri,c,true)};
                match projected {'''),
 ('let reason = if dynamic {','''if let Some(batch)=probe {batch.finish().map_err(shared_web::Binding::fact_error)?;}
        let reason = if dynamic {'''))
(app/'tests').mkdir()
shutil.copyfile(base/'measure.rs',app/'tests/measure.rs')
src=subprocess.check_output(['git','-C','target/frontend','-c','core.quotePath=false','ls-files','--','*.js','*.vue','*.ts','*.tsx','*.jsx']).decode().splitlines()
assert len(src)==165 and sum(p.endswith('.js') for p in src)==69 and sum(p.endswith('.vue') for p in src)==96
Path('target/inputs.txt').write_text('\n'.join(src+['package.json'])+'\n',encoding='utf8')

(sdk/'docs').mkdir()
shutil.copyfile('docs/fixtures.json',sdk/'docs/fixtures.json')
(sdk/'examples').mkdir()
for p in Path('examples').glob('*.rs'):
    shutil.copyfile(p,sdk/'examples'/p.name)

shutil.copyfile(base/'boundary.rs',app/'tests/boundary.rs')
