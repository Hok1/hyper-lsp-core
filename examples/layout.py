"""Windows-only isolated capacity probe. No workspace cache or language changes."""
import hashlib
import tempfile
import time
from pathlib import Path
import sqlite3
import subprocess
import struct
import sys
import json
import zlib

# Reuse the reviewed, pinned Java fixture's reversible encoder in the runner.
code = Path("scripts/capacity.py").read_text()
exec(code[code.index("keys="):code.index("variants=")])

def sha(b):
    return hashlib.sha256(b).digest()

def collect(f):
    p = subprocess.Popen([sys.argv[1],"scale","--exact","--nocapture"],stdout=subprocess.PIPE)
    n = raw = packed = 0
    for line in p.stdout:
        if b"ROW " not in line:
            continue
        _,uri,h = line[line.index(b"ROW "):].split()
        data = bytes.fromhex(h.decode())
        a,b = struct.unpack_from("<II",data)
        encode,out = codec(keys)
        encode([json.loads(data[8:b]),json.loads(data[b:a]),json.loads(data[a:])])
        blob = tiny(out)
        assert restore(unpack(zlib.decompress(blob,-15),keys)) == data
        path = Path("target/real/hadoop") / uri.decode().removeprefix("file:///fixture/").replace("%20"," ").replace("%23","#")
        assert path.resolve().is_relative_to(Path("target/real/hadoop").resolve())
        f.write(struct.pack("<III",len(uri),len(blob),len(data))+uri+sha(path.read_bytes())+sha(data)+blob)
        n += 1
        raw += len(data)
        packed += len(blob)
    assert p.wait()==0 and n==11992
    print("ROUNDTRIP",n,raw,packed,f.tell(),flush=True)

def measure(f,page,mode):
    f.seek(0)
    with tempfile.TemporaryDirectory() as tmp:
        name = Path(tmp)/"layout.sqlite"
        db = sqlite3.connect(name)
        db.executescript(f"""pragma page_size={page};pragma journal_mode=delete;pragma synchronous=full;
            pragma cache_size=-256;pragma secure_delete=on;pragma max_page_count={33333333//page};
            create table facts(uri text not null,provider text not null,version integer not null,config text not null,
            source blob not null,checksum blob not null,raw_len integer not null,payload blob not null,
            primary key(uri,provider)) {'without rowid' if mode=='index' else ''};
            create table chunks(id integer primary key,data blob not null);""")
        ok = failed = stored = parts = peak = journal = 0
        start=time.perf_counter()
        while True:
            rows=[]
            for i in range(32):
                head=f.read(12)
                if not head: break
                u,n,r=struct.unpack("<III",head)
                rows.append((f.read(u).decode(),"java",11,"java:tree-sitter-java-0.23.5:null",f.read(32),f.read(32),r,f.read(n)))
            if not rows: break
            split=0
            try:
                with db:
                    for row in rows:
                        data=row[-1]
                        chunk=page-128
                        tail=mode=="split" and len(data)>page-640
                        record=row[:-1]+(b"",) if tail else row
                        ident=db.execute("insert into facts values(?,?,?,?,?,?,?,?)",record).lastrowid
                        if tail:
                            for i,pos in enumerate(range(0,len(data),chunk)):
                                assert i<2**20
                                db.execute("insert into chunks values(?,?)",((ident<<20)+i,data[pos:pos+chunk]))
                                split+=1
                    files=list(Path(tmp).iterdir())
                    peak=max(peak,sum(a.stat().st_size for a in files))
                    journal=max(journal,sum(a.stat().st_size for a in files if a!=name))
                ok+=len(rows)
                stored+=sum(len(row[-1]) for row in rows)
                parts+=split
            except sqlite3.OperationalError as e:
                if e.sqlite_errorcode!=sqlite3.SQLITE_FULL: raise
                failed+=len(rows)
        ms=round((time.perf_counter()-start)*1000)
        db.close()
        db=sqlite3.connect(name.as_uri()+"?mode=ro",uri=True)
        assert db.execute("pragma quick_check").fetchone()==("ok",)
        assert db.execute("select count(*) from chunks").fetchone()[0]==parts
        count=total=0
        for ident,digest,size,blob in db.execute("select "+("0" if mode=="index" else "rowid")+",checksum,raw_len,payload from facts"):
            if not blob:
                blob=b"".join(r[0] for r in db.execute("select data from chunks where id>=? and id<? order by id",(ident<<20,(ident+1)<<20)))
            assert len(blob)>0
            # Original bytes already checked at capture. Verify persisted frames too.
            original=restore(unpack(zlib.decompress(blob,-15),keys))
            assert len(original)==size and sha(original)==digest
            count+=1
            total+=len(blob)
        assert count==ok and count+failed==11992 and total==stored
        db.close()
        with name.open("rb") as image:
            image.read(page)
            # No auto-vacuum. Overflow next page numbers here are < 65536.
            overflow=sum(block[0]==0 for block in iter(lambda:image.read(page),b""))
        print("LAYOUT",page,mode,dict(ok=ok,failed=failed,stored=stored,db=name.stat().st_size,overflow=overflow,parts=parts,ms=ms,precommit=peak,journal=journal),flush=True)

with tempfile.TemporaryFile() as stream:
    collect(stream)
    for pg,kind in [(8192,"index"),(8192,"ordinary"),(4096,"ordinary"),(4096,"split"),(8192,"split"),(16384,"ordinary")]:
        measure(stream,pg,kind)
