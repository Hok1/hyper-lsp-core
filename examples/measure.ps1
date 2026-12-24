$ErrorActionPreference = 'Stop'
$driver = (Resolve-Path 'target/release/examples/measure.exe').Path
foreach ($round in 1..3) {
    $process = [Diagnostics.Process]::new()
    $process.StartInfo.FileName = $driver
    $process.StartInfo.UseShellExecute = $false
    $process.StartInfo.CreateNoWindow = $true
    $process.StartInfo.RedirectStandardOutput = $true
    [void]$process.Start()
    $peak = 0L
    $samples = 0
    while (!$process.HasExited) {
        $process.Refresh()
        try {
            $peak = [Math]::Max($peak, $process.PeakWorkingSet64)
            $samples++
        } catch [InvalidOperationException] { break }
        Start-Sleep -Milliseconds 5
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw 'measure failed' }
    $lines = $process.StandardOutput.ReadToEnd().Trim() -split '\r?\n'
    $process.Dispose()
    [ordered]@{
        round = $round
        peakWorkingSetBytes = $peak
        samples = $samples
        results = @($lines | ForEach-Object { $_ | ConvertFrom-Json })
    } | ConvertTo-Json -Compress -Depth 4
}
