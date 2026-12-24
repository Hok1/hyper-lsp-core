import json
import subprocess
import sys
from pathlib import Path

exe, version = sys.argv[1:]
if subprocess.check_output([exe, "--version"], text=True).strip() != version:
    sys.exit("CLI version mismatch")
fixture = Path("docs/fixtures.json")
output = subprocess.check_output([exe, "query", "--root", "file:///fixture/",
                                  "--request", fixture, "--json"])
if json.loads(output) != json.loads(fixture.read_bytes())["response"]:
    sys.exit("H1 response mismatch")
