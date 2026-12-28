"""Semantic Clippy pass, including a real aliased filesystem violation."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
from gate import lint, require

HERE = Path(__file__).resolve().parent
IO = "clippy::disallowed_methods"
DB = "clippy::disallowed_types"
CORE = {
    "src/cli.rs": [IO],
    "src/host.rs": [IO],
    "src/index.rs": [IO, DB],
    "src/index/store.rs": [IO, DB],
    "src/protocol/page_buffer.rs": [IO],
}

def diagnostics(root, flags):
    result = subprocess.run(["cargo","clippy","--lib","--offline","--no-deps","--message-format=json",
        *flags,"--","--force-warn",IO,"--force-warn",DB],cwd=root,
        env=dict(os.environ,CLIPPY_CONF_DIR=str(HERE)),stdout=subprocess.PIPE,encoding="utf8")
    messages = [json.loads(line) for line in result.stdout.splitlines()]
    if result.returncode:
        for message in messages:
            if message.get("reason")=="compiler-message":
                print(message["message"]["rendered"])
        raise RuntimeError("Clippy failed")
    return messages

if __name__=="__main__":
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        (root/"src").mkdir()
        (root/"Cargo.toml").write_text('[package]\nname="injected"\nversion="0.0.0"\nedition="2024"\n')
        (root/"src/lib.rs").write_text('use std::fs::read_to_string as source; pub fn bypass(){let _=source("file");}')
        messages=diagnostics(root,[])
        require(any((m["message"].get("code") or {}).get("code")==IO for m in messages
                    if m.get("reason")=="compiler-message"),"Clippy did not detect injected source read")
        try:
            lint(messages,{})
        except ValueError:
            print("Injected aliased direct read rejected")
        else:
            raise RuntimeError("bypass not rejected")
    lint(diagnostics(Path.cwd(),["--locked","--all-features"]),CORE)
