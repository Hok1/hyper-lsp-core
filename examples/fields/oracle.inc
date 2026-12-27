    let ready=start.elapsed().as_micros();
    assert_eq!((visited,direct_parses,j.parses()),(12509,11992,0));
    let delivered=delivered.unwrap();
    println!("DIRECT ready_us={ready} tree_us={} unit_us={} parses={direct_parses} v11=0",tree_ns/1000,unit_ns/1000);
    // Oracle is outside both build and query clocks. Compare each declaration,
    // role, graph edge and gap bit, preserving ordinal and overload distinctions.
    let before=Instant::now();
    let mut verified=0;
    let mut oracle_pool=Pool::default();
    let mut sql=db.prepare(SCAN).unwrap();
    let mut cur=sql.query([]).unwrap();
    let mut chunks=vec![];let mut symbols=Vec::new();
    h.visit_files("S",revision,&c,&mut |uri|{
        let unit=if uri.ends_with(".java"){
            let facts=h.file_facts("S",j.analysis(),uri,&c)?;
            decode(facts.as_slice())
        }else{
            let snap=h.read("S",uri)?;
            if uri.ends_with("/pom.xml"){Unit::default()}else if uri.ends_with(".xml"){mapper(&snap.text)}else{config::parse(uri,&snap.text)}
        };
        let row=record(&mut oracle_pool,unit,&mut [0;7]);
        assert_eq!(fetch(cur.next().unwrap(),uri,&stamps,&restored,&kinds)?,row,"{uri}");
        for &(name,_,line,col,end,_) in &row.decls {
            if oracle_pool.v[name as usize].to_lowercase().contains("get"){
                symbols.push((uri.to_owned(),line,col,end)); if symbols.len()==200{ chunks.push(digest(&serde_json::to_vec(&symbols).unwrap())?); symbols.clear(); }
            }
        }
        verified+=1;
        Ok(())
    }).unwrap();
    assert_eq!(oracle_pool.v,restored.v);
    drop((cur,oracle_pool));
    drop(sql);
    if !symbols.is_empty(){chunks.push(digest(&serde_json::to_vec(&symbols).unwrap()).unwrap());} assert_eq!(chunks.len(),185);println!("DIRECT oracle_files={verified} chunks={} oracle_us={}",chunks.len(),before.elapsed().as_micros());

