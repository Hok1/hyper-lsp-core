        visited+=1;
        if let Some(pre)=preview.as_mut(){
            pre.consume(&u,Unit{sites:unit.sites.clone(),syntax_gap:unit.syntax_gap,..Default::default()},&c).unwrap();
            if pre.page.next_cursor.is_some(){
                let mut page=preview.take().unwrap().finish(&first_request);
                page.status=Status::Partial;
                page.complete=false;
                page.reason=Some("Ordered prefix only, coverage check pending".into());
                let before=files.reads.load(Relaxed);
                let page=Delivery::begin(&h,&first_request,&c).finish(Delivery::begin(&h,&first_request,&c).finish(page));
                assert_eq!(page.status,Status::Partial);
                assert_eq!(page.items.len(),200);
                assert!(!page.complete && page.next_cursor.is_some() && page.direct(&first_request).is_none());
                println!("DIRECT preview_us={} visited={visited} reads={} checked_targets={}",start.elapsed().as_micros(),files.reads.load(Relaxed),files.reads.load(Relaxed)-before);
                delivered=Some(page);
            }
        }
