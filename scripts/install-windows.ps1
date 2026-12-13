#Requires -Version 7.4
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Stage', 'Activate', 'Current')]
    [string] $Action,
    [Parameter(Mandatory)]
    [string] $InstallRoot,
    [string] $Version,
    [string] $Downloads,
    [string] $RehearsalRef,
    [string] $RehearsalCommit
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$versionPattern = '\A(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.(0|[1-9][0-9]*))?\z'
$requiredExecutables = 'vellum.exe', 'vellum-desktop.exe'
$client = 'vellum-integrations.exe'
$bridge = 'Vellum.OleDbBridge.exe'
$knownExecutables = $requiredExecutables + $client + $bridge
$root = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallRoot)
$versions = Join-Path $root 'versions'
$active = Join-Path $root 'active-version'

function Assert-ExecutableSet([System.Collections.IDictionary] $Hashes) {
    foreach ($exe in $requiredExecutables) {
        if ($exe -cnotin $Hashes.Keys) { throw "Missing required executable: $exe." }
    }
    foreach ($exe in $Hashes.Keys) {
        if ($exe -cnotin $knownExecutables) { throw "Unexpected executable: $exe." }
    }
    if ($bridge -cin $Hashes.Keys -and $client -cnotin $Hashes.Keys) {
        throw 'The OLE DB bridge requires the integration client.'
    }
}

function Assert-SlotFiles([string] $Directory, [System.Collections.IDictionary] $Hashes) {
    Assert-ExecutableSet $Hashes
    # Legacy core-only receipts cannot vouch for peers added after staging.
    foreach ($file in Get-ChildItem -LiteralPath $Directory -File -Force) {
        if ($file.Extension -ieq '.exe' -and $file.Name -cnotin $Hashes.Keys) {
            throw "Unrecorded executable $($file.Name). Restage the verified ZIP in a fresh root."
        }
    }
    foreach ($exe in $Hashes.Keys) {
        $path = Join-Path $Directory $exe
        $hash = $Hashes[$exe]
        if ($hash -isnot [string] -or $hash -cnotmatch '\A[0-9a-f]{64}\z' -or
            -not (Test-Path -LiteralPath $path -PathType Leaf) -or
            (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $hash) {
            throw "The staged Vellum slot has a missing or changed $exe."
        }
    }
}

function Get-CompletedSlot([string] $SlotVersion) {
    if ($SlotVersion -cnotmatch $versionPattern) { throw 'Expected MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-rc.N.' }
    $slot = Join-Path $versions $SlotVersion
    $receiptPath = Join-Path $slot '.complete'
    if (-not [System.IO.File]::Exists($receiptPath)) {
        throw "Vellum $SlotVersion is not staged."
    }
    try {
        $receipt = Get-Content -LiteralPath $receiptPath -Raw | ConvertFrom-Json -AsHashtable
    } catch {
        throw "Cannot read the verification receipt for Vellum $SlotVersion."
    }
    if ($receipt.version -cne $SlotVersion -or $receipt.executables -isnot [System.Collections.IDictionary]) {
        throw "Invalid verification receipt for Vellum $SlotVersion."
    }
    Assert-SlotFiles $slot $receipt.executables
    $slot
}

if ($Action -eq 'Current') {
    if (-not [System.IO.File]::Exists($active)) { throw 'No Vellum version is active.' }
    Get-CompletedSlot ([System.IO.File]::ReadAllText($active).Trim())
    return
}
if ($Version -cnotmatch $versionPattern) { throw 'Expected MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-rc.N.' }

if ($Action -eq 'Activate') {
    $slot = Get-CompletedSlot $Version
    $pending = Join-Path $root ".activate-$([guid]::NewGuid())"
    try {
        [System.IO.File]::WriteAllText($pending, "$Version`n")
        # Replace the pointer in its own directory; neither version is modified.
        [System.IO.File]::Move($pending, $active, $true)
    } finally {
        [System.IO.File]::Delete($pending)
    }
    $slot
    return
}

if (-not $Downloads) { throw 'Stage requires the directory of signed downloads.' }
$destination = Join-Path $versions $Version
if (Test-Path -LiteralPath $destination) { throw "Vellum $Version is already staged." }

$repository = 'DeandreT/vellum'
$sourceRef = "refs/tags/v$Version"
if ($RehearsalRef -or $RehearsalCommit) {
    if ($RehearsalRef -cnotmatch '\Arefs/heads/[A-Za-z0-9._/-]+\z' -or
        $RehearsalCommit -cnotmatch '\A[0-9a-f]{40}\z') {
        throw 'Rehearsals require both the branch ref and the full source commit.'
    }
    $sourceRef = $RehearsalRef
    $commit = $RehearsalCommit
} else {
    $commit = gh api "repos/$repository/commits/$sourceRef" --jq .sha
    if ($commit -cnotmatch '\A[0-9a-f]{40}\z') { throw "Cannot resolve the source commit for $sourceRef." }
}
$identity = "https://github.com/$repository/.github/workflows/release.yml@$sourceRef"
$issuer = 'https://token.actions.githubusercontent.com'

function Assert-ReleaseAsset([string] $Asset) {
    # Apply the same identity policy as verify-release-asset.sh with native tools.
    gh attestation verify $Asset --repo $repository --cert-identity $identity --cert-oidc-issuer $issuer `
        --source-ref $sourceRef --source-digest $commit --deny-self-hosted-runners `
        --predicate-type 'https://slsa.dev/provenance/v1'
    cosign verify-blob --bundle "$Asset.sigstore.json" `
        --certificate-identity $identity --certificate-oidc-issuer $issuer `
        --certificate-github-workflow-repository $repository `
        --certificate-github-workflow-ref $sourceRef --certificate-github-workflow-sha $commit $Asset
}

$archive = "vellum-v$Version-windows-x86_64.zip"
$inputPath = (Resolve-Path -LiteralPath $Downloads).Path
$staging = Join-Path $versions ".stage-$([guid]::NewGuid())"
[void][System.IO.Directory]::CreateDirectory($staging)
try {
    foreach ($file in 'SHA256SUMS', 'SHA256SUMS.sigstore.json', $archive, "$archive.sigstore.json") {
        Copy-Item -LiteralPath (Join-Path $inputPath $file) -Destination $staging
    }
    $manifest = Join-Path $staging 'SHA256SUMS'
    $zip = Join-Path $staging $archive
    Assert-ReleaseAsset $manifest
    Assert-ReleaseAsset $zip

    $expectedHash = $null
    foreach ($line in Get-Content -LiteralPath $manifest) {
        if ($line -cnotmatch '\A([0-9a-f]{64})  ([A-Za-z0-9._-]+)\z') {
            throw 'Invalid entry in signed SHA256SUMS.'
        }
        if ($Matches[2] -ceq $archive) {
            if ($expectedHash) { throw "Duplicate checksum for $archive." }
            $expectedHash = $Matches[1]
        }
    }
    if (-not $expectedHash -or (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $expectedHash) {
        throw "Missing or mismatched signed checksum for $archive."
    }

    $payload = Join-Path $staging 'release'
    $receipt = @{
        version = $Version
        sourceRef = $sourceRef
        commit = $commit
        archiveSha256 = $expectedHash
        executables = @{}
    }
    # Determine the expected root set from the verified archive, never from
    # the extraction result (which may be incomplete).
    $verified = [System.IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($entry in $verified.Entries) {
            $exe = $entry.FullName
            if ($exe -inotmatch '\A[^/\\]+\.exe\z') { continue }
            if ($exe -cnotin $knownExecutables -or $entry.Length -eq 0 -or $receipt.executables.ContainsKey($exe)) {
                throw "Unexpected, empty or duplicate Windows ZIP executable: $exe."
            }
            $stream = $entry.Open()
            try {
                $receipt.executables[$exe] = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash.ToLowerInvariant()
            } finally {
                $stream.Dispose()
            }
        }
    } finally {
        $verified.Dispose()
    }
    Assert-ExecutableSet $receipt.executables
    Expand-Archive -LiteralPath $zip -DestinationPath $payload
    Assert-SlotFiles $payload $receipt.executables
    [System.IO.File]::WriteAllText((Join-Path $payload '.complete'), ($receipt | ConvertTo-Json))
    [System.IO.Directory]::Move($payload, $destination)
} finally {
    try {
        Remove-Item -LiteralPath $staging -Recurse -Force
    } catch {
        Write-Warning "Could not remove staging directory '$staging': $($_.Exception.Message)" -WarningAction Continue
    }
}
$destination
