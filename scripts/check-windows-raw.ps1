param(
    [Parameter(Mandatory)][string] $Vellum,
    [Parameter(Mandatory)][string] $Queue,
    [Parameter(Mandatory)][string] $CaptureFile
)

$ErrorActionPreference = 'Stop'
$expectedSha = 'c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2'
$root = Split-Path -Parent $PSScriptRoot
$vellum = (Resolve-Path -LiteralPath $Vellum).Path
$captureFile = [System.IO.Path]::GetFullPath($CaptureFile)
if (Test-Path -LiteralPath $captureFile) {
    throw 'Capture output already exists. Use a disposable file-backed RAW queue with an unused output path.'
}
if ($Queue -match '[*?\[\]]') { throw 'Specify the exact capture queue name.' }
$printer = Get-Printer -Name $Queue
if ($printer.Type -ne 'Local' -or $printer.Shared -or $printer.PortName -ne $captureFile) {
    throw 'Use an unshared local Windows queue with the capture file as its port.'
}
$port = Get-PrinterPort -Name $printer.PortName
if ($port.Name -ne $captureFile -or $port.PortMonitor -ne 'Local Port') {
    throw 'The capture port must use the Windows Local Port monitor.'
}

$queueWatcher = [System.IO.FileSystemWatcher]::new(
    (Split-Path -Parent $captureFile), (Split-Path -Leaf $captureFile)
)
$directory = Join-Path ([System.IO.Path]::GetTempPath()) ("vellum-raw-" + [guid]::NewGuid())
New-Item -Path $directory -ItemType Directory | Out-Null
try {
    $routes = Join-Path $directory 'routes.json'
    $journal = Join-Path $directory 'journal.jsonl'
    $ledger = Join-Path $directory 'capture.bin'
    New-Item -Path $journal -ItemType File | Out-Null
    New-Item -Path $ledger -ItemType File | Out-Null
    & $vellum agent prepare-local --journal $journal --ledger $ledger | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Windows prepared journal initialization did not complete.' }
    $profile = @{
        'carton-capture' = @{
            format = 'zpl'
            destination = @{ type = 'windows_raw'; queue = $Queue }
        }
    }
    [System.IO.File]::WriteAllText($routes, ($profile | ConvertTo-Json -Depth 5))
    $jobId = [guid]::NewGuid().ToString()
    $printArgs = @(
        'print', (Join-Path $root 'examples/carton-4x6.vellum'),
        '--data', (Join-Path $root 'examples/carton-data.json'),
        '--dpi', '203', '--format', 'zpl', '--route', 'carton-capture',
        '--routes', $routes, '--prepared', '--journal', $journal, '--job-id', $jobId
    )
    $submission = & $vellum @printArgs
    if ($LASTEXITCODE -ne 0) { throw 'Windows RAW submission did not complete.' }
    $receipt = ConvertFrom-Json -InputObject ($submission -join "`n")
    $spoolId = $receipt.outcome.evidence.spool_id
    if ($receipt.outcome.evidence.kind -ne 'queue_accepted' -or $spoolId -notmatch '^[1-9][0-9]*$') {
        throw "Expected an accepted Windows spooler job ID: $submission"
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    while (-not (Test-Path -LiteralPath $captureFile) -or (Get-Item -LiteralPath $captureFile).Length -ne 544) {
        $remaining = [int]($deadline - [DateTime]::UtcNow).TotalMilliseconds
        if ($remaining -le 0) { throw 'The disposable spool queue did not capture 544 bytes.' }
        $queueWatcher.WaitForChanged(
            [System.IO.WatcherChangeTypes]::Created -bor [System.IO.WatcherChangeTypes]::Changed,
            $remaining
        ) | Out-Null
    }
    $sha = (Get-FileHash -LiteralPath $captureFile -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($sha -ne $expectedSha) { throw "Captured RAW bytes differed from reference: $sha" }
    $replay = & $vellum @printArgs
    if ($LASTEXITCODE -ne 0 -or (ConvertFrom-Json -InputObject ($replay -join "`n")).outcome.evidence.spool_id -ne $spoolId) {
        throw 'Expected replay of the same Windows spooler ID.'
    }
    [pscustomobject] @{
        receipt = 'windows_raw_queue_capture'
        spool_id = $spoolId
        bytes = 544
        sha256 = $sha
        driver = $printer.DriverName
        windows = [Environment]::OSVersion.Version.ToString()
    } | ConvertTo-Json
} finally {
    $queueWatcher.Dispose()
    Remove-Item -LiteralPath $directory -Recurse -Force
}
