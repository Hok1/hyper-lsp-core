impl Store {
    pub(crate) fn begin_projection(&mut self)->Result<()> {
        let _claim=self.admit(512*1024)?;
        self.index.0.execute_batch("CREATE TABLE IF NOT EXISTS candidate_doc(id INTEGER PRIMARY KEY,uri TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS candidate_lookup(k TEXT,id INTEGER,PRIMARY KEY(k,id)) WITHOUT ROWID;
            DELETE FROM candidate_lookup;DELETE FROM candidate_doc;")?;
        Ok(())
    }
    pub(crate) fn add_projection(&mut self,rows:&[(String,Vec<String>)],c:&Cancellation)->Result<()>{
        let _claim=self.admit(rows.iter().map(|(uri,keys)|256*1024+uri.len() as u64+
                keys.iter().map(|s|2*s.len() as u64+128).sum::<u64>()).sum())?;
        let tx=self.index.0.transaction()?;
        {
            let mut doc=tx.prepare_cached("INSERT INTO candidate_doc(uri) VALUES(?)")?;
            let mut key=tx.prepare_cached("INSERT OR IGNORE INTO candidate_lookup(k,id) VALUES(?,?)")?;
            for (uri,keys) in rows {
                if c.cancelled(){return Err(Error::Cancelled)}
                if keys.is_empty(){continue}
                doc.execute([uri])?;
                let id=tx.last_insert_rowid();
                for k in keys {key.execute(params![k,id])?;}
            }
        }
        if c.cancelled(){return Err(Error::Cancelled)}
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn query_projection(&mut self,keys:&[String],c:&Cancellation)->Result<Vec<String>> {
        let mut out=std::collections::BTreeSet::new();
        let split=std::env::var("PAIR").unwrap()=="split";
        let max:i64=if split {0}else{self.index.0.query_row("SELECT max(id)/32 FROM candidate_doc",[],|r|r.get(0))?};
        let mut stmt=self.index.0.prepare_cached(if split {"SELECT uri FROM candidate_lookup AS k CROSS JOIN candidate_doc AS d ON d.id=k.id WHERE k.k=?1 AND ?2=0"}else{"SELECT uri FROM candidate_lookup AS k CROSS JOIN candidate_doc AS d ON d.id=k.id WHERE k.k=?1 AND k.segment=?2"})?;
        for k in keys {
            for segment in 0..=max {for uri in stmt.query_map(params![k,segment],|r|r.get::<_,String>(0))? {
                if c.cancelled(){return Err(Error::Cancelled)}
                out.insert(uri?);}
            }
        }
        Ok(out.into_iter().collect())
    }
}

