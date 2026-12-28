// Disposable single-slot proof. Only a complete calibration publishes a token.
pub struct Coverage {
    session: Arc<Session>,
    binding: crate::Handle,
    revision: u64,
    token: Arc<()>,
}
impl Session {
    pub fn cover(self:&Arc<Self>, files:Arc<dyn WorkspaceFiles>, c:&Cancellation,
        mut project:impl FnMut(&crate::Handle,&str)->Result<Vec<String>>) -> Result<Option<Coverage>> {
        let Some(epoch)=files.trusted_epoch() else {return Ok(None)};
        let h=self.handle_with_files(files.clone());
        let revision=h.revision();
        if revision==u64::MAX || files.trusted_epoch()!=Some(epoch){return Err(Error::Stale)}
        let token=Arc::new(());
        {
            let mut state=self.rt.state.lock().unwrap();
            if !self.active(&state){return Err(Error::Denied)}
            state.projection=Arc::downgrade(&token);
            if std::env::var("PAIR").unwrap()!="split"{
            return Ok(Some(Coverage{session:self.clone(),binding:h,revision,token}))
        }
        state.store.as_mut().ok_or(Error::Unavailable)?.begin_projection()?;
        }
        let mut batch=vec![];
        let mut leases=vec![];
        let write=|rows:&mut Vec<(String,Vec<String>)>|->Result<()>{
            if c.cancelled(){return Err(Error::Cancelled)}
            if h.revision()!=revision{return Err(Error::Stale)}
            let mut state=self.rt.state.lock().unwrap();
            if !self.active(&state) || !state.projection.ptr_eq(&Arc::downgrade(&token))
                || state.sessions[&self.id].revision!=revision {return Err(Error::Stale)}
            state.store.as_mut().ok_or(Error::Unavailable)?.add_projection(rows,c)?;
            rows.clear();
            Ok(())
        };
        h.visit_files(&self.id,revision,c,&mut |uri|{
            let keys=project(&h,uri)?;
            let size=uri.len()+keys.iter().map(|k|k.capacity()+std::mem::size_of::<String>()).sum::<usize>()+128;
            leases.push(h.reserve(size)?);
            batch.push((uri.to_string(),keys));
            if batch.len()==32 {write(&mut batch)?;leases.clear();}
            Ok(())
        })?;
        if !batch.is_empty(){write(&mut batch)?;}
        if h.revision()!=revision{return Err(Error::Stale)}
        if c.cancelled(){return Err(Error::Cancelled)}
        Ok(Some(Coverage{session:self.clone(),binding:h,revision,token}))
    }
}
impl Coverage {
    pub fn candidates(&self,rev:u64,c:&Cancellation,keys:&[String])->Result<Vec<String>>{
        if c.cancelled(){return Err(Error::Cancelled)}
        if rev!=self.revision || self.binding.revision()!=rev {return Err(Error::Stale)}
        let found={
            let mut state=self.session.rt.state.lock().unwrap();
            if !self.session.active(&state){return Err(Error::Denied)}
            if !state.projection.ptr_eq(&Arc::downgrade(&self.token))
             || state.sessions[&self.session.id].revision!=rev{return Err(Error::Stale)}
            state.store.as_mut().ok_or(Error::Unavailable)?.query_projection(keys,c)?
        };
        if c.cancelled(){return Err(Error::Cancelled)}
        if self.binding.revision()!=rev{return Err(Error::Stale)}
        Ok(found)
    }
}
