param(
    [string]$VideoPath = "C:\Users\GHOST\Downloads\Video\gemini_generated_video_f5b15086.mp4",
    [string]$ExePath = "$PSScriptRoot\..\src-tauri\target\release\vivestream-next.exe",
    [string]$ScreenshotOut = "$PSScriptRoot\..\standalone_test_capture.png",
    [int]$WaitSeconds = 2,
    [switch]$KeepOpen
)

$ErrorActionPreference = "Stop"

Write-Host "=== ViveStream-Next Standalone Player Automated Test ===" -ForegroundColor Cyan

if (-not (Test-Path $VideoPath)) {
    throw "Test video not found: $VideoPath"
}
if (-not (Test-Path $ExePath)) {
    throw "Executable not found: $ExePath (build with 'bun run tauri build --no-bundle' or pass -ExePath)"
}

# Stop any stale instance first
Get-Process -Name "vivestream-next" -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 600

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
public static class WinCap {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
}
"@

function Capture-Window($pidToCap, $outPath) {
    $target = Get-Process -Id $pidToCap -ErrorAction SilentlyContinue
    if ($target -and $target.MainWindowHandle -ne [IntPtr]::Zero) {
        [WinCap]::ShowWindow($target.MainWindowHandle, 9) | Out-Null
        [WinCap]::SetForegroundWindow($target.MainWindowHandle) | Out-Null
        Start-Sleep -Milliseconds 350
        $rect = New-Object RECT
        [WinCap]::GetWindowRect($target.MainWindowHandle, [ref]$rect) | Out-Null
        $w = [Math]::Max(1, $rect.Right - $rect.Left)
        $h = [Math]::Max(1, $rect.Bottom - $rect.Top)
        $bmp = New-Object System.Drawing.Bitmap($w, $h)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.CopyFromScreen($rect.Left, $rect.Top, 0, 0, (New-Object System.Drawing.Size($w, $h)))
        $bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
        $g.Dispose()
        $bmp.Dispose()
        return "${w}x${h}"
    }
    return $null
}

$failed = $false

# 1. Launch app directly with the test video path
Write-Host "[1/6] Launching: `"$ExePath`" `"$VideoPath`""
$proc = Start-Process -FilePath $ExePath -ArgumentList "`"$VideoPath`"" -PassThru
Start-Sleep -Seconds $WaitSeconds

# 2. Verify process stayed alive
if ($proc.HasExited) {
    throw "FAIL: Process exited prematurely with code $($proc.ExitCode)"
}
Write-Host "[2/6] PASS: Process alive (PID=$($proc.Id), WorkingSet=$([math]::Round($proc.WorkingSet64/1MB,1)) MB)" -ForegroundColor Green

# 3. Capture early frame (HUD visible) and later frame (confirm animation/playback progression)
$size1 = Capture-Window $proc.Id $ScreenshotOut
$frame2Path = [System.IO.Path]::ChangeExtension($ScreenshotOut, $null).TrimEnd('.') + "_frame2.png"
Start-Sleep -Seconds 3
$size2 = Capture-Window $proc.Id $frame2Path
if ($size1 -and $size2) {
    $h1 = (Get-FileHash $ScreenshotOut -Algorithm SHA256).Hash
    $h2 = (Get-FileHash $frame2Path -Algorithm SHA256).Hash
    if ($h1 -ne $h2) {
        Write-Host "[3/6] PASS: Video frames advancing ($size1 -> $size2, distinct hashes)" -ForegroundColor Green
    } else {
        Write-Host "[3/6] FAIL: Frame 1 and Frame 2 are identical (video may be frozen)" -ForegroundColor Red
        $failed = $true
    }
} else {
    Write-Host "[3/6] WARN: Could not capture MainWindowHandle" -ForegroundColor Yellow
}

# 4. Verify Hub port 1422 is NOT bound (deferred Hub startup)
$port1422 = Get-NetTCPConnection -LocalPort 1422 -State Listen -ErrorAction SilentlyContinue
if ($port1422) {
    Write-Host "[4/6] FAIL: Hub port 1422 IS listening during standalone launch!" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "[4/6] PASS: Hub port 1422 is NOT listening (deferred Hub init verified)" -ForegroundColor Green
}

# 5. Verify standalone loopback stream server port IS active
$ports = @(Get-NetTCPConnection -OwningProcess $proc.Id -State Listen -ErrorAction SilentlyContinue | Select-Object -ExpandProperty LocalPort)
if ($ports.Count -gt 0) {
    Write-Host "[5/6] PASS: Standalone loopback stream port(s) active: $($ports -join ', ')" -ForegroundColor Green
} else {
    Write-Host "[5/6] WARN: No loopback stream port active (expected if using libmpv)" -ForegroundColor Yellow
}

# 6. Verify single-instance behavior
Write-Host "[6/6] Testing single-instance launch..."
$null = Start-Process -FilePath $ExePath -ArgumentList "`"$VideoPath`"" -PassThru
Start-Sleep -Seconds 2
$alive = @(Get-Process -Name "vivestream-next" -ErrorAction SilentlyContinue)
if ($alive.Count -eq 1) {
    Write-Host "[6/6] PASS: Single instance enforced (1 process running)" -ForegroundColor Green
} else {
    Write-Host "[6/6] FAIL: Expected 1 process, found $($alive.Count)" -ForegroundColor Red
    $failed = $true
}

if (-not $KeepOpen) {
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    Write-Host "Cleaned up test process." -ForegroundColor Gray
}

if ($failed) {
    exit 1
}
