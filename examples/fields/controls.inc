    // The current WorkspaceFiles::current default cannot prove an immutable content set.
    // Simulate a host with no generation oracle. Read every file and obtain a fresh
    // file-specific projection for any absent or changed source. Never publish on stale.
    let marker="ProbeAddedHadoopName";
    assert!(!pool.v.iter().any(|x|x.as_ref()==marker));
    let cancelled=Cancellation::default();
    let mut seen=0;
    let interrupted=h.visit_files("S",revision,&cancelled,&mut |_|{
        seen+=1;if seen==13{cancelled.cancel()}Ok(())
    });
    assert_eq!(interrupted,Err(Error::Cancelled));
    assert_eq!(seen,13);
    let mut seen=0;
    let stale=h.visit_files("S",revision,&c,&mut |_|{
        seen+=1;
        if seen==13{
            rt.apply(&[Change::Edit{session:"S".into(),document:Document{uri:api.clone(),version:2},text:"class ProbeAddedHadoopName {}".into()}])?;
        }
        Ok(())
    });
    assert_eq!(stale,Err(Error::Stale));
    let fresh=s.handle_with_files(files.clone());
    let peer=rt.session("P").unwrap().handle_with_files(files.clone());
    assert!(!peer.read("P",&api).unwrap().text.contains(marker));
    let mut stamps=stamps;
    stamps.remove(&caller).unwrap();
    let t=Instant::now();
    let mut stmt=db.prepare(SCAN).unwrap();
    let mut cursor=stmt.query([]).unwrap();
    let (mut hits,mut rebuilt,mut matches)=(0,0,0);
    fresh.visit_files("S",fresh.revision(),&c,&mut |uri|{
        let raw=cursor.next().unwrap();
        let snap=fresh.read("S",uri)?;
        let hash=digest(snap.text.as_bytes())?;
        if stamps.get(uri)==Some(&hash) {
            let r=fetch(raw,uri,&stamps,&pool,&kinds)?;
            matches+=r.decls.iter().filter(|d|pool.v[d.0 as usize].as_ref()==marker).count();
            hits+=1;
        } else {
            assert!(uri==api || uri==caller);
            let pair=fresh.read_with_facts("S",j.analysis(),uri,&c)?;
            assert_eq!(pair.snapshot.text,snap.text);
            matches+=decode(pair.facts.as_slice()).sites.iter().filter(|x|!x.call && x.name==marker).count();
            rebuilt+=1;
        }
        Ok(())
    }).unwrap();
    assert_eq!((hits,rebuilt,matches),(12507,2,1));
    println!("CONTROL verified={hits} projected_again={rebuilt} new_names={matches} untrusted_scan_us={}",t.elapsed().as_micros());
    let mut seen=0;
    let revoked=fresh.visit_files("S",fresh.revision(),&c,&mut |_|{
        seen+=1;
        if seen==13{rt.try_revoke()?;}
        Ok(())
    });
    assert!(revoked.is_err());
    assert_eq!(seen,13);
    assert!(peer.read("P",&api).is_err());
    println!("CONTROL revoked={revoked:?} stale={stale:?} cancelled={interrupted:?}");
