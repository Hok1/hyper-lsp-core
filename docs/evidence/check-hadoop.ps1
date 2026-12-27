# Offline evidence check only. Passing this check does not certify a release.
param([string]$Path = (Join-Path $PSScriptRoot 'hadoop-52151852860.txt'))
$ErrorActionPreference = 'Stop'
$lines = @(Get-Content -LiteralPath $Path)
if ($lines.Count -ne 48) { throw 'Incomplete paired run' }
foreach ($width in 1, 2) {
    $offset = 24 * ($width - 1)
    $sample = $lines[$offset..($offset + 23)]
    foreach ($pattern in @(
        "^LANES width=$width cpu=Ok\(4\)$",
        '^MODEL hadoop .*files=12509 gaps=0 .*decls=230811 keys=421867 edges=11846 ',
        '^FIELDS verified=12509 denied=true stale=true missing=true$',
        '^DIRECT ready_us=\d+ .*parses=11992 v11=0$',
        '^DIRECT oracle_files=12509 chunks=185 ',
        '^CONTROL cursor_pages=185 served=36942 ',
        '^SYMBOL hadoop needle=get total=36942 skip=0 ',
        '^SYMBOL hadoop needle=get total=36942 skip=36800 ',
        '^SYMBOL hadoop needle=startSecureHttpServer total=1 ',
        '^SYMBOL hadoop needle=__absent_case_3141592 total=0 ',
        '^DIRECT rejected_old_generation=true rejected_old_revision=true rejected_old_page=true$',
        '^CONTROL verified=12507 projected_again=2 new_names=1 untrusted_scan_us=\d+$',
        '^CONTROL revoked=Err\(Stale\) stale=Err\(Stale\) cancelled=Err\(Cancelled\)$',
        "^MIX lanes=$width .* exit=0$"
    )) {
        if (@($sample -cmatch $pattern).Count -ne 1) { throw "Missing or duplicate evidence $pattern" }
    }
    foreach ($op in 'definition','implementation','references') {
        if (@($sample -cmatch "^METHOD $op pass=-2 .* status=Ok complete=true ").Count -ne 1 -or
            @($sample -cmatch "^P95 $op us=").Count -ne 1) { throw "Missing operation $op" }
    }
    $queries = @($sample -cmatch '^(SYMBOL |P95 )')
    if ($queries.Count -ne 9) { throw 'Missing P95 records' }
    foreach ($line in $queries) {
        if ($line -cnotmatch ' (?:p95_)?us=(\d+) (?:reads20=\d+ )?raw=\[([0-9, ]+)\]$') { throw 'Invalid timing' }
        $expected = [long]$Matches[1]
        $times = @($Matches[2].Split(',') | ForEach-Object { [long]$_ } | Sort-Object)
        if ($times.Count -ne 20 -or $times[18] -ne $expected) { throw "Invalid P95 $line" }
    }
    $sample -cmatch '^(LANES |DIRECT ready|METHOD |CONTROL verified|MIX )'
}
