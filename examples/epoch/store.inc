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
        let mut stmt=self.index.0.prepare_cached("SELECT uri FROM candidate_lookup AS k CROSS JOIN candidate_doc AS d ON d.id=k.id WHERE k.k=?")?;
        for k in keys {
            for uri in stmt.query_map([k],|r|r.get::<_,String>(0))? {
                if c.cancelled(){return Err(Error::Cancelled)}
                out.insert(uri?);
            }
        }
        Ok(out.into_iter().collect())
    }
}

