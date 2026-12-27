"""Runner only. Disposable databases. Never run against a user cache."""
from pathlib import Path
import sqlite3, sys, tempfile, zlib

if len(sys.argv)>1:
    db=Path(tempfile.gettempdir())/('mixed-hadoop-'+str(int(sys.argv[1])))/'index-v1.sqlite'
    assert db.is_file()
    with sqlite3.connect(db.as_uri()+'?mode=ro',uri=True) as conn:
        packed='raw_len' in [r[1] for r in conn.execute('pragma table_info(shared_facts_v1)')]
        stored=raw=n=0
        for data,size in conn.execute('select payload,'+('raw_len' if packed else 'length(payload)')+' from shared_facts_v1'):
            assert not packed or len(zlib.decompress(data))==size
            stored+=len(data)
            raw+=size
            n+=1
        print('LAYOUT',packed,n,stored,raw,db.stat().st_size)
    sys.exit()

p=Path('core/Cargo.toml')
p.write_text(p.read_text().replace('[dependencies]', '[dependencies]\nminiz_oxide="=0.9.1"'))
p=Path('core/src/index/store.rs')
s=p.read_text()
def swap(x,y):
    global s
    assert s.count(x)==1,x
    s=s.replace(x,y)
swap('checksum BLOB NOT NULL, PRIMARY KEY(uri,provider)) WITHOUT ROWID;', 'checksum BLOB NOT NULL, raw_len INTEGER NOT NULL, PRIMARY KEY(uri,provider));')
swap('budget: &Budget,','budget: &std::sync::Arc<Budget>,')
swap('_lease: Lease,','codec_budget: std::sync::Arc<Budget>, _lease: Lease,')
swap('_lease: lease,','codec_budget: budget.clone(), _lease: lease,')
swap('"shared-v1"', '"disposable-packed-test"')
swap('SELECT length(payload)', 'SELECT raw_len')
swap('SELECT payload,checksum', 'SELECT payload,checksum,raw_len')
swap('AND length(payload)<=?6','AND raw_len BETWEEN 0 AND ?6 AND length(payload)<=2*raw_len+128')
swap('let row = stmt','let _codec=self.codec_budget.reserve_spare(max.saturating_mul(2).saturating_add(131072))?; let row = stmt')
swap('r.get::<_, Vec<u8>>(1)?)),','r.get::<_, Vec<u8>>(1)?,r.get::<_,usize>(2)?)),')
swap('Some((payload, checksum))','Some((compressed, checksum, raw_len))')
swap('if self.checksum(id, uri, source, &payload)?', '''let mut payload=vec![0;raw_len];
        let n=miniz_oxide::inflate::decompress_slice_iter_to_slice(&mut payload,std::iter::once(compressed.as_slice()),true,false).map_err(|_| Error::Invalid)?;
        if n!=raw_len {return Err(Error::Invalid);}
        if self.checksum(id, uri, source, &payload)?''')
swap('source,payload,checksum)', 'source,payload,checksum,raw_len)')
swap('VALUES(?1,?2,?3,?4,?5,?6,?7)', 'VALUES(?1,?2,?3,?4,?5,?6,?7,?8)')
swap('insert.execute(params![','''let _codec=self.codec_budget.reserve_spare(data.len().saturating_mul(6).saturating_add(1048576))?;
                let blob=miniz_oxide::deflate::compress_to_vec_zlib(data,6);
                assert!(blob.capacity()<=4*data.len()+1024);
                let mut decoded=vec![0;data.len()];
                let n=miniz_oxide::inflate::decompress_slice_iter_to_slice(&mut decoded,std::iter::once(blob.as_slice()),true,false).map_err(|_| Error::Invalid)?;
                assert_eq!(n,data.len());
                assert!(decoded.as_slice()==data);
                drop(decoded);
                if cancel.cancelled(){return Err(Error::Cancelled);}
                insert.execute(params![''')
swap('data,\n                    checksum.as_slice()', 'blob,\n                    checksum.as_slice(),data.len()')
p.write_text(s)
