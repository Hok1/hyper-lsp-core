param([switch]$Shared, [ValidateSet('legacy', 'manifest')][string]$Implementation)
$ErrorActionPreference = 'Stop'
if ([IntPtr]::Size -ne 8) { throw 'This sampler requires 64-bit Windows' }
if (-not ('HyperPrivate' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class HyperPrivate {
    [StructLayout(LayoutKind.Explicit, Size=96)]
    struct Counters {
        [FieldOffset(0)] public uint cb;
        [FieldOffset(80)] public ulong privateWorkingSet;
    }
    [DllImport("psapi.dll", SetLastError=true)]
    static extern bool GetProcessMemoryInfo(IntPtr process, ref Counters counters, uint size);
    public static ulong Sample(IntPtr process) {
        var counters = new Counters { cb=96 };
        return GetProcessMemoryInfo(process, ref counters, 96) ? counters.privateWorkingSet : 0;
    }
}
"@
}
if ($Shared -and $Implementation) { throw 'Select one fixture' }
if ($Shared -or $Implementation) {
    $suite = if ($Shared) { 'persisted_facts' } else { 'reference_delivery' }
    $build = cargo test --offline --locked --release --all-features -j1 --test $suite --no-run --message-format=json
    if ($LASTEXITCODE) { throw 'Fixture build failed' }
    $driver = @($build | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.target.name -eq $suite -and $_.executable } |
        ForEach-Object { $_.executable })
    if ($driver.Count -ne 1) { throw 'Expected a single test binary' }
    $driver = $driver[0]
} else {
    $driver = (Resolve-Path 'target/release/examples/pipeline.exe').Path
}
foreach ($round in 1..3) {
    $p = [Diagnostics.Process]::new()
    $p.StartInfo.FileName = $driver
    if ($Shared) { $p.StartInfo.Arguments = '--ignored --exact elastic_mixed_residency --nocapture' }
    if ($Implementation) { $p.StartInfo.Arguments = "--exact implementation_$Implementation --nocapture" }
    $p.StartInfo.UseShellExecute = $false
    $p.StartInfo.CreateNoWindow = $true
    $p.StartInfo.RedirectStandardOutput = $true
    [void]$p.Start()
    $output = $p.StandardOutput.ReadToEndAsync()
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $samples = [Collections.Generic.List[object]]::new()
    while (!$p.HasExited) {
        $ws = [HyperPrivate]::Sample($p.Handle)
        if ($ws -gt 0) { $samples.Add(@($watch.ElapsedMilliseconds,$ws)) }
        if ($Implementation) { Start-Sleep -Milliseconds 1 } else { Start-Sleep -Milliseconds 25 }
    }
    $p.WaitForExit()
    if ($p.ExitCode -ne 0 -or !$samples.Count) { throw 'Pipeline or sampling failed' }
    $values = @($samples | ForEach-Object { $_[1] } | Sort-Object)
    $lines = $output.GetAwaiter().GetResult().Trim() -split '\r?\n'
    $p.Dispose()
    if (($Shared -or $Implementation) -and !($lines -match '^test result: ok\. 1 passed;')) {
        throw 'Isolated residency fixture did not run'
    }
    [ordered]@{
        round = $round
        peakPrivateBytes = $values[-1]
        medianPrivateBytes = $values[[int][Math]::Floor($values.Count / 2)]
        results = @(if ($Shared -or $Implementation) { $lines } else { $lines | ForEach-Object { $_ | ConvertFrom-Json } })
        samplesMsBytes = $samples
    } | ConvertTo-Json -Compress -Depth 5
}
