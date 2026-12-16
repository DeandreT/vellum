#Requires -Version 7.4
param(
    [Parameter(Mandatory)]
    [string] $OutputDirectory,
    [switch] $TestWorkspace
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (-not $IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -ne 'X64') {
    throw 'Build the native ZIP on Windows x64.'
}

$mt = 'mt.exe'
if ($env:GPUI_FXC_PATH) {
    $fxc = [System.IO.Path]::GetFullPath($env:GPUI_FXC_PATH)
    $sdkMt = Join-Path (Split-Path -Parent $fxc) 'mt.exe'
    if (Test-Path -LiteralPath $sdkMt -PathType Leaf) {
        $mt = $sdkMt
    }
}
$mt = (Get-Command $mt -CommandType Application).Source

$target = 'x86_64-pc-windows-msvc'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
$output = New-Item -ItemType Directory -Path $OutputDirectory
$temp = New-Item -ItemType Directory -Path (Join-Path ([System.IO.Path]::GetTempPath()) "vellum-$([guid]::NewGuid())")

Push-Location (Join-Path $PSScriptRoot '..')
try {
    $version = (bash scripts/release-version.sh).Trim()
    if ($TestWorkspace) {
        cargo test --locked --release --workspace --exclude web --target $target
    }
    cargo build --locked --release -p cli -p desktop --target $target
    cargo build --locked --release --manifest-path integrations/Cargo.toml `
        --bin vellum-integrations --target $target --target-dir target

    $stage = New-Item -ItemType Directory -Path (Join-Path $temp.FullName 'stage')
    $bridge = Join-Path $temp.FullName 'Vellum.OleDbBridge.exe'
    $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    $framework = Join-Path ${env:ProgramFiles(x86)} 'Reference Assemblies\Microsoft\Framework\.NETFramework\v4.8'
    if (-not (Test-Path -LiteralPath $csc -PathType Leaf) -or
        -not (Test-Path -LiteralPath (Join-Path $framework 'System.Web.Extensions.dll') -PathType Leaf)) {
        throw 'Packaging the OLE DB bridge requires the x64 .NET Framework compiler and 4.8 reference assemblies.'
    }
    & $csc /nologo /warnaserror /platform:x64 "/lib:$framework" `
        /r:System.Data.dll /r:System.Web.Extensions.dll "/out:$bridge" (Get-Item -LiteralPath 'integrations\windows-bridge\OleDbBridge.cs').FullName

    $binaries = 'vellum.exe', 'vellum-desktop.exe', 'vellum-integrations.exe' |
        ForEach-Object { Join-Path "target\$target\release" $_ }
    foreach ($binary in $binaries + $bridge) {
        $exe = Split-Path -Leaf $binary
        $headers = llvm-readobj --file-headers --coff-imports $binary
        if (-not ($headers -match 'Machine: IMAGE_FILE_MACHINE_AMD64')) {
            throw "$exe is not a Windows x64 executable."
        }
        $imports = $headers | Select-String '^\s*Name:\s+(\S+\.dll)\s*$' |
            ForEach-Object { $_.Matches[0].Groups[1].Value } | Sort-Object -Unique
        # A managed x64 PE can use its CLR header without a native import table.
        if ($exe -ceq 'Vellum.OleDbBridge.exe') {
            if (-not ($headers -match '^\s*CLRRuntimeHeaderRVA: 0x[1-9A-Fa-f][0-9A-Fa-f]*$')) {
                throw "$exe is missing its .NET Framework runtime header."
            }
        }
        elseif (-not $imports) {
            throw "No PE imports read for $exe."
        }
        Write-Host "${exe} imports: $($imports -join ', ')"
        foreach ($dll in $imports) {
            if ($dll -match '^(vcruntime|msvcp|concrt|vcomp|msvcr[0-9])' -or
                ($dll -notmatch '^(api|ext)-ms-' -and
                 -not (Test-Path -LiteralPath (Join-Path "$env:SystemRoot\System32" $dll) -PathType Leaf))) {
                throw "$exe needs an unbundled runtime: $dll"
            }
        }
        Copy-Item -LiteralPath $binary -Destination $stage.FullName
    }

    Copy-Item LICENSE, README.md, RELEASING.md, ARCHITECTURE.md -Destination $stage.FullName
    if (Test-Path -LiteralPath PILOT.md) {
        Copy-Item PILOT.md -Destination $stage.FullName
    }
    if (Test-Path -LiteralPath PRINTING.md -PathType Leaf) {
        Copy-Item -LiteralPath PRINTING.md -Destination $stage.FullName
    }
    Copy-Item examples -Destination $stage.FullName -Recurse
    $integrationDocs = New-Item -ItemType Directory -Path (Join-Path $stage.FullName 'integrations')
    Copy-Item integrations/README.md, integrations/fixtures -Destination $integrationDocs.FullName -Recurse
    bash scripts/package-licenses.sh (Join-Path $stage.FullName 'THIRD-PARTY-NOTICES') `
        $target cli desktop integrations/Cargo.toml

    $zip = Join-Path $output.FullName "vellum-v$version-windows-x86_64.zip"
    [System.IO.Compression.ZipFile]::CreateFromDirectory($stage.FullName, $zip)
    $expanded = Join-Path $temp.FullName 'expanded'
    Expand-Archive -LiteralPath $zip -DestinationPath $expanded

    Push-Location $expanded
    try {
        foreach ($file in 'vellum-desktop.exe', 'vellum-integrations.exe', 'Vellum.OleDbBridge.exe',
            'LICENSE', 'README.md', 'RELEASING.md', 'ARCHITECTURE.md',
            'integrations\README.md', 'integrations\fixtures\wms-cartons.mapping.json',
            'THIRD-PARTY-NOTICES\LICENSES.txt', 'THIRD-PARTY-NOTICES\rust-standard-library\COPYRIGHT-library.html') {
            if ((Get-Item -LiteralPath $file).Length -eq 0) {
                throw "Empty release file: $file"
            }
        }
        $readme = Get-Content README.md -Raw
        $carlito = Join-Path $PSScriptRoot '../crates/formats/assets/carlito/OFL.txt'
        if ((Get-FileHash 'THIRD-PARTY-NOTICES\Carlito-OFL.txt').Hash -ne (Get-FileHash $carlito).Hash) {
            throw 'The extracted ZIP does not contain the original Carlito copyright and license.'
        }
        if ($readme.Contains('(PILOT.md)')) {
            Get-Item -LiteralPath PILOT.md | Out-Null
        }
        if ($readme.Contains('(PRINTING.md)') -and
            (-not (Test-Path -LiteralPath PRINTING.md -PathType Leaf) -or
             (Get-Item -LiteralPath PRINTING.md).Length -eq 0)) {
            throw 'The packaged README links to a missing or empty PRINTING.md.'
        }
        # The GPUI import of TaskDialogIndirect requires Common Controls v6 at load time.
        $manifestPath = Join-Path $temp.FullName 'desktop.manifest'
        & $mt '-nologo' '-inputresource:vellum-desktop.exe;#1' "-out:$manifestPath"
        [xml]$manifest = Get-Content -LiteralPath $manifestPath -Raw
        $controls = $manifest.SelectSingleNode('//*[local-name()="dependentAssembly"]/*[@name="Microsoft.Windows.Common-Controls" and @version="6.0.0.0"]')
        if (-not $controls) {
            throw 'The packaged desktop must embed a Common Controls v6 manifest.'
        }
        Write-Host 'Windows desktop manifest: Common Controls v6'
        if ((.\vellum.exe --version) -cne "vellum $version") {
            throw "The extracted CLI did not report version $version."
        }
        $hash = 'c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2'
        $compiled = .\vellum.exe compile examples/carton-4x6.vellum --data examples/carton-data.json `
            --format zpl --dpi 203 --output carton.zpl | ConvertFrom-Json
        if ($compiled.bytes -ne 544 -or $compiled.sha256 -cne $hash -or
            (Get-Item carton.zpl).Length -ne 544 -or (Get-FileHash carton.zpl -Algorithm SHA256).Hash -ne $hash) {
            throw 'The extracted CLI did not compile the expected 203 dpi carton bytes.'
        }
        .\vellum.exe package examples/carton-4x6.vellum --output carton.vpack | Out-Null
        $receipt = .\vellum.exe print carton.vpack --data examples/carton-data.json --dpi 203 --dry-run |
            ConvertFrom-Json
        if ($receipt.status -cne 'dry_run' -or $receipt.format -cne 'zpl' -or
            $receipt.payload.bytes -ne 544 -or $receipt.payload.sha256 -cne $hash) {
            throw 'The extracted CLI dry run did not match the compiled carton.'
        }
        Write-Host "Windows x64 ZIP: vellum $version compiled and dry-ran the 544-byte 203 dpi carton ($hash)."
        $sqliteNotices = Get-ChildItem -Path 'THIRD-PARTY-NOTICES\libsqlite3-sys-*\SQLITE-NOTICE.txt' -File
        if (-not ($sqliteNotices | Select-String -SimpleMatch 'The author disclaims copyright')) {
            throw 'The packaged integration client is missing the bundled SQLite notice.'
        }
        $rootLicenses = Get-ChildItem -Path 'THIRD-PARTY-NOTICES\webpki-roots-*\LICENSE' -File
        if (-not ($rootLicenses | Select-String -SimpleMatch 'Community Data License Agreement')) {
            throw 'The packaged integration client is missing the bundled root certificate license.'
        }
        if (Test-Path Env:VELLUM_FIXTURE_PUBLICATION) {
            throw 'Release smoke tests require the synthetic integration fixture.'
        }
        python -X utf8 "$PSScriptRoot/../integrations/tests/wms_contract.py" `
            (Join-Path $expanded 'vellum-integrations.exe')
        & {
            # This argument is rejected before the bridge can read a request or contact a provider.
            $PSNativeCommandUseErrorActionPreference = $false
            $diagnostic = (.\Vellum.OleDbBridge.exe '--package-check' 2>&1 | Out-String).Trim()
            if ($LASTEXITCODE -ne 1 -or $diagnostic -cne 'the OLE DB bridge accepts only the private stdin request') {
                throw "The extracted OLE DB bridge did not start and reject unsupported arguments: $diagnostic"
            }
            # GitHub Actions propagates the last native exit code even after this block returns.
            $global:LASTEXITCODE = 0
        }
        $zipHash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Host "Windows x64 ZIP SHA-256: $zipHash"
    }
    finally {
        Pop-Location
    }
}
finally {
    Pop-Location
    Remove-Item -LiteralPath $temp.FullName -Recurse -Force
}
