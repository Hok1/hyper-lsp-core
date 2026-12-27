$ErrorActionPreference = 'Stop'
$report = 'manifest-scale.jsonl'
if (Test-Path $report) { throw 'Use a fresh output directory' }
rustc -Vv
git rev-parse HEAD
cargo test --locked --offline -j1 --release --all-features --test manifest_scale --no-run
if ($LASTEXITCODE) { throw 'Scale harness build failed' }
foreach ($n in 10000,30000) {
    foreach ($mode in 'memory','sqlite') {
        $env:SCALE_N = "$n"
        $env:SCALE_MODE = $mode
        $result = cargo test --locked --offline -j1 --release --all-features --test manifest_scale -- --ignored --exact scale --nocapture
        $code = $LASTEXITCODE
        $result | ForEach-Object { Write-Host $_ }
        $rows = @($result | Where-Object { $_ -match '^SCALE ' } | ForEach-Object { $_.Substring(6) })
        $rows | Add-Content -LiteralPath $report -Encoding utf8
        if ($code -or !($result -match '^test result: ok\. 1 passed;')) { throw "Scale $n $mode failed" }
        $expected = if ($mode -eq 'memory') { 10 } else { 9 }
        if ($rows.Count -ne $expected) { throw 'Incomplete receipt' }
    }
}
