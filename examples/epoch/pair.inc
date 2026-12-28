// Black-box positive and two negative controls through the actual Java Provider.
struct Sparse {
    docs:BTreeMap<String,Arc<str>>,
    reads:AtomicUsize, bytes:AtomicUsize, visited:AtomicUsize, epoch:AtomicUsize,
}
impl WorkspaceFiles for Sparse {
    fn trusted_epoch(&self)->Option<u64>{match self.epoch.load(Relaxed){0=>None,n=>Some(n as u64)}}
    fn visit(&self,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()>{
        for path in self.docs.keys(){
            if c.cancelled(){return Err(Error::Cancelled)}
            self.visited.fetch_add(1,Relaxed);f(path)?;
        }
        Ok(())
    }
    fn read(&self,u:&str)->Result<Arc<str>>{
        self.reads.fetch_add(1,Relaxed);
        let text=self.docs.get(u).ok_or(Error::Denied)?.clone();
        self.bytes.fetch_add(text.len(),Relaxed);Ok(text)
    }
}
#[test]
fn paired(){
    let mut truth=None;
    let root="file:///fixture/";
    let tail=format!("{root}Z.java");
    let origin=format!("{root}A.java");
    let caller="class A { Z z; void f(){ z.find(); z.find(); } }";
    for n in [100usize,10000] {
        let mut docs:BTreeMap<String,Arc<str>>=(0..n).map(|i|(format!("{root}F{i:05}.java"),format!("class F{i:05} {{ void unrelated(){{}} }}").into())).collect();
        docs.insert(origin.clone(),caller.into());
        docs.insert(tail.clone(),"class Z { void find(){} }".into());
        let files=Arc::new(Sparse{docs,reads:0.into(),bytes:0.into(),visited:0.into(),epoch:0.into()});
        let db=std::env::current_dir().unwrap().join(format!("target/paired-{n}"));
        std::fs::create_dir(&db).unwrap();
        let c=Cancellation::default();
        let budget=Arc::new(Budget::new(100_000_000));
        for pass in 0..2 {
            let rt=Runtime::open_managed("W",root,budget.clone(),&db,3<<30).unwrap();
            let j=JavaFacts::install(&rt,4_000_000).unwrap();
            let s=rt.session("S").unwrap();
            if pass==0 {
                for chunk in files.docs.keys().map(String::as_str).collect::<Vec<_>>().chunks(32) {
                    rt.apply(&chunk.iter().map(|&k|Change::Saved{uri:k.into(),text:Arc::<str>::from(files.read(k).unwrap().as_ref())}).collect::<Vec<_>>()).unwrap();
                    let rev=s.revision();
                    let views=chunk.iter().map(|u|s.view(j.analysis(),u).unwrap()).collect::<Vec<_>>();
                    drop(s.facts_batch(&views,&c).unwrap());drop(views);
                    rt.release_saved(&s,rev,chunk,&c).unwrap();
                }
            }
            for epoch in if pass==0 {vec![0,1]}else{vec![3]}{
                files.epoch.store(epoch,Relaxed);
                let mut p=j.provider_with_files(s.clone(),files.clone());
                let h=p.attach("W",serde_json::Value::Null,4_000_000).unwrap();
                p.calibrate(s.clone(),files.clone(),&c,false).unwrap();
                let req=|op:&str,u:&str,col:usize|->Request{
                    serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","sessionId":"S","requestId":"pair","revision":h.revision(),"operation":op,"document":{"uri":u,"version":1},"position":{"line":0,"character":col},"includeDeclaration":false,"limit":1})).unwrap()
                };
                let def=req("definition",&origin,caller.find("find").unwrap());
                for query in 0..2{
                    files.reads.store(0,Relaxed);files.bytes.store(0,Relaxed);files.visited.store(0,Relaxed);
                    let parses=j.parses();
                    let t=Instant::now();
                    let page=collect(&p,&h,&def,&c);
                    assert_eq!(page.status,Status::Ok,"{page:?}");assert!(page.complete);assert_eq!(page.items.len(),1);assert_eq!(page.items[0].uri,tail);
                    let work=(files.reads.load(Relaxed),files.bytes.load(Relaxed),files.visited.load(Relaxed),j.parses()-parses);
                    println!("PAIR n={n} epoch={epoch} q={query} work={work:?} us={} peak={}",t.elapsed().as_micros(),budget.peak());
                    if epoch==0 {assert!(work.2>=n && work.0>=n)}else{
                        assert_eq!(&work,truth.get_or_insert(work));assert_eq!(work.2,0);assert_eq!(work.3,0);
                    }
                }
                let mut refs=req("references",&tail,"class Z { void ".len());
                let first=collect(&p,&h,&refs,&c);
                assert_eq!(first.items.len(),1,"{first:?}");
                refs.cursor=Some(first.next_cursor.unwrap());
                let last=collect(&p,&h,&refs,&c);
                assert_eq!(last.items.len(),1,"{last:?}");assert!(last.next_cursor.is_none());
                assert_eq!(first.items[0].uri,origin);assert_eq!(last.items[0].uri,origin);
                assert_eq!(first.items[0].range.start.character as usize,caller.find("find").unwrap());
                assert_eq!(last.items[0].range.start.character as usize,caller.rfind("find").unwrap());
                if epoch!=0{
                    files.epoch.store(0,Relaxed);
                    files.reads.store(0,Relaxed);
                    for stale in [&refs,&def]{
                        let denied=collect(&p,&h,stale,&c);
                        assert_eq!(denied.status,Status::Stale);assert!(!denied.complete && denied.items.is_empty() && denied.next_cursor.is_none());
                    }
                    assert_eq!(files.reads.load(Relaxed),0);
                }
            }
        }
        assert_eq!(budget.in_use(),0);
    }
}
