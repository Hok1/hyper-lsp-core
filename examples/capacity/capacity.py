"""Aggregate only. Input is an anonymous pipe; do not emit source, URIs or facts."""
from pathlib import Path
import hashlib, json, sqlite3, struct, sys, time, zlib

def report(kind, **data):
    print("CAP", kind, json.dumps(data,sort_keys=True),flush=True)

def dist(nums):
    a=sorted(nums)
    return [len(a),sum(a),a[(len(a)-1)//2],a[(len(a)*95+99)//100-1],a[(len(a)*99+99)//100-1],a[-1]]

def measure(db,label):
    c=db.execute
    n,payload,fields=c("""SELECT count(*),sum(length(payload)),
    sum(length(cast(uri AS blob))+length(provider)+length(config)+length(checksum)+length(source)+1)
    FROM shared_facts_v1""").fetchone()
    page=c("pragma page_size").fetchone()[0]
    size=c("pragma page_count").fetchone()[0]*page
    free=c("pragma freelist_count").fetchone()[0]*page
    other=c("select count(*) from symbols_v2").fetchone()[0] if label=='actual' else 0
    try:
        pages=c("select pagetype,count(*),sum(payload),sum(unused) from dbstat where name='shared_facts_v1' group by pagetype").fetchall()
    except sqlite3.OperationalError:
        pages=None
    report(label,rows=n,payload=payload,field_bytes=fields,db=size,page=page,free=free,residual=size-payload-fields,stock_names=other,page_groups=pages)

actual=sqlite3.connect("file:target/actual/index-v1.sqlite?mode=ro",uri=True)
measure(actual,"actual")
schema=actual.execute("select sql from sqlite_schema where name='shared_facts_v1'").fetchone()[0]
identity=actual.execute("select distinct provider,version,config from shared_facts_v1").fetchall()
assert len(identity)==1
saved=dict(actual.execute("select uri,length(payload) from shared_facts_v1"))
actual.close()
# Physical size replay of per-file zlib 6. Preserve the key widths, attributes,
# order, transaction membership and original 100 MB total / 3 cap.
db=sqlite3.connect("target/deflate.sqlite")
db.executescript("pragma page_size=8192;pragma journal_mode=delete;pragma synchronous=full;pragma cache_size=-256;pragma secure_delete=on;pragma max_page_count=4069;"+schema+";")
sizes={k:[] for k in ['all','routes','unit','structure','z1','z6','z9','z6_per_section','saved','not_saved','meta']}
cpu=[0,0]
group=None
rows=[]
failed=0
def submit():
    global failed
    try:
        with db:
            db.executemany("insert into shared_facts_v1 values(?,?,?,?,?,?,?)",rows)
    except sqlite3.OperationalError as err:
        assert err.sqlite_errorcode==sqlite3.SQLITE_FULL,err
        failed+=len(rows)
    rows.clear()
inp=sys.stdin.buffer
while line:=inp.readline():
    batch,keylen,n=map(int,line.split())
    if batch!=group and rows: submit()
    group=batch
    uri=inp.read(keylen).decode()
    data=inp.read(n)
    assert len(data)==n
    boundary,routes=struct.unpack_from('<II',data)
    assert 8<=routes<=boundary<=n
    if uri in saved: assert saved[uri]==n
    sizes['all'].append(n)
    sizes['meta'].append(keylen+len(identity[0][0])+len(identity[0][2])+65)
    sizes['saved' if uri in saved else 'not_saved'].append(n)
    sizes['routes'].append(routes-8)
    sizes['unit'].append(boundary-routes)
    sizes['structure'].append(n-boundary)
    start=time.process_time_ns()
    z=zlib.compress(data,6)
    cpu[0]+=time.process_time_ns()-start
    start=time.process_time_ns()
    assert zlib.decompress(z)==data
    cpu[1]+=time.process_time_ns()-start
    sizes['z6'].append(len(z))
    sizes['z1'].append(len(zlib.compress(data,1)))
    sizes['z9'].append(len(zlib.compress(data,9)))
    sizes['z6_per_section'].append(8+sum(len(zlib.compress(chunk,6)) for chunk in (data[8:routes],data[routes:boundary],data[boundary:])))
    digest=hashlib.sha256(data).digest()
    rows.append((uri,*identity[0],digest,z,digest))
if rows: submit()
assert len(sizes['all'])==11992
report('distribution',**{k:dist(v) for k,v in sizes.items()})
measure(db,"deflate6_replay")
report("deflate6",failed_files=failed,encode_decode_cpu_ns=cpu,sqlite=sqlite3.sqlite_version)
db.close()
