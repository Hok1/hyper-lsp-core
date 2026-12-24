# Core release

Use manifest.json sdk_pin as the exact Cargo Git rev. The pin, workflow checkout, source crate revision and release tag identify the same commit. Release checks packaged Rust files and compares H1 and its fixtures to the original baseline. Do not mix Git revisions in one dependency graph. No crates.io publication is involved.

Use the source .crate as an unpacked Cargo path dependency or use the pinned Git dependency. The optional native ZIP is the fixture CLI only. It uses the cli feature. SQLite, parser and disk remain optional library features. No server installation is required. Core sizes are shared costs. Measure each language separately.

For a clean checkout on Windows x64 (x86_64-pc-windows-msvc) in Git Bash with Rust stable and Python 3.12 run the following commands. The Windows all-features job also runs cargo package and verifies the archive revision and Rust sources. Cargo package skips its second build because the matrix tests and builds the checkout in both feature configurations.

```sh
cargo fetch --locked
cargo build --offline --locked --release --all-features
python .github/release.py bundle
```

After both Windows Core checks (--all-features and --no-default-features) pass on main, dispatch Release on main with the successful push run ID and the unused Cargo version tag. Release consumes the same build artifacts, rejects a mismatched SHA or version and creates a fresh tag. Never retarget a published tag.

```sh
gh workflow run release.yml --ref main -f tag=v0.1.1 -f run_id=RUN_ID
gh release download v0.1.1 -R Hok1/hyper-lsp-core
sha256sum -c SHA256SUMS
gh attestation verify hyper-lsp-core-0.1.1.crate -R Hok1/hyper-lsp-core
gh attestation verify hyper-lsp-core-0.1.1-x86_64-pc-windows-msvc.zip -R Hok1/hyper-lsp-core
```

manifest.json lists the Windows x64 target, source package, exact bytes and SHA-256 digests. Unzip the native CLI and run it in the extracted directory.

```sh
./hyper-lsp-core.exe --version
./hyper-lsp-core.exe query --root file:///fixture/ --request docs/fixtures.json --json
```
