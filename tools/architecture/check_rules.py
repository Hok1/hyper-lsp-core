"""Diff sentinel for new policy-shaped Rust code. Not a proof of absence."""
from collections import Counter
import json
from pathlib import Path
import re
import subprocess
from gate import check_specs, require

RISK = re.compile(r"""(?ix)
    \bconst\s+\w*(limit|max|min|budget|cap|bytes|timeout|depth|quota|threshold|default|exclude)\w*\b
    |\b(timeout|recv_timeout|set_read_timeout|set_write_timeout|from_secs|from_millis|truncate|take|skip|clamp|unwrap_or(?=\s*\(\s*[1-9])|starts_with|ends_with|ignore|exclude|fallback|default)\s*\(
    |\b(Status::Partial|Error::BudgetExceeded|env::var|option_env!|cfg!|limit_bytes|sync_channel)\b
    |(?:>=?|<=?|==|!=|/|\*|<<|\.\.=?)\s*[1-9][\d_]*(?:[iu](?:size|8|16|32|64|128))?\b
    |\b(?:let|static)\s+\w*(limit|max|budget|cap|depth|quota|timeout|threshold)\w*\b
""")
def risky(lines):
    return Counter(s for line in lines if (s:=line.strip()) and not s.startswith("//") and RISK.search(s))

def check(base):
    registry=json.loads(Path("docs/product-rules.json").read_text(encoding="utf8"))
    check_specs(registry)
    diff=subprocess.check_output(["git","diff","--no-ext-diff","--unified=0",base,"HEAD","--","src"],encoding="utf8")
    added,removed=Counter(),Counter()
    for line in diff.splitlines():
        if line.startswith("+++ b/"):
            path=line[6:]
        elif line.startswith("+") and not line.startswith("+++"):
            added.update((path,s) for s in risky([line[1:]]))
        elif line.startswith("--- a/"):
            path=line[6:]
        elif line.startswith("-") and not line.startswith("---"):
            removed.update((path,s) for s in risky([line[1:]]))
    approved=Counter((s["path"],s["statement"]) for s in registry if "statement" in s)
    missing=added-removed-approved
    require(not missing,f"Review new product rules in docs/product-rules.json: {sorted(missing)}")

if __name__=="__main__":
    import sys
    check(sys.argv[1])
