"""Run the real public Runtime/SQLite fixture. Never submit this as provider evidence."""
import json
import subprocess
from gate import verify,require

out=subprocess.run(["cargo","test","--locked","--offline","--all-features","--test","persisted_facts",
                    "ready::sparse_coverage","--","--exact","--nocapture"],
                   stdout=subprocess.PIPE, encoding="utf8")
if out.returncode:
    print(out.stdout[-2000:])
    raise SystemExit(out.returncode)
pending={(n,k,s) for n,k in [(100,2),(10000,2),(10000,5)] for s in ["ready","repeat","control","reopened"]}
for line in out.stdout.splitlines():
    if not line.startswith("READY_TRACE "):
        continue
    row=json.loads(line.split(" ",1)[1])
    n,k,stage=row["unrelated"],row["related"],row["stage"]
    pending.remove((n,k,stage))
    required=[f"file:///fixture/z{i:05}" for i in range(k)]
    print(stage,n,k,len(row["reads"]),row["source_bytes"],row["enumerations"],row["hits"],row["elapsed_us"])
    # A probe hashes each actual read; each successful payload in this fixture is a disk hit.
    trace=dict(row,language="core-fixture",stage="ready" if stage=="control" else stage,
               required=required,changed=[],inventory=n+k,hashed=row["reads"],parsed=[],
               loaded=row["reads"] if row["hits"] else [],candidates=row["rows"],
               visited=row["reads"] if row["enumerations"] else [],private_ws_bytes=0,
               trusted=True,complete=True,status="Ok",cursor=None)
    try:
        verify(trace,required,core_fixture=True)
    except ValueError as err:
        if stage!="control" or str(err)!="directory enumeration":
            raise
    else:
        require(stage!="control","full traversal escaped")
require(not pending,"missing Core runtime controls")
