"""Only disposable Windows CI databases created by the Hadoop harness."""
from pathlib import Path
import hashlib, os, sqlite3, sys, tempfile

assert os.environ.get("GITHUB_ACTIONS") == "true"
root = Path(tempfile.gettempdir()) / ("mixed-hadoop-" + str(int(sys.argv[1])))
path = root / "index-v1.sqlite"
assert path.is_file() and path.resolve().parent == root.resolve()
def digest():
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").digest()
before = digest()
db = sqlite3.connect(path.as_uri()+"?mode=rw", uri=True)
db.executescript("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON; PRAGMA cache_size=-256; PRAGMA max_page_count=4069;")
schema = db.execute("select sql from sqlite_schema where name='shared_facts_v1'").fetchone()[0]
assert ("WITHOUT ROWID" in schema.upper()) == (sys.argv[2]=="raw")
assert db.execute("pragma page_size").fetchone()[0] == 8192
query = "select count(*),sum(length(payload)) from shared_facts_v1"
expected = db.execute(query).fetchone()
print("LAYOUT",sys.argv[2],expected,path.stat().st_size,sqlite3.sqlite_version,flush=True)
for op in ("update shared_facts_v1 set payload=zeroblob(length(payload))","delete from shared_facts_v1"):
    db.execute("begin immediate")
    db.execute(op)
    total=sum(f.stat().st_size for f in root.iterdir() if f.is_file())
    journal=(root/"index-v1.sqlite-journal").stat().st_size
    print("JOURNAL",op.split()[0],journal,total,flush=True)
    assert total<=100_000_000 and journal>0
    db.rollback()
    assert digest()==before
    assert db.execute(query).fetchone()==expected
    assert db.execute("pragma integrity_check").fetchone()==("ok",)
db.close()
