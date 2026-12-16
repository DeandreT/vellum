#Requires -Version 7.4
param(
    [Parameter(Mandatory)][string] $PackageRoot,
    [Parameter(Mandatory)][string] $EvidenceDirectory
)

$ErrorActionPreference = 'Stop'
$package = (Resolve-Path -LiteralPath $PackageRoot).Path
$exe = Join-Path $package 'vellum-desktop.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Missing packaged desktop executable: $exe" }
$evidence = (New-Item -ItemType Directory -Path $EvidenceDirectory).FullName
$capture = Join-Path $evidence 'windows-carton-studio.png'

$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
$environment = [ordered]@{
    OS = Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber, OSArchitecture
    Graphics = @(Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion)
    SessionId = $session
    Interactive = [Environment]::UserInteractive
    ExecutableSHA256 = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()
}
$environment | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $evidence 'windows-environment.json')
$environment | ConvertTo-Json -Depth 5 | Write-Host

# Only retain rejected client pixels in the isolated, synthetic hosted PR smoke.
$diagnose = $env:GITHUB_ACTIONS -eq 'true' -and $env:RUNNER_ENVIRONMENT -eq 'github-hosted' -and
    $env:GITHUB_REPOSITORY -eq 'DeandreT/vellum' -and $env:GITHUB_EVENT_NAME -eq 'pull_request' -and
    $env:GITHUB_JOB -eq 'windows'
$failure = [ordered]@{
    Stage = 'session'
    Reason = 'error'
    LastWidth = $null
    LastHeight = $null
    LastPrintWindow = $null
    RejectedFrame = $null
}
$studio = $null
$rejected = $null
try {
    if (-not $environment.Interactive -or $session -eq 0) {
        $failure.Reason = 'not-interactive'
        throw 'No interactive Windows desktop in this test session.'
    }

    $failure.Stage = 'setup'
    Add-Type -AssemblyName System.Drawing
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class VellumWindowCapture {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }

    private delegate bool Enumerator(IntPtr window, IntPtr context);
    [DllImport("user32.dll")] private static extern bool EnumWindows(Enumerator callback, IntPtr context);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetWindowText(IntPtr window, StringBuilder title, int size);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr window, out Rect bounds);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr target, uint flags);

    public static IntPtr FindCartonStudio(int processId) {
        IntPtr result = IntPtr.Zero;
        EnumWindows(delegate(IntPtr window, IntPtr ignored) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner != processId || !IsWindowVisible(window)) return true;
            StringBuilder name = new StringBuilder(512);
            GetWindowText(window, name, name.Capacity);
            if (!name.ToString().StartsWith("Vellum Desktop", StringComparison.Ordinal)) return true;
            result = window;
            return false;
        }, IntPtr.Zero);
        return result;
    }
}
'@

    function Measure-CartonFrame([Drawing.Bitmap] $Image) {
        $paper = 0
        $ink = 0
        $surface = 0
        for ($y = 0; $y -lt $Image.Height; $y += 12) {
            for ($x = 0; $x -lt $Image.Width; $x += 12) {
                $pixel = $Image.GetPixel($x, $y)
                if ($pixel.R -gt 220 -and $pixel.G -gt 220 -and $pixel.B -gt 220) { $paper++ }
                if ($pixel.R -lt 12 -and $pixel.G -lt 12 -and $pixel.B -lt 12) { $ink++ }
                if ($pixel.B -gt $pixel.R + 6 -and $pixel.R -lt 55 -and $pixel.B -lt 90) { $surface++ }
            }
        }
        [ordered]@{
            Width = $Image.Width
            Height = $Image.Height
            Paper = $paper
            Ink = $ink
            Surface = $surface
            ColorClasses = [int]($paper -gt 0) + [int]($ink -gt 0) + [int]($surface -gt 0)
            Accepted = ($paper -gt 100 -and $ink -gt 20 -and $surface -gt 100)
        }
    }

    $failure.Stage = 'launch'
    $studio = Start-Process -FilePath $exe -WorkingDirectory $package -PassThru `
        -RedirectStandardOutput (Join-Path $evidence 'desktop.stdout.log') `
        -RedirectStandardError (Join-Path $evidence 'desktop.stderr.log')
    $failure.Stage = 'capture'
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    $sawWindow = $false
    do {
        $studio.Refresh()
        if ($studio.HasExited) {
            $failure.Reason = 'process-exited'
            throw "Vellum exited before runtime proof (exit $($studio.ExitCode)); see desktop.stderr.log."
        }
        $window = [VellumWindowCapture]::FindCartonStudio($studio.Id)
        $bounds = [VellumWindowCapture+Rect]::new()
        if ($window -ne [IntPtr]::Zero -and [VellumWindowCapture]::GetClientRect($window, [ref]$bounds)) {
            $sawWindow = $true
            $width = $bounds.Right - $bounds.Left
            $height = $bounds.Bottom - $bounds.Top
            $failure.LastWidth = $width
            $failure.LastHeight = $height
            if ($width -ge 600 -and $height -ge 400) {
                $bitmap = [Drawing.Bitmap]::new($width, $height)
                try {
                    $graphics = [Drawing.Graphics]::FromImage($bitmap)
                    try {
                        $dc = $graphics.GetHdc()
                        try {
                            # PW_CLIENTONLY | PW_RENDERFULLCONTENT, without sampling the surrounding desktop.
                            $painted = [VellumWindowCapture]::PrintWindow($window, $dc, 3)
                        } finally { $graphics.ReleaseHdc($dc) }
                    } finally { $graphics.Dispose() }
                    $failure.LastPrintWindow = $painted
                    if ($painted) {
                        $frame = Measure-CartonFrame $bitmap
                        if ($frame.Accepted) {
                            $failure.Stage = 'save'
                            $bitmap.Save($capture, [Drawing.Imaging.ImageFormat]::Png)
                            $failure = $null
                            Write-Host "Captured the running Vellum client area: ${width}x${height}, session $session."
                            return
                        }
                        # Retain one rejected paint with the most color classes, preferring later ties.
                        if ($diagnose -and ($null -eq $rejected -or
                            $frame.ColorClasses -ge $failure.RejectedFrame.ColorClasses)) {
                            if ($null -ne $rejected) { $rejected.Dispose() }
                            $frame.PrintWindow = $painted
                            $failure.RejectedFrame = $frame
                            $rejected = $bitmap
                            $bitmap = $null
                        }
                    }
                } finally {
                    if ($null -ne $bitmap) { $bitmap.Dispose() }
                }
            }
        }
        Start-Sleep -Milliseconds 400
    } while ([DateTime]::UtcNow -lt $deadline)
    $failure.Reason = if ($null -ne $rejected) { 'frame-rejected' }
        elseif ($null -ne $failure.LastPrintWindow) { 'print-window-failed' }
        elseif ($sawWindow) { 'client-too-small' }
        else { 'no-client-rectangle' }
    if ($sawWindow) { throw 'The native HWND opened, but PrintWindow did not return a rendered carton frame.' }
    throw 'No visible Vellum main window appeared. See desktop.stderr.log and the Windows environment receipt.'
} finally {
    try {
        if ($null -ne $studio) {
            if (-not $studio.HasExited) {
                [void]$studio.CloseMainWindow()
                if (-not $studio.WaitForExit(2000)) { $studio.Kill(); [void]$studio.WaitForExit(2000) }
            }
            $studio.Dispose()
        }
        if ($diagnose -and $null -ne $failure) {
            $failure | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $evidence 'windows-studio-diagnostic.json')
            if ($null -ne $rejected) {
                $rejected.Save((Join-Path $evidence 'windows-studio-rejected.png'), [Drawing.Imaging.ImageFormat]::Png)
            }
        }
    } finally {
        if ($null -ne $rejected) { $rejected.Dispose() }
    }
}
