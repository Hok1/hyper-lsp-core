/// Test runner caller must opt in only after authoritative snapshot acquisition.
pub fn calibrate(&mut self,session:Arc<Session>,files:Arc<dyn hyper_lsp_core::shared::WorkspaceFiles>,c:&Cancellation,holes:bool)->Result<()> {
    let t=std::time::Instant::now();
    let shared=self.shared.as_ref().unwrap();
    self.covered=session.cover(files,c,|h,uri|{
        if !uri.ends_with(".java") {
            if uri.ends_with(".xml") && !uri.ends_with("/pom.xml"){
                let text=h.read("S",uri)?;
                let _lease=h.reserve(text.text.len())?;
                if !text.text.contains("<mapper") && !text.text.contains(":mapper"){return Ok(vec![])}
            }
            return Ok(vec!["*".into()])
        }
        let pair=h.read_cached_facts("S",shared.spec(),uri,c)?;
        let Some(row)=pair.facts else{return Ok(vec!["*".into()])};
        if holes && uri.contains("Clock"){return Ok(vec!["*".into()])}
        let unit=shared::decode_projection(row.as_slice())?;
        if unit.syntax_gap{return Ok(vec!["*".into()])}
        let mut keys=std::collections::BTreeSet::new();
        for site in &unit.sites {
            if !site.call { keys.insert(format!("D/{}",site.name)); }
            keys.insert(format!("R/{}",site.name));
            if matches!(site.kind,"class"|"interface"|"record"|"enum"){keys.insert(format!("O/{}",site.owner));}
        }
        for (_,key,_) in unit.accessors.keys(){keys.insert(format!("D/{key}"));}
        if !unit.parents.is_empty() || !unit.base.is_empty(){keys.insert("E".into());}
        Ok(keys.into_iter().collect())
    })?;
    println!("CALIBRATED covered={} us={}",self.covered.is_some(),t.elapsed().as_micros());
    Ok(())
}
fn query_keys(&self,h:&Handle,r:&Request,c:&Cancellation)->Result<Option<Vec<String>>>{
    let (Some(index),Some(shared),Some(doc))=(&self.covered,&self.shared,&r.document) else{return Ok(None)};
    if !doc.uri.ends_with(".java") || !matches!(r.operation,Operation::Definition|Operation::References|Operation::Implementation){return Ok(None)}
    let unit=shared.unit(h,&r.session_id,&doc.uri,c)?;
    let Some(m)=method_filter(r,&unit).filter(|x|x.zero_arg) else{return Ok(None)};
    let mut keys=vec!["*".to_string()];
    match r.operation {
        Operation::References=>{keys.push(format!("R/{}",m.name));keys.push(format!("O/{}",m.owner));}
        Operation::Implementation=>{keys.push(format!("D/{}",m.name));keys.push("E".into());}
        _=>keys.push(format!("D/{}",m.name)),
    }
    let mut paths=index.candidates(r.revision,c,&keys)?;
    if std::env::var("PAIR").unwrap()!="split"{
        paths.extend(shared::extra().lock().unwrap().iter().cloned());
        paths.sort();paths.dedup();
    }
    println!("CANDIDATES {:?} {}",r.operation,paths.len());
    Ok(Some(paths))
}
