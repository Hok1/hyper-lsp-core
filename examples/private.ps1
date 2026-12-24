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
$driver = (Resolve-Path 'target/release/examples/pipeline.exe').Path
foreach ($round in 1..3) {
    $p = [Diagnostics.Process]::new()
    $p.StartInfo.FileName = $driver
    $p.StartInfo.UseShellExecute = $false
    $p.StartInfo.CreateNoWindow = $true
    $p.StartInfo.RedirectStandardOutput = $true
    [void]$p.Start()
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $samples = [Collections.Generic.List[object]]::new()
    while (!$p.HasExited) {
        $ws = [HyperPrivate]::Sample($p.Handle)
        if ($ws -gt 0) { $samples.Add(@($watch.ElapsedMilliseconds,$ws)) }
        Start-Sleep -Milliseconds 25
    }
    $p.WaitForExit()
    if ($p.ExitCode -ne 0 -or !$samples.Count) { throw 'Pipeline or sampling failed' }
    $values = @($samples | ForEach-Object { $_[1] } | Sort-Object)
    $lines = $p.StandardOutput.ReadToEnd().Trim() -split '\r?\n'
    $p.Dispose()
    [ordered]@{
        round = $round
        peakPrivateBytes = $values[-1]
        medianPrivateBytes = $values[[int][Math]::Floor($values.Count / 2)]
        results = @($lines | ForEach-Object { $_ | ConvertFrom-Json })
        samplesMsBytes = $samples
    } | ConvertTo-Json -Compress -Depth 5
}
