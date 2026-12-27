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
p.write_text(p.read_text().replace('[dependencies]', '[dependencies]\nflate2="=1.1.11"'))
p=Path('core/src/index/store.rs')
s=p.read_text()
def swap(x,y):
    global s
    assert s.count(x)==1,x
    s=s.replace(x,y)
swap('checksum BLOB NOT NULL, PRIMARY KEY(uri,provider)) WITHOUT ROWID;', 'checksum BLOB NOT NULL, raw_len INTEGER NOT NULL, PRIMARY KEY(uri,provider));')
swap('SELECT length(payload)', 'SELECT raw_len')
swap('SELECT payload,checksum', 'SELECT payload,checksum,raw_len')
swap('AND length(payload)<=?6','AND raw_len BETWEEN 0 AND ?6')
swap('r.get::<_, Vec<u8>>(1)?)),','r.get::<_, Vec<u8>>(1)?,r.get::<_,usize>(2)?)),')
swap('Some((payload, checksum))','Some((compressed, checksum, raw_len))')
swap('if self.checksum(id, uri, source, &payload)?', '''use std::io::Read;
        let mut payload=vec![0u8;raw_len];
        let mut reader=flate2::read::ZlibDecoder::new(compressed.as_slice());
        reader.read_exact(&mut payload).map_err(|_| Error::Invalid)?;
        if reader.read(&mut [0u8]).map_err(|_| Error::Invalid)? != 0 {return Err(Error::Invalid);}
        if self.checksum(id, uri, source, &payload)?''')
swap('source,payload,checksum)', 'source,payload,checksum,raw_len)')
swap('VALUES(?1,?2,?3,?4,?5,?6,?7)', 'VALUES(?1,?2,?3,?4,?5,?6,?7,?8)')
swap('insert.execute(params![','''use std::io::Write;
                let mut enc=flate2::write::ZlibEncoder::new(Vec::new(),flate2::Compression::new(6));
                enc.write_all(data).map_err(|_| Error::Invalid)?;
                let blob=enc.finish().map_err(|_| Error::Invalid)?;
                if cancel.cancelled(){return Err(Error::Cancelled);}
                insert.execute(params![''')
swap('data,\n                    checksum.as_slice()', 'blob,\n                    checksum.as_slice(),data.len()')
p.write_text(s)
