import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tomllib

H1_BASELINE = "ac5c76afda7f66d0abe32e25f8e9d35a874f4aac"
TARGET = "x86_64-pc-windows-msvc"
package = tomllib.loads(Path("Cargo.toml").read_text())["package"]
name, version = package["name"], package["version"]
prefix = f"{name}-{version}"
dist = Path("target/dist")


def output(*args):
    return subprocess.check_output(args, encoding="utf-8").strip()


def bundle():
    target = output("rustc", "-vV").split("host: ")[1].splitlines()[0]
    if target != TARGET:
        sys.exit("Unexpected host")
    metadata = json.loads(output("cargo", "metadata", "--offline", "--locked",
                                 "--no-deps", "--format-version", "1"))
    sdk = next(p for p in metadata["packages"] if p["name"] == name)
    if "cli" in sdk["features"] or any("bin" in t["kind"] for t in sdk["targets"]):
        sys.exit("Expected an embedded SDK without standalone commands")
    dist.mkdir(parents=True, exist_ok=True)
    subprocess.run(["cargo", "package", "--offline", "--locked", "--no-verify"], check=True)
    crate = Path("target/package") / f"{prefix}.crate"
    shutil.copy2(crate, dist)
    verify_crate(crate)


def verify_crate(crate):
    with tarfile.open(crate) as tar:
        info = json.load(tar.extractfile(f"{prefix}/.cargo_vcs_info.json"))
        if info["git"] != {"sha1": output("git", "rev-parse", "HEAD")}:
            sys.exit("Unexpected crate revision")
        for src in Path("src").rglob("*.rs"):
            if tar.extractfile(f"{prefix}/{src.as_posix()}").read() != src.read_bytes():
                sys.exit("Packaged source mismatch")


def manifest(tag):
    if tag != f"v{version}":
        sys.exit("Tag must match Cargo version")
    subprocess.run(["git", "merge-base", "--is-ancestor", H1_BASELINE, "HEAD"], check=True)
    subprocess.run(["git", "diff", "--exit-code", H1_BASELINE, "HEAD", "--",
                    "docs/fixtures.json"], check=True)
    if output("git", "rev-parse", "HEAD:docs/contract.md") != "c4acb9fe0b1a1cdc5118608148682e47801fc3cd":
        sys.exit("Unexpected embedded H1 contract revision")
    expected = {f"{prefix}.crate": "source"}
    if set(expected) != {p.name for p in dist.iterdir()}:
        sys.exit("Unexpected release files")
    commit = output("git", "rev-parse", "HEAD")
    if os.environ.get("GITHUB_SHA", commit) != commit:
        sys.exit("Release checkout differs from the requested revision")
    verify_crate(dist / f"{prefix}.crate")
    assets = []
    for file, target in expected.items():
        data = (dist / file).read_bytes()
        if not data:
            sys.exit("Empty asset")
        asset = dict(name=file, target=target, bytes=len(data),
                     sha256=hashlib.sha256(data).hexdigest())
        with tarfile.open(dist / file) as archive:
            asset["unpacked_file_bytes"] = sum(f.size for f in archive if f.isfile())
        assets.append(asset)
    result = dict(crate=name, version=version, tag=tag, sdk_pin=commit,
                  commit=commit, assets=assets)
    meta = dist / "manifest.json"
    meta.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    sums = "".join(f"{a['sha256']}  {a['name']}\n" for a in assets)
    sums += hashlib.sha256(meta.read_bytes()).hexdigest() + "  manifest.json\n"
    (dist / "SHA256SUMS").write_text(sums, encoding="ascii", newline="\n")


if __name__ == "__main__":
    if sys.argv[1:] == ["bundle"]:
        bundle()
    elif sys.argv[1:2] == ["manifest"] and len(sys.argv) == 3:
        manifest(sys.argv[2])
    else:
        sys.exit("Expected bundle or manifest vVERSION")
