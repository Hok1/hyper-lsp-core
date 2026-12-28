pub fn calibrate(&mut self,h:&Handle,c:&Cancellation)->Result<()>{
    let t=std::time::Instant::now();
    self.covered=h.prepare_candidates("S",self.shared.as_ref().unwrap().spec(),c)?;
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
    let mode=std::env::var("PAIR").unwrap();
    let mut proven=true;
    if r.operation==Operation::References && matches!(mode.as_str(),"wrong"|"unproven"){
        keys=vec!["deliberately-wrong".into()];proven=mode=="wrong";
    }
    let query=hyper_lsp_core::shared::CandidateQuery{session:&r.session_id,revision:r.revision,analysis:shared.spec(),proven_keys:proven.then_some(keys.as_slice())};
    let mut paths=vec![];
    if !h.visit_candidates(index,query,c,&mut |u|{paths.push(u.to_owned());Ok(())})?{return Ok(None)}
    paths.sort();
    println!("CANDIDATES {:?} {}",r.operation,paths.len());
    Ok(Some(paths))
}
