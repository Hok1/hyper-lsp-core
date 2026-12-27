    std::thread::scope(|scope| {
        let mut lanes=Vec::new();
        for lane in 0..width {
            let (tx,rx)=std::sync::mpsc::sync_channel(2);
            lanes.push(rx);
            let paths=&paths;
            let h=&h;
            let c=&c;
            scope.spawn(move||{
                let mut parser=tree_sitter::Parser::new();
                parser.set_language(&tree_sitter_java::LANGUAGE.into()).unwrap();
                for (i,u) in paths.iter().enumerate().skip(lane).step_by(width) {
                    if !u.ends_with(".java"){continue}
                    if c.cancelled(){return}
                    let clock=Instant::now();
                    let snap=h.read("S",u).unwrap();
                    let lease=h.reserve(4_000_000+snap.text.len()).unwrap();
                    let tree_clock=Instant::now();
                    let tree=parser.parse(&*snap.text,None).unwrap();
                    let ts=tree_clock.elapsed().as_nanos();
                    let unit_clock=Instant::now();
                    let unit=crate::java::field_candidates(&tree,&snap.text);
                    let us=unit_clock.elapsed().as_nanos();
                    let stamp=digest(snap.text.as_bytes()).unwrap();drop((tree,snap));
                    if tx.send((i,unit,stamp,lease,ts,us,clock.elapsed().as_nanos())).is_err(){return}
                }
            });
        }
        for (i,u) in paths.iter().cloned().enumerate(){
            let mut _lease=None;
            let unit=if u.ends_with(".java"){
                let (index,unit,stamp,lease,ts,us,elapsed)=lanes[i%width].recv().unwrap();
                assert_eq!(i,index);
                _lease=Some(lease);input_stamps.insert(u.clone(),stamp);
                tree_ns+=ts;
                unit_ns+=us;
                direct_parses+=1;
                nanos+=elapsed;
                unit

