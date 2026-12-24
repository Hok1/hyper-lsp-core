import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile

PIN = "ac5c76afda7f66d0abe32e25f8e9d35a874f4aac"
TARGETS = ("x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc",
           "x86_64-apple-darwin", "aarch64-apple-darwin")
package = tomllib.loads(Path("Cargo.toml").read_text())["package"]
name, version = package["name"], package["version"]
prefix = f"{name}-{version}"
dist = Path("target/dist")


def output(*args):
    return subprocess.check_output(args, encoding="utf-8").strip()


def bundle():
    target = output("rustc", "-vV").split("host: ")[1].splitlines()[0]
    if target not in TARGETS:
        sys.exit("Unexpected host")
    binary = name + (".exe" if os.name == "nt" else "")
    exe = Path("target/release") / binary
    print("All-features baseline bytes", exe.stat().st_size)
    subprocess.run(["cargo", "build", "--locked", "--offline", "--release",
                    "--features", "cli", "--bin", name], check=True,
                   env=dict(os.environ, CARGO_PROFILE_RELEASE_STRIP="symbols",
                            CARGO_PROFILE_RELEASE_OPT_LEVEL="s"))
    print("Standalone CLI bytes", exe.stat().st_size)
    dist.mkdir(parents=True, exist_ok=True)
    archive = dist / f"{prefix}-{target}.zip"
    metadata = json.loads(output("cargo", "metadata", "--offline", "--locked",
                                 "--features", "cli", "--format-version", "1"))
    deps = output("cargo", "tree", "--offline", "--locked", "--features", "cli",
                  "-e", "normal", "--prefix", "none").splitlines()
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        z.write(exe, binary)
        for file in ("LICENSE", "THIRD_PARTY.md", "docs/fixtures.json"):
            z.write(file)
        for p in metadata["packages"]:
            key = f"{p['name']} v{p['version']}"
            if p["source"] and any(line.split(" (")[0] == key for line in deps):
                files = list(Path(p["manifest_path"]).parent.glob("LICENSE*"))
                if not files:
                    sys.exit(f"Missing notice for {key}")
                for file in files:
                    z.write(file, f"licenses/{key}/{file.name}")
    with tempfile.TemporaryDirectory() as tmp, zipfile.ZipFile(archive) as z:
        cli = Path(z.extract(binary, tmp))
        cli.chmod(0o755)
        subprocess.run([sys.executable, ".github/smoke.py", cli, version], check=True)
    if target == TARGETS[0]:
        subprocess.run(["cargo", "package", "--offline", "--locked", "--no-verify"], check=True)
        crate = Path("target/package") / f"{prefix}.crate"
        shutil.copy2(crate, dist)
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
    subprocess.run(["git", "merge-base", "--is-ancestor", PIN, "HEAD"], check=True)
    subprocess.run(["git", "diff", "--exit-code", PIN, "HEAD", "--",
                    "src", "Cargo.toml", "Cargo.lock", "docs/contract.md"], check=True)
    expected = {f"{prefix}-{t}.zip": t for t in TARGETS}
    expected[f"{prefix}.crate"] = "source"
    if set(expected) != {p.name for p in dist.iterdir()}:
        sys.exit("Unexpected release files")
    assets = []
    for file, target in expected.items():
        data = (dist / file).read_bytes()
        if not data:
            sys.exit("Empty asset")
        assets.append(dict(name=file, target=target, bytes=len(data),
                           sha256=hashlib.sha256(data).hexdigest()))
    result = dict(crate=name, version=version, tag=tag, sdk_pin=PIN,
                  commit=output("git", "rev-parse", "HEAD"), assets=assets)
    meta = dist / "manifest.json"
    meta.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    sums = "".join(f"{a['sha256']}  {a['name']}\n" for a in assets)
    sums += hashlib.sha256(meta.read_bytes()).hexdigest() + "  manifest.json\n"
    (dist / "SHA256SUMS").write_text(sums, encoding="ascii")


if __name__ == "__main__":
    if sys.argv[1:] == ["bundle"]:
        bundle()
    elif sys.argv[1:2] == ["manifest"] and len(sys.argv) == 3:
        manifest(sys.argv[2])
    else:
        sys.exit("Expected bundle or manifest vVERSION")
