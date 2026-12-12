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

    $stage = New-Item -ItemType Directory -Path (Join-Path $temp.FullName 'stage')
    foreach ($exe in 'vellum.exe', 'vellum-desktop.exe') {
        $binary = Join-Path "target\$target\release" $exe
        $headers = llvm-readobj --file-headers --coff-imports $binary
        if (-not ($headers -match 'Machine: IMAGE_FILE_MACHINE_AMD64')) {
            throw "$exe is not a Windows x64 executable."
        }
        $imports = $headers | Select-String '^\s*Name:\s+(\S+\.dll)\s*$' |
            ForEach-Object { $_.Matches[0].Groups[1].Value } | Sort-Object -Unique
        if (-not $imports) {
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
    bash scripts/package-licenses.sh (Join-Path $stage.FullName 'THIRD-PARTY-NOTICES') $target cli desktop

    $zip = Join-Path $output.FullName "vellum-v$version-windows-x86_64.zip"
    [System.IO.Compression.ZipFile]::CreateFromDirectory($stage.FullName, $zip)
    $expanded = Join-Path $temp.FullName 'expanded'
    Expand-Archive -LiteralPath $zip -DestinationPath $expanded

    Push-Location $expanded
    try {
        foreach ($file in 'vellum-desktop.exe', 'LICENSE', 'README.md', 'RELEASING.md', 'ARCHITECTURE.md',
            'THIRD-PARTY-NOTICES\LICENSES.txt', 'THIRD-PARTY-NOTICES\rust-standard-library\COPYRIGHT-library.html') {
            if ((Get-Item -LiteralPath $file).Length -eq 0) {
                throw "Empty release file: $file"
            }
        }
        $readme = Get-Content README.md -Raw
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
