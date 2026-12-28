"""Shared ready-query evidence validator. Its oracle is a reviewed fixture, not query output."""
import json
import sys

def require(condition, message):
    if not condition:
        raise ValueError(message)

def verify(row, expected, *, core_fixture=False):
    stage = row["stage"]
    require(row["language"] in (("core-fixture",) if core_fixture else ("java", "web", "rust")), "unexpected provider")
    require(row["rows"] == expected and row["cursor"] is None, "wrong ordered endpoints or unfinished pages")
    if not core_fixture:
        require(row["private_ws_bytes"] > 0 and row["elapsed_us"] > 0, "missing measurement")
    for key in ("inventory", "source_bytes", "hits", "enumerations", "elapsed_us",
                "private_ws_bytes", "revision", "delivered_revision"):
        require(type(row[key]) is int and row[key] >= 0, key)
    for key in ("reads", "hashed", "parsed", "loaded", "visited", "candidates", "required", "changed"):
        require(type(row[key]) is list and all(type(f) is str and f for f in row[key]), key)
    require(type(row["trusted"]) is bool and type(row["complete"]) is bool, "invalid coverage")
    if stage == "rejected":
        require(row["status"] in ("Denied", "Cancelled", "Stale", "Error")
                and not row["complete"] and not expected, "rejected result escaped")
        if row["status"] == "Denied":
            require(not any(row[k] for k in ("reads","visited","candidates","enumerations"))
                    and not row["source_bytes"] and not row["loaded"] and not row["hits"]
                    and not row["parsed"] and not row["hashed"], "post-revoke access")
        return
    if stage == "uncertain":
        require(row["reason"] in ("lost", "overflow", "restart", "root", "reauthorized", "unknown")
                and not row["trusted"] and not row["complete"] and row["status"] == "Partial"
                and row["revision"] == row["delivered_revision"], "uncertain coverage")
        return
    require(stage in ("ready", "repeat", "reopened", "incremental"), "stage")
    require(row["trusted"] and row["complete"] and row["status"] == "Ok"
            and row["revision"] == row["delivered_revision"], "not a trusted complete answer")
    changed = set(row["changed"])
    if stage == "incremental":
        require(changed and row["reason"] in ("same_length", "add", "rename", "delete", "draft"), "event")
    else:
        require(not changed, "changed while ready")
    allowed = set(row["required"]) | changed
    require(len(allowed) < row["inventory"], "use a discriminating sparse fixture")
    require(row["enumerations"] == 0, "directory enumeration")
    for key in ("reads", "hashed", "loaded", "visited", "candidates"):
        require(set(row[key]) <= allowed, "unrelated " + key)
    require(set(row["parsed"]) <= changed, "reparsed unchanged input")
    require(row["hits"] <= len(row["loaded"]), "unattributed cache hit")
    require(row["hits"] or not row["loaded"] or changed, "no fact hit reported")
    require(not expected or row["candidates"] or row["loaded"], "no evidence of candidate access")
    require(not row["reads"] or row["source_bytes"], "nonempty fixture bytes missing")
    require(row["reads"] or not row["source_bytes"], "missing read counter")

def lint(messages, exceptions):
    errors = []
    for item in messages:
        if item.get("reason") != "compiler-message":
            continue
        msg = item["message"]
        code = (msg.get("code") or {}).get("code")
        if code not in ("clippy::disallowed_methods", "clippy::disallowed_types"):
            continue
        paths = [s["file_name"].replace(chr(92), "/") for s in msg["spans"] if s["is_primary"]]
        if "Command::new" in msg.get("message","") or not paths or any(code not in exceptions.get(p, []) for p in paths):
            errors.append((code, paths))
    require(not errors, f"unauthorized architecture paths: {errors}")

def check_specs(specs):
    seen = set()
    for spec in specs:
        for field in ("rule", "scope", "unit", "basis", "effect", "boundary"):
            require(type(spec.get(field)) is str and spec[field].strip(), "missing " + field)
        require(spec["rule"] not in seen, "duplicate rule")
        seen.add(spec["rule"])
    require(seen, "empty registry")

def matrix(cases):
    """Require all safety controls for each provider submitted to the CLI."""
    for language in {v["language"] for v in cases.values()}:
        suite = [v for v in cases.values() if v["language"] == language]
        for stage in ("ready", "repeat", "reopened"):
            pairs = {}
            for case in suite:
                if case["stage"] == stage and "pair" in case:
                    unrelated = case["inventory"] - len(set(case["required"]))
                    pairs.setdefault(case["pair"], set()).add(unrelated)
            require(any({100, 10000} <= sizes for sizes in pairs.values()), "missing paired " + stage)
        for stage, key, required in [
            ("incremental", "reason", {"same_length","add","delete","rename","draft"}),
            ("uncertain", "reason", {"lost","overflow","restart","root","reauthorized","unknown"}),
            ("rejected", "status", {"Denied","Cancelled","Stale"}),
        ]:
            missing = required - {v[key] for v in suite if v["stage"] == stage}
            require(not missing, f"{language} missing {stage}: {missing}")

def run(cases, records):
    pending = dict(cases)
    require(pending, "missing fixture")
    groups={}
    for row in records:
        oracle = pending.pop(row["case"])
        for key in ("stage", "language", "inventory", "reason", "revision", "status"):
            require(row.get(key) == oracle.get(key), key)
        verify(dict(row, required=oracle["required"], changed=oracle["changed"]), oracle["rows"])
        if "pair" in oracle:
            vector=tuple(len(row[k]) for k in ("reads","visited","loaded","hashed","parsed","candidates")) + (row["source_bytes"],row["hits"])
            groups.setdefault(oracle["pair"],[]).append((row["inventory"],vector))
    for pair, measurements in groups.items():
        require(len(set(n for n,_ in measurements))>=2 and len(set(v for _,v in measurements))==1,
                "work grew with unrelated inventory: "+pair)
    require(not pending, f"missing cases {list(pending)}")

if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf8") as truth, open(sys.argv[2], encoding="utf8") as trace:
        cases = json.load(truth)
        matrix(cases)
        run(cases, (json.loads(line) for line in trace))
